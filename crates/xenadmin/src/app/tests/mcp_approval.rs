//! A plan an assistant proposes through the MCP server is approved, or
//! rejected, in the window: the real MCP server (in this process, over
//! in-memory pipes, against the mock) with `approval = "window"`, and
//! the window answering through the approvals folder, as the two
//! processes do.

use std::path::PathBuf;
use std::sync::Arc;

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};
use xapi_mock::MockServer;
use xen_core::{SavedServer, Store};
use xen_mcp::approval::Approvals;
use xen_mcp::{AuditLog, McpConfig, McpServer};

use super::*;
use crate::mcp_strings::mcp_strings;
use crate::mcp_ui::{DIALOG_ID, McpApprovalUi};

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "rexencenter-mcp-approval-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An MCP client over in-memory pipes.
struct Assistant {
    writer: WriteHalf<DuplexStream>,
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    next_id: i64,
}

impl Assistant {
    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let line =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        self.writer.write_all(line.as_bytes()).await.unwrap();
        self.writer.write_all(b"\n").await.unwrap();
        self.writer.flush().await.unwrap();
        let answer = self
            .lines
            .next_line()
            .await
            .unwrap()
            .expect("the server answers");
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    /// Calls a tool: `Ok` with its result, `Err` with its refusal.
    async fn call(&mut self, tool: &str, arguments: Value) -> Result<Value, String> {
        let r = self
            .request("tools/call", json!({"name": tool, "arguments": arguments}))
            .await;
        let text = r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        if r["result"]["isError"] == true {
            Err(text)
        } else {
            Ok(serde_json::from_str(&text).unwrap())
        }
    }
}

/// The MCP server on the mock, with approvals in the window, and its
/// client.
async fn assistant(mock: &MockServer, approvals: Approvals) -> (Arc<McpServer>, Assistant) {
    let endpoint = xapi::Endpoint::parse(&mock.address()).unwrap();
    let secrets = Arc::new(MemorySecretStore::new());
    secrets
        .set(
            &xen_core::secrets::account_for(xapi_mock::USERNAME, &endpoint),
            xapi_mock::PASSWORD,
        )
        .unwrap();
    let settings = Settings {
        servers: vec![SavedServer {
            address: endpoint.to_string(),
            username: xapi_mock::USERNAME.to_owned(),
            reconnect: false,
        }],
        ..Settings::default()
    };
    let store = Arc::new(Store::in_memory_with(settings, secrets));
    store.trust().trust(
        &mock.authority(),
        xapi::Fingerprint::of_der(&xapi_mock::certificate_der()),
    );
    let mut config = McpConfig::parse(&format!(
        "[writes]\nenabled = true\ngroups = [\"lifecycle\", \"snapshots\"]\napproval = \"window\"\n[writes.allow]\n\"{}\" = [\"build-runner\"]\n",
        mock.address()
    ))
    .unwrap();
    config.connect_wait_seconds = 10;
    config.operation_timeout_seconds = 30;
    config.approval_wait_seconds = 30;
    let options = BackendOptions {
        originator: "xenadmin-mcp-test".into(),
        updates_auto_check: false,
        store,
        event_timeout: 2.0,
        task_poll_interval: Duration::from_millis(50),
        ..Default::default()
    };
    let server =
        McpServer::start_with(options, config, AuditLog::disabled(), Some(approvals)).await;
    let (client_end, server_end) = tokio::io::duplex(1 << 20);
    let (server_read, server_write) = tokio::io::split(server_end);
    tokio::spawn(xen_mcp::protocol::serve(
        server_read,
        server_write,
        server.clone(),
    ));
    let (read, writer) = tokio::io::split(client_end);
    let mut a = Assistant {
        writer,
        lines: BufReader::new(read).lines(),
        next_id: 1,
    };
    a.request(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "Desk Assistant", "version": "3.0"}}),
    )
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let servers = a.call("list_servers", json!({})).await.unwrap();
        if servers["servers"][0]["status"] == "connected" {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{servers}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    (server, a)
}

fn plan() -> Value {
    json!({
        "title": "Start the build runner",
        "rationale": "the build queue is long",
        "steps": [
            {"tool": "vm_snapshot", "arguments": {"vm": "build-runner", "name": "before-start"}},
            {"tool": "vm_start", "arguments": {"vm": "build-runner"}}
        ]
    })
}

/// A window that answers the requests left in `approvals`.
fn window(
    runtime: &tokio::runtime::Runtime,
    approvals: Approvals,
) -> Harness<'static, XenAdminApp> {
    let mut h = app_harness_wrapped(runtime, Arc::new(Store::default()), move |app| {
        app.with_mcp_approvals(McpApprovalUi::new(approvals, None))
    });
    // The connect dialog opens on start; it is not part of this.
    let s = strings();
    step_until(&mut h, "connect dialog", |h| {
        h.query_by_label(s.connect_title).is_some()
    });
    h.state_mut().connect.open = false;
    h.step();
    h
}

fn click(h: &mut Harness<'_, XenAdminApp>, label: &str) {
    settle(h);
    h.get_by_label(label).click();
    h.step();
}

#[test]
fn a_plan_is_approved_and_rejected_in_the_window() {
    let runtime = runtime();
    let mock = runtime.block_on(MockServer::start(true));
    let dir = temp("flow");
    let approvals = Approvals::in_config_dir(&dir);
    // A window that runs before any MCP server asked writes nothing.
    let mut h = window(&runtime, approvals.clone());
    settle(&mut h);
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        !approvals.wanted(),
        "no folder until a server wants approvals"
    );
    let (server, mut a) = runtime.block_on(assistant(&mock, approvals.clone()));
    assert!(approvals.wanted());
    let s = mcp_strings();
    let before = mock.calls().len();
    let changes = |mock: &MockServer| -> Vec<String> {
        mock.calls()
            .into_iter()
            .skip(before)
            .filter(|m| m.starts_with("Async.VM."))
            .collect()
    };

    // Proposed, then run: the window asks.
    let proposed = runtime.block_on(a.call("plan_propose", plan())).unwrap();
    assert_eq!(proposed["approvable"], true, "{proposed}");
    let id = proposed["plan"].as_str().unwrap().to_owned();
    assert!(
        h.query_by_label(s.dialog_title).is_none(),
        "nothing asked yet"
    );
    let running = runtime.spawn(async move {
        let r = a.call("plan_execute", json!({"plan": id})).await;
        (a, r)
    });
    step_until(&mut h, "the approval dialog", |h| {
        h.query_by_label(s.dialog_title).is_some()
    });
    // Who asks, what and why, and each step in words.
    h.get_by_label(&fill(s.intro, &[("client", "Desk Assistant 3.0")]));
    h.get_by_label("Start the build runner");
    h.get_by_label(&fill(
        s.rationale,
        &[("rationale", "the build queue is long")],
    ));
    h.get_by_label("1. take the snapshot 'before-start' of VM 'build-runner'");
    h.get_by_label("2. start of VM 'build-runner'");
    h.get_by_label(&fill(s.creates, &[("what", "snapshot 'before-start'")]));
    h.get_by_label(s.footer);
    assert!(is_enabled(&h, s.approve));
    // The dialog fits its contents inside the main window.
    settle(&mut h);
    let rect = h
        .ctx
        .memory(|m| m.area_rect(egui::Id::unique(DIALOG_ID)))
        .expect("the dialog's area");
    assert!(rect.width() < 700.0 && rect.height() < 500.0, "{rect:?}");
    assert_eq!(
        changes(&mock),
        Vec::<String>::new(),
        "nothing ran while it waits"
    );
    assert!(!running.is_finished());

    click(&mut h, s.approve);
    let (mut a, result) = runtime.block_on(running).unwrap();
    let result = result.unwrap();
    assert_eq!(result["status"], "completed", "{result}");
    assert_eq!(changes(&mock), ["Async.VM.snapshot", "Async.VM.start"]);
    assert_eq!(mock.vm_power_state("OpaqueRef:vm-build"), "Running");
    step_until(&mut h, "the dialog to close", |h| {
        h.query_by_label(s.dialog_title).is_none()
    });

    // A single call is asked for the same way; rejected, nothing runs.
    let running = runtime.spawn(async move {
        let r = a
            .call(
                "vm_shutdown",
                json!({"vm": "build-runner", "force": true, "confirm": true}),
            )
            .await;
        (a, r)
    });
    step_until(&mut h, "the second request", |h| {
        h.query_by_label("1. forced shutdown of VM 'build-runner'")
            .is_some()
    });
    click(&mut h, s.reject);
    let (mut a, result) = runtime.block_on(running).unwrap();
    let refusal = result.unwrap_err();
    assert!(
        refusal.contains("the user rejected it in the ReXen Center window"),
        "{refusal}"
    );
    assert_eq!(changes(&mock).len(), 2, "nothing more ran");
    assert_eq!(mock.vm_power_state("OpaqueRef:vm-build"), "Running");

    // A request changed on its way cannot be approved in the window.
    let proposed = runtime
        .block_on(a.call(
            "plan_propose",
            json!({"title": "Stop it", "steps": [{"tool": "vm_shutdown", "arguments": {"vm": "build-runner", "force": true}}]}),
        ))
        .unwrap();
    let id = proposed["plan"].as_str().unwrap().to_owned();
    let request_file = approvals.dir().join(format!("{id}.request.json"));
    let tamper = {
        let path = request_file.clone();
        std::thread::spawn(move || {
            let deadline = Instant::now() + WAIT;
            loop {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    std::fs::write(&path, text.replace("\"force\": true", "\"force\": false"))
                        .unwrap();
                    return;
                }
                assert!(Instant::now() < deadline, "no request file");
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    let running = runtime.spawn(async move {
        let r = a.call("plan_execute", json!({"plan": id})).await;
        (a, r)
    });
    tamper.join().unwrap();
    step_until(&mut h, "the changed request", |h| {
        h.query_by_label(s.changed).is_some()
    });
    assert!(
        !is_enabled(&h, s.approve),
        "a changed request cannot be approved"
    );
    click(&mut h, s.reject);
    let (_a, result) = runtime.block_on(running).unwrap();
    assert!(result.is_err(), "{result:?}");
    assert_eq!(changes(&mock).len(), 2, "the changed plan did not run");
    assert_eq!(mock.vm_power_state("OpaqueRef:vm-build"), "Running");

    // A closed window no longer says it is there.
    drop(h);
    assert!(!approvals.window_alive());
    runtime.block_on(server.shutdown());
    let _ = std::fs::remove_dir_all(&dir);
}
