//! Why a disk image could not be read.

use std::fmt;
use std::io;

/// Why a disk could not be opened, read or sent. The text of each is meant
/// for the user.
#[derive(Debug)]
pub enum DiskError {
    /// The file or the link failed.
    Io(io::Error),
    /// A sound image of a kind this reader does not take.
    Unsupported(UnsupportedDisk),
    /// The image is damaged or cut short: what is wrong with it.
    Corrupt(String),
    /// Not a VMDK, VHDX or qcow2 image.
    UnknownFormat,
    /// A file of a VMDK kept in several files is missing: its name.
    MissingExtent(String),
    /// A VMDK names a file by a path, not by a name next to it.
    BadExtentName(String),
    /// The disk has no bytes.
    Empty,
    /// The disk is larger than a VHD can hold: its size.
    TooLargeForVhd(u64),
    /// A read past the end of the disk (an error of the caller).
    OutOfRange,
}

/// A sound image of a kind this reader does not take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedDisk {
    /// The disk's size is not a multiple of 512 bytes.
    SizeNotSectors(u64),
    /// A VMware snapshot in the `seSparse` format.
    VmdkSeSparse,
    /// A VMware snapshot in the `vmfsSparse` format (`COWD`).
    VmdkVmfsSparse,
    /// A VMDK holding only the changes to another disk.
    VmdkParent,
    /// One file of a VMDK kept in several, opened without the descriptor.
    VmdkPart,
    /// A VMDK that stands for a physical disk or partition.
    VmdkDevice,
    VmdkEncrypted,
    VmdkVersion(u32),
    /// The number of a compression this reader does not know.
    VmdkCompression(u16),
    /// The type of an extent this reader does not know.
    VmdkExtentType(String),
    /// A VHDX holding only the changes to another disk.
    VhdxDifferencing,
    /// A VHDX with changes left in its log.
    VhdxNotClosed,
    VhdxVersion(u16),
    /// The GUID of something in the VHDX a reader must know.
    VhdxRequiredItem(String),
    /// A qcow2 image on top of another image.
    Qcow2Backing,
    Qcow2Encrypted,
    /// A qcow2 image whose data is in another file.
    Qcow2ExternalData,
    Qcow2Version(u32),
    /// The number of a compression this reader does not know.
    Qcow2Compression(u8),
    /// log2 of a cluster size over QEMU's limit of 2 MiB.
    Qcow2ClusterSize(u32),
    /// QEMU marked the image as corrupt.
    Qcow2MarkedCorrupt,
    /// The name of a feature a reader must know.
    Qcow2Feature(String),
}

impl DiskError {
    pub(super) fn corrupt(why: impl Into<String>) -> Self {
        Self::Corrupt(why.into())
    }
}

impl DiskError {
    /// A stable name of the problem and its detail (a size, a file name, a
    /// version; may be empty), for a window that words it itself.
    pub fn key(&self) -> (&'static str, String) {
        use UnsupportedDisk as U;
        let none = String::new;
        match self {
            Self::Io(e) => ("io", e.to_string()),
            Self::Corrupt(why) => ("corrupt", why.clone()),
            Self::UnknownFormat => ("unknown_format", none()),
            Self::MissingExtent(n) => ("missing_extent", n.clone()),
            Self::BadExtentName(n) => ("bad_extent_name", n.clone()),
            Self::Empty => ("empty", none()),
            Self::TooLargeForVhd(size) => ("too_large", size.to_string()),
            Self::OutOfRange => ("corrupt", self.to_string()),
            Self::Unsupported(u) => match u {
                U::SizeNotSectors(n) => ("size_not_sectors", n.to_string()),
                U::VmdkSeSparse => ("vmdk_snapshot", "seSparse".into()),
                U::VmdkVmfsSparse => ("vmdk_snapshot", "vmfsSparse".into()),
                U::VmdkParent => ("vmdk_parent", none()),
                U::VmdkPart => ("vmdk_part", none()),
                U::VmdkDevice => ("vmdk_device", none()),
                U::VmdkEncrypted => ("vmdk_encrypted", none()),
                U::VhdxDifferencing => ("vhdx_differencing", none()),
                U::VhdxNotClosed => ("vhdx_not_closed", none()),
                U::Qcow2Backing => ("qcow2_backing", none()),
                U::Qcow2Encrypted => ("qcow2_encrypted", none()),
                U::Qcow2ExternalData => ("qcow2_external_data", none()),
                U::Qcow2MarkedCorrupt => ("qcow2_marked_corrupt", none()),
                // Details for whoever made the image.
                U::VmdkVersion(_)
                | U::VmdkCompression(_)
                | U::VmdkExtentType(_)
                | U::VhdxVersion(_)
                | U::VhdxRequiredItem(_)
                | U::Qcow2Version(_)
                | U::Qcow2Compression(_)
                | U::Qcow2ClusterSize(_)
                | U::Qcow2Feature(_) => ("unsupported", u.to_string()),
            },
        }
    }
}

impl From<UnsupportedDisk> for DiskError {
    fn from(u: UnsupportedDisk) -> Self {
        Self::Unsupported(u)
    }
}

impl From<io::Error> for DiskError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// For readers that go through `std::io` or tokio's: the error is kept as the
/// source of the `io::Error`.
impl From<DiskError> for io::Error {
    fn from(e: DiskError) -> Self {
        match e {
            DiskError::Io(e) => e,
            e => Self::new(io::ErrorKind::InvalidData, e),
        }
    }
}

impl fmt::Display for DiskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "the disk image could not be read: {e}"),
            Self::Unsupported(u) => u.fmt(f),
            Self::Corrupt(why) => write!(f, "the disk image is damaged: {why}"),
            Self::UnknownFormat => f.write_str("the file is not a VMDK, VHDX or qcow2 disk image"),
            Self::MissingExtent(n) => {
                write!(f, "the disk is kept in several files and {n} is missing")
            }
            Self::BadExtentName(n) => write!(
                f,
                "the disk's descriptor names \"{n}\", which is not a file next to it"
            ),
            Self::Empty => f.write_str("the disk is empty"),
            Self::TooLargeForVhd(size) => write!(
                f,
                "the disk is {} GiB, over the 2040 GiB a VHD can hold",
                size.div_ceil(1 << 30)
            ),
            Self::OutOfRange => f.write_str("a read past the end of the disk"),
        }
    }
}

impl std::error::Error for DiskError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Unsupported(u) => Some(u),
            _ => None,
        }
    }
}

impl fmt::Display for UnsupportedDisk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SizeNotSectors(n) => write!(
                f,
                "the disk's size of {n} bytes is not a multiple of 512 bytes"
            ),
            Self::VmdkSeSparse => f.write_str(
                "the VMDK is a VMware snapshot (seSparse): consolidate the VM's snapshots first",
            ),
            Self::VmdkVmfsSparse => f.write_str(
                "the VMDK is a VMware snapshot (vmfsSparse): consolidate the VM's snapshots first",
            ),
            Self::VmdkParent => f.write_str(
                "the VMDK holds only the changes to a parent disk: consolidate the snapshots or make a full clone first",
            ),
            Self::VmdkPart => f.write_str(
                "the file is one part of a VMDK kept in several files: choose the disk's descriptor instead",
            ),
            Self::VmdkDevice => {
                f.write_str("the VMDK stands for a physical disk (a raw device mapping)")
            }
            Self::VmdkEncrypted => f.write_str("the VMDK is encrypted"),
            Self::VmdkVersion(v) => write!(f, "VMDK version {v} is not supported"),
            Self::VmdkCompression(c) => write!(f, "VMDK compression {c} is not supported"),
            Self::VmdkExtentType(t) => write!(f, "VMDK extents of type {t} are not supported"),
            Self::VhdxDifferencing => f.write_str(
                "the VHDX is a differencing disk: merge it into its parent first",
            ),
            Self::VhdxNotClosed => f.write_str(
                "the VHDX was not closed cleanly: attach it once in Windows or Hyper-V and detach it",
            ),
            Self::VhdxVersion(v) => write!(f, "VHDX version {v} is not supported"),
            Self::VhdxRequiredItem(g) => {
                write!(f, "the VHDX uses a feature that is not supported ({g})")
            }
            Self::Qcow2Backing => f.write_str(
                "the qcow2 image needs a backing file: flatten it with qemu-img convert first",
            ),
            Self::Qcow2Encrypted => f.write_str("the qcow2 image is encrypted"),
            Self::Qcow2ExternalData => {
                f.write_str("the qcow2 image keeps its data in an external file")
            }
            Self::Qcow2Version(v) => write!(f, "qcow version {v} is not supported"),
            Self::Qcow2Compression(c) => write!(f, "qcow2 compression {c} is not supported"),
            Self::Qcow2ClusterSize(bits) => {
                write!(f, "qcow2 clusters of 2^{bits} bytes are not supported")
            }
            Self::Qcow2MarkedCorrupt => f.write_str(
                "the qcow2 image is marked as corrupt: repair it with qemu-img check first",
            ),
            Self::Qcow2Feature(n) => {
                write!(f, "the qcow2 image uses a feature that is not supported ({n})")
            }
        }
    }
}

impl std::error::Error for UnsupportedDisk {}
