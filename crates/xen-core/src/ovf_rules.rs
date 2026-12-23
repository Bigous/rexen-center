//! The OVF/OVA and disk image wizards' rules (F11b): which file the Import
//! wizard was given, the rows of its storage and network pages and their
//! defaults, and the Export wizard's OVF checks.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use xapi::{Network, NetworkRecord, Ref, Sr, SrRecord, VmRecord};

use crate::disk::{DiskError, DiskFormat, DiskReader};
use crate::disk_image::{self, Image, ImageFormat, Unsupported};
use crate::disk_upload::DiskData;
use crate::model::ConnectionModel;
use crate::ovf::{self, Envelope};
use crate::ovf_package::Package;
use crate::ovf_run::errors;
use crate::storage::client_error;

/// What the Import wizard's source names (`ImportWizard.ImportType`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceKind {
    /// `.xva` (`.xva.gz`: compressed).
    Xva {
        compressed: bool,
    },
    /// `.ovf`, `.ova` (`.ova.gz`: compressed).
    Ovf {
        ova: bool,
        compressed: bool,
    },
    /// A disk image: `.vhd`, `.vmdk`, `.vhdx`, `.qcow2`, raw images and ISOs
    /// (`.img`, `.raw`, `.iso`), and `.wim`, named to be refused.
    Image,
    Unknown,
}

/// `CheckIsSupportedType`: by the name's extension (lower case).
pub fn source_kind(path: &str) -> SourceKind {
    let p = path.trim().to_lowercase();
    if p.ends_with(".xva") || p.ends_with(".xva.gz") {
        return SourceKind::Xva {
            compressed: p.ends_with(".gz"),
        };
    }
    if p.ends_with(".ovf") || p.ends_with(".ova") || p.ends_with(".ova.gz") {
        return SourceKind::Ovf {
            ova: !p.ends_with(".ovf"),
            compressed: p.ends_with(".gz"),
        };
    }
    if [
        ".vhd", ".vmdk", ".img", ".raw", ".iso", ".vhdx", ".qcow2", ".qcow", ".wim",
    ]
    .iter()
    .any(|e| p.ends_with(e))
    {
        return SourceKind::Image;
    }
    SourceKind::Unknown
}

/// A disk of another hypervisor, converted while it is imported.
#[derive(Debug, Clone)]
pub struct ConvertedDisk {
    /// The file, as the package names it.
    pub file: String,
    pub format: DiskFormat,
    pub virtual_size: u64,
    data: Arc<OnceLock<Option<u64>>>,
}

impl ConvertedDisk {
    /// Notes the disk and starts adding up its data, which reads the
    /// image's tables, on a thread of its own.
    fn new(file: &str, disk: Arc<dyn DiskReader>) -> Self {
        let data = Arc::new(OnceLock::new());
        let made = Self {
            file: file.to_owned(),
            format: disk.format(),
            virtual_size: disk.virtual_size(),
            data: data.clone(),
        };
        std::thread::spawn(move || {
            let size = crate::disk::block_on(stored(&*disk));
            let _ = data.set(size.ok().and_then(Result::ok));
        });
        made
    }

    /// The bytes the image holds data for: `None` while they are added up,
    /// `Some(None)` when they cannot be.
    pub fn data_size(&self) -> Option<Option<u64>> {
        self.data.get().copied()
    }
}

/// The bytes `disk` has data for.
async fn stored(disk: &dyn DiskReader) -> Result<u64, DiskError> {
    let (mut at, mut sum) = (0, 0);
    while at < disk.virtual_size() {
        let run = disk.run_at(at, disk.virtual_size() - at).await?;
        at += run.len;
        if run.allocated {
            sum += run.len;
        }
    }
    Ok(sum)
}

/// A disk image file, as the source page needs it.
#[derive(Debug, Clone)]
pub struct ImageFile {
    /// The size of the disk it holds.
    pub virtual_size: u64,
    pub file_size: u64,
    /// When it is converted on its way.
    pub converted: Option<ConvertedDisk>,
}

/// Looks at a disk image file. The error is one of [`errors`]'.
pub fn inspect_image(path: &Path) -> xapi::Result<ImageFile> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lower = name.to_lowercase();
    let unsupported =
        |kind: Unsupported| client_error(errors::OVF_UNSUPPORTED_DISK, &[&name, kind.name()]);
    // A name that says so is refused even when the content is unreadable.
    if lower.ends_with(".wim") {
        return Err(unsupported(Unsupported::Wim));
    }
    let file_error =
        |e: std::io::Error| client_error(errors::OVF_FILE_ERROR, &[&name, &e.to_string()]);
    match disk_image::inspect(path).map_err(file_error)? {
        Image::Unsupported(kind) => Err(unsupported(kind)),
        Image::Convertible(_) => {
            let failed = |e: &DiskError| crate::disk_upload::disk_failure(&name, e);
            let disk = crate::disk::block_on(crate::disk::open_file(path))
                .map_err(file_error)?
                .map_err(|e| failed(&e))?;
            Ok(ImageFile {
                virtual_size: disk.virtual_size(),
                file_size: std::fs::metadata(path).map_err(file_error)?.len(),
                converted: Some(ConvertedDisk::new(&name, disk)),
            })
        }
        Image::Supported {
            format,
            virtual_size,
            file_size,
        } => {
            // Raw bytes under the name of a format that has a signature:
            // the file is damaged, or not what it says. The data file of a
            // flat VMDK is the exception.
            let signed = [".vhdx", ".qcow2", ".qcow", ".vmdk"]
                .iter()
                .any(|e| lower.ends_with(e));
            if signed && format == ImageFormat::Raw && !lower.ends_with("-flat.vmdk") {
                return Err(crate::disk_upload::disk_failure(
                    &name,
                    &DiskError::UnknownFormat,
                ));
            }
            Ok(ImageFile {
                virtual_size,
                file_size,
                converted: None,
            })
        }
    }
}

/// The disk format a descriptor's `Disk@format` names.
fn declared_format(uri: &str) -> Option<&'static str> {
    let uri = uri.to_lowercase();
    [
        ("vmdk", "VMDK"),
        ("vhdx", "VHDX"),
        ("qcow", "qcow2"),
        ("vhd", "VHD"),
    ]
    .iter()
    .find(|(key, _)| uri.contains(key))
    .map(|(_, name)| *name)
}

/// The descriptor's format and the file's, when they differ. A package that
/// says VHD and holds a raw image is taken as it is.
pub fn format_mismatch(declared: &str, image: &Image) -> Option<(&'static str, &'static str)> {
    let declared = declared_format(declared)?;
    let found = match image {
        Image::Convertible(f) => f.name(),
        Image::Supported {
            format: ImageFormat::Vhd | ImageFormat::FixedVhd,
            ..
        } => "VHD",
        Image::Supported {
            format: ImageFormat::Iso,
            ..
        } => "ISO",
        Image::Supported {
            format: ImageFormat::Raw,
            ..
        } => "raw",
        // Refused for what it is.
        Image::Unsupported(_) => return None,
    };
    let differ = declared != found && (declared != "VHD" || matches!(image, Image::Convertible(_)));
    differ.then_some((declared, found))
}

/// Looks at every disk of the package: the ones that are converted on their
/// way, or the error (one of [`errors`]') of the first that cannot be
/// imported. A compressed file is looked at once expanded, by the import.
pub fn converted_disks(package: &Package) -> xapi::Result<Vec<ConvertedDisk>> {
    let mut out = Vec::new();
    for f in &package.envelope.files {
        if f.compression.is_some() {
            continue;
        }
        let Ok(pf) = package.open_file(&f.href) else {
            continue;
        };
        // The other files (an ISO, the parts of a split VMDK) are not disks.
        let Some(disk) = package
            .envelope
            .disks
            .iter()
            .find(|d| !d.file_ref.is_empty() && f.id.contains(&d.file_ref))
        else {
            continue;
        };
        let opened = crate::disk::block_on(crate::ovf_run::open_disk(
            package,
            &f.href,
            &disk.format,
            &package.path_of(&f.href),
            pf.offset,
            pf.len,
        ))
        .map_err(|e| client_error(errors::OVF_FILE_ERROR, &[&f.href, &e.to_string()]))?;
        if let (DiskData::Reader(disk), _) = opened? {
            out.push(ConvertedDisk::new(&f.href, disk));
        }
    }
    Ok(out)
}

/// A disk row of the storage page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskRow {
    pub system: String,
    pub vm: String,
    /// The disk item's `InstanceID`.
    pub item: String,
    pub label: String,
    /// The room the disk needs (its capacity, else its file's size).
    pub size: u64,
}

/// An interface row of the network page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NicRow {
    pub system: String,
    pub vm: String,
    pub item: String,
    pub label: String,
    /// The MAC the package gives (empty: generated).
    pub mac: String,
    /// The item's connection (a network name or uuid).
    pub connection: String,
}

/// The disk rows of `systems` ((id, VM name) pairs).
pub fn disk_rows(env: &Envelope, systems: &[(String, String)]) -> Vec<DiskRow> {
    let mut out = Vec::new();
    for (id, vm) in systems {
        let Some(hw) = env.system(id).and_then(ovf::hardware) else {
            continue;
        };
        for r in hw.items.iter().filter(|r| r.is_disk()) {
            let Some((d, f)) = env.disk_of(r) else {
                continue;
            };
            out.push(DiskRow {
                system: id.clone(),
                vm: vm.clone(),
                item: r.instance_id.clone(),
                label: if r.element_name.is_empty() {
                    f.href.clone()
                } else {
                    r.element_name.clone()
                },
                size: if d.capacity > 0 {
                    d.capacity
                } else {
                    f.size.unwrap_or(0)
                },
            });
        }
    }
    out
}

/// The interface rows of `systems`.
pub fn nic_rows(env: &Envelope, systems: &[(String, String)]) -> Vec<NicRow> {
    let mut out = Vec::new();
    for (id, vm) in systems {
        let Some(hw) = env.system(id).and_then(ovf::hardware) else {
            continue;
        };
        for r in hw
            .items
            .iter()
            .filter(|r| r.resource_type == ovf::resource::NIC)
        {
            let connection = r
                .connection_value("network")
                .or_else(|| r.connection.first().cloned())
                .unwrap_or_default();
            out.push(NicRow {
                system: id.clone(),
                vm: vm.clone(),
                item: r.instance_id.clone(),
                label: if !r.element_name.is_empty() {
                    r.element_name.clone()
                } else if !connection.is_empty() {
                    connection.clone()
                } else {
                    String::new()
                },
                mac: ovf::mac_with_colons(&r.address),
                connection,
            });
        }
    }
    out
}

/// The network an interface goes on by default: the offered network the
/// package names (by uuid, then name, then bridge), else the first one.
pub fn default_network(
    row: &NicRow,
    offered: &[(&Ref<Network>, &Arc<NetworkRecord>)],
) -> Option<Ref<Network>> {
    let c = row.connection.trim();
    if !c.is_empty() {
        let by = |f: &dyn Fn(&NetworkRecord) -> bool| {
            offered
                .iter()
                .find(|(_, n)| f(n))
                .map(|(r, _)| (*r).clone())
        };
        if let Some(r) = by(&|n| n.uuid == c)
            .or_else(|| by(&|n| n.name_label == c))
            .or_else(|| by(&|n| !n.bridge.is_empty() && n.bridge == c))
        {
            return Some(r);
        }
    }
    offered.first().map(|(r, _)| (*r).clone())
}

/// The SR disks go on by default: the pool's default SR when offered, else
/// the first offered.
pub fn default_sr(
    model: &ConnectionModel,
    offered: &[(&Ref<Sr>, &Arc<SrRecord>)],
) -> Option<Ref<Sr>> {
    let default = model.pool().map(|(_, p)| p.default_sr.clone());
    offered
        .iter()
        .find(|(r, _)| Some(*r) == default.as_ref())
        .or_else(|| offered.first())
        .map(|(r, _)| (*r).clone())
}

/// The free room of an SR (its size less what it uses).
pub fn sr_free(sr: &SrRecord) -> u64 {
    (sr.physical_size - sr.physical_utilisation).max(0) as u64
}

/// `SR.DISK_MAX_SIZE` (2 TiB): larger disks cannot go into an OVF.
pub const OVF_DISK_MAX: i64 = 2 << 40;

/// `ExportSelectVMsPage`: the VM's disks add up to more than an OVF
/// takes.
pub fn too_large_for_ovf(model: &ConnectionModel, vm: &VmRecord) -> bool {
    crate::xva::export_space(model, vm) > OVF_DISK_MAX
}

/// The VM has a vTPM (its data is not kept in an OVF).
pub fn has_vtpm(vm: &VmRecord) -> bool {
    !vm.vtpms.is_empty()
}

/// `ApplianceExistsCheck`: `dir/name/name.ovf` or `dir/name/name.ova`
/// (or `.ova.gz`) exists.
pub fn appliance_exists(dir: &Path, name: &str) -> bool {
    let d = dir.join(name);
    ["ovf", "ova", "ova.gz"]
        .iter()
        .any(|e| d.join(format!("{name}.{e}")).exists())
}

/// `ImageVMConfigPage` limits: memory from 256 MiB to 1 TiB, in MB.
pub const IMAGE_MEMORY_MIN_MB: i64 = 256;
pub const IMAGE_MEMORY_MAX_MB: i64 = 1 << 20;
/// CPUs from 1 to 256.
pub const IMAGE_CPUS_MAX: i64 = 256;

/// The boot mode of a disk image's VM (`ImportBootOptionPage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageBoot {
    Bios,
    Uefi,
    SecureUefi,
}

impl ImageBoot {
    /// (boot parameters, platform keys) added to the envelope.
    pub fn settings(self) -> (&'static str, &'static str) {
        match self {
            Self::Bios => ("", ""),
            Self::Uefi => ("firmware=uefi;", ""),
            Self::SecureUefi => ("firmware=uefi;", "secureboot=true;"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources() {
        assert_eq!(source_kind("a.XVA"), SourceKind::Xva { compressed: false });
        assert_eq!(
            source_kind("a.xva.gz"),
            SourceKind::Xva { compressed: true }
        );
        assert_eq!(
            source_kind("/x/a.ova.gz"),
            SourceKind::Ovf {
                ova: true,
                compressed: true
            }
        );
        assert_eq!(
            source_kind("a.ovf"),
            SourceKind::Ovf {
                ova: false,
                compressed: false
            }
        );
        for i in [
            "a.vhd", "a.vmdk", "a.iso", "a.img", "a.raw", "a.qcow2", "a.vhdx", "a.wim",
        ] {
            assert_eq!(source_kind(i), SourceKind::Image, "{i}");
        }
        assert_eq!(source_kind("a.txt"), SourceKind::Unknown);
    }

    #[test]
    fn rows_and_defaults() {
        let vm = ovf::ExportedVm {
            id: "s1".into(),
            name: "vm".into(),
            vcpus_at_startup: 1,
            vcpus_max: 1,
            memory_mib: 512,
            nics: vec![(
                "net-uuid-2".into(),
                "B".into(),
                String::new(),
                "02:00:00:00:00:01".into(),
            )],
            disks: vec![ovf::ExportedDisk {
                disk_id: "d1".into(),
                file: "d1.vhd".into(),
                name: "root".into(),
                capacity: 5 << 30,
                userdevice: "0".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let env = Envelope::parse(&ovf::export_descriptor("p", &[vm], &[])).unwrap();
        let systems = vec![("s1".to_owned(), "vm".to_owned())];
        let d = disk_rows(&env, &systems);
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].label.as_str(), d[0].size), ("root", 5 << 30));
        let n = nic_rows(&env, &systems);
        assert_eq!(n[0].connection, "net-uuid-2");
        assert_eq!(n[0].mac, "02:00:00:00:00:01");
        let a = Arc::new(NetworkRecord {
            uuid: "net-uuid-1".into(),
            name_label: "A".into(),
            ..Default::default()
        });
        let b = Arc::new(NetworkRecord {
            uuid: "net-uuid-2".into(),
            name_label: "B".into(),
            ..Default::default()
        });
        let (ra, rb) = (Ref::new("a"), Ref::new("b"));
        let offered = vec![(&ra, &a), (&rb, &b)];
        assert_eq!(default_network(&n[0], &offered), Some(rb.clone()));
        let other = NicRow {
            connection: "elsewhere".into(),
            ..n[0].clone()
        };
        assert_eq!(default_network(&other, &offered), Some(ra));
    }

    #[test]
    fn declared_and_found_formats() {
        let raw = Image::Supported {
            format: ImageFormat::Raw,
            virtual_size: 512,
            file_size: 512,
        };
        let vmdk = Image::Convertible(DiskFormat::Vmdk);
        let uri = "http://www.vmware.com/interfaces/specifications/vmdk.html#streamOptimized";
        assert_eq!(format_mismatch(uri, &vmdk), None);
        assert_eq!(format_mismatch("", &vmdk), None);
        assert_eq!(format_mismatch("urn:other", &raw), None);
        assert_eq!(format_mismatch(ovf::VHD_FORMAT, &raw), None);
        assert_eq!(format_mismatch(uri, &raw), Some(("VMDK", "raw")));
        assert_eq!(
            format_mismatch(ovf::VHD_FORMAT, &vmdk),
            Some(("VHD", "VMDK"))
        );
        assert_eq!(
            format_mismatch(uri, &Image::Convertible(DiskFormat::Qcow2)),
            Some(("VMDK", "qcow2"))
        );
    }
}
