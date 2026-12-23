//! F11b on the mock: OVF/OVA export and import, and disk image import,
//! through the backend.
//!
//! * a VM is exported as an OVA (manifest, verified on completion) with a
//!   4 KiB buffer and imported back: the new VM has the exported memory,
//!   vCPUs, boot settings, interface (MAC kept, on the network chosen) and
//!   its disk's content is the exported one; the same for an OVF folder
//!   with gzipped disks;
//! * export: cancelled mid-transfer, a server error and a dropped link
//!   leave no file and no folder;
//! * import: cancelled mid-upload, a server error and a dropped link leave
//!   no VM and no disk; a corrupt manifest and a bad signature are found
//!   before anything is made; a signed package is accepted;
//! * disk images: a raw image and a fixed VHD become a VM whose disk holds
//!   the image's bytes; a WIM is refused;
//! * every VMDK, VHDX and qcow2 fixture becomes a disk with the content of
//!   the fixtures' manifest and its holes are not sent; the ones that cannot
//!   be read say why and leave nothing;
//! * a package as vSphere exports it keeps its CPUs, memory, firmware,
//!   interfaces and disk order.

mod common;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use xapi::Ref;
use xapi_mock::MockServer;
use xen_core::ovf_package::Package;
use xen_core::ovf_run::{OvfExport, OvfImport, VmMapping, errors};
use xen_core::xva_run::TransferFaults;
use xen_core::{
    ActionRequest, BackendOptions, Command, ConnectionId, Operation, OperationStatus, ova, ovf,
};

use common::{memory_store, spawn};

const DB_VM: &str = "OpaqueRef:vm-db";
const DB_VDI: &str = "OpaqueRef:vdi-db-root";
const NFS: &str = "OpaqueRef:sr-nfs";
const HOST1: &str = "OpaqueRef:host-0001";
const VLAN20: &str = "OpaqueRef:net-vlan20";

const BUFFER: usize = 4096;

fn harness(faults: TransferFaults) -> common::Harness {
    spawn(BackendOptions {
        transfer_buffer: BUFFER,
        transfer_faults: faults,
        ..common::fast_options(memory_store().0)
    })
}

fn temp_dir() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("xen-f11b-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn server() -> MockServer {
    let server = MockServer::start(false).await;
    server.set_task_timing(2, Duration::from_millis(20));
    server.set_xva_blocks(64 << 10, 6);
    server
}

async fn connect(h: &common::Harness, server: &MockServer) -> ConnectionId {
    h.connect(server, xapi_mock::PASSWORD);
    let state = h
        .wait_conn("connected", |c| c.status.is_connected() && c.rbac.is_some())
        .await;
    common::first(&state).id
}

fn last_id(h: &common::Harness) -> u64 {
    h.backend
        .state()
        .operations
        .iter()
        .map(|o| o.id)
        .max()
        .unwrap_or(0)
}

fn start(h: &common::Harness, conn: ConnectionId, request: ActionRequest) -> u64 {
    let before = last_id(h);
    h.backend.send(Command::Action {
        connection: conn,
        request,
    });
    before
}

async fn op_when(
    h: &common::Harness,
    before: u64,
    what: &str,
    pred: impl Fn(&Operation) -> bool,
) -> Operation {
    let state = h
        .wait_for(what, |s| {
            s.operations
                .iter()
                .find(|o| o.id > before)
                .is_some_and(|o| pred(o))
        })
        .await;
    (**state.operations.iter().find(|o| o.id > before).unwrap()).clone()
}

async fn ended(h: &common::Harness, before: u64) -> Operation {
    op_when(h, before, "operation ended", |o| !o.is_running()).await
}

async fn run(h: &common::Harness, conn: ConnectionId, request: ActionRequest) -> Operation {
    let before = start(h, conn, request);
    ended(h, before).await
}

fn ok(op: &Operation) {
    assert!(
        matches!(op.status, OperationStatus::Succeeded),
        "{:?}: {:?}",
        op.kind,
        op.status
    );
}

fn failed_with(op: &Operation, code: &str) {
    match &op.status {
        OperationStatus::Failed(xen_core::OperationFailure::Xapi(e)) => {
            assert!(e.is_api(code), "{:?}: expected {code}, got {e}", op.kind)
        }
        other => panic!("{:?}: expected failure {code}, got {other:?}", op.kind),
    }
}

fn failed(op: &Operation) {
    assert!(
        matches!(op.status, OperationStatus::Failed(_)),
        "{:?}: {:?}",
        op.kind,
        op.status
    );
}

fn field(server: &MockServer, class: &str, r: &str, f: &str) -> Value {
    server.field(class, r, f).unwrap_or(Value::Null)
}

fn export_spec(dir: &Path, ova: bool, compress: bool, verify: bool) -> ActionRequest {
    ActionRequest::ExportOvf(Box::new(OvfExport {
        vms: vec![Ref::new(DB_VM)],
        folder: dir.display().to_string(),
        name: "pkg".into(),
        ova,
        compress,
        manifest: true,
        eulas: vec!["Be nice to the VM.".into()],
        verify,
    }))
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// The wizard's choices for every system of `package`: disks on `sr`,
/// interfaces on `net`.
fn mappings(package: &Package, sr: &str, net: &str, home: Option<&str>) -> Vec<VmMapping> {
    let env = &package.envelope;
    env.systems
        .iter()
        .map(|s| {
            let hw = ovf::hardware(s).unwrap();
            VmMapping {
                system: s.id.clone(),
                name: ovf::vm_name(env, s, "pkg"),
                affinity: home.map(Ref::new),
                srs: hw
                    .items
                    .iter()
                    .filter(|r| r.is_disk())
                    .map(|r| (r.instance_id.clone(), Ref::new(sr)))
                    .collect(),
                networks: hw
                    .items
                    .iter()
                    .filter(|r| r.resource_type == ovf::resource::NIC)
                    .map(|r| (r.instance_id.clone(), Ref::new(net)))
                    .collect(),
            }
        })
        .collect()
}

fn import_spec(path: &Path, vms: Vec<VmMapping>, verify: bool) -> ActionRequest {
    ActionRequest::ImportOvf(Box::new(OvfImport {
        path: path.display().to_string(),
        image: None,
        vms,
        verify_manifest: verify,
        verify_signature: false,
        start: false,
    }))
}

/// The objects an import could leave.
fn counts(server: &MockServer) -> (usize, usize, usize, usize) {
    (
        server.refs("vm").len(),
        server.refs("vdi").len(),
        server.refs("vbd").len(),
        server.refs("vif").len(),
    )
}

fn vm_named(server: &MockServer, name: &str) -> Vec<String> {
    server
        .refs("vm")
        .into_iter()
        .filter(|r| field(server, "vm", r, "name_label") == name)
        .collect()
}

/// The disks (not CDs) of `vm`.
fn disks(server: &MockServer, vm: &str) -> Vec<String> {
    field(server, "vm", vm, "VBDs")
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b.as_str().unwrap())
        .filter(|b| field(server, "vbd", b, "type") == "Disk")
        .map(|b| field(server, "vbd", b, "VDI").as_str().unwrap().to_owned())
        .collect()
}

/// Exports db-01 as an OVA; returns the archive.
async fn exported_ova(h: &common::Harness, conn: ConnectionId, dir: &Path) -> PathBuf {
    ok(&run(h, conn, export_spec(dir, true, false, false)).await);
    dir.join("pkg").join("pkg.ova")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ova_export_then_import_round_trip() {
    let server = server().await;
    let h = harness(TransferFaults::default());
    let conn = connect(&h, &server).await;
    let dir = temp_dir();

    let op = run(&h, conn, export_spec(&dir, true, false, true)).await;
    ok(&op);
    assert_eq!(op.progress, Some(1.0));
    assert_eq!(files_in(&dir.join("pkg")), vec!["pkg.ova"]);
    let ova_path = dir.join("pkg").join("pkg.ova");
    // Descriptor first, the disk, the manifest last.
    let entries = ova::index(&ova_path).unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    let uuid = field(&server, "vdi", DB_VDI, "uuid");
    assert_eq!(
        names,
        [
            "pkg.ovf",
            &format!("{}.vhd", uuid.as_str().unwrap()),
            "pkg.mf"
        ]
    );
    assert!(entries[1].size > 100 * BUFFER as u64);
    let package = Package::open(&ova_path).unwrap();
    package.verify_manifest(&|_, _| {}, &|| false).unwrap();
    let env = &package.envelope;
    assert_eq!(env.all_eulas(), ["Be nice to the VM."]);
    assert!(ovf::validate(env, &|f| package.has_file(f)).is_empty());
    assert_eq!(server.call_count("http/export_raw_vdi"), 1);
    assert!(server.tasks().is_empty(), "{:?}", server.tasks());
    let exported_digest = server.vdi_digest(DB_VDI).expect("exported");

    // Import it into NFS with host 1 as home server, the interface on
    // VLAN 20, the manifest checked first.
    let before_counts = counts(&server);
    let maps = mappings(&package, NFS, VLAN20, Some(HOST1));
    assert_eq!(maps[0].name, "db-01");
    let op = run(&h, conn, import_spec(&ova_path, maps, true)).await;
    ok(&op);
    let vm = op.created.clone().expect("the new VM").to_string();
    assert_eq!(field(&server, "vm", &vm, "name_label"), "db-01");
    assert_eq!(field(&server, "vm", &vm, "affinity"), HOST1);
    assert_eq!(field(&server, "vm", &vm, "power_state"), "Halted");
    for f in [
        "memory_static_max",
        "memory_dynamic_max",
        "VCPUs_max",
        "HVM_boot_policy",
    ] {
        assert_eq!(
            field(&server, "vm", &vm, f),
            field(&server, "vm", DB_VM, f),
            "{f}"
        );
    }
    assert_eq!(field(&server, "vm", &vm, "platform")["secureboot"], "true");
    assert!(
        field(&server, "vm", &vm, "other_config")
            .get("HideFromXenCenter")
            .is_none()
    );
    let d = disks(&server, &vm);
    assert_eq!(d.len(), 1);
    assert_eq!(field(&server, "vdi", &d[0], "SR"), NFS);
    assert_eq!(
        field(&server, "vdi", &d[0], "virtual_size"),
        field(&server, "vdi", DB_VDI, "virtual_size")
    );
    assert_eq!(server.vdi_digest(&d[0]), Some(exported_digest));
    let vifs = field(&server, "vm", &vm, "VIFs");
    let vif = vifs[0].as_str().unwrap();
    assert_eq!(field(&server, "vif", vif, "network"), VLAN20);
    assert_eq!(field(&server, "vif", vif, "MAC"), "02:00:00:00:0b:01");
    let after = counts(&server);
    assert_eq!(after.0, before_counts.0 + 1);
    assert_eq!(after.1, before_counts.1 + 1);
    // F12a: the package became a vApp named after it, holding the VM
    // (`Import.Process`).
    assert_eq!(server.call_count("VM_appliance.create"), 1);
    let app = field(&server, "vm", &vm, "appliance");
    let app = app.as_str().unwrap();
    let stem = std::path::Path::new(&ova_path)
        .file_stem()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        field(&server, "vm_appliance", app, "name_label"),
        stem.as_str()
    );
    assert_eq!(field(&server, "vm_appliance", app, "VMs"), json!([vm]));
    assert!(server.tasks().is_empty(), "{:?}", server.tasks());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compressed_ovf_folder_round_trip() {
    let server = server().await;
    let h = harness(TransferFaults::default());
    let conn = connect(&h, &server).await;
    let dir = temp_dir();
    ok(&run(&h, conn, export_spec(&dir, false, true, true)).await);
    let uuid = field(&server, "vdi", DB_VDI, "uuid");
    let disk = format!("{}.vhd.gz", uuid.as_str().unwrap());
    assert_eq!(
        files_in(&dir.join("pkg")),
        vec![disk.clone(), "pkg.mf".into(), "pkg.ovf".into()]
    );
    let package = Package::open(&dir.join("pkg").join("pkg.ovf")).unwrap();
    package.verify_manifest(&|_, _| {}, &|| false).unwrap();
    let f = &package.envelope.files[0];
    assert_eq!(f.compression.as_deref(), Some("gzip"));
    assert_eq!(
        f.size,
        Some(
            std::fs::metadata(dir.join("pkg").join(&disk))
                .unwrap()
                .len()
        )
    );
    let op = run(
        &h,
        conn,
        import_spec(
            &dir.join("pkg").join("pkg.ovf"),
            mappings(&package, NFS, VLAN20, None),
            true,
        ),
    )
    .await;
    ok(&op);
    let vm = op.created.unwrap().to_string();
    let d = disks(&server, &vm);
    assert_eq!(server.vdi_digest(&d[0]), server.vdi_digest(DB_VDI));
    // The expanded copy is gone.
    assert_eq!(files_in(&dir.join("pkg")).len(), 3);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_exports_leave_no_file() {
    let server = server().await;
    let h = harness(TransferFaults::default());
    let conn = connect(&h, &server).await;

    // Cancelled mid-transfer.
    server.set_transfer_pace(4096, Duration::from_millis(5));
    let dir = temp_dir();
    let before = start(&h, conn, export_spec(&dir, true, false, false));
    let op = op_when(&h, before, "exporting", |o| {
        matches!(o.step, Some(xen_core::OperationStep::ExportingDisk { .. }))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    h.backend
        .send(Command::CancelOperation { operation: op.id });
    let op = ended(&h, before).await;
    assert!(
        matches!(op.status, OperationStatus::Cancelled),
        "{:?}",
        op.status
    );
    assert_eq!(files_in(&dir), Vec::<String>::new());
    server.set_transfer_pace(16 << 10, Duration::ZERO);

    // The server refuses.
    let dir = temp_dir();
    server.fail_method(
        "http/export_raw_vdi",
        Some(("VDI_IN_USE", &["x", "export"])),
    );
    let op = run(&h, conn, export_spec(&dir, false, false, false)).await;
    failed_with(&op, xen_core::xva_run::errors::EXPORT_VDI_IN_USE);
    assert_eq!(files_in(&dir), Vec::<String>::new());
    server.fail_method("http/export_raw_vdi", Some(("SR_BACKEND_FAILURE_47", &[])));
    let op = run(&h, conn, export_spec(&dir, false, false, false)).await;
    failed_with(&op, "SR_BACKEND_FAILURE_47");
    assert_eq!(files_in(&dir), Vec::<String>::new());
    server.fail_method("http/export_raw_vdi", None);

    // The link drops mid-transfer.
    server.drop_transfer_after(Some(300 << 10));
    let op = run(&h, conn, export_spec(&dir, true, false, false)).await;
    failed(&op);
    assert_eq!(files_in(&dir), Vec::<String>::new());
    server.drop_transfer_after(None);

    // A disk fills up.
    let h2 = harness(TransferFaults {
        disk_full_after: Some(200 << 10),
        ..Default::default()
    });
    let conn2 = connect(&h2, &server).await;
    let op = run(&h2, conn2, export_spec(&dir, false, false, false)).await;
    failed_with(&op, xen_core::xva_run::errors::EXPORT_DISK_FULL);
    assert_eq!(files_in(&dir), Vec::<String>::new());

    // An existing folder is kept, only the files are removed.
    std::fs::create_dir_all(dir.join("pkg")).unwrap();
    std::fs::write(dir.join("pkg").join("mine.txt"), "keep").unwrap();
    server.drop_transfer_after(Some(100 << 10));
    let op = run(&h, conn, export_spec(&dir, false, false, false)).await;
    failed(&op);
    assert_eq!(files_in(&dir.join("pkg")), vec!["mine.txt"]);
    server.drop_transfer_after(None);
    assert!(server.tasks().is_empty(), "{:?}", server.tasks());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_imports_leave_nothing() {
    let server = server().await;
    let h = harness(TransferFaults::default());
    let conn = connect(&h, &server).await;
    let dir = temp_dir();
    let ova_path = exported_ova(&h, conn, &dir).await;
    let package = Package::open(&ova_path).unwrap();
    let before = counts(&server);

    // Cancelled mid-upload.
    server.set_transfer_pace(4096, Duration::from_millis(5));
    let b = start(
        &h,
        conn,
        import_spec(&ova_path, mappings(&package, NFS, VLAN20, None), false),
    );
    let op = op_when(&h, b, "uploading", |o| o.progress.is_some_and(|p| p > 0.05)).await;
    h.backend
        .send(Command::CancelOperation { operation: op.id });
    let op = ended(&h, b).await;
    assert!(
        matches!(op.status, OperationStatus::Cancelled),
        "{:?}",
        op.status
    );
    assert_eq!(counts(&server), before);
    assert!(server.refs("vm_appliance").is_empty(), "no vApp is left");
    server.set_transfer_pace(16 << 10, Duration::ZERO);

    // The server refuses.
    server.fail_method("http/import_raw_vdi", Some(("SR_FULL", &["1", "0"])));
    let op = run(
        &h,
        conn,
        import_spec(&ova_path, mappings(&package, NFS, VLAN20, None), false),
    )
    .await;
    failed_with(&op, "SR_FULL");
    assert_eq!(counts(&server), before);
    assert!(server.refs("vm_appliance").is_empty(), "no vApp is left");
    server.fail_method("http/import_raw_vdi", None);

    // The link drops mid-transfer.
    server.drop_transfer_after(Some(200 << 10));
    let op = run(
        &h,
        conn,
        import_spec(&ova_path, mappings(&package, NFS, VLAN20, None), false),
    )
    .await;
    failed(&op);
    assert_eq!(counts(&server), before);
    assert!(server.refs("vm_appliance").is_empty(), "no vApp is left");
    server.drop_transfer_after(None);

    // The file ends early.
    let h2 = harness(TransferFaults {
        short_read_after: Some(100 << 10),
        ..Default::default()
    });
    let conn2 = connect(&h2, &server).await;
    let op = run(
        &h2,
        conn2,
        import_spec(&ova_path, mappings(&package, NFS, VLAN20, None), false),
    )
    .await;
    failed_with(&op, errors::OVF_FILE_ERROR);
    assert_eq!(counts(&server), before);
    assert!(server.refs("vm_appliance").is_empty(), "no vApp is left");

    // VM.create refused: nothing made either.
    server.fail_method("VM.create", Some(("INTERNAL_ERROR", &["x"])));
    let op = run(
        &h,
        conn,
        import_spec(&ova_path, mappings(&package, NFS, VLAN20, None), false),
    )
    .await;
    failed_with(&op, "INTERNAL_ERROR");
    server.fail_method("VM.create", None);
    assert_eq!(counts(&server), before);
    assert!(server.refs("vm_appliance").is_empty(), "no vApp is left");
    assert!(server.tasks().is_empty(), "{:?}", server.tasks());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The entries of the OVA at `path`: name and bytes.
fn entries_of(path: &Path) -> Vec<(String, Vec<u8>)> {
    ova::index(path)
        .unwrap()
        .into_iter()
        .map(|e| {
            let mut f = std::fs::File::open(path).unwrap();
            std::io::Seek::seek(&mut f, std::io::SeekFrom::Start(e.offset)).unwrap();
            let mut b = Vec::new();
            f.take(e.size).read_to_end(&mut b).unwrap();
            (e.name, b)
        })
        .collect()
}

/// An OVA `name` next to `path` holding `entries`.
fn write_ova(path: &Path, name: &str, entries: &[(String, Vec<u8>)]) -> PathBuf {
    let out = path.with_file_name(name);
    let mut t = ova::TarWriter::new(std::fs::File::create(&out).unwrap());
    for (n, b) in entries {
        t.entry(n, b).unwrap();
    }
    t.finish().unwrap();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manifests_and_signatures_are_checked_first() {
    let server = server().await;
    let h = harness(TransferFaults::default());
    let conn = connect(&h, &server).await;
    let dir = temp_dir();
    let ova_path = exported_ova(&h, conn, &dir).await;
    let before = counts(&server);
    let creates = server.call_count("VM.create");

    let original = entries_of(&ova_path);
    let manifest = original
        .iter()
        .find(|(n, _)| n == "pkg.mf")
        .unwrap()
        .1
        .clone();
    let import = |path: &Path, signature: bool| {
        let package = Package::open(path).unwrap();
        ActionRequest::ImportOvf(Box::new(OvfImport {
            path: path.display().to_string(),
            image: None,
            vms: mappings(&package, NFS, VLAN20, None),
            verify_manifest: true,
            verify_signature: signature,
            start: false,
        }))
    };

    // A corrupt manifest: the disk's digest changed.
    let mut e = original.clone();
    let text = String::from_utf8(manifest.clone()).unwrap();
    let digest = text
        .lines()
        .nth(1)
        .unwrap()
        .rsplit(' ')
        .next()
        .unwrap()
        .to_owned();
    e.iter_mut().find(|(n, _)| n == "pkg.mf").unwrap().1 =
        text.replace(&digest, &"0".repeat(64)).into_bytes();
    let bad = write_ova(&ova_path, "bad1.ova", &e);
    failed_with(
        &run(&h, conn, import(&bad, false)).await,
        errors::OVF_MANIFEST,
    );
    // A manifest line that cannot be read.
    let mut e = original.clone();
    e.iter_mut().find(|(n, _)| n == "pkg.mf").unwrap().1 = b"garbage line\n".to_vec();
    let bad = write_ova(&ova_path, "bad2.ova", &e);
    failed_with(
        &run(&h, conn, import(&bad, false)).await,
        errors::OVF_MANIFEST,
    );
    // A disk whose bytes changed.
    let mut e = original.clone();
    let disk = &mut e.iter_mut().find(|(n, _)| n.ends_with(".vhd")).unwrap().1;
    let n = disk.len();
    disk[n - 600] ^= 1;
    let bad = write_ova(&ova_path, "bad3.ova", &e);
    failed_with(
        &run(&h, conn, import(&bad, false)).await,
        errors::OVF_MANIFEST,
    );
    // An entry the manifest does not list.
    let mut e = original.clone();
    e.push(("notes.txt".into(), b"x".to_vec()));
    let bad = write_ova(&ova_path, "bad4.ova", &e);
    failed_with(
        &run(&h, conn, import(&bad, false)).await,
        errors::OVF_MANIFEST,
    );
    // A signature over another manifest.
    let mut e = original.clone();
    e.push(("pkg.cert".into(), cert(b"another manifest")));
    let bad = write_ova(&ova_path, "bad5.ova", &e);
    assert!(Package::open(&bad).unwrap().has_signature());
    failed_with(
        &run(&h, conn, import(&bad, true)).await,
        errors::OVF_SIGNATURE,
    );
    assert_eq!(counts(&server), before);
    assert_eq!(server.call_count("VM.create"), creates, "nothing was made");

    // Signed over its own manifest: accepted and imported.
    let mut e = original.clone();
    e.push(("pkg.cert".into(), cert(&manifest)));
    let good = write_ova(&ova_path, "good.ova", &e);
    ok(&run(&h, conn, import(&good, true)).await);
    assert_eq!(counts(&server).0, before.0 + 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A `.cert` signing `manifest` with the test key.
fn cert(manifest: &[u8]) -> Vec<u8> {
    use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
    let key = RsaKeyPair::from_pkcs8(include_bytes!("../src/testdata/ovf-sign-key.pk8")).unwrap();
    let mut sig = vec![0u8; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        manifest,
        &mut sig,
    )
    .unwrap();
    let hex: String = sig.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "SHA256(pkg.mf)= {hex}\n{}",
        include_str!("../src/testdata/ovf-sign-cert.pem")
    )
    .into_bytes()
}

fn image_request(path: &Path, name: &str, size: u64, file_size: u64) -> ActionRequest {
    let env = ovf::image_envelope(
        name,
        1,
        256,
        "",
        "",
        size,
        &path.display().to_string(),
        file_size,
    );
    let s = &env.systems[0];
    let hw = ovf::hardware(s).unwrap();
    let mapping = VmMapping {
        system: s.id.clone(),
        name: name.to_owned(),
        affinity: None,
        srs: hw
            .items
            .iter()
            .filter(|r| r.is_disk())
            .map(|r| (r.instance_id.clone(), Ref::new(NFS)))
            .collect(),
        networks: hw
            .items
            .iter()
            .filter(|r| r.resource_type == ovf::resource::NIC)
            .map(|r| (r.instance_id.clone(), Ref::new(VLAN20)))
            .collect(),
    };
    ActionRequest::ImportOvf(Box::new(OvfImport {
        path: path.display().to_string(),
        image: Some(Box::new(env)),
        vms: vec![mapping],
        verify_manifest: false,
        verify_signature: false,
        start: false,
    }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disk_images_become_vms() {
    let server = server().await;
    let h = harness(TransferFaults::default());
    let conn = connect(&h, &server).await;
    let dir = temp_dir();
    // A raw image of 3 MiB with data in two places.
    let mut raw = vec![0u8; 3 << 20];
    raw[..4096].fill(0xAB);
    raw[(2 << 20) + 77] = 9;
    let path = dir.join("disk.img");
    std::fs::write(&path, &raw).unwrap();
    let op = run(
        &h,
        conn,
        image_request(&path, "img-vm", raw.len() as u64, raw.len() as u64),
    )
    .await;
    ok(&op);
    let vm = op.created.unwrap().to_string();
    assert_eq!(field(&server, "vm", &vm, "name_label"), "img-vm");
    assert_eq!(field(&server, "vm", &vm, "memory_static_max"), 256 << 20);
    assert_eq!(field(&server, "vm", &vm, "HVM_boot_params")["order"], "dc");
    let d = disks(&server, &vm);
    assert_eq!(d.len(), 1);
    assert_eq!(field(&server, "vdi", &d[0], "virtual_size"), 3 << 20);
    assert_eq!(
        server.vdi_digest(&d[0]),
        Some(xapi_mock::vhd::content_digest(&raw))
    );
    let vbd = field(&server, "vm", &vm, "VBDs")[0]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(field(&server, "vbd", &vbd, "bootable"), true);
    assert_eq!(
        field(
            &server,
            "vif",
            field(&server, "vm", &vm, "VIFs")[0].as_str().unwrap(),
            "network"
        ),
        VLAN20
    );

    // Exported as an OVA (once the cache has its disk), its disk holds the
    // image's bytes.
    let vm_ref: Ref<xapi::Vm> = Ref::new(&vm);
    h.wait_conn("the disk in the cache", |c| {
        c.model.vms.get(&vm_ref).is_some_and(|v| {
            v.vbds
                .iter()
                .filter_map(|b| c.model.vbds.get(b))
                .any(|b| c.model.vdis.contains_key(&b.vdi))
        })
    })
    .await;
    let out = temp_dir();
    let export = ActionRequest::ExportOvf(Box::new(OvfExport {
        vms: vec![Ref::new(&vm)],
        folder: out.display().to_string(),
        name: "img".into(),
        ova: true,
        compress: false,
        manifest: true,
        eulas: Vec::new(),
        verify: true,
    }));
    ok(&run(&h, conn, export).await);
    let ova_path = out.join("img").join("img.ova");
    let entry = ova::index(&ova_path)
        .unwrap()
        .into_iter()
        .find(|e| e.name.ends_with(".vhd"))
        .unwrap();
    let mut f = std::fs::File::open(&ova_path).unwrap();
    let (sha, size) =
        xen_core::disk_image::vhd_content_sha256(&mut f, entry.offset, entry.size).unwrap();
    assert_eq!(size, raw.len() as u64);
    assert_eq!(
        sha,
        ring::digest::digest(&ring::digest::SHA256, &raw)
            .as_ref()
            .to_vec()
    );
    std::fs::remove_dir_all(&out).unwrap();

    // A fixed VHD: its bytes without the footer.
    let mut vhd = raw.clone();
    vhd.extend_from_slice(&xen_core::disk_image::fixed_vhd_footer(
        raw.len() as u64,
        [3; 16],
    ));
    let vpath = dir.join("disk.vhd");
    std::fs::write(&vpath, &vhd).unwrap();
    let op = run(
        &h,
        conn,
        image_request(&vpath, "vhd-vm", raw.len() as u64, vhd.len() as u64),
    )
    .await;
    ok(&op);
    let d = disks(&server, &op.created.unwrap().to_string());
    assert_eq!(
        server.vdi_digest(&d[0]),
        Some(xapi_mock::vhd::content_digest(&raw))
    );

    // A WIM is refused, nothing made.
    let before = counts(&server);
    let mut wim = b"MSWIM\0\0\0".to_vec();
    wim.resize(1 << 20, 0);
    let kpath = dir.join("disk.img");
    std::fs::write(&kpath, &wim).unwrap();
    let op = run(&h, conn, image_request(&kpath, "wim-vm", 1 << 20, 1 << 20)).await;
    failed_with(&op, errors::OVF_UNSUPPORTED_DISK);
    assert_eq!(counts(&server), before);
    assert!(vm_named(&server, "wim-vm").is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

// ---- disks of other hypervisors -----------------------------------------------------------

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

/// Unpacks the disk fixture `name` into `dir`.
fn unpack(name: &str, dir: &Path) -> PathBuf {
    let packed = std::fs::File::open(fixtures().join(format!("disks/{name}.gz"))).unwrap();
    let out = dir.join(name);
    let mut to = std::fs::File::create(&out).unwrap();
    std::io::copy(&mut flate2::read::GzDecoder::new(packed), &mut to).unwrap();
    out
}

fn bytes_of(name: &str) -> Vec<u8> {
    let dir = temp_dir();
    let bytes = std::fs::read(unpack(name, &dir)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    bytes
}

/// What the disk in `path` holds, and its digest as the server gives it.
async fn content(path: &Path) -> (Vec<u8>, String) {
    let disk = xen_core::disk::open_file(path).await.unwrap();
    let size = disk.virtual_size() as usize;
    let raw = disk.read_at(0, size).await.unwrap().to_vec();
    let digest = xapi_mock::vhd::content_digest(&raw);
    (raw, digest)
}

/// The refused disk's file, problem and detail.
fn unreadable(op: &Operation) -> Vec<String> {
    failed_with(op, errors::DISK_UNREADABLE);
    let OperationStatus::Failed(xen_core::OperationFailure::Xapi(e)) = &op.status else {
        panic!("{:?}", op.status);
    };
    let xapi::Error::Api { params, .. } = &**e else {
        panic!("{e}");
    };
    params.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_disk_format_is_converted_on_its_way() {
    let server = server().await;
    let h = spawn(BackendOptions {
        transfer_buffer: 256 << 10,
        ..common::fast_options(memory_store().0)
    });
    let conn = connect(&h, &server).await;
    let dir = temp_dir();
    unpack("flat-flat.vmdk", &dir);
    unpack("split-flat-f001.vmdk", &dir);
    let manifest = std::fs::read_to_string(fixtures().join("disks/manifest.txt")).unwrap();
    let mut tried = 0;
    for line in manifest.lines().filter(|l| l.starts_with("sha256 ")) {
        let [_, sha, size, name] = line.split(' ').collect::<Vec<_>>()[..] else {
            panic!("{line}");
        };
        let size: u64 = size.parse().unwrap();
        let path = unpack(name, &dir);
        // The bytes QEMU reads, by the manifest.
        let (raw, digest) = content(&path).await;
        let ours = ring::digest::digest(&ring::digest::SHA256, &raw);
        assert_eq!(xen_core::ovf_package::hex(ours.as_ref()), sha, "{name}");

        let op = run(&h, conn, image_request(&path, name, size, 1)).await;
        ok(&op);
        assert_eq!(op.progress, Some(1.0));
        let d = disks(&server, &op.created.unwrap().to_string());
        assert_eq!(server.vdi_digest(&d[0]), Some(digest), "{name}");
        assert_eq!(
            field(&server, "vdi", &d[0], "virtual_size"),
            size.next_multiple_of(1 << 20),
            "{name}"
        );
        tried += 1;
    }
    assert!(tried >= 20, "{tried}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A qcow2 disk of 1 GiB with one cluster of data, at 5 * 64 KiB.
fn sparse_qcow2() -> Vec<u8> {
    const CLUSTER: usize = 64 << 10;
    let mut f = vec![0u8; 4 * CLUSTER];
    let mut put = |at: usize, b: &[u8]| f[at..at + b.len()].copy_from_slice(b);
    put(0, b"QFI\xfb\0\0\0\x02");
    put(20, &16u32.to_be_bytes());
    put(24, &(1u64 << 30).to_be_bytes());
    // Two L1 entries; the second table is a hole.
    put(36, &2u32.to_be_bytes());
    put(40, &(CLUSTER as u64).to_be_bytes());
    let copied = 1u64 << 63;
    put(CLUSTER, &((2 * CLUSTER as u64) | copied).to_be_bytes());
    put(
        2 * CLUSTER + 5 * 8,
        &((3 * CLUSTER as u64) | copied).to_be_bytes(),
    );
    put(3 * CLUSTER, &[0x5A; CLUSTER]);
    f
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn large_sparse_disks_send_only_their_data() {
    let server = server().await;
    let h = harness(TransferFaults::default());
    let conn = connect(&h, &server).await;
    let dir = temp_dir();
    let path = unpack("split.vmdk", &dir);
    unpack("split-s001.vmdk", &dir);
    let before = counts(&server);
    let size = 2_150_629_376;

    // One of its files is not there: it is named.
    let op = run(&h, conn, image_request(&path, "split", size, 1)).await;
    assert_eq!(
        unreadable(&op),
        ["split.vmdk", "missing_extent", "split-s002.vmdk"]
    );
    assert_eq!(counts(&server), before);

    unpack("split-s002.vmdk", &dir);
    sends_only_its_data(&h, conn, &server, &path, size).await;
    let path = unpack("chunks.vhdx", &dir);
    sends_only_its_data(&h, conn, &server, &path, 4_305_453_056).await;
    let path = dir.join("one.qcow2");
    std::fs::write(&path, sparse_qcow2()).unwrap();
    sends_only_its_data(&h, conn, &server, &path, 1 << 30).await;
    std::fs::remove_dir_all(&dir).unwrap();
}

async fn sends_only_its_data(
    h: &common::Harness,
    conn: ConnectionId,
    server: &MockServer,
    path: &Path,
    size: u64,
) {
    let op = run(h, conn, image_request(path, "sparse", size, 1)).await;
    ok(&op);
    let d = disks(server, &op.created.unwrap().to_string());
    assert_eq!(
        field(server, "vdi", &d[0], "virtual_size"),
        size.next_multiple_of(1 << 20)
    );
    let sent = server.vdi_received(&d[0]).unwrap();
    assert!(sent < 32 << 20, "{sent}");
    let disk = xen_core::disk::open_file(path).await.unwrap();
    let mut expected = std::collections::BTreeMap::new();
    let mut at = 0;
    while at < size {
        let run = disk.run_at(at, size - at).await.unwrap();
        if run.allocated {
            let end = (at + run.len).min(size);
            let mut chunk = at / 65536 * 65536;
            while chunk < end {
                let n = (size - chunk).min(65536) as usize;
                let mut b = disk.read_at(chunk, n).await.unwrap().to_vec();
                b.resize(65536, 0);
                if b.iter().any(|x| *x != 0) {
                    expected.insert(chunk, b);
                }
                chunk += 65536;
            }
        }
        at += run.len;
    }
    assert!(!expected.is_empty());
    assert_eq!(
        server.vdi_digest(&d[0]),
        Some(xapi_mock::vhd::digest(&expected))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disks_that_cannot_be_converted_say_why_and_leave_nothing() {
    let server = server().await;
    let h = harness(TransferFaults::default());
    let conn = connect(&h, &server).await;
    let dir = temp_dir();
    let before = counts(&server);
    for (name, why) in [
        ("parent.vmdk", "vmdk_parent"),
        ("backing.qcow2", "qcow2_backing"),
        ("aes.qcow2", "qcow2_encrypted"),
        ("luks.qcow2", "qcow2_encrypted"),
        ("external.qcow2", "qcow2_external_data"),
        ("v1.qcow", "unsupported"),
    ] {
        let path = unpack(name, &dir);
        let op = run(&h, conn, image_request(&path, "x", 1 << 20, 1)).await;
        let params = unreadable(&op);
        assert_eq!(params[..2], [name, why]);
        // The source page finds the same.
        let xapi::Error::Api { params: found, .. } =
            xen_core::ovf_rules::inspect_image(&path).unwrap_err()
        else {
            panic!("{name}");
        };
        assert_eq!(found, params);
        assert_eq!(counts(&server), before, "{name}");
    }

    // Cut short: found while it is read, before or after the VDI is made.
    for name in ["stream.vmdk", "sparse.vmdk", "v3.qcow2", "dynamic.vhdx"] {
        let bytes = bytes_of(name);
        let path = dir.join(name);
        std::fs::write(&path, &bytes[..bytes.len() * 2 / 3]).unwrap();
        let op = run(&h, conn, image_request(&path, "x", 6 << 20, 1)).await;
        assert_eq!(unreadable(&op)[..2], [name, "corrupt"]);
        assert_eq!(counts(&server), before, "{name}");
    }

    // Cancelled and failing uploads.
    let path = unpack("sparse.vmdk", &dir);
    let request = || image_request(&path, "x", 6 << 20, 1);
    server.set_transfer_pace(4096, Duration::from_millis(5));
    let b = start(&h, conn, request());
    let op = op_when(&h, b, "uploading", |o| {
        matches!(o.step, Some(xen_core::OperationStep::ImportingDisk { .. }))
            && o.progress.is_some_and(|p| p > 0.35)
    })
    .await;
    h.backend
        .send(Command::CancelOperation { operation: op.id });
    let op = ended(&h, b).await;
    assert!(matches!(op.status, OperationStatus::Cancelled));
    assert_eq!(counts(&server), before);
    server.set_transfer_pace(16 << 10, Duration::ZERO);
    server.fail_method("http/import_raw_vdi", Some(("SR_FULL", &["1", "0"])));
    failed_with(&run(&h, conn, request()).await, "SR_FULL");
    assert_eq!(counts(&server), before);
    server.fail_method("http/import_raw_vdi", None);
    server.drop_transfer_after(Some(200 << 10));
    failed(&run(&h, conn, request()).await);
    assert_eq!(counts(&server), before);
    assert!(server.tasks().is_empty(), "{:?}", server.tasks());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An OVA as vSphere exports it: the descriptor, the disks, the manifest.
fn vsphere_ova(dir: &Path) -> PathBuf {
    let xml = std::fs::read(fixtures().join("ovf/vsphere.ovf")).unwrap();
    let mut entries = vec![("files-01.ovf".to_owned(), xml)];
    for (file, fixture) in [
        ("disk-1.vmdk", "stream.vmdk"),
        ("disk-10.vmdk", "zeroed-grain.vmdk"),
        ("disk-3.vmdk", "sparse.vmdk"),
        ("disk-4.vmdk", "stream.vmdk"),
        ("disk-5.vmdk", "stream.vmdk"),
    ] {
        entries.push((file.to_owned(), bytes_of(fixture)));
    }
    let manifest: String = entries
        .iter()
        .map(|(n, b)| {
            let sha = ring::digest::digest(&ring::digest::SHA256, b);
            format!(
                "{}\n",
                xen_core::ovf_package::manifest_line(n, sha.as_ref())
            )
        })
        .collect();
    entries.push(("files-01.mf".to_owned(), manifest.into_bytes()));
    write_ova(&dir.join("x"), "files-01.ova", &entries)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_vsphere_package_keeps_its_vm() {
    let server = server().await;
    // The template of its guest.
    let mut template = server.record("vm", "OpaqueRef:vm-template-debian").unwrap();
    template["name_label"] = json!("Windows Server 2019 (64-bit)");
    template["uuid"] = json!("5e0a7d5e-0000-4000-8000-000000002019");
    template["platform"] =
        json!({"viridian": "true", "device_id": "0002", "cores-per-socket": "1"});
    template["VBDs"] = json!([]);
    template["VIFs"] = json!([]);
    server.add_object("vm", "OpaqueRef:vm-template-w2019", template);
    let h = spawn(BackendOptions {
        transfer_buffer: 256 << 10,
        ..common::fast_options(memory_store().0)
    });
    let conn = connect(&h, &server).await;
    let dir = temp_dir();
    let ova_path = vsphere_ova(&dir);
    let package = Package::open(&ova_path).unwrap();
    let converted = xen_core::ovf_rules::converted_disks(&package).unwrap();
    assert_eq!(converted.len(), 5);
    assert_eq!(converted[0].virtual_size, 6_292_992);
    let before = counts(&server);

    let op = run(
        &h,
        conn,
        import_spec(&ova_path, mappings(&package, NFS, VLAN20, None), true),
    )
    .await;
    ok(&op);
    let vm = op.created.clone().unwrap().to_string();
    let rec = server.record("vm", &vm).unwrap();
    assert_eq!(rec["name_label"], "files-01");
    assert_eq!(rec["name_description"], "The file server");
    assert_eq!(rec["VCPUs_max"], 4);
    assert_eq!(rec["VCPUs_at_startup"], 4);
    assert_eq!(rec["memory_static_max"], 4i64 << 30);
    assert_eq!(rec["HVM_boot_policy"], "BIOS order");
    assert_eq!(rec["HVM_boot_params"]["firmware"], "uefi");
    assert_eq!(rec["platform"]["secureboot"], "true");
    assert_eq!(rec["platform"]["cores-per-socket"], "2");
    assert_eq!(rec["platform"]["viridian"], "true");
    assert_eq!(rec["platform"]["device_id"], "0002");

    // Disks in order, the DVD drive at 3.
    let mut drives: Vec<(String, String, bool, String)> = rec["VBDs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            let b = server.record("vbd", b.as_str().unwrap()).unwrap();
            let name = b["VDI"]
                .as_str()
                .and_then(|v| server.field("vdi", v, "name_label"))
                .and_then(|n| n.as_str().map(str::to_owned))
                .unwrap_or_default();
            (
                b["userdevice"].as_str().unwrap().to_owned(),
                b["type"].as_str().unwrap().to_owned(),
                b["bootable"].as_bool().unwrap(),
                name,
            )
        })
        .collect();
    drives.sort();
    let want = [
        ("0", "Disk", true, "Hard disk 1"),
        ("1", "Disk", false, "Hard disk 2"),
        ("2", "Disk", false, "Hard disk 3"),
        ("3", "CD", false, ""),
        ("4", "Disk", false, "Hard disk 4"),
        ("5", "Disk", false, "Hard disk 5"),
    ]
    .map(|(d, t, b, n)| (d.to_owned(), t.to_owned(), b, n.to_owned()));
    assert_eq!(drives, want);
    // The first two hold what their files do.
    let digest_of = |name: &str| {
        let vdi = disks(&server, &vm)
            .into_iter()
            .find(|v| field(&server, "vdi", v, "name_label") == name)
            .unwrap();
        server.vdi_digest(&vdi).unwrap()
    };
    let stream = content(&unpack("stream.vmdk", &dir)).await.1;
    let zeroed = content(&unpack("zeroed-grain.vmdk", &dir)).await.1;
    assert_ne!(stream, zeroed);
    assert_eq!(digest_of("Hard disk 1"), stream);
    assert_eq!(digest_of("Hard disk 2"), zeroed);
    // The interfaces: the given MAC, and one of the server's.
    let macs: Vec<Value> = rec["VIFs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| field(&server, "vif", v.as_str().unwrap(), "MAC"))
        .collect();
    assert_eq!(macs.len(), 2);
    assert!(macs.contains(&json!("00:50:56:00:00:01")), "{macs:?}");
    assert_eq!(counts(&server).0, before.0 + 1);

    // A descriptor that names another format than the file has.
    let mut entries = entries_of(&ova_path);
    entries[1].1 = bytes_of("v3.qcow2");
    entries.pop();
    let wrong = write_ova(&ova_path, "wrong.ova", &entries);
    let package = Package::open(&wrong).unwrap();
    assert!(
        xen_core::ovf_rules::converted_disks(&package)
            .unwrap_err()
            .is_api(errors::OVF_DISK_FORMAT)
    );
    let before = counts(&server);
    let op = run(
        &h,
        conn,
        import_spec(&wrong, mappings(&package, NFS, VLAN20, None), false),
    )
    .await;
    failed_with(&op, errors::OVF_DISK_FORMAT);
    assert_eq!(counts(&server), before);
    std::fs::remove_dir_all(&dir).unwrap();
}
