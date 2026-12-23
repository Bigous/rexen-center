//! Backup jobs: what is backed up, when, where, and what is kept.
//!
//! A job (`backups.toml` in the configuration folder) names a saved
//! server, VMs (by UUID, name or tag), a destination folder and a
//! schedule. Each run writes one *restore point* per VM:
//!
//! ```text
//! <destination>/<pool uuid>/<vm uuid>/
//!     20261222T020000Z-full/
//!         manifest.json
//!         vm.xva[.gz]                     (full mode)
//!         vm.ovf, <vdi uuid>.vhd[.gz]…    (incremental mode)
//!     20261223T020000Z-delta/…
//!     latest.json
//! ```
//!
//! A point is written under `<name>.tmp` and renamed once complete, so a
//! folder without `.tmp` is a complete point. In incremental mode a point
//! holds what changed since its *parent*; the points up to and including
//! the last full one are a *chain*, and a point can be restored only with
//! its whole chain before it.
//!
//! This module is the data and the rules: the files, which VMs a job
//! covers, when it is due, what the next run makes ([`plan`]) and what
//! retention removes ([`expired`]). [`crate::backup_run`] talks to the
//! server, [`crate::backup_headless`] is `rexencenter --backup`.
//!
//! **Times.** A schedule is in the local time of the computer that runs
//! it; stored times are UTC seconds, and folder names are UTC.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use xapi::{Ref, Vm, VmRecord};

use crate::model::ConnectionModel;

/// The jobs, in the configuration folder.
pub const CONFIG_FILE: &str = "backups.toml";
/// What the runs left: last runs, results.
pub const STATE_FILE: &str = "backup-state.toml";
/// One JSON line per VM and per run, in the log folder.
pub const LOG_FILE: &str = "backup.jsonl";
/// The manifest of a restore point.
pub const MANIFEST_FILE: &str = "manifest.json";
/// The newest point of a VM, by name.
pub const LATEST_FILE: &str = "latest.json";
/// The manifest format this version writes and reads.
pub const MANIFEST_FORMAT: u32 = 1;
/// In a folder being written or removed: the job that does it.
pub(crate) const OWNER_FILE: &str = ".owner";
/// Runs kept in the state file per job.
const RUNS_KEPT: usize = 30;

/// `other_config` keys of the snapshot a job keeps as its next base.
pub const MARK_JOB: &str = "rexen-center.backup.job";
pub const MARK_VM: &str = "rexen-center.backup.vm";
pub const MARK_POINT: &str = "rexen-center.backup.point";

// ---- jobs -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// The whole VM each time, as an XVA.
    Full,
    /// A full, then what changed, as VHDs.
    Incremental,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Every {
    Hour,
    Day,
    Week,
}

/// A day of the week, `mon`…`sun`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Day {
    pub const ALL: [Self; 7] = [
        Self::Mon,
        Self::Tue,
        Self::Wed,
        Self::Thu,
        Self::Fri,
        Self::Sat,
        Self::Sun,
    ];

    /// The day of a wall-clock time (seconds since 1970-01-01, a Thursday).
    fn of(local: i64) -> Self {
        Self::ALL[(local.div_euclid(86_400) + 3).rem_euclid(7) as usize]
    }
}

/// When a job runs, in local time.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub every: Every,
    /// `HH:MM`; for `hour` only the minutes count.
    pub at: String,
    /// `week` only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<Day>,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            every: Every::Day,
            at: "02:00".into(),
            days: Vec::new(),
        }
    }
}

impl Schedule {
    /// `at` as (hour, minute).
    pub fn time(&self) -> Option<(i64, i64)> {
        let (h, m) = self.at.split_once(':')?;
        let digits = |s: &str| {
            (s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit()))
                .then(|| s.parse::<i64>().ok())
                .flatten()
        };
        let (h, m) = (digits(h)?, digits(m)?);
        (h < 24 && m < 60).then_some((h, m))
    }

    /// The last wall-clock time at or before `local` the schedule names.
    fn last(&self, local: i64) -> Option<i64> {
        let (h, m) = self.time()?;
        if self.every == Every::Hour {
            let t = local.div_euclid(3600) * 3600 + m * 60;
            return Some(if t <= local { t } else { t - 3600 });
        }
        let day = local.div_euclid(86_400);
        (0..=7)
            .map(|back| (day - back) * 86_400 + h * 3600 + m * 60)
            .find(|t| *t <= local && self.names_day(*t))
    }

    /// The first wall-clock time after `local` the schedule names.
    fn next(&self, local: i64) -> Option<i64> {
        let (h, m) = self.time()?;
        if self.every == Every::Hour {
            let t = local.div_euclid(3600) * 3600 + m * 60;
            return Some(if t > local { t } else { t + 3600 });
        }
        let day = local.div_euclid(86_400);
        (0..=7)
            .map(|ahead| (day + ahead) * 86_400 + h * 3600 + m * 60)
            .find(|t| *t > local && self.names_day(*t))
    }

    fn names_day(&self, local: i64) -> bool {
        self.every != Every::Week || self.days.contains(&Day::of(local))
    }
}

/// The difference between local time and UTC, in seconds, at a UTC time.
pub type Offset = fn(i64) -> i64;

/// This computer's time zone.
pub fn local_offset(utc: i64) -> i64 {
    use chrono::{Offset as _, TimeZone};
    chrono::Local
        .timestamp_opt(utc, 0)
        .single()
        .map_or(0, |t| i64::from(t.offset().fix().local_minus_utc()))
}

/// A wall-clock time as UTC. In the hour a clock change skips or repeats,
/// one of the two readings.
fn to_utc(local: i64, offset: Offset) -> i64 {
    let guess = local - offset(local);
    local - offset(guess)
}

/// Seconds since 1970, UTC.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn default_keep() -> u32 {
    14
}
fn default_full_every() -> u32 {
    7
}
fn default_concurrency() -> u32 {
    2
}
fn yes() -> bool {
    true
}

/// One `[[job]]`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub name: String,
    /// A saved server's address.
    pub server: String,
    /// UUIDs, or names exactly one VM has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vms: Vec<String>,
    /// And every VM with one of these tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub mode: Mode,
    pub destination: String,
    pub schedule: Schedule,
    /// Restore points kept per VM.
    #[serde(default = "default_keep")]
    pub keep: u32,
    /// Incremental: a new full after this many deltas.
    #[serde(default = "default_full_every")]
    pub full_every: u32,
    /// Gzip the files here.
    #[serde(default = "yes")]
    pub compress: bool,
    /// VMs backed up at the same time.
    #[serde(default = "default_concurrency")]
    pub concurrency: u32,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Restore each new point to this SR (its UUID), start it without a
    /// network, and destroy it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_sr: Option<String>,
}

impl Default for Job {
    fn default() -> Self {
        Self {
            name: String::new(),
            server: String::new(),
            vms: Vec::new(),
            tags: Vec::new(),
            mode: Mode::Incremental,
            destination: String::new(),
            schedule: Schedule::default(),
            keep: default_keep(),
            full_every: default_full_every(),
            compress: true,
            concurrency: default_concurrency(),
            enabled: true,
            test_sr: None,
        }
    }
}

/// What is wrong with a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobError {
    NoName,
    /// The name holds a control character.
    BadName,
    DuplicateName,
    NoServer,
    NoVms,
    /// Not an absolute path.
    Destination,
    Time,
    NoDays,
    /// `keep`, `full_every` or `concurrency` out of range.
    Keep,
    FullEvery,
    Concurrency,
}

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoName => "it has no name",
            Self::BadName => "its name holds a control character",
            Self::DuplicateName => "another job has the same name",
            Self::NoServer => "it names no server",
            Self::NoVms => "it names no VM and no tag",
            Self::Destination => "its destination is not an absolute path",
            Self::Time => "its schedule's `at` is not a time such as \"02:00\"",
            Self::NoDays => "its weekly schedule names no day (`days = [\"mon\"]`)",
            Self::Keep => "`keep` is not between 1 and 1000",
            Self::FullEvery => "`full_every` is not between 1 and 1000",
            Self::Concurrency => "`concurrency` is not between 1 and 8",
        })
    }
}

impl Job {
    /// The first thing wrong with the job (its name aside from others').
    pub fn check(&self) -> Result<(), JobError> {
        if self.name.trim().is_empty() {
            return Err(JobError::NoName);
        }
        if self.name.chars().any(char::is_control) {
            return Err(JobError::BadName);
        }
        if self.server.trim().is_empty() {
            return Err(JobError::NoServer);
        }
        if self.vms.is_empty() && self.tags.is_empty() {
            return Err(JobError::NoVms);
        }
        if !Path::new(&self.destination).is_absolute() {
            return Err(JobError::Destination);
        }
        if self.schedule.time().is_none() {
            return Err(JobError::Time);
        }
        if self.schedule.every == Every::Week && self.schedule.days.is_empty() {
            return Err(JobError::NoDays);
        }
        if !(1..=1000).contains(&self.keep) {
            return Err(JobError::Keep);
        }
        if !(1..=1000).contains(&self.full_every) {
            return Err(JobError::FullEvery);
        }
        if !(1..=8).contains(&self.concurrency) {
            return Err(JobError::Concurrency);
        }
        Ok(())
    }

    /// When the job runs next (`None`: disabled or a bad schedule).
    pub fn next_run(&self, now: i64, offset: Offset) -> Option<i64> {
        if !self.enabled {
            return None;
        }
        self.schedule
            .next(now + offset(now))
            .map(|t| to_utc(t, offset))
    }

    /// Whether `--backup` runs the job now: a time the schedule names has
    /// passed since its last run started, and since the job was made,
    /// enabled or given another schedule. A job never seen before waits
    /// for its next time, unless one was within the last hour (the
    /// scheduler that starts the command at the job's own time).
    pub fn is_due(&self, state: Option<&JobState>, now: i64, offset: Offset) -> bool {
        if !self.enabled {
            return false;
        }
        let Some(last) = self.schedule.last(now + offset(now)) else {
            return false;
        };
        let last = to_utc(last, offset);
        match state.and_then(|s| s.last_start.max(s.first_seen)) {
            Some(since) => last > since,
            None => now - last < 3600,
        }
    }

    /// Whether the job is of the pool `model`, connected as `server`. A
    /// saved address may be of a member, whose connection ends on the
    /// pool's coordinator.
    pub fn is_for(&self, server: &str, model: &ConnectionModel) -> bool {
        let plain =
            |a: &str| xapi::Endpoint::parse(a).map_or_else(|_| a.to_owned(), |e| e.to_string());
        let mine = plain(&self.server);
        mine == plain(server)
            || model
                .hosts
                .values()
                .any(|h| !h.address.is_empty() && plain(&h.address) == mine)
    }

    /// The VMs the job covers now, and the entries of `vms` that name
    /// none or several.
    pub fn resolve(&self, model: &ConnectionModel) -> Resolved {
        let mut found: Vec<Ref<Vm>> = Vec::new();
        let mut problems = Vec::new();
        let mut candidates: Vec<(&Ref<Vm>, &VmRecord)> = model
            .vms
            .iter()
            .filter(|(_, v)| crate::vapp::is_real_vm(v))
            .map(|(r, v)| (r, &**v))
            .collect();
        candidates.sort_by(|a, b| {
            crate::objects::natural_cmp(&a.1.name_label, &b.1.name_label).then(a.0.cmp(b.0))
        });
        for name in &self.vms {
            let by_uuid = candidates
                .iter()
                .find(|(_, v)| v.uuid.eq_ignore_ascii_case(name));
            let matches: Vec<_> = match by_uuid {
                Some(one) => vec![one],
                None => candidates
                    .iter()
                    .filter(|(_, v)| v.name_label == *name)
                    .collect(),
            };
            match matches.as_slice() {
                [(r, _)] => {
                    if !found.contains(r) {
                        found.push((*r).clone());
                    }
                }
                [] => problems.push((name.clone(), VmProblem::NotFound)),
                several => problems.push((name.clone(), VmProblem::Ambiguous(several.len()))),
            }
        }
        for (r, v) in candidates {
            if v.tags.iter().any(|t| self.tags.contains(t)) && !found.contains(r) {
                found.push(r.clone());
            }
        }
        Resolved {
            vms: found,
            problems,
        }
    }
}

/// Why an entry of a job's `vms` was skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmProblem {
    NotFound,
    /// So many VMs have that name.
    Ambiguous(usize),
}

/// What [`Job::resolve`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolved {
    pub vms: Vec<Ref<Vm>>,
    pub problems: Vec<(String, VmProblem)>,
}

/// `backups.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Jobs {
    #[serde(default, rename = "job")]
    pub jobs: Vec<Job>,
}

impl Jobs {
    /// Reads and checks the text of a `backups.toml`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let jobs: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut names = HashSet::new();
        for job in &jobs.jobs {
            job.check()
                .and(if names.insert(job.name.as_str()) {
                    Ok(())
                } else {
                    Err(JobError::DuplicateName)
                })
                .map_err(|e| format!("job \"{}\": {e}", job.name))?;
        }
        Ok(jobs)
    }

    /// Reads `path`; no file is no jobs.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = toml::to_string(self).map_err(std::io::Error::other)?;
        write_whole(path, text.as_bytes())
    }

    pub fn get(&self, name: &str) -> Option<&Job> {
        self.jobs.iter().find(|j| j.name == name)
    }
}

/// The UUIDs of the VMs of `model` an enabled job of `server` covers.
pub fn covered_vms(jobs: &Jobs, server: &str, model: &ConnectionModel) -> HashSet<String> {
    jobs.jobs
        .iter()
        .filter(|j| j.enabled && j.is_for(server, model))
        .flat_map(|j| j.resolve(model).vms)
        .filter_map(|r| model.vms.get(&r).map(|v| v.uuid.clone()))
        .collect()
}

/// Writes `path` through `<path>.tmp`, so that it is never half written.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

// ---- state ----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Succeeded,
    Failed,
    Cancelled,
}

/// Why something failed: the code and parameters the window words, and
/// the plain text for the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub code: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<String>,
    pub text: String,
}

/// What a run did with one VM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmRun {
    /// Its name (or the job's entry, when it named no VM).
    pub vm: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub uuid: String,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<PointKind>,
    /// The restore point made.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub point: String,
    /// Bytes written.
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub seconds: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
    /// The restore test of the point (`None`: not tested).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<TestRun>,
}

/// The outcome of a restore test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestRun {
    pub outcome: Outcome,
    /// The guest agent answered (`false` with a success: the VM has none).
    #[serde(default)]
    pub agent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

/// Something to know about a backup that succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Note {
    /// A full was made because the snapshot kept as base is gone.
    BaseMissing,
    /// … because the previous point is gone or incomplete.
    PreviousMissing,
    /// … because the snapshot does not match the previous point.
    BaseMismatch,
    /// … because the server cannot tell the differences on this storage.
    NoDeltas,
    /// The virtual TPM's contents are not in the backup.
    VtpmEmpty,
    /// Old points could not be removed.
    RetentionFailed,
    /// The snapshot could not be removed from the pool.
    SnapshotLeft,
}

/// One run of a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub start: i64,
    pub end: i64,
    pub outcome: Outcome,
    /// What stopped the whole run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
    #[serde(default, rename = "vm", skip_serializing_if = "Vec::is_empty")]
    pub vms: Vec<VmRun>,
}

impl Run {
    pub fn bytes(&self) -> u64 {
        self.vms.iter().map(|v| v.bytes).sum()
    }
}

/// What is remembered of one job.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobState {
    /// When the job was made, enabled or given another schedule (or first
    /// seen by `--backup`): what was due before does not count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_seen: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_start: Option<i64>,
    /// Oldest first.
    #[serde(default, rename = "run", skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<Run>,
}

/// `backup-state.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub job: BTreeMap<String, JobState>,
}

impl State {
    /// Reads `path`. A file that cannot be read is an empty state: it only
    /// remembers, the restore points themselves hold what matters.
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "the backup state could not be read; starting anew");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = toml::to_string(self).map_err(std::io::Error::other)?;
        write_whole(path, text.as_bytes())
    }

    /// Adds a finished run. One that could not start replaces another that
    /// could not for the same reason: a server that is away for a night
    /// must not push the real runs out.
    pub fn record(&mut self, job: &str, run: Run) {
        let state = self.job.entry(job.to_owned()).or_default();
        let never = |r: &Run| {
            r.vms.is_empty()
                && r.error
                    .as_ref()
                    .is_some_and(|e| e.code == crate::backup_run::errors::NOT_STARTED)
        };
        if never(&run)
            && state
                .runs
                .last()
                .is_some_and(|l| never(l) && l.error == run.error)
        {
            state.runs.pop();
        }
        state.runs.push(run);
        let excess = state.runs.len().saturating_sub(RUNS_KEPT);
        state.runs.drain(..excess);
    }
}

// ---- restore points -------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointKind {
    Full,
    Delta,
}

impl PointKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Delta => "delta",
        }
    }
}

/// `{uuid, name}` of a pool, VM, SR or network.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub uuid: String,
    pub name: String,
}

/// A file of a point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub size: u64,
    /// Of the file as stored, lower-case hex.
    pub sha256: String,
}

/// A disk of the VM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskEntry {
    /// The VM's disk (not the snapshot's).
    pub uuid: String,
    pub name: String,
    pub description: String,
    /// Its virtual size.
    pub size: u64,
    pub sr: Named,
    /// The drive's position (`userdevice`).
    pub device: String,
    pub bootable: bool,
    pub read_only: bool,
    /// The VHD (`None`: the disk is in the XVA).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The VHD holds only what changed since the parent point.
    #[serde(default)]
    pub delta: bool,
    /// The VHD's length once expanded.
    #[serde(default)]
    pub vhd_size: u64,
    /// The snapshot's disk, the base of the next delta.
    #[serde(default)]
    pub snapshot: String,
}

/// An interface of the VM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NicEntry {
    pub device: String,
    pub mac: String,
    pub mtu: i64,
    pub network: Named,
}

/// `manifest.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    /// The program's version.
    pub app: String,
    pub job: String,
    pub kind: PointKind,
    /// When the snapshot was taken, UTC seconds.
    pub created: i64,
    pub pool: Named,
    pub vm: Named,
    /// Points of one chain share it.
    pub chain: String,
    /// The point this one's deltas apply to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// The XVA, in full mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xva: Option<String>,
    pub files: Vec<FileEntry>,
    pub disks: Vec<DiskEntry>,
    pub nics: Vec<NicEntry>,
    /// The CD drives' positions.
    pub cds: Vec<String>,
    /// It had a virtual TPM (the contents are only in an XVA).
    pub vtpm: bool,
    /// The guest agent was running.
    pub agent: bool,
    /// The VM's settings, as XAPI's record.
    pub config: VmRecord,
}

impl Manifest {
    /// Reads a manifest; one of another format is refused by its number.
    pub fn parse(text: &str) -> Result<Self, PointError> {
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        let found: Format =
            serde_json::from_str(text).map_err(|e| PointError::Unreadable(e.to_string()))?;
        if found.format != MANIFEST_FORMAT {
            return Err(PointError::Format(found.format));
        }
        serde_json::from_str(text).map_err(|e| PointError::Unreadable(e.to_string()))
    }

    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

/// Why a restore point cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointError {
    /// The manifest is missing or broken.
    Unreadable(String),
    /// Its format is not one this version knows.
    Format(u32),
    /// A point it builds on is missing.
    MissingParent(String),
    /// A file is missing or has another size.
    MissingFile(String),
    /// A file's contents are not those that were backed up.
    Damaged(String),
}

impl std::fmt::Display for PointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable(why) => write!(f, "its manifest cannot be read: {why}"),
            Self::Format(n) => write!(
                f,
                "its manifest has format {n}; this version reads format {MANIFEST_FORMAT}"
            ),
            Self::MissingParent(p) => write!(f, "the point it builds on is missing: {p}"),
            Self::MissingFile(p) => write!(f, "a file is missing or incomplete: {p}"),
            Self::Damaged(p) => write!(f, "a file is damaged: {p}"),
        }
    }
}

/// A restore point on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    /// The folder.
    pub dir: PathBuf,
    /// The folder's name.
    pub name: String,
    pub manifest: Result<Manifest, PointError>,
}

impl Point {
    pub fn read(dir: &Path) -> Self {
        let manifest = std::fs::read_to_string(dir.join(MANIFEST_FILE))
            .map_err(|e| PointError::Unreadable(e.to_string()))
            .and_then(|t| Manifest::parse(&t));
        Self {
            dir: dir.to_owned(),
            name: file_name(dir),
            manifest,
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The folder of a point made at `created`: `20261222T020000Z-full`.
pub fn point_name(created: i64, kind: PointKind) -> String {
    let stamp: String = crate::format::iso_utc(created)
        .chars()
        .filter(|c| !matches!(c, '-' | ':'))
        .collect();
    format!("{stamp}-{}", kind.name())
}

/// Whether a folder's name is a complete point's.
fn is_point_name(name: &str) -> bool {
    let Some((stamp, kind)) = name.split_once('-') else {
        return false;
    };
    matches!(kind, "full" | "delta")
        && stamp.len() == 16
        && stamp.ends_with('Z')
        && stamp.as_bytes()[8] == b'T'
}

fn sub_folders(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// The complete points of a VM's folder, oldest first.
pub fn points_of(vm_folder: &Path) -> Vec<Point> {
    sub_folders(vm_folder)
        .iter()
        .filter(|d| is_point_name(&file_name(d)))
        .map(|d| Point::read(d))
        .collect()
}

/// A VM found in a backup folder.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundVm {
    pub folder: PathBuf,
    pub vm: Named,
    pub pool: Named,
    /// Newest first.
    pub points: Vec<Point>,
}

/// The VMs with restore points below `destination`, by name. A folder of
/// one VM or one pool is read as well.
pub fn scan(destination: &Path) -> Vec<FoundVm> {
    let mut out = Vec::new();
    let mut look = |folder: &Path| {
        let mut points = points_of(folder);
        points.reverse();
        if points.is_empty() {
            return;
        }
        let known = points.iter().find_map(|p| p.manifest.as_ref().ok());
        let (vm, pool) = known.map_or_else(
            || {
                (
                    Named {
                        uuid: file_name(folder),
                        name: file_name(folder),
                    },
                    Named::default(),
                )
            },
            |m| (m.vm.clone(), m.pool.clone()),
        );
        out.push(FoundVm {
            folder: folder.to_owned(),
            vm,
            pool,
            points,
        });
    };
    look(destination);
    for a in sub_folders(destination) {
        if is_point_name(&file_name(&a)) {
            continue;
        }
        look(&a);
        for b in sub_folders(&a) {
            if !is_point_name(&file_name(&b)) {
                look(&b);
            }
        }
    }
    out.sort_by(|a, b| {
        crate::objects::natural_cmp(&a.vm.name, &b.vm.name).then(a.folder.cmp(&b.folder))
    });
    out
}

/// The points to restore `dir`, its full point first and itself last,
/// each with all its files there (by name and size).
pub fn chain_of(dir: &Path) -> Result<Vec<Point>, PointError> {
    let folder = dir.parent().unwrap_or(Path::new("."));
    let mut chain = Vec::new();
    let mut at = Point::read(dir);
    loop {
        let m = at.manifest.clone()?;
        for f in &m.files {
            let path = at.dir.join(&f.name);
            // A manifest's names stay in its folder.
            let plain = Path::new(&f.name).components().count() == 1 && !f.name.contains("..");
            if !plain || !std::fs::metadata(&path).is_ok_and(|x| x.is_file() && x.len() == f.size) {
                return Err(PointError::MissingFile(format!("{}/{}", at.name, f.name)));
            }
        }
        chain.push(at);
        let Some(parent) = m.parent.filter(|_| m.kind == PointKind::Delta) else {
            break;
        };
        let parent_dir = folder.join(&parent);
        let known = is_point_name(&parent) && !chain.iter().any(|p: &Point| p.name == parent);
        if !known || !parent_dir.is_dir() {
            return Err(PointError::MissingParent(parent));
        }
        at = Point::read(&parent_dir);
        if at.manifest.as_ref().is_ok_and(|p| p.chain != m.chain) {
            return Err(PointError::MissingParent(parent));
        }
    }
    chain.reverse();
    Ok(chain)
}

/// The VHDs that make disk `uuid` of the last point of `chain`: its last
/// full one, then the deltas in order.
pub fn disk_files<'a>(
    chain: &'a [Point],
    uuid: &str,
) -> Result<Vec<(PathBuf, &'a DiskEntry)>, PointError> {
    let mut out = Vec::new();
    for p in chain.iter().rev() {
        let m = p.manifest.as_ref().map_err(Clone::clone)?;
        let Some((d, file)) = m
            .disks
            .iter()
            .find(|d| d.uuid == uuid)
            .and_then(|d| Some((d, d.file.as_ref()?)))
        else {
            break;
        };
        out.push((p.dir.join(file), d));
        if !d.delta {
            out.reverse();
            return Ok(out);
        }
    }
    Err(PointError::MissingParent(uuid.to_owned()))
}

/// The points retention removes: those beyond the newest `keep`, whole
/// chains only, and never the newest chain that can be restored. `points`
/// are one job's of one VM, oldest first, with whether each can be
/// restored.
pub fn expired(points: &[(Point, bool)], keep: u32) -> Vec<PathBuf> {
    // A point whose manifest cannot be read is a chain of its own that
    // nothing is known about: it is left alone.
    let known: Vec<(&Point, &str, bool)> = points
        .iter()
        .filter_map(|(p, ok)| Some((p, p.manifest.as_ref().ok()?.chain.as_str(), *ok)))
        .collect();
    let mut kept: HashSet<&str> = known
        .iter()
        .rev()
        .take(keep.max(1) as usize)
        .map(|(_, chain, _)| *chain)
        .collect();
    if let Some((_, chain, _)) = known.iter().rev().find(|(_, _, ok)| *ok) {
        kept.insert(*chain);
    }
    known
        .iter()
        .filter(|(_, chain, _)| !kept.contains(chain))
        .map(|(p, _, _)| p.dir.clone())
        .collect()
}

// ---- the next point -------------------------------------------------------------------

/// What the next run makes of a VM in incremental mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// A new chain, with a note when that was not expected.
    Full(Option<Note>),
    /// A delta on `parent`, whose snapshot disks are known: (disk of the
    /// VM, the snapshot's disk, both by UUID, and the size it had).
    Delta {
        parent: String,
        chain: String,
        bases: Vec<(String, String, u64)>,
    },
}

/// Decides between a full and a delta. `points`: this job's of this VM,
/// oldest first; `last_ok`: the last one can be restored.
pub fn plan(
    job: &Job,
    vm: &VmRecord,
    points: &[Point],
    last_ok: bool,
    model: &ConnectionModel,
) -> Plan {
    let snapshots: Vec<&VmRecord> = model
        .vms
        .values()
        .map(|v| &**v)
        .filter(|v| marked_for(v, &job.name, &vm.uuid))
        .collect();
    let Some(last) = points.last() else {
        // A snapshot without its point: the folder was emptied or moved.
        return Plan::Full((!snapshots.is_empty()).then_some(Note::PreviousMissing));
    };
    let Ok(m) = &last.manifest else {
        return Plan::Full(Some(Note::PreviousMissing));
    };
    if m.xva.is_some() {
        // The job was in full mode until now.
        return Plan::Full(None);
    }
    if !last_ok {
        return Plan::Full(Some(Note::PreviousMissing));
    }
    let deltas = points
        .iter()
        .filter_map(|p| p.manifest.as_ref().ok())
        .filter(|p| p.chain == m.chain && p.kind == PointKind::Delta)
        .count();
    if deltas >= job.full_every as usize {
        return Plan::Full(None);
    }
    if snapshots.is_empty() {
        return Plan::Full(Some(Note::BaseMissing));
    }
    let Some(base) = snapshots
        .iter()
        .find(|s| s.other_config.get(MARK_POINT) == Some(&last.name))
    else {
        return Plan::Full(Some(Note::BaseMismatch));
    };
    let on_base: HashSet<&str> = base
        .vbds
        .iter()
        .filter_map(|b| model.vbds.get(b))
        .filter_map(|b| model.vdis.get(&b.vdi))
        .map(|d| d.uuid.as_str())
        .collect();
    let bases: Vec<(String, String, u64)> = m
        .disks
        .iter()
        .filter(|d| on_base.contains(d.snapshot.as_str()))
        .map(|d| (d.uuid.clone(), d.snapshot.clone(), d.size))
        .collect();
    if bases.is_empty() && !m.disks.is_empty() {
        return Plan::Full(Some(Note::BaseMismatch));
    }
    Plan::Delta {
        parent: last.name.clone(),
        chain: m.chain.clone(),
        bases,
    }
}

/// Whether `vm` is a snapshot job `job` keeps of the VM `vm_uuid`.
pub fn marked_for(vm: &VmRecord, job: &str, vm_uuid: &str) -> bool {
    vm.is_a_snapshot
        && vm.other_config.get(MARK_JOB).map(String::as_str) == Some(job)
        && vm.other_config.get(MARK_VM).map(String::as_str) == Some(vm_uuid)
}

/// The job a snapshot is kept for.
pub fn owner_of(vm: &VmRecord) -> Option<&str> {
    vm.is_a_snapshot
        .then(|| vm.other_config.get(MARK_JOB))
        .flatten()
        .map(String::as_str)
}

/// The settings of `vm` a manifest carries: its record without what
/// belongs to the pool or the moment.
pub fn portable_config(vm: &VmRecord) -> VmRecord {
    let mut other_config = vm.other_config.clone();
    for k in [
        MARK_JOB,
        MARK_VM,
        MARK_POINT,
        "mac_seed",
        crate::xva_run::IMPORT_TASK,
    ] {
        other_config.remove(k);
    }
    VmRecord {
        name_label: vm.name_label.clone(),
        name_description: vm.name_description.clone(),
        user_version: vm.user_version,
        memory_target: vm.memory_target,
        memory_static_max: vm.memory_static_max,
        memory_static_min: vm.memory_static_min,
        memory_dynamic_max: vm.memory_dynamic_max,
        memory_dynamic_min: vm.memory_dynamic_min,
        vcpus_params: vm.vcpus_params.clone(),
        vcpus_max: vm.vcpus_max,
        vcpus_at_startup: vm.vcpus_at_startup,
        actions_after_softreboot: vm.actions_after_softreboot.clone(),
        actions_after_shutdown: vm.actions_after_shutdown.clone(),
        actions_after_reboot: vm.actions_after_reboot.clone(),
        actions_after_crash: vm.actions_after_crash.clone(),
        pv_bootloader: vm.pv_bootloader.clone(),
        pv_kernel: vm.pv_kernel.clone(),
        pv_ramdisk: vm.pv_ramdisk.clone(),
        pv_args: vm.pv_args.clone(),
        pv_bootloader_args: vm.pv_bootloader_args.clone(),
        pv_legacy_args: vm.pv_legacy_args.clone(),
        hvm_boot_policy: vm.hvm_boot_policy.clone(),
        hvm_boot_params: vm.hvm_boot_params.clone(),
        hvm_shadow_multiplier: vm.hvm_shadow_multiplier,
        platform: vm.platform.clone(),
        recommendations: vm.recommendations.clone(),
        xenstore_data: vm.xenstore_data.clone(),
        tags: vm.tags.clone(),
        start_delay: vm.start_delay,
        shutdown_delay: vm.shutdown_delay,
        order: vm.order,
        generation_id: vm.generation_id.clone(),
        hardware_platform_version: vm.hardware_platform_version,
        has_vendor_device: vm.has_vendor_device,
        reference_label: vm.reference_label.clone(),
        domain_type: vm.domain_type.clone(),
        nvram: vm.nvram.clone(),
        bios_strings: vm.bios_strings.clone(),
        other_config,
        ..VmRecord::default()
    }
}

// ---- the system's scheduler -------------------------------------------------------------

/// The schedulers [`scheduler_entry`] writes for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheduler {
    Systemd,
    Cron,
    Launchd,
    Schtasks,
}

impl Scheduler {
    /// Those of this system, the usual one first.
    pub fn here() -> &'static [Self] {
        if cfg!(windows) {
            &[Self::Schtasks]
        } else if cfg!(target_os = "macos") {
            &[Self::Launchd, Self::Cron]
        } else {
            &[Self::Systemd, Self::Cron]
        }
    }
}

/// How often the entries start the command, in minutes. It runs only the
/// jobs that are due, so one entry serves every job.
const CHECK_EVERY: u32 = 15;

/// The entry that makes the system run `program --backup` regularly. It
/// is shown to the user, never installed.
pub fn scheduler_entry(scheduler: Scheduler, program: &str) -> String {
    match scheduler {
        Scheduler::Systemd => {
            // systemd reads `%` and `\` in a quoted argument itself.
            let quoted = program
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('%', "%%");
            format!(
                "# ~/.config/systemd/user/rexen-center-backup.service\n\
                 [Unit]\nDescription=ReXen Center backups\n\n\
                 [Service]\nType=oneshot\nExecStart=\"{quoted}\" --backup\n\n\
                 # ~/.config/systemd/user/rexen-center-backup.timer\n\
                 [Unit]\nDescription=ReXen Center backups\n\n\
                 [Timer]\nOnCalendar=*:0/{CHECK_EVERY}\nPersistent=true\n\n\
                 [Install]\nWantedBy=timers.target\n\n\
                 # Then:\n\
                 systemctl --user daemon-reload\n\
                 systemctl --user enable --now rexen-center-backup.timer\n"
            )
        }
        Scheduler::Cron => {
            // cron ends the command at an unescaped `%`.
            let quoted = shell_quote(program).replace('%', "\\%");
            format!("# crontab -e\n*/{CHECK_EVERY} * * * * {quoted} --backup\n")
        }
        Scheduler::Launchd => {
            let escaped = program
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            format!(
                "<!-- ~/Library/LaunchAgents/rexen-center-backup.plist, then:\n     \
                 launchctl load ~/Library/LaunchAgents/rexen-center-backup.plist -->\n\
                 <?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
                 <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
                 \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\">\n<dict>\n\
                 \x20 <key>Label</key><string>rexen-center-backup</string>\n\
                 \x20 <key>ProgramArguments</key>\n\
                 \x20 <array><string>{escaped}</string><string>--backup</string></array>\n\
                 \x20 <key>StartInterval</key><integer>{}</integer>\n\
                 </dict>\n</plist>\n",
                CHECK_EVERY * 60
            )
        }
        Scheduler::Schtasks => format!(
            "schtasks /Create /TN \"ReXen Center backups\" /SC MINUTE /MO {CHECK_EVERY} \
             /TR \"\\\"{program}\\\" --backup\"\n"
        ),
    }
}

fn shell_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-+".contains(&b));
    if plain {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
#[path = "backup_tests.rs"]
mod tests;
