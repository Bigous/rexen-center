//! Plans against the mock: proposed with a verdict per step, run only
//! once approved, void when a VM changed, stopped at the first failure;
//! and the approval modes (`confirm`, `client`, `window`).

mod common;

use std::time::Duration;

use common::{Client, config, new_calls, scratch, store_for};
use serde_json::{Value, json};
use xapi_mock::MockServer;
use xen_mcp::approval::Approvals;

fn text(mock: &MockServer, extra: &str) -> String {
    format!(
        r#"
[writes]
enabled = true
groups = ["lifecycle", "snapshots", "config"]
{extra}
[writes.allow]
"{address}" = ["build-runner", "db-01"]
"#,
        address = mock.address()
    )
}

async fn client(mock: &MockServer, text: &str, name: &str) -> Client {
    let store = store_for(mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, true);
    let mut c = Client::start(store, config(text), name).await;
    c.wait_connected().await;
    c
}

/// Snapshot, more memory, start, then a clean shutdown.
fn four_steps() -> Value {
    json!({
        "title": "More memory for the runner",
        "rationale": "builds run out of memory",
        "steps": [
            {"tool": "vm_snapshot", "arguments": {"vm": "build-runner", "name": "before-memory"}},
            {"tool": "vm_set_memory", "arguments": {"vm": "build-runner", "memory_bytes": 4294967296u64}},
            {"tool": "vm_start", "arguments": {"vm": "build-runner"}},
            {"tool": "vm_shutdown", "arguments": {"vm": "build-runner", "force": true}}
        ]
    })
}

fn methods(mock: &MockServer, before: usize) -> Vec<String> {
    new_calls(mock, before)
        .into_iter()
        .filter(|m| !m.starts_with("task."))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_is_checked_approved_and_run_in_order() {
    let mock = MockServer::start(true).await;
    let mut c = client(&mock, &text(&mock, ""), "plan-run").await;
    let before = mock.calls().len();
    let plan = c.ok("plan_propose", four_steps()).await;
    let id = plan["plan"].as_str().unwrap().to_owned();
    assert!(id.starts_with("plan-1-"), "{id}");
    assert_eq!(plan["state"], "proposed");
    assert_eq!(plan["approvable"], true);
    assert_eq!(plan["hash"].as_str().unwrap().len(), 64);
    let steps = plan["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 4);
    assert_eq!(steps[0]["verdict"], "ok");
    assert_eq!(steps[0]["creates"], json!(["snapshot 'before-memory'"]));
    assert_eq!(steps[1]["verdict"], "ok");
    assert_eq!(steps[2]["verdict"], "ok");
    // A halted VM cannot be shut down now; an earlier step starts it.
    assert_eq!(steps[3]["verdict"], "depends");
    assert!(
        steps[3]["reason"]
            .as_str()
            .unwrap()
            .contains("checked when the step's turn comes")
    );
    assert!(plan["next"].as_str().unwrap().contains("confirm: true"));
    assert_eq!(
        methods(&mock, before),
        Vec::<String>::new(),
        "proposing changes nothing"
    );

    // Not without the user's agreement.
    let msg = c.err("plan_execute", json!({"plan": id})).await;
    assert!(msg.contains("confirm: true"), "{msg}");
    assert_eq!(methods(&mock, before), Vec::<String>::new());
    let listed = c.ok("plan_list", json!({})).await;
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["plans"][0]["state"], "proposed");

    let r = c
        .ok("plan_execute", json!({"plan": id, "confirm": true}))
        .await;
    assert_eq!(r["status"], "completed", "{r}");
    let results = r["steps"].as_array().unwrap();
    assert!(results.iter().all(|s| s["status"] == "succeeded"), "{r}");
    assert_eq!(results[0]["result"]["snapshot"]["name"], "before-memory");
    assert_eq!(results[2]["result"]["vm"]["power_state"], "Running");
    assert_eq!(results[3]["result"]["vm"]["power_state"], "Halted");
    // In order.
    let calls = methods(&mock, before);
    let position = |m: &str| {
        calls
            .iter()
            .position(|c| c == m)
            .unwrap_or_else(|| panic!("{m}: {calls:?}"))
    };
    assert!(position("Async.VM.snapshot") < position("VM.set_memory_limits"));
    assert!(position("VM.set_memory_limits") < position("Async.VM.start"));
    assert!(position("Async.VM.start") < position("Async.VM.hard_shutdown"));
    assert_eq!(mock.vm_power_state("OpaqueRef:vm-build"), "Halted");

    // A plan runs once.
    let msg = c
        .err("plan_execute", json!({"plan": id, "confirm": true}))
        .await;
    assert!(
        msg.contains("the plan is completed: a plan runs once"),
        "{msg}"
    );
    let msg = c.err("plan_cancel", json!({"plan": id})).await;
    assert!(
        msg.contains("only a proposed plan can be cancelled"),
        "{msg}"
    );
    let msg = c
        .err(
            "plan_execute",
            json!({"plan": "plan-9-nope", "confirm": true}),
        )
        .await;
    assert!(msg.contains("no plan has the id"), "{msg}");

    // The audit log: the proposal, each step with the plan's id, the run.
    let audit = c.audit_lines();
    let proposal = audit.iter().find(|l| l["tool"] == "plan_propose").unwrap();
    assert_eq!(proposal["outcome"], "ok");
    assert_eq!(proposal["arguments"]["steps"].as_array().unwrap().len(), 4);
    assert_eq!(proposal["target"]["id"], id.as_str());
    let steps: Vec<&Value> = audit
        .iter()
        .filter(|l| {
            l["detail"]
                .as_str()
                .is_some_and(|d| d.starts_with(&format!("plan {id} step")))
        })
        .collect();
    assert_eq!(steps.len(), 4);
    assert!(
        steps
            .iter()
            .all(|l| l["outcome"] == "ok" && l["target"]["name"] == "build-runner")
    );
    assert_eq!(steps[1]["tool"], "vm_set_memory");
    let run = audit
        .iter()
        .rfind(|l| l["tool"] == "plan_execute" && l["outcome"] == "ok")
        .unwrap();
    assert!(
        run["detail"]
            .as_str()
            .unwrap()
            .contains("4 step(s) succeeded")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_with_a_refused_step_cannot_run_and_a_changed_vm_voids_it() {
    let mock = MockServer::start(true).await;
    let mut c = client(&mock, &text(&mock, ""), "plan-refused").await;
    let before = mock.calls().len();
    // web-01 is not allowed; suspending a halted VM is not possible and no
    // earlier step changes it.
    let plan = c
        .ok(
            "plan_propose",
            json!({"title": "t", "steps": [
                {"tool": "vm_start", "arguments": {"vm": "build-runner"}},
                {"tool": "vm_reboot", "arguments": {"vm": "web-01"}},
                {"tool": "vm_suspend", "arguments": {"vm": "db-01"}}
            ]}),
        )
        .await;
    assert_eq!(plan["approvable"], false);
    assert_eq!(plan["state"], "refused");
    assert_eq!(plan["steps"][0]["verdict"], "ok");
    assert_eq!(plan["steps"][1]["verdict"], "refused");
    assert!(
        plan["steps"][1]["reason"]
            .as_str()
            .unwrap()
            .contains("is not in the write allow-list")
    );
    assert_eq!(plan["steps"][2]["verdict"], "refused");
    let id = plan["plan"].as_str().unwrap();
    let msg = c
        .err("plan_execute", json!({"plan": id, "confirm": true}))
        .await;
    assert!(
        msg.contains("cannot be approved: step 2 was refused"),
        "{msg}"
    );
    assert_eq!(methods(&mock, before), Vec::<String>::new());

    let long = "x".repeat(121);
    let msg = c
        .err(
            "plan_propose",
            json!({"title": long, "steps": [{"tool": "vm_start", "arguments": {"vm": "db-01"}}]}),
        )
        .await;
    assert!(msg.contains("at most 120 characters"), "{msg}");
    // What a plan is not made of.
    for (steps, why) in [
        (json!([]), "1 to 20 steps"),
        (
            json!([{"tool": "list_vms", "arguments": {}}]),
            "is not a write tool",
        ),
        (
            json!([{"tool": "plan_execute", "arguments": {}}]),
            "is not a write tool",
        ),
        (
            json!([{"tool": "vm_start", "arguments": {"vm": "db-01", "dry_run": true}}]),
            "is not a dry run",
        ),
        (
            json!([{"tool": "vm_start", "arguments": "db-01"}]),
            "'arguments' must be an object",
        ),
        (
            json!([{"tool": "vm_start", "arguments": {}, "confirm": true}]),
            "'tool' and 'arguments' only",
        ),
    ] {
        let msg = c
            .err("plan_propose", json!({"title": "t", "steps": steps}))
            .await;
        assert!(msg.contains(why), "{msg}");
    }
    // A step with a bad argument is a refused step, not a broken plan.
    let plan = c
        .ok(
            "plan_propose",
            json!({"title": "t", "steps": [{"tool": "vm_start", "arguments": {"vm": "db-01", "colour": "red"}}]}),
        )
        .await;
    assert!(
        plan["steps"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("unknown argument 'colour'")
    );

    // A good plan; then the VM changes behind it.
    let plan = c
        .ok(
            "plan_propose",
            json!({"title": "Snapshot the database", "steps": [
                {"tool": "vm_snapshot", "arguments": {"vm": "db-01", "name": "nightly", "confirm": true}}
            ]}),
        )
        .await;
    assert_eq!(plan["approvable"], true);
    // `confirm` in a step is dropped: the plan's approval stands for it.
    assert_eq!(
        plan["steps"][0]["arguments"],
        json!({"vm": "db-01", "name": "nightly"})
    );
    let id = plan["plan"].as_str().unwrap().to_owned();
    c.ok("vm_start", json!({"vm": "db-01", "confirm": true}))
        .await;
    let before = mock.calls().len();
    let msg = c
        .err("plan_execute", json!({"plan": id, "confirm": true}))
        .await;
    assert!(
        msg.contains(
            "the plan is void: VM 'db-01' was Halted when the plan was proposed and is Running now"
        ),
        "{msg}"
    );
    assert_eq!(methods(&mock, before), Vec::<String>::new());
    let listed = c.ok("plan_list", json!({})).await;
    let states: Vec<&str> = listed["plans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["state"].as_str().unwrap())
        .collect();
    assert_eq!(states[0], "refused");
    assert!(states[2].starts_with("void: VM 'db-01'"), "{states:?}");
    let msg = c
        .err("plan_execute", json!({"plan": id, "confirm": true}))
        .await;
    assert!(msg.contains("a plan runs once"), "{msg}");

    // Cancelled plans do not run.
    let plan = c
        .ok(
            "plan_propose",
            json!({"title": "t", "steps": [{"tool": "vm_start", "arguments": {"vm": "build-runner"}}]}),
        )
        .await;
    let id = plan["plan"].as_str().unwrap().to_owned();
    assert_eq!(
        c.ok("plan_cancel", json!({"plan": id})).await["state"],
        "cancelled"
    );
    let msg = c
        .err("plan_execute", json!({"plan": id, "confirm": true}))
        .await;
    assert!(msg.contains("the plan is cancelled"), "{msg}");
    assert_eq!(mock.vm_power_state("OpaqueRef:vm-build"), "Halted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_stops_at_the_first_failure_and_expires() {
    let mock = MockServer::start(true).await;
    let mut c = client(&mock, &text(&mock, ""), "plan-stop").await;
    let plan = c.ok("plan_propose", four_steps()).await;
    let id = plan["plan"].as_str().unwrap().to_owned();
    mock.fail_method(
        "VM.start",
        Some(("HOST_NOT_ENOUGH_FREE_MEMORY", &["1", "2"])),
    );
    let before = mock.calls().len();
    let r = c
        .ok("plan_execute", json!({"plan": id, "confirm": true}))
        .await;
    assert_eq!(r["status"], "stopped", "{r}");
    assert_eq!(r["stopped_at_step"], 3);
    let steps = r["steps"].as_array().unwrap();
    assert_eq!(steps[0]["status"], "succeeded");
    assert_eq!(steps[1]["status"], "succeeded");
    assert_eq!(steps[2]["status"], "failed");
    assert!(
        steps[2]["error"]
            .as_str()
            .unwrap()
            .contains("HOST_NOT_ENOUGH_FREE_MEMORY")
    );
    assert_eq!(steps[3]["status"], "not run");
    let calls = methods(&mock, before);
    assert!(!calls.iter().any(|m| m.contains("shutdown")), "{calls:?}");
    assert_eq!(
        c.ok("plan_list", json!({})).await["plans"][0]["state"],
        "stopped at step 3"
    );
    let audit = c.audit_lines();
    let failed = audit.iter().find(|l| l["tool"] == "vm_start").unwrap();
    assert_eq!(failed["outcome"], "error");
    assert!(
        failed["detail"]
            .as_str()
            .unwrap()
            .starts_with(&format!("plan {id} step 3:"))
    );

    // A plan that is too old is not run.
    let mut c = client(
        &mock,
        &text(&mock, "plan_expiry_minutes = 0"),
        "plan-expired",
    )
    .await;
    let plan = c
        .ok(
            "plan_propose",
            json!({"title": "t", "steps": [{"tool": "vm_snapshot", "arguments": {"vm": "db-01", "name": "s"}}]}),
        )
        .await;
    assert_eq!(plan["state"], "expired");
    assert_eq!(plan["approvable"], false);
    let before = mock.calls().len();
    let msg = c
        .err(
            "plan_execute",
            json!({"plan": plan["plan"], "confirm": true}),
        )
        .await;
    assert!(msg.contains("the plan expired at"), "{msg}");
    assert_eq!(methods(&mock, before), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plans_exist_only_with_groups_and_writes() {
    let mock = MockServer::start(true).await;
    // The configuration from before groups: no plan tools.
    let old = format!(
        "[writes]\nenabled = true\n[writes.allow]\n\"{}\" = [\"db-01\"]\n",
        mock.address()
    );
    let mut c = client(&mock, &old, "plan-legacy").await;
    let msg = c.err("plan_propose", four_steps()).await;
    assert!(msg.contains("plans need `groups`"), "{msg}");
    let mut c = client(&mock, "", "plan-off").await;
    let msg = c.err("plan_list", json!({})).await;
    assert!(msg.contains("write tools are disabled"), "{msg}");
}

/// A client that says it can ask its user.
async fn asking_client(mock: &MockServer, text: &str, name: &str) -> Client {
    let mut c = client(mock, text, name).await;
    c.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"elicitation": {}},
            "clientInfo": {"name": "Asking Client", "version": "2.1"}
        }),
    )
    .await;
    c
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_client_asks_the_person_to_approve() {
    let mock = MockServer::start(true).await;
    let text = text(&mock, "approval = \"client\"");
    let mut c = asking_client(&mock, &text, "client-approval").await;
    let tools = c.request("tools/list", json!({})).await;
    let start = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "vm_start")
        .unwrap()
        .clone();
    assert!(
        start["inputSchema"]["properties"]["confirm"]["description"]
            .as_str()
            .unwrap()
            .contains("the MCP client asks the user")
    );

    let plan = c.ok("plan_propose", four_steps()).await;
    let id = plan["plan"].as_str().unwrap().to_owned();
    assert!(
        plan["next"]
            .as_str()
            .unwrap()
            .contains("through this client")
    );

    // The person says no: nothing runs, whatever `confirm` says.
    let before = mock.calls().len();
    let (error, value, asked) = c
        .call_answering(
            "plan_execute",
            json!({"plan": id, "confirm": true}),
            json!({"action": "decline"}),
        )
        .await;
    assert!(error, "{value}");
    assert!(
        value
            .as_str()
            .unwrap()
            .contains("the user did not approve it"),
        "{value}"
    );
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["method"], "elicitation/create");
    let message = asked[0]["params"]["message"].as_str().unwrap();
    assert!(
        message.contains("approve \"More memory for the runner\"?"),
        "{message}"
    );
    assert!(
        message.contains("Why: builds run out of memory"),
        "{message}"
    );
    assert!(
        message.contains("1. take the snapshot 'before-memory' of VM 'build-runner'"),
        "{message}"
    );
    assert!(
        message.contains("3. start of VM 'build-runner'"),
        "{message}"
    );
    // A 2025-06-18 client knows no `mode`.
    assert!(asked[0]["params"].get("mode").is_none(), "{}", asked[0]);
    let schema = &asked[0]["params"]["requestedSchema"];
    assert_eq!(schema["properties"]["approve"]["type"], "boolean");
    assert_eq!(methods(&mock, before), Vec::<String>::new());
    let msg = c.err("plan_execute", json!({"plan": id})).await;
    assert!(msg.contains("the plan is rejected"), "{msg}");

    // "Accept" without the box ticked is not an approval either.
    let plan = c.ok("plan_propose", four_steps()).await;
    let id = plan["plan"].as_str().unwrap().to_owned();
    let (error, _, _) = c
        .call_answering(
            "plan_execute",
            json!({"plan": id}),
            json!({"action": "accept", "content": {"approve": false}}),
        )
        .await;
    assert!(error);
    assert_eq!(methods(&mock, before), Vec::<String>::new());

    // Approved: it runs.
    let plan = c.ok("plan_propose", four_steps()).await;
    let id = plan["plan"].as_str().unwrap().to_owned();
    let (error, value, asked) = c
        .call_answering(
            "plan_execute",
            json!({"plan": id}),
            json!({"action": "accept", "content": {"approve": true}}),
        )
        .await;
    assert!(!error, "{value}");
    assert_eq!(asked.len(), 1);
    assert_eq!(value["status"], "completed");
    assert!(methods(&mock, before).iter().any(|m| m == "Async.VM.start"));

    // A single call is approved the same way; `confirm: true` alone is
    // not enough, and a dry run asks nobody.
    let before = mock.calls().len();
    let (error, value, asked) = c
        .call_answering(
            "vm_start",
            json!({"vm": "db-01", "confirm": true}),
            json!({"action": "cancel"}),
        )
        .await;
    assert!(error, "{value}");
    assert_eq!(asked.len(), 1);
    assert!(
        asked[0]["params"]["message"]
            .as_str()
            .unwrap()
            .contains("1. start of VM 'db-01'")
    );
    assert_eq!(methods(&mock, before), Vec::<String>::new());
    let (error, value, asked) = c
        .call_answering(
            "vm_start",
            json!({"vm": "db-01", "dry_run": true}),
            json!({}),
        )
        .await;
    assert!(!error && asked.is_empty(), "{value}");
    let (error, value, asked) = c
        .call_answering(
            "vm_start",
            json!({"vm": "db-01"}),
            json!({"action": "accept", "content": {"approve": true}}),
        )
        .await;
    assert!(!error, "{value}");
    assert_eq!(asked.len(), 1);
    assert_eq!(value["vm"]["power_state"], "Running");
    // A refusal by a rule comes before anybody is asked.
    let (error, value, asked) = c
        .call_answering("vm_start", json!({"vm": "web-01"}), json!({}))
        .await;
    assert!(error && asked.is_empty(), "{value}");

    // The approvals and rejections are in the audit log with the plan.
    let audit = c.audit_lines();
    let approvals: Vec<&Value> = audit
        .iter()
        .filter(|l| l["tool"] == "plan_approval")
        .collect();
    assert_eq!(approvals.len(), 5);
    assert_eq!(approvals[0]["outcome"], "refused");
    assert_eq!(
        approvals[0]["arguments"]["title"],
        "More memory for the runner"
    );
    assert_eq!(
        approvals[0]["arguments"]["steps"].as_array().unwrap().len(),
        4
    );
    assert_eq!(approvals[0]["arguments"]["asked"], "client");
    assert_eq!(approvals[0]["arguments"]["hash"], plan["hash"]);
    assert_eq!(approvals[2]["outcome"], "ok");
    assert!(
        approvals[2]["detail"]
            .as_str()
            .unwrap()
            .contains("approved by the person (client)")
    );
    assert_eq!(approvals[4]["arguments"]["steps"][0]["tool"], "vm_start");

    // A client that cannot ask is told so, and nothing runs.
    let mut plain = client(&mock, &text, "client-plain").await;
    let before = mock.calls().len();
    let msg = plain
        .err(
            "vm_shutdown",
            json!({"vm": "db-01", "force": true, "confirm": true}),
        )
        .await;
    assert!(
        msg.contains("did not declare the elicitation capability"),
        "{msg}"
    );
    assert!(msg.contains("approval = \"client\""), "{msg}");
    let plan = plain
        .ok(
            "plan_propose",
            json!({"title": "t", "steps": [{"tool": "vm_snapshot", "arguments": {"vm": "db-01", "name": "s"}}]}),
        )
        .await;
    assert_eq!(plan["approvable"], true, "{plan}");
    let msg = plain
        .err("plan_execute", json!({"plan": plan["plan"]}))
        .await;
    assert!(
        msg.contains("did not declare the elicitation capability"),
        "{msg}"
    );
    // Nobody was asked, so the plan is still there to approve.
    assert_eq!(
        plain.ok("plan_list", json!({})).await["plans"][0]["state"],
        "proposed"
    );
    assert_eq!(methods(&mock, before), Vec::<String>::new());
}

/// Stands in for the window: answers the next request with `answer`.
async fn window_answers(approvals: Approvals, approve: bool) -> xen_mcp::approval::Request {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        approvals.mark_alive().unwrap();
        if let Some(request) = approvals.pending().into_iter().next() {
            approvals.decide(&request, approve).unwrap();
            return request;
        }
        assert!(tokio::time::Instant::now() < deadline, "no request came");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_window_approves_rejects_and_a_changed_request_runs_nothing() {
    let mock = MockServer::start(true).await;
    let text = text(&mock, "approval = \"window\"");
    let dir = scratch("window-approval");
    let approvals = Approvals::in_config_dir(&dir);
    let store = store_for(&mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, true);
    let mut settings = config(&text);
    settings.approval_wait_seconds = 20;
    let mut c = Client::start_with(
        store,
        settings,
        "window-approval-client",
        Some(approvals.clone()),
    )
    .await;
    c.wait_connected().await;

    // No window: refused with that reason, and the plan stays.
    let plan = c.ok("plan_propose", four_steps()).await;
    let id = plan["plan"].as_str().unwrap().to_owned();
    assert!(
        plan["next"]
            .as_str()
            .unwrap()
            .contains("in the ReXen Center window")
    );
    let before = mock.calls().len();
    let msg = c
        .err("plan_execute", json!({"plan": id, "confirm": true}))
        .await;
    assert!(msg.contains("no ReXen Center window is running"), "{msg}");
    let msg = c
        .err("vm_start", json!({"vm": "db-01", "confirm": true}))
        .await;
    assert!(msg.contains("no ReXen Center window is running"), "{msg}");
    assert_eq!(
        c.ok("plan_list", json!({})).await["plans"][0]["state"],
        "proposed"
    );
    assert_eq!(methods(&mock, before), Vec::<String>::new());

    // The window rejects.
    let window = tokio::spawn(window_answers(approvals.clone(), false));
    let msg = c.err("plan_execute", json!({"plan": id})).await;
    assert!(
        msg.contains("the user rejected it in the ReXen Center window"),
        "{msg}"
    );
    let shown = window.await.unwrap();
    assert_eq!(shown.id, id);
    assert_eq!(shown.title, "More memory for the runner");
    assert_eq!(shown.client, "xen-mcp-tests 1");
    assert_eq!(shown.steps.len(), 4);
    assert_eq!(shown.steps[2].summary, "start of VM 'build-runner'");
    assert!(shown.is_consistent());
    assert_eq!(methods(&mock, before), Vec::<String>::new());
    assert!(approvals.pending().is_empty(), "the request was withdrawn");

    // Somebody rewrites the request on its way to the window, which then
    // approves what it was shown: that is not this plan, so nothing runs.
    let plan = c.ok("plan_propose", four_steps()).await;
    let id = plan["plan"].as_str().unwrap().to_owned();
    let tampering = {
        let approvals = approvals.clone();
        let id = id.clone();
        tokio::spawn(async move {
            let path = approvals.dir().join(format!("{id}.request.json"));
            loop {
                approvals.mark_alive().unwrap();
                if let Ok(text) = std::fs::read_to_string(&path) {
                    std::fs::write(&path, text.replace("build-runner", "db-01")).unwrap();
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            window_answers(approvals, true).await
        })
    };
    let msg = c.err("plan_execute", json!({"plan": id})).await;
    assert!(msg.contains("is for another plan than this one"), "{msg}");
    let shown = tampering.await.unwrap();
    assert!(!shown.is_consistent());
    assert_eq!(methods(&mock, before), Vec::<String>::new());
    assert_eq!(mock.vm_power_state("OpaqueRef:vm-db"), "Halted");

    // The window approves: the plan runs; and a single call the same way.
    let plan = c.ok("plan_propose", four_steps()).await;
    let id = plan["plan"].as_str().unwrap().to_owned();
    let window = tokio::spawn(window_answers(approvals.clone(), true));
    let r = c.ok("plan_execute", json!({"plan": id})).await;
    assert_eq!(r["status"], "completed", "{r}");
    window.await.unwrap();
    let window = tokio::spawn(window_answers(approvals.clone(), true));
    let r = c.ok("vm_start", json!({"vm": "db-01"})).await;
    assert_eq!(r["vm"]["power_state"], "Running");
    let shown = window.await.unwrap();
    assert!(shown.id.starts_with("call-"), "{}", shown.id);
    assert_eq!(shown.steps[0].tool, "vm_start");
    assert_eq!(shown.steps[0].arguments, json!({"vm": "db-01"}));

    let audit = c.audit_lines();
    let approvals_logged: Vec<&Value> = audit
        .iter()
        .filter(|l| l["tool"] == "plan_approval")
        .collect();
    let outcomes: Vec<&str> = approvals_logged
        .iter()
        .map(|l| l["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(
        outcomes,
        ["refused", "refused", "refused", "refused", "ok", "ok"]
    );
    assert!(
        approvals_logged[2]["detail"]
            .as_str()
            .unwrap()
            .contains("rejected it in the ReXen Center window")
    );
    assert!(
        approvals_logged[4]["detail"]
            .as_str()
            .unwrap()
            .contains("approved by the person (window)")
    );
    let _ = std::fs::remove_dir_all(&dir);
}
