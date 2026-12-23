//! Where the bytes of an image come from.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::Bytes;

use super::{BoxFuture, DiskError};

/// Bytes that can be read at any offset: a file, a window of a file, or a
/// file on a server that answers range requests.
pub trait ByteSource: Send + Sync {
    /// The number of bytes there are.
    fn len(&self) -> u64;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Exactly `len` bytes at `offset`, or an error
    /// ([`io::ErrorKind::UnexpectedEof`] when they end before). The readers
    /// ask only for ranges inside [`len`](Self::len), of a few megabytes at
    /// most or as long as what they were asked for.
    fn read_at<'a>(&'a self, offset: u64, len: usize) -> BoxFuture<'a, io::Result<Bytes>>;
}

fn past_end() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "the file ends early")
}

/// Bytes in memory.
impl ByteSource for Bytes {
    fn len(&self) -> u64 {
        self.as_ref().len() as u64
    }

    fn read_at<'a>(&'a self, offset: u64, len: usize) -> BoxFuture<'a, io::Result<Bytes>> {
        let got = usize::try_from(offset)
            .ok()
            .and_then(|o| Some(o..o.checked_add(len)?))
            .filter(|r| r.end <= self.as_ref().len())
            .map(|r| self.slice(r))
            .ok_or_else(past_end);
        Box::pin(std::future::ready(got))
    }
}

/// A local file, or a window of one. Reads run on tokio's blocking threads.
#[derive(Debug, Clone)]
pub struct FileSource {
    file: Arc<File>,
    offset: u64,
    len: u64,
}

impl FileSource {
    /// The whole file at `path`.
    pub fn open(path: &Path) -> io::Result<Self> {
        // Looked at first: opening a pipe would wait for its other end.
        if !std::fs::metadata(path)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a file", path.display()),
            ));
        }
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self {
            file: Arc::new(file),
            offset: 0,
            len,
        })
    }

    /// The `len` bytes at `offset` of `file` (a member of an OVA, see
    /// [`PackageFile`](crate::ovf_package::PackageFile)). An error when the
    /// file does not hold them all.
    pub fn window(file: File, offset: u64, len: u64) -> io::Result<Self> {
        let end = offset.checked_add(len).ok_or_else(past_end)?;
        if end > file.metadata()?.len() {
            return Err(past_end());
        }
        Ok(Self {
            file: Arc::new(file),
            offset,
            len,
        })
    }
}

impl ByteSource for FileSource {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at<'a>(&'a self, offset: u64, len: usize) -> BoxFuture<'a, io::Result<Bytes>> {
        Box::pin(async move {
            if offset
                .checked_add(len as u64)
                .is_none_or(|end| end > self.len)
            {
                return Err(past_end());
            }
            let file = self.file.clone();
            let at = self.offset + offset;
            tokio::task::spawn_blocking(move || {
                let mut buf = vec![0; len];
                read_exact_at(&file, &mut buf, at)?;
                Ok(Bytes::from(buf))
            })
            .await
            .map_err(io::Error::other)?
        })
    }
}

#[cfg(unix)]
fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    while !buf.is_empty() {
        match std::os::windows::fs::FileExt::seek_read(file, buf, offset) {
            Ok(0) => return Err(past_end()),
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Finds the other files of a VMDK kept in several files.
pub trait ExtentResolver: Send + Sync {
    /// The file `name` next to the disk's descriptor. `name` has been
    /// checked: it is a plain file name, without a path. An error of the kind
    /// [`io::ErrorKind::NotFound`] is told as a missing file, by its name.
    fn open_extent<'a>(&'a self, name: &'a str) -> BoxFuture<'a, io::Result<Arc<dyn ByteSource>>>;
}

/// For a disk that must be one file: every extent is missing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoExtents;

impl ExtentResolver for NoExtents {
    fn open_extent<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, io::Result<Arc<dyn ByteSource>>> {
        Box::pin(std::future::ready(Err(io::ErrorKind::NotFound.into())))
    }
}

/// The extents in a local folder (the descriptor's).
#[derive(Debug, Clone)]
pub struct FolderExtents(PathBuf);

impl FolderExtents {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self(folder.into())
    }
}

impl ExtentResolver for FolderExtents {
    fn open_extent<'a>(&'a self, name: &'a str) -> BoxFuture<'a, io::Result<Arc<dyn ByteSource>>> {
        let path = self.0.join(name);
        Box::pin(async move {
            let file = tokio::task::spawn_blocking(move || FileSource::open(&path))
                .await
                .map_err(io::Error::other)??;
            Ok(Arc::new(file) as Arc<dyn ByteSource>)
        })
    }
}

/// Whether the source holds the `len` bytes at `offset`.
pub(super) fn holds(source: &dyn ByteSource, offset: u64, len: u64) -> bool {
    offset
        .checked_add(len)
        .is_some_and(|end| end <= source.len())
}

/// The `len` bytes at `offset`; [`DiskError::Corrupt`] when the source is
/// known to end before them.
pub(super) async fn read_exact(
    source: &dyn ByteSource,
    offset: u64,
    len: usize,
) -> Result<Bytes, DiskError> {
    if !holds(source, offset, len as u64) {
        return Err(DiskError::corrupt("the file ends early"));
    }
    if len == 0 {
        return Ok(Bytes::new());
    }
    let got = source.read_at(offset, len).await?;
    if got.len() != len {
        return Err(DiskError::Io(past_end()));
    }
    Ok(got)
}
