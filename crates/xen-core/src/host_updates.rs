//! Updates of the servers themselves (this console's own; the original
//! never handled XCP-ng's yum updates). Not to be confused with the
//! `xen-update` crate, which updates this application.
//!
//! * **What is pending.** XCP-ng's `updater.py` host plugin
//!   (`xcp-ng-xapi-plugins`, installed on every XCP-ng 8.2 and 8.3 host)
//!   answers `check_update` with a JSON list of packages ([`parse_packages`]).
//! * **Restart required.** As Xen Orchestra does, the time of an install is
//!   kept in the host's `other_config["rpm_patch_installation_time"]`
//!   (seconds, a float as text) and compared with `other_config["boot_time"]`
//!   ([`restart_required`]), so both tools agree. Whether an update needs
//!   only a toolstack restart cannot be known, so it is always a restart of
//!   the server.
//! * **Rolling pool update.** One server at a time, the coordinator first,
//!   as Xen Orchestra's: every server gets its updates, then each is
//!   emptied, restarted and enabled again. Its [`Plan`] lives in the pool's
//!   `other_config` ([`PLAN_KEY`]) so an interrupted run can be resumed
//!   from any console.
//!
//! This module holds the rules; [`crate::host_updates_run`] talks to the
//! server.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use xapi::{Host, HostRecord, PoolRecord, Ref, Vm, VmPowerState};

use crate::model::ConnectionModel;
use crate::objects;
use crate::operations::EvacuationBlocker;

/// The host plugin (`/etc/xapi.d/plugins/updater.py`).
pub const PLUGIN: &str = "updater.py";
/// Host `other_config` key: when updates were last installed (Xen
/// Orchestra's key and format).
pub const INSTALL_TIME: &str = "rpm_patch_installation_time";
/// Pool `other_config` key of a rolling update's [`Plan`].
pub const PLAN_KEY: &str = "rexen-center.rolling_update";
/// The plan format this version writes and resumes.
pub const PLAN_VERSION: u32 = 1;
/// How long a restarted server may take to come back, by default.
pub const DEFAULT_RESTART_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// The errors [`crate::host_updates_run`] reports itself (worded by the UI).
pub mod errors {
    /// The plugin's answer could not be read; params: the reason.
    pub const BAD_ANSWER: &str = "XENADMIN_UPDATES_BAD_ANSWER";
    /// A server did not come back in time; params: its name.
    pub const RESTART_TIMEOUT: &str = "XENADMIN_UPDATES_RESTART_TIMEOUT";
    /// A server still needs a restart after it restarted; params: its name.
    pub const STILL_PENDING: &str = "XENADMIN_UPDATES_STILL_PENDING";
    /// The connection did not come back in time.
    pub const CONNECTION_LOST: &str = "XENADMIN_UPDATES_CONNECTION_LOST";
    /// There is no rolling update to resume or discard.
    pub const NO_PLAN: &str = "XENADMIN_UPDATES_NO_PLAN";
    /// The recorded rolling update cannot be read by this version; params:
    /// its format version.
    pub const PLAN_UNREADABLE: &str = "XENADMIN_UPDATES_PLAN_UNREADABLE";
    /// VMs could not be moved back to their servers; params: their names.
    pub const NOT_MOVED_BACK: &str = "XENADMIN_UPDATES_NOT_MOVED_BACK";
    /// High availability could not be turned on again; params: the reason.
    pub const HA_NOT_RESTORED: &str = "XENADMIN_UPDATES_HA_NOT_RESTORED";
}

/// A package with an update available.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    /// The new version.
    pub version: String,
    pub release: String,
    /// The package's summary.
    pub description: String,
    /// Bytes.
    pub size: u64,
}

impl Package {
    /// `version-release`, as yum prints it.
    pub fn full_version(&self) -> String {
        if self.release.is_empty() {
            self.version.clone()
        } else {
            format!("{}-{}", self.version, self.release)
        }
    }
}

/// `check_update`'s answer: a JSON array of objects with `name`, `version`,
/// `release`, `description`, `size` (and `changelog`, `url`, `license`,
/// which are not kept).
pub fn parse_packages(answer: &str) -> Result<Vec<Package>, String> {
    let value: serde_json::Value =
        serde_json::from_str(answer.trim()).map_err(|e| format!("not JSON: {e}"))?;
    let Some(list) = value.as_array() else {
        if let Some(error) = value.get("error") {
            return Err(error.to_string());
        }
        return Err("not a list of packages".to_owned());
    };
    let text = |p: &serde_json::Value, key: &str| {
        p.get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let mut out = Vec::new();
    for p in list {
        let name = text(p, "name");
        if name.is_empty() {
            return Err("a package without a name".to_owned());
        }
        let size = p.get("size").and_then(|s| {
            s.as_u64()
                .or_else(|| s.as_str().and_then(|s| s.parse().ok()))
        });
        out.push(Package {
            name,
            version: text(p, "version"),
            release: text(p, "release"),
            description: text(p, "description"),
            size: size.unwrap_or(0),
        });
    }
    out.sort_by(|a, b| objects::natural_cmp(&a.name, &b.name));
    Ok(out)
}

/// Whether the plugin refused because it is busy with another operation
/// (worth another try): `Failure('-1', ['The updater plugin is busy …'])`
/// or `'Update already in progress'`.
pub fn is_busy(error: &xapi::Error) -> bool {
    let xapi::Error::Api { params, .. } = error else {
        return false;
    };
    params.iter().any(|p| {
        let p = p.to_ascii_lowercase();
        p.contains("plugin is busy") || p.contains("already in progress")
    })
}

/// Whether the server has no `updater.py` plugin (not XCP-ng, or removed).
pub fn is_missing_plugin(error: &xapi::Error) -> bool {
    error.is_api("XENAPI_MISSING_PLUGIN")
}

fn seconds(host: &HostRecord, key: &str) -> Option<f64> {
    host.other_config.get(key)?.trim().parse().ok()
}

/// Whether updates were installed on `host` since it last started
/// (Xen Orchestra's `rebootRequired`).
pub fn restart_required(host: &HostRecord) -> bool {
    match (seconds(host, "boot_time"), seconds(host, INSTALL_TIME)) {
        (Some(boot), Some(installed)) => boot < installed,
        _ => false,
    }
}

/// What the last check found on one server.
#[derive(Debug, Clone)]
pub struct HostCheck {
    pub checked: SystemTime,
    pub result: Result<Vec<Package>, Arc<xapi::Error>>,
}

/// What is known about the updates of one connection's servers.
#[derive(Debug, Clone, Default)]
pub struct UpdatesView {
    pub hosts: HashMap<Ref<Host>, HostCheck>,
    /// A check is running.
    pub checking: bool,
    /// The session's role may not ask (`host.call_plugin`).
    pub denied: bool,
}

impl UpdatesView {
    /// When the servers were last checked (the oldest check).
    pub fn last_checked(&self) -> Option<SystemTime> {
        self.hosts.values().map(|c| c.checked).min()
    }
}

/// The Updates row of one server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostStatus {
    /// Never checked.
    Unknown,
    /// The check failed; the error's text is the UI's to word.
    Failed,
    UpToDate,
    /// This many packages have an update.
    Available(usize),
}

/// The status of `host` and whether it must restart.
pub fn host_status(
    model: &ConnectionModel,
    updates: &UpdatesView,
    host: &Ref<Host>,
) -> (HostStatus, bool) {
    let restart = model.hosts.get(host).is_some_and(|h| restart_required(h));
    let status = match updates.hosts.get(host).map(|c| &c.result) {
        None => HostStatus::Unknown,
        Some(Err(_)) => HostStatus::Failed,
        Some(Ok(p)) if p.is_empty() => HostStatus::UpToDate,
        Some(Ok(p)) => HostStatus::Available(p.len()),
    };
    (status, restart)
}

/// The Updates row of a pool or standalone server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PoolStatus {
    pub hosts: usize,
    /// Servers with updates available.
    pub outdated: usize,
    /// Distinct packages with an update on some server.
    pub packages: usize,
    /// Servers that must restart.
    pub restart: usize,
    /// Servers whose check failed.
    pub failed: usize,
    /// Servers never checked.
    pub unknown: usize,
    /// The servers do not all have the same updates pending (or only some
    /// must restart): the pool is partly updated.
    pub mixed: bool,
}

impl PoolStatus {
    /// Something to do.
    pub fn needs_attention(&self) -> bool {
        self.outdated > 0 || self.restart > 0
    }
}

pub fn pool_status(model: &ConnectionModel, updates: &UpdatesView) -> PoolStatus {
    let mut out = PoolStatus::default();
    let mut names = std::collections::BTreeSet::new();
    let mut sets: Vec<Vec<String>> = Vec::new();
    for host in model.hosts.keys() {
        out.hosts += 1;
        let (status, restart) = host_status(model, updates, host);
        out.restart += usize::from(restart);
        match status {
            HostStatus::Unknown => out.unknown += 1,
            HostStatus::Failed => out.failed += 1,
            HostStatus::UpToDate => sets.push(Vec::new()),
            HostStatus::Available(_) => {
                out.outdated += 1;
                let packages = updates.hosts[host].result.as_ref().ok();
                let set: Vec<String> = packages
                    .into_iter()
                    .flatten()
                    .map(|p| format!("{} {}", p.name, p.full_version()))
                    .collect();
                names.extend(packages.into_iter().flatten().map(|p| p.name.clone()));
                sets.push(set);
            }
        }
    }
    out.packages = names.len();
    out.mixed =
        sets.windows(2).any(|w| w[0] != w[1]) || (out.restart > 0 && out.restart < out.hosts);
    out
}

/// The servers in the order they are updated and restarted: the
/// coordinator, then the others by name.
pub fn order(model: &ConnectionModel) -> Vec<Ref<Host>> {
    let mut hosts: Vec<_> = objects::sorted_hosts(model)
        .into_iter()
        .map(|(r, _)| r.clone())
        .collect();
    hosts.sort_by_key(|h| !objects::is_coordinator(model, h));
    hosts
}

/// What happens to a VM that cannot be migrated off its server while the
/// server restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Halt {
    /// Shut down (cleanly when it can), started again afterwards.
    ShutDown,
    /// Suspended, resumed afterwards.
    Suspend,
}

/// How the updates are installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UpdateMode {
    /// Install on every server and stop: the servers then show "restart
    /// required".
    InstallOnly,
    /// Install, then restart the servers one at a time (a standalone
    /// server: install, then restart it).
    Rolling,
}

/// What the Install Updates wizard asks for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UpdateSpec {
    pub mode: UpdateMode,
    /// VMs to shut down or suspend before their server restarts, and to
    /// start or resume once it is back.
    pub halt: Vec<(Ref<Vm>, Halt)>,
    /// Turn HA off for the duration (asked in the wizard).
    pub disable_ha: bool,
    /// Migrate the VMs back to the servers they were on.
    pub move_back: bool,
    /// How long a restarted server may take to come back.
    pub restart_timeout: Duration,
    /// Continue the rolling update recorded on the pool.
    pub resume: bool,
}

impl Default for UpdateSpec {
    fn default() -> Self {
        Self {
            mode: UpdateMode::Rolling,
            halt: Vec::new(),
            disable_ha: false,
            move_back: true,
            restart_timeout: DEFAULT_RESTART_TIMEOUT,
            resume: false,
        }
    }
}

// ---- the plan --------------------------------------------------------------------

/// One server of a rolling update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanHost {
    pub uuid: String,
    pub name: String,
    /// Its updates are installed (or it had none).
    #[serde(default)]
    pub installed: bool,
    /// How many packages this run installed on it.
    #[serde(default)]
    pub packages: usize,
    /// It was enabled before the run (a server in maintenance mode is
    /// restarted too, and left as it was).
    #[serde(default = "yes")]
    pub was_enabled: bool,
    /// The run disabled it and has not enabled it again.
    #[serde(default)]
    pub disabled: bool,
    /// Its `agent_start_time` when its restart was asked for (empty until
    /// then): once it differs, the server restarted.
    #[serde(default)]
    pub agent_start: String,
    /// Restarted, enabled again, its VMs back up.
    #[serde(default)]
    pub done: bool,
}

fn yes() -> bool {
    true
}

/// A VM shut down or suspended for the duration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanHalt {
    pub vm: String,
    /// The server it ran on (uuid).
    pub host: String,
    pub how: Halt,
    /// It has been shut down or suspended.
    #[serde(default)]
    pub halted: bool,
    /// It has been started or resumed again.
    #[serde(default)]
    pub restored: bool,
}

/// The HA settings to put back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanHa {
    /// Heartbeat SRs (uuids).
    pub heartbeat_srs: Vec<String>,
    #[serde(default)]
    pub configuration: BTreeMap<String, String>,
    /// The number of server failures to tolerate.
    pub tolerate: i64,
    /// HA is off because of the run.
    #[serde(default)]
    pub disabled: bool,
}

/// A rolling update, as recorded on the pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub version: u32,
    /// In update order.
    pub hosts: Vec<PlanHost>,
    /// Where each running VM was when the run started: `(vm, host)` uuids.
    #[serde(default)]
    pub homes: Vec<(String, String)>,
    #[serde(default)]
    pub halts: Vec<PlanHalt>,
    #[serde(default)]
    pub ha: Option<PlanHa>,
    #[serde(default = "yes")]
    pub move_back: bool,
    /// Seconds a restarted server may take to come back.
    #[serde(default)]
    pub restart_timeout: u64,
}

/// Why the plan recorded on a pool cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// Written by a newer version of the format.
    Newer(u32),
    Unreadable(String),
}

impl Plan {
    /// The rolling update recorded on `pool`, if any.
    pub fn read(pool: &PoolRecord) -> Option<Result<Plan, PlanError>> {
        let text = pool.other_config.get(PLAN_KEY)?;
        Some(Self::parse(text))
    }

    pub fn parse(text: &str) -> Result<Plan, PlanError> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| PlanError::Unreadable(e.to_string()))?;
        let version = value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        if version > u64::from(PLAN_VERSION) {
            return Err(PlanError::Newer(version as u32));
        }
        serde_json::from_value(value).map_err(|e| PlanError::Unreadable(e.to_string()))
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// A new plan for `spec` on the pool of `model`.
    pub fn new(model: &ConnectionModel, spec: &UpdateSpec) -> Plan {
        let host_uuid = |h: &Ref<Host>| model.hosts.get(h).map(|r| r.uuid.clone());
        let hosts = order(model)
            .iter()
            .filter_map(|h| model.hosts.get(h))
            .map(|h| PlanHost {
                uuid: h.uuid.clone(),
                name: h.name_label.clone(),
                installed: false,
                packages: 0,
                was_enabled: h.enabled,
                disabled: false,
                agent_start: String::new(),
                done: false,
            })
            .collect();
        let mut homes: Vec<(String, String)> = model
            .vms
            .values()
            .filter(|v| crate::model::is_guest(v) && v.power_state == VmPowerState::Running)
            .filter_map(|v| Some((v.uuid.clone(), host_uuid(&v.resident_on)?)))
            .collect();
        homes.sort();
        let halts = spec
            .halt
            .iter()
            .filter_map(|(vm, how)| {
                let v = model.vms.get(vm)?;
                Some(PlanHalt {
                    vm: v.uuid.clone(),
                    host: host_uuid(&v.resident_on)?,
                    how: *how,
                    halted: false,
                    restored: false,
                })
            })
            .collect();
        Plan {
            version: PLAN_VERSION,
            hosts,
            homes,
            halts,
            ha: None,
            move_back: spec.move_back,
            restart_timeout: spec.restart_timeout.as_secs(),
        }
    }

    /// How many servers are done, of how many.
    pub fn progress(&self) -> (usize, usize) {
        (
            self.hosts.iter().filter(|h| h.done).count(),
            self.hosts.len(),
        )
    }
}

/// The HA settings of `pool` to put back after the run.
pub fn saved_ha(model: &ConnectionModel, pool: &PoolRecord) -> PlanHa {
    PlanHa {
        heartbeat_srs: crate::ha::heartbeat_srs(model, pool)
            .into_iter()
            .filter_map(|(sr, _)| model.srs.get(&sr).map(|s| s.uuid.clone()))
            .collect(),
        configuration: pool
            .ha_configuration
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        tolerate: pool.ha_host_failures_to_tolerate,
        disabled: false,
    }
}

// ---- prechecks -------------------------------------------------------------------

/// What one server answered, or why it could not.
pub type Answer<T> = Result<T, Arc<xapi::Error>>;

/// What the servers said when asked before an install.
#[derive(Debug, Clone, Default)]
pub struct Prechecks {
    /// Per server, what `check_update` answered.
    pub updates: Vec<(Ref<Host>, Answer<Vec<Package>>)>,
    /// Per server, the VMs that cannot be migrated away
    /// (`host.get_vms_which_prevent_evacuation`); empty for an install
    /// without restarts.
    pub blockers: Vec<(Ref<Host>, Answer<Vec<EvacuationBlocker>>)>,
}

/// One line of the wizard's Prechecks page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    /// Nothing to install and no server to restart.
    NothingToDo,
    /// The server is not live.
    HostNotLive { host: Ref<Host> },
    /// The server is disabled (maintenance mode): it is updated and
    /// restarted too, and left disabled.
    HostDisabled { host: Ref<Host> },
    /// `check_update` failed on the server (its repositories cannot be
    /// reached, no plugin…).
    CheckFailed { host: Ref<Host>, error: String },
    /// The question about the VMs that cannot leave the server failed.
    EvacuationUnknown { host: Ref<Host>, error: String },
    /// A VM cannot be migrated off its server. `chosen`: what the wizard
    /// will do with it.
    Blocker {
        host: Ref<Host>,
        vm: Ref<Vm>,
        reason: Vec<String>,
        chosen: Option<Halt>,
    },
    /// HA is on; `accepted`: it will be turned off for the duration.
    HaEnabled { accepted: bool },
    /// Tasks are running on the pool (their names).
    PendingTasks { names: Vec<String> },
    /// A rolling update was already started on this pool.
    PlanRecorded,
}

impl Finding {
    /// Whether the install cannot start while this stands.
    pub fn blocking(&self) -> bool {
        match self {
            Self::NothingToDo
            | Self::HostNotLive { .. }
            | Self::CheckFailed { .. }
            | Self::EvacuationUnknown { .. }
            | Self::PlanRecorded => true,
            Self::Blocker { chosen, .. } => chosen.is_none(),
            Self::HaEnabled { accepted } => !accepted,
            Self::HostDisabled { .. } | Self::PendingTasks { .. } => false,
        }
    }
}

/// The servers `spec` would restart: those with updates to install or
/// already waiting for a restart.
pub fn hosts_to_restart(model: &ConnectionModel, checks: &Prechecks) -> Vec<Ref<Host>> {
    order(model)
        .into_iter()
        .filter(|h| {
            let pending = checks
                .updates
                .iter()
                .any(|(c, r)| c == h && r.as_ref().is_ok_and(|p| !p.is_empty()));
            pending || model.hosts.get(h).is_some_and(|r| restart_required(r))
        })
        .collect()
}

/// The Prechecks page: what stands in the way of `spec` on this pool.
pub fn findings(model: &ConnectionModel, checks: &Prechecks, spec: &UpdateSpec) -> Vec<Finding> {
    let mut out = Vec::new();
    let rolling = spec.mode == UpdateMode::Rolling;
    if !spec.resume
        && rolling
        && model
            .pool()
            .is_some_and(|(_, p)| p.other_config.contains_key(PLAN_KEY))
    {
        out.push(Finding::PlanRecorded);
    }
    for (host, rec) in objects::sorted_hosts(model) {
        if !objects::host_is_live(model, rec) {
            out.push(Finding::HostNotLive { host: host.clone() });
        } else if !rec.enabled && rolling {
            out.push(Finding::HostDisabled { host: host.clone() });
        }
    }
    for (host, result) in &checks.updates {
        if let Err(e) = result {
            out.push(Finding::CheckFailed {
                host: host.clone(),
                error: e.to_string(),
            });
        }
    }
    let restart = hosts_to_restart(model, checks);
    let pending = checks
        .updates
        .iter()
        .any(|(_, r)| r.as_ref().is_ok_and(|p| !p.is_empty()));
    let nothing = if rolling {
        restart.is_empty()
    } else {
        !pending
    };
    if nothing && !spec.resume && checks.updates.iter().all(|(_, r)| r.is_ok()) {
        out.push(Finding::NothingToDo);
    }
    if rolling {
        for (host, result) in &checks.blockers {
            if !restart.contains(host) && !spec.resume {
                continue;
            }
            match result {
                Err(e) => out.push(Finding::EvacuationUnknown {
                    host: host.clone(),
                    error: e.to_string(),
                }),
                Ok(blockers) => {
                    for (vm, reason) in blockers {
                        let chosen = spec.halt.iter().find(|(v, _)| v == vm).map(|(_, how)| *how);
                        out.push(Finding::Blocker {
                            host: host.clone(),
                            vm: vm.clone(),
                            reason: reason.clone(),
                            chosen,
                        });
                    }
                }
            }
        }
        if model.pool().is_some_and(|(_, p)| p.ha_enabled) {
            out.push(Finding::HaEnabled {
                accepted: spec.disable_ha,
            });
        }
    }
    let mut names: Vec<String> = model
        .tasks
        .values()
        .filter(|t| t.status == xapi::TaskStatusType::Pending)
        .map(|t| t.name_label.clone())
        .collect();
    names.sort();
    if !names.is_empty() {
        out.push(Finding::PendingTasks { names });
    }
    out
}

/// The XAPI methods a role needs for `mode`.
pub fn rbac_methods(mode: UpdateMode) -> Vec<&'static str> {
    let mut m = vec!["host.call_plugin", "host.add_to_other_config"];
    if mode == UpdateMode::Rolling {
        m.extend([
            "host.disable",
            "host.evacuate",
            "host.reboot",
            "host.enable",
            "pool.add_to_other_config",
        ]);
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lab() -> ConnectionModel {
        ConnectionModel::from_database(&xapi_mock::fixture_records())
    }

    #[test]
    fn packages_are_read_from_the_plugins_answer() {
        let answer = r#"[
            {"name": "xapi-core", "version": "25.6.0", "release": "1.9.xcpng8.3",
             "description": "The XAPI toolstack", "changelog": null, "url": "u",
             "size": 12345, "license": "LGPL"},
            {"name": "kernel", "version": "4.19.19", "release": "8.0.44.1.xcpng8.3",
             "description": "The Linux kernel", "size": "77", "license": "GPLv2"}
        ]"#;
        let packages = parse_packages(answer).unwrap();
        assert_eq!(packages.len(), 2);
        assert_eq!(packages[0].name, "kernel");
        assert_eq!(packages[0].size, 77);
        assert_eq!(packages[1].full_version(), "25.6.0-1.9.xcpng8.3");
        assert_eq!(parse_packages("[]").unwrap(), Vec::new());
        assert!(parse_packages("Loaded plugins: fastestmirror").is_err());
        assert!(parse_packages(r#"{"error": "no network"}"#).is_err());
        assert!(parse_packages(r#"[{"version": "1"}]"#).is_err());
    }

    #[test]
    fn a_busy_plugin_is_told_from_other_failures() {
        let busy = xapi::Error::Api {
            code: "-1".into(),
            params: vec!["The updater plugin is busy (current operation: check_update)".into()],
        };
        let running = xapi::Error::Api {
            code: "-1".into(),
            params: vec!["Update already in progress".into()],
        };
        let failed = xapi::Error::Api {
            code: "1".into(),
            params: vec!["Command 'yum' failed with code: 1".into()],
        };
        assert!(is_busy(&busy) && is_busy(&running));
        assert!(!is_busy(&failed));
    }

    fn host_with(boot: Option<&str>, installed: Option<&str>) -> HostRecord {
        let model = lab();
        let mut host = HostRecord::clone(model.hosts.values().next().unwrap());
        host.other_config.remove("boot_time");
        host.other_config.remove(INSTALL_TIME);
        if let Some(b) = boot {
            host.other_config.insert("boot_time".into(), b.into());
        }
        if let Some(i) = installed {
            host.other_config.insert(INSTALL_TIME.into(), i.into());
        }
        host
    }

    #[test]
    fn a_restart_is_required_when_updates_are_newer_than_the_boot() {
        assert!(restart_required(&host_with(
            Some("1795200000."),
            Some("1795200100.5")
        )));
        assert!(!restart_required(&host_with(
            Some("1795200200."),
            Some("1795200100.5")
        )));
        assert!(!restart_required(&host_with(Some("1795200000."), None)));
        assert!(!restart_required(&host_with(None, Some("1795200100"))));
        assert!(!restart_required(&host_with(Some("soon"), Some("1"))));
    }

    #[test]
    fn the_coordinator_is_updated_first() {
        let model = lab();
        let hosts = order(&model);
        assert_eq!(hosts.len(), model.hosts.len());
        assert!(objects::is_coordinator(&model, &hosts[0]));
    }

    #[test]
    fn a_plan_survives_its_text_and_refuses_a_newer_format() {
        let model = lab();
        let plan = Plan::new(&model, &UpdateSpec::default());
        assert_eq!(plan.hosts.len(), model.hosts.len());
        assert!(!plan.homes.is_empty());
        assert_eq!(Plan::parse(&plan.to_text()), Ok(plan.clone()));
        let newer = plan.to_text().replacen("\"version\":1", "\"version\":2", 1);
        assert_eq!(Plan::parse(&newer), Err(PlanError::Newer(2)));
        assert!(matches!(
            Plan::parse("not json"),
            Err(PlanError::Unreadable(_))
        ));
    }

    fn package(name: &str) -> Package {
        Package {
            name: name.into(),
            version: "1".into(),
            release: "2".into(),
            description: String::new(),
            size: 1,
        }
    }

    #[test]
    fn findings_block_until_each_is_answered() {
        let model = lab();
        let hosts = order(&model);
        let live: Vec<_> = hosts
            .iter()
            .filter(|h| objects::host_is_live(&model, &model.hosts[*h]))
            .cloned()
            .collect();
        let vm = model
            .vms
            .iter()
            .find(|(_, v)| crate::model::is_guest(v) && v.power_state == VmPowerState::Running)
            .map(|(r, _)| r.clone())
            .unwrap();
        let checks = Prechecks {
            updates: live
                .iter()
                .map(|h| (h.clone(), Ok(vec![package("xapi-core")])))
                .collect(),
            blockers: vec![(
                live[0].clone(),
                Ok(vec![(vm.clone(), vec!["VM_REQUIRES_SR".into()])]),
            )],
        };
        let mut spec = UpdateSpec::default();
        let found = findings(&model, &checks, &spec);
        assert!(
            found
                .iter()
                .any(|f| matches!(f, Finding::Blocker { chosen: None, .. }) && f.blocking())
        );
        spec.halt.push((vm, Halt::Suspend));
        let found = findings(&model, &checks, &spec);
        assert!(found.iter().any(|f| matches!(
            f,
            Finding::Blocker {
                chosen: Some(Halt::Suspend),
                ..
            }
        ) && !f.blocking()));
        // Without restarts the VMs do not matter.
        spec.mode = UpdateMode::InstallOnly;
        let found = findings(&model, &checks, &spec);
        assert!(!found.iter().any(|f| matches!(f, Finding::Blocker { .. })));
        // Nothing pending anywhere.
        let none = Prechecks {
            updates: live.iter().map(|h| (h.clone(), Ok(Vec::new()))).collect(),
            blockers: Vec::new(),
        };
        assert!(findings(&model, &none, &spec).contains(&Finding::NothingToDo));
    }

    #[test]
    fn a_pool_with_one_outdated_server_is_partly_updated() {
        let model = lab();
        let hosts = order(&model);
        let mut updates = UpdatesView::default();
        let now = SystemTime::now();
        for (i, h) in hosts.iter().enumerate() {
            let packages = if i == 0 {
                vec![package("kernel")]
            } else {
                Vec::new()
            };
            updates.hosts.insert(
                h.clone(),
                HostCheck {
                    checked: now,
                    result: Ok(packages),
                },
            );
        }
        let status = pool_status(&model, &updates);
        assert_eq!(status.outdated, 1);
        assert_eq!(status.packages, 1);
        assert!(status.needs_attention());
        assert_eq!(status.mixed, hosts.len() > 1);
        assert_eq!(
            host_status(&model, &updates, &hosts[0]).0,
            HostStatus::Available(1)
        );
    }
}
