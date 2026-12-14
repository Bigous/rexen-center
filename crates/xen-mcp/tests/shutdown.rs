//! The server ends when its client closes the stream (stdin closed): the
//! `--mcp` process must not outlive its client.

mod common;

use std::time::Duration;

use common::{config, options, scratch, store_for};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use xapi_mock::MockServer;
use xen_mcp::{AuditLog, McpServer};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serving_ends_when_the_client_closes_its_end() {
    let mock = MockServer::start(true).await;
    let store = store_for(&mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, true);
    let audit = AuditLog::in_dir(&scratch("shutdown").join("logs")).unwrap();
    let server = McpServer::start(options(store), config(""), audit).await;
    let (client_end, server_end) = tokio::io::duplex(1 << 16);
    let (server_read, server_write) = tokio::io::split(server_end);
    let serving = tokio::spawn(xen_mcp::protocol::serve(
        server_read,
        server_write,
        server.clone(),
    ));
    let (read, mut write) = tokio::io::split(client_end);
    let mut lines = BufReader::new(read).lines();
    // A session that declared it can be asked questions, and made a call.
    for (id, method, params) in [
        (
            1,
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {"elicitation": {"form": {}}}, "clientInfo": {"name": "c", "version": "1"}}),
        ),
        (
            2,
            "tools/call",
            json!({"name": "list_servers", "arguments": {}}),
        ),
    ] {
        let line =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        write
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
        let answer = lines.next_line().await.unwrap().unwrap();
        assert!(answer.contains(&format!("\"id\":{id}")), "{answer}");
    }
    // The client goes away.
    write.shutdown().await.unwrap();
    drop(write);
    let ended = tokio::time::timeout(Duration::from_secs(10), serving).await;
    assert!(ended.is_ok(), "the server kept serving a client that left");
    ended.unwrap().unwrap().unwrap();
    assert!(
        lines.next_line().await.unwrap().is_none(),
        "the stream closed"
    );
    server.shutdown().await;
}
