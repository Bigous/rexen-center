//! Import from VMware: powered-off VMs of an ESXi host or a vCenter, pulled
//! straight into a pool. Nothing is changed on the VMware side, and nothing
//! is written to this computer's disk.
//!
//! The wizard makes a [`SourceHandle`] / [`SourceLink`] pair with [`pair`]
//! and gives the link to the backend
//! ([`Command::ConnectVmware`](crate::Command::ConnectVmware)), which logs
//! in and lists the VMs. The [`Source`] it gets holds the session: it is
//! logged out when an import ends, when the last copy is dropped, and when
//! the backend stops.
//!
//! The import ([`ActionRequest::ImportVmware`](crate::ActionRequest)) is
//! one operation. Each VM is looked at again, made with `VM.create`, hidden
//! until it is whole; its disks are read over HTTPS and sent as VHDs made on
//! the way ([`crate::disk_upload`]). A VM that fails or is cancelled is
//! destroyed with its disks. After the first failure the [`Control`], shared
//! with the wizard, asks once whether to go on with the VMs not started yet.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::Notify;
use vmware_import::{
    Client, DatastoreDisk, DiskProblem, Error as SourceError, Fingerprint, Ineligible, Inventory,
};
use xapi::{Host, Network, Ref, Session, Sr, Vdi, Vm};

use crate::actions::{ActionRequest, VmAction};
use crate::backend::{Command, ConnectionId, OperationId, Password, Shared};
use crate::backup_run::{begin_cancellable, undo};
use crate::disk::{BoxFuture, ByteSource, DiskReader};
use crate::disk_upload::{DiskData, NewDisk, Report, UploadEvent, Uploader};
use crate::model::ConnectionModel;
use crate::operations::{OperationStep, TaskOutcome};
use crate::provisioning::BootMode;
use crate::storage_run::model;
use crate::xva_run::CancelFlag;

/// The errors this module reports itself (worded by the UI).
pub mod errors {
    /// The vSphere server; params: the key and details of
    /// [`error_parts`](super::error_parts).
    pub const SOURCE: &str = "XENADMIN_VMWARE_SOURCE";
    /// A VM that cannot be imported, or not any more; params: the key and
    /// details of [`reason_parts`](super::reason_parts).
    pub const INELIGIBLE: &str = "XENADMIN_VMWARE_INELIGIBLE";
    /// It was started or got a snapshot while its disks were read; params:
    /// as above.
    pub const CHANGED: &str = "XENADMIN_VMWARE_CHANGED";
    /// Several VMs were to be imported; params: how many failed, of how
    /// many, the first one, then its error: a code and its parameters, or a
    /// text.
    pub const VMS_FAILED: &str = "XENADMIN_VMWARE_VMS_FAILED";
}

/// How long the backend waits for a logout when it stops.
const LAST_LOGOUT: Duration = Duration::from_secs(3);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failed(code: &str, params: &[&str]) -> TaskOutcome {
    TaskOutcome::Failed(crate::storage::client_error(code, params))
}

// ---- the source -----------------------------------------------------------------------

/// A session on a vSphere server and the VMs it listed. Two copies are equal
/// when they are the same session's same list.
#[derive(Clone)]
pub struct Source(Arc<SourceData>);

struct SourceData {
    /// As the user wrote it.
    address: String,
    client: Client,
    inventory: Inventory,
}

impl Source {
    pub fn address(&self) -> &str {
        &self.0.address
    }

    /// Such as `VMware ESXi 8.0.2 build-22380479`.
    pub fn product(&self) -> &str {
        &self.0.client.about().full_name
    }

    pub fn inventory(&self) -> &Inventory {
        &self.0.inventory
    }

    /// A VM of the inventory.
    pub fn vm(&self, moref: &str) -> Option<&vmware_import::Vm> {
        self.0.inventory.vms.iter().find(|v| v.moref == moref)
    }
}

impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Source")
            .field("vms", &self.0.inventory.vms.len())
            .finish_non_exhaustive()
    }
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Source {}

impl Hash for Source {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

/// Where connecting is.
#[derive(Debug, Clone, Default)]
pub enum SourceState {
    /// Connecting and logging in.
    #[default]
    Connecting,
    /// Reading the list of VMs.
    Listing,
    /// The certificate is not trusted: show the fingerprint, and connect
    /// again with it when the user accepts it. No password was sent.
    Untrusted {
        host: String,
        fingerprint: Fingerprint,
        /// The one trusted before, when it changed.
        previous: Option<Fingerprint>,
    },
    Failed(Arc<SourceError>),
    Ready(Source),
}

#[derive(Default)]
struct LinkShared {
    state: Mutex<SourceState>,
    closed: CancelFlag,
}

/// The wizard's side of connecting. Dropping it gives up.
pub struct SourceHandle(Arc<LinkShared>);

/// The backend's side.
pub struct SourceLink(Arc<LinkShared>);

/// A new handle and its link.
pub fn pair() -> (SourceHandle, SourceLink) {
    let shared = Arc::<LinkShared>::default();
    (SourceHandle(shared.clone()), SourceLink(shared))
}

impl SourceHandle {
    pub fn state(&self) -> SourceState {
        lock(&self.0.state).clone()
    }
}

impl Drop for SourceHandle {
    fn drop(&mut self) {
        self.0.closed.cancel();
    }
}

impl std::fmt::Debug for SourceHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SourceHandle")
    }
}

impl std::fmt::Debug for SourceLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SourceLink")
    }
}

/// Where to connect to.
#[derive(Debug)]
pub enum SourceTarget {
    /// Log in.
    Login {
        address: String,
        username: String,
        password: Password,
        /// The certificate the user accepted just now; it is remembered with
        /// the other known servers.
        trust: Option<Fingerprint>,
    },
    /// List the VMs again, with the session of this one.
    Again(Source),
}

/// Logs in and lists the VMs, until the handle is dropped.
pub(crate) async fn connect(shared: Arc<Shared>, target: SourceTarget, link: SourceLink) {
    let repaint = shared.repaint_fn();
    let set = |state: SourceState| {
        *lock(&link.0.state) = state;
        repaint();
    };
    let store = shared.options.store.clone();
    let authority = match &target {
        SourceTarget::Login { address, .. } => xapi::Endpoint::parse(address.trim()).ok(),
        SourceTarget::Again(_) => None,
    }
    .map(|e| e.authority());
    let work = async {
        let (address, client) = match target {
            SourceTarget::Login {
                address,
                username,
                password,
                trust,
            } => {
                let address = address.trim().to_owned();
                let known = authority.as_ref().and_then(|a| store.trust().get(a));
                let password = password.expose().into();
                let client =
                    Client::connect(&address, &username, password, trust.or(known)).await?;
                if let (Some(a), Some(accepted)) = (&authority, trust) {
                    store.trust_certificate(a, accepted);
                }
                (address, client)
            }
            SourceTarget::Again(s) => (s.0.address.clone(), s.0.client.clone()),
        };
        set(SourceState::Listing);
        let inventory = client.inventory().await?;
        let data = Arc::new(SourceData {
            address,
            client,
            inventory,
        });
        shared.remember_vmware(&data);
        Ok(Source(data))
    };
    let result = tokio::select! {
        r = work => r,
        () = link.0.closed.wait() => return,
    };
    set(match result {
        Ok(source) => SourceState::Ready(source),
        Err(SourceError::UntrustedCertificate { host, fingerprint }) => SourceState::Untrusted {
            previous: authority.and_then(|a| store.trust().get(&a)),
            host,
            fingerprint,
        },
        Err(e) => {
            tracing::info!(error = %e, "the vSphere server could not be listed");
            SourceState::Failed(Arc::new(e))
        }
    });
}

/// The sessions still open, for the backend to log out when it stops.
#[derive(Default)]
pub(crate) struct OpenSources(Mutex<Vec<std::sync::Weak<SourceData>>>);

impl Shared {
    fn remember_vmware(&self, source: &Arc<SourceData>) {
        let mut open = lock(&self.vmware.0);
        open.retain(|s| s.strong_count() > 0);
        open.push(Arc::downgrade(source));
    }

    /// Logs out of every vSphere server.
    pub(crate) async fn close_vmware(&self) {
        let open: Vec<_> = lock(&self.vmware.0)
            .drain(..)
            .filter_map(|s| s.upgrade())
            .collect();
        let mut logouts = tokio::task::JoinSet::new();
        for source in open {
            logouts.spawn(async move { source.client.logout().await });
        }
        let _ = tokio::time::timeout(LAST_LOGOUT, logouts.join_all()).await;
    }
}

// ---- what is wrong --------------------------------------------------------------------

/// A stable name of why a VM cannot be imported and its details, for a
/// window that words it itself.
pub fn reason_parts(reason: &Ineligible) -> (&'static str, Vec<String>) {
    use Ineligible as I;
    let disk = |d: &String| vec![d.clone()];
    match reason {
        I::PoweredOn => ("powered_on", vec![]),
        I::Suspended => ("suspended", vec![]),
        I::PowerStateUnknown => ("power_unknown", vec![]),
        I::Template => ("template", vec![]),
        I::Unreachable { state } => ("unreachable", vec![state.clone()]),
        I::SettingsUnreadable => ("settings_unreadable", vec![]),
        I::HasSnapshots => ("snapshots", vec![]),
        I::DiskHasParent { disk: d } => ("disk_parent", disk(d)),
        I::RawDevice { disk: d } => ("disk_raw", disk(d)),
        I::IndependentDisk { disk: d } => ("disk_independent", disk(d)),
        I::SharedDisk { disk: d } => ("disk_shared", disk(d)),
        I::EncryptedDisk { disk: d } => ("disk_encrypted", disk(d)),
        I::UnreadableFormat { disk, format } => ("disk_format", vec![disk.clone(), format.clone()]),
        I::ObjectStorage {
            disk,
            datastore_type,
        } => ("disk_object", vec![disk.clone(), datastore_type.clone()]),
        I::DatastoreUnknown { disk: d } => ("disk_datastore", disk(d)),
        I::BadSize { disk: d } => ("disk_size", disk(d)),
    }
}

/// The same of a failure of the vSphere server.
pub fn error_parts(e: &SourceError) -> (&'static str, Vec<String>) {
    use SourceError as E;
    let text = |s: &String| vec![s.clone()];
    match e {
        E::InvalidAddress(why) => ("address", text(why)),
        E::UntrustedCertificate { host, .. } => ("certificate", text(host)),
        E::TlsSetup(why) => ("connection", text(why)),
        E::Transport(_) | E::ClosedEarly => ("connection", vec![e.to_string()]),
        E::Timeout => ("timeout", vec![]),
        E::NotVsphere(_) => ("not_vsphere", vec![]),
        E::UnsupportedVersion { version } => ("version", text(version)),
        E::WrongLogin => ("login", vec![]),
        E::NoPermission { privilege } => {
            ("permission", vec![privilege.clone().unwrap_or_default()])
        }
        E::SessionExpired => ("session", vec![]),
        E::FileNotFound { file } => ("file_missing", text(file)),
        E::FileChanged { file } => ("file_changed", text(file)),
        E::Interrupted { file, last, .. } => ("interrupted", vec![file.clone(), last.to_string()]),
        E::UnsupportedDisk { file, problem } => match problem {
            DiskProblem::HasParent => ("disk_parent", text(file)),
            DiskProblem::Encrypted => ("disk_encrypted", text(file)),
            other => ("disk", vec![file.clone(), other.to_string()]),
        },
        E::Fault { .. }
        | E::ResponseTooLarge(_)
        | E::Protocol(_)
        | E::BadDatastorePath(_)
        | E::Http { .. }
        | E::RangeIgnored { .. } => ("other", vec![e.to_string()]),
    }
}

fn parts_failure(code: &str, (key, details): (&'static str, Vec<String>)) -> TaskOutcome {
    let params: Vec<&str> = std::iter::once(key)
        .chain(details.iter().map(String::as_str))
        .collect();
    failed(code, &params)
}

fn source_failure(e: &SourceError) -> TaskOutcome {
    parts_failure(errors::SOURCE, error_parts(e))
}

// ---- the request ----------------------------------------------------------------------

/// A VM to import.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VmSpec {
    /// Which VM of [`VmwareImport::source`].
    pub moref: String,
    /// The SR of each disk, by the disk's device key.
    pub srs: Vec<(i32, Ref<Sr>)>,
    pub boot: BootMode,
    /// The template whose platform settings the new VM gets.
    pub template: Option<Ref<Vm>>,
}

/// Import from VMware.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VmwareImport {
    pub source: Source,
    pub vms: Vec<VmSpec>,
    /// The network of each port group, by name. The interfaces of one that
    /// is missing are left out.
    pub networks: Vec<(String, Ref<Network>)>,
    pub keep_macs: bool,
    pub affinity: Option<Ref<Host>>,
    pub start: bool,
    /// How many VMs are copied at the same time.
    pub at_once: usize,
    /// Made with [`Control::new`] for this import alone.
    pub control: Control,
}

impl VmwareImport {
    /// Whether a VM gets an (empty) vTPM: it had one, it starts with UEFI,
    /// and the pool allows them.
    pub fn makes_vtpm(&self, m: &ConnectionModel, vm: &VmSpec) -> bool {
        vm.boot != BootMode::Bios
            && crate::provisioning::vtpm_allowed(m)
            && self.source.vm(&vm.moref).is_some_and(|v| v.vtpm)
    }

    pub(crate) fn rbac_methods(&self) -> Vec<&'static str> {
        let mut m = vec![
            "task.create",
            "vm.create",
            "vm.destroy",
            "vm.remove_from_other_config",
            "vdi.create",
            "vdi.destroy",
            "vbd.create",
            "vif.create",
            "http/put_import_raw_vdi",
        ];
        let vtpm = |v: &VmSpec| self.source.vm(&v.moref).is_some_and(|s| s.vtpm);
        if self.vms.iter().any(vtpm) {
            m.push("vtpm.create");
        }
        if self.start {
            m.push("vm.start");
        }
        m
    }
}

/// The boot mode a VM had.
pub fn boot_mode_of(vm: &vmware_import::Vm) -> BootMode {
    match (vm.firmware, vm.secure_boot) {
        (vmware_import::Firmware::Bios, _) => BootMode::Bios,
        (vmware_import::Firmware::Efi, false) => BootMode::Uefi,
        (vmware_import::Firmware::Efi, true) => BootMode::UefiSecure,
    }
}

// ---- progress and the question ----------------------------------------------------------

/// What the import of a VM is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmStep {
    /// Looking at the source VM and opening its disks.
    Checking,
    Creating,
    /// Finding the data of disk `disk` of `disks`.
    Reading {
        disk: usize,
        disks: usize,
    },
    Copying {
        disk: usize,
        disks: usize,
    },
    Finishing,
    /// Destroying what was made.
    Removing,
}

#[derive(Debug, Clone)]
pub enum VmStatus {
    /// Its turn has not come.
    Waiting,
    Running(VmStep),
    Done(Ref<Vm>),
    Failed(Arc<xapi::Error>),
    Cancelled,
    /// Never started: the user stopped after a failure, or cancelled.
    Skipped,
}

impl VmStatus {
    pub fn is_over(&self) -> bool {
        !matches!(self, Self::Waiting | Self::Running(_))
    }
}

/// Where the import of a VM is.
#[derive(Debug, Clone)]
pub struct VmProgress {
    /// Its name on the pool, once chosen.
    pub name: String,
    /// From 0 to 1.
    pub fraction: f64,
    pub status: VmStatus,
}

/// Asked after the first failure.
#[derive(Debug, Clone)]
pub struct Question {
    pub vm: String,
    pub error: Arc<xapi::Error>,
    /// The VMs not started yet.
    pub left: usize,
}

#[derive(Debug, Default)]
struct ControlData {
    vms: Vec<VmProgress>,
    question: Option<Question>,
    answer: Option<bool>,
    ended: bool,
}

/// What the wizard and the running import share.
#[derive(Debug, Clone)]
pub struct Control(Arc<ControlShared>);

#[derive(Debug)]
struct ControlShared {
    data: Mutex<ControlData>,
    answered: Notify,
}

impl PartialEq for Control {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Control {}

impl Hash for Control {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Control {
    /// For VMs with these names, in the order of [`VmwareImport::vms`].
    pub fn new(names: impl IntoIterator<Item = String>) -> Self {
        let vms = names.into_iter().map(|name| VmProgress {
            name,
            fraction: 0.0,
            status: VmStatus::Waiting,
        });
        Self(Arc::new(ControlShared {
            data: Mutex::new(ControlData {
                vms: vms.collect(),
                ..ControlData::default()
            }),
            answered: Notify::new(),
        }))
    }

    pub fn vms(&self) -> Vec<VmProgress> {
        lock(&self.0.data).vms.clone()
    }

    /// The question waiting for [`Control::answer`].
    pub fn question(&self) -> Option<Question> {
        lock(&self.0.data).question.clone()
    }

    /// Whether to go on with the VMs not started yet.
    pub fn answer(&self, go_on: bool) {
        let mut d = lock(&self.0.data);
        if d.question.take().is_some() {
            d.answer = Some(go_on);
            self.0.answered.notify_one();
        }
    }

    /// The import has ended, or was given up before it began (this is the
    /// only copy left of the request's control).
    pub fn is_over(&self) -> bool {
        lock(&self.0.data).ended || Arc::strong_count(&self.0) == 1
    }

    fn update(&self, index: usize, f: impl FnOnce(&mut VmProgress)) {
        if let Some(vm) = lock(&self.0.data).vms.get_mut(index) {
            f(vm);
        }
    }

    fn ask(&self, question: Question) {
        lock(&self.0.data).question = Some(question);
    }

    async fn answered(&self) -> bool {
        loop {
            let answered = self.0.answered.notified();
            if let Some(go_on) = lock(&self.0.data).answer {
                return go_on;
            }
            answered.await;
        }
    }

    fn end(&self) {
        let mut d = lock(&self.0.data);
        d.question = None;
        d.ended = true;
        for vm in &mut d.vms {
            match vm.status {
                VmStatus::Waiting => vm.status = VmStatus::Skipped,
                // The connection was closed under it.
                VmStatus::Running(_) => vm.status = VmStatus::Cancelled,
                _ => {}
            }
        }
    }
}

/// Ends the control however the import ends.
struct EndOnDrop(Control);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.end();
    }
}

// ---- the import -----------------------------------------------------------------------

struct Ctx {
    shared: Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    session: Session,
    cancel: Arc<CancelFlag>,
    spec: VmwareImport,
    names: Vec<String>,
    /// The percentages last shown.
    shown: Mutex<Vec<u32>>,
}

impl Ctx {
    fn model(&self) -> Arc<ConnectionModel> {
        model(&self.shared, self.connection)
    }

    fn step(&self, index: usize, step: VmStep) {
        self.spec
            .control
            .update(index, |v| v.status = VmStatus::Running(step));
        self.show();
    }

    fn progress(&self, index: usize, fraction: f64) {
        self.spec.control.update(index, |v| v.fraction = fraction);
        let percent = (fraction * 100.0) as u32;
        if std::mem::replace(&mut lock(&self.shown)[index], percent) != percent {
            self.show();
        }
    }

    /// The operation's progress and step.
    fn show(&self) {
        let vms = self.spec.control.vms();
        let count = vms.len().max(1);
        let sum: f64 = vms
            .iter()
            .map(|v| if v.status.is_over() { 1.0 } else { v.fraction })
            .sum();
        let current = vms
            .iter()
            .filter(|v| matches!(v.status, VmStatus::Running(_)))
            .map(|v| (v.name.clone(), ((v.fraction * 100.0) as u32).min(99)))
            .collect();
        let done = vms.iter().filter(|v| v.status.is_over()).count();
        self.shared.update_operation(self.op, |o| {
            o.progress = Some((sum / count as f64).min(1.0));
            o.step = Some(OperationStep::ImportingVmware {
                current,
                done,
                count,
            });
        });
    }

    /// `work`, unless the user cancels first.
    async fn unless_cancelled<T>(
        &self,
        work: impl Future<Output = Result<T, SourceError>>,
    ) -> Result<T, TaskOutcome> {
        tokio::select! {
            r = work => r.map_err(|e| source_failure(&e)),
            () = self.cancel.wait() => Err(TaskOutcome::Cancelled),
        }
    }
}

pub(crate) async fn run(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    session: &Session,
    spec: &VmwareImport,
) -> TaskOutcome {
    let _end = EndOnDrop(spec.control.clone());
    let cancel = begin_cancellable(shared, op);
    let outcome = run_vms(shared, connection, op, session, cancel, spec).await;
    shared.unregister_transfer(op);
    if let Err(e) = spec.source.0.client.logout().await {
        tracing::debug!(error = %e, "logging out of the vSphere server failed");
    }
    outcome
}

/// Names no VM of the pool has, all different.
fn free_names(m: &ConnectionModel, wanted: impl Iterator<Item = String>) -> Vec<String> {
    let taken: HashSet<&str> = m.vms.values().map(|v| v.name_label.as_str()).collect();
    let mut out: Vec<String> = Vec::new();
    for name in wanted {
        let free = std::iter::once(name.clone())
            .chain((1..).map(|i| format!("{name} ({i})")))
            .find(|n| !taken.contains(n.as_str()) && !out.contains(n));
        out.extend(free);
    }
    out
}

async fn run_vms(
    shared: &Arc<Shared>,
    connection: ConnectionId,
    op: OperationId,
    session: &Session,
    cancel: Arc<CancelFlag>,
    spec: &VmwareImport,
) -> TaskOutcome {
    let m = model(shared, connection);
    let names = free_names(
        &m,
        spec.vms.iter().map(|v| {
            let name = spec.source.vm(&v.moref).map_or("", |s| s.name.as_str());
            if name.is_empty() { "Imported VM" } else { name }.to_owned()
        }),
    );
    for (i, name) in names.iter().enumerate() {
        spec.control.update(i, |v| v.name.clone_from(name));
    }
    let count = names.len();
    let ctx = Arc::new(Ctx {
        shared: shared.clone(),
        connection,
        op,
        session: session.clone(),
        cancel,
        spec: spec.clone(),
        names,
        shown: Mutex::new(vec![0; count]),
    });
    let mut running = tokio::task::JoinSet::new();
    let (mut next, mut go_on, mut asked) = (0, true, false);
    let mut failures: Vec<(usize, Arc<xapi::Error>)> = Vec::new();
    loop {
        while go_on && next < count && running.len() < spec.at_once.max(1) && !ctx.cancel.is_set() {
            let (ctx, index) = (ctx.clone(), next);
            running.spawn(async move { (index, one_vm(&ctx, index).await) });
            next += 1;
        }
        let Some(ended) = running.join_next().await else {
            break;
        };
        let (index, outcome) = match ended {
            Ok(ended) => ended,
            Err(e) => {
                tracing::error!(error = %e, "a VM's import ended abnormally");
                go_on = false;
                continue;
            }
        };
        if let Err(Some(error)) = outcome {
            failures.push((index, error.clone()));
            if !asked && next < count && !ctx.cancel.is_set() {
                asked = true;
                let vm = ctx.names[index].clone();
                spec.control.ask(Question {
                    vm: vm.clone(),
                    error,
                    left: count - next,
                });
                shared.update_operation(op, |o| {
                    o.step = Some(OperationStep::VmwareQuestion { vm });
                });
                go_on = tokio::select! {
                    a = spec.control.answered() => a,
                    () = ctx.cancel.wait() => false,
                };
            }
        }
    }
    let status = |f: fn(&VmStatus) -> bool| spec.control.vms().iter().any(|v| f(&v.status));
    if ctx.cancel.is_set() && status(|s| !matches!(s, VmStatus::Done(_) | VmStatus::Failed(_))) {
        return TaskOutcome::Cancelled;
    }
    failures.sort_by_key(|(i, _)| *i);
    match failures.first() {
        None if status(|s| matches!(s, VmStatus::Running(_))) => TaskOutcome::Failed(
            xapi::Error::Protocol("the import ended abnormally".to_owned()),
        ),
        None => TaskOutcome::Succeeded,
        Some((_, e)) if count == 1 => TaskOutcome::Failed(copy_of(e)),
        Some((i, e)) => {
            let mut params = vec![
                failures.len().to_string(),
                count.to_string(),
                ctx.names[*i].clone(),
            ];
            match &**e {
                xapi::Error::Api { code, params: p } => {
                    params.push(code.clone());
                    params.extend(p.iter().cloned());
                }
                other => params.push(other.to_string()),
            }
            let params: Vec<&str> = params.iter().map(String::as_str).collect();
            failed(errors::VMS_FAILED, &params)
        }
    }
}

fn copy_of(e: &xapi::Error) -> xapi::Error {
    match e {
        xapi::Error::Api { code, params } => xapi::Error::Api {
            code: code.clone(),
            params: params.clone(),
        },
        other => xapi::Error::Protocol(other.to_string()),
    }
}

/// Imports a VM and destroys what a failure left. An error is `None` when it
/// was cancelled.
async fn one_vm(ctx: &Arc<Ctx>, index: usize) -> Result<(), Option<Arc<xapi::Error>>> {
    let mut made = Made::default();
    let result = import_vm(ctx, index, &mut made).await;
    let status = match result {
        Ok(vm) => {
            ctx.shared.update_operation(ctx.op, |o| {
                o.created.get_or_insert_with(|| vm.clone());
            });
            if ctx.spec.start {
                ctx.shared.send(Command::Action {
                    connection: ctx.connection,
                    request: ActionRequest::Vm {
                        vm: vm.clone(),
                        action: VmAction::Start,
                    },
                });
            }
            VmStatus::Done(vm)
        }
        Err(outcome) => {
            if made.vm.is_some() || !made.loose.is_empty() {
                ctx.step(index, VmStep::Removing);
                // The connection may have been made again since it began.
                let s = ctx.shared.session(ctx.connection);
                let s = s.unwrap_or_else(|| ctx.session.clone());
                undo(&ctx.shared, ctx.op, &s, made.vm.as_ref(), &made.loose).await;
            }
            match outcome {
                TaskOutcome::Failed(e) if !ctx.cancel.is_set() => VmStatus::Failed(Arc::new(e)),
                _ => VmStatus::Cancelled,
            }
        }
    };
    let answer = match &status {
        VmStatus::Done(_) => Ok(()),
        VmStatus::Failed(e) => Err(Some(e.clone())),
        _ => Err(None),
    };
    ctx.spec.control.update(index, |v| v.status = status);
    ctx.show();
    answer
}

#[derive(Default)]
struct Made {
    vm: Option<Ref<Vm>>,
    /// Disks not attached yet.
    loose: Vec<Ref<Vdi>>,
}

/// A disk of a datastore, for the readers of [`crate::disk`].
struct RemoteDisk(DatastoreDisk);

impl ByteSource for RemoteDisk {
    fn len(&self) -> u64 {
        self.0.len()
    }

    fn read_at<'a>(&'a self, offset: u64, len: usize) -> BoxFuture<'a, io::Result<Bytes>> {
        Box::pin(async move {
            let read = self.0.read_at(offset, len).await;
            read.map_err(io::Error::other)
        })
    }
}

/// The devices disks get, in order; 3 is the DVD drive's.
fn disk_device(index: usize) -> String {
    (if index < 3 { index } else { index + 1 }).to_string()
}

/// `annotation`, and where the VM comes from.
fn description(annotation: &str, address: &str) -> String {
    let date = chrono::Local::now().format("%Y-%m-%d");
    let from = format!("Imported from VMware {address} on {date}");
    match annotation.trim() {
        "" => from,
        text => format!("{text}\n{from}"),
    }
}

/// Still halted and without snapshots?
async fn check(ctx: &Ctx, moref: &str, code: &str) -> Result<(), TaskOutcome> {
    let client = &ctx.spec.source.0.client;
    match ctx.unless_cancelled(client.check(moref)).await?.first() {
        Some(reason) => Err(parts_failure(code, reason_parts(reason))),
        None => Ok(()),
    }
}

async fn import_vm(ctx: &Arc<Ctx>, index: usize, made: &mut Made) -> Result<Ref<Vm>, TaskOutcome> {
    let (spec, vm_spec) = (&ctx.spec, &ctx.spec.vms[index]);
    let (name, s) = (&ctx.names[index], &ctx.session);
    ctx.step(index, VmStep::Checking);
    let source = spec.source.vm(&vm_spec.moref).ok_or_else(|| {
        TaskOutcome::Failed(xapi::Error::Protocol(
            "the virtual machine is not in the list".to_owned(),
        ))
    })?;
    // Everything that can be wrong is looked at before anything is made.
    if let Some(reason) = source.ineligibilities().first() {
        return Err(parts_failure(errors::INELIGIBLE, reason_parts(reason)));
    }
    check(ctx, &vm_spec.moref, errors::INELIGIBLE).await?;
    let mut disks = Vec::new();
    for disk in &source.disks {
        let Some((_, sr)) = vm_spec.srs.iter().find(|(key, _)| *key == disk.key) else {
            return Err(failed(crate::ovf_run::errors::OVF_NO_SR, &[]));
        };
        let location = disk.location.as_ref().expect("an eligible VM's disk");
        let client = &spec.source.0.client;
        let open = ctx.unless_cancelled(client.open_disk(location)).await?;
        let reader = crate::disk::open_raw(Arc::new(RemoteDisk(open)))
            .map_err(|e| TaskOutcome::Failed(crate::disk_upload::disk_failure(&disk.label, &e)))?;
        disks.push((disk, sr, reader));
    }

    ctx.step(index, VmStep::Creating);
    let m = ctx.model();
    let record = vm_record(&m, spec, vm_spec, source, name);
    let vm = xapi::vm::create(s, &record)
        .await
        .map_err(TaskOutcome::Failed)?;
    made.vm = Some(vm.clone());
    let mut device = 0;
    for nic in &source.nics {
        let port_group = nic.network.name();
        let Some((_, network)) = spec.networks.iter().find(|(n, _)| n == port_group) else {
            continue;
        };
        let mtu = m.networks.get(network).map_or(1500, |n| n.mtu);
        let keep = spec.keep_macs && crate::ovf_run::valid_mac(&nic.mac);
        let mac = if keep { nic.mac.as_str() } else { "" };
        let record = crate::provision_run::vif_record(&vm, network, device.to_string(), mac, mtu);
        xapi::vif::create(s, &record)
            .await
            .map_err(TaskOutcome::Failed)?;
        device += 1;
    }
    let cd = crate::ovf_run::cd_record(&vm, "3");
    xapi::vbd::create(s, &cd)
        .await
        .map_err(TaskOutcome::Failed)?;
    if spec.makes_vtpm(&m, vm_spec) {
        // Its contents stay on the source.
        xapi::vtpm::create(s, &vm, false)
            .await
            .map_err(TaskOutcome::Failed)?;
    }
    copy_disks(ctx, index, &vm, &disks, made).await?;

    ctx.step(index, VmStep::Finishing);
    check(ctx, &vm_spec.moref, errors::CHANGED).await?;
    xapi::vm::remove_from_other_config(s, &vm, "HideFromXenCenter")
        .await
        .map_err(TaskOutcome::Failed)?;
    if ctx.cancel.is_set() {
        return Err(TaskOutcome::Cancelled);
    }
    ctx.progress(index, 1.0);
    Ok(vm)
}

type OpenDisk<'a> = (&'a vmware_import::Disk, &'a Ref<Sr>, Arc<dyn DiskReader>);

async fn copy_disks(
    ctx: &Arc<Ctx>,
    index: usize,
    vm: &Ref<Vm>,
    disks: &[OpenDisk<'_>],
    made: &mut Made,
) -> Result<(), TaskOutcome> {
    let name = &ctx.names[index];
    let total = disks.iter().map(|d| d.2.virtual_size()).sum::<u64>().max(1) as f64;
    let boot = disks
        .iter()
        .position(|(d, _, _)| d.first_in_boot_order)
        .unwrap_or(0);
    let mut before = 0u64;
    for (n, (disk, sr, reader)) in disks.iter().enumerate() {
        if ctx.cancel.is_set() {
            return Err(TaskOutcome::Cancelled);
        }
        let (from, size) = (before as f64 / total, reader.virtual_size() as f64 / total);
        before += reader.virtual_size();
        let report: Report = {
            let (ctx, disk, disks) = (ctx.clone(), n + 1, disks.len());
            Arc::new(move |event| match event {
                UploadEvent::Preparing => {}
                UploadEvent::Reading => ctx.step(index, VmStep::Reading { disk, disks }),
                UploadEvent::Sending => ctx.step(index, VmStep::Copying { disk, disks }),
                UploadEvent::Progress(f) => ctx.progress(index, from + size * f),
            })
        };
        let new = NewDisk {
            label: format!("{name} {n}"),
            description: format!("{} of {name}, from VMware", disk.label),
            size: disk.capacity,
            file: disk.label.clone(),
            sr: (*sr).clone(),
            data: DiskData::Remote(reader.clone()),
        };
        let uploader = Uploader {
            shared: &ctx.shared,
            connection: ctx.connection,
            session: &ctx.session,
            cancel: &ctx.cancel,
        };
        let vdi = uploader.send(new, &report, &mut made.loose).await?;
        let record = xapi::VbdRecord {
            vm: vm.clone(),
            vdi,
            userdevice: disk_device(n),
            bootable: n == boot,
            mode: xapi::VbdMode::Rw,
            r#type: xapi::VbdType::Disk,
            unpluggable: true,
            empty: false,
            other_config: HashMap::from([("owner".to_owned(), "true".to_owned())]),
            ..Default::default()
        };
        xapi::vbd::create(&ctx.session, &record)
            .await
            .map_err(TaskOutcome::Failed)?;
        // The VM's from here on.
        made.loose.pop();
    }
    Ok(())
}

fn vm_record(
    m: &ConnectionModel,
    spec: &VmwareImport,
    vm: &VmSpec,
    source: &vmware_import::Vm,
    name: &str,
) -> xapi::VmRecord {
    use xapi::{DomainType, OnCrashBehaviour, OnNormalExit, OnSoftrebootBehavior};
    let memory = i64::try_from(source.memory_mib.saturating_mul(1 << 20)).unwrap_or(i64::MAX);
    let cpus = i64::from(source.cpus.max(1));
    let mut r = xapi::VmRecord {
        name_label: name.to_owned(),
        name_description: description(&source.annotation, spec.source.address()),
        user_version: 1,
        power_state: xapi::VmPowerState::Halted,
        memory_target: memory,
        memory_static_max: memory,
        memory_dynamic_max: memory,
        memory_dynamic_min: memory,
        memory_static_min: memory,
        vcpus_max: cpus,
        vcpus_at_startup: cpus,
        actions_after_softreboot: OnSoftrebootBehavior::SoftReboot,
        actions_after_shutdown: OnNormalExit::Destroy,
        actions_after_reboot: OnNormalExit::Restart,
        actions_after_crash: OnCrashBehaviour::Restart,
        hvm_shadow_multiplier: 1.0,
        hvm_boot_policy: "BIOS order".to_owned(),
        hvm_boot_params: HashMap::from([("order".to_owned(), "cd".to_owned())]),
        platform: crate::ovf::split_pairs("nx=true;acpi=true;apic=true;pae=true;stdvga=0;"),
        domain_type: DomainType::Hvm,
        // Hidden until it is whole.
        other_config: HashMap::from([("HideFromXenCenter".to_owned(), "true".to_owned())]),
        affinity: spec.affinity.clone().unwrap_or_else(Ref::null),
        snapshot_time: xapi::DateTime("19700101T00:00:00Z".to_owned()),
        ..Default::default()
    };
    if let Some(t) = vm.template.as_ref().and_then(|t| m.vms.get(t)) {
        crate::guest_os::apply_platform(&mut r, t);
    }
    crate::guest_os::set_boot(
        &mut r,
        vm.boot != BootMode::Bios,
        vm.boot == BootMode::UefiSecure,
    );
    // A topology that does not divide the CPUs is refused.
    let cores = u64::from(source.cores_per_socket);
    let whole = cores > 0 && (cpus as u64).is_multiple_of(cores);
    crate::guest_os::set_cores_per_socket(&mut r, whole.then_some(cores));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_free_and_different() {
        let mut m = ConnectionModel::default();
        for n in ["web", "web (1)"] {
            m.vms.insert(
                Ref::new(n),
                Arc::new(xapi::VmRecord {
                    name_label: n.to_owned(),
                    ..Default::default()
                }),
            );
        }
        let wanted = ["web", "db", "db", "web"].map(str::to_owned);
        assert_eq!(
            free_names(&m, wanted.into_iter()),
            ["web (2)", "db", "db (1)", "web (3)"]
        );
    }

    #[test]
    fn the_dvd_drive_keeps_its_place() {
        let devices: Vec<_> = (0..5).map(disk_device).collect();
        assert_eq!(devices, ["0", "1", "2", "4", "5"]);
    }

    #[test]
    fn a_control_left_alone_is_over() {
        let control = Control::new(["web".to_owned()]);
        let request = control.clone();
        assert!(!control.is_over());
        drop(request);
        assert!(control.is_over());
    }

    #[test]
    fn a_description_says_where_the_vm_is_from() {
        let d = description("  Shop front\n", "vc.lab");
        assert!(
            d.starts_with("Shop front\nImported from VMware vc.lab on 20"),
            "{d}"
        );
        assert!(description("", "vc.lab").starts_with("Imported from VMware vc.lab on 20"));
    }
}
