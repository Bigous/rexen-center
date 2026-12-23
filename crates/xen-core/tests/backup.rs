//! Backup jobs on the mock, through the backend: full and incremental
//! runs, their layout, the snapshot kept as base, retention, restoring
//! (the disks hash to what was backed up), checking, the restore test, and
//! that whatever fails or is cancelled leaves no folder, no snapshot and
//! no half-restored VM.

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use xapi::{Ref, Sr};
use xapi_mock::MockServer;
use xen_core::backup::{
    self, Job, MARK_JOB, MARK_POINT, MARK_VM, Manifest, Mode, Note, Outcome, Point, PointKind,
    State, VmRun,
};
use xen_core::backup_files::Lock;
use xen_core::backup_run::{RestoreSpec, errors};
use xen_core::xva_run::TransferFaults;
use xen_core::{
    ActionRequest, BackendOptions, BackupStep, Command, ConfigPaths, ConnectionId,
    MemorySecretStore, Operation, OperationFailure, OperationStatus, OperationStep, Store,
};

const DB: &str = "0b0b0b0b-0000-4000-8000-000000000002";
const DB_VM: &str = "OpaqueRef:vm-db";
const DB_VDI: &str = "OpaqueRef:vdi-db-root";
const DB_VDI_UUID: &str = "vdi-db-root";
const WEB: &str = "0b0b0b0b-0000-4000-8000-000000000001";
const NFS: &str = "OpaqueRef:sr-nfs";
const NFS_UUID: &str = "5e000000-0000-4000-8000-000000000003";
const VLAN20: &str = "OpaqueRef:net-vlan20";

/// A mock, a backend with its files in a folder of its own, and a folder
/// for the backups.
struct Bench {
    h: common::Harness,
    server: MockServer,
    conn: ConnectionId,
    dir: PathBuf,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Bench {
    async fn new() -> Self {
        Self::with(TransferFaults::default()).await
    }

    async fn with(faults: TransferFaults) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("rexen-backups-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("to")).unwrap();
        let server = MockServer::start(false).await;
        server.set_task_timing(1, Duration::from_millis(5));
        server.set_xva_blocks(64 << 10, 6);
        let store = Store::open(
            ConfigPaths::at(dir.join("config")),
            Arc::new(MemorySecretStore::new()),
        );
        let h = common::spawn(BackendOptions {
            transfer_buffer: 16 << 10,
            transfer_faults: faults,
            task_poll_interval: Duration::from_millis(10),
            backup_agent_timeout: Duration::from_millis(600),
            ..common::fast_options(Arc::new(store))
        });
        h.connect(&server, xapi_mock::PASSWORD);
        let state = h
            .wait_conn("connected", |c| c.status.is_connected() && c.rbac.is_some())
            .await;
        let conn = common::first(&state).id;
        Self {
            h,
            server,
            conn,
            dir,
        }
    }

    fn to(&self) -> PathBuf {
        self.dir.join("to")
    }

    fn config(&self) -> PathBuf {
        self.dir.join("config")
    }

    fn job(&self, mode: Mode, vms: &[&str]) -> Job {
        Job {
            name: "nightly".into(),
            server: self.server.address(),
            vms: vms.iter().map(|v| (*v).to_owned()).collect(),
            mode,
            destination: self.to().display().to_string(),
            ..Job::default()
        }
    }

    fn start(&self, request: ActionRequest) -> u64 {
        let before = self.last();
        self.h.backend.send(Command::Action {
            connection: self.conn,
            request,
        });
        before
    }

    fn last(&self) -> u64 {
        let state = self.h.backend.state();
        state.operations.iter().map(|o| o.id).max().unwrap_or(0)
    }

    async fn op_when(
        &self,
        before: u64,
        what: &str,
        pred: impl Fn(&Operation) -> bool,
    ) -> Operation {
        let state = self
            .h
            .wait_for(what, |s| {
                s.operations
                    .iter()
                    .find(|o| o.id > before)
                    .is_some_and(|o| pred(o))
            })
            .await;
        (**state.operations.iter().find(|o| o.id > before).unwrap()).clone()
    }

    async fn ended(&self, before: u64) -> Operation {
        let op = self
            .op_when(before, "operation ended", |o| !o.is_running())
            .await;
        // The cache follows the server.
        tokio::time::sleep(Duration::from_millis(150)).await;
        op
    }

    async fn run(&self, request: ActionRequest) -> Operation {
        let before = self.start(request);
        self.ended(before).await
    }

    async fn back_up(&self, job: &Job) -> Operation {
        self.run(ActionRequest::RunBackup(Box::new(job.clone())))
            .await
    }

    /// Backs up and expects one VM's success.
    async fn point(&self, job: &Job) -> VmRun {
        ok(&self.back_up(job).await);
        let runs = self.runs(&job.name);
        let vms = &runs.last().unwrap().vms;
        assert_eq!(vms.len(), 1);
        vms[0].clone()
    }

    fn runs(&self, job: &str) -> Vec<backup::Run> {
        State::load(&self.config().join(backup::STATE_FILE))
            .job
            .get(job)
            .map(|j| j.runs.clone())
            .unwrap_or_default()
    }

    fn vm_folder(&self, uuid: &str) -> PathBuf {
        let pool = std::fs::read_dir(self.to())
            .unwrap()
            .next()
            .expect("a pool's folder")
            .unwrap();
        pool.path().join(uuid)
    }

    /// The snapshots marked by a job: (reference, point).
    fn kept(&self) -> Vec<(String, String)> {
        self.server
            .refs("vm")
            .into_iter()
            .filter_map(|r| {
                let oc = self.server.field("vm", &r, "other_config")?;
                oc.get(MARK_JOB)?;
                assert!(oc.get(MARK_VM).is_some());
                Some((r, oc.get(MARK_POINT)?.as_str()?.to_owned()))
            })
            .collect()
    }

    fn objects(&self) -> [BTreeSet<String>; 4] {
        ["vm", "vdi", "vbd", "vif"].map(|c| self.server.refs(c).into_iter().collect())
    }

    /// Nothing is left of a run: no folder, no snapshot, no task.
    fn nothing_left(&self, before: &[BTreeSet<String>; 4]) {
        assert_eq!(&self.objects(), before);
        let left: Vec<_> = std::fs::read_dir(self.to()).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
        assert!(self.server.tasks().is_empty(), "{:?}", self.server.tasks());
    }

    async fn restore(&self, spec: RestoreSpec) -> (Operation, Option<String>) {
        let op = self.run(ActionRequest::RestoreBackup(Box::new(spec))).await;
        let vm = op.created.as_ref().map(|r| r.as_str().to_owned());
        (op, vm)
    }

    /// The content digests of a VM's disks, by device.
    fn disks(&self, vm: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = refs(&self.server, "vm", vm, "VBDs")
            .iter()
            .filter(|b| field(&self.server, "vbd", b, "type") == "Disk")
            .map(|b| {
                let vdi = field(&self.server, "vbd", b, "VDI");
                (
                    field(&self.server, "vbd", b, "userdevice")
                        .as_str()
                        .unwrap()
                        .to_owned(),
                    self.server.vdi_content_digest(vdi.as_str().unwrap()),
                )
            })
            .collect();
        out.sort();
        out
    }
}

fn field(server: &MockServer, class: &str, r: &str, f: &str) -> Value {
    server.field(class, r, f).unwrap_or(Value::Null)
}

fn refs(server: &MockServer, class: &str, r: &str, f: &str) -> Vec<String> {
    field(server, class, r, f)
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn ok(op: &Operation) {
    assert!(
        matches!(op.status, OperationStatus::Succeeded),
        "{:?}: {:?}",
        op.kind,
        op.status
    );
}

fn failed_with(op: &Operation, code: &str) -> Vec<String> {
    match &op.status {
        OperationStatus::Failed(OperationFailure::Xapi(e)) => match &**e {
            xapi::Error::Api { code: c, params } if c == code => params.clone(),
            other => panic!("expected {code}, got {other:?}"),
        },
        other => panic!("expected failure {code}, got {other:?}"),
    }
}

fn cancelled(op: &Operation) {
    assert!(
        matches!(op.status, OperationStatus::Cancelled),
        "{:?}",
        op.status
    );
}

fn manifest(point: &Path) -> Manifest {
    Point::read(point).manifest.unwrap()
}

fn names(folder: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// Everything on the NFS storage and the VLAN network.
fn spec(point: &Path) -> RestoreSpec {
    let m = manifest(point);
    let sr = Ref::<Sr>::new(NFS);
    RestoreSpec {
        point: point.to_owned(),
        vm_name: m.vm.name.clone(),
        affinity: None,
        srs: if m.xva.is_some() {
            vec![(String::new(), sr)]
        } else {
            m.disks
                .iter()
                .map(|d| (d.uuid.clone(), sr.clone()))
                .collect()
        },
        networks: m
            .nics
            .iter()
            .map(|n| (n.device.clone(), Ref::new(VLAN20)))
            .collect(),
        keep_macs: false,
        verify: true,
        start: false,
    }
}

fn mac(server: &MockServer, vm: &str) -> Vec<String> {
    refs(server, "vm", vm, "VIFs")
        .iter()
        .map(|v| field(server, "vif", v, "MAC").as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_backup_is_laid_out_and_restored() {
    let b = Bench::new().await;
    let before = b.objects();
    for compress in [true, false] {
        // A running VM with two disks.
        let job = Job {
            compress,
            name: format!("full {compress}"),
            ..b.job(Mode::Full, &[WEB])
        };
        let run = b.point(&job).await;
        assert_eq!(run.kind, Some(PointKind::Full));
        assert!(run.notes.is_empty(), "{:?}", run.notes);
        // The snapshot is gone.
        assert_eq!(b.objects(), before);
        assert!(b.server.tasks().is_empty());
        let folder = b.vm_folder(WEB);
        let point = folder.join(&run.point);
        let xva = if compress { "vm.xva.gz" } else { "vm.xva" };
        assert_eq!(names(&point), ["manifest.json", xva]);
        assert!(names(&folder).contains(&"latest.json".to_owned()));
        let m = manifest(&point);
        assert_eq!((m.vm.name.as_str(), m.disks.len()), ("web-01", 2));
        assert_eq!(m.nics.len(), 2);
        assert_eq!(m.size(), run.bytes);

        let (op, vm) = b.restore(spec(&point)).await;
        ok(&op);
        let vm = vm.unwrap();
        assert_eq!(b.disks(&vm), b.disks("OpaqueRef:vm-web"));
        let r = b.server.record("vm", &vm).unwrap();
        assert_eq!(r["name_label"], "web-01 (1)");
        assert_eq!(r["is_a_template"], json!(false));
        assert_eq!(r["power_state"], "Halted");
        assert!(r["other_config"].get(MARK_JOB).is_none());
        let macs = mac(&b.server, &vm);
        assert_eq!(macs.len(), 2);
        for m in &m.nics {
            assert!(!macs.contains(&m.mac), "{macs:?}");
        }
        // Back to where it was, for the second round.
        b.server.remove_object("vm", &vm);
        for (class, was) in ["vm", "vdi", "vbd", "vif"].iter().zip(&before) {
            for r in b.server.refs(class) {
                if !was.contains(&r) {
                    b.server.remove_object(class, &r);
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn incremental_backups_send_what_changed_and_chain() {
    let b = Bench::new().await;
    let job = Job {
        full_every: 2,
        ..b.job(Mode::Incremental, &["db-01"])
    };
    let mut taken = Vec::new();
    for i in 0..4u8 {
        let run = b.point(&job).await;
        let digest = b.server.vdi_content_digest(DB_VDI);
        // One snapshot stays: this run's.
        let kept = b.kept();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].1, run.point);
        taken.push((run, digest));
        // Two blocks change, one of them new.
        b.server.write_vdi(DB_VDI, 1, 0x10 + i);
        b.server.write_vdi(DB_VDI, 40 + u64::from(i), 0x20 + i);
    }
    let kinds: Vec<_> = taken.iter().map(|(r, _)| r.kind.unwrap()).collect();
    use PointKind::{Delta, Full};
    assert_eq!(kinds, [Full, Delta, Delta, Full]);
    // The database VM has a virtual TPM, which a disk backup lacks.
    assert!(taken.iter().all(|(r, _)| r.notes == [Note::VtpmEmpty]));

    let folder = b.vm_folder(DB);
    let first = manifest(&folder.join(&taken[0].0.point));
    let second = manifest(&folder.join(&taken[1].0.point));
    assert_eq!(second.parent.as_deref(), Some(taken[0].0.point.as_str()));
    assert_eq!(second.chain, first.chain);
    assert!(second.disks[0].delta && !first.disks[0].delta);
    assert_ne!(first.disks[0].uuid, DB_VDI_UUID);
    let files = names(&folder.join(&taken[1].0.point));
    assert_eq!(files.len(), 3, "{files:?}");
    assert!(files.iter().any(|f| f == "vm.ovf"));
    assert!(files.iter().any(|f| f.ends_with(".vhd.gz")));

    // Every point gives the disk as it was.
    for (i, (run, digest)) in taken.iter().enumerate() {
        let mut spec = spec(&folder.join(&run.point));
        spec.keep_macs = i == 2;
        let (op, vm) = b.restore(spec).await;
        ok(&op);
        let vm = vm.unwrap();
        assert_eq!(b.disks(&vm), [("0".to_owned(), digest.clone())], "{i}");
        let r = b.server.record("vm", &vm).unwrap();
        let own = b.server.record("vm", DB_VM).unwrap();
        assert_eq!(r["name_label"], json!(format!("db-01 ({})", i + 1)));
        for f in [
            "memory_static_max",
            "VCPUs_max",
            "platform",
            "HVM_boot_params",
            "HVM_boot_policy",
            "tags",
            "name_description",
        ] {
            assert_eq!(r[f], own[f], "{f}");
        }
        assert!(r["other_config"].get("HideFromXenCenter").is_none());
        assert_eq!(r["VTPMs"].as_array().unwrap().len(), 1);
        let same = mac(&b.server, &vm) == mac(&b.server, DB_VM);
        assert_eq!(same, i == 2);
        let vif = &refs(&b.server, "vm", &vm, "VIFs")[0];
        assert_eq!(field(&b.server, "vif", vif, "network"), VLAN20);
    }
    assert!(b.server.tasks().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_base_or_point_makes_a_full_and_says_so() {
    let b = Bench::new().await;
    let job = b.job(Mode::Incremental, &[DB]);
    b.point(&job).await;
    // Somebody deletes the snapshot.
    let (snapshot, _) = b.kept().remove(0);
    b.server.remove_object("vm", &snapshot);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let run = b.point(&job).await;
    assert_eq!(run.kind, Some(PointKind::Full));
    assert!(run.notes.contains(&Note::BaseMissing));

    // The folder is emptied.
    std::fs::remove_dir_all(b.vm_folder(DB)).unwrap();
    let run = b.point(&job).await;
    assert_eq!(run.kind, Some(PointKind::Full));
    assert!(run.notes.contains(&Note::PreviousMissing));
    assert_eq!(b.kept().len(), 1);

    // The disk grew: it is backed up whole.
    b.server
        .set_field("vdi", DB_VDI, "virtual_size", json!("64424509440"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let run = b.point(&job).await;
    assert_eq!(run.kind, Some(PointKind::Full));
    assert!(run.notes.contains(&Note::BaseMismatch));

    // Storage without VHDs.
    b.server.refuse_deltas(true);
    b.server.write_vdi(DB_VDI, 3, 9);
    let run = b.point(&job).await;
    assert_eq!(run.kind, Some(PointKind::Full));
    assert!(run.notes.contains(&Note::NoDeltas));
    assert_eq!(b.kept()[0].1, run.point);
    let folder = b.vm_folder(DB);
    assert!(names(&folder).iter().all(|n| !n.ends_with(".tmp")));
    let (op, vm) = b.restore(spec(&folder.join(&run.point))).await;
    ok(&op);
    assert_eq!(b.disks(&vm.unwrap()), b.disks(DB_VM));
}

#[tokio::test(flavor = "multi_thread")]
async fn retention_keeps_whole_chains_and_waits_for_a_success() {
    let b = Bench::new().await;
    let job = Job {
        full_every: 1,
        keep: 2,
        ..b.job(Mode::Incremental, &[DB])
    };
    let mut points = Vec::new();
    for _ in 0..3 {
        points.push(b.point(&job).await.point);
    }
    // Full, delta, full: the first chain still has a point within `keep`.
    let folder = b.vm_folder(DB);
    let there = || -> Vec<String> {
        backup::points_of(&folder)
            .into_iter()
            .map(|p| p.name)
            .collect()
    };
    assert_eq!(there(), points);

    // A failed run removes nothing, although the chain is now beyond.
    b.server
        .fail_method("http/export_raw_vdi", Some(("SR_BACKEND_FAILURE", &["x"])));
    let params = failed_with(&b.back_up(&job).await, errors::VMS_FAILED);
    assert_eq!(params[..3], ["1", "1", "db-01"]);
    assert_eq!(there(), points);
    // The base is still there: the next run continues the chain.
    assert_eq!(b.kept().len(), 1);
    b.server.fail_method("http/export_raw_vdi", None);

    let run = b.point(&job).await;
    assert_eq!(run.kind, Some(PointKind::Delta));
    assert_eq!(there(), [points[2].clone(), run.point.clone()]);
    let runs = b.runs("nightly");
    let outcomes: Vec<_> = runs.iter().map(|r| r.outcome).collect();
    assert_eq!(outcomes.len(), 5);
    assert_eq!(outcomes[3], Outcome::Failed);
    let why = runs[3].vms[0].error.as_ref().unwrap();
    assert_eq!(why.code, "SR_BACKEND_FAILURE");

    // One JSON line per VM and per run.
    let log = std::fs::read_to_string(b.config().join("logs").join(backup::LOG_FILE)).unwrap();
    let lines: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 10);
    assert_eq!(lines[6]["outcome"], "failed");
    assert_eq!(lines[6]["vm"], "db-01");
    assert_eq!(lines[7]["event"], "run");
    assert_eq!(lines[9]["bytes"], json!(run.bytes));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_disk_leaves_nothing() {
    for mode in [Mode::Full, Mode::Incremental] {
        let b = Bench::with(TransferFaults {
            disk_full_after: Some(30_000),
            ..TransferFaults::default()
        })
        .await;
        let before = b.objects();
        let job = Job {
            compress: false,
            ..b.job(mode, &[WEB, DB])
        };
        let params = failed_with(&b.back_up(&job).await, errors::VMS_FAILED);
        assert_eq!(params[..2], ["2", "2"]);
        assert!(params[3].contains("full"), "{params:?}");
        b.nothing_left(&before);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn broken_transfers_leave_nothing() {
    let b = Bench::new().await;
    let before = b.objects();
    // A wrong checksum in the export.
    b.server.corrupt_export_block(true);
    failed_with(
        &b.back_up(&b.job(Mode::Full, &[DB])).await,
        errors::VMS_FAILED,
    );
    let why = b.runs("nightly")[0].vms[0].error.clone().unwrap();
    assert_eq!(why.code, xen_core::xva_run::errors::EXPORT_BLOCK_CHECKSUM);
    b.server.corrupt_export_block(false);
    b.nothing_left(&before);
    // The link drops.
    b.server.drop_transfer_after(Some(100_000));
    for mode in [Mode::Full, Mode::Incremental] {
        failed_with(
            &b.back_up(&b.job(mode, &[WEB, DB])).await,
            errors::VMS_FAILED,
        );
        b.nothing_left(&before);
    }
    b.server.drop_transfer_after(None);
    // The server refuses the snapshot, or the marks on it.
    for method in ["VM.snapshot", "VM.add_to_other_config"] {
        b.server.fail_method(method, Some(("SR_FULL", &["1", "2"])));
        failed_with(
            &b.back_up(&b.job(Mode::Incremental, &[DB])).await,
            errors::VMS_FAILED,
        );
        b.server.fail_method(method, None);
        b.nothing_left(&before);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_leaves_nothing_and_keeps_the_base() {
    let b = Bench::new().await;
    let before = b.objects();
    b.server
        .set_transfer_pace(1 << 10, Duration::from_millis(5));
    for mode in [Mode::Full, Mode::Incremental] {
        let job = Job {
            concurrency: 1,
            ..b.job(mode, &[WEB, DB])
        };
        let id = b.start(ActionRequest::RunBackup(Box::new(job)));
        let op = b
            .op_when(id, "a VM under way", |o| {
                matches!(&o.step, Some(OperationStep::Backup(BackupStep::Vms { current, .. }))
                    if !current.is_empty())
            })
            .await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(op.can_cancel() && op.task.is_none());
        b.h.backend
            .send(Command::CancelOperation { operation: op.id });
        cancelled(&b.ended(id).await);
        b.nothing_left(&before);
        let run = b.runs("nightly").pop().unwrap();
        assert_eq!(run.outcome, Outcome::Cancelled);
        assert!(run.vms.iter().all(|v| v.outcome == Outcome::Cancelled));
    }

    // With a point there already, a cancelled delta keeps it and its base.
    b.server.set_transfer_pace(16 << 10, Duration::ZERO);
    let job = b.job(Mode::Incremental, &[DB]);
    let first = b.point(&job).await;
    b.server.set_transfer_pace(512, Duration::from_millis(5));
    let id = b.start(ActionRequest::RunBackup(Box::new(job.clone())));
    let op = b.op_when(id, "running", |o| o.step.is_some()).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    b.h.backend
        .send(Command::CancelOperation { operation: op.id });
    cancelled(&b.ended(id).await);
    b.server.set_transfer_pace(16 << 10, Duration::ZERO);
    let kept = b.kept();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].1, first.point);
    assert_eq!(names(&b.vm_folder(DB)), [&first.point, "latest.json"]);
    assert_eq!(b.point(&job).await.kind, Some(PointKind::Delta));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vm_that_is_not_there_does_not_stop_the_others() {
    let b = Bench::new().await;
    let mut job = b.job(Mode::Incremental, &["gone", "db-01"]);
    job.tags = vec!["production".into()];
    let params = failed_with(&b.back_up(&job).await, errors::VMS_FAILED);
    assert_eq!(params[..3], ["1", "3", "gone"]);
    let run = b.runs("nightly").pop().unwrap();
    let ok: Vec<&str> = run
        .vms
        .iter()
        .filter(|v| v.outcome == Outcome::Succeeded)
        .map(|v| v.vm.as_str())
        .collect();
    assert_eq!(ok, ["db-01", "web-01"]);

    failed_with(
        &b.back_up(&Job {
            tags: vec!["none".into()],
            ..b.job(Mode::Full, &[])
        })
        .await,
        errors::NO_VMS,
    );
    // A share that is not mounted: its folder is not made.
    let mut away = b.job(Mode::Full, &[DB]);
    away.destination = b.dir.join("away").display().to_string();
    failed_with(&b.back_up(&away).await, errors::DESTINATION);
    assert!(!b.dir.join("away").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_run_of_a_job_refuses() {
    let b = Bench::new().await;
    b.server
        .set_transfer_pace(1 << 10, Duration::from_millis(5));
    let job = b.job(Mode::Full, &[DB]);
    let first = b.start(ActionRequest::RunBackup(Box::new(job.clone())));
    let op = b.op_when(first, "running", |o| o.step.is_some()).await;
    assert!(xen_core::backup_run::is_running(&b.config(), "nightly"));
    let second = b.back_up(&job).await;
    assert_eq!(failed_with(&second, errors::RUNNING), ["nightly"]);
    b.server.set_transfer_pace(16 << 10, Duration::ZERO);
    ok(&b.ended(op.id - 1).await);
    assert!(!xen_core::backup_run::is_running(&b.config(), "nightly"));
    // Only the first one is in the history.
    assert_eq!(b.runs("nightly").len(), 1);

    // The lock is the file's: another process has it as well.
    let lock = Lock::take(&b.config().join("locks"), "job nightly")
        .unwrap()
        .unwrap();
    failed_with(&b.back_up(&job).await, errors::RUNNING);
    drop(lock);
    ok(&b.back_up(&job).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_that_fails_or_is_cancelled_leaves_no_vm() {
    let b = Bench::new().await;
    let inc = b.job(Mode::Incremental, &[DB]);
    b.point(&inc).await;
    b.server.write_vdi(DB_VDI, 2, 7);
    let delta = b.point(&inc).await;
    let full = b
        .point(&Job {
            name: "full".into(),
            ..b.job(Mode::Full, &[DB])
        })
        .await;
    let folder = b.vm_folder(DB);
    let before = b.objects();
    for point in [&delta.point, &full.point] {
        let point = folder.join(point);
        for (method, code) in [
            ("http/import_raw_vdi", "VDI_IO_ERROR"),
            ("http/import", "SR_FULL"),
            ("VIF.create", "NETWORK_INCOMPATIBLE"),
        ] {
            b.server.fail_method(method, Some((code, &["x"])));
            let (op, _) = b.restore(spec(&point)).await;
            b.server.fail_method(method, None);
            match &op.status {
                // The other kind's transfer.
                OperationStatus::Succeeded => {
                    let vm = op.created.clone().unwrap();
                    ok(&b
                        .run(ActionRequest::DeleteVm {
                            vm: vm.clone(),
                            disks: Vec::new(),
                            snapshots: Vec::new(),
                        })
                        .await);
                    // Its disks stay: they were not chosen.
                    for v in b.server.refs("vdi") {
                        if !before[1].contains(&v) {
                            b.server.remove_object("vdi", &v);
                        }
                    }
                }
                _ => {
                    failed_with(&op, code);
                }
            }
            assert_eq!(b.objects(), before, "{method}");
        }
        b.server
            .set_transfer_pace(1 << 10, Duration::from_millis(4));
        let mut slow = spec(&point);
        slow.verify = false;
        let id = b.start(ActionRequest::RestoreBackup(Box::new(slow)));
        let op = b
            .op_when(id, "uploading", |o| o.progress.is_some_and(|p| p > 0.05))
            .await;
        b.h.backend
            .send(Command::CancelOperation { operation: op.id });
        cancelled(&b.ended(id).await);
        b.server.set_transfer_pace(16 << 10, Duration::ZERO);
        assert_eq!(b.objects(), before);
        assert!(b.server.tasks().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn damage_is_found_when_verifying_and_when_restoring() {
    let b = Bench::new().await;
    let job = Job {
        compress: false,
        ..b.job(Mode::Incremental, &[DB])
    };
    let full = b.point(&job).await;
    b.server.write_vdi(DB_VDI, 2, 7);
    let delta = b.point(&job).await;
    let folder = b.vm_folder(DB);
    let verify = async |point: &str| {
        let before = b.last();
        b.h.backend.send(Command::VerifyBackup {
            dir: folder.join(point),
        });
        b.ended(before).await
    };
    ok(&verify(&delta.point).await);

    // One byte of the full's disk data flips.
    let vhd = names(&folder.join(&full.point))
        .into_iter()
        .find(|n| n.ends_with(".vhd"))
        .unwrap();
    let path = folder.join(&full.point).join(&vhd);
    let good = std::fs::read(&path).unwrap();
    let mut bad = good.clone();
    let at = bad.len() - 5000;
    bad[at] ^= 1;
    std::fs::write(&path, &bad).unwrap();
    let before = b.objects();
    let label = format!("{}/{vhd}", full.point);
    // A delta is no better than the full it builds on.
    for point in [&full.point, &delta.point] {
        assert_eq!(
            failed_with(&verify(point).await, errors::DAMAGED),
            std::slice::from_ref(&label)
        );
        for check in [true, false] {
            let mut s = spec(&folder.join(point));
            s.verify = check;
            let (op, _) = b.restore(s).await;
            assert_eq!(
                failed_with(&op, errors::DAMAGED),
                std::slice::from_ref(&label)
            );
            assert_eq!(b.objects(), before);
        }
    }

    // Shorter than the manifest says, then gone.
    std::fs::write(&path, &good[..good.len() - 1]).unwrap();
    let (op, _) = b.restore(spec(&folder.join(&delta.point))).await;
    assert_eq!(failed_with(&op, errors::MISSING_FILE), [label]);
    std::fs::rename(folder.join(&full.point), b.dir.join("elsewhere")).unwrap();
    let (op, _) = b.restore(spec(&folder.join(&delta.point))).await;
    assert_eq!(
        failed_with(&op, errors::CHAIN),
        std::slice::from_ref(&full.point)
    );

    // A manifest of a later version.
    let path = folder.join(&delta.point).join(backup::MANIFEST_FILE);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replacen("\"format\": 1", "\"format\": 2", 1)).unwrap();
    assert_eq!(
        failed_with(&verify(&delta.point).await, errors::FORMAT),
        ["2"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_restore_test_starts_the_vm_and_destroys_it() {
    let b = Bench::new().await;
    for mode in [Mode::Full, Mode::Incremental] {
        let job = Job {
            name: format!("{mode:?}"),
            test_sr: Some(NFS_UUID.into()),
            ..b.job(mode, &[DB])
        };
        let run = b.point(&job).await;
        let test = run.test.unwrap();
        assert_eq!((test.outcome, test.agent), (Outcome::Succeeded, false));
        // Nothing but the base snapshot stays.
        assert!(
            b.server
                .refs("vm")
                .iter()
                .all(|r| field(&b.server, "vm", r, "name_label") != "db-01 (1)")
        );
        assert!(b.server.call_count("Async.VM.start") >= 1);
        assert!(b.server.tasks().is_empty());
    }

    // The test's storage is not there: the backup is good, the test failed.
    let job = Job {
        test_sr: Some("nowhere".into()),
        ..b.job(Mode::Full, &[DB])
    };
    let before = b.objects();
    failed_with(&b.back_up(&job).await, errors::TESTS_FAILED);
    let vm = b.runs("nightly").pop().unwrap().vms.remove(0);
    assert_eq!(vm.outcome, Outcome::Succeeded);
    assert_eq!(vm.test.unwrap().error.unwrap().code, errors::TEST_SR);

    // Started by hand on a point: the result joins that point's run.
    let point = b.vm_folder(DB).join(&vm.point);
    let test = ActionRequest::TestBackup {
        point: point.clone(),
        vm_name: "db-01".into(),
        sr: Ref::new(NFS),
    };
    ok(&b.run(test.clone()).await);
    let vm = b.runs("nightly").pop().unwrap().vms.remove(0);
    assert_eq!(vm.test.unwrap().outcome, Outcome::Succeeded);
    b.server
        .fail_method("VM.start", Some(("NO_HOSTS_AVAILABLE", &[])));
    failed_with(&b.run(test).await, "NO_HOSTS_AVAILABLE");
    b.server.fail_method("VM.start", None);
    let vm = b.runs("nightly").pop().unwrap().vms.remove(0);
    assert_eq!(vm.test.unwrap().outcome, Outcome::Failed);
    assert_eq!(b.objects(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_test_waits_for_the_guest_agent() {
    let b = Bench::new().await;
    let job = Job {
        test_sr: Some(NFS_UUID.into()),
        ..b.job(Mode::Incremental, &[WEB])
    };
    let before = b.server.refs("vm").len();
    // web-01 has an agent; the mock's restored VM never gets one.
    failed_with(&b.back_up(&job).await, errors::TESTS_FAILED);
    let vm = b.runs("nightly").pop().unwrap().vms.remove(0);
    assert_eq!(vm.test.unwrap().error.unwrap().code, errors::TEST_AGENT);
    // The base snapshot only.
    assert_eq!(b.server.refs("vm").len(), before + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_jobs_points_leaves_the_others() {
    let b = Bench::new().await;
    let nightly = b.job(Mode::Incremental, &[DB]);
    let archive = Job {
        name: "archive".into(),
        ..b.job(Mode::Full, &[DB])
    };
    b.point(&nightly).await;
    let kept = b.point(&archive).await;
    b.point(&nightly).await;
    let folder = b.vm_folder(DB);
    // Someone's own file in the folder is not the job's.
    std::fs::write(folder.join("notes.txt"), "mine").unwrap();
    let delete = |job: &str| xen_core::backup_run::delete_points(&b.config(), &b.to(), job);

    let lock = Lock::take(&b.config().join("locks"), "job nightly")
        .unwrap()
        .unwrap();
    delete("nightly").expect_err("the job runs");
    assert_eq!(backup::scan(&b.to())[0].points.len(), 3);
    drop(lock);

    assert_eq!(delete("nightly"), Ok(2));
    let left = backup::scan(&b.to());
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].points.len(), 1);
    assert!(folder.join(&kept.point).is_dir());
    assert_eq!(delete("nightly"), Ok(0));
    assert_eq!(delete("archive"), Ok(1));
    assert_eq!(names(&folder), ["notes.txt"]);
}
