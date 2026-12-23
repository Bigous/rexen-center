//! The files of backups on this side: writing a download with its hash and
//! structure checked on the way, reading a disk back for its upload,
//! checking a restore point, removing folders, and the lock that keeps two
//! runs of one job apart.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use tokio::sync::mpsc;

use crate::backup::{FileEntry, OWNER_FILE, Point, PointError};
use crate::disk_image::parse_vhd_footer;
use crate::xva::{Verifier, XvaError};
use crate::xva_run::CancelFlag;

/// Pieces waiting between the network and the disk.
const QUEUE: usize = 32;
const FOOTER: usize = 512;

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// ---- writing --------------------------------------------------------------------------

/// Hashes and counts what goes into the file; with `room`, the disk is
/// full after that many bytes (a fault for tests).
struct Counted {
    file: std::fs::File,
    hash: ring::digest::Context,
    bytes: u64,
    room: Option<u64>,
}

impl Write for Counted {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if self
            .room
            .is_some_and(|room| self.bytes + b.len() as u64 > room)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "no space left on device",
            ));
        }
        let n = self.file.write(b)?;
        self.hash.update(&b[..n]);
        self.bytes += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

enum Out {
    Plain(Counted),
    Gz(GzEncoder<Counted>),
}

impl Write for Out {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Plain(w) => w.write(b),
            Self::Gz(w) => w.write(b),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Plain(w) => w.flush(),
            Self::Gz(w) => w.flush(),
        }
    }
}

/// What the bytes must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Content {
    /// A VHD that starts with a copy of its footer (dynamic, differencing).
    Vhd,
    Xva,
}

enum Check {
    Vhd { first: Vec<u8>, last: Vec<u8> },
    Xva(Box<Verifier>),
}

impl Check {
    fn new(content: Content) -> Self {
        match content {
            Content::Vhd => Self::Vhd {
                first: Vec::with_capacity(FOOTER),
                last: Vec::with_capacity(2 * FOOTER),
            },
            Content::Xva => Self::Xva(Box::default()),
        }
    }

    fn feed(&mut self, b: &[u8]) -> Result<(), WriteError> {
        match self {
            Self::Vhd { first, last } => {
                let missing = (FOOTER - first.len()).min(b.len());
                first.extend_from_slice(&b[..missing]);
                last.extend_from_slice(&b[b.len().saturating_sub(FOOTER)..]);
                let excess = last.len().saturating_sub(FOOTER);
                last.drain(..excess);
                Ok(())
            }
            Self::Xva(v) => v.feed(b).map_err(WriteError::Xva),
        }
    }

    fn finish(self, bytes: u64) -> Result<(), WriteError> {
        match self {
            // The last thing sent is the footer: a transfer cut short has
            // another end.
            Self::Vhd { first, last } => {
                let whole = bytes > FOOTER as u64
                    && first == last
                    && first
                        .as_slice()
                        .try_into()
                        .is_ok_and(|f: &[u8; FOOTER]| parse_vhd_footer(f).is_some());
                if whole { Ok(()) } else { Err(WriteError::Vhd) }
            }
            Self::Xva(v) => v.finish().map(|_| ()).map_err(WriteError::Xva),
        }
    }
}

/// Why a file was not written.
#[derive(Debug)]
pub(crate) enum WriteError {
    File(std::io::Error),
    /// Incomplete, or not a VHD.
    Vhd,
    Xva(XvaError),
    /// The sending side gave up.
    Abandoned,
}

/// A finished file.
#[derive(Debug)]
pub(crate) struct Written {
    pub(crate) file: FileEntry,
    /// Bytes received (before compression).
    pub(crate) received: u64,
}

enum Piece {
    Data(bytes::Bytes),
    End,
}

/// A file being written on a blocking thread, fed from the network.
pub(crate) struct FileWriter {
    pieces: mpsc::Sender<Piece>,
    done: tokio::task::JoinHandle<Result<Written, WriteError>>,
}

impl FileWriter {
    pub(crate) fn start(path: PathBuf, gzip: bool, content: Content, room: Option<u64>) -> Self {
        let (pieces, mut rx) = mpsc::channel(QUEUE);
        let done = tokio::task::spawn_blocking(move || write(&path, gzip, content, room, &mut rx));
        Self { pieces, done }
    }

    /// Queues a piece. `false`: writing failed ([`Self::finish`] says why).
    pub(crate) async fn feed(&self, data: bytes::Bytes) -> bool {
        self.pieces.send(Piece::Data(data)).await.is_ok()
    }

    /// Waits for the file: complete and on disk, or not.
    pub(crate) async fn finish(self, complete: bool) -> Result<Written, WriteError> {
        if complete {
            let _ = self.pieces.send(Piece::End).await;
        }
        drop(self.pieces);
        self.done
            .await
            .unwrap_or_else(|e| Err(WriteError::File(std::io::Error::other(e.to_string()))))
    }
}

fn write(
    path: &Path,
    gzip: bool,
    content: Content,
    room: Option<u64>,
    pieces: &mut mpsc::Receiver<Piece>,
) -> Result<Written, WriteError> {
    let counted = Counted {
        file: std::fs::File::create(path).map_err(WriteError::File)?,
        hash: ring::digest::Context::new(&ring::digest::SHA256),
        bytes: 0,
        room,
    };
    let mut out = if gzip {
        Out::Gz(GzEncoder::new(counted, Compression::fast()))
    } else {
        Out::Plain(counted)
    };
    let mut check = Check::new(content);
    let mut received = 0u64;
    loop {
        match pieces.blocking_recv() {
            Some(Piece::Data(b)) => {
                check.feed(&b)?;
                out.write_all(&b).map_err(WriteError::File)?;
                received += b.len() as u64;
            }
            Some(Piece::End) => break,
            None => return Err(WriteError::Abandoned),
        }
    }
    check.finish(received)?;
    let counted = match out {
        Out::Plain(c) => c,
        Out::Gz(g) => g.finish().map_err(WriteError::File)?,
    };
    counted.file.sync_all().map_err(WriteError::File)?;
    Ok(Written {
        file: FileEntry {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size: counted.bytes,
            sha256: hex(counted.hash.finish().as_ref()),
        },
        received,
    })
}

/// Writes a small file of a point and describes it.
pub(crate) fn write_small(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<FileEntry> {
    let mut f = std::fs::File::create(dir.join(name))?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(FileEntry {
        name: name.to_owned(),
        size: bytes.len() as u64,
        sha256: hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref()),
    })
}

// ---- reading --------------------------------------------------------------------------

/// Hashes what is read from the file.
struct Hashed {
    file: std::fs::File,
    hash: ring::digest::Context,
}

impl Read for Hashed {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = self.file.read(b)?;
        self.hash.update(&b[..n]);
        Ok(n)
    }
}

/// Whether the bytes read were those of the manifest.
type Verdict = tokio::task::JoinHandle<std::io::Result<bool>>;

/// Reads `path` for an upload, expanding a gzipped one, `limit` bytes at
/// most (a fault for tests). The second value tells afterwards whether the
/// file read was the one the manifest names (`sha256`); it fails when the
/// file cannot be read.
pub(crate) fn read_expanded(
    path: PathBuf,
    sha256: String,
    limit: Option<u64>,
) -> (tokio::io::DuplexStream, Verdict) {
    let (mut tx, rx) = tokio::io::duplex(1 << 20);
    let runtime = tokio::runtime::Handle::current();
    let verdict = tokio::task::spawn_blocking(move || {
        use tokio::io::AsyncWriteExt;
        let hashed = Hashed {
            file: std::fs::File::open(&path)?,
            hash: ring::digest::Context::new(&ring::digest::SHA256),
        };
        let gz = path.extension().is_some_and(|e| e == "gz");
        let mut left = limit.unwrap_or(u64::MAX);
        let mut buf = vec![0u8; 256 << 10];
        // `false`: the upload stopped listening.
        let mut send = |r: &mut dyn Read| -> std::io::Result<bool> {
            loop {
                let n = r.read(&mut buf)?;
                if n == 0 {
                    return Ok(true);
                }
                let n = n.min(usize::try_from(left).unwrap_or(usize::MAX));
                left -= n as u64;
                if n == 0 || runtime.block_on(tx.write_all(&buf[..n])).is_err() {
                    return Ok(false);
                }
            }
        };
        let (mut rest, all) = if gz {
            let mut d = GzDecoder::new(hashed);
            let all = send(&mut d)?;
            (d.into_inner(), all)
        } else {
            let mut h = hashed;
            let all = send(&mut h)?;
            (h, all)
        };
        drop(tx);
        if !all {
            return Ok(true);
        }
        // What the decoder did not need belongs to the hash as well.
        std::io::copy(&mut rest, &mut std::io::sink())?;
        Ok(hex(rest.hash.finish().as_ref()) == sha256)
    });
    (rx, verdict)
}

/// Hashes the files of `points` against their manifests. `read` is told
/// the bytes read so far. `Ok(false)`: cancelled.
pub(crate) fn verify(
    points: &[Point],
    cancel: &CancelFlag,
    read: &dyn Fn(&str, u64),
) -> Result<bool, PointError> {
    let mut done = 0u64;
    let mut buf = vec![0u8; 1 << 20];
    for p in points {
        let m = p.manifest.as_ref().map_err(Clone::clone)?;
        for entry in &m.files {
            let label = format!("{}/{}", p.name, entry.name);
            let bad = || PointError::MissingFile(label.clone());
            let mut f = std::fs::File::open(p.dir.join(&entry.name)).map_err(|_| bad())?;
            let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
            loop {
                if cancel.is_set() {
                    return Ok(false);
                }
                let n = f.read(&mut buf).map_err(|_| bad())?;
                if n == 0 {
                    break;
                }
                hash.update(&buf[..n]);
                done += n as u64;
                read(&label, done);
            }
            if hex(hash.finish().as_ref()) != entry.sha256 {
                return Err(PointError::Damaged(label));
            }
        }
    }
    Ok(true)
}

// ---- folders --------------------------------------------------------------------------

fn with_tmp(dir: &Path) -> PathBuf {
    let mut name = dir.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

/// The folder a point is written in before it is complete.
pub(crate) fn begin(folder: &Path, point: &str, job: &str) -> std::io::Result<PathBuf> {
    let tmp = with_tmp(&folder.join(point));
    std::fs::create_dir(&tmp)?;
    if let Err(e) = std::fs::write(tmp.join(OWNER_FILE), job) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    Ok(tmp)
}

/// Makes a complete point of `tmp`.
pub(crate) fn complete(tmp: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::remove_file(tmp.join(OWNER_FILE))?;
    sync_dir(tmp);
    std::fs::rename(tmp, to)?;
    if let Some(parent) = to.parent() {
        sync_dir(parent);
    }
    Ok(())
}

/// Makes the names in `dir` durable, where the system can.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Removes a complete point. It stops being one first, so an interrupted
/// removal leaves no half point.
pub(crate) fn remove_point(dir: &Path, job: &str) -> std::io::Result<()> {
    let tmp = with_tmp(dir);
    std::fs::rename(dir, &tmp)?;
    let _ = std::fs::write(tmp.join(OWNER_FILE), job);
    std::fs::remove_dir_all(&tmp)
}

/// Removes what an interrupted run of `job` left in a VM's folder. The
/// caller holds the job's lock.
pub(crate) fn sweep(folder: &Path, job: &str) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for e in entries.filter_map(Result::ok) {
        let dir = e.path();
        let tmp = dir.extension().is_some_and(|x| x == "tmp");
        if tmp && std::fs::read_to_string(dir.join(OWNER_FILE)).is_ok_and(|o| o == job) {
            tracing::info!("removing what an interrupted backup left");
            if let Err(e) = std::fs::remove_dir_all(&dir) {
                tracing::warn!(error = %e, "an unfinished restore point could not be removed");
            }
        }
    }
}

/// Removes `folder` and its parent when they are empty.
pub(crate) fn remove_if_empty(folder: &Path) {
    if std::fs::remove_dir(folder).is_ok()
        && let Some(parent) = folder.parent()
    {
        let _ = std::fs::remove_dir(parent);
    }
}

// ---- the lock -------------------------------------------------------------------------

/// A lock file held by this process until dropped. The system releases it
/// when the process ends, however it ends.
#[derive(Debug)]
pub struct Lock {
    _file: std::fs::File,
}

impl Lock {
    /// Takes the lock `name` in the folder `dir` (made if missing).
    /// `None`: somebody holds it.
    pub fn take(dir: &Path, name: &str) -> std::io::Result<Option<Self>> {
        std::fs::create_dir_all(dir)?;
        let digest = ring::digest::digest(&ring::digest::SHA256, name.as_bytes());
        // Names may hold anything: the file is named by its hash.
        let path = dir.join(format!("{}.lock", &hex(digest.as_ref())[..32]));
        Self::take_file(&path)
    }

    /// Takes the lock, waiting for whoever holds it for a moment.
    pub fn wait(dir: &Path, name: &str) -> std::io::Result<Self> {
        for _ in 0..200 {
            if let Some(lock) = Self::take(dir, name)? {
                return Ok(lock);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        Err(std::io::Error::other("the lock is held elsewhere"))
    }

    #[cfg(unix)]
    fn take_file(path: &Path) -> std::io::Result<Option<Self>> {
        use rustix::fs::{FlockOperation, flock};
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    #[cfg(windows)]
    fn take_file(path: &Path) -> std::io::Result<Option<Self>> {
        use std::os::windows::fs::OpenOptionsExt;
        /// `ERROR_SHARING_VIOLATION`.
        const SHARING_VIOLATION: i32 = 32;
        match std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .share_mode(0)
            .open(path)
        {
            Ok(file) => Ok(Some(Self { _file: file })),
            Err(e) if e.raw_os_error() == Some(SHARING_VIOLATION) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Told the bytes sent so far.
pub(crate) type Sent = Arc<dyn Fn(u64) + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rexen-bf-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn vhd() -> Vec<u8> {
        // A dynamic VHD's ends around some bytes.
        let mut footer = crate::disk_image::fixed_vhd_footer(1 << 20, [1; 16]);
        footer[60..64].copy_from_slice(&3u32.to_be_bytes());
        footer[64..68].fill(0);
        let sum: u32 = footer.iter().map(|b| u32::from(*b)).sum();
        footer[64..68].copy_from_slice(&(!sum).to_be_bytes());
        let mut v = footer.to_vec();
        v.extend((0..5000u32).map(|i| (i % 251) as u8));
        v.extend(footer);
        v
    }

    async fn store(path: &Path, gz: bool, data: &[u8], end: bool) -> Result<Written, WriteError> {
        let w = FileWriter::start(path.to_owned(), gz, Content::Vhd, None);
        for c in data.chunks(300) {
            assert!(w.feed(bytes::Bytes::copy_from_slice(c)).await);
        }
        w.finish(end).await
    }

    #[tokio::test]
    async fn files_are_written_checked_and_read_back() {
        use tokio::io::AsyncReadExt;
        let d = dir("roundtrip");
        let data = vhd();
        for gz in [false, true] {
            let path = d.join(if gz { "a.vhd.gz" } else { "a.vhd" });
            let w = store(&path, gz, &data, true).await.unwrap();
            assert_eq!(w.received, data.len() as u64);
            let stored = std::fs::read(&path).unwrap();
            assert_eq!(w.file.size, stored.len() as u64);
            let sha = ring::digest::digest(&ring::digest::SHA256, &stored);
            assert_eq!(w.file.sha256, hex(sha.as_ref()));

            let (mut r, verdict) = read_expanded(path.clone(), w.file.sha256.clone(), None);
            let mut back = Vec::new();
            r.read_to_end(&mut back).await.unwrap();
            assert_eq!(back, data);
            assert!(verdict.await.unwrap().unwrap());

            // One wrong hash is told.
            let (mut r, verdict) = read_expanded(path, "00".into(), None);
            r.read_to_end(&mut Vec::new()).await.unwrap();
            assert!(!verdict.await.unwrap().unwrap());
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    #[tokio::test]
    async fn a_download_cut_short_is_noticed() {
        let d = dir("short");
        let data = vhd();
        let short = store(&d.join("a"), false, &data[..data.len() - 100], true).await;
        assert!(matches!(short, Err(WriteError::Vhd)));
        let left = store(&d.join("b"), false, &data, false).await;
        assert!(matches!(left, Err(WriteError::Abandoned)));
        let w = FileWriter::start(d.join("c"), false, Content::Vhd, Some(1000));
        for c in data.chunks(300) {
            if !w.feed(bytes::Bytes::copy_from_slice(c)).await {
                break;
            }
        }
        match w.finish(true).await {
            Err(WriteError::File(e)) => assert_eq!(e.kind(), std::io::ErrorKind::StorageFull),
            other => panic!("{other:?}"),
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_lock_has_one_holder() {
        let d = dir("lock");
        let first = Lock::take(&d, "night/ly").unwrap().unwrap();
        assert!(Lock::take(&d, "night/ly").unwrap().is_none());
        assert!(Lock::take(&d, "other").unwrap().is_some());
        drop(first);
        assert!(Lock::take(&d, "night/ly").unwrap().is_some());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn only_the_jobs_own_leftovers_are_swept() {
        let d = dir("sweep");
        let mine = begin(&d, "20261222T000000Z-full", "a").unwrap();
        let other = begin(&d, "20261223T000000Z-full", "b").unwrap();
        assert!(begin(&d, "20261223T000000Z-full", "a").is_err());
        let foreign = d.join("x.tmp");
        std::fs::create_dir(&foreign).unwrap();
        sweep(&d, "a");
        assert!(!mine.exists() && other.exists() && foreign.exists());
        let to = d.join("20261223T000000Z-full");
        complete(&other, &to).unwrap();
        assert!(to.exists() && !to.join(OWNER_FILE).exists());
        remove_point(&to, "b").unwrap();
        assert!(!to.exists() && !other.exists());
        std::fs::remove_dir_all(d).unwrap();
    }
}
