//! The virtual machines of a server, with what an import needs to know.
//!
//! Everything is read with the PropertyCollector over a container view, page
//! by page. Properties the user may not see are simply missing, so a VM can
//! come without its hardware ([`Vm::readable`] is then false).

use std::collections::{BTreeMap, HashMap};

use roxmltree::Node;

use crate::client::{ApiType, Client};
use crate::datastore::{DatastoreLocation, ESXI_DATACENTER, split_datastore_path};
use crate::eligibility::{Ineligible, state_reasons};
use crate::error::{Error, Result};
use crate::soap::typed_fault;
use crate::xml::{
    MoRef, child, child_flag, child_number, child_text, children, escape, is_true, text, xsi_type,
};

/// Most objects of one kind of query, against a server that never ends.
const MAX_OBJECTS: usize = 200_000;
/// Deepest folder tree that is followed.
const MAX_DEPTH: usize = 64;

/// The properties read, by managed object type. Every one exists since
/// vSphere 6.5 or before.
const PLACES: [(&str, &[&str]); 5] = [
    ("Folder", &["name", "parent"]),
    ("Datacenter", &["name", "parent", "datastore"]),
    ("ComputeResource", &["name", "parent"]),
    ("HostSystem", &["name", "parent"]),
    ("Datastore", &["name", "summary.type"]),
];
const PORT_GROUPS: [(&str, &[&str]); 1] = [("DistributedVirtualPortgroup", &["key", "name"])];
const VMS: [(&str, &[&str]); 1] = [(
    "VirtualMachine",
    &[
        "name",
        "runtime.powerState",
        "runtime.connectionState",
        "runtime.host",
        "snapshot",
        "config.template",
        "config.uuid",
        "config.guestId",
        "config.guestFullName",
        "config.annotation",
        "config.firmware",
        "config.bootOptions",
        "config.keyId",
        "config.hardware.numCPU",
        "config.hardware.numCoresPerSocket",
        "config.hardware.memoryMB",
        "config.hardware.device",
    ],
)];

/// What [`Client::check`] reads.
const STATE: [(&str, &[&str]); 1] = [(
    "VirtualMachine",
    &["runtime.powerState", "runtime.connectionState", "snapshot"],
)];

/// Power state of a VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerState {
    Off,
    On,
    Suspended,
    /// The server did not say.
    Unknown,
}

/// What a VM boots with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Firmware {
    Bios,
    Efi,
}

/// The bus a disk is attached to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerKind {
    Scsi,
    Ide,
    Sata,
    Nvme,
    /// Another device type, with its vim25 name.
    Other(String),
}

/// Where a disk is attached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Controller {
    pub kind: ControllerKind,
    /// The number of the controller among those of its kind.
    pub bus: u32,
    /// Position on the controller.
    pub unit: u32,
    /// The bus is shared with other VMs (clusters).
    pub shared_bus: bool,
}

/// How a disk is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskBacking {
    /// Plain data, thin or thick: the usual kind.
    Flat,
    /// The older sparse format, used for snapshots and by hosted products.
    Sparse,
    /// Space-efficient sparse, used for snapshots and linked clones.
    SeSparse,
    /// A raw device (RDM or a raw disk).
    RawDevice {
        /// Physical compatibility: commands go straight to the device.
        physical: bool,
    },
    /// Anything else, with its vim25 name.
    Other(String),
}

/// `diskMode` of a disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskMode {
    Persistent,
    /// Left out of snapshots.
    IndependentPersistent,
    /// Left out of snapshots, and changes are lost at power off.
    IndependentNonpersistent,
    /// Any other, as the server names it (older modes).
    Other(String),
}

impl DiskMode {
    pub fn is_independent(&self) -> bool {
        matches!(
            self,
            Self::IndependentPersistent | Self::IndependentNonpersistent
        )
    }
}

/// A virtual disk of a VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disk {
    /// The device key, unique in the VM.
    pub key: i32,
    /// Such as `Hard disk 1`.
    pub label: String,
    pub controller: Controller,
    /// Virtual size in bytes.
    pub capacity: u64,
    pub backing: DiskBacking,
    pub mode: DiskMode,
    /// Several VMs may write to it at once.
    pub multi_writer: bool,
    /// Thin provisioned, if the server says.
    pub thin: Option<bool>,
    /// The disk builds on another one: a snapshot or a linked clone.
    pub has_parent: bool,
    pub encrypted: bool,
    /// The first disk of the VM's own boot order, if it has one.
    pub first_in_boot_order: bool,
    /// `[datastore] path` as the server writes it.
    pub file_name: String,
    /// Name of the datastore, for display.
    pub datastore: String,
    /// Such as `VMFS`, `NFS`, `vsan` or `VVOL`; empty if not known.
    pub datastore_type: String,
    /// What [`Client::open_disk`] needs; `None` if the datastore or its
    /// datacenter is not visible to the user.
    pub location: Option<DatastoreLocation>,
}

/// Model of a network adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NicKind {
    E1000,
    E1000e,
    Vmxnet,
    Vmxnet2,
    Vmxnet3,
    PcNet32,
    /// Pass-through of a part of a physical adapter.
    Sriov,
    /// Another one, with its vim25 name.
    Other(String),
}

/// What a network adapter is connected to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NicNetwork {
    /// A port group of a standard switch.
    PortGroup {
        name: String,
    },
    /// A port group of a distributed switch; the name is missing if the user
    /// cannot see it.
    Distributed {
        key: String,
        name: Option<String>,
    },
    /// A network of another manager (NSX).
    Opaque {
        id: String,
        kind: String,
    },
    Unknown,
}

impl NicNetwork {
    /// A name to show and to map by. Two adapters with the same one are on
    /// the same network.
    pub fn name(&self) -> &str {
        match self {
            Self::PortGroup { name } => name,
            Self::Distributed { key, name } => name.as_deref().unwrap_or(key),
            Self::Opaque { id, .. } => id,
            Self::Unknown => "",
        }
    }
}

/// A network adapter of a VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nic {
    pub key: i32,
    /// Such as `Network adapter 1`.
    pub label: String,
    pub kind: NicKind,
    /// As the server writes it, `00:50:56:…`; may be empty.
    pub mac: String,
    pub network: NicNetwork,
    /// Connected when the VM starts.
    pub start_connected: bool,
}

/// A CD or DVD drive of a VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdDrive {
    pub key: i32,
    pub label: String,
    /// `[datastore] path` of the ISO file in it, if it is one.
    pub iso: Option<String>,
}

/// Whether VMs run on a cluster or a host of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputeKind {
    Cluster,
    Host,
}

/// Where a VM is on a vCenter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// Name of the datacenter.
    pub datacenter: String,
    /// Its inventory path with the folders, for display.
    pub datacenter_path: String,
    pub datacenter_moref: String,
    /// Name of the cluster or host.
    pub compute: String,
    pub compute_kind: ComputeKind,
    pub compute_moref: String,
    /// The host the VM is registered on.
    pub host: String,
}

/// A virtual machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vm {
    /// Identifies the VM on this server (`vm-42`, or `42` on ESXi).
    pub moref: String,
    pub name: String,
    pub uuid: String,
    pub power_state: PowerState,
    /// `connected` when all is well; else `disconnected`, `orphaned`,
    /// `inaccessible` or `invalid`.
    pub connection_state: String,
    /// The settings could be read. If not, the fields below are empty.
    pub readable: bool,
    pub template: bool,
    /// Such as `windows2019srv_64Guest`.
    pub guest_id: String,
    /// Such as `Microsoft Windows Server 2019 (64-bit)`.
    pub guest_full_name: String,
    /// Virtual CPUs, all sockets together.
    pub cpus: u32,
    pub cores_per_socket: u32,
    pub memory_mib: u64,
    pub annotation: String,
    pub firmware: Firmware,
    pub secure_boot: bool,
    pub vtpm: bool,
    /// The VM's own files are encrypted. A vTPM needs that; the disks may
    /// still be plain ([`Disk::encrypted`]).
    pub home_encrypted: bool,
    pub has_snapshots: bool,
    /// Sorted by controller (SCSI, IDE, SATA, NVMe), bus and unit.
    pub disks: Vec<Disk>,
    /// In the order of the VM's device list.
    pub nics: Vec<Nic>,
    pub cd_drives: Vec<CdDrive>,
    /// Always `None` on an ESXi host.
    pub location: Option<Location>,
}

impl Vm {
    /// Total virtual size of the disks, in bytes.
    pub fn disks_size(&self) -> u64 {
        self.disks
            .iter()
            .fold(0, |sum, d| sum.saturating_add(d.capacity))
    }

    /// Every reason this VM cannot be imported; see
    /// [`crate::ineligibilities`].
    pub fn ineligibilities(&self) -> Vec<crate::Ineligible> {
        crate::ineligibilities(self)
    }
}

/// The VMs of a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    pub api_type: ApiType,
    /// Sorted by name.
    pub vms: Vec<Vm>,
}

/// The tree of a vCenter's VMs. The numbers are indices in
/// [`Inventory::vms`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tree {
    /// Datacenters with VMs, sorted by path.
    pub datacenters: Vec<DatacenterNode>,
    /// VMs whose place is not known: all of them on an ESXi host, and on a
    /// vCenter those on a host the user cannot see.
    pub others: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatacenterNode {
    pub name: String,
    /// With its folders, to tell datacenters of the same name apart.
    pub path: String,
    /// Clusters and hosts with VMs, sorted by name.
    pub computes: Vec<ComputeNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputeNode {
    pub name: String,
    pub kind: ComputeKind,
    pub vms: Vec<usize>,
}

impl Inventory {
    /// Groups the VMs by datacenter, then cluster or host.
    pub fn tree(&self) -> Tree {
        let mut tree = Tree::default();
        let mut groups: BTreeMap<_, BTreeMap<_, Vec<usize>>> = BTreeMap::new();
        for (i, vm) in self.vms.iter().enumerate() {
            match &vm.location {
                None => tree.others.push(i),
                Some(l) => groups
                    .entry((&l.datacenter_path, &l.datacenter_moref, &l.datacenter))
                    .or_default()
                    .entry((
                        &l.compute,
                        &l.compute_moref,
                        l.compute_kind == ComputeKind::Cluster,
                    ))
                    .or_default()
                    .push(i),
            }
        }
        for ((path, _, name), computes) in groups {
            tree.datacenters.push(DatacenterNode {
                name: name.clone(),
                path: path.clone(),
                computes: computes
                    .into_iter()
                    .map(|((name, _, cluster), vms)| ComputeNode {
                        name: name.clone(),
                        kind: if cluster {
                            ComputeKind::Cluster
                        } else {
                            ComputeKind::Host
                        },
                        vms,
                    })
                    .collect(),
            });
        }
        tree
    }
}

/// An object of an answer: its properties by path.
struct Object<'a, 'i> {
    moref: MoRef,
    properties: HashMap<&'a str, Node<'a, 'i>>,
}

impl<'a, 'i> Object<'a, 'i> {
    fn node(&self, path: &str) -> Option<Node<'a, 'i>> {
        self.properties.get(path).copied()
    }

    fn text(&self, path: &str) -> String {
        self.node(path).map(text).unwrap_or_default().to_owned()
    }

    fn name(&self) -> String {
        readable_name(&self.text("name"))
    }

    fn reference(&self, path: &str) -> Option<MoRef> {
        self.node(path).map(MoRef::from_node)
    }

    fn number<T: std::str::FromStr + Default>(&self, path: &str) -> T {
        self.text(path).trim().parse().unwrap_or_default()
    }
}

/// vSphere writes `%`, `/` and `\` in names as `%25`, `%2f` and `%5c`.
fn readable_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let code = rest.get(..3).unwrap_or_default().to_ascii_lowercase();
        let (c, used) = match code.as_str() {
            "%25" => ('%', 3),
            "%2f" => ('/', 3),
            "%5c" => ('\\', 3),
            _ => ('%', 1),
        };
        out.push(c);
        rest = &rest[used..];
    }
    out.push_str(rest);
    out
}

impl Client {
    /// Lists every VM the user can see, with its devices.
    pub async fn inventory(&self) -> Result<Inventory> {
        let api_type = self.about().api_type;
        let mut places = Places::default();
        self.collect(&PLACES, |o| places.add(o)).await?;
        if api_type == ApiType::VCenter {
            self.collect(&PORT_GROUPS, |o| {
                places.port_groups.insert(o.text("key"), o.name());
            })
            .await?;
        }
        places.link(api_type);
        let mut vms = Vec::new();
        self.collect(&VMS, |o| vms.push(vm(&o, &places))).await?;
        vms.sort_by(|a, b| {
            let key = |v: &Vm| (v.name.to_lowercase(), v.moref.clone());
            key(a).cmp(&key(b))
        });
        Ok(Inventory { api_type, vms })
    }

    /// Looks again at the state of the VM `moref`: whether it is running, has
    /// snapshots, or cannot be reached. An import does it before and after it
    /// reads the disks, as the inventory may be old by then. Of the reasons a
    /// VM cannot be imported, only the ones that change with time are looked
    /// for; none means that it is still halted and whole.
    pub async fn check(&self, moref: &str) -> Result<Vec<Ineligible>> {
        let service = self.shared.service()?;
        let target = MoRef {
            kind: "VirtualMachine".to_owned(),
            id: moref.to_owned(),
        };
        let arguments = format!(
            "{}<specSet>{}<objectSet>{}<skip>false</skip></objectSet></specSet><options/>",
            service.property_collector.element("_this"),
            property_sets(&STATE),
            target.element("obj"),
        );
        let (mut seen, mut found) = (0, None);
        self.shared
            .call("RetrievePropertiesEx", &arguments, |r| {
                page(r, &mut seen, &mut |o: Object<'_, '_>| {
                    found = Some(state_reasons(
                        power_state(&o),
                        &o.text("runtime.connectionState"),
                        o.node("snapshot").is_some(),
                    ));
                })
            })
            .await?;
        found.ok_or_else(|| Error::Protocol("the virtual machine has no state".to_owned()))
    }

    /// Gives every object of the types in `wanted` to `add`, with the
    /// properties asked for.
    async fn collect(
        &self,
        wanted: &[(&str, &[&str])],
        mut add: impl FnMut(Object<'_, '_>),
    ) -> Result<()> {
        let service = self.shared.service()?;
        let types: String = wanted
            .iter()
            .map(|(t, _)| format!("<type>{t}</type>"))
            .collect();
        let view = self
            .shared
            .call(
                "CreateContainerView",
                &format!(
                    "{}{}{types}<recursive>true</recursive>",
                    service.view_manager.element("_this"),
                    service.root_folder.element("container"),
                ),
                |r| {
                    child(r, "returnval")
                        .map(MoRef::from_node)
                        .ok_or_else(|| Error::Protocol("no view was made".to_owned()))
                },
            )
            .await?;
        let result = self
            .collect_view(&service.property_collector, &view, wanted, &mut add)
            .await;
        // The view goes with the session anyway, so a failure is no matter.
        let destroyed = self
            .shared
            .call("DestroyView", &view.element("_this"), |_| Ok(()))
            .await;
        if let Err(e) = destroyed {
            tracing::debug!("a view could not be destroyed: {e}");
        }
        result
    }

    async fn collect_view(
        &self,
        collector: &MoRef,
        view: &MoRef,
        wanted: &[(&str, &[&str])],
        add: &mut impl FnMut(Object<'_, '_>),
    ) -> Result<()> {
        let specs = property_sets(wanted);
        let arguments = format!(
            "{}<specSet>{specs}<objectSet>{}<skip>true</skip>\
             <selectSet xsi:type=\"TraversalSpec\"><name>view</name><type>ContainerView</type>\
             <path>view</path><skip>false</skip></selectSet></objectSet></specSet>\
             <options><maxObjects>{}</maxObjects></options>",
            collector.element("_this"),
            view.element("obj"),
            self.shared.options.page_size.clamp(1, 10_000),
        );
        let mut seen = 0;
        let mut token = self
            .shared
            .call("RetrievePropertiesEx", &arguments, |r| {
                page(r, &mut seen, add)
            })
            .await?;
        while let Some(t) = token {
            let arguments = format!(
                "{}<token>{}</token>",
                collector.element("_this"),
                escape(&t)
            );
            let before = seen;
            token = self
                .shared
                .call("ContinueRetrievePropertiesEx", &arguments, |r| {
                    page(r, &mut seen, add)
                })
                .await?;
            if seen > MAX_OBJECTS || (seen == before && token.is_some()) {
                return Err(Error::Protocol("the list of objects never ends".to_owned()));
            }
        }
        Ok(())
    }
}

/// The `propSet`s that ask for `wanted`.
fn property_sets(wanted: &[(&str, &[&str])]) -> String {
    let mut specs = String::new();
    for (kind, paths) in wanted {
        specs.push_str(&format!("<propSet><type>{kind}</type><all>false</all>"));
        for path in *paths {
            specs.push_str(&format!("<pathSet>{path}</pathSet>"));
        }
        specs.push_str("</propSet>");
    }
    specs
}

/// Reads one page; returns the token for the next, if there is one. No
/// `returnval` at all means that nothing matched.
fn page(
    response: Node<'_, '_>,
    seen: &mut usize,
    add: &mut impl FnMut(Object<'_, '_>),
) -> Result<Option<String>> {
    let Some(result) = child(response, "returnval") else {
        return Ok(None);
    };
    for object in children(result, "objects") {
        *seen += 1;
        let moref = child(object, "obj")
            .map(MoRef::from_node)
            .ok_or_else(|| Error::Protocol("an object has no reference".to_owned()))?;
        for missing in children(object, "missingSet") {
            let fault = child(missing, "fault").and_then(|f| child(f, "fault"));
            // Anything else (no permission, not set) leaves the property out.
            if fault.map(xsi_type) == Some("NotAuthenticated") {
                return Err(typed_fault("NotAuthenticated", "", None));
            }
        }
        let properties = children(object, "propSet")
            .filter_map(|p| Some((child_text(p, "name")?, child(p, "val")?)))
            .collect();
        add(Object { moref, properties });
    }
    Ok(child_text(result, "token")
        .filter(|t| !t.is_empty())
        .map(str::to_owned))
}

struct Place {
    /// As the server writes it.
    raw_name: String,
    parent: Option<MoRef>,
}

struct Datastore {
    raw_name: String,
    kind: String,
    /// `dcPath` of its files.
    datacenter_path: Option<String>,
}

/// The objects around the VMs, by reference.
#[derive(Default)]
struct Places {
    /// Folders, datacenters, clusters and hosts.
    nodes: HashMap<MoRef, Place>,
    datastores: HashMap<String, Datastore>,
    /// Datacenter and the datastores in it.
    contents: Vec<(MoRef, Vec<String>)>,
    /// Distributed port group names by key.
    port_groups: HashMap<String, String>,
    /// The server is a single host: its VMs have no place in a tree.
    single_host: bool,
}

impl Places {
    fn add(&mut self, object: Object<'_, '_>) {
        let raw_name = object.text("name");
        if object.moref.kind == "Datastore" {
            let kind = object.text("summary.type");
            let datastore = Datastore {
                raw_name,
                kind,
                datacenter_path: None,
            };
            self.datastores.insert(object.moref.id, datastore);
            return;
        }
        if let Some(list) = object.node("datastore") {
            let ids = children(list, "ManagedObjectReference")
                .map(|n| MoRef::from_node(n).id)
                .collect();
            self.contents.push((object.moref.clone(), ids));
        }
        let parent = object.reference("parent");
        self.nodes.insert(object.moref, Place { raw_name, parent });
    }

    /// Works out the datacenter path of every datastore.
    fn link(&mut self, api_type: ApiType) {
        self.single_host = api_type == ApiType::Esxi;
        if self.single_host {
            for datastore in self.datastores.values_mut() {
                datastore.datacenter_path = Some(ESXI_DATACENTER.to_owned());
            }
            return;
        }
        for (datacenter, datastores) in std::mem::take(&mut self.contents) {
            let path = self.path(&datacenter);
            for id in datastores {
                if let Some(d) = self.datastores.get_mut(&id) {
                    d.datacenter_path = Some(path.clone());
                }
            }
        }
    }

    /// The inventory path of a datacenter, without the root folder (which
    /// the view does not list).
    fn path(&self, moref: &MoRef) -> String {
        let mut names = Vec::new();
        let mut at = Some(moref);
        while let Some(place) = at.and_then(|m| self.nodes.get(m)) {
            names.push(place.raw_name.as_str());
            at = place.parent.as_ref();
            if names.len() > MAX_DEPTH {
                break;
            }
        }
        names.reverse();
        names.join("/")
    }

    /// Finds where the host of a VM is.
    fn locate(&self, host: &MoRef) -> Option<Location> {
        let host_place = self.nodes.get(host)?;
        let compute = host_place.parent.as_ref()?;
        let compute_place = self.nodes.get(compute)?;
        let mut at = compute_place.parent.as_ref()?;
        for _ in 0..MAX_DEPTH {
            let place = self.nodes.get(at)?;
            if at.kind == "Datacenter" {
                return Some(Location {
                    datacenter: readable_name(&place.raw_name),
                    datacenter_path: readable_name(&self.path(at)),
                    datacenter_moref: at.id.clone(),
                    compute: readable_name(&compute_place.raw_name),
                    compute_kind: if compute.kind == "ClusterComputeResource" {
                        ComputeKind::Cluster
                    } else {
                        ComputeKind::Host
                    },
                    compute_moref: compute.id.clone(),
                    host: readable_name(&host_place.raw_name),
                });
            }
            at = place.parent.as_ref()?;
        }
        None
    }
}

fn power_state(object: &Object<'_, '_>) -> PowerState {
    match object.text("runtime.powerState").as_str() {
        "poweredOff" => PowerState::Off,
        "poweredOn" => PowerState::On,
        "suspended" => PowerState::Suspended,
        _ => PowerState::Unknown,
    }
}

fn vm(object: &Object<'_, '_>, places: &Places) -> Vm {
    let boot_options = object.node("config.bootOptions");
    let devices = object.node("config.hardware.device");
    let (mut disks, mut nics, mut cd_drives, mut vtpm) = (vec![], vec![], vec![], false);
    if let Some(devices) = devices {
        let devices: Vec<_> = children(devices, "VirtualDevice").collect();
        let controllers: HashMap<i32, Node<'_, '_>> = devices
            .iter()
            .filter(|d| child(**d, "busNumber").is_some())
            .filter_map(|d| Some((child_number(*d, "key")?, *d)))
            .collect();
        let boot_disk = boot_options.and_then(first_boot_disk);
        for device in devices {
            match xsi_type(device) {
                "VirtualDisk" => disks.push(disk(device, &controllers, boot_disk, places)),
                "VirtualCdrom" => cd_drives.push(cd_drive(device)),
                "VirtualTPM" => vtpm = true,
                kind => {
                    if let Some(kind) = nic_kind(kind, device) {
                        nics.push(nic(kind, device, places));
                    }
                }
            }
        }
    }
    disks.sort_by_key(|d| {
        let c = &d.controller;
        (controller_rank(&c.kind), c.bus, c.unit, d.key)
    });
    let state = object.text("runtime.connectionState");
    Vm {
        name: object.name(),
        uuid: object.text("config.uuid"),
        power_state: power_state(object),
        connection_state: state,
        readable: devices.is_some() && object.node("config.hardware.memoryMB").is_some(),
        template: is_true(&object.text("config.template")),
        guest_id: object.text("config.guestId"),
        guest_full_name: object.text("config.guestFullName"),
        cpus: object.number("config.hardware.numCPU"),
        cores_per_socket: object
            .number::<u32>("config.hardware.numCoresPerSocket")
            .max(1),
        memory_mib: object.number("config.hardware.memoryMB"),
        annotation: object.text("config.annotation"),
        firmware: if object.text("config.firmware") == "efi" {
            Firmware::Efi
        } else {
            Firmware::Bios
        },
        secure_boot: boot_options
            .and_then(|b| child_flag(b, "efiSecureBootEnabled"))
            .unwrap_or(false),
        vtpm,
        home_encrypted: object.node("config.keyId").is_some(),
        has_snapshots: object.node("snapshot").is_some(),
        disks,
        nics,
        cd_drives,
        location: object
            .reference("runtime.host")
            .filter(|_| !places.single_host)
            .and_then(|h| places.locate(&h)),
        moref: object.moref.id.clone(),
    }
}

/// The key of the first disk in the VM's boot order.
fn first_boot_disk(options: Node<'_, '_>) -> Option<i32> {
    children(options, "bootOrder")
        .find(|n| xsi_type(*n) == "VirtualMachineBootOptionsBootableDiskDevice")
        .and_then(|n| child_number(n, "deviceKey"))
}

fn label(device: Node<'_, '_>) -> String {
    child(device, "deviceInfo")
        .and_then(|i| child_text(i, "label"))
        .unwrap_or_default()
        .to_owned()
}

/// SCSI first, as the device keys of the disks go (2000, 3000, 16000, …).
fn controller_rank(kind: &ControllerKind) -> u8 {
    match kind {
        ControllerKind::Scsi => 0,
        ControllerKind::Ide => 1,
        ControllerKind::Sata => 2,
        ControllerKind::Nvme => 3,
        ControllerKind::Other(_) => 4,
    }
}

fn controller(disk: Node<'_, '_>, controllers: &HashMap<i32, Node<'_, '_>>) -> Controller {
    let node = child_number(disk, "controllerKey").and_then(|k: i32| controllers.get(&k).copied());
    Controller {
        kind: match node.map(xsi_type).unwrap_or_default() {
            "ParaVirtualSCSIController"
            | "VirtualBusLogicController"
            | "VirtualLsiLogicController"
            | "VirtualLsiLogicSASController"
            | "VirtualSCSIController" => ControllerKind::Scsi,
            "VirtualIDEController" => ControllerKind::Ide,
            "VirtualAHCIController" | "VirtualSATAController" => ControllerKind::Sata,
            "VirtualNVMEController" => ControllerKind::Nvme,
            other => ControllerKind::Other(other.to_owned()),
        },
        bus: node
            .and_then(|n| child_number(n, "busNumber"))
            .unwrap_or_default(),
        unit: child_number(disk, "unitNumber").unwrap_or_default(),
        shared_bus: node
            .and_then(|n| child_text(n, "sharedBus"))
            .is_some_and(|s| s != "noSharing"),
    }
}

fn disk(
    device: Node<'_, '_>,
    controllers: &HashMap<i32, Node<'_, '_>>,
    boot_disk: Option<i32>,
    places: &Places,
) -> Disk {
    let key = child_number(device, "key").unwrap_or_default();
    let backing = child(device, "backing");
    let field = |name| backing.and_then(|b| child_text(b, name));
    let file_name = field("fileName").unwrap_or_default().to_owned();
    let (named, path) = split_datastore_path(&file_name).unwrap_or_default();
    let datastore = backing
        .and_then(|b| child(b, "datastore"))
        .and_then(|d| places.datastores.get(&MoRef::from_node(d).id))
        // Left out by some servers. Names are not unique on a vCenter.
        .or_else(|| {
            let mut same = places.datastores.values().filter(|d| d.raw_name == named);
            same.next().filter(|_| same.next().is_none())
        });
    let location = datastore.filter(|_| !path.is_empty()).and_then(|d| {
        Some(DatastoreLocation {
            datacenter_path: d.datacenter_path.clone()?,
            datastore: d.raw_name.clone(),
            path: path.to_owned(),
        })
    });
    let encrypting_filter = children(device, "iofilter").any(|f| text(f).contains("vmwarevmcrypt"));
    Disk {
        key,
        label: label(device),
        controller: controller(device, controllers),
        capacity: child_number(device, "capacityInBytes")
            .or_else(|| child_number::<u64>(device, "capacityInKB")?.checked_mul(1024))
            .unwrap_or_default(),
        backing: match backing.map(xsi_type).unwrap_or_default() {
            "VirtualDiskFlatVer1BackingInfo" | "VirtualDiskFlatVer2BackingInfo" => {
                DiskBacking::Flat
            }
            "VirtualDiskSparseVer1BackingInfo" | "VirtualDiskSparseVer2BackingInfo" => {
                DiskBacking::Sparse
            }
            "VirtualDiskSeSparseBackingInfo" => DiskBacking::SeSparse,
            "VirtualDiskRawDiskMappingVer1BackingInfo" => DiskBacking::RawDevice {
                physical: field("compatibilityMode") == Some("physicalMode"),
            },
            "VirtualDiskRawDiskVer2BackingInfo"
            | "VirtualDiskPartitionedRawDiskVer2BackingInfo" => {
                DiskBacking::RawDevice { physical: true }
            }
            other => DiskBacking::Other(other.to_owned()),
        },
        mode: match field("diskMode").unwrap_or("persistent") {
            "persistent" => DiskMode::Persistent,
            "independent_persistent" => DiskMode::IndependentPersistent,
            "independent_nonpersistent" => DiskMode::IndependentNonpersistent,
            other => DiskMode::Other(other.to_owned()),
        },
        multi_writer: field("sharing") == Some("sharingMultiWriter"),
        thin: backing.and_then(|b| child_flag(b, "thinProvisioned")),
        has_parent: backing.is_some_and(|b| child(b, "parent").is_some()),
        encrypted: backing.is_some_and(|b| child(b, "keyId").is_some()) || encrypting_filter,
        first_in_boot_order: boot_disk == Some(key),
        datastore: readable_name(datastore.map_or(named, |d| &d.raw_name)),
        datastore_type: datastore.map(|d| d.kind.clone()).unwrap_or_default(),
        location,
        file_name,
    }
}

fn cd_drive(device: Node<'_, '_>) -> CdDrive {
    CdDrive {
        key: child_number(device, "key").unwrap_or_default(),
        label: label(device),
        iso: child(device, "backing")
            .and_then(|b| child_text(b, "fileName"))
            .filter(|f| !f.is_empty())
            .map(str::to_owned),
    }
}

/// The adapter model; `None` if the device is not a network adapter.
fn nic_kind(kind: &str, device: Node<'_, '_>) -> Option<NicKind> {
    Some(match kind {
        "VirtualE1000" => NicKind::E1000,
        "VirtualE1000e" => NicKind::E1000e,
        "VirtualVmxnet" => NicKind::Vmxnet,
        "VirtualVmxnet2" => NicKind::Vmxnet2,
        // The second one is VMXNET3 with RDMA.
        "VirtualVmxnet3" | "VirtualVmxnet3Vrdma" => NicKind::Vmxnet3,
        "VirtualPCNet32" => NicKind::PcNet32,
        "VirtualSriovEthernetCard" => NicKind::Sriov,
        other if child(device, "macAddress").is_some() => NicKind::Other(other.to_owned()),
        _ => return None,
    })
}

fn nic(kind: NicKind, device: Node<'_, '_>, places: &Places) -> Nic {
    let backing = child(device, "backing");
    let network = match backing {
        None => NicNetwork::Unknown,
        Some(b) => {
            let field = |name| child_text(b, name).unwrap_or_default().to_owned();
            if let Some(key) = child(b, "port").and_then(|p| child_text(p, "portgroupKey")) {
                NicNetwork::Distributed {
                    key: key.to_owned(),
                    name: places.port_groups.get(key).cloned(),
                }
            } else if child(b, "opaqueNetworkId").is_some() {
                NicNetwork::Opaque {
                    id: field("opaqueNetworkId"),
                    kind: field("opaqueNetworkType"),
                }
            } else if child(b, "deviceName").is_some() {
                NicNetwork::PortGroup {
                    name: readable_name(&field("deviceName")),
                }
            } else {
                NicNetwork::Unknown
            }
        }
    };
    Nic {
        key: child_number(device, "key").unwrap_or_default(),
        label: label(device),
        kind,
        mac: child_text(device, "macAddress")
            .unwrap_or_default()
            .to_owned(),
        network,
        start_connected: child(device, "connectable")
            .and_then(|c| child_flag(c, "startConnected"))
            .unwrap_or(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_readable() {
        assert_eq!(readable_name("a%2fb%5Cc%25d"), "a/b\\c%d");
        assert_eq!(readable_name("100% ok%"), "100% ok%");
        assert_eq!(readable_name("%é%2"), "%é%2");
    }

    #[test]
    fn a_loop_of_folders_ends() {
        let mut places = Places::default();
        let (a, b) = (MoRef::new("Folder", "a"), MoRef::new("Folder", "b"));
        let place = |parent: &MoRef| Place {
            raw_name: "x".into(),
            parent: Some(parent.clone()),
        };
        places.nodes.insert(a.clone(), place(&b));
        places.nodes.insert(b.clone(), place(&a));
        assert!(places.locate(&a).is_none());
        assert!(!places.path(&a).is_empty());
    }
}
