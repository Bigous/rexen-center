//! Plans: several write steps a person approves as a whole, and the
//! approval itself.
//!
//! * `plan_propose` takes a title, a rationale and an ordered list of
//!   steps (a write tool and its arguments). Each step is checked now, as
//!   a dry run, and gets a verdict: `ok`, `refused`, or `depends` when the
//!   only objection is the VM's present state and an earlier step of the
//!   plan changes that VM (a start after a shutdown): that check is made
//!   when the step's turn comes. A plan with a refused step cannot be
//!   run.
//! * `plan_execute` runs an approved plan in order. Every step goes
//!   through all the checks of [`crate::writes`] again when its turn
//!   comes, the plan stops at the first step that fails, and the answer
//!   has each step's result.
//! * A plan expires (`plan_expiry_minutes`, 15 by default), and is void
//!   once a VM it touches has disappeared or changed power state since it
//!   was proposed.
//!
//! Who approves is `[writes] approval`:
//!
//! * `"confirm"`: `plan_execute` says `confirm: true`;
//! * `"client"`: the MCP client asks the person (`elicitation/create`),
//!   showing the plan in words; a client without that capability is told
//!   so;
//! * `"window"`: the running window shows the plan
//!   ([`crate::approval`]); with no window running it is refused.
//!
//! With `"client"` or `"window"` a single write call is approved the same
//! way, as a plan of one step: `confirm: true` alone is not enough.
//!
//! The approval is bound to the plan's content by a hash: what runs is
//! what was shown.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::approval::{Request, StepRequest, content_hash};
use crate::audit::{Outcome, rfc3339};
use crate::config::{Approval, WriteConfig};
use crate::server::{Args, AuditEvent, Call, McpServer, ToolError, ToolResult};
use crate::tools::tool;
use crate::writes::{self, Prepared};

/// The most steps a plan may have.
const MAX_STEPS: usize = 20;
/// The longest title and rationale a plan may have.
const MAX_TITLE: usize = 120;
const MAX_RATIONALE: usize = 1000;
/// The plans kept (the oldest finished ones go first).
const MAX_PLANS: usize = 50;

/// How long a window is waited for before saying that none runs.
const WINDOW_GRACE: Duration = Duration::from_secs(2);

/// The plan tools.
pub const PLAN_TOOLS: &[&str] = &["plan_propose", "plan_execute", "plan_list", "plan_cancel"];

/// What the checks said of a step when the plan was proposed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Ok,
    /// Not possible in the VM's present state, which an earlier step
    /// changes: checked when its turn comes.
    Depends(String),
    Refused(String),
}

#[derive(Debug, Clone)]
struct Step {
    tool: String,
    arguments: Value,
    verdict: Verdict,
    text: StepRequest,
}

/// A VM a plan touches, as it was when the plan was proposed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Watched {
    /// The saved address of its server.
    server: String,
    uuid: String,
    name: String,
    power_state: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Proposed,
    /// Waiting for the person, or running.
    Busy,
    Completed,
    /// Stopped at this step (from 1).
    Stopped(usize),
    Rejected,
    Cancelled,
    /// A VM it touches changed.
    Void(String),
}

#[derive(Debug, Clone)]
struct Plan {
    id: String,
    title: String,
    rationale: String,
    steps: Vec<Step>,
    hash: String,
    created: SystemTime,
    expires: SystemTime,
    watched: Vec<Watched>,
    state: State,
}

impl Plan {
    fn approvable(&self) -> bool {
        !self
            .steps
            .iter()
            .any(|s| matches!(s.verdict, Verdict::Refused(_)))
    }

    fn expired(&self) -> bool {
        SystemTime::now() >= self.expires
    }

    fn state_name(&self) -> String {
        match &self.state {
            State::Proposed if self.expired() => "expired".into(),
            State::Proposed if !self.approvable() => "refused".into(),
            State::Proposed => "proposed".into(),
            State::Busy => "running".into(),
            State::Completed => "completed".into(),
            State::Stopped(n) => format!("stopped at step {n}"),
            State::Rejected => "rejected".into(),
            State::Cancelled => "cancelled".into(),
            State::Void(why) => format!("void: {why}"),
        }
    }

    fn content(&self) -> Value {
        json!({
            "plan": self.id,
            "hash": self.hash,
            "title": self.title,
            "rationale": self.rationale,
            "steps": self
                .steps
                .iter()
                .map(|s| json!({"tool": s.tool, "arguments": s.arguments}))
                .collect::<Vec<_>>(),
        })
    }

    fn steps_view(&self) -> Vec<Value> {
        self.steps
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let mut v = json!({
                    "step": i + 1,
                    "tool": s.tool,
                    // As the audit log has them: an argument named like
                    // a secret is not echoed.
                    "arguments": crate::audit::redact(&s.arguments),
                    "would": s.text.summary,
                    "creates": s.text.creates,
                    "destroys": s.text.destroys,
                });
                if !s.text.notes.is_empty() {
                    v["notes"] = json!(s.text.notes);
                }
                match &s.verdict {
                    Verdict::Ok => v["verdict"] = json!("ok"),
                    Verdict::Depends(why) => {
                        v["verdict"] = json!("depends");
                        v["reason"] = json!(format!(
                            "{why}; an earlier step changes this VM, so this is checked when the step's turn comes"
                        ));
                    }
                    Verdict::Refused(why) => {
                        v["verdict"] = json!("refused");
                        v["reason"] = json!(why);
                    }
                }
                v
            })
            .collect()
    }

    fn view(&self) -> Value {
        json!({
            "plan": self.id,
            "title": self.title,
            "rationale": self.rationale,
            "state": self.state_name(),
            "approvable": self.approvable() && self.state == State::Proposed && !self.expired(),
            "hash": self.hash,
            "created": rfc3339(self.created),
            "expires": rfc3339(self.expires),
            "steps": self.steps_view(),
        })
    }
}

/// The plans of this session.
#[derive(Debug, Default)]
pub struct PlanStore {
    plans: Mutex<Vec<Plan>>,
}

impl PlanStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Plan>> {
        self.plans.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_state(&self, id: &str, state: State) {
        if let Some(plan) = self.lock().iter_mut().find(|p| p.id == id) {
            plan.state = state;
        }
    }
}

/// The plan tools' definitions.
pub fn definitions(config: &WriteConfig) -> Vec<Value> {
    let plan =
        json!({"type": "string", "description": "The plan's id, as plan_propose returned it."});
    let mut out = vec![
        tool(
            "plan_propose",
            "Propose a plan",
            "Propose several changes as one plan for the user to approve: a title, why, and the ordered steps (each a write tool and its arguments). Every step is checked now without changing anything, and the answer has a verdict per step. A plan with a refused step cannot be run. Run it with plan_execute.",
            json!({
                "title": {"type": "string", "description": "What the plan does, in a few words."},
                "rationale": {"type": "string", "description": "Why: the user reads this when approving."},
                "steps": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_STEPS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "tool": {"type": "string", "description": "A write tool's name."},
                            "arguments": {"type": "object", "description": "That tool's arguments, without confirm or dry_run."}
                        },
                        "required": ["tool", "arguments"],
                        "additionalProperties": false
                    }
                }
            }),
            &["title", "steps"],
            false,
        ),
        tool(
            "plan_execute",
            "Run an approved plan",
            "Run a proposed plan in order, once the user approved it; it stops at the first step that fails. The answer has each step's result.",
            json!({
                "plan": plan,
                "confirm": {"type": "boolean", "description": crate::write_defs::confirm_description(config.approval)}
            }),
            &["plan"],
            true,
        ),
        tool(
            "plan_list",
            "List plans",
            "The plans proposed in this session, with their state and steps.",
            json!({}),
            &[],
            false,
        ),
        tool(
            "plan_cancel",
            "Cancel a plan",
            "Cancel a proposed plan that has not been run.",
            json!({"plan": plan}),
            &["plan"],
            false,
        ),
    ];
    // Plans are not about one server: each step names its own.
    for definition in &mut out {
        if let Some(props) = definition["inputSchema"]["properties"].as_object_mut() {
            props.remove("server");
        }
    }
    // Proposing and cancelling change nothing on a server, but they are
    // not reads of it either.
    for (definition, idempotent) in out.iter_mut().zip([false, false, true, true]) {
        definition["annotations"]["idempotentHint"] = json!(idempotent);
    }
    out
}

/// Runs plan tool `name`; `None` if it is not one.
pub async fn call(
    server: &McpServer,
    call: &mut Call,
    name: &str,
    args: &Args<'_>,
) -> Option<ToolResult> {
    if !PLAN_TOOLS.contains(&name) {
        return None;
    }
    Some(run(server, call, name, args).await)
}

async fn run(server: &McpServer, call: &mut Call, name: &str, args: &Args<'_>) -> ToolResult {
    let config = &server.config.writes;
    if !config.enabled {
        return Err(ToolError::Refused(
            "write tools are disabled; they need `[writes] enabled = true` in mcp.toml and the VM in `[writes.allow]`"
                .into(),
        ));
    }
    if !config.plans() {
        return Err(ToolError::Refused(
            "plans need `groups` in `[writes]` of mcp.toml (or an approval mode other than \"confirm\")"
                .into(),
        ));
    }
    match name {
        "plan_propose" => propose(server, call, args).await,
        "plan_execute" => execute(server, call, args).await,
        "plan_list" => {
            args.only(&[])?;
            let plans: Vec<Value> = call.session.plans.lock().iter().map(Plan::view).collect();
            Ok(json!({"count": plans.len(), "plans": plans}))
        }
        _ => cancel(call, args),
    }
}

/// The VM a step's call resolved to, from its audit target.
fn touched(target: Option<&Value>) -> Option<String> {
    let target = target?;
    let uuid = match target["kind"].as_str()? {
        "vm" => target["uuid"].as_str(),
        "snapshot" => target["vm"]["uuid"].as_str(),
        _ => None,
    };
    uuid.map(str::to_ascii_lowercase)
}

fn text_of(tool: &str, arguments: &Value, prepared: &Prepared) -> StepRequest {
    StepRequest {
        tool: tool.to_owned(),
        arguments: arguments.clone(),
        summary: prepared.summary.clone(),
        creates: prepared.creates.clone(),
        destroys: prepared.destroys.clone(),
        notes: prepared.notes.clone(),
    }
}

/// A step's arguments as the plan keeps them: without `confirm` (the
/// plan's approval stands for it) and never a dry run.
fn step_arguments(raw: &Value, n: usize) -> Result<Map<String, Value>, ToolError> {
    let Some(map) = raw.as_object() else {
        return Err(ToolError::Invalid(format!(
            "step {n}: 'arguments' must be an object"
        )));
    };
    if map.get("dry_run").is_some_and(|d| d != &Value::Bool(false)) {
        return Err(ToolError::Invalid(format!(
            "step {n}: a plan's step is not a dry run (every step is checked when the plan is proposed)"
        )));
    }
    let mut map = map.clone();
    map.remove("confirm");
    map.remove("dry_run");
    Ok(map)
}

async fn propose(server: &McpServer, call: &mut Call, args: &Args<'_>) -> ToolResult {
    args.only(&["title", "rationale", "steps"])?;
    let title = args.req_str("title")?.trim().to_owned();
    let rationale = args.str("rationale")?.unwrap_or_default().trim().to_owned();
    // A person reads these when approving.
    if title.chars().count() > MAX_TITLE || rationale.chars().count() > MAX_RATIONALE {
        return Err(ToolError::Invalid(format!(
            "'title' has at most {MAX_TITLE} characters and 'rationale' {MAX_RATIONALE}"
        )));
    }
    if title
        .chars()
        .chain(rationale.chars())
        .any(|c| c.is_control() && c != '\n')
    {
        return Err(ToolError::Invalid(
            "'title' and 'rationale' are plain text".into(),
        ));
    }
    let Some(Value::Array(raw_steps)) = args.0.get("steps") else {
        return Err(ToolError::Invalid(
            "'steps' must be a list of {tool, arguments}".into(),
        ));
    };
    if raw_steps.is_empty() || raw_steps.len() > MAX_STEPS {
        return Err(ToolError::Invalid(format!(
            "a plan has 1 to {MAX_STEPS} steps"
        )));
    }
    let mut steps = Vec::new();
    let mut watched: Vec<Watched> = Vec::new();
    let mut touched_vms: HashSet<String> = HashSet::new();
    for (i, raw) in raw_steps.iter().enumerate() {
        let n = i + 1;
        let tool_name = raw
            .get("tool")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::Invalid(format!("step {n}: 'tool' is required")))?;
        if raw
            .as_object()
            .is_some_and(|o| o.keys().any(|k| k != "tool" && k != "arguments"))
        {
            return Err(ToolError::Invalid(format!(
                "step {n}: a step has 'tool' and 'arguments' only"
            )));
        }
        if writes::spec(tool_name).is_none() {
            return Err(ToolError::Invalid(format!(
                "step {n}: '{tool_name}' is not a write tool (a plan's steps are write tools)"
            )));
        }
        let arguments = step_arguments(raw.get("arguments").unwrap_or(&Value::Null), n)?;
        let mut step_call = Call {
            session: call.session.clone(),
            ..Call::default()
        };
        let checked = writes::prepare(server, &mut step_call, tool_name, &Args(&arguments)).await;
        let vm = touched(step_call.target.as_ref());
        let arguments = Value::Object(arguments);
        let (verdict, text) = match checked {
            Ok(prepared) => {
                if let (Some(address), Some((uuid, power_state))) =
                    (step_call.server.clone(), prepared.watched())
                    && !watched
                        .iter()
                        .any(|w| w.uuid == uuid && w.server == address)
                {
                    let name = prepared
                        .vm
                        .as_ref()
                        .and_then(|r| prepared.conn.model.vms.get(r))
                        .map(|v| v.name_label.clone())
                        .unwrap_or_default();
                    watched.push(Watched {
                        server: address,
                        uuid,
                        name,
                        power_state,
                    });
                }
                (Verdict::Ok, text_of(tool_name, &arguments, &prepared))
            }
            Err(e) => {
                let depends = matches!(e, ToolError::NotOffered(_))
                    && vm.as_ref().is_some_and(|v| touched_vms.contains(v));
                let why = match &e {
                    ToolError::Refused(m) | ToolError::NotOffered(m) => m.clone(),
                    other => other.message(),
                };
                let name = step_call
                    .target
                    .as_ref()
                    .and_then(|t| t["vm"]["name"].as_str().or(t["name"].as_str()))
                    .unwrap_or("its object")
                    .to_owned();
                let text = StepRequest {
                    tool: tool_name.to_owned(),
                    arguments: arguments.clone(),
                    summary: format!("{tool_name} on '{name}'"),
                    creates: Vec::new(),
                    destroys: Vec::new(),
                    notes: Vec::new(),
                };
                if depends {
                    (Verdict::Depends(why), text)
                } else {
                    (Verdict::Refused(why), text)
                }
            }
        };
        if !matches!(verdict, Verdict::Refused(_))
            && let Some(vm) = vm
        {
            touched_vms.insert(vm);
        }
        steps.push(Step {
            tool: tool_name.to_owned(),
            arguments,
            verdict,
            text,
        });
    }
    let hash = content_hash(
        &title,
        &rationale,
        steps.iter().map(|s| (s.tool.as_str(), &s.arguments)),
    );
    let created = SystemTime::now();
    let plan = Plan {
        id: format!("plan-{}-{}", server.plan_number(), &hash[..8]),
        title,
        rationale,
        steps,
        hash,
        created,
        expires: created + Duration::from_secs(server.config.writes.plan_expiry_minutes * 60),
        watched,
        state: State::Proposed,
    };
    let approvable = plan.approvable();
    let mut out = plan.view();
    out["next"] = json!(if !approvable {
        "This plan has a refused step: it cannot be run. Propose another one.".to_owned()
    } else {
        match server.config.writes.approval {
            Approval::Confirm => format!(
                "Show the user this plan; once they agree, call plan_execute with plan: \"{}\" and confirm: true.",
                plan.id
            ),
            Approval::Client => format!(
                "Call plan_execute with plan: \"{}\": the user is asked to approve it through this client.",
                plan.id
            ),
            Approval::Window => format!(
                "Call plan_execute with plan: \"{}\": the user approves it in the ReXen Center window.",
                plan.id
            ),
        }
    });
    call.target = Some(json!({"kind": "plan", "id": plan.id, "hash": plan.hash}));
    call.detail = Some(format!(
        "{} step(s), {}",
        plan.steps.len(),
        if approvable {
            "can be approved"
        } else {
            "has a refused step"
        }
    ));
    let session = call.session.clone();
    let mut plans = session.plans.lock();
    while plans.len() >= MAX_PLANS {
        let finished = plans
            .iter()
            .position(|p| p.state != State::Proposed && p.state != State::Busy)
            .unwrap_or(0);
        plans.remove(finished);
    }
    plans.push(plan);
    Ok(out)
}

fn cancel(call: &mut Call, args: &Args<'_>) -> ToolResult {
    args.only(&["plan"])?;
    let id = args.req_str("plan")?;
    let session = call.session.clone();
    let mut plans = session.plans.lock();
    let Some(plan) = plans.iter_mut().find(|p| p.id == id) else {
        return Err(ToolError::Invalid(format!("no plan has the id '{id}'")));
    };
    call.target = Some(json!({"kind": "plan", "id": plan.id, "hash": plan.hash}));
    if plan.state != State::Proposed {
        return Err(ToolError::Refused(format!(
            "the plan is {}: only a proposed plan can be cancelled",
            plan.state_name()
        )));
    }
    plan.state = State::Cancelled;
    Ok(json!({"plan": plan.id, "state": plan.state_name()}))
}

/// Why a plan is void: a VM it touches has gone or changed power state.
fn changed_since_proposed(server: &McpServer, plan: &Plan) -> Option<String> {
    for w in &plan.watched {
        let now = server
            .slot(Some(&w.server))
            .ok()
            .and_then(|slot| server.view(slot))
            .and_then(|conn| {
                conn.model
                    .vms
                    .values()
                    .find(|v| v.uuid.eq_ignore_ascii_case(&w.uuid))
                    .map(|v| v.power_state.as_str().to_owned())
            });
        match now {
            None => {
                return Some(format!(
                    "VM '{}' is no longer there (or its server is not connected)",
                    w.name
                ));
            }
            Some(state) if state != w.power_state => {
                return Some(format!(
                    "VM '{}' was {} when the plan was proposed and is {state} now",
                    w.name, w.power_state
                ));
            }
            _ => {}
        }
    }
    None
}

async fn execute(server: &McpServer, call: &mut Call, args: &Args<'_>) -> ToolResult {
    args.only(&["plan", "confirm"])?;
    let id = args.req_str("plan")?;
    let confirm = args.bool("confirm")?;
    // Taken under the lock, so that a plan runs once.
    let plan = {
        let session = call.session.clone();
        let mut plans = session.plans.lock();
        let Some(plan) = plans.iter_mut().find(|p| p.id == id) else {
            return Err(ToolError::Invalid(format!(
                "no plan has the id '{id}' (see plan_list)"
            )));
        };
        call.target = Some(json!({"kind": "plan", "id": plan.id, "hash": plan.hash}));
        if plan.state != State::Proposed {
            return Err(ToolError::Refused(format!(
                "the plan is {}: a plan runs once (propose it again)",
                plan.state_name()
            )));
        }
        if plan.expired() {
            return Err(ToolError::Refused(format!(
                "the plan expired at {} (propose it again)",
                rfc3339(plan.expires)
            )));
        }
        if let Some((n, why)) = plan
            .steps
            .iter()
            .enumerate()
            .find_map(|(i, s)| match &s.verdict {
                Verdict::Refused(why) => Some((i + 1, why.clone())),
                _ => None,
            })
        {
            return Err(ToolError::Refused(format!(
                "the plan cannot be approved: step {n} was refused ({why})"
            )));
        }
        if server.config.writes.approval == Approval::Confirm && confirm != Some(true) {
            return Err(ToolError::Refused(
                "this runs the plan: show it to the user, then call plan_execute again with confirm: true"
                    .into(),
            ));
        }
        plan.state = State::Busy;
        plan.clone()
    };
    if let Some(why) = changed_since_proposed(server, &plan) {
        call.session
            .plans
            .set_state(&plan.id, State::Void(why.clone()));
        return Err(ToolError::Refused(format!(
            "the plan is void: {why} (propose it again)"
        )));
    }
    let request = Request {
        id: plan.id.clone(),
        hash: plan.hash.clone(),
        client: call.peer.as_ref().map_or_else(String::new, |p| p.name()),
        title: plan.title.clone(),
        rationale: plan.rationale.clone(),
        steps: plan.steps.iter().map(|s| s.text.clone()).collect(),
        expires: unix(plan.expires),
    };
    match approve(server, call, &request, &plan.content()).await {
        Ok(()) => {}
        Err(Stop::Rejected(e)) => {
            call.session.plans.set_state(&plan.id, State::Rejected);
            return Err(e);
        }
        // Nobody could be asked: the plan stays as it was.
        Err(Stop::NotAsked(e)) => {
            call.session.plans.set_state(&plan.id, State::Proposed);
            return Err(e);
        }
    }
    // The person may have taken a while.
    if let Some(why) = changed_since_proposed(server, &plan) {
        call.session
            .plans
            .set_state(&plan.id, State::Void(why.clone()));
        return Err(ToolError::Refused(format!(
            "the plan is void: {why} (propose it again)"
        )));
    }
    let mut results = Vec::new();
    let mut stopped = None;
    for (i, step) in plan.steps.iter().enumerate() {
        let n = i + 1;
        if stopped.is_some() {
            results.push(json!({"step": n, "tool": step.tool, "status": "not run"}));
            continue;
        }
        let started = Instant::now();
        let mut step_call = Call {
            session: call.session.clone(),
            ..Call::default()
        };
        let arguments = step.arguments.as_object().cloned().unwrap_or_default();
        let outcome =
            match writes::prepare(server, &mut step_call, &step.tool, &Args(&arguments)).await {
                Ok(prepared) => writes::execute(server, &mut step_call, &step.tool, prepared).await,
                Err(e) => Err(e),
            };
        let detail = match &outcome {
            Ok(_) => step_call.detail.clone().unwrap_or_default(),
            Err(e) => e.message(),
        };
        server.audit_event(AuditEvent {
            tool: &step.tool,
            arguments: &step.arguments,
            server: step_call.server,
            target: step_call.target,
            outcome: match &outcome {
                Ok(_) => Outcome::Ok,
                Err(e) => e.outcome(),
            },
            detail: format!("plan {} step {n}: {detail}", plan.id),
            started,
        });
        match outcome {
            Ok(result) => results.push(json!({
                "step": n,
                "tool": step.tool,
                "status": "succeeded",
                "result": result,
            })),
            Err(e) => {
                results.push(json!({
                    "step": n,
                    "tool": step.tool,
                    "status": if matches!(e, ToolError::Failed(_)) { "failed" } else { "refused" },
                    "error": e.message(),
                }));
                stopped = Some(n);
            }
        }
    }
    let state = match stopped {
        Some(n) => State::Stopped(n),
        None => State::Completed,
    };
    call.detail = Some(format!(
        "plan {}: {}",
        plan.id,
        match stopped {
            Some(n) => format!("stopped at step {n} of {}", plan.steps.len()),
            None => format!("{} step(s) succeeded", plan.steps.len()),
        }
    ));
    call.session.plans.set_state(&plan.id, state);
    let mut out = json!({
        "plan": plan.id,
        "status": if stopped.is_some() { "stopped" } else { "completed" },
        "steps": results,
    });
    if let Some(n) = stopped {
        out["stopped_at_step"] = json!(n);
        out["note"] =
            json!("the steps before it were done and stay done; the steps after it were not run");
    }
    Ok(out)
}

fn unix(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Why an approval did not come.
enum Stop {
    /// The person said no (or the answer did not match the plan).
    Rejected(ToolError),
    /// Nobody could be asked, or nobody answered.
    NotAsked(ToolError),
}

/// The plan in words, for the person who approves it in the MCP client.
fn in_words(request: &Request) -> String {
    let mut text = format!("ReXen Center: approve \"{}\"?\n", request.title);
    if !request.rationale.is_empty() {
        text.push_str(&format!("Why: {}\n", request.rationale));
    }
    for (i, step) in request.steps.iter().enumerate() {
        text.push_str(&format!("{}. {}\n", i + 1, step.summary));
        for d in &step.destroys {
            text.push_str(&format!("   destroys {d}\n"));
        }
        for n in &step.notes {
            text.push_str(&format!("   note: {n}\n"));
        }
    }
    text.push_str("Nothing runs unless you approve.");
    text
}

/// Asks the person, by the configured approval mode, and writes the
/// audit entry of the answer.
async fn approve(
    server: &McpServer,
    call: &Call,
    request: &Request,
    content: &Value,
) -> Result<(), Stop> {
    let started = Instant::now();
    let mode = server.config.writes.approval;
    let outcome = match mode {
        Approval::Confirm => return Ok(()),
        Approval::Client => ask_client(server, call, request).await,
        Approval::Window => ask_window(server, request).await,
    };
    let mut audited = content.clone();
    audited["asked"] = json!(mode.name());
    let (verdict, detail) = match &outcome {
        Ok(()) => (
            Outcome::Ok,
            format!("approved by the person ({})", mode.name()),
        ),
        Err(Stop::Rejected(e)) | Err(Stop::NotAsked(e)) => (Outcome::Refused, e.message()),
    };
    server.audit_event(AuditEvent {
        tool: "plan_approval",
        arguments: &audited,
        server: None,
        target: Some(json!({"kind": "plan", "id": request.id, "hash": request.hash})),
        outcome: verdict,
        detail,
        started,
    });
    outcome
}

async fn ask_client(server: &McpServer, call: &Call, request: &Request) -> Result<(), Stop> {
    let Some(peer) = call.peer.as_ref().filter(|p| p.can_elicit()) else {
        return Err(Stop::NotAsked(ToolError::Refused(
            "this MCP client cannot ask the user for the server (it did not declare the elicitation capability), so nothing can be approved with `approval = \"client\"`; set `approval` to \"window\" or \"confirm\" in mcp.toml"
                .into(),
        )));
    };
    let mut params = json!({
        "message": in_words(request),
        "requestedSchema": {
            "type": "object",
            "properties": {
                "approve": {
                    "type": "boolean",
                    "title": "Approve",
                    "description": "Run exactly what is listed above.",
                    "default": false
                }
            },
            "required": ["approve"]
        }
    });
    if peer.names_modes() {
        params["mode"] = json!("form");
    }
    let answer = peer
        .request("elicitation/create", params, server.timings.approval_wait)
        .await
        .map_err(|e| {
            Stop::NotAsked(ToolError::Refused(format!(
                "the MCP client did not get an approval from the user: {e}"
            )))
        })?;
    let accepted = answer["action"] == "accept" && answer["content"]["approve"] == true;
    if accepted {
        Ok(())
    } else {
        Err(Stop::Rejected(ToolError::Refused(
            "the user did not approve it".into(),
        )))
    }
}

async fn ask_window(server: &McpServer, request: &Request) -> Result<(), Stop> {
    let not_asked = |text: String| Stop::NotAsked(ToolError::Refused(text));
    let Some(approvals) = &server.approvals else {
        return Err(not_asked(
            "`approval = \"window\"` needs the configuration folder, which this server does not have"
                .into(),
        ));
    };
    // A window that has just found the folder takes a moment to say so.
    let grace = Instant::now() + WINDOW_GRACE;
    while !approvals.window_alive() && Instant::now() < grace {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !approvals.window_alive() {
        return Err(not_asked(
            "no ReXen Center window is running to approve this (`approval = \"window\"`): open the window and try again"
                .into(),
        ));
    }
    approvals
        .ask(request)
        .map_err(|e| not_asked(format!("the approval request could not be written: {e}")))?;
    let deadline = Instant::now() + server.timings.approval_wait;
    let decision = loop {
        if let Some(d) = approvals.decision(&request.id) {
            break Some(d);
        }
        if Instant::now() >= deadline || request.expired() {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    approvals.withdraw(&request.id);
    match decision {
        None => Err(not_asked(format!(
            "nobody answered in the ReXen Center window within {} s",
            server.timings.approval_wait.as_secs()
        ))),
        Some(d) if d.hash != request.hash => Err(Stop::Rejected(ToolError::Refused(
            "the answer from the window is for another plan than this one (the request was changed on the way): nothing was run"
                .into(),
        ))),
        Some(d) if !d.approved => Err(Stop::Rejected(ToolError::Refused(
            "the user rejected it in the ReXen Center window".into(),
        ))),
        Some(_) => Ok(()),
    }
}

/// Approval of one write call, as a plan of one step (the approval modes
/// other than `confirm`).
pub(crate) async fn approve_call(
    server: &McpServer,
    call: &Call,
    tool: &str,
    arguments: &Map<String, Value>,
    prepared: &Prepared,
) -> Result<(), ToolError> {
    let mut arguments = arguments.clone();
    arguments.remove("confirm");
    arguments.remove("dry_run");
    let arguments = Value::Object(arguments);
    let step = text_of(tool, &arguments, prepared);
    let title = prepared.summary.clone();
    let hash = content_hash(&title, "", [(tool, &arguments)].into_iter());
    let request = Request {
        id: format!("call-{}-{}", server.plan_number(), &hash[..8]),
        hash: hash.clone(),
        client: call.peer.as_ref().map_or_else(String::new, |p| p.name()),
        title: title.clone(),
        rationale: String::new(),
        steps: vec![step],
        // A single call waits for its answer as long as an answer is
        // waited for.
        expires: unix(SystemTime::now() + server.timings.approval_wait),
    };
    let content = json!({
        "plan": request.id,
        "hash": hash,
        "title": title,
        "rationale": "",
        "steps": [{"tool": tool, "arguments": arguments}],
    });
    approve(server, call, &request, &content)
        .await
        .map_err(|stop| match stop {
            Stop::Rejected(e) | Stop::NotAsked(e) => e,
        })
}
