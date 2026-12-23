//! Health checks: what is wrong in a pool, why it matters and which action
//! of this console fixes it.
//!
//! [`findings`] is a pure function of the object cache, the figures the
//! load watcher measured ([`crate::load`], when there are any) and the
//! user's [`HealthSettings`]. A fact a server does not report gives no
//! finding, never a false one.
//!
//! Two conditions have no date on the server (since when a host is
//! disabled, since when a disk is attached to nothing): the console
//! remembers when it first saw them ([`HealthSettings::note_seen`]) and
//! counts from there.
//!
//! The English texts are in [`TEXTS`], by check and part; the window looks
//! them up in its message catalogue, the MCP server and the exported files
//! use them as they are.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use xapi::{
    CertificateType, Host, HostRecord, Pbd, Pif, Pool, PoolRecord, Ref, Sr, SrRecord, Vbd, VbdType,
    Vdi, VdiRecord, VdiType, VgpuTypeImplementation, Vm, VmPowerState, VmRecord,
};

use crate::alerts::{self, AlertPriority};
use crate::load::{self, LoadData};
use crate::model::ConnectionModel;
use crate::objects::{self, GuestTools, LinkStatus, VmKind};
use crate::{format, ha, storage};

const DAY: i64 = 86_400;

/// How bad a finding is, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
    Information,
}

impl Severity {
    pub const ALL: [Self; 3] = [Self::Error, Self::Warning, Self::Information];

    pub fn id(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Information => "information",
        }
    }
}

/// What a check looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Area {
    Hosts,
    Storage,
    Network,
    Vms,
    Ha,
    Pool,
    Alerts,
}

impl Area {
    pub const ALL: [Self; 7] = [
        Self::Hosts,
        Self::Storage,
        Self::Network,
        Self::Vms,
        Self::Ha,
        Self::Pool,
        Self::Alerts,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Hosts => "hosts",
            Self::Storage => "storage",
            Self::Network => "network",
            Self::Vms => "vms",
            Self::Ha => "ha",
            Self::Pool => "pool",
            Self::Alerts => "alerts",
        }
    }
}

macro_rules! checks {
    ($($variant:ident = $id:literal, $area:ident, $on:literal;)*) => {
        /// One check.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Check { $($variant,)* }

        impl Check {
            pub const ALL: &'static [Check] = &[$(Check::$variant,)*];

            /// Its name in the settings, the reports and the MCP answers.
            pub fn id(self) -> &'static str {
                match self { $(Self::$variant => $id,)* }
            }

            pub fn area(self) -> Area {
                match self { $(Self::$variant => Area::$area,)* }
            }

            /// Whether it runs unless the user says otherwise.
            pub fn on_by_default(self) -> bool {
                match self { $(Self::$variant => $on,)* }
            }
        }
    };
}

checks! {
    HostCpu = "host_cpu", Hosts, true;
    HostMemory = "host_memory", Hosts, true;
    Dom0Memory = "dom0_memory", Hosts, true;
    HostVersions = "host_versions", Hosts, true;
    HostDisabled = "host_disabled", Hosts, true;
    HostClock = "host_clock", Hosts, true;
    HostCertificate = "host_certificate", Hosts, true;
    SrUsage = "sr_usage", Storage, true;
    SrOvercommit = "sr_overcommit", Storage, true;
    SrBroken = "sr_broken", Storage, true;
    DefaultSr = "default_sr", Storage, true;
    OrphanDisks = "orphan_disks", Storage, true;
    Multipath = "multipath", Storage, true;
    BondLink = "bond_link", Network, true;
    ManagementNic = "management_nic", Network, true;
    OldSnapshots = "old_snapshots", Vms, true;
    GuestTools = "guest_tools", Vms, true;
    NotMobile = "not_mobile", Vms, true;
    HaltedVm = "halted_vm", Vms, true;
    AntiAffinity = "anti_affinity", Vms, true;
    HaTolerance = "ha_tolerance", Ha, true;
    HaNotAgile = "ha_not_agile", Ha, true;
    NoSchedule = "no_schedule", Pool, false;
    Alerts = "alerts", Alerts, true;
}

/// The English texts: `<check id>_title` (the options), the statements
/// (`<check id>_<variant>`) and `<check id>_why` (the explanation).
/// `{name}` is always the object's name.
pub const TEXTS: &[(&str, &str)] = &[
    ("host_cpu_title", "Server CPU load"),
    (
        "host_cpu_high",
        "The CPUs of '{name}' averaged {percent}% over the last {minutes} minutes.",
    ),
    (
        "host_cpu_why",
        "Above {limit}% the VMs of a server start to wait for each other. Moving some of them to a less loaded server helps.",
    ),
    ("host_memory_title", "Free server memory"),
    (
        "host_memory_low",
        "'{name}' has {free} of memory free ({percent}% of {total}).",
    ),
    (
        "host_memory_why",
        "Below {limit}% there is little room to start a VM or to receive one from another server.",
    ),
    ("dom0_memory_title", "Control domain memory"),
    (
        "dom0_memory_low",
        "The control domain of '{name}' has {free} of its {total} of memory free ({percent}%).",
    ),
    (
        "dom0_memory_why",
        "The control domain runs the storage and network of every VM on the server. When it runs out of memory, the VMs and the server itself become slow or fail. Give it more memory; the server must restart for the change to take effect.",
    ),
    ("host_versions_title", "Different server versions"),
    (
        "host_versions_mixed",
        "The servers of '{name}' do not run the same software: {differences}.",
    ),
    (
        "host_versions_why",
        "A pool is meant to run one version. While its servers differ, VMs may migrate only towards the newer ones, and some operations are refused. Finish updating every server, and restart those that need it.",
    ),
    ("host_disabled_title", "Servers in maintenance mode"),
    (
        "host_disabled_maintenance",
        "'{name}' is in maintenance mode.",
    ),
    (
        "host_disabled_maintenance_since",
        "'{name}' has been in maintenance mode since at least {since}.",
    ),
    (
        "host_disabled_disabled",
        "'{name}' is disabled: no VM can start on it.",
    ),
    (
        "host_disabled_disabled_since",
        "'{name}' has been disabled since at least {since}: no VM can start on it.",
    ),
    (
        "host_disabled_why",
        "The pool runs without this server's CPUs and memory. The server records no date for this state: the time counts from when this console first saw it.",
    ),
    ("host_clock_title", "Clock differences"),
    (
        "host_clock_skew",
        "The clock of '{name}' is {seconds} seconds {direction} that of the coordinator '{coordinator}'.",
    ),
    (
        "host_clock_why",
        "Live migration, high availability and logins with a directory depend on the clocks of a pool agreeing. Check that every server uses NTP with the same time servers and can reach them (UDP port 123).",
    ),
    ("host_clock_ahead", "ahead of"),
    ("host_clock_behind", "behind"),
    ("host_certificate_title", "Server certificates"),
    (
        "host_certificate_expiring",
        "The certificate of '{name}' expires on {date} ({days} days left).",
    ),
    (
        "host_certificate_expired",
        "The certificate of '{name}' expired on {date}.",
    ),
    (
        "host_certificate_why",
        "Programs that check the certificate stop connecting to the server once it has expired.",
    ),
    ("sr_usage_title", "Storage use"),
    (
        "sr_usage_high",
        "'{name}' is {percent}% full: {free} of {total} left.",
    ),
    (
        "sr_usage_why",
        "When a storage repository fills up, the VMs that write to it stop with disk errors, and snapshots can no longer be merged. Free some space, or move disks elsewhere.",
    ),
    ("sr_overcommit_title", "Storage overcommitment"),
    (
        "sr_overcommit_high",
        "The virtual disks of '{name}' may grow to {allocated}, {factor} times its size of {total}.",
    ),
    (
        "sr_overcommit_why",
        "Disks on this storage take space as they are written. Should the VMs fill them, the repository runs out of space first. Watch its use, or add space.",
    ),
    ("sr_broken_title", "Unplugged storage"),
    (
        "sr_broken_detached",
        "'{name}' is not connected on any server.",
    ),
    ("sr_broken_partly", "'{name}' is not connected on {hosts}."),
    (
        "sr_broken_why",
        "VMs whose disks are there cannot start or migrate where the storage is not connected. Repair connects it again.",
    ),
    ("default_sr_title", "Default storage"),
    (
        "default_sr_none",
        "'{name}' has no default storage repository.",
    ),
    (
        "default_sr_why",
        "New disks, suspended VMs and imports go to the default repository when nothing else is chosen; without one some of these operations fail.",
    ),
    ("orphan_disks_title", "Disks attached to nothing"),
    (
        "orphan_disks_found",
        "'{name}' has {count} virtual disks attached to no VM, holding {size}: {disks}.",
    ),
    (
        "orphan_disks_one",
        "'{name}' has a virtual disk attached to no VM, holding {size}: {disks}.",
    ),
    (
        "orphan_disks_why",
        "They may be left over from deleted VMs. Make sure nobody needs them before you delete them. The server records no date for a detached disk: its age counts from when this console first saw it.",
    ),
    ("multipath_title", "Multipath storage"),
    (
        "multipath_degraded",
        "'{name}' has only {up} of {max} paths up on '{host}'.",
    ),
    (
        "multipath_lost",
        "'{name}' has no path up on '{host}' (of {max}).",
    ),
    (
        "multipath_why",
        "With fewer paths the storage is slower and closer to being lost. Check the cables, switches and storage controllers behind the missing paths.",
    ),
    ("bond_link_title", "Bonded network links"),
    (
        "bond_link_degraded",
        "{bond} of '{name}' has no link on {nics}.",
    ),
    (
        "bond_link_down",
        "{bond} of '{name}' has no link at all ({nics}).",
    ),
    (
        "bond_link_why",
        "A bond keeps working on its remaining links, but the next failure disconnects the server. Check the cable and the switch port.",
    ),
    ("management_nic_title", "Management interface redundancy"),
    (
        "management_nic_single",
        "The management interface of '{name}' is on a single NIC ({nic}).",
    ),
    (
        "management_nic_why",
        "With high availability on, a server that loses its management network may be fenced: it restarts and its VMs move. A bond keeps one broken cable from doing that.",
    ),
    ("old_snapshots_title", "Old snapshots"),
    (
        "old_snapshots_found",
        "'{name}' has {count} snapshots older than {days} days, holding {size}.",
    ),
    (
        "old_snapshots_one",
        "'{name}' has a snapshot older than {days} days, holding {size}.",
    ),
    (
        "old_snapshots_why",
        "Snapshots keep growing apart from the VM, take space and slow its disks down. A snapshot is not a backup: delete those no longer needed. Snapshots a schedule takes are not counted.",
    ),
    ("guest_tools_title", "Guest tools"),
    (
        "guest_tools_missing",
        "'{name}' runs without the guest tools.",
    ),
    (
        "guest_tools_old",
        "'{name}' runs an old version of the guest tools ({version}).",
    ),
    (
        "guest_tools_why",
        "Without current guest tools the console cannot show the VM's addresses and memory use, and shutting it down, suspending or migrating it may not work well.",
    ),
    ("not_mobile_title", "VMs that cannot migrate"),
    (
        "not_mobile_pinned",
        "'{name}' cannot be migrated off '{host}': {reasons}.",
    ),
    (
        "not_mobile_why",
        "The pool has shared storage, but this VM is tied to its server: it must be shut down for maintenance and is lost with the server.",
    ),
    ("not_mobile_disk", "its disk '{disk}' is on local storage"),
    (
        "not_mobile_iso",
        "the ISO '{disk}' in its DVD drive is on local storage",
    ),
    ("not_mobile_device", "it uses a device of the server"),
    ("not_mobile_usb", "it uses a USB device of the server"),
    ("halted_vm_title", "Long halted VMs"),
    (
        "halted_vm_found",
        "'{name}' has been shut down for at least {days} days and holds {size} of disks.",
    ),
    (
        "halted_vm_why",
        "If it is no longer needed, exporting and deleting it frees the space.",
    ),
    ("anti_affinity_title", "Anti-affinity groups"),
    (
        "anti_affinity_together",
        "The VMs of the anti-affinity group '{group}' run on the same server '{name}': {vms}.",
    ),
    (
        "anti_affinity_why",
        "VMs that share a tag 'anti-affinity:<group>' are meant to run on different servers, so that one failure does not stop them all. Migrate one of them to another server.",
    ),
    ("ha_tolerance_title", "High availability capacity"),
    (
        "ha_tolerance_zero",
        "High availability is on in '{name}', but set to tolerate no server failure.",
    ),
    (
        "ha_tolerance_overcommitted",
        "'{name}' can no longer restart its protected VMs after {wanted} server failures (only after {possible}).",
    ),
    (
        "ha_tolerance_why",
        "High availability restarts protected VMs only within the number of failures it can plan for. Free memory on the servers, add one, or protect fewer VMs.",
    ),
    ("ha_not_agile_title", "Protected VMs tied to a server"),
    (
        "ha_not_agile_pinned",
        "'{name}' is protected by high availability but could not restart on another server: {reasons}.",
    ),
    (
        "ha_not_agile_why",
        "Only a VM whose disks and networks every server sees can be restarted elsewhere.",
    ),
    ("no_schedule_title", "VMs without schedule or backup"),
    (
        "no_schedule_found",
        "{count} running VMs of '{name}' are in no snapshot schedule and no backup job: {vms}.",
    ),
    (
        "no_schedule_one",
        "A running VM of '{name}' is in no snapshot schedule and no backup job: {vms}.",
    ),
    (
        "no_schedule_why",
        "Nothing would bring their data back after a mistake. Assign them to a snapshot schedule or a backup job.",
    ),
    ("alerts_title", "Critical alerts"),
    (
        "alerts_unread",
        "'{name}' has {count} unread alerts of the highest priority.",
    ),
    (
        "alerts_one",
        "'{name}' has an unread alert of the highest priority.",
    ),
    (
        "alerts_why",
        "The servers raise these when data or a service is about to be lost.",
    ),
    ("more", "and {count} more"),
];

/// The English text of `key` in [`TEXTS`] (the key itself if unknown).
pub fn text(key: &str) -> &str {
    TEXTS
        .iter()
        .find(|(k, _)| *k == key)
        .map_or(key, |(_, t)| t)
}

/// A value of a statement's placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    Text(String),
    /// Another entry of [`TEXTS`].
    Key(&'static str),
    /// Texts joined with commas (each an entry of [`TEXTS`] with its own
    /// values).
    List(Vec<Statement>),
}

impl From<String> for Arg {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

impl From<&str> for Arg {
    fn from(s: &str) -> Self {
        Self::Text(s.to_owned())
    }
}

impl From<i64> for Arg {
    fn from(n: i64) -> Self {
        Self::Text(n.to_string())
    }
}

impl From<usize> for Arg {
    fn from(n: usize) -> Self {
        Self::Text(n.to_string())
    }
}

/// A text of [`TEXTS`] with its values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    pub key: &'static str,
    pub args: Vec<(&'static str, Arg)>,
}

impl Statement {
    /// The text, with the entries of [`TEXTS`] given by `lookup`.
    pub fn render<'a>(&self, lookup: &dyn Fn(&'static str) -> &'a str) -> String {
        self.fill(lookup(self.key), lookup)
    }

    fn fill<'a>(&self, template: &str, lookup: &dyn Fn(&'static str) -> &'a str) -> String {
        // One pass, so that a name containing braces stays as it is.
        let mut out = String::with_capacity(template.len() + 32);
        let mut rest = template;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            rest = &rest[open..];
            let known = rest.find('}').and_then(|close| {
                let name = &rest[1..close];
                self.args
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| (v, close))
            });
            match known {
                Some((value, close)) => {
                    match value {
                        Arg::Text(t) => out.push_str(t),
                        Arg::Key(k) => out.push_str(lookup(k)),
                        Arg::List(items) => {
                            let items: Vec<String> =
                                items.iter().map(|i| i.render(lookup)).collect();
                            out.push_str(&items.join(", "));
                        }
                    }
                    rest = &rest[close + 1..];
                }
                None => {
                    out.push('{');
                    rest = &rest[1..];
                }
            }
        }
        out.push_str(rest);
        out
    }
}

/// The object a finding is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FindingObject {
    Pool(Ref<Pool>),
    Host(Ref<Host>),
    Vm(Ref<Vm>),
    Sr(Ref<Sr>),
}

impl FindingObject {
    /// The XAPI class, in lower case.
    pub fn class(&self) -> &'static str {
        match self {
            Self::Pool(_) => "pool",
            Self::Host(_) => "host",
            Self::Vm(_) => "vm",
            Self::Sr(_) => "sr",
        }
    }
}

/// An existing action of the console that helps with a finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    /// The load balancing advisor.
    BalanceLoad,
    Dom0Memory(Ref<Host>),
    InstallUpdates,
    ExitMaintenance(Ref<Host>),
    InstallCertificate(Ref<Host>),
    /// Reclaim Freed Space.
    TrimSr(Ref<Sr>),
    /// The SR's Storage tab.
    OpenSrStorage(Ref<Sr>),
    RepairSr(Ref<Sr>),
    SetDefaultSr(Ref<Sr>),
    /// The SR's Storage tab with these disks selected.
    ShowDisks {
        sr: Ref<Sr>,
        disks: Vec<Ref<Vdi>>,
    },
    /// The host's NICs tab.
    OpenNics(Ref<Host>),
    /// The VM's Snapshots tab.
    OpenSnapshots(Ref<Vm>),
    InstallTools(Ref<Vm>),
    EjectCd {
        vm: Ref<Vm>,
        vbd: Ref<Vbd>,
    },
    MoveDisk(Ref<Vdi>),
    ConfigureHa,
    SnapshotSchedules,
    OpenAlerts,
}

impl Fix {
    /// Its name in the MCP answers.
    pub fn id(&self) -> &'static str {
        match self {
            Self::BalanceLoad => "balance_load",
            Self::Dom0Memory(_) => "control_domain_memory",
            Self::InstallUpdates => "install_updates",
            Self::ExitMaintenance(_) => "exit_maintenance_mode",
            Self::InstallCertificate(_) => "install_certificate",
            Self::TrimSr(_) => "reclaim_freed_space",
            Self::OpenSrStorage(_) => "open_storage_tab",
            Self::RepairSr(_) => "repair_storage",
            Self::SetDefaultSr(_) => "set_as_default",
            Self::ShowDisks { .. } => "select_disks",
            Self::OpenNics(_) => "open_nics_tab",
            Self::OpenSnapshots(_) => "open_snapshots_tab",
            Self::InstallTools(_) => "install_guest_tools",
            Self::EjectCd { .. } => "eject_iso",
            Self::MoveDisk(_) => "move_disk",
            Self::ConfigureHa => "configure_ha",
            Self::SnapshotSchedules => "snapshot_schedules",
            Self::OpenAlerts => "open_alerts",
        }
    }
}

/// Something a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub check: Check,
    pub severity: Severity,
    pub object: FindingObject,
    pub uuid: String,
    pub name: String,
    pub statement: Statement,
    pub fixes: Vec<Fix>,
    /// The user chose not to see it.
    pub ignored: bool,
}

impl Finding {
    /// The explanation, with the statement's values.
    pub fn why<'a>(&self, lookup: &dyn Fn(&'static str) -> &'a str) -> String {
        self.statement.fill(lookup(self.check.why_key()), lookup)
    }

    pub fn statement_en(&self) -> String {
        self.statement.render(&text)
    }

    pub fn why_en(&self) -> String {
        self.why(&text)
    }

    /// Same check on the same object (the text may have moved on).
    pub fn same(&self, other: &Self) -> bool {
        self.check == other.check
            && self.uuid == other.uuid
            && self.statement.key == other.statement.key
    }
}

impl Check {
    /// The catalogue key `<id>_why`.
    pub fn why_key(self) -> &'static str {
        self.key("why")
    }

    /// The catalogue key `<id>_title`.
    pub fn title_key(self) -> &'static str {
        self.key("title")
    }

    fn key(self, part: &str) -> &'static str {
        let id = self.id();
        TEXTS
            .iter()
            .map(|(k, _)| *k)
            .find(|k| {
                k.strip_prefix(id)
                    .and_then(|r| r.strip_prefix('_'))
                    .is_some_and(|r| r == part)
            })
            .unwrap_or(id)
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.id() == id)
    }
}

// ---- settings ---------------------------------------------------------------

/// A finding the user does not want to see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ignored {
    pub check: String,
    pub uuid: String,
    /// The object's name when it was ignored (for the reader of the file).
    #[serde(default)]
    pub name: String,
}

/// When a condition without a date on the server was first seen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub since: i64,
    /// The pool it was seen in, to forget it when it is over there.
    pub pool: String,
}

/// Options > Health, and what the console remembers for the checks
/// (`[health]` in `settings.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HealthSettings {
    /// Percent of a host's CPUs.
    pub cpu_percent: u32,
    /// Percent of a host's memory left free.
    pub memory_free_percent: u32,
    /// Percent of the control domain's memory left free.
    pub dom0_free_percent: u32,
    pub disabled_days: u32,
    pub clock_seconds: u32,
    pub certificate_days: u32,
    pub sr_warning_percent: u32,
    pub sr_error_percent: u32,
    /// Virtual allocation against size, percent (200: twice the size).
    pub sr_overcommit_percent: u32,
    pub orphan_days: u32,
    pub snapshot_days: u32,
    pub halted_days: u32,
    pub balance: crate::balance::BalanceSettings,
    /// Checks switched on or off against their default, by id.
    pub checks: BTreeMap<String, bool>,
    pub ignored: Vec<Ignored>,
    pub seen: BTreeMap<String, Seen>,
}

impl Default for HealthSettings {
    fn default() -> Self {
        Self {
            cpu_percent: 80,
            memory_free_percent: 10,
            dom0_free_percent: 10,
            disabled_days: 0,
            clock_seconds: 5,
            certificate_days: 30,
            sr_warning_percent: 80,
            sr_error_percent: 90,
            sr_overcommit_percent: 200,
            orphan_days: 0,
            snapshot_days: 30,
            halted_days: 30,
            balance: crate::balance::BalanceSettings::default(),
            checks: BTreeMap::new(),
            ignored: Vec::new(),
            seen: BTreeMap::new(),
        }
    }
}

impl HealthSettings {
    pub fn is_on(&self, check: Check) -> bool {
        self.checks
            .get(check.id())
            .copied()
            .unwrap_or(check.on_by_default())
    }

    pub fn set_on(&mut self, check: Check, on: bool) {
        if on == check.on_by_default() {
            self.checks.remove(check.id());
        } else {
            self.checks.insert(check.id().to_owned(), on);
        }
    }

    pub fn is_ignored(&self, check: Check, uuid: &str) -> bool {
        self.ignored
            .iter()
            .any(|i| i.check == check.id() && i.uuid == uuid)
    }

    pub fn ignore(&mut self, check: Check, uuid: &str, name: &str) {
        if !self.is_ignored(check, uuid) {
            self.ignored.push(Ignored {
                check: check.id().to_owned(),
                uuid: uuid.to_owned(),
                name: name.to_owned(),
            });
        }
    }

    pub fn restore(&mut self, check: Check, uuid: &str) {
        self.ignored
            .retain(|i| i.check != check.id() || i.uuid != uuid);
    }

    /// Takes the choices of Options > Health from `edited`, keeping what
    /// was ignored and seen meanwhile.
    pub fn set_options(&mut self, edited: &HealthSettings) {
        *self = Self {
            ignored: std::mem::take(&mut self.ignored),
            seen: std::mem::take(&mut self.seen),
            ..edited.clone()
        };
    }

    /// The conditions of `model` whose start this console has to remember
    /// that are new, or over since the last look: `None` when nothing
    /// changed. `model` must be completely loaded.
    pub fn note_seen(&self, model: &ConnectionModel, now: i64) -> Option<BTreeMap<String, Seen>> {
        let (_, pool) = model.pool()?;
        let current: BTreeSet<String> = undated(model).into_iter().collect();
        let gone = |key: &String, seen: &Seen| seen.pool == pool.uuid && !current.contains(key);
        let changed = self.seen.iter().any(|(k, s)| gone(k, s))
            || current.iter().any(|k| !self.seen.contains_key(k));
        changed.then(|| {
            let mut seen = self.seen.clone();
            seen.retain(|k, s| !gone(k, s));
            for key in &current {
                seen.entry(key.clone()).or_insert_with(|| Seen {
                    since: now,
                    pool: pool.uuid.clone(),
                });
            }
            seen
        })
    }

    fn since(&self, key: &str) -> Option<i64> {
        self.seen.get(key).map(|s| s.since)
    }
}

fn seen_disabled(host: &HostRecord) -> String {
    format!("host_disabled:{}", host.uuid)
}

fn seen_orphan(vdi: &VdiRecord) -> String {
    format!("orphan_disk:{}", vdi.uuid)
}

fn seen_halted(vm: &VmRecord) -> String {
    format!("halted_vm:{}", vm.uuid)
}

/// The keys of the conditions the server gives no date for.
fn undated(model: &ConnectionModel) -> Vec<String> {
    let hosts = model
        .hosts
        .values()
        .filter(|h| !h.enabled)
        .map(|h| seen_disabled(h));
    let disks = model
        .srs
        .values()
        .flat_map(|sr| orphans(model, sr))
        .map(|(_, v)| seen_orphan(v));
    let vms = model
        .vms
        .values()
        .filter(|v| {
            objects::vm_kind(v) == VmKind::Guest
                && v.power_state == VmPowerState::Halted
                && stopped_at(model, v).is_none()
        })
        .map(|v| seen_halted(v));
    hosts.chain(disks).chain(vms).collect()
}

// ---- facts the checks and the advisor share ----------------------------------

/// Why a VM cannot leave its host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pin {
    LocalDisk(Ref<Vdi>),
    LocalIso { vbd: Ref<Vbd>, vdi: Ref<Vdi> },
    Device,
    Usb,
}

/// What ties `vm` to its host: disks or an ISO only that host sees, or a
/// device of the host.
pub fn pins(model: &ConnectionModel, vm: &VmRecord) -> Vec<Pin> {
    let mut out = Vec::new();
    for vbd_ref in &vm.vbds {
        let Some(vbd) = model.get(vbd_ref) else {
            continue;
        };
        let Some(sr) = model.get(&vbd.vdi).and_then(|vdi| model.get(&vdi.sr)) else {
            continue;
        };
        if sr.shared || objects::is_tools_sr(sr) {
            continue;
        }
        out.push(if vbd.r#type == VbdType::Cd {
            Pin::LocalIso {
                vbd: vbd_ref.clone(),
                vdi: vbd.vdi.clone(),
            }
        } else {
            Pin::LocalDisk(vbd.vdi.clone())
        });
    }
    let gpu = vm.vgpus.iter().filter_map(|r| model.get(r)).any(|g| {
        model
            .get(&g.r#type)
            .is_some_and(|t| t.implementation == VgpuTypeImplementation::Passthrough)
    });
    // `xe vm-param-set other-config:pci=…`, XCP-ng's way to pass a PCI
    // device through.
    let pci = vm.other_config.get("pci").is_some_and(|v| !v.is_empty());
    if gpu || pci || !vm.attached_pcis.is_empty() {
        out.push(Pin::Device);
    }
    if !vm.vusbs.is_empty() {
        out.push(Pin::Usb);
    }
    out
}

/// The anti-affinity groups of a VM: its tags `anti-affinity:<group>`.
pub fn anti_affinity_groups(vm: &VmRecord) -> impl Iterator<Item = &str> {
    vm.tags
        .iter()
        .filter_map(|t| t.strip_prefix("anti-affinity:"))
        .map(str::trim)
        .filter(|g| !g.is_empty())
}

/// When a halted VM last stopped, from its messages still on the server.
fn stopped_at(model: &ConnectionModel, vm: &VmRecord) -> Option<i64> {
    model
        .messages
        .values()
        .filter(|m| {
            m.obj_uuid == vm.uuid && matches!(m.name.as_str(), "VM_SHUTDOWN" | "VM_CRASHED")
        })
        .filter_map(|m| m.timestamp.unix_seconds())
        .max()
}

/// The disks of an SR attached to nothing that a person could delete.
fn orphans<'a>(model: &'a ConnectionModel, sr: &'a SrRecord) -> Vec<(&'a Ref<Vdi>, &'a VdiRecord)> {
    if !is_disk_sr(sr) {
        return Vec::new();
    }
    let pool = model.pool().map(|(_, p)| p);
    sr.vdis
        .iter()
        .filter_map(|r| model.vdis.get(r).map(|v| (r, &**v)))
        .filter(|(r, v)| {
            v.vbds.is_empty()
                && v.crash_dumps.is_empty()
                && matches!(
                    v.r#type,
                    VdiType::User | VdiType::System | VdiType::Ephemeral
                )
                && !v.is_tools_iso
                && v.current_operations.is_empty()
                && objects::vdi_is_shown(v, false)
                && pool.is_none_or(|p| &p.redo_log_vdi != *r)
        })
        .collect()
}

/// An SR for VM disks: shown, and no ISO library, tools SR or removable
/// drive.
fn is_disk_sr(sr: &SrRecord) -> bool {
    sr.content_type != "iso"
        && !matches!(sr.r#type.as_str(), "iso" | "udev" | "tmpfs")
        && !objects::is_tools_sr(sr)
        && objects::sr_is_shown(sr, false)
}

fn percent(part: f64, whole: f64) -> f64 {
    if whole > 0.0 {
        part / whole * 100.0
    } else {
        0.0
    }
}

/// `items`, the first ten and how many more.
fn names(items: Vec<String>) -> Arg {
    const SHOWN: usize = 10;
    let more = items.len().saturating_sub(SHOWN);
    let mut out: Vec<Statement> = items
        .into_iter()
        .take(SHOWN)
        .map(|n| Statement {
            key: "{name}",
            args: vec![("name", n.into())],
        })
        .collect();
    if more > 0 {
        out.push(Statement {
            key: "more",
            args: vec![("count", more.into())],
        });
    }
    Arg::List(out)
}

// ---- the checks --------------------------------------------------------------

/// What the checks read.
#[derive(Clone, Copy)]
pub struct Input<'a> {
    pub model: &'a ConnectionModel,
    pub settings: &'a HealthSettings,
    /// Unix seconds.
    pub now: i64,
    /// What the load watcher measured, once it has.
    pub load: Option<&'a LoadData>,
    /// UUIDs of the VMs a backup job covers.
    pub backed_up: &'a HashSet<String>,
}

struct Run<'a> {
    i: Input<'a>,
    m: &'a ConnectionModel,
    s: &'a HealthSettings,
    out: Vec<Finding>,
}

/// Every finding of one pool, the worst first; the ignored ones are marked.
pub fn findings(input: Input<'_>) -> Vec<Finding> {
    let mut run = Run {
        i: input,
        m: input.model,
        s: input.settings,
        out: Vec::new(),
    };
    for check in Check::ALL
        .iter()
        .copied()
        .filter(|c| input.settings.is_on(*c))
    {
        run.check(check);
    }
    let mut out = run.out;
    out.sort_by(|a, b| {
        (a.severity, a.check.area(), a.check)
            .cmp(&(b.severity, b.check.area(), b.check))
            .then_with(|| objects::natural_cmp(&a.name, &b.name))
            .then_with(|| a.uuid.cmp(&b.uuid))
            .then_with(|| a.statement.key.cmp(b.statement.key))
    });
    out
}

/// How many findings of each severity are not ignored.
pub fn counts<'a>(findings: impl IntoIterator<Item = &'a Finding>) -> [usize; 3] {
    let mut out = [0; 3];
    for f in findings.into_iter().filter(|f| !f.ignored) {
        out[f.severity as usize] += 1;
    }
    out
}

type Args = Vec<(&'static str, Arg)>;

impl<'a> Run<'a> {
    fn check(&mut self, check: Check) {
        match check {
            Check::HostCpu => self.host_cpu(),
            Check::HostMemory => self.host_memory(),
            Check::Dom0Memory => self.dom0_memory(),
            Check::HostVersions => self.host_versions(),
            Check::HostDisabled => self.host_disabled(),
            Check::HostClock => self.host_clock(),
            Check::HostCertificate => self.host_certificate(),
            Check::SrUsage => self.sr_usage(),
            Check::SrOvercommit => self.sr_overcommit(),
            Check::SrBroken => self.sr_broken(),
            Check::DefaultSr => self.default_sr(),
            Check::OrphanDisks => self.orphan_disks(),
            Check::Multipath => self.multipath(),
            Check::BondLink => self.bond_link(),
            Check::ManagementNic => self.management_nic(),
            Check::OldSnapshots => self.old_snapshots(),
            Check::GuestTools => self.guest_tools(),
            Check::NotMobile => self.not_mobile(),
            Check::HaltedVm => self.halted_vm(),
            Check::AntiAffinity => self.anti_affinity(),
            Check::HaTolerance => self.ha_tolerance(),
            Check::HaNotAgile => self.ha_not_agile(),
            Check::NoSchedule => self.no_schedule(),
            Check::Alerts => self.alerts(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        check: Check,
        severity: Severity,
        object: FindingObject,
        uuid: &str,
        name: &str,
        key: &'static str,
        mut args: Args,
        fixes: Vec<Fix>,
    ) {
        debug_assert!(TEXTS.iter().any(|(k, _)| *k == key), "{key}");
        args.insert(0, ("name", name.into()));
        self.out.push(Finding {
            check,
            severity,
            object,
            uuid: uuid.to_owned(),
            name: name.to_owned(),
            statement: Statement { key, args },
            fixes,
            ignored: self.s.is_ignored(check, uuid),
        });
    }

    fn on_host(
        &mut self,
        check: Check,
        severity: Severity,
        (r, host): (&Ref<Host>, &HostRecord),
        key: &'static str,
        args: Args,
        fixes: Vec<Fix>,
    ) {
        let object = FindingObject::Host(r.clone());
        self.add(
            check,
            severity,
            object,
            &host.uuid,
            &host.name_label,
            key,
            args,
            fixes,
        );
    }

    fn on_sr(
        &mut self,
        check: Check,
        severity: Severity,
        (r, sr): (&Ref<Sr>, &SrRecord),
        key: &'static str,
        args: Args,
        fixes: Vec<Fix>,
    ) {
        let object = FindingObject::Sr(r.clone());
        self.add(
            check,
            severity,
            object,
            &sr.uuid,
            &sr.name_label,
            key,
            args,
            fixes,
        );
    }

    fn on_vm(
        &mut self,
        check: Check,
        severity: Severity,
        (r, vm): (&Ref<Vm>, &VmRecord),
        key: &'static str,
        args: Args,
        fixes: Vec<Fix>,
    ) {
        let object = FindingObject::Vm(r.clone());
        self.add(
            check,
            severity,
            object,
            &vm.uuid,
            &vm.name_label,
            key,
            args,
            fixes,
        );
    }

    fn on_pool(
        &mut self,
        check: Check,
        severity: Severity,
        key: &'static str,
        args: Args,
        fixes: Vec<Fix>,
    ) {
        if let Some((r, pool)) = self.m.pool() {
            let object = FindingObject::Pool(r.clone());
            let name = objects::pool_name(self.m, pool);
            self.add(check, severity, object, &pool.uuid, &name, key, args, fixes);
        }
    }

    fn pool(&self) -> Option<&'a PoolRecord> {
        self.m.pool().map(|(_, p)| &**p)
    }

    fn live_hosts(&self) -> Vec<(&'a Ref<Host>, &'a HostRecord)> {
        let m = self.m;
        objects::sorted_hosts(m)
            .into_iter()
            .map(|(r, h)| (r, &**h))
            .filter(|(_, h)| objects::host_is_live(m, h))
            .collect()
    }

    fn guests(&self) -> impl Iterator<Item = (&'a Ref<Vm>, &'a VmRecord)> + use<'a> {
        self.m
            .vms
            .iter()
            .map(|(r, v)| (r, &**v))
            .filter(|(_, v)| objects::vm_kind(v) == VmKind::Guest && objects::vm_is_shown(v, false))
    }

    fn several_hosts(&self) -> bool {
        self.m.hosts.len() > 1
    }

    /// The balancing advisor needs somewhere to move VMs to.
    fn balance(&self) -> Vec<Fix> {
        if self.several_hosts() {
            vec![Fix::BalanceLoad]
        } else {
            Vec::new()
        }
    }

    // ---- hosts

    fn host_cpu(&mut self) {
        let Some(load) = self.i.load else { return };
        for host in self.live_hosts() {
            let Some(cpu) = load.host(host.1).and_then(|l| l.cpu) else {
                continue;
            };
            let used = cpu.average * 100.0;
            if used > f64::from(self.s.cpu_percent) {
                let args = vec![
                    ("percent", format!("{used:.0}").into()),
                    ("minutes", load.window.minutes().into()),
                    ("limit", i64::from(self.s.cpu_percent).into()),
                ];
                let fixes = self.balance();
                self.on_host(
                    Check::HostCpu,
                    Severity::Warning,
                    host,
                    "host_cpu_high",
                    args,
                    fixes,
                );
            }
        }
    }

    fn host_memory(&mut self) {
        for host in self.live_hosts() {
            let Some(memory) = objects::host_memory(self.m, host.1).filter(|m| m.total > 0) else {
                continue;
            };
            let free = percent(memory.free as f64, memory.total as f64);
            if free < f64::from(self.s.memory_free_percent) {
                let args = vec![
                    ("free", format::memory_size(memory.free, false).into()),
                    ("percent", format!("{free:.0}").into()),
                    ("total", format::memory_size(memory.total, false).into()),
                    ("limit", i64::from(self.s.memory_free_percent).into()),
                ];
                let fixes = self.balance();
                self.on_host(
                    Check::HostMemory,
                    Severity::Warning,
                    host,
                    "host_memory_low",
                    args,
                    fixes,
                );
            }
        }
    }

    fn dom0_memory(&mut self) {
        let Some(load) = self.i.load else { return };
        for host in self.live_hosts() {
            let Some(dom0) = objects::control_domain(self.m, host.1) else {
                continue;
            };
            let total = objects::vm_memory_actual(self.m, dom0)
                .filter(|m| *m > 0)
                .unwrap_or(dom0.memory_static_max);
            let Some(free) = load.vm(dom0).and_then(|l| load::dom0_free(l, total)) else {
                continue;
            };
            let share = percent(free, total as f64);
            if share < f64::from(self.s.dom0_free_percent) {
                let args = vec![
                    ("free", format::memory_size(free as i64, false).into()),
                    ("total", format::memory_size(total, false).into()),
                    ("percent", format!("{share:.0}").into()),
                ];
                self.on_host(
                    Check::Dom0Memory,
                    Severity::Warning,
                    host,
                    "dom0_memory_low",
                    args,
                    vec![Fix::Dom0Memory(host.0.clone())],
                );
            }
        }
    }

    fn host_versions(&mut self) {
        let hosts: Vec<_> = objects::sorted_hosts(self.m);
        if hosts.len() < 2 {
            return;
        }
        let mut differences: Vec<String> = Vec::new();
        for (key, label) in [
            ("product_version", "XCP-ng"),
            ("build_number", "build"),
            ("xapi_build", "XAPI"),
            ("xen", "Xen"),
            ("linux", "Linux"),
        ] {
            // A host that does not report the key says nothing about it.
            let mut versions: Vec<(&str, Vec<&str>)> = Vec::new();
            for (_, h) in &hosts {
                let Some(v) = h.software_version.get(key).filter(|v| !v.is_empty()) else {
                    continue;
                };
                match versions.iter_mut().find(|(known, _)| known == v) {
                    Some((_, on)) => on.push(&h.name_label),
                    None => versions.push((v, vec![&h.name_label])),
                }
            }
            if versions.len() > 1 {
                differences.extend(
                    versions
                        .iter()
                        .map(|(v, on)| format!("{label} {v} on {}", on.join(" / "))),
                );
            }
        }
        if !differences.is_empty() {
            let args = vec![("differences", names(differences))];
            self.on_pool(
                Check::HostVersions,
                Severity::Warning,
                "host_versions_mixed",
                args,
                vec![Fix::InstallUpdates],
            );
        }
    }

    fn host_disabled(&mut self) {
        for host in self.live_hosts() {
            let (r, h) = host;
            if h.enabled {
                continue;
            }
            let since = self.s.since(&seen_disabled(h));
            let limit = i64::from(self.s.disabled_days) * DAY;
            if limit > 0 && since.is_none_or(|t| self.i.now - t < limit) {
                continue;
            }
            // A date says more than "now" once it is a day old.
            let old = since.filter(|t| self.i.now - t >= DAY);
            let key = match (objects::host_maintenance_flag(h), old.is_some()) {
                (true, false) => "host_disabled_maintenance",
                (true, true) => "host_disabled_maintenance_since",
                (false, false) => "host_disabled_disabled",
                (false, true) => "host_disabled_disabled_since",
            };
            let args = old
                .map(|t| ("since", format::date_utc(t).into()))
                .into_iter()
                .collect();
            self.on_host(
                Check::HostDisabled,
                Severity::Warning,
                host,
                key,
                args,
                vec![Fix::ExitMaintenance(r.clone())],
            );
        }
    }

    fn host_clock(&mut self) {
        let Some(load) = self.i.load else { return };
        let Some((master_ref, master)) = self
            .pool()
            .and_then(|p| self.m.hosts.get_key_value(&p.master))
        else {
            return;
        };
        let Some(reference) = load.clocks.get(master_ref).copied() else {
            return;
        };
        for host in self.live_hosts() {
            if host.0 == master_ref {
                continue;
            }
            let Some(clock) = load.clocks.get(host.0) else {
                continue;
            };
            let skew = clock.offset - reference.offset;
            // Only what the measurement cannot explain.
            let sure = skew.abs() - clock.uncertainty - reference.uncertainty;
            if sure > f64::from(self.s.clock_seconds) {
                let direction = if skew > 0.0 {
                    "host_clock_ahead"
                } else {
                    "host_clock_behind"
                };
                let args = vec![
                    ("seconds", format!("{:.0}", skew.abs()).into()),
                    ("direction", Arg::Key(direction)),
                    ("coordinator", master.name_label.as_str().into()),
                ];
                self.on_host(
                    Check::HostClock,
                    Severity::Warning,
                    host,
                    "host_clock_skew",
                    args,
                    Vec::new(),
                );
            }
        }
    }

    fn host_certificate(&mut self) {
        for (r, h) in objects::sorted_hosts(self.m) {
            // The newest one: an installed certificate replaces the old.
            let expiry = self
                .m
                .certificates
                .values()
                .filter(|c| &c.host == r && c.r#type == CertificateType::Host)
                .filter(|c| !c.not_after.is_unset())
                .filter_map(|c| c.not_after.unix_seconds())
                .max();
            let Some(expiry) = expiry else { continue };
            let left = expiry - self.i.now;
            let date = ("date", format::date_utc(expiry).into());
            let fixes = vec![Fix::InstallCertificate(r.clone())];
            if left <= 0 {
                self.on_host(
                    Check::HostCertificate,
                    Severity::Error,
                    (r, h),
                    "host_certificate_expired",
                    vec![date],
                    fixes,
                );
            } else if left <= i64::from(self.s.certificate_days) * DAY {
                self.on_host(
                    Check::HostCertificate,
                    Severity::Warning,
                    (r, h),
                    "host_certificate_expiring",
                    vec![date, ("days", (left / DAY).into())],
                    fixes,
                );
            }
        }
    }

    // ---- storage

    fn disk_srs(&self) -> impl Iterator<Item = (&'a Ref<Sr>, &'a SrRecord)> + use<'a> {
        self.m
            .srs
            .iter()
            .map(|(r, s)| (r, &**s))
            .filter(|(_, s)| is_disk_sr(s))
    }

    fn sr_usage(&mut self) {
        for sr in self.disk_srs() {
            let (r, s) = sr;
            if s.physical_size <= 0 || s.physical_utilisation < 0 {
                continue;
            }
            let used = percent(s.physical_utilisation as f64, s.physical_size as f64);
            let severity = if used > f64::from(self.s.sr_error_percent) {
                Severity::Error
            } else if used > f64::from(self.s.sr_warning_percent) {
                Severity::Warning
            } else {
                continue;
            };
            let free = (s.physical_size - s.physical_utilisation).max(0);
            let args = vec![
                ("percent", format!("{used:.0}").into()),
                ("free", format::disk_size(free).into()),
                ("total", format::disk_size(s.physical_size).into()),
            ];
            let mut fixes = Vec::new();
            if storage::supports_trim(self.m, s) {
                fixes.push(Fix::TrimSr(r.clone()));
            }
            fixes.push(Fix::OpenSrStorage(r.clone()));
            self.on_sr(Check::SrUsage, severity, sr, "sr_usage_high", args, fixes);
        }
    }

    fn sr_overcommit(&mut self) {
        for sr in self.disk_srs() {
            let (r, s) = sr;
            // Thick volumes take their space at once and cannot exceed it.
            let thick = s.r#type.starts_with("lvm");
            if thick || s.physical_size <= 0 || s.virtual_allocation <= 0 {
                continue;
            }
            let share = percent(s.virtual_allocation as f64, s.physical_size as f64);
            if share > f64::from(self.s.sr_overcommit_percent) {
                let args = vec![
                    ("allocated", format::disk_size(s.virtual_allocation).into()),
                    ("factor", format!("{:.1}", share / 100.0).into()),
                    ("total", format::disk_size(s.physical_size).into()),
                ];
                self.on_sr(
                    Check::SrOvercommit,
                    Severity::Warning,
                    sr,
                    "sr_overcommit_high",
                    args,
                    vec![Fix::OpenSrStorage(r.clone())],
                );
            }
        }
    }

    fn sr_broken(&mut self) {
        let srs: Vec<_> = self.m.srs.iter().map(|(r, s)| (r, &**s)).collect();
        for sr in srs {
            let (r, s) = sr;
            // Without PBDs it was detached on purpose.
            if s.pbds.is_empty()
                || s.r#type == "udev"
                || !objects::sr_is_shown(s, false)
                || !objects::sr_is_broken(self.m, s)
            {
                continue;
            }
            let plugged: HashSet<&Ref<Host>> = s
                .pbds
                .iter()
                .filter_map(|p| self.m.get(p))
                .filter(|p| p.currently_attached)
                .map(|p| &p.host)
                .collect();
            let missing: Vec<String> = storage::repair_hosts(self.m, s)
                .into_iter()
                .filter(|h| !plugged.contains(h))
                .filter_map(|h| self.m.get(h))
                .map(|h| format!("'{}'", h.name_label))
                .collect();
            let fixes = vec![Fix::RepairSr(r.clone())];
            if plugged.is_empty() {
                self.on_sr(
                    Check::SrBroken,
                    Severity::Error,
                    sr,
                    "sr_broken_detached",
                    Vec::new(),
                    fixes,
                );
            } else if !missing.is_empty() {
                self.on_sr(
                    Check::SrBroken,
                    Severity::Error,
                    sr,
                    "sr_broken_partly",
                    vec![("hosts", names(missing))],
                    fixes,
                );
            }
        }
    }

    fn default_sr(&mut self) {
        let Some(pool) = self.pool() else { return };
        if self.m.srs.contains_key(&pool.default_sr) {
            return;
        }
        let mut candidates: Vec<_> = self
            .disk_srs()
            .filter(|(_, s)| storage::supports_vdi_create(self.m, s))
            .collect();
        candidates.sort_by(|(ra, a), (rb, b)| {
            (
                Reverse(a.shared),
                Reverse(a.physical_size - a.physical_utilisation),
            )
                .cmp(&(
                    Reverse(b.shared),
                    Reverse(b.physical_size - b.physical_utilisation),
                ))
                .then_with(|| objects::natural_cmp(&a.name_label, &b.name_label))
                .then_with(|| ra.cmp(rb))
        });
        let fixes = candidates
            .into_iter()
            .take(2)
            .map(|(r, _)| Fix::SetDefaultSr(r.clone()))
            .collect();
        self.on_pool(
            Check::DefaultSr,
            Severity::Warning,
            "default_sr_none",
            Vec::new(),
            fixes,
        );
    }

    fn orphan_disks(&mut self) {
        let limit = i64::from(self.s.orphan_days) * DAY;
        for sr in self.disk_srs() {
            let mut disks = orphans(self.m, sr.1);
            disks.retain(|(_, v)| {
                limit == 0
                    || self
                        .s
                        .since(&seen_orphan(v))
                        .is_some_and(|t| self.i.now - t >= limit)
            });
            if disks.is_empty() {
                continue;
            }
            disks.sort_by(|(ra, a), (rb, b)| {
                objects::natural_cmp(&a.name_label, &b.name_label).then_with(|| ra.cmp(rb))
            });
            let size = disks
                .iter()
                .map(|(_, v)| v.physical_utilisation.max(0))
                .sum();
            let labels = disks
                .iter()
                .map(|(_, v)| format!("'{}'", objects::vdi_name(self.m, v)))
                .collect();
            let args = vec![
                ("count", disks.len().into()),
                ("size", format::disk_size(size).into()),
                ("disks", names(labels)),
            ];
            let key = if disks.len() == 1 {
                "orphan_disks_one"
            } else {
                "orphan_disks_found"
            };
            let fix = Fix::ShowDisks {
                sr: sr.0.clone(),
                disks: disks.into_iter().map(|(r, _)| r.clone()).collect(),
            };
            self.on_sr(
                Check::OrphanDisks,
                Severity::Information,
                sr,
                key,
                args,
                vec![fix],
            );
        }
    }

    fn multipath(&mut self) {
        let srs: Vec<_> = self.m.srs.iter().map(|(r, s)| (r, &**s)).collect();
        for sr in srs {
            let mut pbds: Vec<&Ref<Pbd>> = sr.1.pbds.iter().collect();
            pbds.sort();
            for pbd in pbds.into_iter().filter_map(|p| self.m.get(p)) {
                if pbd.other_config.get("multipathed").map(String::as_str) != Some("true") {
                    continue;
                }
                // The LUN that is worst off speaks for the SR.
                let worst = pbd
                    .other_config
                    .iter()
                    .filter(|(k, _)| k.starts_with("mpath-"))
                    .filter_map(|(_, v)| objects::mpath_paths(v))
                    .filter(|(up, max)| up < max)
                    .min();
                let Some((up, max)) = worst else { continue };
                let host = self
                    .m
                    .get(&pbd.host)
                    .map(|h| h.name_label.clone())
                    .unwrap_or_default();
                let (severity, key) = if up <= 0 {
                    (Severity::Error, "multipath_lost")
                } else {
                    (Severity::Warning, "multipath_degraded")
                };
                let args = vec![
                    ("up", up.into()),
                    ("max", max.into()),
                    ("host", host.into()),
                ];
                self.on_sr(Check::Multipath, severity, sr, key, args, Vec::new());
            }
        }
    }

    // ---- network

    fn bond_link(&mut self) {
        let mut bonds: Vec<_> = self.m.bonds.iter().collect();
        bonds.sort_by(|a, b| a.0.cmp(b.0));
        for (_, bond) in bonds {
            let Some(master) = self.m.get(&bond.master) else {
                continue;
            };
            let Some((host_ref, host)) = self.m.hosts.get_key_value(&master.host) else {
                continue;
            };
            if !objects::host_is_live(self.m, host) {
                continue;
            }
            let members: Vec<_> = bond
                .slaves
                .iter()
                .filter_map(|p| self.m.get(p))
                .map(|p| (p, objects::pif_link_status(self.m, p)))
                .collect();
            let mut down: Vec<String> = members
                .iter()
                .filter(|(_, s)| *s == LinkStatus::Disconnected)
                .map(|(p, _)| objects::pif_name(self.m, p))
                .collect();
            if down.is_empty() {
                continue;
            }
            down.sort_by(|a, b| objects::natural_cmp(a, b));
            let (severity, key) = if down.len() == members.len() {
                (Severity::Error, "bond_link_down")
            } else {
                (Severity::Warning, "bond_link_degraded")
            };
            let args = vec![
                ("bond", objects::pif_name(self.m, master).into()),
                ("nics", names(down)),
            ];
            self.on_host(
                Check::BondLink,
                severity,
                (host_ref, host),
                key,
                args,
                vec![Fix::OpenNics(host_ref.clone())],
            );
        }
    }

    fn management_nic(&mut self) {
        if !self.several_hosts() || !self.pool().is_some_and(|p| p.ha_enabled) {
            return;
        }
        for host in self.live_hosts() {
            let management = host
                .1
                .pifs
                .iter()
                .filter_map(|p| self.m.get(p))
                .find(|p| p.management);
            let Some(pif) = management else { continue };
            // A management VLAN is as redundant as the NIC below it.
            let base: Option<&Ref<Pif>> = self.m.get(&pif.vlan_master_of).map(|v| &v.tagged_pif);
            let nic = match base {
                Some(r) => match self.m.get(r) {
                    Some(p) => p,
                    None => continue,
                },
                None => pif,
            };
            if nic.bond_master_of.is_empty() {
                let args = vec![("nic", objects::pif_name(self.m, nic).into())];
                self.on_host(
                    Check::ManagementNic,
                    Severity::Warning,
                    host,
                    "management_nic_single",
                    args,
                    vec![Fix::OpenNics(host.0.clone())],
                );
            }
        }
    }

    // ---- VMs

    fn old_snapshots(&mut self) {
        let limit = i64::from(self.s.snapshot_days) * DAY;
        for vm in self.guests().collect::<Vec<_>>() {
            let old: Vec<_> =
                vm.1.snapshots
                    .iter()
                    .filter_map(|r| self.m.get(r))
                    .filter(|s| !s.is_vmss_snapshot && !s.is_snapshot_from_vmpp)
                    .filter(|s| !s.snapshot_time.is_unset())
                    .filter(|s| {
                        s.snapshot_time
                            .unix_seconds()
                            .is_some_and(|t| self.i.now - t > limit)
                    })
                    .collect();
            if old.is_empty() {
                continue;
            }
            let size: i64 = old
                .iter()
                .flat_map(|s| &s.vbds)
                .filter_map(|b| self.m.get(b))
                .filter(|b| b.r#type != VbdType::Cd)
                .filter_map(|b| self.m.get(&b.vdi))
                .map(|v| v.physical_utilisation.max(0))
                .sum();
            let args = vec![
                ("count", old.len().into()),
                ("days", i64::from(self.s.snapshot_days).into()),
                ("size", format::disk_size(size).into()),
            ];
            let key = if old.len() == 1 {
                "old_snapshots_one"
            } else {
                "old_snapshots_found"
            };
            self.on_vm(
                Check::OldSnapshots,
                Severity::Warning,
                vm,
                key,
                args,
                vec![Fix::OpenSnapshots(vm.0.clone())],
            );
        }
    }

    fn guest_tools(&mut self) {
        for vm in self.guests().collect::<Vec<_>>() {
            let (key, args) = match objects::guest_tools(self.m, vm.1, self.i.now) {
                GuestTools::Missing => ("guest_tools_missing", Vec::new()),
                GuestTools::OutOfDate(v) => ("guest_tools_old", vec![("version", v.into())]),
                GuestTools::Unknown | GuestTools::Installed(_) => continue,
            };
            self.on_vm(
                Check::GuestTools,
                Severity::Warning,
                vm,
                key,
                args,
                vec![Fix::InstallTools(vm.0.clone())],
            );
        }
    }

    fn reasons(&self, pins: &[Pin]) -> Arg {
        let disk = |r: &Ref<Vdi>| -> Args {
            let name = self
                .m
                .get(r)
                .map(|v| objects::vdi_name(self.m, v))
                .unwrap_or_default();
            vec![("disk", name.into())]
        };
        Arg::List(
            pins.iter()
                .map(|p| match p {
                    Pin::LocalDisk(vdi) => Statement {
                        key: "not_mobile_disk",
                        args: disk(vdi),
                    },
                    Pin::LocalIso { vdi, .. } => Statement {
                        key: "not_mobile_iso",
                        args: disk(vdi),
                    },
                    Pin::Device => Statement {
                        key: "not_mobile_device",
                        args: Vec::new(),
                    },
                    Pin::Usb => Statement {
                        key: "not_mobile_usb",
                        args: Vec::new(),
                    },
                })
                .collect(),
        )
    }

    fn pin_fixes(vm: &Ref<Vm>, pins: &[Pin]) -> Vec<Fix> {
        pins.iter()
            .filter_map(|p| match p {
                Pin::LocalDisk(vdi) => Some(Fix::MoveDisk(vdi.clone())),
                Pin::LocalIso { vbd, .. } => Some(Fix::EjectCd {
                    vm: vm.clone(),
                    vbd: vbd.clone(),
                }),
                Pin::Device | Pin::Usb => None,
            })
            .collect()
    }

    fn not_mobile(&mut self) {
        let shared = self.disk_srs().any(|(_, s)| s.shared);
        if !self.several_hosts() || !shared {
            return;
        }
        for vm in self.guests().collect::<Vec<_>>() {
            if vm.1.power_state != VmPowerState::Running {
                continue;
            }
            let Some(host) = self.m.get(&vm.1.resident_on) else {
                continue;
            };
            let pins = pins(self.m, vm.1);
            if pins.is_empty() {
                continue;
            }
            // A forgotten ISO is a slip; a local disk or a device is
            // usually meant.
            let slip = pins.iter().all(|p| matches!(p, Pin::LocalIso { .. }));
            let severity = if slip {
                Severity::Warning
            } else {
                Severity::Information
            };
            let args = vec![
                ("host", host.name_label.as_str().into()),
                ("reasons", self.reasons(&pins)),
            ];
            self.on_vm(
                Check::NotMobile,
                severity,
                vm,
                "not_mobile_pinned",
                args,
                Self::pin_fixes(vm.0, &pins),
            );
        }
    }

    fn halted_vm(&mut self) {
        let limit = i64::from(self.s.halted_days) * DAY;
        for vm in self.guests().collect::<Vec<_>>() {
            if vm.1.power_state != VmPowerState::Halted {
                continue;
            }
            let since = stopped_at(self.m, vm.1).or_else(|| self.s.since(&seen_halted(vm.1)));
            let Some(age) = since.map(|t| self.i.now - t).filter(|a| *a >= limit) else {
                continue;
            };
            let disks: Vec<_> =
                vm.1.vbds
                    .iter()
                    .filter_map(|b| self.m.get(b))
                    .filter(|b| b.r#type != VbdType::Cd)
                    .filter_map(|b| self.m.get(&b.vdi))
                    .collect();
            if disks.is_empty() {
                continue;
            }
            let size = disks.iter().map(|v| v.physical_utilisation.max(0)).sum();
            let args = vec![
                ("days", (age / DAY).into()),
                ("size", format::disk_size(size).into()),
            ];
            self.on_vm(
                Check::HaltedVm,
                Severity::Information,
                vm,
                "halted_vm_found",
                args,
                Vec::new(),
            );
        }
    }

    fn anti_affinity(&mut self) {
        if !self.several_hosts() {
            return;
        }
        let mut together: BTreeMap<(&Ref<Host>, &str), Vec<&str>> = BTreeMap::new();
        for (_, vm) in self.guests() {
            if vm.power_state == VmPowerState::Running {
                for group in anti_affinity_groups(vm) {
                    together
                        .entry((&vm.resident_on, group))
                        .or_default()
                        .push(&vm.name_label);
                }
            }
        }
        for ((host, group), mut vms) in together {
            let Some(record) = self.m.hosts.get(host).filter(|_| vms.len() > 1) else {
                continue;
            };
            vms.sort_by(|a, b| objects::natural_cmp(a, b));
            let args = vec![
                ("group", group.into()),
                ("vms", names(vms.iter().map(|v| format!("'{v}'")).collect())),
            ];
            self.on_host(
                Check::AntiAffinity,
                Severity::Warning,
                (host, record),
                "anti_affinity_together",
                args,
                vec![Fix::BalanceLoad],
            );
        }
    }

    // ---- high availability, pool, alerts

    fn ha_tolerance(&mut self) {
        let Some(pool) = self.pool().filter(|p| p.ha_enabled) else {
            return;
        };
        let (severity, key, args) = if ha::overcommitted(pool) {
            (
                Severity::Error,
                "ha_tolerance_overcommitted",
                vec![
                    ("wanted", pool.ha_host_failures_to_tolerate.into()),
                    ("possible", pool.ha_plan_exists_for.max(0).into()),
                ],
            )
        } else if pool.ha_host_failures_to_tolerate <= 0 {
            (Severity::Warning, "ha_tolerance_zero", Vec::new())
        } else {
            return;
        };
        self.on_pool(
            Check::HaTolerance,
            severity,
            key,
            args,
            vec![Fix::ConfigureHa],
        );
    }

    fn ha_not_agile(&mut self) {
        if !self.pool().is_some_and(|p| p.ha_enabled) {
            return;
        }
        for vm in self.guests().collect::<Vec<_>>() {
            if !ha::priority(vm.1).is_restart() {
                continue;
            }
            let pins = pins(self.m, vm.1);
            if !pins.is_empty() {
                let args = vec![("reasons", self.reasons(&pins))];
                self.on_vm(
                    Check::HaNotAgile,
                    Severity::Error,
                    vm,
                    "ha_not_agile_pinned",
                    args,
                    vec![Fix::ConfigureHa],
                );
            }
        }
    }

    fn no_schedule(&mut self) {
        let mut vms: Vec<&str> = self
            .guests()
            .filter(|(_, v)| {
                v.power_state == VmPowerState::Running
                    && self.m.get(&v.snapshot_schedule).is_none_or(|s| !s.enabled)
                    && !self.i.backed_up.contains(&v.uuid)
            })
            .map(|(_, v)| v.name_label.as_str())
            .collect();
        if vms.is_empty() {
            return;
        }
        vms.sort_by(|a, b| objects::natural_cmp(a, b));
        let key = if vms.len() == 1 {
            "no_schedule_one"
        } else {
            "no_schedule_found"
        };
        let args = vec![
            ("count", vms.len().into()),
            ("vms", names(vms.iter().map(|v| format!("'{v}'")).collect())),
        ];
        self.on_pool(
            Check::NoSchedule,
            Severity::Information,
            key,
            args,
            vec![Fix::SnapshotSchedules],
        );
    }

    fn alerts(&mut self) {
        let count = alerts::alerts(self.m)
            .iter()
            .filter(|a| a.priority == AlertPriority::Critical)
            .count();
        if count > 0 {
            let key = if count == 1 {
                "alerts_one"
            } else {
                "alerts_unread"
            };
            self.on_pool(
                Check::Alerts,
                Severity::Error,
                key,
                vec![("count", count.into())],
                vec![Fix::OpenAlerts],
            );
        }
    }
}

// ---- the report ----------------------------------------------------------------

/// One pool's findings for [`report`].
pub struct ReportPool<'a> {
    pub name: String,
    pub findings: &'a [Finding],
}

/// The words of the report that are not the findings' own.
pub struct ReportWords<'a> {
    pub title: &'a str,
    /// Under the title: when it was made.
    pub made: String,
    pub severities: [&'a str; 3],
    pub areas: [&'a str; 7],
    pub nothing: &'a str,
}

/// The findings that are not ignored, as Markdown: a section per pool, a
/// group per area, the explanation under each finding.
pub fn report<'a>(
    pools: &[ReportPool<'_>],
    words: &ReportWords<'_>,
    lookup: &dyn Fn(&'static str) -> &'a str,
) -> String {
    let mut out = format!("# {}\n\n{}\n", words.title, words.made);
    for pool in pools {
        let shown: Vec<&Finding> = pool.findings.iter().filter(|f| !f.ignored).collect();
        out.push_str(&format!("\n## {}\n", markdown(&pool.name)));
        if shown.is_empty() {
            out.push_str(&format!("\n{}\n", words.nothing));
            continue;
        }
        for (area, title) in Area::ALL.iter().zip(words.areas) {
            let mut group = shown.iter().filter(|f| f.check.area() == *area).peekable();
            if group.peek().is_none() {
                continue;
            }
            out.push_str(&format!("\n### {title}\n\n"));
            for f in group {
                out.push_str(&format!(
                    "- **{}**: {}\n  {}\n",
                    words.severities[f.severity as usize],
                    markdown(&f.statement.render(lookup)),
                    markdown(&f.why(lookup)),
                ));
            }
        }
    }
    out
}

/// Names come from the servers: nothing in them may format the report.
fn markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '|' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
#[path = "health_tests.rs"]
mod tests;
