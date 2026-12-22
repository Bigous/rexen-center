//! The MCP server's configuration file, `mcp.toml` in the configuration
//! folder (next to `settings.toml`):
//!
//! ```toml
//! # Saved servers to connect to (addresses as in the server list).
//! # Empty or absent: every saved server.
//! servers = ["10.0.0.1"]
//!
//! [writes]
//! # Write tools are off unless this is true.
//! enabled = false
//! # The groups of write tools that exist. Absent: `lifecycle` and
//! # `snapshots` as they were before groups (and no plan tools).
//! groups = ["lifecycle", "snapshots", "config", "disks", "migration",
//!           "provisioning", "organization", "alerts"]
//! # Tools that destroy a VM or a disk exist only when this is true.
//! destructive = false
//! # Who agrees to a change: "confirm" (the call says `confirm: true`),
//! # "client" (the MCP client asks the person) or "window" (the running
//! # window asks).
//! approval = "confirm"
//! # How long a proposed plan can still be run.
//! plan_expiry_minutes = 15
//!
//! # Per server, the only VMs the write tools may touch: UUIDs or exact
//! # names. A server without an entry allows no writes.
//! [writes.allow]
//! "10.0.0.1" = ["test-vm-01", "0b0b0b0b-0000-4000-8000-000000000003"]
//!
//! # Also every VM carrying one of these tags.
//! [writes.allow_tags]
//! "10.0.0.1" = ["mcp-managed"]
//!
//! # The SRs, networks and hosts a tool may use as a target (UUIDs or
//! # exact names).
//! [writes.allow_targets]
//! "10.0.0.1" = { srs = ["nfs-lab"], networks = ["lab-net"], hosts = ["host-2"] }
//!
//! # Only for the HTTP transport (`--mcp --http`).
//! [http]
//! # Serve an address other machines reach; needs `cert` and `key`.
//! allow_remote = false
//! # PEM files (a relative path starts at this file's folder).
//! cert = "mcp.cert.pem"
//! key = "mcp.key.pem"
//! # Browser origins that may connect. Empty: none.
//! allowed_origins = []
//! ```
//!
//! A missing file means the defaults: every saved server, read only. An
//! unknown key is an error, so a misspelt switch (`enable = true`) does not
//! silently leave the server in another mode than intended.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use xapi::Endpoint;

/// The file name, in the configuration folder.
pub const CONFIG_FILE: &str = "mcp.toml";

/// Contents of `mcp.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    /// Saved servers to connect to; empty means all of them.
    pub servers: Vec<String>,
    pub writes: WriteConfig,
    pub http: HttpConfig,
    /// How long a tool waits for a server that is still connecting.
    pub connect_wait_seconds: u64,
    /// How long a write tool waits for its operation to finish.
    pub operation_timeout_seconds: u64,
    /// How long the performance tool waits for the data to load.
    pub performance_wait_seconds: u64,
    /// How long a change waits for the person's approval (in the MCP
    /// client or in the window).
    pub approval_wait_seconds: u64,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            servers: Vec::new(),
            writes: WriteConfig::default(),
            http: HttpConfig::default(),
            connect_wait_seconds: 30,
            operation_timeout_seconds: 600,
            performance_wait_seconds: 60,
            approval_wait_seconds: 300,
        }
    }
}

/// A group of write tools, switched on by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    Lifecycle,
    Snapshots,
    Config,
    Disks,
    Migration,
    Provisioning,
    Organization,
    Alerts,
}

impl Group {
    pub const ALL: [Group; 8] = [
        Group::Lifecycle,
        Group::Snapshots,
        Group::Config,
        Group::Disks,
        Group::Migration,
        Group::Provisioning,
        Group::Organization,
        Group::Alerts,
    ];

    /// The name in `mcp.toml`.
    pub fn name(self) -> &'static str {
        match self {
            Group::Lifecycle => "lifecycle",
            Group::Snapshots => "snapshots",
            Group::Config => "config",
            Group::Disks => "disks",
            Group::Migration => "migration",
            Group::Provisioning => "provisioning",
            Group::Organization => "organization",
            Group::Alerts => "alerts",
        }
    }
}

/// Who agrees to a change before it runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Approval {
    /// The call says `confirm: true`.
    #[default]
    Confirm,
    /// The MCP client asks the person (elicitation).
    Client,
    /// The running window asks the person.
    Window,
}

impl Approval {
    pub fn name(self) -> &'static str {
        match self {
            Approval::Confirm => "confirm",
            Approval::Client => "client",
            Approval::Window => "window",
        }
    }
}

/// What a tool may use as a target on one server: UUIDs or exact names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Targets {
    pub srs: Vec<String>,
    pub networks: Vec<String>,
    pub hosts: Vec<String>,
}

/// The write switch, the groups and the allow-lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WriteConfig {
    pub enabled: bool,
    /// The groups that exist; `None` is the configuration from before
    /// groups: `lifecycle` and `snapshots` with the tools they had then.
    pub groups: Option<Vec<Group>>,
    /// Tools that destroy a VM or a disk exist.
    pub destructive: bool,
    pub approval: Approval,
    /// How long a proposed plan can still be run.
    pub plan_expiry_minutes: u64,
    /// Server address → VM UUIDs or names.
    pub allow: BTreeMap<String, Vec<String>>,
    /// Server address → tags whose VMs are allowed too.
    pub allow_tags: BTreeMap<String, Vec<String>>,
    /// Server address → what a tool may use as a target.
    pub allow_targets: BTreeMap<String, Targets>,
}

impl Default for WriteConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            groups: None,
            destructive: false,
            approval: Approval::default(),
            plan_expiry_minutes: 15,
            allow: BTreeMap::new(),
            allow_tags: BTreeMap::new(),
            allow_targets: BTreeMap::new(),
        }
    }
}

impl WriteConfig {
    /// Whether `group`'s tools exist.
    pub fn has_group(&self, group: Group) -> bool {
        self.enabled
            && match &self.groups {
                Some(groups) => groups.contains(&group),
                None => matches!(group, Group::Lifecycle | Group::Snapshots),
            }
    }

    /// The configuration is the one from before groups: the tool list is
    /// the one it had then.
    pub fn legacy(&self) -> bool {
        self.groups.is_none() && self.approval == Approval::Confirm
    }

    /// Whether the plan tools exist.
    pub fn plans(&self) -> bool {
        self.enabled && !self.legacy()
    }
}

/// Who may connect to the HTTP transport.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpConfig {
    /// Addresses other than loopback may be served (with TLS).
    pub allow_remote: bool,
    /// The certificate chain, a PEM file.
    pub cert: Option<PathBuf>,
    /// Its private key, a PEM file.
    pub key: Option<PathBuf>,
    /// Browser origins that may connect.
    pub allowed_origins: Vec<String>,
}

impl HttpConfig {
    /// Refuses, with the reason, an address the configuration does not
    /// allow.
    pub fn check(&self, address: SocketAddr) -> Result<(), String> {
        let tls = match (&self.cert, &self.key) {
            (Some(_), Some(_)) => true,
            (None, None) => false,
            _ => return Err("[http] in mcp.toml needs both `cert` and `key`, or neither".into()),
        };
        if address.ip().to_canonical().is_loopback() || (self.allow_remote && tls) {
            return Ok(());
        }
        let missing = match (self.allow_remote, tls) {
            (false, false) => "`allow_remote = true`, and a certificate (`cert` and `key`)",
            (false, true) => "`allow_remote = true`",
            _ => "a certificate (`cert` and `key`)",
        };
        Err(format!(
            "{address} can be reached from other machines: that needs {missing} in [http] of mcp.toml"
        ))
    }

    /// Makes the relative paths start at `folder`.
    fn resolve_in(&mut self, folder: &Path) {
        for path in [&mut self.cert, &mut self.key].into_iter().flatten() {
            *path = folder.join(&*path);
        }
    }
}

/// Why `mcp.toml` could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

impl McpConfig {
    /// Reads `path`; a missing file gives the defaults.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(ConfigError(format!("{}: {e}", path.display()))),
        };
        let mut config =
            Self::parse(&text).map_err(|e| ConfigError(format!("{}: {}", path.display(), e.0)))?;
        if let Some(folder) = path.parent() {
            config.http.resolve_in(folder);
        }
        Ok(config)
    }

    /// Parses the file's text.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        toml::from_str(text).map_err(|e| ConfigError(e.to_string()))
    }

    /// Whether `address` (a saved server address) is one to connect to.
    pub fn selects(&self, address: &str) -> bool {
        self.servers.is_empty() || self.servers.iter().any(|s| same_server(s, address))
    }

    /// The allow-list entries of server `address`: the entry whose key
    /// names the same server (any address form), if any.
    pub fn allowed_for<'a>(&'a self, addresses: &[&str]) -> Option<&'a [String]> {
        entry(&self.writes.allow, addresses).map(Vec::as_slice)
    }

    /// The tags whose VMs are allowed on the server.
    pub fn allowed_tags_for<'a>(&'a self, addresses: &[&str]) -> &'a [String] {
        entry(&self.writes.allow_tags, addresses).map_or(&[], Vec::as_slice)
    }

    /// What a tool may use as a target on the server.
    pub fn targets_for<'a>(&'a self, addresses: &[&str]) -> Option<&'a Targets> {
        entry(&self.writes.allow_targets, addresses)
    }

    /// Whether the server has a write entry of any kind (the
    /// organization and alert tools need one).
    pub fn has_write_entry(&self, addresses: &[&str]) -> bool {
        entry(&self.writes.allow, addresses).is_some()
            || entry(&self.writes.allow_tags, addresses).is_some()
    }
}

/// The value whose key names one of `addresses` (any address form).
fn entry<'a, T>(map: &'a BTreeMap<String, T>, addresses: &[&str]) -> Option<&'a T> {
    map.iter()
        .find(|(key, _)| addresses.iter().any(|a| same_server(key, a)))
        .map(|(_, value)| value)
}

/// Whether two addresses name the same server (`10.0.0.1`,
/// `https://10.0.0.1:443` and `10.0.0.1:443` do).
pub fn same_server(a: &str, b: &str) -> bool {
    normalize(a) == normalize(b)
}

fn normalize(address: &str) -> String {
    Endpoint::parse(address.trim()).map_or_else(|_| address.trim().to_owned(), |e| e.base_url())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_read_only_and_select_everything() {
        let config = McpConfig::parse("").unwrap();
        assert!(!config.writes.enabled);
        assert!(config.writes.allow.is_empty());
        assert!(config.selects("10.0.0.1"));
        assert_eq!(config, McpConfig::default());
        let missing = McpConfig::load(Path::new("/nonexistent/mcp.toml")).unwrap();
        assert_eq!(missing, McpConfig::default());
    }

    #[test]
    fn parses_the_switch_and_the_allow_list() {
        let config = McpConfig::parse(
            r#"
servers = ["10.0.0.1"]
[writes]
enabled = true
[writes.allow]
"https://10.0.0.1:443" = ["test-vm", "0b0b0b0b-0000-4000-8000-000000000003"]
"#,
        )
        .unwrap();
        assert!(config.writes.enabled);
        assert!(config.selects("10.0.0.1"));
        assert!(config.selects("10.0.0.1:443"));
        assert!(!config.selects("10.0.0.2"));
        assert_eq!(config.allowed_for(&["10.0.0.1"]).unwrap().len(), 2);
        assert!(config.allowed_for(&["10.0.0.2"]).is_none());
    }

    #[test]
    fn groups_approval_and_targets() {
        let legacy = McpConfig::parse("[writes]\nenabled = true\n")
            .unwrap()
            .writes;
        assert!(legacy.legacy() && !legacy.plans());
        assert!(legacy.has_group(Group::Lifecycle) && legacy.has_group(Group::Snapshots));
        assert!(!legacy.has_group(Group::Config));
        let config = McpConfig::parse(
            r#"
[writes]
enabled = true
groups = ["config", "disks"]
destructive = true
approval = "window"
plan_expiry_minutes = 5
[writes.allow_tags]
"10.0.0.1" = ["mcp-managed"]
[writes.allow_targets]
"10.0.0.1:443" = { srs = ["nfs-lab"], hosts = ["host-2"] }
"#,
        )
        .unwrap();
        let w = &config.writes;
        assert!(!w.legacy() && w.plans() && w.destructive);
        assert!(w.has_group(Group::Disks) && !w.has_group(Group::Lifecycle));
        assert_eq!(w.approval, Approval::Window);
        assert_eq!(w.plan_expiry_minutes, 5);
        assert_eq!(config.allowed_tags_for(&["10.0.0.1"]), ["mcp-managed"]);
        assert!(config.has_write_entry(&["https://10.0.0.1"]));
        assert!(!config.has_write_entry(&["10.0.0.2"]));
        let targets = config.targets_for(&["10.0.0.1"]).unwrap();
        assert_eq!(targets.srs, ["nfs-lab"]);
        assert!(targets.networks.is_empty());
        // Off: no group exists, whatever is listed.
        let off = McpConfig::parse("[writes]\ngroups = [\"disks\"]\n").unwrap();
        assert!(!off.writes.has_group(Group::Disks) && !off.writes.plans());
        // An unknown group, approval mode or target kind is an error.
        assert!(McpConfig::parse("[writes]\ngroups = [\"disk\"]\n").is_err());
        assert!(McpConfig::parse("[writes]\napproval = \"ask\"\n").is_err());
        assert!(McpConfig::parse("[writes.allow_targets]\n\"a\" = { vms = [\"x\"] }\n").is_err());
    }

    #[test]
    fn only_loopback_unless_remote_is_allowed_with_tls() {
        let check = |text: &str, address: &str| {
            McpConfig::parse(text)
                .unwrap()
                .http
                .check(address.parse().unwrap())
        };
        for loopback in ["127.0.0.1:0", "[::1]:80", "[::ffff:127.0.0.1]:80"] {
            assert_eq!(check("", loopback), Ok(()));
        }
        let tls = "cert = \"c\"\nkey = \"k\"\n";
        for remote in ["0.0.0.0:80", "192.0.2.1:80", "[::]:80"] {
            let e = check("", remote).unwrap_err();
            assert!(e.contains("allow_remote") && e.contains("cert"), "{e}");
            let e = check("[http]\nallow_remote = true\n", remote).unwrap_err();
            assert!(!e.contains("allow_remote") && e.contains("cert"), "{e}");
            let e = check(&format!("[http]\n{tls}"), remote).unwrap_err();
            assert!(e.contains("allow_remote") && !e.contains("cert"), "{e}");
            let both = format!("[http]\nallow_remote = true\n{tls}");
            assert_eq!(check(&both, remote), Ok(()));
        }
        assert!(check("[http]\ncert = \"c\"\n", "127.0.0.1:0").is_err());
        assert!(McpConfig::parse("[http]\nallow_remot = true\n").is_err());
    }

    #[test]
    fn a_misspelt_key_is_an_error() {
        let e = McpConfig::parse("[writes]\nenable = true\n").unwrap_err();
        assert!(e.0.contains("enable"), "{e}");
        assert!(McpConfig::parse("write = true\n").is_err());
    }
}
