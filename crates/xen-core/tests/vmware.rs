//! Import from VMware, from the mock vSphere server to the mock pool,
//! through the backend: the certificate and the list, a two-VM import with
//! everything the VMs had, a failure that leaves nothing while the other VM
//! goes on, the question after it, Cancel, a VM started meanwhile; and that
//! nothing is ever changed on the VMware side and every session is logged
//! out.

mod common;

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use vmware_import::mock::{
    FileFailure, MockDisk, MockInventory, MockVm, MockVsphere, PASSWORD, USERNAME, pattern,
};
use vmware_import::{Fingerprint, PowerState};
use xapi::Ref;
use xapi_mock::MockServer;
use xen_core::provisioning::BootMode;
use xen_core::vmware_run::{
    Control, Source, SourceHandle, SourceState, SourceTarget, VmSpec, VmStatus, VmwareImport,
    boot_mode_of, errors, pair,
};
use xen_core::{
    ActionRequest, BackendOptions, Command, ConnectionId, Operation, OperationFailure,
    OperationKind, OperationStatus,
};

const NFS: &str = "OpaqueRef:sr-nfs";
const VLAN20: &str = "OpaqueRef:net-vlan20";

struct Bench {
    h: common::Harness,
    pool: MockServer,
    vsphere: MockVsphere,
    conn: ConnectionId,
    /// VMs, disks and drives before the test.
    before: [usize; 4],
}

fn counts(pool: &MockServer) -> [usize; 4] {
    ["VM", "VDI", "VBD", "VIF"].map(|c| pool.refs(c).len())
}

fn login(vsphere: &MockVsphere, trust: Option<Fingerprint>, password: &str) -> SourceTarget {
    SourceTarget::Login {
        address: vsphere.address(),
        username: USERNAME.into(),
        password: password.into(),
        trust,
    }
}

impl Bench {
    async fn new(inventory: MockInventory) -> Self {
        let pool = MockServer::start(false).await;
        pool.set_task_timing(1, Duration::from_millis(5));
        let h = common::spawn(BackendOptions {
            transfer_buffer: 64 << 10,
            task_poll_interval: Duration::from_millis(10),
            ..common::fast_options(common::memory_store().0)
        });
        h.connect(&pool, xapi_mock::PASSWORD);
        let state = h
            .wait_conn("connected", |c| c.status.is_connected() && c.rbac.is_some())
            .await;
        Self {
            conn: common::first(&state).id,
            before: counts(&pool),
            vsphere: MockVsphere::start(inventory).await,
            h,
            pool,
        }
    }

    fn connect(&self, target: SourceTarget) -> SourceHandle {
        let (handle, link) = pair();
        self.h.backend.send(Command::ConnectVmware { target, link });
        handle
    }

    async fn source(&self) -> Source {
        let trust = Some(self.vsphere.fingerprint());
        let handle = self.connect(login(&self.vsphere, trust, PASSWORD));
        match settled(&handle).await {
            SourceState::Ready(s) => s,
            other => panic!("{other:?}"),
        }
    }

    /// An import of these VMs with everything as the wizard proposes it.
    fn request(&self, source: Source, names: &[&str]) -> VmwareImport {
        let vms: Vec<_> = names
            .iter()
            .map(|n| {
                let vm = source.inventory().vms.iter().find(|v| v.name == *n);
                let vm = vm.unwrap_or_else(|| panic!("no VM {n}"));
                VmSpec {
                    moref: vm.moref.clone(),
                    srs: vm.disks.iter().map(|d| (d.key, Ref::new(NFS))).collect(),
                    boot: boot_mode_of(vm),
                    template: None,
                }
            })
            .collect();
        VmwareImport {
            source,
            networks: ["VM Network", "Backup"]
                .map(|n| (n.to_owned(), Ref::new(VLAN20)))
                .to_vec(),
            keep_macs: true,
            affinity: None,
            start: false,
            at_once: 1,
            control: Control::new(names.iter().map(|n| (*n).to_owned())),
            vms,
        }
    }

    fn send(&self, request: VmwareImport) {
        self.h.backend.send(Command::Action {
            connection: self.conn,
            request: ActionRequest::ImportVmware(Box::new(request)),
        });
    }

    async fn ended(&self) -> Operation {
        let is = |o: &Operation| matches!(o.kind, OperationKind::ImportVmware { .. });
        let state = self
            .h
            .wait_for("the import ended", |s| {
                s.operations.iter().any(|o| is(o) && !o.is_running())
            })
            .await;
        (**state.operations.iter().find(|o| is(o)).unwrap()).clone()
    }

    /// The VM with this name.
    fn vm(&self, name: &str) -> Option<(String, Value)> {
        self.pool.refs("VM").into_iter().find_map(|r| {
            let record = self.pool.record("VM", &r)?;
            (record["name_label"] == name).then_some((r, record))
        })
    }

    /// Nothing changed there, and nobody is logged in.
    async fn left_alone(&self) {
        assert_eq!(self.vsphere.changing_calls(), []);
        assert!(self.vsphere.wait_logged_out().await, "still logged in");
    }
}

async fn settled(handle: &SourceHandle) -> SourceState {
    common::wait_until("the source answered", || {
        !matches!(
            handle.state(),
            SourceState::Connecting | SourceState::Listing
        )
    })
    .await;
    handle.state()
}

fn failure(op: &Operation) -> (String, Vec<String>) {
    match &op.status {
        OperationStatus::Failed(OperationFailure::Xapi(e)) => match &**e {
            xapi::Error::Api { code, params } => (code.clone(), params.clone()),
            other => panic!("{other}"),
        },
        other => panic!("{other:?}"),
    }
}

fn api(e: &Arc<xapi::Error>) -> (String, Vec<String>) {
    match &**e {
        xapi::Error::Api { code, params } => (code.clone(), params.clone()),
        other => panic!("{other}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_certificate_is_confirmed_and_the_vms_are_listed() {
    let b = Bench::new(MockInventory::vcenter_lab()).await;
    // Not trusted yet: the fingerprint comes back, and no password went out.
    let handle = b.connect(login(&b.vsphere, None, PASSWORD));
    let SourceState::Untrusted { fingerprint, .. } = settled(&handle).await else {
        panic!("{:?}", handle.state());
    };
    assert_eq!(fingerprint, b.vsphere.fingerprint());
    assert_eq!(b.vsphere.calls(), []);
    let handle = b.connect(login(&b.vsphere, Some(fingerprint), "wrong"));
    let SourceState::Failed(e) = settled(&handle).await else {
        panic!("{:?}", handle.state());
    };
    assert_eq!(xen_core::vmware_run::error_parts(&e).0, "login");

    let source = b.source().await;
    assert!(source.product().contains("vCenter"), "{}", source.product());
    assert_eq!(source.inventory().tree().datacenters.len(), 2);
    // The certificate is remembered.
    let handle = b.connect(login(&b.vsphere, None, PASSWORD));
    assert!(matches!(settled(&handle).await, SourceState::Ready(_)));
    drop(handle);
    common::wait_until("one session", || b.vsphere.sessions() == 1).await;
    // Listed again with the same session.
    let moref = source.inventory().vms.iter().find(|v| v.name == "web");
    let moref = moref.unwrap().moref.clone();
    b.vsphere
        .change(|i| i.change_vm(&moref, |v| v.power_state = PowerState::On));
    let handle = b.connect(SourceTarget::Again(source.clone()));
    let SourceState::Ready(again) = settled(&handle).await else {
        panic!("{:?}", handle.state());
    };
    assert_ne!(source, again);
    assert_eq!(b.vsphere.sessions(), 1);
    assert_eq!(source.vm(&moref).unwrap().ineligibilities(), []);
    assert_eq!(
        again.vm(&moref).unwrap().ineligibilities(),
        [vmware_import::Ineligible::PoweredOn]
    );
    // The wizard is closed.
    drop((source, again, handle));
    b.left_alone().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_vms_come_over_whole() {
    let b = Bench::new(MockInventory::esxi_lab()).await;
    let source = b.source().await;
    let mut request = b.request(source, &["accounting", "web"]);
    request.start = true;
    request.vms[1].boot = BootMode::Uefi;
    let control = request.control.clone();
    b.send(request);
    let op = b.ended().await;
    assert!(matches!(op.status, OperationStatus::Succeeded), "{op:?}");
    assert_eq!(op.progress, Some(1.0));
    assert!(control.is_over());

    let (vm, r) = b.vm("accounting").expect("the VM");
    assert!(
        matches!(&control.vms()[0].status, VmStatus::Done(v) if v.as_str() == vm),
        "{:?}",
        control.vms()
    );
    let description = r["name_description"].as_str().unwrap();
    let from = format!(
        "Accounting & <payroll>\nCall \"Ana\" first\nImported from VMware {} on 20",
        b.vsphere.address()
    );
    assert!(description.starts_with(&from), "{description}");
    assert_eq!(r["VCPUs_max"], json!(4));
    assert_eq!(r["platform"]["cores-per-socket"], "2");
    assert_eq!(r["platform"]["secureboot"], "true");
    assert_eq!(r["HVM_boot_params"]["firmware"], "uefi");
    assert_eq!(r["memory_static_max"], json!(4096i64 << 20));
    assert_eq!(r["VTPMs"].as_array().unwrap().len(), 1);
    assert!(r["other_config"].get("HideFromXenCenter").is_none());

    // Interfaces in order, with their addresses.
    let mut macs: Vec<_> = r["VIFs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| b.pool.record("VIF", v.as_str().unwrap()).unwrap())
        .map(|v| (v["device"].clone(), v["MAC"].clone(), v["network"].clone()))
        .collect();
    macs.sort_by_key(|m| m.0.to_string());
    assert_eq!(
        macs,
        [
            (json!("0"), json!("00:50:56:00:00:02"), json!(VLAN20)),
            (json!("1"), json!("00:50:56:00:00:03"), json!(VLAN20)),
        ]
    );
    // The SCSI disk first, then the SATA one; an empty drive at 3.
    let mut drives: Vec<_> = r["VBDs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| b.pool.record("VBD", v.as_str().unwrap()).unwrap())
        .collect();
    drives.sort_by_key(|d| d["userdevice"].to_string());
    let devices: Vec<_> = drives.iter().map(|d| d["userdevice"].clone()).collect();
    assert_eq!(devices, ["0", "1", "3"]);
    assert_eq!(
        (&drives[2]["type"], &drives[2]["empty"]),
        (&json!("CD"), &json!(true))
    );
    for (drive, bytes) in drives
        .iter()
        .zip([pattern(2 << 20, 2), pattern(512 << 10, 3)])
    {
        let vdi = drive["VDI"].as_str().unwrap();
        assert_eq!(
            b.pool.vdi_digest(vdi),
            Some(xapi_mock::vhd::content_digest(&bytes)),
            "{drive}"
        );
        assert_eq!(b.pool.record("VDI", vdi).unwrap()["SR"], NFS);
    }

    // The boot mode chosen; no vTPM where there was none. Both start.
    let (web, r) = b.vm("web (1)").or_else(|| b.vm("web")).expect("the VM");
    assert_eq!(r["HVM_boot_params"]["firmware"], "uefi");
    assert_eq!(r["VTPMs"], json!([]));
    common::wait_until("both run", || {
        [&vm, &web]
            .iter()
            .all(|v| b.pool.vm_power_state(v) == "Running")
    })
    .await;
    b.left_alone().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_failure_the_others_go_on_when_told_to() {
    for go_on in [true, false] {
        let b = Bench::new(MockInventory::esxi_lab()).await;
        let mut request = b.request(b.source().await, &["accounting", "web"]);
        // It fails once its VM is made.
        request.vms[0].srs[1].1 = Ref::new("OpaqueRef:gone");
        let control = request.control.clone();
        b.send(request);
        common::wait_until("the question", || control.question().is_some()).await;
        let question = control.question().unwrap();
        assert_eq!((question.vm.as_str(), question.left), ("accounting", 1));
        // Nothing of it is left, and the next one waits.
        assert_eq!(counts(&b.pool), b.before);
        assert!(matches!(control.vms()[1].status, VmStatus::Waiting));
        control.answer(go_on);

        let op = b.ended().await;
        let (code, params) = failure(&op);
        assert_eq!(code, errors::VMS_FAILED);
        assert_eq!(params[..3], ["1", "2", "accounting"]);
        let vms = control.vms();
        assert!(matches!(vms[0].status, VmStatus::Failed(_)), "{vms:?}");
        if go_on {
            assert!(matches!(vms[1].status, VmStatus::Done(_)), "{vms:?}");
            // One VM with a disk, its drive, the DVD drive, an interface.
            let [vm, vdi, vbd, vif] = b.before;
            assert_eq!(counts(&b.pool), [vm + 1, vdi + 1, vbd + 2, vif + 1]);
        } else {
            assert!(matches!(vms[1].status, VmStatus::Skipped), "{vms:?}");
            assert_eq!(counts(&b.pool), b.before);
        }
        b.left_alone().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_source_may_refuse_a_disk_or_a_vm() {
    let b = Bench::new(MockInventory::esxi_lab()).await;
    b.vsphere
        .fail_file("web-flat.vmdk", FileFailure::Status(403), 100);
    let request = b.request(b.source().await, &["web"]);
    b.send(request);
    // A single VM fails with its own reason.
    let (code, params) = failure(&b.ended().await);
    assert_eq!(
        (code.as_str(), params[0].as_str()),
        (errors::SOURCE, "permission")
    );
    assert_eq!(counts(&b.pool), b.before);
    b.left_alone().await;

    // Started between the list and the import.
    let b = Bench::new(MockInventory::esxi_lab()).await;
    let request = b.request(b.source().await, &["web"]);
    let moref = request.vms[0].moref.clone();
    b.vsphere
        .change(|i| i.change_vm(&moref, |v| v.power_state = PowerState::On));
    b.send(request);
    assert_eq!(
        failure(&b.ended().await),
        (errors::INELIGIBLE.to_owned(), vec!["powered_on".to_owned()])
    );
    assert_eq!(b.pool.call_count("VM.create"), 0);
    b.left_alone().await;
}

/// A lab with one VM whose disk takes a while to copy.
fn large() -> MockInventory {
    let mut inventory = MockInventory::esxi();
    let mut vm = MockVm::linux("large");
    vm.disks = vec![MockDisk::new(pattern(24 << 20, 9))];
    inventory.add_vm(vm);
    inventory.add_vm(MockVm::linux("next"));
    inventory
}

/// Waits until the first VM's disk is on its way.
async fn copying(control: &Control) {
    common::wait_until("copying", || {
        let vm = &control.vms()[0];
        vm.fraction > 0.35 && vm.fraction < 1.0
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_removes_the_vm_and_skips_the_rest() {
    let b = Bench::new(large()).await;
    b.pool.set_transfer_pace(64 << 10, Duration::from_millis(5));
    let request = b.request(b.source().await, &["large", "next"]);
    let control = request.control.clone();
    b.send(request);
    copying(&control).await;
    let state = b.h.backend.state();
    let op = state.operations.iter().find(|o| o.cancellable).unwrap();
    b.h.backend
        .send(Command::CancelOperation { operation: op.id });
    let op = b.ended().await;
    assert!(matches!(op.status, OperationStatus::Cancelled), "{op:?}");
    let vms = control.vms();
    assert!(matches!(vms[0].status, VmStatus::Cancelled), "{vms:?}");
    assert!(matches!(vms[1].status, VmStatus::Skipped), "{vms:?}");
    assert_eq!(counts(&b.pool), b.before);
    b.left_alone().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_ends_the_question_too() {
    let b = Bench::new(MockInventory::esxi_lab()).await;
    let mut request = b.request(b.source().await, &["accounting", "web"]);
    request.vms[0].srs[0].1 = Ref::new("OpaqueRef:gone");
    let control = request.control.clone();
    b.send(request);
    common::wait_until("the question", || control.question().is_some()).await;
    let state = b.h.backend.state();
    let op = state.operations.iter().find(|o| o.cancellable).unwrap();
    b.h.backend
        .send(Command::CancelOperation { operation: op.id });
    let op = b.ended().await;
    assert!(matches!(op.status, OperationStatus::Cancelled), "{op:?}");
    assert!(control.question().is_none());
    assert_eq!(counts(&b.pool), b.before);
    b.left_alone().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_vm_started_while_it_is_copied_is_not_kept() {
    let b = Bench::new(large()).await;
    b.pool.set_transfer_pace(64 << 10, Duration::from_millis(2));
    let request = b.request(b.source().await, &["large"]);
    let (control, moref) = (request.control.clone(), request.vms[0].moref.clone());
    b.send(request);
    copying(&control).await;
    b.vsphere
        .change(|i| i.change_vm(&moref, |v| v.power_state = PowerState::On));
    assert_eq!(
        failure(&b.ended().await),
        (errors::CHANGED.to_owned(), vec!["powered_on".to_owned()])
    );
    assert_eq!(counts(&b.pool), b.before);
    b.left_alone().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disk_that_breaks_off_is_told_and_removed() {
    let b = Bench::new(large()).await;
    let request = b.request(b.source().await, &["large", "next"]);
    // It opens, then nothing more can be read of it.
    b.pool.set_transfer_pace(64 << 10, Duration::from_millis(5));
    let mut request = request;
    request.at_once = 2;
    let control = request.control.clone();
    b.send(request);
    copying(&control).await;
    b.vsphere
        .fail_file("large-flat.vmdk", FileFailure::Status(404), 1000);
    let op = b.ended().await;
    assert_eq!(failure(&op).0, errors::VMS_FAILED);
    let vms = control.vms();
    let VmStatus::Failed(e) = &vms[0].status else {
        panic!("{vms:?}");
    };
    let (code, params) = api(e);
    assert_eq!(code, xen_core::ovf_run::errors::DISK_UNREADABLE);
    assert_eq!(params[..2], ["Hard disk 1", "io"]);
    // Both were running: there was nothing to ask.
    assert!(matches!(vms[1].status, VmStatus::Done(_)), "{vms:?}");
    let [vm, vdi, vbd, vif] = b.before;
    assert_eq!(counts(&b.pool), [vm + 1, vdi + 1, vbd + 2, vif + 1]);
    b.left_alone().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_the_backend_logs_out() {
    let b = Bench::new(MockInventory::esxi_lab()).await;
    let source = b.source().await;
    assert_eq!(b.vsphere.sessions(), 1);
    let backend = b.h.backend;
    tokio::task::spawn_blocking(move || backend.shutdown_blocking(Duration::from_secs(5)))
        .await
        .unwrap();
    assert_eq!(b.vsphere.sessions(), 0);
    drop(source);
}
