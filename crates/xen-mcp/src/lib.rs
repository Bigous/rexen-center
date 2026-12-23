//! A Model Context Protocol (MCP) server for the management console,
//! started with `rexencenter --mcp`: an MCP client (an AI assistant) can read
//! the pools, hosts, VMs, storage, networks, alerts and performance data of
//! the saved servers and, when the configuration allows it, change the VMs
//! it names: lifecycle, snapshots, configuration, disks, migration,
//! provisioning, tags and folders, in groups switched on by name.
//!
//! * It reuses the console's saved servers, pinned certificates and saved
//!   passwords ([`xen_core::Store`], opened read only: it never changes the
//!   server list, the pins or the keyring) and its backend: each server is
//!   a connection that keeps a live cache through `event.from`, so read
//!   tools answer from the cache ([`tools`]).
//! * Write tools are off by default; when on ([`config`]), they touch only
//!   the VMs of a per-server allow-list (and the SRs, networks and hosts
//!   allowed as targets), go through the window's operations, rules and
//!   RBAC check, and say what they would do with `dry_run` ([`writes`]).
//! * A change runs once the person agreed: `confirm: true`, a question
//!   asked through the MCP client, or a dialog in the running window
//!   ([`plans`], [`approval`]). Several changes go in one plan, approved
//!   as a whole.
//! * Every tool call and resource read goes to an audit log ([`audit`]).
//! * Nothing hands out a password, a session reference or the keyring: the
//!   backend holds them and no view includes them ([`views`]).
//! * Two transports lead to the same request handler ([`protocol`]):
//!   stdio, one JSON-RPC message per line, and with `--http` MCP's
//!   Streamable HTTP ([`http`]), behind a bearer token ([`token`]).

pub mod approval;
pub mod audit;
pub mod config;
mod health;
pub mod http;
pub mod perf;
pub mod plans;
pub mod protocol;
mod reads;
pub mod resources;
pub mod server;
pub mod token;
pub mod tools;
pub mod views;
mod write_checks;
mod write_defs;
pub mod writes;

use std::sync::Arc;

use xen_core::secrets::{SecretError, SecretStore};
use xen_core::{BackendOptions, Store};

pub use audit::AuditLog;
pub use config::McpConfig;
pub use server::McpServer;

/// A secret store that reads through `inner` and refuses to change it, so
/// the MCP server never writes to (or deletes from) the keyring.
pub struct ReadOnlySecrets<S>(pub S);

impl<S: SecretStore> SecretStore for ReadOnlySecrets<S> {
    fn get(&self, account: &str) -> Result<Option<String>, SecretError> {
        self.0.get(account)
    }

    fn set(&self, _account: &str, _secret: &str) -> Result<(), SecretError> {
        Err(SecretError(
            "the MCP server does not change saved passwords".into(),
        ))
    }

    fn delete(&self, _account: &str) -> Result<(), SecretError> {
        Err(SecretError(
            "the MCP server does not change saved passwords".into(),
        ))
    }
}

fn backend_options(store: Arc<Store>, originator: String) -> BackendOptions {
    BackendOptions {
        originator,
        store,
        // The MCP server makes only the calls a tool asks for.
        updates_auto_check: false,
        ..BackendOptions::default()
    }
}

/// How long a running HTTP server uses the token it read before asking
/// the keyring again.
const TOKEN_REFRESH: std::time::Duration = std::time::Duration::from_secs(5);

/// What [`run_http`] serves on.
pub struct HttpOptions<F> {
    pub address: std::net::SocketAddr,
    /// The keyring entry of the bearer token.
    pub token: token::TokenStore,
    /// Gets the endpoint's address once the server listens.
    pub ready: F,
}

/// Runs the MCP server over HTTP until `stop` resolves (a termination
/// signal), then logs out of every server. An error is the reason nothing
/// was served.
pub async fn run_http(
    http: HttpOptions<impl FnOnce(&str)>,
    store: Arc<Store>,
    originator: String,
    config: McpConfig,
    audit: AuditLog,
    approvals: Option<approval::Approvals>,
    stop: impl std::future::Future<Output = ()>,
) -> Result<(), String> {
    let listener = http::Listener::bind(http.address, &config.http).await?;
    let token = token::TokenGuard::open(http.token, TOKEN_REFRESH)
        .await
        .map_err(|e| {
            format!("the MCP token is kept in the system's keyring, which cannot be used: {e}")
        })?;
    let server =
        McpServer::start_with(backend_options(store, originator), config, audit, approvals).await;
    (http.ready)(&listener.url());
    listener
        .serve(server.clone(), token, http::Limits::default(), stop)
        .await;
    tracing::info!("termination signal; stopping the MCP server");
    server.shutdown().await;
    Ok(())
}

/// Runs the MCP server on standard input and output until the client
/// closes standard input or `stop` resolves (a termination signal), then
/// logs out of every server.
pub async fn run_stdio(
    store: Arc<Store>,
    originator: String,
    config: McpConfig,
    audit: AuditLog,
    approvals: Option<approval::Approvals>,
    stop: impl std::future::Future<Output = ()>,
) -> std::io::Result<()> {
    let server =
        McpServer::start_with(backend_options(store, originator), config, audit, approvals).await;
    let result = tokio::select! {
        r = protocol::serve(tokio::io::stdin(), tokio::io::stdout(), server.clone()) => r,
        () = stop => {
            tracing::info!("termination signal; stopping the MCP server");
            Ok(())
        }
    };
    server.shutdown().await;
    result
}
