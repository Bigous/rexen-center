//! The audit log has a line for every dry run, proposal, approval,
//! rejection and step of a plan, and no secret reaches it, a result or
//! the trace log (captured at TRACE level).

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::{Client, config, store_for};
use serde_json::{Value, json};
use xapi_mock::MockServer;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plans_and_approvals_are_audited_and_no_secret_leaks() {
    let captured = Captured::default();
    let writer = captured.clone();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("trace"))
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .init();

    let mock = MockServer::start(true).await;
    let store = store_for(&mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, true);
    let text = format!(
        "[writes]\nenabled = true\ngroups = [\"lifecycle\", \"snapshots\", \"config\"]\napproval = \"client\"\n[writes.allow]\n\"{}\" = [\"build-runner\"]\n",
        mock.address()
    );
    let mut c = Client::start(store, config(&text), "audit-plans").await;
    c.wait_connected().await;
    c.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {"elicitation": {}}, "clientInfo": {"name": "c", "version": "1"}}),
    )
    .await;
    let waited = c.audit_lines().len();
    let yes = json!({"action": "accept", "content": {"approve": true}});
    let no = json!({"action": "decline"});

    // A dry run.
    c.ok("vm_start", json!({"vm": "build-runner", "dry_run": true}))
        .await;
    // A proposal whose step carries secrets as arguments: refused, and
    // redacted wherever it is written.
    let bad = c
        .ok(
            "plan_propose",
            json!({"title": "t", "steps": [{"tool": "vm_start", "arguments": {
                "vm": "build-runner",
                "password": xapi_mock::PASSWORD,
                "session_id": "OpaqueRef:mock-session-1"
            }}]}),
        )
        .await;
    assert_eq!(bad["approvable"], false);
    assert_eq!(bad["steps"][0]["arguments"]["password"], "[redacted]");
    // A plan rejected, then one approved and run; a single call rejected.
    let steps = json!([
        {"tool": "vm_snapshot", "arguments": {"vm": "build-runner", "name": "s1"}},
        {"tool": "vm_start", "arguments": {"vm": "build-runner"}}
    ]);
    let plan = c
        .ok(
            "plan_propose",
            json!({"title": "Start it", "rationale": "needed", "steps": steps}),
        )
        .await;
    let (error, _, _) = c
        .call_answering("plan_execute", json!({"plan": plan["plan"]}), no.clone())
        .await;
    assert!(error);
    let plan = c
        .ok(
            "plan_propose",
            json!({"title": "Start it", "rationale": "needed", "steps": steps}),
        )
        .await;
    let (error, value, _) = c
        .call_answering("plan_execute", json!({"plan": plan["plan"]}), yes)
        .await;
    assert!(!error, "{value}");
    let (error, _, _) = c
        .call_answering(
            "vm_shutdown",
            json!({"vm": "build-runner", "force": true}),
            no,
        )
        .await;
    assert!(error);

    let audit = c.audit_lines();
    let mine: Vec<(&str, &str)> = audit[waited..]
        .iter()
        .map(|l| (l["tool"].as_str().unwrap(), l["outcome"].as_str().unwrap()))
        .collect();
    assert_eq!(
        mine,
        [
            ("vm_start", "dry_run"),
            ("plan_propose", "ok"),
            ("plan_propose", "ok"),
            ("plan_approval", "refused"),
            ("plan_execute", "refused"),
            ("plan_propose", "ok"),
            ("plan_approval", "ok"),
            ("vm_snapshot", "ok"),
            ("vm_start", "ok"),
            ("plan_execute", "ok"),
            ("plan_approval", "refused"),
            ("vm_shutdown", "refused"),
        ],
        "{:#?}",
        &audit[waited..]
    );
    let lines = &audit[waited..];
    assert_eq!(
        lines[1]["arguments"]["steps"][0]["arguments"]["password"],
        "[redacted]"
    );
    assert_eq!(
        lines[1]["arguments"]["steps"][0]["arguments"]["session_id"],
        "[redacted]"
    );
    // The approval and the rejection carry the plan's content.
    for i in [3, 6] {
        let a: &Value = &lines[i]["arguments"];
        assert_eq!(a["title"], "Start it");
        assert_eq!(a["rationale"], "needed");
        assert_eq!(a["steps"], steps);
        assert_eq!(a["hash"].as_str().unwrap().len(), 64);
        assert_eq!(lines[i]["target"]["id"], a["plan"]);
    }
    assert!(
        lines[3]["detail"]
            .as_str()
            .unwrap()
            .contains("did not approve")
    );
    assert_eq!(lines[10]["arguments"]["steps"][0]["tool"], "vm_shutdown");
    for line in lines {
        assert!(line["time"].as_str().unwrap().ends_with('Z'));
        assert!(line["duration_ms"].is_u64());
    }

    // No secret anywhere.
    c.server.shutdown().await;
    let logs = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    let responses: Vec<&String> = c
        .received
        .iter()
        // What the server wrote: not the client's own answers.
        .collect();
    let responses = responses
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let audit_text = c.audit_text();
    assert!(logs.contains("xapi call"), "the trace log was captured");
    for (what, text) in [
        ("trace log", &logs),
        ("responses", &responses),
        ("audit log", &audit_text),
    ] {
        assert!(
            !text.contains(xapi_mock::PASSWORD),
            "password in the {what}"
        );
        assert!(
            !text.contains("mock-session"),
            "session reference in the {what}"
        );
    }
}
