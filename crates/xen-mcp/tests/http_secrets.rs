//! Over HTTP the bearer token and the session ids reach no log (captured
//! at TRACE level), audit line or response; nor do the password and the
//! server's session reference.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::http::{Served, message};
use common::{config, store_for};
use serde_json::json;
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
async fn the_token_and_the_session_ids_leak_nowhere() {
    let captured = Captured::default();
    let writer = captured.clone();
    tracing_subscriber::fmt()
        // The test's own HTTP client is in this process: not its log.
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            "trace,reqwest=off,hyper_util::client=off",
        ))
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .init();
    let mock = MockServer::start(true).await;
    let store = store_for(&mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, true);
    let s = Served::start(store, config(""), "http-secrets").await;
    let mut c = s.client().await;
    c.wait_connected().await;
    c.ok("list_vms", json!({})).await;
    c.err("get_vm", json!({"vm": "none", "token": s.token.as_str()}))
        .await;
    let session = s.session().await;
    let mut responses = c.received.join("\n");
    for r in [
        s.post().body("{"),
        s.post().header("origin", "https://evil.example"),
        s.post()
            .header("mcp-session-id", format!("{session}0"))
            .body(message(1, "ping", json!({}))),
        s.post()
            .header("mcp-session-id", &session)
            .body(message(1, "nope", json!({}))),
        s.http.post(&s.url).bearer_auth(format!("{}0", s.token)),
        s.http
            .delete(&s.url)
            .bearer_auth(&s.token)
            .header("mcp-session-id", &session),
    ] {
        responses.push_str(&r.send().await.unwrap().text().await.unwrap());
    }
    s.server.shutdown().await;
    let logs = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("MCP request without the right token refused"));
    let audit = c.audit_text();
    assert!(audit.contains("[redacted]"), "{audit}");
    for (place, text) in [("log", &logs), ("audit", &audit), ("responses", &responses)] {
        for (what, secret) in [
            ("token", s.token.as_str()),
            ("session id", session.as_str()),
            ("password", xapi_mock::PASSWORD),
            ("session reference", "mock-session"),
        ] {
            let leak = text.lines().find(|l| l.contains(secret));
            assert!(leak.is_none(), "{what} in the {place}: {leak:?}");
        }
    }
}
