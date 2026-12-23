//! Disks of other hypervisors: readers of VMDK, VHDX and qcow2 images, in
//! Rust only.
//!
//! * [`ByteSource`] is where an image's bytes come from: a file, a window of
//!   a file (a member of an OVA), or anything that answers "these bytes at
//!   this offset" (HTTPS range requests).
//! * [`open`] recognises the format by its first bytes and gives a
//!   [`DiskReader`]: the size of the disk, its bytes at any offset (holes
//!   read as zeros) and which ranges are stored in the image. A VMDK kept in
//!   several files finds the others through an [`ExtentResolver`].
//! * [`vhd_stream`] makes a dynamic VHD of a [`DiskReader`] while it is
//!   sent.
//! * Every refusal is its own [`UnsupportedDisk`]; a damaged image is
//!   [`DiskError::Corrupt`], and a failing file or link [`DiskError::Io`].
//!
//! **Untrusted input.** Nothing here trusts a field of an image: every table
//! and every piece of data is checked to lie inside the file before it is
//! read, tables are read in pages kept in a cache of a fixed size, never
//! whole, and a compressed piece is unpacked into a buffer of the size it
//! must have. The memory used has a fixed limit, whatever the image says.
//!
//! **One pass over a stream.** There is no reader of a `streamOptimized` VMDK
//! from a stream that cannot seek: a dynamic VHD starts with the table of its
//! blocks, which such a stream gives only at its end. The members of an OVA
//! are windows of a file that seeks, and a datastore answers range requests,
//! so the grain directory at the end of the disk can be read first.

mod error;
mod map;
pub mod qcow2;
mod source;
mod unpack;
pub mod vhd_stream;
pub mod vhdx;
pub mod vmdk;

#[cfg(test)]
mod tests;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;

pub use error::{DiskError, UnsupportedDisk};
pub use source::{ByteSource, ExtentResolver, FileSource, FolderExtents, NoExtents};

use map::{Map, Mapped, Piece, Place};

/// A boxed future, so that the traits here can be used as `dyn`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The largest disk any of the formats holds (VHDX and VMDK: 64 TiB).
const MAX_DISK: u64 = 64 << 40;

/// The format of a disk image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskFormat {
    /// The disk's bytes as they are ([`open_raw`]; never detected).
    Raw,
    Vmdk,
    Vhdx,
    Qcow2,
}

impl DiskFormat {
    /// The format's usual name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Vmdk => "VMDK",
            Self::Vhdx => "VHDX",
            Self::Qcow2 => "qcow2",
        }
    }
}

/// A piece of a disk that is all stored or all left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    /// Its length, never 0.
    pub len: u64,
    /// Whether the image holds data for it. When false it reads as zeros;
    /// when true it may still hold zeros.
    pub allocated: bool,
}

/// The disk an image holds.
pub trait DiskReader: Send + Sync {
    fn format(&self) -> DiskFormat;

    /// The size of the disk in bytes, a multiple of 512.
    fn virtual_size(&self) -> u64;

    /// `len` bytes of the disk at `offset`; what the image leaves out reads
    /// as zeros. The range must lie inside the disk
    /// ([`DiskError::OutOfRange`]). The answer is held in memory: read a
    /// large range in pieces.
    fn read_at<'a>(&'a self, offset: u64, len: usize) -> BoxFuture<'a, Result<Bytes, DiskError>>;

    /// The run that starts at `offset`, of at most `max` bytes, from the
    /// image's tables only: no data is read. `offset` must lie inside the
    /// disk and `max` must not be 0. The run after it may be of the same
    /// kind.
    fn run_at<'a>(&'a self, offset: u64, max: u64) -> BoxFuture<'a, Result<Run, DiskError>>;
}

/// The format of an image that starts with `head` (512 bytes are enough);
/// `None` when it is not one of the formats read here.
pub fn detect(head: &[u8]) -> Option<DiskFormat> {
    if vmdk::is_vmdk(head) {
        Some(DiskFormat::Vmdk)
    } else if head.starts_with(b"vhdxfile") {
        Some(DiskFormat::Vhdx)
    } else if head.starts_with(b"QFI\xfb") {
        Some(DiskFormat::Qcow2)
    } else {
        None
    }
}

/// Opens the disk image in `source`, of any format [`detect`] knows.
/// `extents` finds the other files of a VMDK kept in several; give
/// [`NoExtents`] when there cannot be any.
pub async fn open(
    source: Arc<dyn ByteSource>,
    extents: &dyn ExtentResolver,
) -> Result<Arc<dyn DiskReader>, DiskError> {
    let head_len = source.len().min(512) as usize;
    let head = source::read_exact(&*source, 0, head_len).await?;
    match detect(&head) {
        Some(DiskFormat::Vmdk) => vmdk::open(source, extents).await,
        Some(DiskFormat::Vhdx) => vhdx::open(source).await,
        Some(DiskFormat::Qcow2) => qcow2::open(source).await,
        Some(DiskFormat::Raw) | None => Err(DiskError::UnknownFormat),
    }
}

/// Opens the image file at `path`; the other files of a VMDK are looked for
/// in its folder.
pub async fn open_file(path: &std::path::Path) -> Result<Arc<dyn DiskReader>, DiskError> {
    let folder = path.parent().unwrap_or(std::path::Path::new("")).to_owned();
    let path = path.to_owned();
    let file = tokio::task::spawn_blocking(move || FileSource::open(&path))
        .await
        .map_err(|e| DiskError::Io(std::io::Error::other(e)))??;
    open(Arc::new(file), &FolderExtents::new(folder)).await
}

/// Runs `work` to its end on a thread of its own, for callers outside of
/// tokio (a window looking at a file).
pub fn block_on<T: Send>(work: impl Future<Output = T> + Send) -> std::io::Result<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread().build()?;
                Ok(runtime.block_on(work))
            })
            .join()
            .unwrap_or_else(|_| Err(std::io::Error::other("reading the disk panicked")))
    })
}

/// The bytes of `source` as a disk: a raw image, or the flat extent of a VMDK
/// (`<name>-flat.vmdk`) without its descriptor.
pub fn open_raw(source: Arc<dyn ByteSource>) -> Result<Arc<dyn DiskReader>, DiskError> {
    let size = check_size(source.len())?;
    Ok(Arc::new(Mapped::new(DiskFormat::Raw, Raw { source, size })))
}

struct Raw {
    source: Arc<dyn ByteSource>,
    size: u64,
}

impl Map for Raw {
    type Packed = std::convert::Infallible;

    fn size(&self) -> u64 {
        self.size
    }

    fn source(&self, _id: u32) -> &dyn ByteSource {
        &*self.source
    }

    async fn map(&self, offset: u64, max: u64) -> Result<Piece<Self::Packed>, DiskError> {
        Ok(Piece {
            len: max,
            place: Place::File { id: 0, offset },
        })
    }

    async fn unpack(&self, packed: &Self::Packed) -> Result<Bytes, DiskError> {
        match *packed {}
    }
}

/// The rules every disk size follows, whatever the format.
fn check_size(size: u64) -> Result<u64, DiskError> {
    if size == 0 {
        Err(DiskError::Empty)
    } else if !size.is_multiple_of(512) {
        Err(UnsupportedDisk::SizeNotSectors(size).into())
    } else if size > MAX_DISK {
        Err(DiskError::corrupt("the disk's size is over 64 TiB"))
    } else {
        Ok(size)
    }
}

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().expect("2 bytes"))
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().expect("4 bytes"))
}

fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().expect("8 bytes"))
}

fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(b[o..o + 4].try_into().expect("4 bytes"))
}

fn be64(b: &[u8], o: usize) -> u64 {
    u64::from_be_bytes(b[o..o + 8].try_into().expect("8 bytes"))
}
