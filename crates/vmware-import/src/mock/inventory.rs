//! What the mock server holds: places, VMs and datastore files.

use std::collections::BTreeMap;

use bytes::Bytes;

use crate::client::ApiType;
use crate::inventory::{ControllerKind, DiskBacking, Firmware, NicKind, NicNetwork, PowerState};
use crate::xml::escape;

/// Datacenter path, datastore and path of a file.
pub(super) type FileKey = (String, String, String);

/// Test content: `len` bytes that depend on their position and `seed`, with
/// every other 64 KiB block all zeros, as in a thin disk.
pub fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| {
            if (i >> 16) % 2 == 1 {
                return 0;
            }
            let x = (i as u32).wrapping_mul(2_654_435_761) ^ u32::from(seed);
            (x >> 13) as u8 ^ (i >> 9) as u8 ^ seed
        })
        .collect()
}

/// A disk of a [`MockVm`].
#[derive(Debug, Clone)]
pub struct MockDisk {
    /// The content of the virtual disk.
    pub content: Bytes,
    pub controller: ControllerKind,
    pub bus: u32,
    pub unit: u32,
    /// `sharedBus` of its controller is `physicalSharing`.
    pub shared_bus: bool,
    pub backing: DiskBacking,
    /// `diskMode`.
    pub mode: String,
    pub multi_writer: bool,
    pub thin: bool,
    pub has_parent: bool,
    pub encrypted: bool,
}

impl MockDisk {
    /// A thin flat disk at SCSI 0:0.
    pub fn new(content: impl Into<Bytes>) -> Self {
        Self {
            content: content.into(),
            controller: ControllerKind::Scsi,
            bus: 0,
            unit: 0,
            shared_bus: false,
            backing: DiskBacking::Flat,
            mode: "persistent".into(),
            multi_writer: false,
            thin: true,
            has_parent: false,
            encrypted: false,
        }
    }

    /// Attaches it elsewhere.
    pub fn at(mut self, controller: ControllerKind, bus: u32, unit: u32) -> Self {
        (self.controller, self.bus, self.unit) = (controller, bus, unit);
        self
    }
}

/// A network adapter of a [`MockVm`].
#[derive(Debug, Clone)]
pub struct MockNic {
    pub kind: NicKind,
    pub mac: String,
    pub network: NicNetwork,
}

impl MockNic {
    /// An adapter on a standard port group.
    pub fn new(kind: NicKind, mac: &str, port_group: &str) -> Self {
        Self {
            kind,
            mac: mac.to_owned(),
            network: NicNetwork::PortGroup {
                name: port_group.to_owned(),
            },
        }
    }

    /// An adapter on a distributed port group, by name.
    pub fn distributed(kind: NicKind, mac: &str, port_group: &str) -> Self {
        Self {
            kind,
            mac: mac.to_owned(),
            network: NicNetwork::Distributed {
                key: String::new(),
                name: Some(port_group.to_owned()),
            },
        }
    }
}

/// A VM of the mock. Start from one of the constructors and change fields.
#[derive(Debug, Clone)]
pub struct MockVm {
    pub name: String,
    pub power_state: PowerState,
    /// `connected`, `inaccessible`, …
    pub connection_state: String,
    pub template: bool,
    pub guest_id: String,
    pub guest_full_name: String,
    pub cpus: u32,
    pub cores_per_socket: u32,
    pub memory_mib: u64,
    pub annotation: String,
    pub firmware: Firmware,
    pub secure_boot: bool,
    pub vtpm: bool,
    pub home_encrypted: bool,
    pub has_snapshots: bool,
    /// The user may not see the settings (`config`).
    pub hidden_settings: bool,
    pub disks: Vec<MockDisk>,
    pub nics: Vec<MockNic>,
    /// `[datastore] path` of an ISO in the CD drive.
    pub iso: Option<String>,
}

impl MockVm {
    /// A powered-off BIOS Linux VM with one 1 MiB disk and one VMXNET3
    /// adapter: can be imported.
    pub fn linux(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            power_state: PowerState::Off,
            connection_state: "connected".into(),
            template: false,
            guest_id: "debian11_64Guest".into(),
            guest_full_name: "Debian GNU/Linux 11 (64-bit)".into(),
            cpus: 2,
            cores_per_socket: 1,
            memory_mib: 2048,
            annotation: String::new(),
            firmware: Firmware::Bios,
            secure_boot: false,
            vtpm: false,
            home_encrypted: false,
            has_snapshots: false,
            hidden_settings: false,
            disks: vec![MockDisk::new(pattern(1024 * 1024, 1))],
            nics: vec![MockNic::new(
                NicKind::Vmxnet3,
                "00:50:56:00:00:01",
                "VM Network",
            )],
            iso: None,
        }
    }

    /// A powered-off Windows VM with EFI, Secure Boot, a vTPM (so its own
    /// files are encrypted, not its disks), two disks and a VMXNET3 and an
    /// E1000 adapter: can be imported.
    pub fn windows(name: &str) -> Self {
        Self {
            guest_id: "windows2019srv_64Guest".into(),
            guest_full_name: "Microsoft Windows Server 2019 (64-bit)".into(),
            cpus: 4,
            cores_per_socket: 2,
            memory_mib: 4096,
            annotation: "Accounting & <payroll>\nCall \"Ana\" first".into(),
            firmware: Firmware::Efi,
            secure_boot: true,
            vtpm: true,
            home_encrypted: true,
            disks: vec![
                // Listed out of order, as devices can be.
                MockDisk::new(pattern(512 * 1024, 3)).at(ControllerKind::Sata, 0, 1),
                MockDisk::new(pattern(2 * 1024 * 1024, 2)),
            ],
            nics: vec![
                MockNic::new(NicKind::Vmxnet3, "00:50:56:00:00:02", "VM Network"),
                MockNic::new(NicKind::E1000, "00:50:56:00:00:03", "Backup"),
            ],
            iso: Some("[datastore1] iso/tools.iso".into()),
            ..Self::linux(name)
        }
    }

    /// One VM of each kind that cannot be imported, by name.
    pub fn ineligible() -> Vec<Self> {
        let vm = |name: &str, change: &dyn Fn(&mut Self)| {
            let mut vm = Self::linux(name);
            change(&mut vm);
            vm
        };
        vec![
            vm("bad-powered-on", &|v| v.power_state = PowerState::On),
            vm("bad-suspended", &|v| v.power_state = PowerState::Suspended),
            vm("bad-template", &|v| v.template = true),
            vm("bad-inaccessible", &|v| {
                v.connection_state = "inaccessible".into();
            }),
            vm("bad-hidden", &|v| v.hidden_settings = true),
            vm("bad-snapshots", &|v| {
                v.has_snapshots = true;
                v.disks[0].has_parent = true;
                v.disks[0].backing = DiskBacking::SeSparse;
            }),
            vm("bad-linked-clone", &|v| v.disks[0].has_parent = true),
            vm("bad-rdm", &|v| {
                v.disks[0].backing = DiskBacking::RawDevice { physical: true };
            }),
            vm("bad-independent", &|v| {
                v.disks[0].mode = "independent_persistent".into();
            }),
            vm("bad-multi-writer", &|v| v.disks[0].multi_writer = true),
            vm("bad-shared-bus", &|v| v.disks[0].shared_bus = true),
            vm("bad-encrypted", &|v| {
                v.home_encrypted = true;
                v.disks[0].encrypted = true;
            }),
            vm("bad-sesparse", &|v| {
                v.disks[0].backing = DiskBacking::SeSparse;
            }),
            vm("bad-sparse", &|v| v.disks[0].backing = DiskBacking::Sparse),
        ]
    }
}

/// A folder, datacenter, cluster, host or datastore.
#[derive(Debug, Clone)]
struct Node {
    kind: &'static str,
    id: String,
    /// As the server writes it.
    name: String,
    parent: Option<(&'static str, String)>,
    /// The datacenter it is in; for a datacenter, itself.
    datacenter: usize,
    /// `summary.type` of a datastore.
    datastore_type: String,
}

#[derive(Debug, Clone)]
struct PlacedVm {
    vm: MockVm,
    id: String,
    host: String,
    /// Index in `nodes`.
    datastore: usize,
}

/// The content of a mock server.
///
/// [`MockInventory::esxi`] and [`MockInventory::vcenter`] have the places;
/// add VMs with [`MockInventory::add_vm`], or take the ready-made
/// [`MockInventory::esxi_lab`] and [`MockInventory::vcenter_lab`].
#[derive(Debug, Clone)]
pub struct MockInventory {
    pub(super) api_type: ApiType,
    /// `about.apiVersion`.
    pub version: String,
    nodes: Vec<Node>,
    /// Datacenter paths, as `dcPath` wants them.
    datacenters: Vec<String>,
    /// Key (which is also the id) and name.
    port_groups: Vec<(String, String)>,
    vms: Vec<PlacedVm>,
    pub(super) files: BTreeMap<FileKey, Bytes>,
    next_id: u32,
}

/// vSphere's own way of writing `%`, `/` and `\` in a name.
fn stored_name(name: &str) -> String {
    name.replace('%', "%25")
        .replace('/', "%2f")
        .replace('\\', "%5c")
}

impl MockInventory {
    fn empty(api_type: ApiType) -> Self {
        Self {
            api_type,
            version: "8.0.2.0".into(),
            nodes: Vec::new(),
            datacenters: Vec::new(),
            port_groups: Vec::new(),
            vms: Vec::new(),
            files: BTreeMap::new(),
            next_id: 100,
        }
    }

    /// An ESXi host `esx1` with the VMFS datastore `datastore1` and no VMs.
    pub fn esxi() -> Self {
        let mut out = Self::empty(ApiType::Esxi);
        out.add_datacenter(&["ha-datacenter"]);
        out.add_compute("ha-datacenter", "esx1", false, &["esx1"]);
        out.add_datastore("ha-datacenter", "datastore1", "VMFS");
        out
    }

    /// A vCenter without VMs: the datacenter `DC 1` in the folder `Europe`
    /// (cluster `Cluster A` with the hosts `esx1` and `esx2`, datastore
    /// `datastore1`), and `DC/2` (host `esx3`, datastores `datastore1` and
    /// `fast+ds`, another one than in `DC 1`).
    pub fn vcenter() -> Self {
        let mut out = Self::empty(ApiType::VCenter);
        out.add_datacenter(&["Europe", "DC 1"]);
        out.add_compute("DC 1", "Cluster A", true, &["esx1", "esx2"]);
        out.add_datastore("DC 1", "datastore1", "VMFS");
        out.add_datacenter(&["DC/2"]);
        out.add_compute("DC/2", "esx3", false, &["esx3"]);
        out.add_datastore("DC/2", "datastore1", "NFS");
        out.add_datastore("DC/2", "fast+ds", "VMFS");
        out
    }

    /// [`MockInventory::esxi`] with `web` ([`MockVm::linux`]), `accounting`
    /// ([`MockVm::windows`]) and [`MockVm::ineligible`].
    pub fn esxi_lab() -> Self {
        let mut out = Self::esxi();
        out.add_vm(MockVm::linux("web"));
        out.add_vm(MockVm::windows("accounting"));
        for vm in MockVm::ineligible() {
            out.add_vm(vm);
        }
        out
    }

    /// [`MockInventory::vcenter`] with the VMs of
    /// [`MockInventory::esxi_lab`] in `Cluster A`, and `db` on `esx3`, on
    /// the datastore `fast+ds` and a distributed port group.
    pub fn vcenter_lab() -> Self {
        let mut out = Self::vcenter();
        out.add_vm(MockVm::linux("web"));
        out.add_vm_on("esx2", "datastore1", MockVm::windows("accounting"));
        for vm in MockVm::ineligible() {
            out.add_vm(vm);
        }
        let mut db = MockVm::linux("db");
        db.nics = vec![MockNic::distributed(
            NicKind::E1000e,
            "00:50:56:00:00:04",
            "Production",
        )];
        out.add_vm_on("esx3", "fast+ds", db);
        out
    }

    fn id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}{}", self.next_id)
    }

    fn add_node(
        &mut self,
        kind: &'static str,
        prefix: &str,
        name: &str,
        parent: Option<(&'static str, String)>,
        datacenter: usize,
    ) -> (&'static str, String) {
        let id = self.id(prefix);
        self.nodes.push(Node {
            kind,
            id: id.clone(),
            name: stored_name(name),
            parent,
            datacenter,
            datastore_type: String::new(),
        });
        (kind, id)
    }

    /// Adds a datacenter in folders: `&["Folder", "Datacenter"]`.
    ///
    /// # Panics
    /// If `path` is empty.
    pub fn add_datacenter(&mut self, path: &[&str]) {
        let index = self.datacenters.len();
        let (name, folders) = path.split_last().expect("a datacenter name");
        let mut parent = ("Folder", ROOT_FOLDER.to_owned());
        for folder in folders {
            parent = self.add_node("Folder", "group-d", folder, Some(parent), usize::MAX);
        }
        let datacenter = self.add_node("Datacenter", "datacenter-", name, Some(parent), index);
        for folder in ["host", "vm", "datastore"] {
            self.add_node("Folder", "group-", folder, Some(datacenter.clone()), index);
        }
        let names: Vec<String> = path.iter().map(|p| stored_name(p)).collect();
        self.datacenters.push(names.join("/"));
    }

    fn folder(&self, datacenter: &str, name: &str) -> (&'static str, String, usize) {
        let datacenter = stored_name(datacenter);
        let index = self
            .nodes
            .iter()
            .find(|n| n.kind == "Datacenter" && n.name == datacenter)
            .expect("a known datacenter")
            .datacenter;
        let folder = self
            .nodes
            .iter()
            .find(|n| n.kind == "Folder" && n.datacenter == index && n.name == name)
            .expect("the datacenter's folder");
        ("Folder", folder.id.clone(), index)
    }

    /// Adds a cluster, or a single host (`cluster` false), to a datacenter.
    ///
    /// # Panics
    /// If the datacenter does not exist.
    pub fn add_compute(&mut self, datacenter: &str, name: &str, cluster: bool, hosts: &[&str]) {
        let (kind, id, index) = self.folder(datacenter, "host");
        let compute_kind = if cluster {
            "ClusterComputeResource"
        } else {
            "ComputeResource"
        };
        let compute = self.add_node(compute_kind, "domain-c", name, Some((kind, id)), index);
        for host in hosts {
            self.add_node("HostSystem", "host-", host, Some(compute.clone()), index);
        }
    }

    /// Adds a datastore of a type (`VMFS`, `NFS`, `vsan`, …).
    ///
    /// # Panics
    /// If the datacenter does not exist.
    pub fn add_datastore(&mut self, datacenter: &str, name: &str, datastore_type: &str) {
        let (kind, id, index) = self.folder(datacenter, "datastore");
        self.add_node("Datastore", "datastore-", name, Some((kind, id)), index);
        if let Some(node) = self.nodes.last_mut() {
            datastore_type.clone_into(&mut node.datastore_type);
        }
    }

    /// Adds a VM on the first host and its first datastore. Returns its
    /// reference ([`crate::Vm::moref`]).
    pub fn add_vm(&mut self, vm: MockVm) -> String {
        let host = self
            .nodes
            .iter()
            .find(|n| n.kind == "HostSystem")
            .expect("a host");
        let datastore = self
            .nodes
            .iter()
            .find(|n| n.kind == "Datastore" && n.datacenter == host.datacenter)
            .expect("a datastore");
        let (host, datastore) = (host.name.clone(), datastore.name.clone());
        self.add_vm_on(&host, &datastore, vm)
    }

    /// Adds a VM on a host and a datastore of the host's datacenter, with
    /// its disks' files.
    ///
    /// # Panics
    /// If the host or the datastore does not exist.
    pub fn add_vm_on(&mut self, host: &str, datastore: &str, mut vm: MockVm) -> String {
        let host = self
            .nodes
            .iter()
            .find(|n| n.kind == "HostSystem" && n.name == host)
            .expect("a known host")
            .clone();
        let datastore_name = stored_name(datastore);
        let datastore = self
            .nodes
            .iter()
            .position(|n| {
                n.kind == "Datastore" && n.name == datastore_name && n.datacenter == host.datacenter
            })
            .expect("a known datastore");
        for nic in &mut vm.nics {
            if let NicNetwork::Distributed {
                key,
                name: Some(name),
            } = &mut nic.network
            {
                let known = self.port_groups.iter().find(|(_, n)| n == name);
                *key = match known {
                    Some((key, _)) => key.clone(),
                    None => {
                        let key = self.id("dvportgroup-");
                        self.port_groups.push((key.clone(), name.clone()));
                        key
                    }
                };
            }
        }
        for (i, disk) in vm.disks.iter().enumerate() {
            let key = |suffix: &str| {
                (
                    self.datacenters[host.datacenter].clone(),
                    datastore_name.clone(),
                    disk_path(&vm.name, i, suffix),
                )
            };
            let data = key(data_suffix(&disk.backing));
            let descriptor = descriptor(disk, data.2.rsplit('/').next().unwrap_or_default());
            self.files.insert(key(""), descriptor.into());
            self.files.insert(data, disk.content.clone());
        }
        let id = match self.api_type {
            ApiType::Esxi => self.id(""),
            ApiType::VCenter => self.id("vm-"),
        };
        self.vms.push(PlacedVm {
            vm,
            id: id.clone(),
            host: host.id,
            datastore,
        });
        id
    }

    /// Changes a VM, by reference. Its files stay.
    ///
    /// # Panics
    /// If the VM does not exist.
    pub fn change_vm(&mut self, moref: &str, change: impl FnOnce(&mut MockVm)) {
        let placed = self.vms.iter_mut().find(|v| v.id == moref);
        change(&mut placed.expect("a known VM").vm);
    }

    /// Puts a file on a datastore. The names are those of
    /// [`crate::DatastoreLocation`].
    pub fn put_file(&mut self, location: &crate::DatastoreLocation, content: impl Into<Bytes>) {
        let key = (
            location.datacenter_path.clone(),
            location.datastore.clone(),
            location.path.clone(),
        );
        self.files.insert(key, content.into());
    }
}

pub(super) const ROOT_FOLDER: &str = "group-d1";

/// The path of a disk file: `vm/vm.vmdk`, `vm/vm_1-flat.vmdk`…
fn disk_path(vm: &str, index: usize, suffix: &str) -> String {
    let folder = vm.replace('/', "_");
    let number = if index == 0 {
        String::new()
    } else {
        format!("_{index}")
    };
    format!("{folder}/{folder}{number}{suffix}.vmdk")
}

fn data_suffix(backing: &DiskBacking) -> &'static str {
    match backing {
        DiskBacking::Flat | DiskBacking::Other(_) => "-flat",
        DiskBacking::Sparse => "-delta",
        DiskBacking::SeSparse => "-sesparse",
        DiskBacking::RawDevice { .. } => "-rdmp",
    }
}

fn descriptor(disk: &MockDisk, data_file: &str) -> String {
    let (create_type, extent) = match disk.backing {
        DiskBacking::Flat | DiskBacking::Other(_) => ("vmfs", "VMFS"),
        DiskBacking::Sparse => ("vmfsSparse", "VMFSSPARSE"),
        DiskBacking::SeSparse => ("seSparse", "SESPARSE"),
        DiskBacking::RawDevice { .. } => ("vmfsPassthroughRawDeviceMap", "VMFSRDM"),
    };
    let parent = if disk.has_parent {
        "12345678\nparentFileNameHint=\"base.vmdk\""
    } else {
        "ffffffff"
    };
    let filters = if disk.encrypted {
        "ddb.iofilters = \"vmwarevmcrypt\"\n"
    } else {
        ""
    };
    format!(
        "# Disk DescriptorFile\nversion=1\nencoding=\"UTF-8\"\nCID=d7980f7a\n\
         parentCID={parent}\ncreateType=\"{create_type}\"\n\n# Extent description\n\
         RW {} {extent} \"{data_file}\"\n\n# The Disk Data Base\n#DDB\n\n\
         ddb.adapterType = \"lsilogic\"\n{filters}",
        disk.content.len() / 512
    )
}

/// An object as the PropertyCollector sees it.
pub(super) struct Object {
    /// Its type and the types it derives from.
    pub types: &'static [&'static str],
    pub id: String,
    /// Path and `<val>` element.
    pub properties: Vec<(&'static str, String)>,
}

/// Every property path the mock knows, by type; asking for another one is
/// an `InvalidProperty` fault, as on a real server.
pub(super) const KNOWN_PROPERTIES: &[(&str, &[&str])] = &[
    ("Folder", &["name", "parent"]),
    ("Datacenter", &["name", "parent", "datastore"]),
    ("ComputeResource", &["name", "parent"]),
    ("HostSystem", &["name", "parent"]),
    ("Datastore", &["name", "parent", "summary.type"]),
    ("DistributedVirtualPortgroup", &["name", "parent", "key"]),
    (
        "VirtualMachine",
        &[
            "name",
            "parent",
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
    ),
];

fn val(kind: &str, content: &str) -> String {
    format!("<val xsi:type=\"{kind}\">{content}</val>")
}

fn string(text: &str) -> String {
    val("xsd:string", &escape(text))
}

fn reference(kind: &str, id: &str) -> String {
    format!(
        "<val type=\"{kind}\" xsi:type=\"ManagedObjectReference\">{}</val>",
        escape(id)
    )
}

impl MockInventory {
    pub(super) fn objects(&self) -> Vec<Object> {
        let mut out = Vec::new();
        for node in &self.nodes {
            let types: &[&str] = match node.kind {
                "ClusterComputeResource" => &["ClusterComputeResource", "ComputeResource"],
                "ComputeResource" => &["ComputeResource"],
                "Datacenter" => &["Datacenter"],
                "HostSystem" => &["HostSystem"],
                "Datastore" => &["Datastore"],
                _ => &["Folder"],
            };
            let mut properties = vec![("name", string(&node.name))];
            if let Some((kind, id)) = &node.parent {
                properties.push(("parent", reference(kind, id)));
            }
            if node.kind == "Datastore" {
                properties.push(("summary.type", string(&node.datastore_type)));
            }
            if node.kind == "Datacenter" {
                let list: String = self
                    .nodes
                    .iter()
                    .filter(|d| d.kind == "Datastore" && d.datacenter == node.datacenter)
                    .map(|d| {
                        format!(
                            "<ManagedObjectReference type=\"Datastore\" \
                             xsi:type=\"ManagedObjectReference\">{}</ManagedObjectReference>",
                            d.id
                        )
                    })
                    .collect();
                properties.push(("datastore", val("ArrayOfManagedObjectReference", &list)));
            }
            out.push(Object {
                types,
                id: node.id.clone(),
                properties,
            });
        }
        for (key, name) in &self.port_groups {
            out.push(Object {
                types: &["DistributedVirtualPortgroup", "Network"],
                id: key.clone(),
                properties: vec![("name", string(&stored_name(name))), ("key", string(key))],
            });
        }
        out.extend(self.vms.iter().map(|v| self.vm_object(v)));
        out
    }

    fn vm_object(&self, placed: &PlacedVm) -> Object {
        let vm = &placed.vm;
        let power = match vm.power_state {
            PowerState::Off | PowerState::Unknown => "poweredOff",
            PowerState::On => "poweredOn",
            PowerState::Suspended => "suspended",
        };
        let mut properties = vec![
            ("name", string(&stored_name(&vm.name))),
            ("runtime.powerState", val("VirtualMachinePowerState", power)),
            (
                "runtime.connectionState",
                val("VirtualMachineConnectionState", &vm.connection_state),
            ),
            ("runtime.host", reference("HostSystem", &placed.host)),
        ];
        if vm.has_snapshots {
            let tree = format!(
                "<currentSnapshot type=\"VirtualMachineSnapshot\">{0}-snapshot-1</currentSnapshot>\
                 <rootSnapshotList><snapshot type=\"VirtualMachineSnapshot\">{0}-snapshot-1\
                 </snapshot><name>before</name></rootSnapshotList>",
                placed.id
            );
            properties.push(("snapshot", val("VirtualMachineSnapshotInfo", &tree)));
        }
        if !vm.hidden_settings {
            let boot = format!(
                "<bootDelay>0</bootDelay><efiSecureBootEnabled>{}</efiSecureBootEnabled>\
                 <bootOrder xsi:type=\"VirtualMachineBootOptionsBootableDiskDevice\">\
                 <deviceKey>2000</deviceKey></bootOrder>",
                vm.secure_boot
            );
            let firmware = match vm.firmware {
                Firmware::Bios => "bios",
                Firmware::Efi => "efi",
            };
            properties.extend([
                (
                    "config.template",
                    val("xsd:boolean", &vm.template.to_string()),
                ),
                (
                    "config.uuid",
                    string(&format!(
                        "564d0000-0000-0000-0000-{:0>12}",
                        self.serial(placed)
                    )),
                ),
                ("config.guestId", string(&vm.guest_id)),
                ("config.guestFullName", string(&vm.guest_full_name)),
                ("config.annotation", string(&vm.annotation)),
                ("config.firmware", string(firmware)),
                (
                    "config.bootOptions",
                    val("VirtualMachineBootOptions", &boot),
                ),
                (
                    "config.hardware.numCPU",
                    val("xsd:int", &vm.cpus.to_string()),
                ),
                (
                    "config.hardware.numCoresPerSocket",
                    val("xsd:int", &vm.cores_per_socket.to_string()),
                ),
                (
                    "config.hardware.memoryMB",
                    val("xsd:int", &vm.memory_mib.to_string()),
                ),
                (
                    "config.hardware.device",
                    val("ArrayOfVirtualDevice", &self.devices(placed)),
                ),
            ]);
            if vm.home_encrypted {
                properties.push(("config.keyId", val("CryptoKeyId", KEY_ID)));
            }
        }
        Object {
            types: &["VirtualMachine"],
            id: placed.id.clone(),
            properties,
        }
    }

    fn serial(&self, placed: &PlacedVm) -> String {
        placed.id.chars().filter(char::is_ascii_digit).collect()
    }

    fn devices(&self, placed: &PlacedVm) -> String {
        let vm = &placed.vm;
        let datastore = &self.nodes[placed.datastore];
        let device = |kind: &str, key: i32, label: &str, rest: &str| {
            format!(
                "<VirtualDevice xsi:type=\"{kind}\"><key>{key}</key><deviceInfo>\
                 <label>{}</label><summary>x</summary></deviceInfo>{rest}</VirtualDevice>",
                escape(label)
            )
        };
        let mut out = String::new();
        // One controller for each kind and bus in use.
        let mut controllers: Vec<(i32, &MockDisk)> = Vec::new();
        for disk in &vm.disks {
            let key = controller_key(disk);
            match controllers.iter().position(|(k, _)| *k == key) {
                None => controllers.push((key, disk)),
                Some(i) if disk.shared_bus => controllers[i].1 = disk,
                Some(_) => {}
            }
        }
        for (key, disk) in controllers {
            let mut rest = format!("<busNumber>{}</busNumber>", disk.bus);
            let kind = match &disk.controller {
                ControllerKind::Scsi => {
                    let sharing = if disk.shared_bus {
                        "physicalSharing"
                    } else {
                        "noSharing"
                    };
                    rest.push_str(&format!("<sharedBus>{sharing}</sharedBus>"));
                    "ParaVirtualSCSIController"
                }
                ControllerKind::Ide => "VirtualIDEController",
                ControllerKind::Sata => "VirtualAHCIController",
                ControllerKind::Nvme => "VirtualNVMEController",
                ControllerKind::Other(name) => name,
            };
            out.push_str(&device(kind, key, "Controller", &rest));
        }
        if vm.vtpm {
            out.push_str(&device("VirtualTPM", 11000, "Virtual TPM", ""));
        }
        let drive = match &vm.iso {
            Some(iso) => format!(
                "<backing xsi:type=\"VirtualCdromIsoBackingInfo\"><fileName>{}</fileName></backing>",
                escape(iso)
            ),
            None => "<backing xsi:type=\"VirtualCdromRemotePassthroughBackingInfo\">\
                     <deviceName></deviceName></backing>"
                .to_owned(),
        };
        out.push_str(&device("VirtualCdrom", 16000, "CD/DVD drive 1", &drive));
        for (i, disk) in vm.disks.iter().enumerate() {
            let file = format!("[{}] {}", datastore.name, disk_path(&vm.name, i, ""));
            let kind = match &disk.backing {
                DiskBacking::Flat => "VirtualDiskFlatVer2BackingInfo",
                DiskBacking::Sparse => "VirtualDiskSparseVer2BackingInfo",
                DiskBacking::SeSparse => "VirtualDiskSeSparseBackingInfo",
                DiskBacking::RawDevice { .. } => "VirtualDiskRawDiskMappingVer1BackingInfo",
                DiskBacking::Other(name) => name,
            };
            let mut backing = format!(
                "<fileName>{}</fileName><datastore type=\"Datastore\">{}</datastore>",
                escape(&file),
                datastore.id
            );
            if let DiskBacking::RawDevice { physical } = disk.backing {
                let mode = if physical {
                    "physicalMode"
                } else {
                    "virtualMode"
                };
                backing.push_str(&format!("<compatibilityMode>{mode}</compatibilityMode>"));
            }
            backing.push_str(&format!("<diskMode>{}</diskMode>", escape(&disk.mode)));
            if disk.backing == DiskBacking::Flat {
                backing.push_str(&format!("<thinProvisioned>{}</thinProvisioned>", disk.thin));
            }
            if disk.has_parent {
                backing.push_str(&format!(
                    "<parent><fileName>{}</fileName><diskMode>persistent</diskMode></parent>",
                    escape(&file)
                ));
            }
            let sharing = if disk.multi_writer {
                "sharingMultiWriter"
            } else {
                "sharingNone"
            };
            backing.push_str(&format!("<sharing>{sharing}</sharing>"));
            if disk.encrypted {
                backing.push_str(&format!("<keyId>{KEY_ID}</keyId>"));
            }
            let rest = format!(
                "<backing xsi:type=\"{kind}\">{backing}</backing>\
                 <controllerKey>{}</controllerKey><unitNumber>{}</unitNumber>\
                 <capacityInKB>{}</capacityInKB><capacityInBytes>{}</capacityInBytes>",
                controller_key(disk),
                disk.unit,
                disk.content.len() / 1024,
                disk.content.len()
            );
            let label = format!("Hard disk {}", i + 1);
            out.push_str(&device("VirtualDisk", disk_key(disk), &label, &rest));
        }
        for (i, nic) in vm.nics.iter().enumerate() {
            let kind = match &nic.kind {
                NicKind::E1000 => "VirtualE1000",
                NicKind::E1000e => "VirtualE1000e",
                NicKind::Vmxnet => "VirtualVmxnet",
                NicKind::Vmxnet2 => "VirtualVmxnet2",
                NicKind::Vmxnet3 => "VirtualVmxnet3",
                NicKind::PcNet32 => "VirtualPCNet32",
                NicKind::Sriov => "VirtualSriovEthernetCard",
                NicKind::Other(name) => name,
            };
            let backing = match &nic.network {
                NicNetwork::PortGroup { name } => format!(
                    "<backing xsi:type=\"VirtualEthernetCardNetworkBackingInfo\">\
                     <deviceName>{}</deviceName></backing>",
                    escape(&stored_name(name))
                ),
                NicNetwork::Distributed { key, .. } => format!(
                    "<backing xsi:type=\
                     \"VirtualEthernetCardDistributedVirtualPortBackingInfo\"><port>\
                     <switchUuid>50 0c</switchUuid><portgroupKey>{}</portgroupKey></port></backing>",
                    escape(key)
                ),
                NicNetwork::Opaque { id, kind } => format!(
                    "<backing xsi:type=\"VirtualEthernetCardOpaqueNetworkBackingInfo\">\
                     <opaqueNetworkId>{}</opaqueNetworkId>\
                     <opaqueNetworkType>{}</opaqueNetworkType></backing>",
                    escape(id),
                    escape(kind)
                ),
                NicNetwork::Unknown => String::new(),
            };
            let rest = format!(
                "{backing}<connectable><startConnected>true</startConnected>\
                 <allowGuestControl>true</allowGuestControl><connected>false</connected>\
                 </connectable><controllerKey>100</controllerKey><unitNumber>{}</unitNumber>\
                 <addressType>assigned</addressType><macAddress>{}</macAddress>",
                i + 7,
                escape(&nic.mac)
            );
            let label = format!("Network adapter {}", i + 1);
            out.push_str(&device(kind, 4000 + i as i32, &label, &rest));
        }
        out
    }
}

const KEY_ID: &str = "<keyId>key-1</keyId><providerId><id>kms</id></providerId>";

/// First controller key of a kind, first disk key, and disks per bus.
fn keys(kind: &ControllerKind) -> (i32, i32, i32) {
    match kind {
        ControllerKind::Scsi => (1000, 2000, 16),
        ControllerKind::Ide => (200, 3000, 2),
        ControllerKind::Sata => (15000, 16001, 30),
        ControllerKind::Nvme => (31000, 32000, 64),
        ControllerKind::Other(_) => (50000, 51000, 16),
    }
}

fn controller_key(disk: &MockDisk) -> i32 {
    keys(&disk.controller).0 + disk.bus as i32
}

fn disk_key(disk: &MockDisk) -> i32 {
    let (_, first, per_bus) = keys(&disk.controller);
    first + disk.bus as i32 * per_bus + disk.unit as i32
}
