//! An in-process vSphere server for tests (feature `testing`).
//!
//! [`MockVsphere`] serves HTTPS on a local port with the self-signed
//! certificate of `tests/fixtures`:
//!
//! * `POST /sdk`: the vim25 calls this crate makes, with sessions, faults
//!   and paging. Requests are checked like a real server does: the order of
//!   elements, property names, the `SOAPAction` header.
//! * `GET` and `HEAD /folder/…`: the datastore files, with ranges.
//!
//! [`MockInventory`] builds what it holds, as an ESXi host or a vCenter.
//! Tests make it fail ([`MockVsphere::fail_file`],
//! [`MockVsphere::expire_sessions`], [`MockVsphere::fault`], …) and then look
//! at what it was asked ([`MockVsphere::calls`]), that nothing could change
//! the VMware side ([`MockVsphere::changing_calls`]) and that nobody is left
//! logged in ([`MockVsphere::sessions`]).

mod inventory;
mod server;

pub use inventory::{MockDisk, MockInventory, MockNic, MockVm, pattern};

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use tokio::net::TcpListener;
use tokio::task::{AbortHandle, JoinHandle};
use xapi::Fingerprint;

/// User the mock lets in.
pub const USERNAME: &str = "root";
/// The user's password (test-only, not a real credential). It needs escaping
/// in XML.
pub const PASSWORD: &str = "mock<vsphere>&\"password\"";

const CERT_PEM: &str = include_str!("../../../../tests/fixtures/mock-server.cert.pem");
const KEY_PEM: &str = include_str!("../../../../tests/fixtures/mock-server.key.pem");

/// How a file request fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileFailure {
    /// This HTTP status instead of the file.
    Status(u16),
    /// The connection drops after so many bytes of an answer.
    DropAfter(u64),
    /// Nothing more comes after so many bytes; the connection stays open.
    StallAfter(u64),
}

/// A request the mock received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockCall {
    /// `GET`, `HEAD`, `POST`, …
    pub http_method: String,
    /// Path and query, as sent.
    pub target: String,
    /// The SOAP method of a call to `/sdk`.
    pub soap_method: Option<String>,
    /// First and last byte asked for.
    pub range: Option<(u64, u64)>,
    /// The `SOAPAction` header.
    pub soap_action: Option<String>,
}

#[derive(Default)]
struct Session {
    logged_in: bool,
    /// Type names of the views, by id.
    views: HashMap<String, HashSet<String>>,
    /// Objects not sent yet, by token.
    pages: HashMap<String, Vec<String>>,
}

struct State {
    inventory: MockInventory,
    sessions: HashMap<String, Session>,
    cookies: Vec<String>,
    counter: u64,
    calls: Vec<MockCall>,
    page_size: usize,
    file_failures: Vec<(String, FileFailure, u32)>,
    ignore_ranges: bool,
    no_head: bool,
    faults: HashMap<String, String>,
    answers: HashMap<String, (u16, Vec<u8>)>,
}

/// A running mock vSphere server. Stops when dropped.
pub struct MockVsphere {
    addr: SocketAddr,
    state: Arc<Mutex<State>>,
    accept: JoinHandle<()>,
    connections: Arc<Mutex<Vec<AbortHandle>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for MockVsphere {
    fn drop(&mut self) {
        self.stop();
    }
}

impl MockVsphere {
    /// Starts a server on a free local port.
    ///
    /// # Panics
    /// If no port can be opened.
    pub async fn start(inventory: MockInventory) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind mock vSphere");
        let addr = listener.local_addr().expect("local address");
        let state = Arc::new(Mutex::new(State {
            inventory,
            sessions: HashMap::new(),
            cookies: Vec::new(),
            counter: 0,
            calls: Vec::new(),
            page_size: 1000,
            file_failures: Vec::new(),
            ignore_ranges: false,
            no_head: false,
            faults: HashMap::new(),
            answers: HashMap::new(),
        }));
        let connections: Arc<Mutex<Vec<AbortHandle>>> = Arc::default();
        let accept = tokio::spawn(server::accept(listener, state.clone(), connections.clone()));
        Self {
            addr,
            state,
            accept,
            connections,
        }
    }

    /// `127.0.0.1:port`, for [`crate::Client::connect`].
    pub fn address(&self) -> String {
        self.addr.to_string()
    }

    /// The fingerprint of its certificate.
    pub fn fingerprint(&self) -> Fingerprint {
        let der = CertificateDer::from_pem_slice(CERT_PEM.as_bytes()).expect("fixture certificate");
        Fingerprint::of_der(der.as_ref())
    }

    /// Goes away: closes every connection and the port.
    pub fn stop(&self) {
        self.accept.abort();
        for connection in lock(&self.connections).drain(..) {
            connection.abort();
        }
    }

    /// Changes what the server holds.
    pub fn change<T>(&self, change: impl FnOnce(&mut MockInventory) -> T) -> T {
        change(&mut lock(&self.state).inventory)
    }

    /// Sends at most so many objects per page, whatever is asked for.
    pub fn set_page_size(&self, objects: usize) {
        lock(&self.state).page_size = objects.max(1);
    }

    /// Makes the next `times` `GET`s of files whose path ends with `file`
    /// fail ([`FileFailure::Status`]: `HEAD`s too).
    pub fn fail_file(&self, file: &str, failure: FileFailure, times: u32) {
        lock(&self.state)
            .file_failures
            .push((file.to_owned(), failure, times));
    }

    /// Answers range requests with the whole file, status 200.
    pub fn set_ignore_ranges(&self, ignore: bool) {
        lock(&self.state).ignore_ranges = ignore;
    }

    /// Refuses `HEAD` with status 405.
    pub fn set_no_head(&self, no_head: bool) {
        lock(&self.state).no_head = no_head;
    }

    /// Ends every session, as when idle for too long.
    pub fn expire_sessions(&self) {
        lock(&self.state).sessions.clear();
    }

    /// Makes a SOAP method fail with a vim25 fault (`NoPermission`,
    /// `NotAuthenticated`, `SystemError`, …) from now on. `Login` fails
    /// before it makes a session.
    pub fn fault(&self, method: &str, kind: &str) {
        lock(&self.state)
            .faults
            .insert(method.to_owned(), kind.to_owned());
    }

    /// Makes a SOAP method answer with this status and body from now on.
    /// The call still has its effect.
    pub fn answer(&self, method: &str, status: u16, body: impl Into<Vec<u8>>) {
        lock(&self.state)
            .answers
            .insert(method.to_owned(), (status, body.into()));
    }

    /// Undoes [`MockVsphere::fault`], [`MockVsphere::answer`] and
    /// [`MockVsphere::fail_file`].
    pub fn clear_failures(&self) {
        let mut state = lock(&self.state);
        state.faults.clear();
        state.answers.clear();
        state.file_failures.clear();
    }

    /// Every request so far, in order.
    pub fn calls(&self) -> Vec<MockCall> {
        lock(&self.state).calls.clone()
    }

    /// How often a SOAP method was called.
    pub fn call_count(&self, soap_method: &str) -> usize {
        lock(&self.state)
            .calls
            .iter()
            .filter(|c| c.soap_method.as_deref() == Some(soap_method))
            .count()
    }

    /// The requests that would change something on the VMware side: anything
    /// but reading, the session itself and its views. Must be empty for a
    /// read-only client.
    pub fn changing_calls(&self) -> Vec<MockCall> {
        const HARMLESS: [&str; 9] = [
            "RetrieveServiceContent",
            "Login",
            "Logout",
            "CurrentTime",
            "CreateContainerView",
            "DestroyView",
            "RetrievePropertiesEx",
            "ContinueRetrievePropertiesEx",
            "CancelRetrievePropertiesEx",
        ];
        self.calls()
            .into_iter()
            .filter(|c| match &c.soap_method {
                Some(method) => !HARMLESS.contains(&method.as_str()),
                None => !matches!(c.http_method.as_str(), "GET" | "HEAD"),
            })
            .collect()
    }

    /// How many sessions are logged in now.
    pub fn sessions(&self) -> usize {
        lock(&self.state)
            .sessions
            .values()
            .filter(|s| s.logged_in)
            .count()
    }

    /// Waits up to five seconds for every session to be logged out, for the
    /// logout that a dropped client starts. Returns whether they are.
    pub async fn wait_logged_out(&self) -> bool {
        for _ in 0..500 {
            if self.sessions() == 0 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    /// Every session cookie value given so far, to search logs for.
    pub fn session_cookies(&self) -> Vec<String> {
        lock(&self.state).cookies.clone()
    }
}
