//! The Model Context Protocol: the request handler both transports use, and
//! the stdio transport, JSON-RPC 2.0 messages over a byte stream, one per
//! line ([`crate::http`] is the other one). Requests are handled concurrently
//! (a write tool waiting for its operation does not hold up a list), and
//! responses are written whole, one per line, as they are ready.
//!
//! Handled: `initialize`, `ping`, `tools/list`, `tools/call`,
//! `resources/list`, `resources/templates/list`, `resources/read`;
//! notifications are accepted and ignored. Batches (allowed by the
//! 2025-03-26 revision only) are refused.
//!
//! The server sends one kind of request of its own, `elicitation/create`
//! (2025-06-18 on), to ask the person to approve a change when the
//! configuration says `approval = "client"`, and only to a client that
//! declared the capability ([`Peer`]).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use xen_core::branding;

use crate::server::{Args, Call, McpServer, SessionState, ToolError};

/// Revisions this server speaks, newest first.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub(crate) const PARSE_ERROR: i64 = -32700;
pub(crate) const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
/// MCP's "resource not found".
const RESOURCE_NOT_FOUND: i64 = -32002;
/// JSON-RPC internal error: the server could not answer (not connected…).
const INTERNAL_ERROR: i64 = -32603;

/// What the server tells the client about itself (MCP `instructions`).
fn instructions(approval: crate::config::Approval) -> String {
    format!(
        "Manages XCP-ng / XenServer pools through the {} console's saved servers. \
Read tools answer from a live cache and change nothing. Objects are named by UUID or exact name. \
Write tools exist only when enabled in mcp.toml, in the groups it lists, touch only the VMs its rules allow \
(and only the SRs, networks and hosts it allows as targets), and run only once the user agreed: {}. \
Any write tool says what it would do, and changes nothing, with dry_run: true. \
Several changes go in one plan (plan_propose, then plan_execute), which the user approves as a whole.",
        branding::PRODUCT_NAME,
        match approval {
            crate::config::Approval::Confirm => "pass confirm: true after asking",
            crate::config::Approval::Client =>
                "this client is asked to show the change for approval",
            crate::config::Approval::Window =>
                "the change is shown for approval in the ReXen Center window",
        }
    )
}

/// A JSON-RPC error.
pub(crate) struct RpcError {
    code: i64,
    message: String,
}

impl RpcError {
    pub(crate) fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// The MCP client at the other end, and the way to send it a request: the
/// one pipe of stdio, or the stream answering one HTTP `POST`.
#[derive(Debug)]
pub struct Peer {
    tx: mpsc::UnboundedSender<String>,
    client: Arc<Client>,
}

/// What a session's client said about itself, and the server's requests it
/// has not answered yet.
#[derive(Debug)]
struct Client {
    waiting: Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    next: AtomicU64,
    /// `clientInfo.name` (and version) of `initialize`.
    name: Mutex<String>,
    /// The client declared the elicitation capability, in form mode:
    /// `Some(true)` when it names its modes (2025-11-25 on).
    elicitation: Mutex<Option<bool>>,
}

impl Default for Client {
    fn default() -> Self {
        Self {
            waiting: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
            name: Mutex::new("an MCP client".to_owned()),
            elicitation: Mutex::new(None),
        }
    }
}

impl Peer {
    /// The client's name, for the person who approves what it asks.
    pub fn name(&self) -> String {
        self.client
            .name
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether the client can ask the person a question for the server.
    pub fn can_elicit(&self) -> bool {
        self.client
            .elicitation
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    /// Whether the client names elicitation modes (so a request says
    /// `mode: "form"`; a 2025-06-18 client knows no such field).
    pub fn names_modes(&self) -> bool {
        *self
            .client
            .elicitation
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            == Some(true)
    }

    /// Sends the client a request and waits for its result.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        wait: Duration,
    ) -> Result<Value, String> {
        let id = format!(
            "server-{}",
            self.client.next.fetch_add(1, Ordering::Relaxed)
        );
        let (tx, rx) = oneshot::channel();
        self.client
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), tx);
        let line =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        // A closed HTTP stream cannot bring the question to the person.
        let answer = if self.tx.send(line).is_err() {
            None
        } else {
            tokio::select! {
                answer = tokio::time::timeout(wait, rx) => Some(answer),
                () = self.tx.closed() => None,
            }
        };
        self.client
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&id);
        match answer {
            Some(Ok(Ok(result))) => result,
            None | Some(Ok(Err(_))) => Err("the client is gone".into()),
            Some(Err(_)) => Err(format!("no answer in {} s", wait.as_secs())),
        }
    }
}

impl Client {
    fn learn(&self, params: &Map<String, Value>) {
        if let Some(info) = params.get("clientInfo") {
            let name = info.get("name").and_then(Value::as_str).unwrap_or_default();
            let version = info
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // Shown to the person, so nothing but plain text of a
            // reasonable length.
            let text: String = format!("{name} {version}")
                .chars()
                .filter(|c| !c.is_control())
                .take(80)
                .collect();
            if !text.trim().is_empty() {
                *self.name.lock().unwrap_or_else(PoisonError::into_inner) = text.trim().to_owned();
            }
        }
        // `{}` means form mode (2025-06-18, and 2025-11-25 for
        // compatibility); with sub-capabilities, `form` must be one.
        let elicitation = params
            .get("capabilities")
            .and_then(|c| c.get("elicitation"))
            .and_then(Value::as_object)
            .filter(|e| e.is_empty() || e.contains_key("form"))
            .map(|e| e.contains_key("form"));
        *self
            .elicitation
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = elicitation;
    }

    /// A response of the client to a request of ours.
    fn answered(&self, message: &Map<String, Value>) {
        let Some(id) = message.get("id").and_then(Value::as_str) else {
            return;
        };
        let Some(tx) = self
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id)
        else {
            return;
        };
        let outcome = match (message.get("result"), message.get("error")) {
            (Some(result), _) => Ok(result.clone()),
            (None, Some(error)) => Err(error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("the client answered with an error")
                .to_owned()),
            (None, None) => Err("the client's answer has no result".to_owned()),
        };
        let _ = tx.send(outcome);
    }
}

/// The session: its negotiated revision, its client and what it gathered.
#[derive(Debug, Default)]
pub(crate) struct Session {
    version: Mutex<Option<String>>,
    client: Arc<Client>,
    state: Arc<SessionState>,
}

impl Session {
    /// The session's client, reached through `tx`.
    pub(crate) fn peer(&self, tx: mpsc::UnboundedSender<String>) -> Arc<Peer> {
        Arc::new(Peer {
            tx,
            client: self.client.clone(),
        })
    }

    /// The negotiated revision, once initialized.
    pub(crate) fn version(&self) -> Option<String> {
        self.version
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// A response of the client to a request of ours.
    pub(crate) fn answered(&self, message: &Map<String, Value>) {
        self.client.answered(message);
    }

    /// Whether results may carry `structuredContent` (2025-06-18 on).
    fn structured(&self) -> bool {
        self.version
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_deref()
            .is_none_or(|v| v >= "2025-06-18")
    }
}

/// Serves MCP on `reader`/`writer` until the reader ends; then waits for
/// the requests still running.
pub async fn serve<R, W>(reader: R, writer: W, server: Arc<McpServer>) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let writer_task = tokio::spawn(async move {
        let mut writer = writer;
        while let Some(line) = rx.recv().await {
            writer.write_all(line.as_bytes()).await?;
            writer.write_all(b"\n").await?;
            writer.flush().await?;
        }
        Ok::<(), std::io::Error>(())
    });
    let session = Arc::new(Session::default());
    let peer = session.peer(tx.clone());
    let mut lines = BufReader::new(reader).lines();
    let mut tasks = tokio::task::JoinSet::new();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let _ = tx.send(error_response(
                    &Value::Null,
                    &RpcError::new(PARSE_ERROR, format!("parse error: {e}")),
                ));
                continue;
            }
        };
        let Some(obj) = message.as_object() else {
            let _ = tx.send(error_response(
                &Value::Null,
                &RpcError::new(
                    INVALID_REQUEST,
                    "batches and non-object messages are not supported",
                ),
            ));
            continue;
        };
        let Some(method) = obj.get("method").and_then(Value::as_str).map(str::to_owned) else {
            // A response to a request of ours.
            session.answered(obj);
            continue;
        };
        let Some(id) = obj.get("id").cloned() else {
            tracing::debug!(%method, "notification");
            continue;
        };
        let params = obj.get("params").cloned().unwrap_or(Value::Null);
        let (server, session, peer) = (server.clone(), session.clone(), peer.clone());
        tasks.spawn(async move {
            let line = respond(&server, &session, &peer, &id, &method, params).await;
            let _ = peer.tx.send(line);
        });
        while tasks.try_join_next().is_some() {}
    }
    while tasks.join_next().await.is_some() {}
    // The peer holds a sender too: the writer ends once every sender is
    // gone.
    drop(peer);
    drop(tx);
    writer_task.await.map_err(std::io::Error::other)?
}

/// Handles one request; the whole response message, as text.
pub(crate) async fn respond(
    server: &McpServer,
    session: &Session,
    peer: &Arc<Peer>,
    id: &Value,
    method: &str,
    params: Value,
) -> String {
    match handle(server, session, peer, method, params).await {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
        Err(e) => error_response(id, &e),
    }
}

pub(crate) fn error_response(id: &Value, e: &RpcError) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": e.code, "message": e.message}}).to_string()
}

async fn handle(
    server: &McpServer,
    session: &Session,
    peer: &Arc<Peer>,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    let empty = Map::new();
    let params_obj = match &params {
        Value::Object(m) => m,
        Value::Null => &empty,
        _ => return Err(RpcError::new(INVALID_PARAMS, "params must be an object")),
    };
    match method {
        "initialize" => {
            let asked = params_obj.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .and_then(|a| PROTOCOL_VERSIONS.iter().find(|v| **v == a))
                .copied()
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            *session
                .version
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(version.to_owned());
            session.client.learn(params_obj);
            tracing::info!(protocol = version, client = ?params_obj.get("clientInfo").and_then(|c| c.get("name")), "mcp session");
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {
                    "tools": {"listChanged": false},
                    "resources": {"listChanged": false, "subscribe": false},
                },
                "serverInfo": {
                    "name": branding::APP_ID,
                    "title": format!("{} MCP server", branding::PRODUCT_NAME),
                    "description": branding::SUBTITLE,
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "instructions": instructions(server.config.writes.approval),
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": crate::tools::definitions(&server.config.writes)})),
        "tools/call" => {
            let name = params_obj
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcError::new(INVALID_PARAMS, "tools/call needs a tool name"))?;
            let arguments = match params_obj.get("arguments") {
                None | Some(Value::Null) => Value::Object(Map::new()),
                Some(v @ Value::Object(_)) => v.clone(),
                Some(_) => {
                    return Err(RpcError::new(INVALID_PARAMS, "arguments must be an object"));
                }
            };
            call_tool(server, session, peer, name, &arguments).await
        }
        "resources/list" => Ok(crate::resources::list(server)),
        "resources/templates/list" => Ok(crate::resources::templates()),
        "resources/read" => {
            let uri = params_obj
                .get("uri")
                .and_then(Value::as_str)
                .ok_or_else(|| RpcError::new(INVALID_PARAMS, "resources/read needs a uri"))?;
            let started = Instant::now();
            let mut call = Call::default();
            let result = crate::resources::read(server, &mut call, uri).await;
            server.audit(
                "resources/read",
                &json!({"uri": uri}),
                call,
                &result,
                started,
            );
            match result {
                Ok(value) => Ok(json!({"contents": [{
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": pretty(&value),
                }]})),
                Err(e @ ToolError::Invalid(_)) => {
                    Err(RpcError::new(RESOURCE_NOT_FOUND, e.message()))
                }
                Err(e) => Err(RpcError::new(INTERNAL_ERROR, e.message())),
            }
        }
        other => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("method not found: {other}"),
        )),
    }
}

async fn call_tool(
    server: &McpServer,
    session: &Session,
    peer: &Arc<Peer>,
    name: &str,
    arguments: &Value,
) -> Result<Value, RpcError> {
    let started = Instant::now();
    let mut call = Call {
        peer: Some(peer.clone()),
        session: session.state.clone(),
        ..Call::default()
    };
    let args = Args(arguments.as_object().expect("arguments are an object"));
    let result = match crate::tools::call_read(server, &mut call, name, &args).await {
        Some(r) => Some(r),
        None => match crate::writes::call_write(server, &mut call, name, &args).await {
            Some(r) => Some(r),
            None => crate::plans::call(server, &mut call, name, &args).await,
        },
    };
    let Some(result) = result else {
        let unknown: Result<Value, ToolError> =
            Err(ToolError::Invalid(format!("unknown tool {name}")));
        server.audit(name, arguments, call, &unknown, started);
        return Err(RpcError::new(
            INVALID_PARAMS,
            format!("unknown tool: {name}"),
        ));
    };
    server.audit(name, arguments, call, &result, started);
    Ok(match result {
        Ok(value) => {
            let mut out = json!({
                "content": [{"type": "text", "text": pretty(&value)}],
                "isError": false,
            });
            if session.structured() && value.is_object() {
                out["structuredContent"] = value;
            }
            out
        }
        Err(e) => json!({
            "content": [{"type": "text", "text": e.message()}],
            "isError": true,
        }),
    })
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}
