//! Running backups ([`crate::backup`]): a job's run, restoring a point,
//! checking one, and the restore test.
//!
//! * **A run** ([`ActionRequest::RunBackup`]) holds the job's lock, resolves
//!   its VMs and backs them up, `concurrency` at a time. Per VM:
//!   `VM.snapshot` (disks only), marked at once with the job, the VM and the
//!   point; then the files into `<point>.tmp`:
//!   * full mode: the snapshot stops being a template
//!     (`VM.set_is_a_template`, as Xen Orchestra does, so that it is
//!     restored as a VM), `GET /export?uuid=…`, and it is destroyed;
//!   * incremental mode: `GET /export_raw_vdi?vdi=…&format=vhd` per disk,
//!     with `&base=<the disk of the previous point's snapshot>` for a
//!     delta. The snapshot stays as the base of the next one and the
//!     previous one is destroyed. A server that cannot tell the
//!     differences on the storage gets a full instead.
//!
//!   Files are gzipped here (which spares the control domain), hashed as
//!   they are written, and checked for being whole. The manifest is written
//!   last and the folder renamed. Then retention. A VM that fails or is
//!   cancelled leaves no folder and no snapshot, and the others go on.
//! * **Restoring** ([`ActionRequest::RestoreBackup`]): a full point through
//!   the XVA import; an incremental one by `VM.create` with the manifest's
//!   settings, `VDI.create` per disk and `PUT /import_raw_vdi?format=vhd`
//!   for the chain's full VHD and each delta in order: XAPI writes only the
//!   sectors a VHD holds, so a delta lands on its parent's content. Files
//!   are hashed as they are read. What failed or was cancelled is destroyed.
//! * **The restore test** restores without interfaces, starts the VM, waits
//!   for its guest agent when it had one, and destroys it.
//!
//! The results go in `backup-state.toml` and `logs/backup.jsonl`.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use xapi::{Host, Network, Ref, Session, Sr, Task, TaskStatusType, Vdi, Vm, VmPowerState};

use crate::actions::{ActionRequest, VmAction};
use crate::backend::{Command, ConnectionId, OperationId, Shared};
use crate::backup::{
    self, DiskEntry, Failure, Job, LATEST_FILE, MANIFEST_FILE, MANIFEST_FORMAT, MARK_JOB,
    MARK_POINT, MARK_VM, Manifest, Named, NicEntry, Note, Outcome, Plan, Point, PointError,
    PointKind, Run, State, TestRun, VmProblem, VmRun,
};
use crate::backup_files::{self as files, Content, FileWriter, Lock, WriteError, Written};
use crate::model::ConnectionModel;
use crate::operations::{
    BackupKind, BackupStep, OperationKind, OperationStatus, OperationStep, Span, TaskOutcome,
    run_task, task_error, task_result_value,
};
use crate::settings::ConfigPaths;
use crate::storage_run::{model, step};
use crate::xva_run::{CancelFlag, ImportFinish, TransferControl};

/// The errors this module reports itself (worded by the UI).
pub mod errors {
    /// Another run of the job is going on; params: the job.
    pub const RUNNING: &str = "XENADMIN_BACKUP_RUNNING";
    /// A due job could not start; params: why, in English.
    pub const NOT_STARTED: &str = "XENADMIN_BACKUP_NOT_STARTED";
    /// The job is wrong; params: why.
    pub const JOB: &str = "XENADMIN_BACKUP_JOB";
    /// The destination is not a folder; params: the path.
    pub const DESTINATION: &str = "XENADMIN_BACKUP_DESTINATION";
    /// The job's VMs and tags match nothing.
    pub const NO_VMS: &str = "XENADMIN_BACKUP_NO_VMS";
    /// No VM has this name or UUID; params: the entry.
    pub const VM_MISSING: &str = "XENADMIN_BACKUP_VM_MISSING";
    /// Several VMs have this name; params: the entry, how many.
    pub const VM_AMBIGUOUS: &str = "XENADMIN_BACKUP_VM_AMBIGUOUS";
    /// Some VMs failed; params: how many, of how many, the first one, why.
    pub const VMS_FAILED: &str = "XENADMIN_BACKUP_VMS_FAILED";
    /// The restore test of some VMs failed; params as above.
    pub const TESTS_FAILED: &str = "XENADMIN_BACKUP_TESTS_FAILED";
    /// A local file could not be written or read; params: the reason.
    pub const FILE: &str = "XENADMIN_BACKUP_FILE";
    /// A transfer failed; params: what, the reason.
    pub const TRANSFER: &str = "XENADMIN_BACKUP_TRANSFER";
    /// The download ended early; params: what.
    pub const INCOMPLETE: &str = "XENADMIN_BACKUP_INCOMPLETE";
    /// The manifest cannot be read; params: the reason.
    pub const MANIFEST: &str = "XENADMIN_BACKUP_MANIFEST";
    /// The manifest's format is unknown; params: its number.
    pub const FORMAT: &str = "XENADMIN_BACKUP_FORMAT";
    /// A point the chosen one builds on is missing; params: which.
    pub const CHAIN: &str = "XENADMIN_BACKUP_CHAIN";
    /// A file is missing or has another size; params: which.
    pub const MISSING_FILE: &str = "XENADMIN_BACKUP_MISSING_FILE";
    /// A file is not what was backed up; params: which.
    pub const DAMAGED: &str = "XENADMIN_BACKUP_DAMAGED";
    /// No storage was chosen for a disk; params: the disk.
    pub const NO_SR: &str = "XENADMIN_BACKUP_NO_SR";
    /// The restore test's storage is not in the pool; params: its UUID.
    pub const TEST_SR: &str = "XENADMIN_BACKUP_TEST_SR";
    /// The guest agent of the restored VM did not answer in time.
    pub const TEST_AGENT: &str = "XENADMIN_BACKUP_TEST_AGENT";
}

/// The folder of the job locks, in the configuration folder.
const LOCKS: &str = "locks";
/// The lock on the state file.
const STATE_LOCK: &str = "backup-state";

/// What the Restore from Backup wizard chose.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RestoreSpec {
    /// The point's folder.
    pub point: PathBuf,
    /// The VM's name, for the history.
    pub vm_name: String,
    pub affinity: Option<Ref<Host>>,
    /// Disk (UUID) → SR. A full point goes to the first one whole.
    pub srs: Vec<(String, Ref<Sr>)>,
    /// Interface (device) → network. The others are left out.
    pub networks: Vec<(String, Ref<Network>)>,
    /// Keep the MAC addresses (else the server makes new ones).
    pub keep_macs: bool,
    /// Hash every file before anything is made.
    pub verify: bool,
    pub start: bool,
}

macro_rules! tri {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) => return Err(TaskOutcome::Failed(e)),
        }
    };
}

fn client_error(code: &str, params: &[&str]) -> xapi::Error {
    crate::storage::client_error(code, params)
}

fn failed(code: &str, params: &[&str]) -> TaskOutcome {
    TaskOutcome::Failed(client_error(code, params))
}

fn file_failure(e: &std::io::Error) -> TaskOutcome {
    if e.kind() == std::io::ErrorKind::StorageFull || e.raw_os_error() == Some(28) {
        failed(crate::xva_run::errors::EXPORT_DISK_FULL, &[])
    } else {
        failed(errors::FILE, &[&e.to_string()])
    }
}

/// A point that cannot be used, as an operation's error.
pub fn point_error(e: &PointError) -> xapi::Error {
    match e {
        PointError::Unreadable(why) => client_error(errors::MANIFEST, &[why]),
        PointError::Format(n) => client_error(errors::FORMAT, &[&n.to_string()]),
        PointError::MissingParent(p) => client_error(errors::CHAIN, &[p]),
        PointError::MissingFile(f) => client_error(errors::MISSING_FILE, &[f]),
        PointError::Damaged(f) => client_error(errors::DAMAGED, &[f]),
    }
}

/// The error in plain English, for the log and the command line.
pub fn error_text(e: &xapi::Error) -> String {
    let xapi::Error::Api { code, params } = e else {
        return e.to_string();
    };
    let p = |i: usize| params.get(i).map_or("", String::as_str);
    match code.as_str() {
        errors::RUNNING => format!("the job '{}' is already running", p(0)),
        errors::NOT_STARTED => p(0).to_owned(),
        errors::JOB => format!("the job cannot run: {}", p(0)),
        errors::DESTINATION => format!("the destination folder does not exist: {}", p(0)),
        errors::NO_VMS => "the job's VMs and tags match no VM".into(),
        errors::VM_MISSING => format!("no VM is named '{}'", p(0)),
        errors::VM_AMBIGUOUS => format!("{} VMs are named '{}'; use the UUID", p(1), p(0)),
        errors::VMS_FAILED => format!("{} of {} VMs failed; {}: {}", p(0), p(1), p(2), p(3)),
        errors::TESTS_FAILED => format!(
            "the restore test of {} of {} VMs failed; {}: {}",
            p(0),
            p(1),
            p(2),
            p(3)
        ),
        errors::FILE => format!("a file could not be read or written: {}", p(0)),
        errors::TRANSFER => format!("the transfer of {} failed: {}", p(0), p(1)),
        errors::INCOMPLETE => format!("the transfer of {} ended early", p(0)),
        errors::MANIFEST => PointError::Unreadable(p(0).into()).to_string(),
        errors::FORMAT => PointError::Format(p(0).parse().unwrap_or(0)).to_string(),
        errors::CHAIN => PointError::MissingParent(p(0).into()).to_string(),
        errors::MISSING_FILE => PointError::MissingFile(p(0).into()).to_string(),
        errors::DAMAGED => PointError::Damaged(p(0).into()).to_string(),
        errors::NO_SR => format!("no storage repository was chosen for disk '{}'", p(0)),
        errors::TEST_SR => format!("the restore test's storage repository is missing: {}", p(0)),
        errors::TEST_AGENT => "the restored VM's guest agent did not answer in time".into(),
        crate::xva_run::errors::EXPORT_DISK_FULL => "the destination is full".into(),
        crate::xva_run::errors::EXPORT_VDI_IN_USE => "a disk is in use elsewhere".into(),
        crate::xva_run::errors::EXPORT_BLOCK_CHECKSUM
        | crate::xva_run::errors::EXPORT_HEADER_CHECKSUM => {
            "the export's checksums do not match".into()
        }
        _ => e.to_string(),
    }
}

fn failure_of(e: &xapi::Error) -> Failure {
    let text = error_text(e);
    match e {
        xapi::Error::Api { code, params } => Failure {
            code: code.clone(),
            params: params.clone(),
            text,
        },
        _ => Failure {
            code: String::new(),
            params: Vec::new(),
            text,
        },
    }
}

// ---- entry points ---------------------------------------------------------------------

/// Runs a backup request.
pub(crate) async fn run(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    session: &Session,
    request: &ActionRequest,
) -> TaskOutcome {
    let cancel = begin_cancellable(shared, op);
    let result = match request {
        ActionRequest::RunBackup(job) => {
            run_job(shared, connection, op, session, &cancel, job).await
        }
        ActionRequest::RestoreBackup(spec) => {
            match restore(shared, connection, op, session, &cancel, spec).await {
                Ok(vm) => {
                    if spec.start {
                        shared.send(Command::Action {
                            connection,
                            request: ActionRequest::Vm {
                                vm,
                                action: VmAction::Start,
                            },
                        });
                    }
                    Ok(())
                }
                Err(o) => Err(o),
            }
        }
        ActionRequest::TestBackup { point, sr, .. } => {
            let tested = test_point(shared, connection, op, session, &cancel, point, sr).await;
            remember_test(shared, point, &tested);
            tested.map(|_| ())
        }
        _ => Err(TaskOutcome::Failed(xapi::Error::Protocol(
            "not a backup request".into(),
        ))),
    };
    shared.unregister_transfer(op);
    match result {
        Ok(()) => TaskOutcome::Succeeded,
        Err(o) => o,
    }
}

pub(crate) fn begin_cancellable(shared: &Shared, op: OperationId) -> Arc<CancelFlag> {
    let cancel = Arc::new(CancelFlag::default());
    shared.register_transfer(
        op,
        TransferControl {
            cancel: cancel.clone(),
            finish: None,
        },
    );
    shared.update_operation(op, |o| o.cancellable = true);
    cancel
}

/// Verify Backup: hashes a point's files, and those it builds on.
pub(crate) fn start_verify(shared: &Arc<Shared>, dir: PathBuf) {
    let point = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let vm = Point::read(&dir)
        .manifest
        .map(|m| m.vm.name)
        .unwrap_or_default();
    let op = shared.start_operation(
        None,
        "",
        OperationKind::Backup(BackupKind::Verify { vm, point }),
    );
    let shared = shared.clone();
    tokio::spawn(async move {
        let cancel = begin_cancellable(&shared, op);
        let result = verify_chain(&shared, op, &cancel, &dir).await;
        shared.unregister_transfer(op);
        shared.update_operation(op, |o| o.step = None);
        let status = match result {
            Ok(()) => OperationStatus::Succeeded,
            Err(TaskOutcome::Failed(e)) => {
                tracing::warn!(error = %e, "a backup could not be verified");
                OperationStatus::Failed(crate::operations::OperationFailure::Xapi(Arc::new(e)))
            }
            Err(_) => OperationStatus::Cancelled,
        };
        shared.finish_operation(op, status);
    });
}

async fn verify_chain(
    shared: &Arc<Shared>,
    op: OperationId,
    cancel: &Arc<CancelFlag>,
    dir: &Path,
) -> Result<(), TaskOutcome> {
    let chain = tri!(backup::chain_of(dir).map_err(|e| point_error(&e)));
    let total: u64 = chain
        .iter()
        .filter_map(|p| p.manifest.as_ref().ok())
        .map(Manifest::size)
        .sum();
    let (sh, c) = (shared.clone(), cancel.clone());
    let checked = tokio::task::spawn_blocking(move || {
        let mut shown = String::new();
        let mut percent = u64::MAX;
        let shown = Mutex::new((&mut shown, &mut percent));
        files::verify(&chain, &c, &|file, done| {
            let mut s = shown.lock().unwrap_or_else(PoisonError::into_inner);
            let now = done * 100 / total.max(1);
            if s.0 != file || *s.1 != now {
                file.clone_into(s.0);
                *s.1 = now;
                sh.update_operation(op, |o| {
                    o.progress = Some((done as f64 / total.max(1) as f64).min(1.0));
                    o.step = Some(OperationStep::Backup(BackupStep::Checking {
                        file: file.to_owned(),
                    }));
                });
            }
        })
    })
    .await
    .unwrap_or(Ok(false));
    match checked {
        Ok(true) => Ok(()),
        Ok(false) => Err(TaskOutcome::Cancelled),
        Err(e) => Err(TaskOutcome::Failed(point_error(&e))),
    }
}

// ---- state ----------------------------------------------------------------------------

/// Changes the state file, which other processes change as well.
pub fn update_state(config: &Path, f: impl FnOnce(&mut State)) -> std::io::Result<()> {
    let _lock = Lock::wait(&config.join(LOCKS), STATE_LOCK)?;
    let path = config.join(backup::STATE_FILE);
    let mut state = State::load(&path);
    f(&mut state);
    state.save(&path)
}

/// Whether a run of `job` is going on, in this process or another.
pub fn is_running(config: &Path, job: &str) -> bool {
    config.join(LOCKS).is_dir()
        && matches!(
            Lock::take(&config.join(LOCKS), &format!("job {job}")),
            Ok(None)
        )
}

/// The lock of a job. [`is_running`] holds it for an instant to look, which
/// is no other run: it is tried again.
async fn take_job(config: &Path, job: &str) -> std::io::Result<Option<Lock>> {
    for _ in 0..3 {
        let lock = Lock::take(&config.join(LOCKS), &format!("job {job}"))?;
        if lock.is_some() {
            return Ok(lock);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Ok(None)
}

/// Deletes every restore point of `job` below its destination; returns how
/// many points there were. It refuses while the job
/// runs.
pub fn delete_points(config: &Path, destination: &Path, job: &str) -> Result<usize, String> {
    let Some(_lock) =
        Lock::take(&config.join(LOCKS), &format!("job {job}")).map_err(|e| e.to_string())?
    else {
        return Err(error_text(&client_error(errors::RUNNING, &[job])));
    };
    let mut deleted = 0;
    for vm in backup::scan(destination) {
        let mut left = false;
        // Newest first: what is left of a chain can always be restored.
        for p in &vm.points {
            if p.manifest.as_ref().is_ok_and(|m| m.job == job) {
                files::remove_point(&p.dir, job)
                    .map_err(|e| format!("{}: {e}", p.dir.display()))?;
                deleted += 1;
            } else {
                left = true;
            }
        }
        files::sweep(&vm.folder, job);
        if !left {
            let _ = std::fs::remove_file(vm.folder.join(LATEST_FILE));
            files::remove_if_empty(&vm.folder);
        }
    }
    Ok(deleted)
}

fn save_state(config: Option<&Path>, f: impl FnOnce(&mut State)) {
    if let Some(dir) = config
        && let Err(e) = update_state(dir, f)
    {
        tracing::warn!(error = %e, "the backup state could not be saved");
    }
}

/// Puts the result of a test started by hand in the run that made the
/// point.
fn remember_test(shared: &Shared, point: &Path, result: &Result<bool, TaskOutcome>) {
    let Ok(manifest) = Point::read(point).manifest else {
        return;
    };
    let name = point
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Some(test) = test_run(result) else { return };
    save_state(shared.store().paths().map(|p| p.dir.as_path()), |s| {
        let Some(job) = s.job.get_mut(&manifest.job) else {
            return;
        };
        for vm in job.runs.iter_mut().flat_map(|r| &mut r.vms) {
            if vm.uuid == manifest.vm.uuid && vm.point == name {
                vm.test = Some(test.clone());
            }
        }
    });
}

/// `None`: cancelled, nothing is known.
fn test_run(result: &Result<bool, TaskOutcome>) -> Option<TestRun> {
    match result {
        Ok(agent) => Some(TestRun {
            outcome: Outcome::Succeeded,
            agent: *agent,
            error: None,
        }),
        Err(TaskOutcome::Failed(e)) => Some(TestRun {
            outcome: Outcome::Failed,
            agent: false,
            error: Some(failure_of(e)),
        }),
        Err(_) => None,
    }
}

/// Writes a finished run in the state and the log.
fn record(paths: &ConfigPaths, job: &str, run: Run) {
    if let Err(e) = append_log(&paths.log_dir(), &log_lines(job, &run)) {
        tracing::warn!(error = %e, "the backup log could not be written");
    }
    save_state(Some(&paths.dir), |s| s.record(job, run));
}

/// Records that a job that was due could not even start (its server could
/// not be reached, its user may not back up). It stays due.
pub(crate) fn record_not_started(paths: &ConfigPaths, job: &str, code: &str, text: &str) {
    let now = backup::now();
    record(
        paths,
        job,
        Run {
            start: now,
            end: now,
            outcome: Outcome::Failed,
            error: Some(Failure {
                code: code.to_owned(),
                params: vec![text.to_owned()],
                text: text.to_owned(),
            }),
            vms: Vec::new(),
        },
    );
}

/// One JSON line per VM and one for the run.
fn log_lines(job: &str, run: &Run) -> String {
    use serde_json::json;
    let mut out = String::new();
    for v in &run.vms {
        let line = json!({
            "time": crate::format::iso_utc(run.end),
            "event": "vm",
            "job": job,
            "vm": v.vm,
            "uuid": v.uuid,
            "kind": v.kind.map(PointKind::name),
            "point": v.point,
            "bytes": v.bytes,
            "seconds": v.seconds,
            "outcome": v.outcome,
            "notes": v.notes,
            "error": v.error.as_ref().map(|e| &e.text),
            "test": v.test,
        });
        out.push_str(&format!("{line}\n"));
    }
    let line = json!({
        "time": crate::format::iso_utc(run.end),
        "event": "run",
        "job": job,
        "vms": run.vms.len(),
        "failed": run.vms.iter().filter(|v| v.outcome == Outcome::Failed).count(),
        "bytes": run.bytes(),
        "seconds": run.end - run.start,
        "outcome": run.outcome,
        "error": run.error.as_ref().map(|e| &e.text),
    });
    out.push_str(&format!("{line}\n"));
    out
}

fn append_log(dir: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(backup::LOG_FILE))?
        .write_all(text.as_bytes())
}

// ---- a run ----------------------------------------------------------------------------

/// What the VMs of a run share.
struct Ctx {
    shared: Arc<Shared>,
    connection: ConnectionId,
    session: Session,
    cancel: Arc<CancelFlag>,
    job: Job,
    pool: Named,
    coordinator: Ref<Host>,
    progress: Progress,
}

impl Ctx {
    /// The session to clean up with: the connection may have been made
    /// again since the run began.
    fn cleaner(&self) -> Session {
        self.shared
            .session(self.connection)
            .unwrap_or_else(|| self.session.clone())
    }

    fn model(&self) -> Arc<ConnectionModel> {
        model(&self.shared, self.connection)
    }
}

/// The progress of the VMs, as one operation's.
struct Progress {
    shared: Arc<Shared>,
    op: OperationId,
    /// Per VM: its name, how far it is, whether it is running.
    rows: Mutex<Vec<(String, f64, bool)>>,
}

impl Progress {
    fn set(&self, index: usize, fraction: f64, running: bool) {
        let (current, done, count, sum) = {
            let mut rows = self.rows.lock().unwrap_or_else(PoisonError::into_inner);
            let row = &mut rows[index];
            let percent = |f: f64| (f * 100.0).floor() as u32;
            if percent(row.1) == percent(fraction) && row.2 == running {
                return;
            }
            (row.1, row.2) = (fraction, running);
            (
                rows.iter()
                    .filter(|r| r.2)
                    .map(|r| (r.0.clone(), percent(r.1).min(99)))
                    .collect::<Vec<_>>(),
                rows.iter().filter(|r| !r.2 && r.1 >= 1.0).count(),
                rows.len(),
                rows.iter().map(|r| r.1).sum::<f64>(),
            )
        };
        self.shared.update_operation(self.op, |o| {
            o.progress = Some((sum / count.max(1) as f64).min(1.0));
            o.step = Some(OperationStep::Backup(BackupStep::Vms {
                current,
                done,
                count,
            }));
        });
    }
}

async fn run_job(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    session: &Session,
    cancel: &Arc<CancelFlag>,
    job: &Job,
) -> Result<(), TaskOutcome> {
    tri!(
        job.check()
            .map_err(|e| client_error(errors::JOB, &[&e.to_string()]))
    );
    let paths = shared.store().paths().cloned();
    let config = paths.as_ref().map(|p| p.dir.as_path());
    // Held to the end of the run.
    let _lock = match config {
        Some(dir) => match take_job(dir, &job.name).await {
            Ok(Some(lock)) => Some(lock),
            Ok(None) => return Err(failed(errors::RUNNING, &[&job.name])),
            Err(e) => return Err(file_failure(&e)),
        },
        None => None,
    };
    let start = backup::now();
    save_state(config, |s| {
        let j = s.job.entry(job.name.clone()).or_default();
        j.first_seen.get_or_insert(start);
        j.last_start = Some(start);
    });
    let (vms, stopped) = match run_vms(shared, connection, op, session, cancel, job).await {
        Ok(vms) => (vms, None),
        Err(o) => (Vec::new(), Some(o)),
    };

    let outcome = outcome_of(&vms, stopped);
    let run = Run {
        start,
        end: backup::now(),
        outcome: match &outcome {
            Ok(()) => Outcome::Succeeded,
            Err(TaskOutcome::Failed(_)) => Outcome::Failed,
            Err(_) => Outcome::Cancelled,
        },
        error: match &outcome {
            // The VMs say why themselves.
            Err(TaskOutcome::Failed(e)) if vms.is_empty() => Some(failure_of(e)),
            _ => None,
        },
        vms,
    };
    if let Some(p) = &paths {
        record(p, &job.name, run);
    }
    outcome
}

fn outcome_of(vms: &[VmRun], stopped: Option<TaskOutcome>) -> Result<(), TaskOutcome> {
    if let Some(o) = stopped {
        return Err(o);
    }
    let report = |code: &str, bad: Vec<(&VmRun, &Failure)>| {
        let (vm, why) = bad.first()?;
        Some(failed(
            code,
            &[
                &bad.len().to_string(),
                &vms.len().to_string(),
                &vm.vm,
                &why.text,
            ],
        ))
    };
    let failures = vms
        .iter()
        .filter(|v| v.outcome == Outcome::Failed)
        .filter_map(|v| Some((v, v.error.as_ref()?)))
        .collect();
    if let Some(o) = report(errors::VMS_FAILED, failures) {
        return Err(o);
    }
    if vms.iter().any(|v| v.outcome == Outcome::Cancelled) {
        return Err(TaskOutcome::Cancelled);
    }
    let tests = vms
        .iter()
        .filter_map(|v| Some((v, v.test.as_ref()?.error.as_ref()?)))
        .collect();
    match report(errors::TESTS_FAILED, tests) {
        Some(o) => Err(o),
        None => Ok(()),
    }
}

fn failed_run(vm: String, uuid: String, e: &xapi::Error) -> VmRun {
    VmRun {
        vm,
        uuid,
        outcome: Outcome::Failed,
        kind: None,
        point: String::new(),
        bytes: 0,
        seconds: 0,
        notes: Vec::new(),
        error: Some(failure_of(e)),
        test: None,
    }
}

async fn run_vms(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    session: &Session,
    cancel: &Arc<CancelFlag>,
    job: &Job,
) -> Result<Vec<VmRun>, TaskOutcome> {
    // An unmounted share must not fill the disk below its mount point: the
    // folder is never made.
    if !Path::new(&job.destination).is_dir() {
        return Err(failed(errors::DESTINATION, &[&job.destination]));
    }
    let m = model(shared, connection);
    let Some((_, pool)) = m.pool() else {
        return Err(TaskOutcome::Failed(xapi::Error::Protocol(
            "not connected".into(),
        )));
    };
    let resolved = job.resolve(&m);
    let mut runs: Vec<VmRun> = resolved
        .problems
        .iter()
        .map(|(entry, problem)| {
            let e = match problem {
                VmProblem::NotFound => client_error(errors::VM_MISSING, &[entry]),
                VmProblem::Ambiguous(n) => {
                    client_error(errors::VM_AMBIGUOUS, &[entry, &n.to_string()])
                }
            };
            failed_run(entry.clone(), String::new(), &e)
        })
        .collect();
    if resolved.vms.is_empty() && runs.is_empty() {
        return Err(failed(errors::NO_VMS, &[]));
    }
    let name = |r: &Ref<Vm>| m.vms.get(r).map(|v| v.name_label.clone());
    let ctx = Arc::new(Ctx {
        shared: shared.clone(),
        connection,
        session: session.clone(),
        cancel: cancel.clone(),
        job: job.clone(),
        pool: Named {
            uuid: pool.uuid.clone(),
            name: crate::objects::pool_name(&m, pool),
        },
        coordinator: pool.master.clone(),
        progress: Progress {
            shared: shared.clone(),
            op,
            rows: Mutex::new(
                resolved
                    .vms
                    .iter()
                    .map(|r| (name(r).unwrap_or_default(), 0.0, false))
                    .collect(),
            ),
        },
    });
    let slots = Arc::new(tokio::sync::Semaphore::new(job.concurrency.max(1) as usize));
    let mut tasks = tokio::task::JoinSet::new();
    for (i, vm) in resolved.vms.iter().cloned().enumerate() {
        let (ctx, slots) = (ctx.clone(), slots.clone());
        tasks.spawn(async move {
            let _slot = slots.acquire_owned().await;
            ctx.progress.set(i, 0.0, true);
            let run = backup_vm(&ctx, i, &vm).await;
            ctx.progress.set(i, 1.0, false);
            (i, run)
        });
    }
    let mut done: Vec<Option<VmRun>> = resolved.vms.iter().map(|_| None).collect();
    while let Some(ended) = tasks.join_next().await {
        match ended {
            Ok((i, run)) => done[i] = Some(run),
            Err(e) => tracing::error!(error = %e, "a VM's backup ended abnormally"),
        }
    }
    for (i, run) in done.into_iter().enumerate() {
        runs.push(run.unwrap_or_else(|| {
            failed_run(
                name(&resolved.vms[i]).unwrap_or_default(),
                String::new(),
                &xapi::Error::Protocol("the backup ended abnormally".into()),
            )
        }));
    }

    if let Some(uuid) = &job.test_sr {
        test_all(&ctx, op, uuid, &mut runs).await;
    }
    Ok(runs)
}

/// The restore test of every point just made, one at a time.
async fn test_all(ctx: &Ctx, op: OperationId, sr: &str, runs: &mut [VmRun]) {
    let found = ctx
        .model()
        .srs
        .iter()
        .find(|(_, r)| r.uuid == sr)
        .map(|(r, _)| r.clone());
    for run in runs
        .iter_mut()
        .filter(|r| r.outcome == Outcome::Succeeded && !r.point.is_empty())
    {
        if ctx.cancel.is_set() {
            return;
        }
        let tested = match &found {
            None => Err(failed(errors::TEST_SR, &[sr])),
            Some(sr) => {
                let dir = vm_folder(ctx, &run.uuid).join(&run.point);
                test_point(
                    &ctx.shared,
                    ctx.connection,
                    op,
                    &ctx.session,
                    &ctx.cancel,
                    &dir,
                    sr,
                )
                .await
            }
        };
        run.test = test_run(&tested);
    }
}

fn vm_folder(ctx: &Ctx, vm_uuid: &str) -> PathBuf {
    Path::new(&ctx.job.destination)
        .join(&ctx.pool.uuid)
        .join(vm_uuid)
}

/// Backs up one VM.
async fn backup_vm(ctx: &Ctx, index: usize, vm: &Ref<Vm>) -> VmRun {
    let started = Instant::now();
    let m = ctx.model();
    let Some(record) = m.vms.get(vm).cloned() else {
        return failed_run(
            vm.to_string(),
            String::new(),
            &client_error("HANDLE_INVALID", &["VM", vm.as_str()]),
        );
    };
    let mut run = VmRun {
        vm: record.name_label.clone(),
        uuid: record.uuid.clone(),
        outcome: Outcome::Succeeded,
        kind: None,
        point: String::new(),
        bytes: 0,
        seconds: 0,
        notes: Vec::new(),
        error: None,
        test: None,
    };
    let folder = vm_folder(ctx, &record.uuid);
    let result = if ctx.cancel.is_set() {
        Err(TaskOutcome::Cancelled)
    } else {
        make_point(ctx, index, vm, &record, &m, &folder, &mut run).await
    };
    match result {
        Ok(()) => {}
        Err(TaskOutcome::Failed(e)) if !ctx.cancel.is_set() => {
            tracing::warn!(error = %e, "a VM's backup failed");
            run.outcome = Outcome::Failed;
            run.error = Some(failure_of(&e));
        }
        Err(_) => run.outcome = Outcome::Cancelled,
    }
    if run.outcome != Outcome::Succeeded {
        run.point.clear();
        run.bytes = 0;
        files::remove_if_empty(&folder);
    }
    run.seconds = started.elapsed().as_secs();
    run
}

/// A disk of the snapshot.
struct SnapshotDisk {
    /// The snapshot's disk.
    vdi: Ref<Vdi>,
    entry: DiskEntry,
    /// Bytes it takes in its SR.
    used: u64,
}

#[allow(clippy::too_many_arguments)]
async fn make_point(
    ctx: &Ctx,
    index: usize,
    vm: &Ref<Vm>,
    record: &xapi::VmRecord,
    m: &ConnectionModel,
    folder: &Path,
    run: &mut VmRun,
) -> Result<(), TaskOutcome> {
    let s = &ctx.session;
    std::fs::create_dir_all(folder).map_err(|e| file_failure(&e))?;
    files::sweep(folder, &ctx.job.name);
    let points: Vec<Point> = own_points(folder, &ctx.job.name);
    let mut plan = if ctx.job.mode == backup::Mode::Full {
        Plan::Full(None)
    } else {
        let last_ok = points
            .last()
            .is_some_and(|p| backup::chain_of(&p.dir).is_ok());
        backup::plan(&ctx.job, record, &points, last_ok, m)
    };
    let (_, address) = tri!(client(ctx));
    tracing::debug!(%address, "backing up a VM");

    // Points of one job stay in order, whatever the clock does.
    let after = points
        .last()
        .and_then(|p| p.manifest.as_ref().ok())
        .map_or(0, |m| m.created + 1);
    let created = backup::now().max(after);
    let snapshot = take_snapshot(ctx, vm, record).await?;
    let made = async {
        let disks = tri!(snapshot_disks(s, m, &snapshot).await);
        // A disk that is new, was resized or lost its base goes whole.
        if let Plan::Delta { bases, .. } = &plan
            && !disks.iter().any(|d| base_of(bases, &d.entry).is_some())
        {
            plan = Plan::Full((!disks.is_empty()).then_some(Note::BaseMismatch));
        }
        loop {
            let written = write_point(
                ctx, index, record, m, folder, &snapshot, &disks, &plan, created, run,
            )
            .await;
            match written {
                Err(TaskOutcome::Failed(e))
                    if matches!(plan, Plan::Delta { .. })
                        && no_deltas(&e)
                        && !ctx.cancel.is_set() =>
                {
                    tracing::info!(error = %e, "the server cannot make a delta; making a full");
                    plan = Plan::Full(Some(Note::NoDeltas));
                }
                other => return other,
            }
        }
    }
    .await;

    let keep = made.is_ok() && ctx.job.mode == backup::Mode::Incremental;
    let mut clean = true;
    if !keep {
        clean &= destroy_snapshot(ctx, &snapshot).await;
    }
    if made.is_ok() {
        // The base before this one, and any other left behind.
        let old: Vec<Ref<Vm>> = ctx
            .model()
            .vms
            .iter()
            .filter(|(r, v)| **r != snapshot && backup::marked_for(v, &ctx.job.name, &record.uuid))
            .map(|(r, _)| r.clone())
            .collect();
        for r in old {
            clean &= destroy_snapshot(ctx, &r).await;
        }
    }
    if !clean {
        run.notes.push(Note::SnapshotLeft);
    }
    made?;
    if record.vtpms.is_empty() || ctx.job.mode == backup::Mode::Full {
        // Nothing of it is missing.
    } else {
        run.notes.push(Note::VtpmEmpty);
    }
    if !apply_retention(folder, &ctx.job) {
        run.notes.push(Note::RetentionFailed);
    }
    Ok(())
}

/// The points `job` made in a VM's folder, oldest first.
fn own_points(folder: &Path, job: &str) -> Vec<Point> {
    backup::points_of(folder)
        .into_iter()
        .filter(|p| p.manifest.as_ref().is_ok_and(|m| m.job == job))
        .collect()
}

/// Removes what is beyond the job's `keep`. `false`: something stayed.
fn apply_retention(folder: &Path, job: &Job) -> bool {
    let points: Vec<(Point, bool)> = own_points(folder, &job.name)
        .into_iter()
        .map(|p| {
            let ok = backup::chain_of(&p.dir).is_ok();
            (p, ok)
        })
        .collect();
    let mut all = true;
    // Newest first: what is left of an interrupted removal is still a chain.
    for dir in backup::expired(&points, job.keep).iter().rev() {
        if let Err(e) = files::remove_point(dir, &job.name) {
            tracing::warn!(error = %e, "an old restore point could not be removed");
            all = false;
            break;
        }
    }
    all
}

fn client(ctx: &Ctx) -> xapi::Result<(xapi::http::HttpTransfer, String)> {
    crate::pool_run::transfer_client(
        &ctx.shared,
        ctx.connection,
        &ctx.coordinator,
        ctx.shared.options.transfer_timeout,
    )
}

/// The base for a delta of `disk`, by UUID.
fn base_of<'a>(bases: &'a [(String, String, u64)], disk: &DiskEntry) -> Option<&'a str> {
    bases
        .iter()
        .find(|(d, _, size)| *d == disk.uuid && *size == disk.size)
        .map(|(_, base, _)| base.as_str())
}

/// The server cannot tell the differences between two disks of this
/// storage, or no longer has the base.
fn no_deltas(e: &xapi::Error) -> bool {
    match e {
        xapi::Error::Api { code, params } if code == "HANDLE_INVALID" => params
            .first()
            .is_some_and(|c| c.eq_ignore_ascii_case("vdi")),
        xapi::Error::Api { code, params } => {
            !code.starts_with("XENADMIN_")
                && params.iter().any(|p| {
                    let p = p.to_lowercase();
                    p.contains("vhd") || p.contains("compute differences")
                })
        }
        _ => false,
    }
}

/// `VM.snapshot`, marked as this job's at once.
async fn take_snapshot(
    ctx: &Ctx,
    vm: &Ref<Vm>,
    record: &xapi::VmRecord,
) -> Result<Ref<Vm>, TaskOutcome> {
    let s = &ctx.session;
    let name = format!("Backup of {} ({})", record.name_label, ctx.job.name);
    let task = tri!(xapi::vm::async_snapshot(s, vm, &name, None).await);
    let (outcome, result) = follow(&ctx.shared, s, &task, Some(&ctx.cancel)).await;
    match outcome {
        TaskOutcome::Succeeded => {}
        other => return Err(other),
    }
    let snapshot = Ref::<Vm>::new(result);
    if snapshot.is_null() || snapshot.as_str().is_empty() {
        return Err(TaskOutcome::Failed(xapi::Error::Protocol(
            "the server did not name the snapshot".into(),
        )));
    }
    let marked = async {
        xapi::vm::add_to_other_config(s, &snapshot, MARK_JOB, &ctx.job.name).await?;
        xapi::vm::add_to_other_config(s, &snapshot, MARK_VM, &record.uuid).await
    }
    .await;
    if let Err(e) = marked {
        destroy_snapshot(ctx, &snapshot).await;
        return Err(TaskOutcome::Failed(e));
    }
    Ok(snapshot)
}

/// The snapshot's disks, described as the VM's.
async fn snapshot_disks(
    s: &Session,
    m: &ConnectionModel,
    snapshot: &Ref<Vm>,
) -> xapi::Result<Vec<SnapshotDisk>> {
    let mut out = Vec::new();
    for vbd in xapi::vm::get_vbds(s, snapshot).await? {
        let b = xapi::vbd::get_record(s, &vbd).await?;
        if b.r#type == xapi::VbdType::Cd || b.vdi.is_null() {
            continue;
        }
        let d = xapi::vdi::get_record(s, &b.vdi).await?;
        let sr = match m.srs.get(&d.sr) {
            Some(sr) => Named {
                uuid: sr.uuid.clone(),
                name: sr.name_label.clone(),
            },
            None => Named::default(),
        };
        // The VM's disk names the files, whatever the snapshot's is.
        let own = m.vdis.get(&d.snapshot_of).map(|o| o.uuid.clone());
        out.push(SnapshotDisk {
            entry: DiskEntry {
                uuid: own.unwrap_or_else(|| d.uuid.clone()),
                name: d.name_label.clone(),
                description: d.name_description.clone(),
                size: d.virtual_size.max(0) as u64,
                sr,
                device: b.userdevice.clone(),
                bootable: b.bootable,
                read_only: b.mode == xapi::VbdMode::Ro,
                file: None,
                delta: false,
                vhd_size: 0,
                snapshot: d.uuid.clone(),
            },
            used: d
                .physical_utilisation
                .clamp(1 << 20, d.virtual_size.max(1 << 20)) as u64,
            vdi: b.vdi,
        });
    }
    out.sort_by(|a, b| crate::objects::natural_cmp(&a.entry.device, &b.entry.device));
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
async fn write_point(
    ctx: &Ctx,
    index: usize,
    record: &xapi::VmRecord,
    m: &ConnectionModel,
    folder: &Path,
    snapshot: &Ref<Vm>,
    disks: &[SnapshotDisk],
    plan: &Plan,
    created: i64,
    run: &mut VmRun,
) -> Result<(), TaskOutcome> {
    let s = &ctx.session;
    let kind = match plan {
        Plan::Full(_) => PointKind::Full,
        Plan::Delta { .. } => PointKind::Delta,
    };
    // Two points of one second (another job's) take the next free one.
    let mut created = created;
    let (point, tmp) = loop {
        let name = backup::point_name(created, kind);
        if !folder.join(&name).exists() {
            match files::begin(folder, &name, &ctx.job.name) {
                Ok(tmp) => break (name, tmp),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(file_failure(&e)),
            }
        }
        created += 1;
    };
    let result = async {
        // A run that dies here leaves a snapshot of a point that never was.
        let marked = async {
            xapi::vm::remove_from_other_config(s, snapshot, MARK_POINT).await?;
            xapi::vm::add_to_other_config(s, snapshot, MARK_POINT, &point).await
        };
        tri!(marked.await);
        let mut manifest = Manifest {
            format: MANIFEST_FORMAT,
            app: env!("CARGO_PKG_VERSION").to_owned(),
            job: ctx.job.name.clone(),
            kind,
            created,
            pool: ctx.pool.clone(),
            vm: Named {
                uuid: record.uuid.clone(),
                name: record.name_label.clone(),
            },
            chain: match plan {
                Plan::Full(_) => point.clone(),
                Plan::Delta { chain, .. } => chain.clone(),
            },
            parent: match plan {
                Plan::Full(_) => None,
                Plan::Delta { parent, .. } => Some(parent.clone()),
            },
            xva: None,
            files: Vec::new(),
            disks: disks.iter().map(|d| d.entry.clone()).collect(),
            nics: nics(m, record),
            cds: cds(m, record),
            vtpm: !record.vtpms.is_empty(),
            agent: has_agent(m, record),
            config: backup::portable_config(record),
        };
        if ctx.job.mode == backup::Mode::Full {
            write_xva(ctx, index, snapshot, disks, &tmp, &mut manifest).await?;
        } else {
            write_vhds(ctx, index, disks, plan, &tmp, &mut manifest).await?;
            let mut described = crate::ovf_run::describe_vm(m, record, ctx.job.compress);
            for d in &mut described.disks {
                d.file_size = manifest
                    .files
                    .iter()
                    .find(|f| f.name == d.file)
                    .map(|f| f.size);
            }
            let xml = crate::ovf::export_descriptor(&record.name_label, &[described], &[]);
            let entry =
                files::write_small(&tmp, "vm.ovf", xml.as_bytes()).map_err(|e| file_failure(&e))?;
            manifest.files.push(entry);
        }
        if ctx.cancel.is_set() {
            return Err(TaskOutcome::Cancelled);
        }
        let text = tri!(
            serde_json::to_string_pretty(&manifest)
                .map_err(|e| client_error(errors::FILE, &[&e.to_string()]))
        );
        files::write_small(&tmp, MANIFEST_FILE, text.as_bytes()).map_err(|e| file_failure(&e))?;
        files::complete(&tmp, &folder.join(&point)).map_err(|e| file_failure(&e))?;
        Ok(manifest.size())
    }
    .await;
    match result {
        Ok(bytes) => {
            let latest = serde_json::json!({ "point": point }).to_string();
            if let Err(e) = backup::write_whole(&folder.join(LATEST_FILE), latest.as_bytes()) {
                tracing::warn!(error = %e, "latest.json could not be written");
            }
            run.kind = Some(kind);
            run.point = point;
            run.bytes = bytes;
            if let Plan::Full(Some(note)) = plan {
                run.notes.push(*note);
            }
            Ok(())
        }
        Err(o) => {
            if let Err(e) = std::fs::remove_dir_all(&tmp) {
                tracing::warn!(error = %e, "an unfinished restore point could not be removed");
            }
            Err(o)
        }
    }
}

fn nics(m: &ConnectionModel, vm: &xapi::VmRecord) -> Vec<NicEntry> {
    let mut out: Vec<NicEntry> = vm
        .vifs
        .iter()
        .filter_map(|v| m.vifs.get(v))
        .map(|v| NicEntry {
            device: v.device.clone(),
            mac: v.mac.clone(),
            mtu: v.mtu,
            network: m
                .networks
                .get(&v.network)
                .map(|n| Named {
                    uuid: n.uuid.clone(),
                    name: n.name_label.clone(),
                })
                .unwrap_or_default(),
        })
        .collect();
    out.sort_by(|a, b| crate::objects::natural_cmp(&a.device, &b.device));
    out
}

fn cds(m: &ConnectionModel, vm: &xapi::VmRecord) -> Vec<String> {
    vm.vbds
        .iter()
        .filter_map(|b| m.vbds.get(b))
        .filter(|b| b.r#type == xapi::VbdType::Cd)
        .map(|b| b.userdevice.clone())
        .collect()
}

/// The guest agent has reported since the VM started.
fn has_agent(m: &ConnectionModel, vm: &xapi::VmRecord) -> bool {
    m.get(&vm.guest_metrics)
        .is_some_and(|g| !g.os_version.is_empty())
}

async fn write_xva(
    ctx: &Ctx,
    index: usize,
    snapshot: &Ref<Vm>,
    disks: &[SnapshotDisk],
    tmp: &Path,
    manifest: &mut Manifest,
) -> Result<(), TaskOutcome> {
    let s = &ctx.session;
    tri!(xapi::vm::set_is_a_template(s, snapshot, false).await);
    let uuid = tri!(xapi::vm::get_uuid(s, snapshot).await);
    let name = if ctx.job.compress {
        "vm.xva.gz"
    } else {
        "vm.xva"
    };
    let expected = disks.iter().map(|d| d.used).sum::<u64>().max(1);
    let written = fetch(
        ctx,
        &Fetch {
            path: "export",
            task: "export",
            what: &manifest.vm.name.clone(),
            params: &[("uuid", &uuid)],
            to: tmp.join(name),
            content: Content::Xva,
        },
        &|bytes| {
            let f = (bytes as f64 / expected as f64).min(0.99);
            ctx.progress.set(index, f, true);
        },
    )
    .await?;
    manifest.xva = Some(name.to_owned());
    manifest.files.push(written.file);
    Ok(())
}

async fn write_vhds(
    ctx: &Ctx,
    index: usize,
    disks: &[SnapshotDisk],
    plan: &Plan,
    tmp: &Path,
    manifest: &mut Manifest,
) -> Result<(), TaskOutcome> {
    let total = disks.iter().map(|d| d.used).sum::<u64>().max(1) as f64;
    let mut before = 0u64;
    for (d, entry) in disks.iter().zip(&mut manifest.disks) {
        let base = match plan {
            Plan::Delta { bases, .. } => base_of(bases, &d.entry),
            Plan::Full(_) => None,
        };
        let name = format!(
            "{}.vhd{}",
            entry.uuid,
            if ctx.job.compress { ".gz" } else { "" }
        );
        let vdi = tri!(xapi::vdi::get_uuid(&ctx.session, &d.vdi).await);
        let mut params = vec![("vdi", vdi.as_str()), ("format", "vhd")];
        if let Some(base) = base {
            params.push(("base", base));
        }
        let what = if entry.name.is_empty() {
            entry.uuid.clone()
        } else {
            entry.name.clone()
        };
        let written = fetch(
            ctx,
            &Fetch {
                path: "export_raw_vdi",
                task: "export_raw_vdi_task",
                what: &what,
                params: &params,
                to: tmp.join(&name),
                content: Content::Vhd,
            },
            &|bytes| {
                let f = (before + bytes.min(d.used)) as f64 / total;
                ctx.progress.set(index, f.min(0.99), true);
            },
        )
        .await?;
        before += d.used;
        entry.file = Some(name);
        entry.delta = base.is_some();
        entry.vhd_size = written.received;
        manifest.files.push(written.file);
    }
    Ok(())
}

/// A download into a point.
struct Fetch<'a> {
    /// The server's handler.
    path: &'a str,
    /// The task's name.
    task: &'a str,
    /// What the user calls it.
    what: &'a str,
    params: &'a [(&'a str, &'a str)],
    to: PathBuf,
    content: Content,
}

async fn fetch(
    ctx: &Ctx,
    f: &Fetch<'_>,
    received: &(dyn Fn(u64) + Send + Sync),
) -> Result<Written, TaskOutcome> {
    let s = &ctx.session;
    let options = &ctx.shared.options;
    let (http, _) = tri!(client(ctx));
    let task = tri!(xapi::task::create(s, f.task, &format!("Backing up {}", f.what)).await);
    let session_ref = s.session_ref().as_str().to_owned();
    let mut params = vec![
        ("session_id", session_ref.as_str()),
        ("task_id", task.as_str()),
    ];
    params.extend_from_slice(f.params);
    let gzip = f.to.extension().is_some_and(|e| e == "gz");
    let writer = FileWriter::start(
        f.to.clone(),
        gzip,
        f.content,
        options.transfer_faults.disk_full_after,
    );
    let received: Result<(), TaskOutcome> = async {
        let lost = |e: xapi::Error| failed(errors::TRANSFER, &[f.what, &e.to_string()]);
        let mut download = tokio::select! {
            d = http.get(f.path, &params) => d.map_err(lost)?,
            () = ctx.cancel.wait() => return Err(TaskOutcome::Cancelled),
        };
        let mut bytes = 0u64;
        loop {
            let chunk = tokio::select! {
                c = download.chunk() => c.map_err(lost)?,
                () = ctx.cancel.wait() => return Err(TaskOutcome::Cancelled),
            };
            let Some(chunk) = chunk else { return Ok(()) };
            bytes += chunk.len() as u64;
            if !writer.feed(chunk).await {
                // The writer says why.
                return Ok(());
            }
            received(bytes);
        }
    }
    .await;
    let written = writer.finish(received.is_ok()).await;
    let whole = received.is_ok() && written.is_ok();
    let followed = end_task(&ctx.shared, s, &task, whole).await;
    if ctx.cancel.is_set() {
        return Err(TaskOutcome::Cancelled);
    }
    // The first cause wins: this side's disk, then what the server says,
    // then the link.
    let written = match written {
        Err(WriteError::File(e)) => return Err(file_failure(&e)),
        other => other,
    };
    match followed {
        TaskOutcome::Succeeded => {}
        TaskOutcome::Cancelled if whole => return Err(TaskOutcome::Cancelled),
        TaskOutcome::Cancelled => {}
        TaskOutcome::Failed(e) if e.is_api("VDI_IN_USE") => {
            return Err(failed(crate::xva_run::errors::EXPORT_VDI_IN_USE, &[]));
        }
        TaskOutcome::Failed(e) => return Err(TaskOutcome::Failed(e)),
    }
    received?;
    written.map_err(|e| {
        use crate::xva::XvaError;
        match e {
            WriteError::Xva(XvaError::BlockChecksum { .. }) => {
                failed(crate::xva_run::errors::EXPORT_BLOCK_CHECKSUM, &[])
            }
            WriteError::Xva(XvaError::HeaderChecksum | XvaError::Format(_)) => {
                failed(crate::xva_run::errors::EXPORT_HEADER_CHECKSUM, &[])
            }
            WriteError::Xva(XvaError::Truncated) | WriteError::Vhd | WriteError::Abandoned => {
                failed(errors::INCOMPLETE, &[f.what])
            }
            WriteError::File(e) => file_failure(&e),
        }
    })
}

/// Follows a transfer's task to its end, cancelling it first when the
/// transfer broke and the server has not noticed.
pub(crate) async fn end_task(
    shared: &Shared,
    s: &Session,
    task: &Ref<Task>,
    whole: bool,
) -> TaskOutcome {
    if !whole
        && matches!(
            xapi::task::get_status(s, task).await,
            Ok(TaskStatusType::Pending)
        )
    {
        let _ = xapi::task::cancel(s, task).await;
    }
    follow(shared, s, task, None).await.0
}

/// Polls `task` to its end and destroys it, without touching the
/// operation: several VMs share it. `cancel` cancels the task.
async fn follow(
    shared: &Shared,
    s: &Session,
    task: &Ref<Task>,
    cancel: Option<&CancelFlag>,
) -> (TaskOutcome, String) {
    let mut asked = false;
    let mut result = String::new();
    let outcome = loop {
        tokio::time::sleep(shared.options.task_poll_interval).await;
        if !asked && cancel.is_some_and(CancelFlag::is_set) {
            asked = true;
            let _ = xapi::task::cancel(s, task).await;
        }
        let record = match xapi::task::get_record(s, task).await {
            Ok(r) => r,
            Err(e) if e.is_api("HANDLE_INVALID") => break TaskOutcome::Succeeded,
            Err(e) => break TaskOutcome::Failed(e),
        };
        match record.status {
            TaskStatusType::Pending | TaskStatusType::Cancelling => {}
            TaskStatusType::Success => {
                result = task_result_value(&record.result);
                break TaskOutcome::Succeeded;
            }
            TaskStatusType::Cancelled => break TaskOutcome::Cancelled,
            TaskStatusType::Failure => {
                let e = task_error(record.error_info);
                break if e.is_api(xapi::error::codes::TASK_CANCELLED) {
                    TaskOutcome::Cancelled
                } else {
                    TaskOutcome::Failed(e)
                };
            }
            TaskStatusType::Unknown(status) => {
                break TaskOutcome::Failed(xapi::Error::Protocol(format!(
                    "unknown task status {status}"
                )));
            }
        }
    };
    let _ = xapi::task::destroy(s, task).await;
    (outcome, result)
}

/// Destroys a snapshot a job made, with its disks. `false`: something
/// stayed.
async fn destroy_snapshot(ctx: &Ctx, snapshot: &Ref<Vm>) -> bool {
    let s = ctx.cleaner();
    match destroy_with_disks(&ctx.shared, &s, snapshot).await {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(error = %e, "a backup's snapshot could not be destroyed");
            false
        }
    }
}

/// Destroys a VM or snapshot this module made, with its disks (its CDs
/// aside).
async fn destroy_with_disks(shared: &Shared, s: &Session, vm: &Ref<Vm>) -> xapi::Result<()> {
    let record = match xapi::vm::get_record(s, vm).await {
        Ok(r) => r,
        Err(e) if e.is_api("HANDLE_INVALID") => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut disks = Vec::new();
    for vbd in &record.vbds {
        let b = xapi::vbd::get_record(s, vbd).await?;
        if b.r#type != xapi::VbdType::Cd && !b.vdi.is_null() {
            disks.push(b.vdi);
        }
    }
    if !record.suspend_vdi.is_null() {
        disks.push(record.suspend_vdi.clone());
    }
    if record.power_state != VmPowerState::Halted {
        xapi::vm::hard_shutdown(s, vm).await?;
    }
    retry(shared, || xapi::vm::destroy(s, vm)).await?;
    let mut first = Ok(());
    for vdi in &disks {
        let gone = retry(shared, || xapi::vdi::destroy(s, vdi)).await;
        if first.is_ok() {
            first = gone;
        }
    }
    first
}

/// An object may still be busy with a transfer just cut.
async fn retry<F>(shared: &Shared, mut destroy: impl FnMut() -> F) -> xapi::Result<()>
where
    F: Future<Output = xapi::Result<()>>,
{
    let mut tries = 0;
    loop {
        match destroy().await {
            Err(e) if e.is_api("HANDLE_INVALID") => return Ok(()),
            Err(e @ xapi::Error::Api { .. }) if tries < 10 => {
                tracing::debug!(error = %e, "not destroyed yet");
                tries += 1;
                tokio::time::sleep(shared.options.task_poll_interval).await;
            }
            other => return other,
        }
    }
}

// ---- restoring ------------------------------------------------------------------------

/// A name no VM has yet: `name`, or the first free `name (n)`.
fn free_name(m: &ConnectionModel, name: &str) -> String {
    let taken = |n: &str| m.vms.values().any(|v| v.name_label == n);
    if !taken(name) {
        return name.to_owned();
    }
    (1..)
        .map(|i| format!("{name} ({i})"))
        .find(|n| !taken(n))
        .expect("a free name")
}

/// Restores a point as a new VM, halted.
async fn restore(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    s: &Session,
    cancel: &Arc<CancelFlag>,
    spec: &RestoreSpec,
) -> Result<Ref<Vm>, TaskOutcome> {
    let chain = tri!(backup::chain_of(&spec.point).map_err(|e| point_error(&e)));
    let target = chain.last().expect("the point itself");
    let manifest = target.manifest.clone().expect("a chain's manifests");
    if spec.verify {
        verify_chain(shared, op, cancel, &spec.point).await?;
    }
    let made = if let Some(xva) = &manifest.xva {
        restore_xva(
            shared,
            connection,
            op,
            s,
            cancel,
            spec,
            &manifest,
            &target.dir.join(xva),
        )
        .await
    } else {
        restore_vhds(shared, connection, op, s, cancel, spec, &manifest, &chain).await
    };
    match made {
        Ok(vm) => {
            shared.update_operation(op, |o| {
                o.created = Some(vm.clone());
                o.progress = Some(1.0);
            });
            Ok(vm)
        }
        Err(o) => {
            shared.update_operation(op, |o| o.created = None);
            Err(if cancel.is_set() {
                TaskOutcome::Cancelled
            } else {
                o
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn restore_xva(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    s: &Session,
    cancel: &Arc<CancelFlag>,
    spec: &RestoreSpec,
    manifest: &Manifest,
    file: &Path,
) -> Result<Ref<Vm>, TaskOutcome> {
    let Some((_, sr)) = spec.srs.first() else {
        return Err(failed(errors::NO_SR, &[&manifest.vm.name]));
    };
    // The import's wizard ends before it begins: no interface of the XVA is
    // kept, the wanted ones are made below.
    let (tx, rx) = tokio::sync::oneshot::channel();
    let _ = tx.send(Some(ImportFinish {
        start: false,
        vifs: Some(Vec::new()),
    }));
    crate::xva_run::import(
        shared,
        connection,
        op,
        s,
        cancel,
        rx,
        &file.to_string_lossy(),
        sr,
        spec.affinity.as_ref(),
    )
    .await?;
    let vm = shared
        .state()
        .operation(op)
        .and_then(|o| o.created.clone())
        .ok_or_else(|| {
            TaskOutcome::Failed(xapi::Error::Protocol(
                "the server did not name the restored VM".into(),
            ))
        })?;
    let result = async {
        // It carries the snapshot's name, marks and kind.
        let m = model(shared, connection);
        let name = free_name(&m, &manifest.vm.name);
        xapi::vm::set_name_label(s, &vm, &name).await?;
        xapi::vm::set_name_description(s, &vm, &manifest.config.name_description).await?;
        if xapi::vm::get_is_a_template(s, &vm).await? {
            xapi::vm::set_is_a_template(s, &vm, false).await?;
        }
        for key in [MARK_JOB, MARK_VM, MARK_POINT] {
            xapi::vm::remove_from_other_config(s, &vm, key).await?;
        }
        make_vifs(shared, connection, s, &vm, spec, manifest).await
    }
    .await;
    if let Err(e) = result {
        undo(shared, op, s, Some(&vm), &[]).await;
        return Err(TaskOutcome::Failed(e));
    }
    if cancel.is_set() {
        undo(shared, op, s, Some(&vm), &[]).await;
        return Err(TaskOutcome::Cancelled);
    }
    Ok(vm)
}

/// Destroys what a restore or an import made.
pub(crate) async fn undo(
    shared: &Shared,
    op: OperationId,
    s: &Session,
    vm: Option<&Ref<Vm>>,
    disks: &[Ref<Vdi>],
) {
    if vm.is_none() && disks.is_empty() {
        return;
    }
    step(shared, op, OperationStep::RemovingImported);
    if let Some(vm) = vm
        && let Err(e) = destroy_with_disks(shared, s, vm).await
    {
        tracing::warn!(error = %e, "a half-made VM could not be destroyed");
    }
    for vdi in disks {
        if let Err(e) = retry(shared, || xapi::vdi::destroy(s, vdi)).await {
            tracing::warn!(error = %e, "a half-made disk could not be destroyed");
        }
    }
}

async fn make_vifs(
    shared: &Shared,
    connection: ConnectionId,
    s: &Session,
    vm: &Ref<Vm>,
    spec: &RestoreSpec,
    manifest: &Manifest,
) -> xapi::Result<()> {
    let m = model(shared, connection);
    for nic in &manifest.nics {
        let Some((_, network)) = spec.networks.iter().find(|(d, _)| *d == nic.device) else {
            continue;
        };
        let mtu = m.networks.get(network).map_or(1500, |n| n.mtu);
        let mac = if spec.keep_macs { nic.mac.as_str() } else { "" };
        let record = crate::provision_run::vif_record(vm, network, nic.device.clone(), mac, mtu);
        xapi::vif::create(s, &record).await?;
    }
    Ok(())
}

/// The BIOS strings `VM.set_bios_strings` takes; the others are the
/// server's own.
fn settable_bios(strings: &HashMap<String, String>) -> HashMap<String, String> {
    const KEYS: [&str; 12] = [
        "bios-vendor",
        "bios-version",
        "system-manufacturer",
        "system-product-name",
        "system-version",
        "system-serial-number",
        "enclosure-asset-tag",
        "baseboard-manufacturer",
        "baseboard-product-name",
        "baseboard-version",
        "baseboard-serial-number",
        "baseboard-asset-tag",
    ];
    strings
        .iter()
        .filter(|(k, _)| KEYS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// XAPI refuses a record with an empty enum; the server the backup was
/// taken from may not have had all of them.
fn fill_enums(r: &mut xapi::VmRecord) {
    use xapi::{DomainType, OnCrashBehaviour, OnNormalExit, OnSoftrebootBehavior};
    if r.actions_after_softreboot == OnSoftrebootBehavior::default() {
        r.actions_after_softreboot = OnSoftrebootBehavior::SoftReboot;
    }
    if r.actions_after_shutdown == OnNormalExit::default() {
        r.actions_after_shutdown = OnNormalExit::Destroy;
    }
    if r.actions_after_reboot == OnNormalExit::default() {
        r.actions_after_reboot = OnNormalExit::Restart;
    }
    if r.actions_after_crash == OnCrashBehaviour::default() {
        r.actions_after_crash = OnCrashBehaviour::Restart;
    }
    if r.domain_type == DomainType::default() {
        r.domain_type = if r.hvm_boot_policy.is_empty() {
            DomainType::Pv
        } else {
            DomainType::Hvm
        };
    }
}

/// A fresh VM generation id: the guest must learn that it went back in
/// time.
fn fresh_generation_id() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    if ring::rand::SystemRandom::new().fill(&mut b).is_err() {
        return String::new();
    }
    let half = |o: usize| i64::from_le_bytes(b[o..o + 8].try_into().expect("8 bytes"));
    format!("{}:{}", half(0), half(8))
}

#[allow(clippy::too_many_arguments)]
async fn restore_vhds(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    s: &Session,
    cancel: &Arc<CancelFlag>,
    spec: &RestoreSpec,
    manifest: &Manifest,
    chain: &[Point],
) -> Result<Ref<Vm>, TaskOutcome> {
    // Everything that can be wrong with the choices, before anything is made.
    let mut plan = Vec::new();
    for d in &manifest.disks {
        let parts = tri!(backup::disk_files(chain, &d.uuid).map_err(|e| point_error(&e)));
        let Some((_, sr)) = spec.srs.iter().find(|(u, _)| *u == d.uuid) else {
            return Err(failed(errors::NO_SR, &[&d.name]));
        };
        plan.push((d, sr, parts));
    }
    let name = free_name(&model(shared, connection), &manifest.vm.name);
    step(shared, op, OperationStep::CreatingVm { vm: name.clone() });
    let mut record = xapi::VmRecord {
        name_label: name,
        affinity: spec.affinity.clone().unwrap_or_else(Ref::null),
        power_state: VmPowerState::Halted,
        snapshot_time: xapi::DateTime("19700101T00:00:00Z".to_owned()),
        ..manifest.config.clone()
    };
    fill_enums(&mut record);
    if !record.generation_id.is_empty() {
        record.generation_id = fresh_generation_id();
    }
    // Hidden until it is whole.
    record
        .other_config
        .insert("HideFromXenCenter".to_owned(), "true".to_owned());
    let vm = tri!(xapi::vm::create(s, &record).await);
    let mut loose: Vec<Ref<Vdi>> = Vec::new();
    let result = async {
        shared.update_operation(op, |o| o.created = Some(vm.clone()));
        let bios = settable_bios(&manifest.config.bios_strings);
        if !bios.is_empty()
            && let Err(e) = xapi::vm::set_bios_strings(s, &vm, &bios).await
        {
            tracing::warn!(error = %e, "the BIOS strings could not be restored");
        }
        let total: u64 = plan
            .iter()
            .flat_map(|(_, _, parts)| parts)
            .map(|(_, d)| d.vhd_size.max(1))
            .sum();
        let count = plan.iter().map(|(_, _, parts)| parts.len()).sum();
        let (mut done, mut n) = (0u64, 0);
        for (disk, sr, parts) in &plan {
            if cancel.is_set() {
                return Err(TaskOutcome::Cancelled);
            }
            let vdi = tri!(xapi::vdi::create(s, &vdi_record(disk, sr)).await);
            loose.push(vdi.clone());
            for (path, part) in parts {
                n += 1;
                let from = done as f64 / total.max(1) as f64;
                done += part.vhd_size.max(1);
                let to = done as f64 / total.max(1) as f64;
                let up = Upload {
                    vdi: &vdi,
                    sr,
                    path,
                    length: part.vhd_size,
                    sha256: hash_of(chain, path),
                    index: n,
                    count,
                    from,
                    to,
                };
                upload(shared, connection, op, s, cancel, &up).await?;
            }
            let vbd = xapi::VbdRecord {
                vm: vm.clone(),
                vdi: vdi.clone(),
                userdevice: disk.device.clone(),
                bootable: disk.bootable,
                mode: if disk.read_only {
                    xapi::VbdMode::Ro
                } else {
                    xapi::VbdMode::Rw
                },
                r#type: xapi::VbdType::Disk,
                unpluggable: true,
                empty: false,
                other_config: HashMap::from([("owner".to_owned(), "true".to_owned())]),
                ..Default::default()
            };
            tri!(xapi::vbd::create(s, &vbd).await);
            // The VM's from here on.
            loose.pop();
        }
        for device in &manifest.cds {
            tri!(xapi::vbd::create(s, &crate::ovf_run::cd_record(&vm, device)).await);
        }
        tri!(make_vifs(shared, connection, s, &vm, spec, manifest).await);
        if manifest.vtpm {
            // Its contents are not in the backup: an empty one.
            tri!(xapi::vtpm::create(s, &vm, false).await);
        }
        tri!(xapi::vm::remove_from_other_config(s, &vm, "HideFromXenCenter").await);
        if cancel.is_set() {
            return Err(TaskOutcome::Cancelled);
        }
        Ok(())
    }
    .await;
    match result {
        Ok(()) => Ok(vm),
        Err(o) => {
            undo(shared, op, s, Some(&vm), &loose).await;
            Err(o)
        }
    }
}

fn vdi_record(disk: &DiskEntry, sr: &Ref<Sr>) -> xapi::VdiRecord {
    xapi::VdiRecord {
        name_label: disk.name.clone(),
        name_description: disk.description.clone(),
        sr: sr.clone(),
        virtual_size: disk.size as i64,
        r#type: xapi::VdiType::User,
        managed: true,
        on_boot: xapi::OnBoot::Persist,
        snapshot_time: xapi::DateTime("19700101T00:00:00Z".to_owned()),
        ..Default::default()
    }
}

/// The hash the manifests give for the file at `path`.
fn hash_of(chain: &[Point], path: &Path) -> String {
    chain
        .iter()
        .filter(|p| path.parent() == Some(p.dir.as_path()))
        .filter_map(|p| p.manifest.as_ref().ok())
        .flat_map(|m| &m.files)
        .find(|f| path.file_name().is_some_and(|n| n == f.name.as_str()))
        .map(|f| f.sha256.clone())
        .unwrap_or_default()
}

struct Upload<'a> {
    vdi: &'a Ref<Vdi>,
    sr: &'a Ref<Sr>,
    path: &'a Path,
    length: u64,
    sha256: String,
    index: usize,
    count: usize,
    from: f64,
    to: f64,
}

/// One VHD of a chain into its disk.
async fn upload(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    s: &Session,
    cancel: &Arc<CancelFlag>,
    up: &Upload<'_>,
) -> Result<(), TaskOutcome> {
    let m = model(shared, connection);
    // The server that has the storage, else the coordinator.
    let host = m
        .srs
        .get(up.sr)
        .and_then(|r| crate::objects::sr_home(&m, r))
        .cloned()
        .or_else(|| m.pool().map(|(_, p)| p.master.clone()))
        .unwrap_or_default();
    let (http, _) = tri!(crate::pool_run::transfer_client(
        shared,
        connection,
        &host,
        shared.options.transfer_timeout,
    ));
    let label = {
        let part = |p: Option<&std::ffi::OsStr>| {
            p.map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        format!(
            "{}/{}",
            part(up.path.parent().and_then(Path::file_name)),
            part(up.path.file_name())
        )
    };
    step(
        shared,
        op,
        OperationStep::ImportingDisk {
            file: label.clone(),
            index: up.index,
            count: up.count,
        },
    );
    let uuid = tri!(xapi::vdi::get_uuid(s, up.vdi).await);
    let task = tri!(
        xapi::task::create(
            s,
            "import_raw_vdi_task",
            &format!("Restoring {label} to VDI {uuid}"),
        )
        .await
    );
    let (reader, verdict) = files::read_expanded(
        up.path.to_owned(),
        up.sha256.clone(),
        shared.options.transfer_faults.short_read_after,
    );
    let sent: files::Sent = {
        let shared = shared.clone();
        let (from, to, length) = (up.from, up.to, up.length.max(1) as f64);
        Arc::new(move |bytes| {
            let f = (bytes as f64 / length).min(1.0);
            shared.update_operation(op, |o| o.progress = Some(from + (to - from) * f));
        })
    };
    let cancelled = {
        let cancel = cancel.clone();
        Arc::new(move || cancel.is_set()) as Arc<dyn Fn() -> bool + Send + Sync>
    };
    let session_ref = s.session_ref().as_str().to_owned();
    let params = [
        ("session_id", session_ref.as_str()),
        ("task_id", task.as_str()),
        ("vdi", uuid.as_str()),
        ("format", "vhd"),
    ];
    let buffer = shared.options.transfer_buffer.max(1);
    let uploaded = tokio::select! {
        r = http.put_reader("import_raw_vdi", &params, reader, up.length, buffer, sent, cancelled) => r,
        () = cancel.wait() => Err(xapi::Error::Cancelled),
    };
    let followed = end_task(shared, s, &task, uploaded.is_ok()).await;
    if cancel.is_set() {
        return Err(TaskOutcome::Cancelled);
    }
    let same = verdict
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())));
    match (uploaded, followed) {
        (Ok(()), TaskOutcome::Succeeded) => match same {
            Ok(true) => Ok(()),
            _ => Err(failed(errors::DAMAGED, &[&label])),
        },
        (Ok(()), other) => Err(other),
        // A file that ends early or does not unpack.
        (Err(xapi::Error::Io(e)), _) => Err(match same {
            Err(e) if e.kind() != std::io::ErrorKind::InvalidData => file_failure(&e),
            Err(_) | Ok(false) => failed(errors::DAMAGED, &[&label]),
            Ok(true) => failed(errors::FILE, &[&format!("{label}: {e}")]),
        }),
        (Err(_), TaskOutcome::Failed(server)) => Err(TaskOutcome::Failed(server)),
        (Err(e), _) => Err(failed(errors::TRANSFER, &[&label, &e.to_string()])),
    }
}

// ---- the restore test -----------------------------------------------------------------

/// Restores a point without a network, starts it, and destroys it. The
/// result tells whether a guest agent answered.
async fn test_point(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    s: &Session,
    cancel: &Arc<CancelFlag>,
    point: &Path,
    sr: &Ref<Sr>,
) -> Result<bool, TaskOutcome> {
    let manifest = tri!(Point::read(point).manifest.map_err(|e| point_error(&e)));
    let srs = if manifest.xva.is_some() {
        vec![(String::new(), sr.clone())]
    } else {
        manifest
            .disks
            .iter()
            .map(|d| (d.uuid.clone(), sr.clone()))
            .collect()
    };
    let spec = RestoreSpec {
        point: point.to_owned(),
        vm_name: manifest.vm.name.clone(),
        affinity: None,
        srs,
        networks: Vec::new(),
        keep_macs: false,
        verify: false,
        start: false,
    };
    let vm = restore(shared, connection, op, s, cancel, &spec).await?;
    let name = manifest.vm.name.clone();
    let testing = |waiting| {
        OperationStep::Backup(BackupStep::Testing {
            vm: name.clone(),
            waiting_for_agent: waiting,
        })
    };
    let result = async {
        step(shared, op, testing(false));
        let started = run_task(
            shared,
            op,
            s,
            xapi::vm::async_start(s, &vm, false, false),
            Span(1.0, 1.0),
            false,
        )
        .await;
        if !matches!(started, TaskOutcome::Succeeded) {
            return Err(started);
        }
        if !manifest.agent {
            return Ok(false);
        }
        step(shared, op, testing(true));
        let until = Instant::now() + shared.options.backup_agent_timeout;
        loop {
            if cancel.is_set() {
                return Err(TaskOutcome::Cancelled);
            }
            let r = tri!(xapi::vm::get_record(s, &vm).await);
            if r.power_state != VmPowerState::Running {
                return Err(failed(
                    "VM_BAD_POWER_STATE",
                    &[vm.as_str(), "running", "halted"],
                ));
            }
            if !r.guest_metrics.is_null()
                && let Ok(g) = xapi::vm_guest_metrics::get_record(s, &r.guest_metrics).await
                && !g.os_version.is_empty()
            {
                return Ok(true);
            }
            if Instant::now() >= until {
                return Err(failed(errors::TEST_AGENT, &[]));
            }
            tokio::time::sleep(shared.options.task_poll_interval).await;
        }
    }
    .await;
    shared.update_operation(op, |o| o.created = None);
    let s = shared.session(connection).unwrap_or_else(|| s.clone());
    undo(shared, op, &s, Some(&vm), &[]).await;
    result
}
