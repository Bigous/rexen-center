//! The HTTPS side of the mock: SOAP calls and datastore files.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, COOKIE, RANGE, SET_COOKIE};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use roxmltree::Node;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio::task::AbortHandle;

use super::inventory::{KNOWN_PROPERTIES, ROOT_FOLDER};
use super::{FileFailure, MockCall, PASSWORD, Session, State, USERNAME, lock};
use crate::client::ApiType;
use crate::xml::{self, child, child_text, children, escape};

const COOKIE_NAME: &str = "vmware_soap_session";

pub(super) async fn accept(
    listener: TcpListener,
    state: Arc<Mutex<State>>,
    connections: Arc<Mutex<Vec<AbortHandle>>>,
) {
    let acceptor = tls_acceptor();
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let (state, acceptor) = (state.clone(), acceptor.clone());
        let task = tokio::spawn(async move {
            let Ok(tls) = acceptor.accept(stream).await else {
                return;
            };
            let service = service_fn(move |request| {
                let state = state.clone();
                async move { Ok::<_, Infallible>(handle(&state, request).await) }
            });
            let _ = http1::Builder::new()
                .serve_connection(TokioIo::new(tls), service)
                .await;
        });
        let mut list = lock(&connections);
        list.retain(|c| !c.is_finished());
        list.push(task.abort_handle());
    }
}

fn tls_acceptor() -> tokio_rustls::TlsAcceptor {
    let cert =
        CertificateDer::from_pem_slice(super::CERT_PEM.as_bytes()).expect("fixture certificate");
    let key = PrivateKeyDer::from_pem_slice(super::KEY_PEM.as_bytes()).expect("fixture key");
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .expect("server config");
    tokio_rustls::TlsAcceptor::from(Arc::new(config))
}

/// A body that can break off.
struct MockBody {
    data: Bytes,
    /// Bytes sent before `failure` strikes.
    limit: usize,
    sent: usize,
    failure: Option<FileFailure>,
    /// Lets the bytes before a drop reach the client.
    pause: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl MockBody {
    fn new(data: impl Into<Bytes>) -> Self {
        let data = data.into();
        Self {
            limit: data.len(),
            data,
            sent: 0,
            failure: None,
            pause: None,
        }
    }
}

impl Body for MockBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = &mut *self;
        if this.sent < this.limit {
            let end = this.limit.min(this.sent + 64 * 1024);
            let chunk = this.data.slice(this.sent..end);
            this.sent = end;
            return Poll::Ready(Some(Ok(Frame::data(chunk))));
        }
        match this.failure {
            Some(FileFailure::StallAfter(_)) => Poll::Pending,
            Some(_) => {
                let pause = this
                    .pause
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(Duration::from_millis(20))));
                match pause.as_mut().poll(cx) {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(()) => Poll::Ready(Some(Err(std::io::Error::other("dropped")))),
                }
            }
            None => Poll::Ready(None),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.failure.is_none() && self.sent == self.data.len()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact((self.data.len() - self.sent) as u64)
    }
}

fn status(code: u16) -> Response<MockBody> {
    let mut response = Response::new(MockBody::new(Bytes::new()));
    *response.status_mut() = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST);
    response
}

fn parse_range(text: &str) -> Option<(u64, u64)> {
    let (first, last) = text.strip_prefix("bytes=")?.split_once('-')?;
    Some((first.parse().ok()?, last.parse().unwrap_or(u64::MAX)))
}

async fn handle(state: &Mutex<State>, request: Request<Incoming>) -> Response<MockBody> {
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let mut call = MockCall {
        http_method: request.method().to_string(),
        target: request.uri().to_string(),
        soap_method: None,
        range: header(RANGE.as_str()).and_then(|r| parse_range(&r)),
        soap_action: header("soapaction"),
    };
    let session = header(COOKIE.as_str()).and_then(|c| {
        c.split("; ")
            .find_map(|p| p.strip_prefix(COOKIE_NAME)?.strip_prefix('='))
            .map(|v| v.trim_matches('"').to_owned())
    });
    if request.uri().path() != "/sdk" {
        let mut state = lock(state);
        state.calls.push(call.clone());
        return file(&mut state, &call, session.as_deref());
    }
    let body = match request.into_body().collect().await {
        Ok(body) => body.to_bytes(),
        Err(_) => return status(400),
    };
    let mut state = lock(state);
    let text = String::from_utf8_lossy(&body);
    let document = xml::parse(&text).ok();
    let method = document
        .as_ref()
        .and_then(|d| child(d.root_element(), "Body"))
        .and_then(|b| b.first_element_child());
    let Some(method) = method else {
        state.calls.push(call);
        return status(400);
    };
    let name = method.tag_name().name().to_owned();
    let action_ok = call
        .soap_action
        .as_ref()
        .is_some_and(|a| a.starts_with("urn:vim25/"));
    call.soap_method = Some(name.clone());
    state.calls.push(call);

    let mut set_cookie = None;
    let result = if let Some(kind) = state.faults.get(&name) {
        Err(kind.clone())
    } else if !action_ok || method.tag_name().namespace() != Some("urn:vim25") {
        Err("InvalidRequest".to_owned())
    } else {
        soap(&mut state, &name, method, session, &mut set_cookie)
    };
    let (code, body) = match state.answers.get(&name) {
        Some((code, body)) => (*code, body.clone()),
        None => match result {
            Ok(value) => {
                let body = format!("<{name}Response xmlns=\"urn:vim25\">{value}</{name}Response>");
                (200, envelope(&body).into_bytes())
            }
            Err(kind) => (500, envelope(&fault(&kind)).into_bytes()),
        },
    };
    let mut response = status(code);
    *response.body_mut() = MockBody::new(body);
    if let Some(cookie) = set_cookie {
        let text = format!("{COOKIE_NAME}=\"{cookie}\"; Path=/; HttpOnly; Secure;");
        if let Ok(value) = text.parse() {
            response.headers_mut().insert(SET_COOKIE, value);
        }
    }
    response
}

fn envelope(body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<soapenv:Envelope \
         xmlns:soapenc=\"http://schemas.xmlsoap.org/soap/encoding/\" \
         xmlns:soapenv=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\" \
         xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n\
         <soapenv:Body>\n{body}\n</soapenv:Body>\n</soapenv:Envelope>"
    )
}

fn fault(kind: &str) -> String {
    let (message, detail) = match kind {
        "InvalidLogin" => (
            "Cannot complete login due to an incorrect user name or password.",
            "",
        ),
        "NotAuthenticated" => ("The session is not authenticated.", ""),
        "NoPermission" => (
            "Permission to perform this operation was denied.",
            "<object type=\"Folder\">group-d1</object><privilegeId>System.View</privilegeId>",
        ),
        _ => ("A general system error occurred", ""),
    };
    format!(
        "<soapenv:Fault><faultcode>ServerFaultCode</faultcode>\
         <faultstring>{message}</faultstring><detail>\
         <{0}Fault xmlns=\"urn:vim25\" xsi:type=\"{0}\">{detail}</{0}Fault></detail>\
         </soapenv:Fault>",
        escape(kind)
    )
}

/// Runs a call; the error is the type of a fault.
fn soap(
    state: &mut State,
    name: &str,
    method: Node<'_, '_>,
    session: Option<String>,
    set_cookie: &mut Option<String>,
) -> Result<String, String> {
    let bad = || "InvalidRequest".to_owned();
    match name {
        "RetrieveServiceContent" => {
            in_order(method, &["_this"])?;
            // As a real host does: a cookie comes before any login.
            if session.is_none() {
                *set_cookie = Some(new_session(state, false));
            }
            return Ok(service_content(state));
        }
        "Login" => {
            in_order(method, &["_this", "userName", "password", "locale"])?;
            if child_text(method, "userName") != Some(USERNAME)
                || child_text(method, "password") != Some(PASSWORD)
            {
                return Err("InvalidLogin".to_owned());
            }
            if let Some(old) = session {
                state.sessions.remove(&old);
            }
            *set_cookie = Some(new_session(state, true));
            return Ok("<returnval><key>52ab</key><userName>root</userName></returnval>".into());
        }
        _ => {}
    }
    let id = session.unwrap_or_default();
    let session = state
        .sessions
        .get_mut(&id)
        .filter(|s| s.logged_in)
        .ok_or("NotAuthenticated")?;
    match name {
        "Logout" => {
            state.sessions.remove(&id);
            Ok(String::new())
        }
        "CurrentTime" => Ok("<returnval>2026-01-01T00:00:00Z</returnval>".to_owned()),
        "CreateContainerView" => {
            in_order(method, &["_this", "container", "type", "recursive"])?;
            if child_text(method, "container") != Some(ROOT_FOLDER) {
                return Err("ManagedObjectNotFound".to_owned());
            }
            let types = children(method, "type")
                .map(|t| xml::text(t).to_owned())
                .collect();
            state.counter += 1;
            let view = format!("session[{id}]view-{}", state.counter);
            // The id of a view is not the cookie on a real server.
            let view = view.replace(&id, "52cd");
            session.views.insert(view.clone(), types);
            Ok(format!(
                "<returnval type=\"ContainerView\">{view}</returnval>"
            ))
        }
        "DestroyView" => {
            let view = child_text(method, "_this").ok_or_else(bad)?;
            session
                .views
                .remove(view)
                .map(|_| String::new())
                .ok_or_else(|| "ManagedObjectNotFound".to_owned())
        }
        "RetrievePropertiesEx" => {
            in_order(method, &["_this", "specSet", "options"])?;
            let spec = child(method, "specSet").ok_or_else(bad)?;
            in_order(spec, &["propSet", "objectSet"])?;
            let object = child(spec, "objectSet").ok_or_else(bad)?;
            in_order(object, &["obj", "skip", "selectSet"])?;
            let target = child_text(object, "obj").ok_or_else(bad)?;
            // The objects of a view, or the one object itself.
            let types = match child(object, "selectSet") {
                Some(select) => {
                    in_order(select, &["name", "type", "path", "skip", "selectSet"])?;
                    if xml::xsi_type(select) != "TraversalSpec"
                        || child_text(select, "path") != Some("view")
                    {
                        return Err(bad());
                    }
                    let types = session.views.get(target).ok_or("ManagedObjectNotFound")?;
                    Some(types.clone())
                }
                None => None,
            };
            let max = child(method, "options")
                .and_then(|o| xml::child_number::<usize>(o, "maxObjects"))
                .unwrap_or(usize::MAX);
            let mut objects = Vec::new();
            for object in state.inventory.objects() {
                let asked = match &types {
                    Some(types) => object.types.iter().any(|t| types.contains(*t)),
                    None => object.id == target,
                };
                if !asked {
                    continue;
                }
                let Some(wanted) = wanted_paths(spec, object.types)? else {
                    continue;
                };
                let mut text = format!(
                    "<objects><obj type=\"{}\">{}</obj>",
                    object.types[0],
                    escape(&object.id)
                );
                for (path, value) in object.properties {
                    if wanted.iter().any(|w| w == path) {
                        text.push_str(&format!("<propSet><name>{path}</name>{value}</propSet>"));
                    }
                }
                text.push_str("</objects>");
                objects.push(text);
            }
            if types.is_none() && objects.is_empty() {
                return Err("ManagedObjectNotFound".to_owned());
            }
            let size = max.min(state.page_size);
            Ok(next_page(session, &mut state.counter, objects, size))
        }
        "ContinueRetrievePropertiesEx" => {
            in_order(method, &["_this", "token"])?;
            let token = child_text(method, "token").ok_or_else(bad)?;
            let rest = session.pages.remove(token).ok_or("InvalidProperty")?;
            Ok(next_page(
                session,
                &mut state.counter,
                rest,
                state.page_size,
            ))
        }
        _ => Err("NotSupported".to_owned()),
    }
}

/// The property paths asked for an object of `types`; `None` if its type is
/// not asked for.
fn wanted_paths(spec: Node<'_, '_>, types: &[&str]) -> Result<Option<Vec<String>>, String> {
    for set in children(spec, "propSet") {
        in_order(set, &["type", "all", "pathSet"])?;
        let kind = child_text(set, "type").unwrap_or_default();
        let known = KNOWN_PROPERTIES
            .iter()
            .find(|(t, _)| *t == kind)
            .ok_or("InvalidArgument")?
            .1;
        let paths: Vec<String> = children(set, "pathSet")
            .map(|p| xml::text(p).to_owned())
            .collect();
        if paths.iter().any(|p| !known.contains(&p.as_str())) {
            return Err("InvalidProperty".to_owned());
        }
        if types.contains(&kind) {
            return Ok(Some(paths));
        }
    }
    Ok(None)
}

fn next_page(
    session: &mut Session,
    counter: &mut u64,
    mut objects: Vec<String>,
    size: usize,
) -> String {
    if objects.is_empty() {
        return String::new();
    }
    let rest = objects.split_off(size.min(objects.len()));
    let mut out = String::from("<returnval>");
    if !rest.is_empty() {
        *counter += 1;
        let token = format!("<{counter}&>");
        out.push_str(&format!("<token>{}</token>", escape(&token)));
        session.pages.insert(token, rest);
    }
    out.push_str(&objects.concat());
    out.push_str("</returnval>");
    out
}

/// Fails unless the children are among `names` and in that order, which a
/// real server insists on.
fn in_order(node: Node<'_, '_>, names: &[&str]) -> Result<(), String> {
    let mut at = 0;
    for element in node.children().filter(Node::is_element) {
        let name = element.tag_name().name();
        at += names[at..]
            .iter()
            .position(|n| *n == name)
            .ok_or("InvalidRequest")?;
    }
    Ok(())
}

fn new_session(state: &mut State, logged_in: bool) -> String {
    state.counter += 1;
    let cookie = format!("52f0c0de-mock-session-{:08x}", state.counter);
    state.cookies.push(cookie.clone());
    let session = Session {
        logged_in,
        ..Session::default()
    };
    state.sessions.insert(cookie.clone(), session);
    cookie
}

fn service_content(state: &State) -> String {
    let (name, kind) = match state.inventory.api_type {
        ApiType::Esxi => ("VMware ESXi", "HostAgent"),
        ApiType::VCenter => ("VMware vCenter Server", "VirtualCenter"),
    };
    let version = &state.inventory.version;
    let short: Vec<&str> = version.split('.').take(3).collect();
    let short = short.join(".");
    format!(
        "<returnval><rootFolder type=\"Folder\">{ROOT_FOLDER}</rootFolder>\
         <propertyCollector type=\"PropertyCollector\">propertyCollector</propertyCollector>\
         <viewManager type=\"ViewManager\">ViewManager</viewManager>\
         <about><name>{name}</name><fullName>{name} {short} build-1</fullName>\
         <vendor>VMware, Inc.</vendor><version>{short}</version><build>1</build>\
         <apiType>{kind}</apiType><apiVersion>{version}</apiVersion></about>\
         <sessionManager type=\"SessionManager\">SessionManager</sessionManager></returnval>"
    )
}

/// Decodes `%xx` and `+`, as for a query.
fn decode_query(text: &str) -> String {
    decode(&text.replace('+', " "))
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let code = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(code.unwrap_or(bytes[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn file(state: &mut State, call: &MockCall, session: Option<&str>) -> Response<MockBody> {
    let head = call.http_method == "HEAD";
    if !head && call.http_method != "GET" {
        return status(405);
    }
    let logged_in = session
        .and_then(|s| state.sessions.get(s))
        .is_some_and(|s| s.logged_in);
    if !logged_in {
        return status(401);
    }
    let Some((path, query)) = call
        .target
        .strip_prefix("/folder/")
        .and_then(|t| t.split_once('?'))
    else {
        return status(404);
    };
    // The inventory names are decoded twice, as real servers do.
    let parameter = |name: &str| {
        query
            .split('&')
            .filter_map(|p| p.split_once('='))
            .find(|(n, _)| *n == name)
            .map(|(_, v)| decode_query(&decode_query(v)))
            .unwrap_or_default()
    };
    let key = (parameter("dcPath"), parameter("dsName"), decode(path));
    let Some(data) = state.inventory.files.get(&key).cloned() else {
        return status(404);
    };
    let failure = state
        .file_failures
        .iter_mut()
        .find(|(file, failure, times)| {
            *times > 0
                && key.2.ends_with(file.as_str())
                && (!head || matches!(failure, FileFailure::Status(_)))
        })
        .map(|(_, failure, times)| {
            *times -= 1;
            *failure
        });
    if let Some(FileFailure::Status(code)) = failure {
        return status(code);
    }
    let len = data.len() as u64;
    if head {
        if state.no_head {
            return status(405);
        }
        let mut response = status(200);
        response.headers_mut().insert(CONTENT_LENGTH, len.into());
        response.headers_mut().insert(
            ACCEPT_RANGES,
            hyper::header::HeaderValue::from_static("bytes"),
        );
        return response;
    }
    let range = call.range.filter(|_| !state.ignore_ranges);
    let (mut response, data) = match range {
        Some((first, _)) if first >= len => return status(416),
        Some((first, last)) => {
            let last = last.min(len - 1);
            let mut response = status(206);
            if let Ok(value) = format!("bytes {first}-{last}/{len}").parse() {
                response.headers_mut().insert(CONTENT_RANGE, value);
            }
            (response, data.slice(first as usize..=last as usize))
        }
        None => (status(200), data),
    };
    let mut body = MockBody::new(data);
    if let Some(FileFailure::DropAfter(n) | FileFailure::StallAfter(n)) = failure {
        body.limit = body.limit.min(usize::try_from(n).unwrap_or(usize::MAX));
        body.failure = failure;
    }
    *response.body_mut() = body;
    response
}
