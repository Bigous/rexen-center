//! The HTTP transport against the mock: who may connect, sessions, the
//! same scripted client as stdio, the approval asked through the stream
//! of the call that waits, TLS, and the end.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::http::{BOTH, Served, fixture, http_client, message};
use common::{config, new_calls, scratch, store_for, wait_until};
use serde_json::{Value, json};
use xapi_mock::MockServer;
use xen_core::{MemorySecretStore, SecretStore};
use xen_mcp::config::HttpConfig;
use xen_mcp::http::{Limits, Listener};
use xen_mcp::token::{TOKEN_ACCOUNT, TokenStore};
use xen_mcp::{AuditLog, HttpOptions};

fn writes(mock: &MockServer, extra: &str) -> String {
    format!(
        "[writes]\nenabled = true\n{extra}\n[writes.allow]\n\"{}\" = [\"build-runner\", \"db-01\"]\n",
        mock.address()
    )
}

async fn served(mock: &MockServer, text: &str, name: &str, limits: Limits) -> Served {
    let store = store_for(mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, true);
    Served::start_with(store, config(text), name, limits).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_scripted_client_reads_and_writes_over_http() {
    let mock = MockServer::start(true).await;
    let s = served(&mock, &writes(&mock, ""), "http-client", Limits::default()).await;
    let mut c = s.client().await;
    c.wait_connected().await;
    let tools = c.request("tools/list", json!({})).await;
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    let mut expected = xen_mcp::tools::READ_TOOLS.to_vec();
    expected.extend(xen_mcp::tools::WRITE_TOOLS);
    assert_eq!(names, expected);
    let vm = c.ok("get_vm", json!({"vm": "web-01"})).await;
    assert_eq!(vm["name"], "web-01");
    let server =
        xen_mcp::resources::encode(&xapi::Endpoint::parse(&mock.address()).unwrap().to_string());
    let pool = c
        .read_resource(&format!("rexencenter://server/{server}/pool"))
        .await;
    assert!(pool.is_object(), "{pool}");

    let before = mock.calls().len();
    let msg = c
        .err("vm_shutdown", json!({"vm": "web-01", "confirm": true}))
        .await;
    assert!(msg.contains("not in the write allow-list"), "{msg}");
    let msg = c.err("vm_start", json!({"vm": "build-runner"})).await;
    assert!(msg.contains("confirm: true"), "{msg}");
    assert_eq!(new_calls(&mock, before), Vec::<String>::new());

    let started = c
        .ok("vm_start", json!({"vm": "build-runner", "confirm": true}))
        .await;
    assert_eq!(started["vm"]["power_state"], "Running", "{started}");
    let audit = c.audit_lines();
    let last = audit.last().unwrap();
    assert_eq!(
        (&last["tool"], &last["outcome"]),
        (&json!("vm_start"), &json!("ok"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_client_with_the_token_and_no_foreign_origin_gets_in() {
    let mock = MockServer::start(true).await;
    let text = "[http]\nallowed_origins = [\"https://tools.example\"]\n";
    let limits = Limits {
        body: 2000,
        ..Limits::default()
    };
    let s = served(&mock, text, "http-door", limits).await;
    let ping = message(1, "ping", json!({}));
    let bare = || {
        s.http
            .post(&s.url)
            .header("accept", BOTH)
            .header("content-type", "application/json")
            .body(ping.clone())
    };
    for refused in [
        bare(),
        bare().bearer_auth("wrong"),
        bare().bearer_auth(format!("{}0", s.token)),
        bare().header("authorization", format!("Basic {}", s.token)),
        // The address is no place for it.
        s.http.post(format!("{}?token={}", s.url, s.token)),
        s.http.get(s.url.replace("/mcp", "/other")),
    ] {
        let r = refused.send().await.unwrap();
        assert_eq!(r.status(), 401);
        assert_eq!(r.headers()["www-authenticate"], "Bearer");
        assert!(!r.text().await.unwrap().contains(&s.token));
    }
    // A foreign origin, even with the token; a listed one passes.
    for (origin, status) in [
        ("https://evil.example", 403),
        ("null", 403),
        ("http://127.0.0.1", 403),
        ("https://tools.example", 400), // on to the missing session
    ] {
        let r = s.post().header("origin", origin).body(ping.clone());
        assert_eq!(r.send().await.unwrap().status(), status, "{origin}");
    }
    // Too large, with its length said first and without.
    let large = "x".repeat(2001);
    let r = s.post().body(large.clone()).send().await.unwrap();
    assert_eq!(r.status(), 413);
    assert_eq!(chunked(&s, &large).await, 413);
    assert_eq!(chunked(&s, "{}").await, 400);
}

/// The status of a `POST` whose body does not say its length.
async fn chunked(s: &Served, body: &str) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let host = s.url.strip_prefix("http://").unwrap().replace("/mcp", "");
    let mut stream = tokio::net::TcpStream::connect(&host).await.unwrap();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nhost: {host}\r\nauthorization: Bearer {}\r\naccept: */*\r\n\
         content-type: application/json\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n\
         {:x}\r\n{body}\r\n0\r\n\r\n",
        s.token,
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = [0u8; 12];
    stream.read_exact(&mut answer).await.unwrap();
    std::str::from_utf8(&answer[9..]).unwrap().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_endpoint_follows_the_specification() {
    let mock = MockServer::start(true).await;
    let s = served(&mock, "", "http-spec", Limits::default()).await;
    let ping = message(7, "ping", json!({}));
    let session = s.session().await;
    let status = async |r: reqwest::RequestBuilder| r.send().await.unwrap().status().as_u16();

    // Methods and paths.
    let r = s.http.get(&s.url).bearer_auth(&s.token);
    let r = r
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 405);
    assert_eq!(r.headers()["allow"], "POST, DELETE");
    let other = s.url.replace("/mcp", "/");
    assert_eq!(status(s.http.post(other).bearer_auth(&s.token)).await, 404);

    // Headers.
    let with = |name: &str, value: &str| {
        s.http
            .post(&s.url)
            .bearer_auth(&s.token)
            .header("mcp-session-id", &session)
            .header(name, value)
            .body(ping.clone())
    };
    let json_type = "application/json";
    assert_eq!(status(with("content-type", "text/plain")).await, 415);
    assert_eq!(status(with("x-none", "")).await, 415);
    let r = with("accept", json_type).header("content-type", json_type);
    assert_eq!(status(r).await, 406);

    // The session and its revision.
    let ask = || s.post().body(ping.clone());
    assert_eq!(status(ask()).await, 400);
    assert_eq!(status(ask().header("mcp-session-id", "unknown")).await, 404);
    let mine = || ask().header("mcp-session-id", &session);
    assert_eq!(status(mine()).await, 200);
    for (version, expected) in [
        ("2025-11-25", 200),
        ("2025-06-18", 400),
        ("1999-01-01", 400),
    ] {
        let r = mine().header("mcp-protocol-version", version);
        assert_eq!(status(r).await, expected, "{version}");
    }
    let r: Value =
        serde_json::from_str(&mine().send().await.unwrap().text().await.unwrap()).unwrap();
    assert_eq!(r, json!({"jsonrpc": "2.0", "id": 7, "result": {}}));

    // Bodies.
    let send = |body: &str| {
        s.post()
            .header("mcp-session-id", &session)
            .body(body.to_owned())
    };
    assert_eq!(status(send("{oops")).await, 400);
    assert_eq!(status(send(&format!("[{ping}]"))).await, 400);
    let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
    assert_eq!(status(send(note)).await, 202);
    let init = message(1, "initialize", json!({}));
    assert_eq!(status(send(&init)).await, 400, "initialized twice");

    // The end of the session.
    let end = |id: &str| {
        let r = s.http.delete(&s.url).bearer_auth(&s.token);
        r.header("mcp-session-id", id.to_owned())
    };
    assert_eq!(
        status(s.http.delete(&s.url).bearer_auth(&s.token)).await,
        400
    );
    assert_eq!(status(end(&session)).await, 204);
    assert_eq!(status(mine()).await, 404);
    assert_eq!(status(end(&session)).await, 404);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sessions_are_limited_and_keep_their_plans_apart() {
    let mock = MockServer::start(true).await;
    let text = writes(&mock, "groups = [\"snapshots\"]");
    let limits = Limits {
        sessions: 2,
        session_idle: Duration::from_millis(1500),
        ..Limits::default()
    };
    let s = served(&mock, &text, "http-sessions", limits).await;
    let mut a = s.client().await;
    a.wait_connected().await;
    let mut b = s.client().await;
    let plan = json!({"title": "t", "steps": [{"tool": "vm_snapshot", "arguments": {"vm": "db-01", "name": "s"}}]});
    let first = a.ok("plan_propose", plan.clone()).await["plan"].clone();
    // Another session neither sees the plan nor runs it.
    assert_eq!(b.ok("plan_list", json!({})).await["count"], 0);
    let run = json!({"plan": first, "confirm": true});
    let msg = b.err("plan_execute", run.clone()).await;
    assert!(msg.contains("no plan has the id"), "{msg}");
    let second = b.ok("plan_propose", plan).await["plan"].clone();
    assert_ne!(first, second, "ids are unique across sessions");

    // Both sessions are in use: no third one, until one has been idle.
    let r = s.initialize().await;
    assert_eq!(r.status(), 503);
    assert!(r.headers().get("mcp-session-id").is_none());
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert_eq!(a.ok("plan_execute", run).await["status"], "completed");
    s.session().await;
    // `b` had been idle the longest; `a` is still there.
    assert_eq!(a.ok("plan_list", json!({})).await["count"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_client_is_asked_on_the_stream_of_its_call() {
    let mock = MockServer::start(true).await;
    let text = writes(&mock, "approval = \"client\"");
    let s = served(&mock, &text, "http-approval", Limits::default()).await;
    let mut c = s.client().await;
    c.wait_connected().await;
    // A client that cannot ask is told so.
    let start = json!({"vm": "build-runner"});
    let msg = c.err("vm_start", start.clone()).await;
    assert!(msg.contains("did not declare the elicitation"), "{msg}");
    c.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"elicitation": {}},
            "clientInfo": {"name": "Asking Client", "version": "2.1"}
        }),
    )
    .await;

    let before = mock.calls().len();
    let no = json!({"action": "decline"});
    let (error, value, asked) = c.call_answering("vm_start", start.clone(), no).await;
    assert!(
        error && value.as_str().unwrap().contains("did not approve"),
        "{value}"
    );
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["method"], "elicitation/create");
    assert_eq!(new_calls(&mock, before), Vec::<String>::new());

    let yes = json!({"action": "accept", "content": {"approve": true}});
    let (error, value, asked) = c.call_answering("vm_start", start, yes).await;
    assert!(!error, "{value}");
    assert_eq!(asked.len(), 1);
    assert_eq!(value["vm"]["power_state"], "Running");
}

/// An answer from another session, or a client that goes away while its
/// person is asked, approves nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_is_answered_by_its_own_session_only() {
    let mock = MockServer::start(true).await;
    let text = writes(&mock, "approval = \"client\"");
    let s = served(&mock, &text, "http-gone", Limits::default()).await;
    let mut other = s.client().await;
    other.wait_connected().await;
    let params = json!({
        "protocolVersion": "2025-11-25",
        "capabilities": {"elicitation": {"form": {}}},
        "clientInfo": {"name": "gone", "version": "1"}
    });
    let r = s
        .post()
        .body(message(1, "initialize", params))
        .send()
        .await
        .unwrap();
    let id = r.headers()["mcp-session-id"].to_str().unwrap().to_owned();
    let before = mock.calls().len();
    let call = json!({"name": "vm_start", "arguments": {"vm": "build-runner"}});
    let mut stream = s
        .post()
        .header("mcp-session-id", &id)
        .body(message(2, "tools/call", call))
        .send()
        .await
        .unwrap();
    assert_eq!(stream.headers()["content-type"], "text/event-stream");
    let event = stream.chunk().await.unwrap().unwrap();
    let event = std::str::from_utf8(&event).unwrap();
    let asked: Value = serde_json::from_str(event.trim().split_once("data: ").unwrap().1).unwrap();
    assert_eq!(asked["params"]["mode"], "form");
    // The bridge checks that it is accepted (202); it goes nowhere.
    let yes = json!({"action": "accept", "content": {"approve": true}});
    other
        .send_line(&json!({"jsonrpc": "2.0", "id": asked["id"], "result": yes}).to_string())
        .await;
    other.ok("list_servers", json!({})).await;
    assert_eq!(new_calls(&mock, before), Vec::<String>::new());
    drop(stream);
    wait_until("the refusal", || {
        other.audit_text().contains("the client is gone")
    })
    .await;
    assert_eq!(new_calls(&mock, before), Vec::<String>::new());
    assert_eq!(mock.vm_power_state("OpaqueRef:vm-build"), "Halted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_result_comes_on_a_stream_and_survives_a_lost_connection() {
    let mock = MockServer::start(true).await;
    let limits = Limits {
        json_wait: Duration::from_millis(50),
        keep_alive: Duration::from_millis(50),
        ..Limits::default()
    };
    let s = served(&mock, &writes(&mock, ""), "http-slow", limits).await;
    let mut c = s.client().await;
    c.wait_connected().await;
    let id = s.session().await;
    let call = |tool: &str| {
        let params = json!({"name": tool, "arguments": {"vm": "build-runner", "confirm": true}});
        s.post()
            .header("mcp-session-id", &id)
            .body(message(5, "tools/call", params))
    };
    let r = call("vm_start").send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    let text = r.text().await.unwrap();
    assert!(text.starts_with(": waiting\n\n"), "{text}");
    let last = text
        .trim_end()
        .rsplit_once("event: message\ndata: ")
        .unwrap()
        .1;
    let result: Value = serde_json::from_str(last).unwrap();
    assert_eq!(
        (&result["id"], &result["result"]["isError"]),
        (&json!(5), &json!(false))
    );

    // The connection is lost: the operation is not.
    drop(call("vm_suspend").send().await.unwrap());
    wait_until("the end of the operation", || {
        c.audit_lines()
            .iter()
            .any(|l| l["tool"] == "vm_suspend" && l["outcome"] == "ok")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replaced_token_stops_working_at_once() {
    let mock = MockServer::start(true).await;
    let s = served(&mock, "", "http-rotate", Limits::default()).await;
    let session = s.session().await;
    let ping = |token: &str| {
        s.http
            .post(&s.url)
            .bearer_auth(token)
            .header("accept", BOTH)
            .header("content-type", "application/json")
            .header("mcp-session-id", &session)
            .body(message(1, "ping", json!({})))
    };
    assert_eq!(ping(&s.token).send().await.unwrap().status(), 200);
    let new = TokenStore::new(s.secrets.clone()).rotate().unwrap();
    assert_eq!(ping(&s.token).send().await.unwrap().status(), 401);
    assert_eq!(ping(&new).send().await.unwrap().status(), 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_machines_need_the_switch_and_tls() {
    let any = "0.0.0.0:0".parse().unwrap();
    let mut http = HttpConfig::default();
    let e = Listener::bind(any, &http).await.unwrap_err();
    assert!(e.contains("allow_remote = true"), "{e}");
    http.allow_remote = true;
    let e = Listener::bind(any, &http).await.unwrap_err();
    assert!(e.contains("`cert` and `key`"), "{e}");
    // A key that is not one, named without its content.
    http.cert = Some(fixture("mock-server.cert.pem"));
    http.key = Some(fixture("records.json"));
    let e = Listener::bind(any, &http).await.unwrap_err();
    assert!(e.contains("records.json: not a readable PEM key"), "{e}");
    http.key = Some(fixture("mock-server.key.pem"));

    let mock = MockServer::start(true).await;
    let store = store_for(&mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, true);
    let mut config = config("");
    config.http = http;
    let s = Served::start_at(any, store, config, "http-tls", Limits::default()).await;
    assert!(s.url.starts_with("https://"), "{}", s.url);
    let mut c = s.client().await;
    c.wait_connected().await;
    assert_eq!(
        c.ok("get_vm", json!({"vm": "web-01"})).await["name"],
        "web-01"
    );
    // Nothing is answered in the clear.
    let clear = s.http.get(s.url.replace("https:", "http:"));
    assert!(clear.bearer_auth(&s.token).send().await.is_err());
}

/// What `--mcp --http` runs: it makes the token, says where it listens,
/// and logs out when it is told to stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_server_makes_its_token_and_logs_out_at_the_end() {
    let mock = MockServer::start(true).await;
    let store = store_for(&mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, true);
    let secrets = Arc::new(MemorySecretStore::new());
    let audit = AuditLog::in_dir(&scratch("http-run").join("logs")).unwrap();
    let (ready, url) = tokio::sync::oneshot::channel();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(xen_mcp::run_http(
        HttpOptions {
            address: "127.0.0.1:0".parse().unwrap(),
            token: TokenStore::new(secrets.clone()),
            ready: move |url: &str| ready.send(url.to_owned()).unwrap(),
        },
        store,
        "xen-mcp-tests".into(),
        config(""),
        audit,
        None,
        async {
            let _ = stopped.await;
        },
    ));
    let url = url.await.unwrap();
    assert_eq!(secrets.accounts(), [TOKEN_ACCOUNT]);
    let token = secrets.get(TOKEN_ACCOUNT).unwrap().unwrap();
    let r = http_client()
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 405);
    wait_until("the login", || {
        mock.calls().iter().any(|c| c.starts_with("session.login"))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    stop.send(()).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(15), running).await;
    ended.expect("it stops").unwrap().unwrap();
    assert!(mock.calls().iter().any(|c| c == "session.logout"));
    assert!(http_client().get(&url).send().await.is_err());
}
