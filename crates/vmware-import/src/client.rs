//! The connection to a vSphere server: certificate, login, calls, logout.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use reqwest::header::{CONTENT_TYPE, COOKIE, HeaderMap, HeaderValue, SET_COOKIE};
use roxmltree::Node;
use tokio::runtime::Handle;
use tokio::task::AbortHandle;
use xapi::tls::RejectedCertificate;
use xapi::{Endpoint, Fingerprint};

use crate::error::{Error, Result};
use crate::soap;
use crate::xml::{self, MoRef, child, child_text, escape};

/// Every SOAP method this client calls. None changes the VMware side: a
/// container view is an object of the session, which nobody else sees and
/// which ends with it.
pub const READ_ONLY_CALLS: [&str; 8] = [
    "RetrieveServiceContent",
    "Login",
    "Logout",
    "CurrentTime",
    "CreateContainerView",
    "DestroyView",
    "RetrievePropertiesEx",
    "ContinueRetrievePropertiesEx",
];

/// Largest SOAP answer that is read.
const MAX_ANSWER: usize = 32 * 1024 * 1024;
/// Oldest API version (major, minor) that has every property asked for.
/// 6.7 is the oldest one supported; 6.5 is let in as nothing is missing.
const MIN_VERSION: (u32, u32) = (6, 5);
/// How long a logout may take.
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(15);

/// A password, hidden in `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    pub fn new(password: impl Into<String>) -> Self {
        Self(password.into())
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(***)")
    }
}

impl From<&str> for Password {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

impl From<String> for Password {
    fn from(s: String) -> Self {
        Self(s)
    }
}

/// Timeouts and limits of a [`Client`].
#[derive(Debug, Clone)]
pub struct ConnectOptions {
    /// For opening a connection.
    pub connect_timeout: Duration,
    /// For a whole SOAP call, and for the start of a file's answer.
    pub call_timeout: Duration,
    /// How long a file's transfer may stand still before it is tried again.
    pub stall_timeout: Duration,
    /// How many times in a row reading a file may fail before giving up.
    /// Getting some data in between starts the count again.
    pub retries: u32,
    /// Pause before the first retry; it doubles each time, up to 30 s.
    pub retry_delay: Duration,
    /// How often a call is made to keep the session from expiring.
    pub keep_alive: Duration,
    /// Objects asked for per page of the inventory.
    pub page_size: u32,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(15),
            call_timeout: Duration::from_secs(120),
            stall_timeout: Duration::from_secs(60),
            retries: 5,
            retry_delay: Duration::from_secs(1),
            keep_alive: Duration::from_secs(10 * 60),
            page_size: 100,
        }
    }
}

/// What kind of server answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiType {
    /// A single ESXi host (`HostAgent`).
    Esxi,
    /// A vCenter (`VirtualCenter`).
    VCenter,
}

/// What the server says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    /// Such as `VMware ESXi 8.0.2 build-22380479`.
    pub full_name: String,
    /// Product version, such as `8.0.2`.
    pub version: String,
    /// API version, such as `8.0.2.0`.
    pub api_version: String,
    pub api_type: ApiType,
}

/// The well-known objects of a server.
#[derive(Debug, Clone)]
pub(crate) struct ServiceContent {
    pub root_folder: MoRef,
    pub property_collector: MoRef,
    pub view_manager: MoRef,
    session_manager: MoRef,
    pub about: About,
}

impl ServiceContent {
    fn parse(value: Node<'_, '_>) -> Result<Self> {
        let missing = |what: &str| Error::NotVsphere(format!("it does not name its {what}"));
        let object = |name: &str| {
            child(value, name)
                .map(MoRef::from_node)
                .filter(|m| !m.id.is_empty())
                .ok_or_else(|| missing(name))
        };
        let about = child(value, "about").ok_or_else(|| missing("version"))?;
        let field = |name| child_text(about, name).unwrap_or_default().to_owned();
        let api_type = match child_text(about, "apiType") {
            Some("HostAgent") => ApiType::Esxi,
            Some("VirtualCenter") => ApiType::VCenter,
            _ => return Err(missing("API type")),
        };
        Ok(Self {
            root_folder: object("rootFolder")?,
            property_collector: object("propertyCollector")?,
            view_manager: object("viewManager")?,
            session_manager: object("sessionManager")?,
            about: About {
                full_name: field("fullName"),
                version: field("version"),
                api_version: field("apiVersion"),
                api_type,
            },
        })
    }
}

/// Where the login is. Decides which cookies are taken from answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Cookies may still be replaced: the login gives the session's.
    LoggingIn,
    LoggedIn,
    Closed,
}

/// What changes during a session. Has no `Debug`: it holds the cookie.
struct State {
    phase: Phase,
    /// Name and value.
    cookies: Vec<(String, String)>,
    service: Option<ServiceContent>,
    /// The `SOAPAction` header, which selects the API version.
    action: String,
    keep_alive: Option<AbortHandle>,
}

/// One session, shared by the client and the files opened with it. Logs out
/// when the last of them is dropped.
pub(crate) struct Shared {
    http: reqwest::Client,
    endpoint: Endpoint,
    rejected: RejectedCertificate,
    pub(crate) options: ConnectOptions,
    runtime: Handle,
    state: Mutex<State>,
}

impl Shared {
    fn new(
        endpoint: Endpoint,
        trust: Option<Fingerprint>,
        options: ConnectOptions,
    ) -> Result<Self> {
        let (tls, rejected) =
            xapi::tls::pinned_client_config_reporting(trust.into_iter().collect())
                .map_err(|e| Error::TlsSetup(e.to_string()))?;
        let http = reqwest::Client::builder()
            .connect_timeout(options.connect_timeout)
            .tcp_keepalive(Duration::from_secs(30))
            // The cookie must only go to this server.
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .http1_only()
            .tls_backend_preconfigured(tls)
            .build()
            .map_err(|e| Error::TlsSetup(e.without_url().to_string()))?;
        Ok(Self {
            http,
            endpoint,
            rejected,
            options,
            runtime: Handle::current(),
            state: Mutex::new(State {
                phase: Phase::LoggingIn,
                cookies: Vec::new(),
                service: None,
                action: "urn:vim25/6.5".to_owned(),
                keep_alive: None,
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn base_url(&self) -> String {
        self.endpoint.base_url()
    }

    pub(crate) fn service(&self) -> Result<ServiceContent> {
        self.state().service.clone().ok_or(Error::SessionExpired)
    }

    /// The session's cookies as a header that logs show as `Sensitive`.
    fn cookie_header(&self) -> Option<HeaderValue> {
        cookie_header(&self.state().cookies)
    }

    /// Keeps the cookies of an answer. Once logged in, only new ones: the
    /// session's own is needed for the logout.
    fn keep_cookies(&self, headers: &HeaderMap) {
        let mut state = self.state();
        if state.phase == Phase::Closed {
            return;
        }
        for header in headers.get_all(SET_COOKIE) {
            let Some((name, value)) = header
                .to_str()
                .ok()
                .and_then(|h| h.split(';').next())
                .and_then(|pair| pair.split_once('='))
            else {
                continue;
            };
            let (name, value) = (name.trim(), value.trim());
            let known = state.cookies.iter().position(|(n, _)| n == name);
            match known {
                Some(i) if state.phase == Phase::LoggingIn => {
                    value.clone_into(&mut state.cookies[i].1)
                }
                Some(_) => {}
                None if state.cookies.len() < 16 => {
                    state.cookies.push((name.to_owned(), value.to_owned()));
                }
                None => {}
            }
        }
    }

    /// Sends a request and waits for the head of the answer.
    pub(crate) async fn send(
        &self,
        mut request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response> {
        if self.state().phase == Phase::Closed {
            return Err(Error::SessionExpired);
        }
        if let Some(cookie) = self.cookie_header() {
            request = request.header(COOKIE, cookie);
        }
        let answer = tokio::time::timeout(self.options.call_timeout, request.send())
            .await
            .map_err(|_| Error::Timeout)?;
        answer.map_err(|e| self.transport_error(e))
    }

    /// Asks for a datastore file; `range` is the first and last byte.
    pub(crate) async fn file_request(
        &self,
        method: reqwest::Method,
        url: &str,
        range: Option<(u64, u64)>,
    ) -> Result<reqwest::Response> {
        let mut request = self.http.request(method, url);
        if let Some((first, last)) = range {
            request = request.header(reqwest::header::RANGE, format!("bytes={first}-{last}"));
        }
        let response = self.send(request).await?;
        if response.status().is_success() {
            // vCenter may add cookies of the host that serves the file.
            self.keep_cookies(response.headers());
        }
        Ok(response)
    }

    pub(crate) fn transport_error(&self, e: reqwest::Error) -> Error {
        if let Some(fingerprint) = self.rejected.take() {
            return Error::UntrustedCertificate {
                host: self.endpoint.authority(),
                fingerprint,
            };
        }
        if e.is_timeout() {
            return Error::Timeout;
        }
        Error::Transport(e.without_url())
    }

    fn soap_request(&self, method: &str, arguments: &str) -> reqwest::RequestBuilder {
        let action = self.state().action.clone();
        self.http
            .post(format!("{}/sdk", self.base_url()))
            .header(CONTENT_TYPE, "text/xml; charset=\"utf-8\"")
            .header("SOAPAction", action)
            .body(soap::envelope(method, arguments))
    }

    /// Calls `method` and gives its `<…Response>` element to `read`.
    /// Arguments are never logged: they may hold the password.
    pub(crate) async fn call<T>(
        &self,
        method: &'static str,
        arguments: &str,
        read: impl FnOnce(Node<'_, '_>) -> Result<T>,
    ) -> Result<T> {
        tracing::debug!(method, "vSphere call");
        let work = async {
            let mut response = self.send(self.soap_request(method, arguments)).await?;
            let status = response.status().as_u16();
            // Faults come with status 500.
            match status {
                200 | 500 => {}
                401 => return Err(Error::SessionExpired),
                _ => return Err(Error::Protocol(format!("HTTP {status} from /sdk"))),
            }
            // At once: if the rest of the answer to the login is lost, its
            // cookie is what the logout needs.
            self.keep_cookies(response.headers());
            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| self.transport_error(e))?
            {
                if body.len() + chunk.len() > MAX_ANSWER {
                    return Err(Error::ResponseTooLarge(method));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(body)
        };
        let body = tokio::time::timeout(self.options.call_timeout, work)
            .await
            .map_err(|_| Error::Timeout)??;
        let text = String::from_utf8(body)
            .map_err(|_| Error::Protocol("the answer is not UTF-8".to_owned()))?;
        let document = xml::parse(&text)?;
        read(soap::response(&document, method)?)
    }

    async fn logout(&self) -> Result<()> {
        if self.state().phase == Phase::Closed {
            return Ok(());
        }
        let manager = self.service()?.session_manager;
        match self
            .call("Logout", &manager.element("_this"), |_| Ok(()))
            .await
        {
            Ok(()) | Err(Error::SessionExpired) => {
                self.close();
                Ok(())
            }
            // Still open: the drop tries once more.
            Err(e) => Err(e),
        }
    }

    /// Forgets the session.
    fn close(&self) {
        let mut state = self.state();
        state.phase = Phase::Closed;
        state.cookies.clear();
        if let Some(task) = state.keep_alive.take() {
            task.abort();
        }
    }

    async fn keep_alive_call(&self) -> Result<()> {
        let this = MoRef::new("ServiceInstance", "ServiceInstance");
        self.call("CurrentTime", &this.element("_this"), |_| Ok(()))
            .await
    }
}

fn cookie_header(cookies: &[(String, String)]) -> Option<HeaderValue> {
    if cookies.is_empty() {
        return None;
    }
    let text: Vec<String> = cookies.iter().map(|(n, v)| format!("{n}={v}")).collect();
    let mut value = HeaderValue::from_str(&text.join("; ")).ok()?;
    value.set_sensitive(true);
    Some(value)
}

impl Drop for Shared {
    fn drop(&mut self) {
        // No other handle exists, so the lock is free.
        let (cookie, manager) = {
            let mut state = self.state();
            if let Some(task) = state.keep_alive.take() {
                task.abort();
            }
            if state.phase == Phase::Closed {
                return;
            }
            let manager = state.service.as_ref().map(|s| s.session_manager.clone());
            (cookie_header(&state.cookies), manager)
        };
        let (Some(cookie), Some(manager)) = (cookie, manager) else {
            return;
        };
        let request = self
            .soap_request("Logout", &manager.element("_this"))
            .header(COOKIE, cookie)
            .timeout(LOGOUT_TIMEOUT);
        self.runtime.spawn(async move {
            match request.send().await {
                Ok(_) => tracing::debug!("logged out of the vSphere server"),
                Err(e) => tracing::warn!("vSphere logout failed: {}", e.without_url()),
            }
        });
    }
}

/// A logged-in session on an ESXi host or a vCenter.
///
/// Clones share the session. See the crate documentation for how it ends.
#[derive(Clone)]
pub struct Client {
    pub(crate) shared: Arc<Shared>,
    about: About,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("server", &self.shared.endpoint.authority())
            .field("about", &self.about)
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Connects to `address` (`host`, `host:port` or an `https://` URL) and
    /// logs in. `trust` is the certificate the user accepted for it; see
    /// [`Error::UntrustedCertificate`].
    ///
    /// Must be called on a Tokio runtime with time and network enabled.
    pub async fn connect(
        address: &str,
        user: &str,
        password: Password,
        trust: Option<Fingerprint>,
    ) -> Result<Self> {
        Self::connect_with(address, user, password, trust, ConnectOptions::default()).await
    }

    /// [`Client::connect`] with other timeouts and limits.
    pub async fn connect_with(
        address: &str,
        user: &str,
        password: Password,
        trust: Option<Fingerprint>,
        options: ConnectOptions,
    ) -> Result<Self> {
        let endpoint = parse_address(address)?;
        let shared = Shared::new(endpoint, trust, options)?;
        let user = user.to_owned();
        // In a task of its own: if the caller gives up in the middle of the
        // login, it still ends, and the unused client logs out.
        tokio::spawn(log_in(shared, user, password))
            .await
            .map_err(|_| Error::Protocol("the login was interrupted".to_owned()))?
    }

    /// What the server says about itself.
    pub fn about(&self) -> &About {
        &self.about
    }

    /// Logs out and waits for it. The session is then closed for every clone
    /// and open file too: their calls fail with [`Error::SessionExpired`].
    /// Logging out twice, or from an expired session, is fine.
    pub async fn logout(&self) -> Result<()> {
        self.shared.logout().await
    }
}

fn parse_address(address: &str) -> Result<Endpoint> {
    // Checked first, without repeating it: it may hold a password.
    if address.contains('@') {
        return Err(Error::InvalidAddress(
            "give the user name separately".to_owned(),
        ));
    }
    let endpoint =
        Endpoint::parse(address).map_err(|_| Error::InvalidAddress(address.trim().to_owned()))?;
    if !endpoint.tls {
        return Err(Error::InvalidAddress("only HTTPS is supported".to_owned()));
    }
    Ok(endpoint)
}

async fn log_in(shared: Shared, user: String, password: Password) -> Result<Client> {
    let this = MoRef::new("ServiceInstance", "ServiceInstance");
    let service = shared
        .call("RetrieveServiceContent", &this.element("_this"), |r| {
            let value = child(r, "returnval")
                .ok_or_else(|| Error::NotVsphere("it does not describe itself".to_owned()))?;
            ServiceContent::parse(value)
        })
        .await
        .map_err(|e| match e {
            Error::Protocol(why) => Error::NotVsphere(why),
            Error::ResponseTooLarge(_) => Error::NotVsphere("its answer is too large".to_owned()),
            e => e,
        })?;
    let about = service.about.clone();
    let version = supported_version(&about.api_version)?;
    shared.state().service = Some(service.clone());

    let arguments = format!(
        "{}<userName>{}</userName><password>{}</password>",
        service.session_manager.element("_this"),
        escape(&user),
        escape(&password.0)
    );
    drop(password);
    // From here on the drop of `shared` logs out, even if the answer to the
    // login is lost.
    let login = shared.call("Login", &arguments, |_| Ok(())).await;
    drop(arguments);
    if let Err(e) = login {
        if matches!(e, Error::WrongLogin) {
            shared.close();
        }
        return Err(e);
    }
    {
        let mut state = shared.state();
        state.phase = Phase::LoggedIn;
        state.action = format!("urn:vim25/{version}");
    }
    if shared.cookie_header().is_none() {
        return Err(Error::NotVsphere("it gave no session".to_owned()));
    }
    let shared = Arc::new(shared);
    let task = tokio::spawn(keep_alive(
        Arc::downgrade(&shared),
        shared.options.keep_alive.max(Duration::from_millis(10)),
    ));
    shared.state().keep_alive = Some(task.abort_handle());
    tracing::debug!(version = about.version, "logged in to a vSphere server");
    Ok(Client { shared, about })
}

/// Makes a cheap call every `period`, for as long as the session is in use.
async fn keep_alive(session: Weak<Shared>, period: Duration) {
    loop {
        tokio::time::sleep(period).await;
        let Some(shared) = session.upgrade() else {
            return;
        };
        match shared.keep_alive_call().await {
            Ok(()) => {}
            Err(Error::SessionExpired) => return,
            Err(e) => tracing::debug!("vSphere keep-alive failed: {e}"),
        }
    }
}

/// Checks the API version and returns it for the `SOAPAction` header.
fn supported_version(version: &str) -> Result<&str> {
    let mut numbers = version.split('.').map(str::parse::<u32>);
    let well_formed = version.len() <= 32 && version.split('.').all(|p| p.parse::<u32>().is_ok());
    match (well_formed, numbers.next(), numbers.next()) {
        (true, Some(Ok(major)), Some(Ok(minor))) if (major, minor) >= MIN_VERSION => Ok(version),
        (true, Some(Ok(_)), Some(Ok(_))) => Err(Error::UnsupportedVersion {
            version: version.to_owned(),
        }),
        _ => Err(Error::NotVsphere("it does not name its version".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_checked() {
        for good in ["6.5", "6.7.3", "7.0.3.0", "8.0.2.0", "9.0.0.0"] {
            assert_eq!(supported_version(good).unwrap(), good);
        }
        assert!(matches!(
            supported_version("6.0"),
            Err(Error::UnsupportedVersion { .. })
        ));
        for bad in ["", "8", "8.x", "8.0\r\nX: y"] {
            assert!(matches!(supported_version(bad), Err(Error::NotVsphere(_))));
        }
    }

    #[test]
    fn addresses() {
        assert_eq!(parse_address("https://vc.lab/ui/").unwrap().port, 443);
        assert!(parse_address("http://vc.lab").is_err());
        let e = parse_address("https://root:s3cret@vc.lab").unwrap_err();
        assert!(!format!("{e} {e:?}").contains("s3cret"));
    }

    #[test]
    fn passwords_and_cookies_are_hidden() {
        assert_eq!(format!("{:?}", Password::new("s3cret")), "Password(***)");
        let header = cookie_header(&[("a".into(), "s3cret".into())]).unwrap();
        assert!(!format!("{header:?}").contains("s3cret"));
    }
}
