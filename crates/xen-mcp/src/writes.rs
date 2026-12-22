//! The write tools, through the same operations the window runs
//! ([`xen_core::ActionRequest`]).
//!
//! Every check happens before anything reaches a server, in this order,
//! and each failure is a refusal:
//!
//! 1. write tools are enabled in `mcp.toml` (`[writes] enabled = true`)
//!    and the tool's group is on (a tool that destroys a VM or a disk
//!    also needs `destructive = true`);
//! 2. the call says `confirm: true` (with `approval = "confirm"`; a dry
//!    run needs none, and the other approval modes ask the person after
//!    the checks);
//! 3. the server is connected and every object is found in the cache;
//! 4. the VM (for a snapshot, the VM it belongs to) is allowed on the
//!    server: in `[writes.allow]` by UUID or by a name only that VM has,
//!    carrying a tag of `[writes.allow_tags]`, or made by this session;
//!    and every SR, network or host used as a target is in
//!    `[writes.allow_targets]`;
//! 5. the operation is offered now, by the same rules as the window's
//!    menus and dialogs;
//! 6. HA: starting or resuming a VM the pool's HA protects needs the
//!    window (it asks the HA planner first), so it is refused here;
//! 7. RBAC: the session's roles allow every call the operation makes (no
//!    role elevation over MCP).
//!
//! Then the operation runs as an entry of the operation history and the
//! tool waits for its end (and for the cache to show it). With
//! `dry_run: true` the tool stops after the checks and says what it would
//! do.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::oneshot;
use xapi::{Ref, Vm, VmPowerState, VmRecord};
use xen_core::rbac::{self, RbacCheck};
use xen_core::{
    ActionRequest, Command, ConnectionModel, ConnectionView, OperationFailure, OperationStatus,
    VmAction,
};

use crate::audit::Outcome;
use crate::config::{Approval, Group, WriteConfig};
use crate::server::{Args, Call, McpServer, ToolError, ToolResult};

/// One write tool: where it belongs and when it exists.
#[derive(Debug, Clone, Copy)]
pub struct ToolSpec {
    pub name: &'static str,
    pub group: Group,
    /// Destroys a VM or a disk: exists only with `destructive = true`.
    pub destructive: bool,
    /// Existed before groups: listed by a configuration without `groups`.
    pub legacy: bool,
}

const fn old(name: &'static str, group: Group) -> ToolSpec {
    ToolSpec {
        name,
        group,
        destructive: false,
        legacy: true,
    }
}

const fn new(name: &'static str, group: Group) -> ToolSpec {
    ToolSpec {
        name,
        group,
        destructive: false,
        legacy: false,
    }
}

const fn destructive(name: &'static str, group: Group) -> ToolSpec {
    ToolSpec {
        name,
        group,
        destructive: true,
        legacy: false,
    }
}

/// Every write tool, in the order `tools/list` gives them.
pub const SPECS: &[ToolSpec] = &[
    old("vm_start", Group::Lifecycle),
    old("vm_shutdown", Group::Lifecycle),
    old("vm_reboot", Group::Lifecycle),
    old("vm_suspend", Group::Lifecycle),
    old("vm_resume", Group::Lifecycle),
    old("vm_snapshot", Group::Snapshots),
    old("vm_snapshot_revert", Group::Snapshots),
    old("vm_snapshot_delete", Group::Snapshots),
    new("vm_pause", Group::Lifecycle),
    new("vm_unpause", Group::Lifecycle),
    new("vm_set_memory", Group::Config),
    new("vm_set_name_description", Group::Config),
    new("vm_cd_insert", Group::Config),
    new("vm_cd_eject", Group::Config),
    new("vm_vif_add", Group::Config),
    new("vm_vif_remove", Group::Config),
    new("vm_disk_add", Group::Disks),
    new("vm_disk_attach", Group::Disks),
    new("vm_disk_detach", Group::Disks),
    new("vm_disk_resize", Group::Disks),
    new("vm_disk_move", Group::Disks),
    destructive("vm_disk_delete", Group::Disks),
    new("vm_migrate", Group::Migration),
    new("vm_move_storage", Group::Migration),
    new("vm_create_from_template", Group::Provisioning),
    new("vm_clone", Group::Provisioning),
    new("vm_convert_to_template", Group::Provisioning),
    destructive("vm_delete", Group::Provisioning),
    new("set_tags", Group::Organization),
    new("set_folder", Group::Organization),
    new("set_custom_field", Group::Organization),
    new("alert_dismiss", Group::Alerts),
];

/// The write tool named `name`.
pub fn spec(name: &str) -> Option<&'static ToolSpec> {
    SPECS.iter().find(|s| s.name == name)
}

/// Whether the configuration has the tool.
pub fn exists(config: &WriteConfig, spec: &ToolSpec) -> bool {
    config.has_group(spec.group)
        && (!spec.destructive || config.destructive)
        && (spec.legacy || config.groups.is_some())
}

/// The definitions of the write tools the configuration has.
pub fn definitions(config: &WriteConfig) -> Vec<Value> {
    SPECS
        .iter()
        .filter(|s| exists(config, s))
        .map(|s| crate::write_defs::definition(s, config))
        .collect()
}

/// What to wait for, and to report, once the operation succeeded.
pub(crate) enum Follow {
    /// The VM reaches this power state.
    Power(VmPowerState),
    /// The snapshot the operation made is in the cache.
    Snapshot,
    /// These snapshots have left the cache.
    SnapshotsGone(Vec<Ref<Vm>>),
    /// The VM or template the operation made is in the cache.
    Created,
    /// The VM has left the cache.
    VmGone(Ref<Vm>),
    /// The cache shows the change.
    Check(Box<dyn Fn(&ConnectionModel) -> bool + Send + Sync>),
    Nothing,
}

/// A write that passed every check, ready to run.
pub(crate) struct Prepared {
    pub conn: Arc<ConnectionView>,
    pub request: ActionRequest,
    /// What it does, in words.
    pub summary: String,
    /// The objects it resolved to (`role`, `kind`, `uuid`, `name`).
    pub objects: Vec<Value>,
    pub creates: Vec<String>,
    pub destroys: Vec<String>,
    pub notes: Vec<String>,
    /// The VM it works on: its task must end before the answer, and a
    /// plan watches its power state.
    pub vm: Option<Ref<Vm>>,
    pub follow: Follow,
    /// It makes a VM, which this session may then manage.
    pub makes_vm: bool,
    /// The tag the VM it makes is given, so that it stays allowed.
    pub tag_created: Option<String>,
}

impl Prepared {
    /// What a dry run answers: everything resolved, nothing touched.
    pub fn describe(&self, tool: &str) -> Value {
        let mut out = json!({
            "dry_run": true,
            "tool": tool,
            "would": self.summary,
            "server": self.conn.server,
            "objects": self.objects,
            "calls": self.request.rbac_methods(),
            "creates": self.creates,
            "destroys": self.destroys,
        });
        if !self.notes.is_empty() {
            out["notes"] = json!(self.notes);
        }
        out
    }

    /// The UUID and power state of its VM, for a plan to watch.
    pub fn watched(&self) -> Option<(String, String)> {
        let vm = self.conn.model.vms.get(self.vm.as_ref()?)?;
        Some((vm.uuid.clone(), vm.power_state.as_str().to_owned()))
    }
}

/// Runs write tool `name`; `None` if it is not one.
pub async fn call_write(
    server: &McpServer,
    call: &mut Call,
    name: &str,
    args: &Args<'_>,
) -> Option<ToolResult> {
    let spec = spec(name)?;
    Some(run(server, call, spec, args).await)
}

/// Checks 1 of the module's list: the switch, the group, the destructive
/// switch.
fn available(server: &McpServer, spec: &ToolSpec) -> Result<(), ToolError> {
    let config = &server.config.writes;
    if !config.enabled {
        return Err(ToolError::Refused(
            "write tools are disabled; they need `[writes] enabled = true` in mcp.toml and the VM in `[writes.allow]`"
                .into(),
        ));
    }
    if !config.has_group(spec.group) || (!spec.legacy && config.groups.is_none()) {
        return Err(ToolError::Refused(format!(
            "{} belongs to the group '{}', which is not in `[writes] groups` of mcp.toml",
            spec.name,
            spec.group.name()
        )));
    }
    if spec.destructive && !config.destructive {
        return Err(ToolError::Refused(format!(
            "{} destroys data: it needs `[writes] destructive = true` in mcp.toml",
            spec.name
        )));
    }
    Ok(())
}

/// Every check but the confirmation: what the call would run.
pub(crate) async fn prepare(
    server: &McpServer,
    call: &mut Call,
    name: &str,
    args: &Args<'_>,
) -> Result<Prepared, ToolError> {
    let spec =
        spec(name).ok_or_else(|| ToolError::Invalid(format!("{name} is not a write tool")))?;
    available(server, spec)?;
    let ask = crate::write_checks::parse(name, args)?;
    crate::write_checks::check(server, call, args.str("server")?, ask).await
}

async fn run(server: &McpServer, call: &mut Call, spec: &ToolSpec, args: &Args<'_>) -> ToolResult {
    available(server, spec)?;
    let ask = crate::write_checks::parse(spec.name, args)?;
    let dry_run = args.bool("dry_run")?.unwrap_or(false);
    let approval = server.config.writes.approval;
    // 2. Explicit confirmation.
    if !dry_run && approval == Approval::Confirm && args.bool("confirm")? != Some(true) {
        return Err(ToolError::Refused(
            "this tool changes the VM: ask the user, then call it again with confirm: true".into(),
        ));
    }
    let prepared = crate::write_checks::check(server, call, args.str("server")?, ask).await?;
    if dry_run {
        call.outcome = Some(Outcome::DryRun);
        call.detail = Some(prepared.summary.clone());
        return Ok(prepared.describe(spec.name));
    }
    if approval == Approval::Confirm {
        return execute(server, call, spec.name, prepared).await;
    }
    crate::plans::approve_call(server, call, spec.name, args.0, &prepared).await?;
    // The person may have taken a while: what runs is checked again, and
    // must still be what was shown.
    let ask = crate::write_checks::parse(spec.name, args)?;
    let again = crate::write_checks::check(server, call, args.str("server")?, ask).await?;
    if again.summary != prepared.summary {
        return Err(ToolError::Refused(format!(
            "things changed while waiting for the approval (it was for: {}; it would now be: {}): nothing was run",
            prepared.summary, again.summary
        )));
    }
    execute(server, call, spec.name, again).await
}

/// 7. RBAC: the session's roles allow every call of `request`.
pub(crate) fn check_roles(conn: &ConnectionView, request: &ActionRequest) -> Result<(), ToolError> {
    if let RbacCheck::Denied { authorized } =
        rbac::check(&conn.model, conn.rbac.as_deref(), &request.rbac_methods())
    {
        let roles: Vec<&str> = authorized.iter().map(|r| r.name_label.as_str()).collect();
        return Err(ToolError::Refused(format!(
            "the user {} is not allowed to do this (roles that are: {})",
            conn.username,
            if roles.is_empty() {
                "none".to_owned()
            } else {
                roles.join(", ")
            }
        )));
    }
    Ok(())
}

/// Runs a checked write and answers with what the cache shows afterwards.
pub(crate) async fn execute(
    server: &McpServer,
    call: &mut Call,
    name: &str,
    prepared: Prepared,
) -> ToolResult {
    let finished = run_request(server, &prepared.conn, prepared.request.clone(), name).await?;
    call.detail = Some(format!(
        "operation {}: {}",
        finished.id,
        status_name(&finished.status)
    ));
    fail_unless_succeeded(&finished)?;
    let created = finished.created.clone();
    let mut out = settle(server, &prepared, created.as_ref()).await;
    if prepared.makes_vm
        && let Some(made) = created.as_ref()
    {
        keep_manageable(server, call, &prepared, made, &mut out).await;
    }
    Ok(out)
}

/// A VM this session made stays allowed for the session, and is given the
/// server's first allow tag so that it stays allowed afterwards.
async fn keep_manageable(
    server: &McpServer,
    call: &Call,
    prepared: &Prepared,
    made: &Ref<Vm>,
    out: &mut Value,
) {
    let conn = &prepared.conn;
    let state = server.backend.state();
    let Some(record) = state
        .connection(conn.id)
        .and_then(|c| c.model.vms.get(made).cloned())
    else {
        return;
    };
    if record.is_a_template {
        return;
    }
    call.session.allow(&record.uuid);
    let Some(tag) = &prepared.tag_created else {
        out["note"] = json!(
            "the new VM is allowed for this session only: no `[writes.allow_tags]` entry names a tag to give it"
        );
        return;
    };
    let request = ActionRequest::Org(Box::new(xen_core::org::OrgRequest::AddTag {
        objects: vec![xen_core::org::OrgObject::Vm(made.clone())],
        tag: tag.clone(),
    }));
    let tagged = match run_request(server, conn, request, "tag the new VM").await {
        Ok(op) => fail_unless_succeeded(&op).is_ok(),
        Err(_) => false,
    };
    if tagged {
        out["tagged"] = json!(tag);
    } else {
        out["note"] = json!(format!(
            "the new VM could not be given the tag '{tag}': it is allowed for this session only"
        ));
    }
}

/// Starts `request` as an entry of the operation history and waits for
/// its end.
async fn run_request(
    server: &McpServer,
    conn: &ConnectionView,
    request: ActionRequest,
    what: &str,
) -> Result<Arc<xen_core::Operation>, ToolError> {
    let (reply, wait) = oneshot::channel();
    server.backend.send(Command::ActionTracked {
        connection: conn.id,
        request,
        reply,
    });
    let op = wait
        .await
        .map_err(|_| ToolError::Failed("the backend stopped".into()))?;
    tracing::info!(tool = what, op, "write operation started");
    wait_operation(server, op).await
}

fn fail_unless_succeeded(finished: &xen_core::Operation) -> Result<(), ToolError> {
    match &finished.status {
        OperationStatus::Failed(f) => Err(ToolError::Failed(format!(
            "the operation failed: {}",
            describe_failure(f)
        ))),
        OperationStatus::Cancelled => Err(ToolError::Failed("the operation was cancelled".into())),
        _ => Ok(()),
    }
}

pub(crate) fn action_name(action: &VmAction) -> &'static str {
    match action {
        VmAction::Start => "start",
        VmAction::CleanShutdown => "clean shutdown",
        VmAction::HardShutdown => "forced shutdown",
        VmAction::CleanReboot => "clean reboot",
        VmAction::HardReboot => "forced reboot",
        VmAction::Suspend => "suspend",
        VmAction::Resume => "resume",
        VmAction::Pause => "pause",
        VmAction::Unpause => "unpause",
        VmAction::Migrate(_) => "migration to that server",
        _ => "this operation",
    }
}

/// 5. Not offered now: the refusal says what the server allows.
pub(crate) fn not_offered(vm: &VmRecord, what: &str, busy: bool) -> ToolError {
    let allowed: Vec<&str> = vm.allowed_operations.iter().map(|o| o.as_str()).collect();
    ToolError::NotOffered(format!(
        "{what} is not possible for '{}' now (power state {}{}; the server allows: {})",
        vm.name_label,
        vm.power_state.as_str(),
        if busy {
            ", another operation of this client is running on it"
        } else {
            ""
        },
        if allowed.is_empty() {
            "nothing".to_owned()
        } else {
            allowed.join(", ")
        }
    ))
}

async fn wait_operation(
    server: &McpServer,
    op: xen_core::OperationId,
) -> Result<Arc<xen_core::Operation>, ToolError> {
    let deadline = Instant::now() + server.timings.operation_timeout;
    loop {
        if let Some(o) = server.backend.state().operation(op)
            && !o.is_running()
        {
            return Ok(o.clone());
        }
        if Instant::now() >= deadline {
            return Err(ToolError::Failed(format!(
                "the operation is still running after {} s; it continues on the server",
                server.timings.operation_timeout.as_secs()
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn status_name(s: &OperationStatus) -> String {
    match s {
        OperationStatus::Running => "running".into(),
        OperationStatus::Succeeded => "succeeded".into(),
        OperationStatus::Cancelled => "cancelled".into(),
        OperationStatus::Failed(f) => format!("failed ({})", describe_failure(f)),
    }
}

fn describe_failure(f: &OperationFailure) -> String {
    match f {
        OperationFailure::Xapi(e) => e.to_string(),
        OperationFailure::Connection(e) => crate::server::describe_connection_error(e),
        OperationFailure::NotConnected => "the server is not connected".into(),
        OperationFailure::Disconnected => "the connection was closed".into(),
    }
}

/// After success: waits (briefly) for the cache to show the effect, and
/// answers with the state of what was changed.
async fn settle(server: &McpServer, prepared: &Prepared, created: Option<&Ref<Vm>>) -> Value {
    let conn = &prepared.conn;
    let vm = prepared.vm.as_ref();
    let deadline = Instant::now() + server.timings.settle_wait;
    loop {
        let state = server.backend.state();
        let model = state.connection(conn.id).map(|c| c.model.clone());
        // The VM is settled once its task has left `current_operations`:
        // the server updates `allowed_operations` in the same change, so
        // the next call sees what is offered now (a reboot keeps the power
        // state Running throughout).
        let idle = |m: &ConnectionModel| {
            vm.and_then(|v| m.vms.get(v))
                .is_none_or(|v| v.current_operations.is_empty())
        };
        let done = model.as_ref().is_some_and(|m| {
            idle(m)
                && match &prepared.follow {
                    Follow::Power(expected) => vm
                        .and_then(|v| m.vms.get(v))
                        .is_some_and(|v| &v.power_state == expected),
                    Follow::Snapshot | Follow::Created => {
                        created.is_some_and(|c| m.vms.contains_key(c))
                    }
                    Follow::SnapshotsGone(snapshots) => {
                        snapshots.iter().all(|s| !m.vms.contains_key(s))
                    }
                    Follow::VmGone(gone) => !m.vms.contains_key(gone),
                    Follow::Check(shown) => shown(m),
                    Follow::Nothing => true,
                }
        });
        if done || Instant::now() >= deadline {
            let model = model.unwrap_or_default();
            let mut out = json!({"status": "succeeded"});
            if let Some(v) = vm.and_then(|v| model.vms.get(v)) {
                out["vm"] = json!({"uuid": v.uuid, "name": v.name_label, "power_state": v.power_state.as_str()});
            }
            match &prepared.follow {
                Follow::Snapshot => {
                    if let Some(s) = created.and_then(|c| model.vms.get(c)) {
                        out["snapshot"] = crate::views::snapshot_summary(s);
                    }
                }
                Follow::Created => {
                    if let Some(c) = created.and_then(|c| model.vms.get(c)) {
                        out["created"] = json!({
                            "uuid": c.uuid,
                            "name": c.name_label,
                            "is_template": c.is_a_template,
                            "power_state": c.power_state.as_str(),
                        });
                    }
                }
                Follow::SnapshotsGone(snapshots) => {
                    out["deleted"] = json!(snapshots.iter().all(|s| !model.vms.contains_key(s)));
                }
                Follow::VmGone(gone) => {
                    out["deleted"] = json!(!model.vms.contains_key(gone));
                }
                _ => {}
            }
            if !done {
                out["note"] = json!("the change is not in the cache yet");
            }
            return out;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
