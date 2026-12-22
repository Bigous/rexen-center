//! MCP's Streamable HTTP transport (`rexencenter --mcp --http`): the same
//! requests as stdio ([`crate::protocol`]) on one endpoint, [`ENDPOINT`].
//!
//! * `POST` takes one JSON-RPC message. A request is answered with JSON;
//!   when the server has something to say before the result (the question
//!   of `approval = "client"`), or the result takes longer than
//!   [`Limits::json_wait`], the answer is an SSE stream that ends with it.
//!   A notification or a response is answered with `202`.
//! * `GET` is `405`: the server sends nothing outside the answer to a
//!   `POST`. Streams carry no event ids, so they cannot be resumed. A
//!   client that goes away does not cancel its request (as the
//!   specification says).
//! * `initialize` opens a session and answers its id in `Mcp-Session-Id`,
//!   which every later request carries; `DELETE` ends it. Each session has
//!   its own plans and its own VMs ([`crate::server`]).
//!
//! Before anything else a request must come from no browser, or from an
//! origin the configuration lists (`403`), and carry the bearer token
//! (`401`, [`crate::token`]). An address other than loopback is served
//! only with `allow_remote = true` and a certificate
//! ([`crate::config::HttpConfig::check`]).

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, LengthLimitError, Limited};
use hyper::body::{Body, Bytes, Frame, Incoming};
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;

use crate::config::HttpConfig;
use crate::protocol::{
    INVALID_REQUEST, PARSE_ERROR, PROTOCOL_VERSIONS, RpcError, Session, error_response, respond,
};
use crate::server::McpServer;
use crate::token::{TokenGuard, random_hex};

/// The one path served.
pub const ENDPOINT: &str = "/mcp";

const SESSION_ID: HeaderName = HeaderName::from_static("mcp-session-id");
const PROTOCOL_VERSION: HeaderName = HeaderName::from_static("mcp-protocol-version");

/// What a client may take up, and the transport's timings.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Bytes of a request body.
    pub body: usize,
    pub sessions: usize,
    /// When every session is taken, one unused for this long gives way.
    pub session_idle: Duration,
    pub connections: usize,
    /// How long a client may take to send its headers, or its body.
    pub read_wait: Duration,
    /// How long a result may take before the answer becomes a stream.
    pub json_wait: Duration,
    /// How often a stream with nothing to say shows that it is alive.
    pub keep_alive: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            body: 1 << 20,
            sessions: 32,
            session_idle: Duration::from_secs(600),
            connections: 256,
            read_wait: Duration::from_secs(30),
            json_wait: Duration::from_secs(10),
            keep_alive: Duration::from_secs(15),
        }
    }
}

/// A bound address, checked against the configuration, not yet serving.
pub struct Listener {
    tcp: TcpListener,
    tls: Option<TlsAcceptor>,
    address: SocketAddr,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Listener").field(&self.url()).finish()
    }
}

impl Listener {
    /// Binds `address`, or says why the configuration does not allow it.
    pub async fn bind(address: SocketAddr, config: &HttpConfig) -> Result<Self, String> {
        config.check(address)?;
        let tls = tls_acceptor(config)?;
        let tcp = TcpListener::bind(address)
            .await
            .map_err(|e| format!("cannot listen on {address}: {e}"))?;
        let address = tcp
            .local_addr()
            .map_err(|e| format!("cannot listen on {address}: {e}"))?;
        Ok(Self { tcp, tls, address })
    }

    /// The address an MCP client is given.
    pub fn url(&self) -> String {
        let scheme = if self.tls.is_some() { "https" } else { "http" };
        format!("{scheme}://{}{ENDPOINT}", self.address)
    }

    /// Serves `server` until `stop` resolves; the requests still running
    /// end there, as they do on stdio.
    pub async fn serve(
        self,
        server: Arc<McpServer>,
        token: TokenGuard,
        limits: Limits,
        stop: impl Future<Output = ()>,
    ) {
        let state = Arc::new(State {
            server,
            token,
            limits,
            sessions: Mutex::default(),
            running: Mutex::default(),
        });
        let mut connections = JoinSet::new();
        tokio::pin!(stop);
        loop {
            tokio::select! {
                () = &mut stop => break,
                Some(_) = connections.join_next(), if !connections.is_empty() => {}
                accepted = self.tcp.accept(), if connections.len() < limits.connections => {
                    let stream = match accepted {
                        Ok((stream, _)) => stream,
                        Err(e) => {
                            tracing::debug!(error = %e, "accept");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    };
                    let (state, tls) = (state.clone(), self.tls.clone());
                    connections.spawn(async move {
                        let Some(tls) = tls else {
                            return connection(state, stream).await;
                        };
                        let wait = state.limits.read_wait;
                        match tokio::time::timeout(wait, tls.accept(stream)).await {
                            Ok(Ok(stream)) => connection(state, stream).await,
                            Ok(Err(e)) => tracing::debug!(error = %e, "TLS handshake"),
                            Err(_) => tracing::debug!("TLS handshake timed out"),
                        }
                    });
                }
            }
        }
        // Dropped here: the connections and the requests still running.
        lock(&state.running).abort_all();
    }
}

/// TLS with the configured certificate; `None` without one.
fn tls_acceptor(config: &HttpConfig) -> Result<Option<TlsAcceptor>, String> {
    let (Some(cert), Some(key)) = (&config.cert, &config.key) else {
        return Ok(None);
    };
    let certs = CertificateDer::pem_file_iter(cert)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(|e| format!("[http] cert {}: {e}", cert.display()))?;
    if certs.is_empty() {
        return Err(format!(
            "[http] cert {}: no certificate in the file",
            cert.display()
        ));
    }
    // The error names the file, never its content.
    let private = PrivateKeyDer::from_pem_file(key)
        .map_err(|_| format!("[http] key {}: not a readable PEM key", key.display()))?;
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .and_then(|b| b.with_no_client_auth().with_single_cert(certs, private))
    .map_err(|e| format!("[http] cert and key: {e}"))?;
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Some(TlsAcceptor::from(Arc::new(tls))))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What every connection shares.
struct State {
    server: Arc<McpServer>,
    token: TokenGuard,
    limits: Limits,
    sessions: Mutex<HashMap<String, Open>>,
    /// The requests being handled: they outlive their connection.
    running: Mutex<JoinSet<()>>,
}

/// An open session.
struct Open {
    session: Arc<Session>,
    used: Instant,
}

impl State {
    /// The session `id` names, now used. (Session ids are 256 random bits
    /// and asked for only after the token.)
    fn session(&self, id: &str) -> Option<Arc<Session>> {
        let mut sessions = lock(&self.sessions);
        let open = sessions.get_mut(id)?;
        open.used = Instant::now();
        Some(open.session.clone())
    }

    /// Opens `session` and gives its id; `None` when all are in use.
    fn open(&self, session: Arc<Session>) -> Option<String> {
        let id = random_hex()?;
        let mut sessions = lock(&self.sessions);
        if sessions.len() >= self.limits.sessions {
            // A running request holds its session too.
            let idle = sessions
                .iter()
                .filter(|(_, o)| {
                    Arc::strong_count(&o.session) == 1
                        && o.used.elapsed() >= self.limits.session_idle
                })
                .min_by_key(|(_, o)| o.used)
                .map(|(id, _)| id.clone())?;
            sessions.remove(&idle);
            tracing::info!("an idle MCP session gave way to a new one");
        }
        sessions.insert(
            id.clone(),
            Open {
                session,
                used: Instant::now(),
            },
        );
        Some(id)
    }
}

async fn connection<S>(state: Arc<State>, stream: S)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let wait = state.limits.read_wait;
    let service = service_fn(move |req| {
        let state = state.clone();
        async move { Ok::<_, Infallible>(handle(&state, req).await) }
    });
    let served = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(wait)
        .serve_connection(TokioIo::new(stream), service)
        .await;
    if let Err(e) = served {
        tracing::debug!(error = %e, "HTTP connection");
    }
}

async fn handle(state: &State, req: Request<Incoming>) -> Response<Answer> {
    if !origin_allowed(req.headers(), &state.server.config.http.allowed_origins) {
        tracing::warn!("MCP request from another origin refused");
        return refuse(StatusCode::FORBIDDEN, "this origin is not allowed");
    }
    let authorized = match bearer(req.headers()) {
        Some(token) => state.token.accepts(token).await,
        None => false,
    };
    if !authorized {
        tracing::warn!("MCP request without the right token refused");
        let mut out = refuse(
            StatusCode::UNAUTHORIZED,
            "a valid bearer token is required (rexencenter --mcp-token prints it)",
        );
        out.headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return out;
    }
    if req.uri().path() != ENDPOINT {
        return refuse(StatusCode::NOT_FOUND, "the MCP endpoint is /mcp");
    }
    match *req.method() {
        Method::POST => post(state, req).await,
        Method::DELETE => delete(state, req.headers()),
        _ => {
            let mut out = refuse(
                StatusCode::METHOD_NOT_ALLOWED,
                "the MCP endpoint takes POST and DELETE",
            );
            out.headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("POST, DELETE"));
            out
        }
    }
}

/// The only value of header `name`.
fn single<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?;
    values.next().is_none().then(|| value.to_str().ok())?
}

/// No `Origin` (not a browser), or one the configuration lists.
fn origin_allowed(headers: &HeaderMap, allowed: &[String]) -> bool {
    !headers.contains_key(header::ORIGIN)
        || single(headers, &header::ORIGIN).is_some_and(|origin| {
            allowed
                .iter()
                .any(|a| a.trim_end_matches('/').eq_ignore_ascii_case(origin))
        })
}

/// The token of `Authorization: Bearer <token>`.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = single(headers, &header::AUTHORIZATION)?.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim())
        .filter(|t| !t.is_empty())
}

/// Whether the client takes both kinds of answer, as it must.
fn accepts_both(headers: &HeaderMap) -> bool {
    if !headers.contains_key(header::ACCEPT) {
        return true;
    }
    let types: Vec<String> = headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|t| {
            let kind = t.split(';').next().unwrap_or_default();
            kind.trim().to_ascii_lowercase()
        })
        .collect();
    let has = |names: [&str; 2]| {
        types
            .iter()
            .any(|t| t == "*/*" || names.contains(&t.as_str()))
    };
    has(["application/json", "application/*"]) && has(["text/event-stream", "text/*"])
}

fn is_json(headers: &HeaderMap) -> bool {
    single(headers, &header::CONTENT_TYPE).is_some_and(|v| {
        let kind = v.split(';').next().unwrap_or_default();
        kind.trim().eq_ignore_ascii_case("application/json")
    })
}

/// A status and why.
type Refusal = (StatusCode, &'static str);

/// The session a request names, and that it speaks its revision.
fn session_of(state: &State, headers: &HeaderMap) -> Result<Arc<Session>, Refusal> {
    if !headers.contains_key(SESSION_ID) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Mcp-Session-Id is missing: call initialize first",
        ));
    }
    let session = single(headers, &SESSION_ID)
        .and_then(|id| state.session(id))
        .ok_or((
            StatusCode::NOT_FOUND,
            "no such session (it ended): call initialize again",
        ))?;
    // Without the header the session says which revision was agreed.
    if headers.contains_key(PROTOCOL_VERSION) {
        let asked = single(headers, &PROTOCOL_VERSION);
        if !asked.is_some_and(|v| PROTOCOL_VERSIONS.contains(&v))
            || asked != session.version().as_deref()
        {
            return Err((
                StatusCode::BAD_REQUEST,
                "MCP-Protocol-Version is not the revision this session agreed on",
            ));
        }
    }
    Ok(session)
}

fn delete(state: &State, headers: &HeaderMap) -> Response<Answer> {
    if let Err((status, why)) = session_of(state, headers) {
        return refuse(status, why);
    }
    if let Some(id) = single(headers, &SESSION_ID) {
        lock(&state.sessions).remove(id);
    }
    tracing::info!("mcp session ended by its client");
    empty(StatusCode::NO_CONTENT)
}

async fn post(state: &State, req: Request<Incoming>) -> Response<Answer> {
    if !accepts_both(req.headers()) {
        return refuse(
            StatusCode::NOT_ACCEPTABLE,
            "Accept must list application/json and text/event-stream",
        );
    }
    if !is_json(req.headers()) {
        return refuse(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json",
        );
    }
    let (head, body) = req.into_parts();
    let too_large = || {
        refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            &format!("a message may have {} bytes", state.limits.body),
        )
    };
    // Said before the body is read, when its length is known.
    if body.size_hint().lower() > state.limits.body as u64 {
        return too_large();
    }
    let read = Limited::new(body, state.limits.body).collect();
    let body = match tokio::time::timeout(state.limits.read_wait, read).await {
        Ok(Ok(body)) => body.to_bytes(),
        Ok(Err(e)) if e.is::<LengthLimitError>() => return too_large(),
        Ok(Err(_)) => return refuse(StatusCode::BAD_REQUEST, "the body could not be read"),
        Err(_) => return refuse(StatusCode::REQUEST_TIMEOUT, "the body took too long"),
    };
    let message: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            let e = RpcError::new(PARSE_ERROR, format!("parse error: {e}"));
            return json_answer(StatusCode::BAD_REQUEST, error_response(&Value::Null, &e));
        }
    };
    let Some(message) = message.as_object() else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "batches and non-object messages are not supported",
        );
    };
    let method = message.get("method").and_then(Value::as_str);
    let id = message.get("id");
    let params = message.get("params").cloned().unwrap_or(Value::Null);

    if let (Some("initialize"), Some(id)) = (method, id) {
        return initialize(state, &head.headers, id, params).await;
    }
    let session = match session_of(state, &head.headers) {
        Ok(session) => session,
        Err((status, why)) => return refuse(status, why),
    };
    match (method, id) {
        // A response to a request of ours.
        (None, _) => {
            session.answered(message);
            empty(StatusCode::ACCEPTED)
        }
        (Some(method), None) => {
            tracing::debug!(%method, "notification");
            empty(StatusCode::ACCEPTED)
        }
        (Some(method), Some(id)) => {
            request(state, session, method.to_owned(), id.clone(), params).await
        }
    }
}

/// Opens a session. The revision is agreed in the body, so the header is
/// not looked at.
async fn initialize(
    state: &State,
    headers: &HeaderMap,
    id: &Value,
    params: Value,
) -> Response<Answer> {
    if headers.contains_key(SESSION_ID) {
        return match single(headers, &SESSION_ID).and_then(|id| state.session(id)) {
            Some(_) => refuse(
                StatusCode::BAD_REQUEST,
                "this session is initialized already",
            ),
            None => refuse(
                StatusCode::NOT_FOUND,
                "no such session (it ended): call initialize without Mcp-Session-Id",
            ),
        };
    }
    let session = Arc::new(Session::default());
    let (tx, _) = mpsc::unbounded_channel();
    let peer = session.peer(tx);
    let text = respond(&state.server, &session, &peer, id, "initialize", params).await;
    drop(peer);
    if session.version().is_none() {
        // Not a valid initialize: the text says why.
        return json_answer(StatusCode::OK, text);
    }
    let Some(session_id) = state.open(session) else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "too many open sessions: end one first",
        );
    };
    let mut out = json_answer(StatusCode::OK, text);
    if let Ok(value) = HeaderValue::from_str(&session_id) {
        out.headers_mut().insert(SESSION_ID, value);
    }
    out
}

/// Runs a request, and answers with JSON or, if something comes before
/// its result, with a stream.
async fn request(
    state: &State,
    session: Arc<Session>,
    method: String,
    id: Value,
    params: Value,
) -> Response<Answer> {
    let (tx, mut asked) = mpsc::unbounded_channel();
    let (done, mut result) = oneshot::channel();
    let server = state.server.clone();
    {
        // A task of its own: the client going away does not cancel it.
        let mut running = lock(&state.running);
        while running.try_join_next().is_some() {}
        running.spawn(async move {
            let peer = session.peer(tx);
            let text = respond(&server, &session, &peer, &id, &method, params).await;
            let _ = done.send(text);
        });
    }
    let first = tokio::select! {
        biased;
        Some(line) = asked.recv() => Some(line),
        text = &mut result => return match text {
            Ok(text) => json_answer(StatusCode::OK, text),
            Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "the request failed"),
        },
        () = tokio::time::sleep(state.limits.json_wait) => None,
    };
    let mut keep_alive = tokio::time::interval(state.limits.keep_alive);
    keep_alive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut out = Response::new(Answer::Stream(Stream {
        first,
        asked,
        result: Some(result),
        keep_alive,
    }));
    let headers = out.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    out
}

fn json_answer(status: StatusCode, text: String) -> Response<Answer> {
    let mut out = Response::new(Answer::Whole(Some(Bytes::from(text))));
    *out.status_mut() = status;
    out.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    out
}

/// An HTTP error, with a JSON-RPC error without an id as its body.
fn refuse(status: StatusCode, why: &str) -> Response<Answer> {
    let body =
        json!({"jsonrpc": "2.0", "id": null, "error": {"code": INVALID_REQUEST, "message": why}});
    json_answer(status, body.to_string())
}

fn empty(status: StatusCode) -> Response<Answer> {
    let mut out = Response::new(Answer::Whole(None));
    *out.status_mut() = status;
    out
}

/// A response body.
enum Answer {
    Whole(Option<Bytes>),
    Stream(Stream),
}

/// An SSE stream: the server's requests, then the result, which ends it.
struct Stream {
    first: Option<String>,
    asked: mpsc::UnboundedReceiver<String>,
    result: Option<oneshot::Receiver<String>>,
    keep_alive: tokio::time::Interval,
}

fn event(message: &str) -> Bytes {
    // JSON text has no line break of its own.
    Bytes::from(format!("event: message\ndata: {message}\n\n"))
}

impl Stream {
    fn poll_event(&mut self, cx: &mut Context<'_>) -> Poll<Option<Bytes>> {
        if let Some(first) = self.first.take() {
            return Poll::Ready(Some(event(&first)));
        }
        let Some(result) = &mut self.result else {
            return Poll::Ready(None);
        };
        if let Poll::Ready(Some(line)) = self.asked.poll_recv(cx) {
            return Poll::Ready(Some(event(&line)));
        }
        if let Poll::Ready(text) = Pin::new(result).poll(cx) {
            self.result = None;
            return Poll::Ready(text.ok().map(|t| event(&t)));
        }
        // Writing it also finds out that the client has gone.
        if self.keep_alive.poll_tick(cx).is_ready() {
            return Poll::Ready(Some(Bytes::from_static(b": waiting\n\n")));
        }
        Poll::Pending
    }
}

impl Body for Answer {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let data = match self.get_mut() {
            Answer::Whole(body) => Poll::Ready(body.take()),
            Answer::Stream(stream) => stream.poll_event(cx),
        };
        data.map(|d| d.map(|d| Ok(Frame::data(d))))
    }

    fn is_end_stream(&self) -> bool {
        matches!(self, Answer::Whole(None))
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        match self {
            Answer::Whole(body) => {
                hyper::body::SizeHint::with_exact(body.as_ref().map_or(0, |b| b.len() as u64))
            }
            Answer::Stream(_) => hyper::body::SizeHint::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(list: &[(HeaderName, &'static str)]) -> HeaderMap {
        let mut out = HeaderMap::new();
        for (name, value) in list {
            out.append(name, HeaderValue::from_static(value));
        }
        out
    }

    #[test]
    fn only_listed_origins_and_no_origin_pass() {
        let allowed = ["https://tools.example/".to_owned()];
        let origin = |v| headers(&[(header::ORIGIN, v)]);
        assert!(origin_allowed(&HeaderMap::new(), &[]));
        assert!(!origin_allowed(&origin("http://localhost"), &[]));
        assert!(!origin_allowed(&origin("null"), &allowed));
        assert!(origin_allowed(&origin("https://Tools.example"), &allowed));
        assert!(!origin_allowed(
            &origin("https://tools.example.evil"),
            &allowed
        ));
        let two = headers(&[
            (header::ORIGIN, "https://tools.example"),
            (header::ORIGIN, "https://evil.example"),
        ]);
        assert!(!origin_allowed(&two, &allowed));
    }

    #[test]
    fn the_bearer_token_is_read_from_one_header() {
        let auth = |v| headers(&[(header::AUTHORIZATION, v)]);
        assert_eq!(bearer(&auth("Bearer abc")), Some("abc"));
        assert_eq!(bearer(&auth("bearer  abc")), Some("abc"));
        assert_eq!(bearer(&auth("Basic abc")), None);
        assert_eq!(bearer(&auth("Bearer ")), None);
        assert_eq!(bearer(&HeaderMap::new()), None);
        let two = headers(&[
            (header::AUTHORIZATION, "Bearer abc"),
            (header::AUTHORIZATION, "Bearer def"),
        ]);
        assert_eq!(bearer(&two), None);
    }

    #[test]
    fn the_client_takes_json_and_streams() {
        let accept = |v| headers(&[(header::ACCEPT, v)]);
        assert!(accepts_both(&accept("application/json, text/event-stream")));
        assert!(accepts_both(&accept(
            "text/event-stream;q=0.9,Application/JSON"
        )));
        assert!(accepts_both(&accept("*/*")));
        assert!(accepts_both(&HeaderMap::new()));
        assert!(!accepts_both(&accept("application/json")));
        assert!(!accepts_both(&accept("text/event-stream")));
    }
}
