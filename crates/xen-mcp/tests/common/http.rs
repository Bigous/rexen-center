//! The HTTP transport under test, and a bridge that lets the scripted
//! client of stdio talk through it: each line it writes is a `POST`, and
//! each message of the answers comes back as a line.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::{RequestBuilder, Response};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::oneshot;
use xen_core::{MemorySecretStore, Store};
use xen_mcp::http::{Limits, Listener};
use xen_mcp::token::{TokenGuard, TokenStore};
use xen_mcp::{AuditLog, McpConfig, McpServer};

use super::{Client, options, scratch};

pub const BOTH: &str = "application/json, text/event-stream";

/// A server on a port of its own.
pub struct Served {
    pub url: String,
    pub http: reqwest::Client,
    pub server: Arc<McpServer>,
    pub secrets: Arc<MemorySecretStore>,
    pub token: String,
    pub audit_dir: PathBuf,
    pub stop: Option<oneshot::Sender<()>>,
    pub serving: tokio::task::JoinHandle<()>,
}

/// A file of the mock's certificate fixtures.
pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

pub fn http_client() -> reqwest::Client {
    // Fails when another test of this program was first: the same one.
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .no_proxy()
        // The fixture certificate is self-signed.
        .tls_danger_accept_invalid_certs(true)
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap()
}

impl Served {
    pub async fn start(store: Arc<Store>, config: McpConfig, name: &str) -> Self {
        Self::start_with(store, config, name, Limits::default()).await
    }

    pub async fn start_with(
        store: Arc<Store>,
        config: McpConfig,
        name: &str,
        limits: Limits,
    ) -> Self {
        let address: SocketAddr = "127.0.0.1:0".parse().unwrap();
        Self::start_at(address, store, config, name, limits).await
    }

    pub async fn start_at(
        address: SocketAddr,
        store: Arc<Store>,
        config: McpConfig,
        name: &str,
        limits: Limits,
    ) -> Self {
        let listener = Listener::bind(address, &config.http).await.unwrap();
        let url = listener.url().replace("0.0.0.0", "127.0.0.1");
        let secrets = Arc::new(MemorySecretStore::new());
        let token = TokenStore::new(secrets.clone()).load_or_create().unwrap();
        // The keyring is asked every time, so a change shows at once.
        let guard = TokenGuard::open(TokenStore::new(secrets.clone()), Duration::ZERO)
            .await
            .unwrap();
        let audit_dir = scratch(name).join("logs");
        let audit = AuditLog::in_dir(&audit_dir).unwrap();
        let server = McpServer::start_with(options(store), config, audit, None).await;
        let (stop, stopped) = oneshot::channel::<()>();
        let serving = tokio::spawn(listener.serve(server.clone(), guard, limits, async {
            let _ = stopped.await;
        }));
        Self {
            url,
            http: http_client(),
            server,
            secrets,
            token,
            audit_dir,
            stop: Some(stop),
            serving,
        }
    }

    /// A `POST` with every header a client sends before it has a session.
    pub fn post(&self) -> RequestBuilder {
        self.http
            .post(&self.url)
            .bearer_auth(&self.token)
            .header("accept", BOTH)
            .header("content-type", "application/json")
    }

    /// Opens a session; its id.
    pub async fn session(&self) -> String {
        let r = self.initialize().await;
        assert_eq!(r.status(), 200);
        r.headers()["mcp-session-id"].to_str().unwrap().to_owned()
    }

    pub async fn initialize(&self) -> Response {
        let params = json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "raw", "version": "1"}
        });
        self.post()
            .body(message(1, "initialize", params))
            .send()
            .await
            .unwrap()
    }

    /// The scripted client, in a session of its own.
    pub async fn client(&self) -> Client {
        let (client_end, bridge_end) = tokio::io::duplex(1 << 22);
        tokio::spawn(bridge(
            bridge_end,
            self.http.clone(),
            self.url.clone(),
            self.token.clone(),
        ));
        Client::attach(client_end, self.server.clone(), self.audit_dir.clone()).await
    }
}

pub fn message(id: i64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

async fn bridge(end: DuplexStream, http: reqwest::Client, url: String, token: String) {
    let (read, mut write) = tokio::io::split(end);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            write
                .write_all(format!("{line}\n").as_bytes())
                .await
                .unwrap();
        }
    });
    let session = Arc::new(Mutex::new(None::<String>));
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let message: Value = serde_json::from_str(&line).unwrap();
        let first = message["method"] == "initialize";
        let mut post = http
            .post(&url)
            .bearer_auth(&token)
            .header("accept", BOTH)
            .header("content-type", "application/json")
            .body(line);
        if !first {
            let id = session.lock().unwrap().clone().unwrap();
            post = post
                .header("mcp-session-id", id)
                .header("mcp-protocol-version", "2025-06-18");
        }
        let (tx, session) = (tx.clone(), session.clone());
        let is_request = message.get("method").is_some() && message.get("id").is_some();
        let exchange = async move {
            let r = post.send().await.unwrap();
            if !is_request {
                assert_eq!(r.status(), 202);
                assert!(r.bytes().await.unwrap().is_empty());
                return;
            }
            assert_eq!(r.status(), 200);
            if let Some(id) = r.headers().get("mcp-session-id") {
                *session.lock().unwrap() = Some(id.to_str().unwrap().to_owned());
            }
            each_message(r, |m| {
                let _ = tx.send(m);
            })
            .await;
        };
        // A question of the server is answered while its request waits.
        if first || !is_request {
            exchange.await;
        } else {
            tokio::spawn(exchange);
        }
    }
}

/// The messages of an answer, JSON or SSE, as they come.
pub async fn each_message(mut r: Response, mut got: impl FnMut(String)) {
    if r.headers()["content-type"] == "application/json" {
        got(r.text().await.unwrap());
        return;
    }
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    let mut buffer = String::new();
    while let Some(chunk) = r.chunk().await.unwrap() {
        buffer.push_str(std::str::from_utf8(&chunk).unwrap());
        while let Some(end) = buffer.find("\n\n") {
            let event: String = buffer.drain(..end + 2).collect();
            if let Some(data) = event.trim_end().strip_prefix("event: message\ndata: ") {
                got(data.to_owned());
            } else {
                assert_eq!(event, ": waiting\n\n");
            }
        }
    }
    assert!(buffer.is_empty(), "{buffer}");
}
