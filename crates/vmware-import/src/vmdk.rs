//! VM disks on a datastore: a small text descriptor (`vm.vmdk`) that names
//! the files with the data (`vm-flat.vmdk`), its *extents*.
//!
//! Only flat data is read here, which is what VMFS and NFS disks without
//! snapshots have, thin or thick. A thin disk comes with its unused blocks as
//! zeros, at full size.

use std::sync::Arc;

use bytes::{Bytes, BytesMut};

use crate::client::Client;
use crate::datastore::{DatastoreFile, DatastoreLocation, DatastoreStream};
use crate::error::{DiskProblem, Error, Result};

const SECTOR: u64 = 512;
/// Largest descriptor. Real ones are below 2 KiB; a larger file is a disk
/// with its descriptor inside.
const MAX_DESCRIPTOR: u64 = 64 * 1024;
const ZEROS: &[u8] = &[0; 64 * 1024];

/// How the data of an extent is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtentKind {
    /// Plain data (`FLAT`, or `VMFS` on a datastore).
    Flat,
    /// All zeros, without a file (`ZERO`).
    Zero,
    /// Anything else, with its name in the descriptor.
    Other(String),
}

/// One line of the *Extent description*.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extent {
    pub kind: ExtentKind,
    /// Size in bytes.
    pub len: u64,
    /// File name, next to the descriptor. Empty for [`ExtentKind::Zero`].
    pub file: String,
    /// Where the data starts in the file, in bytes.
    pub offset: u64,
}

/// A parsed disk descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    /// Such as `vmfs`, `vmfsSparse`, `seSparse`, `monolithicFlat`.
    pub create_type: String,
    /// Whether the disk builds on another one (snapshot, linked clone).
    pub has_parent: bool,
    pub encrypted: bool,
    pub extents: Vec<Extent>,
}

impl Descriptor {
    /// Reads the text of a descriptor.
    pub fn parse(text: &[u8]) -> Result<Self, DiskProblem> {
        let damaged = |why: &str| DiskProblem::Damaged(why.to_owned());
        let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
        // Padded with zeros when stored in whole sectors.
        let end = text.iter().position(|b| *b == 0).unwrap_or(text.len());
        let text = std::str::from_utf8(&text[..end]).map_err(|_| {
            if text.starts_with(b"# Disk DescriptorFile") {
                damaged("it is not UTF-8")
            } else {
                DiskProblem::NotADescriptor
            }
        })?;
        if !text.trim_start().starts_with("# Disk DescriptorFile") {
            return Err(DiskProblem::NotADescriptor);
        }
        let mut out = Self {
            create_type: String::new(),
            has_parent: false,
            encrypted: false,
            extents: Vec::new(),
        };
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(extent) = extent_line(line) {
                out.extents.push(extent.map_err(damaged)?);
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches('"');
            match key.trim().to_ascii_lowercase().as_str() {
                "createtype" => value.clone_into(&mut out.create_type),
                "parentcid" => out.has_parent |= !value.eq_ignore_ascii_case("ffffffff"),
                "parentfilenamehint" => out.has_parent = true,
                "encryptionkeys" => out.encrypted = true,
                "ddb.iofilters" => out.encrypted |= value.contains("vmwarevmcrypt"),
                _ => {}
            }
        }
        if out.extents.is_empty() {
            return Err(damaged("it names no data"));
        }
        out.len().ok_or_else(|| damaged("the size is too large"))?;
        Ok(out)
    }

    /// The size of the disk in bytes.
    fn len(&self) -> Option<u64> {
        self.extents
            .iter()
            .try_fold(0u64, |sum, e| sum.checked_add(e.len))
    }

    /// The reason this disk cannot be read as flat files next to the
    /// descriptor, if any.
    pub fn problem(&self) -> Option<DiskProblem> {
        if self.encrypted {
            return Some(DiskProblem::Encrypted);
        }
        if self.has_parent {
            return Some(DiskProblem::HasParent);
        }
        self.extents.iter().find_map(|e| match &e.kind {
            // `vsan://…`, `vvol://…`, or a path of the host's file system.
            ExtentKind::Flat if e.file.contains('/') => Some(DiskProblem::NotAFile(e.file.clone())),
            ExtentKind::Flat | ExtentKind::Zero => None,
            ExtentKind::Other(kind) => Some(DiskProblem::ExtentKind(kind.clone())),
        })
    }
}

/// Reads `RW 67108864 VMFS "vm-flat.vmdk" 0`; `None` if the line is not an
/// extent.
fn extent_line(line: &str) -> Option<Result<Extent, &'static str>> {
    let (access, rest) = line.split_once(char::is_whitespace)?;
    if !matches!(access, "RW" | "RDONLY" | "NOACCESS") {
        return None;
    }
    Some(extent(rest))
}

fn extent(rest: &str) -> Result<Extent, &'static str> {
    const BAD: &str = "an extent line is not valid";
    let (sectors, rest) = rest.trim().split_once(char::is_whitespace).ok_or(BAD)?;
    let len = sectors
        .parse::<u64>()
        .ok()
        .and_then(|s| s.checked_mul(SECTOR))
        .ok_or(BAD)?;
    let rest = rest.trim();
    let (kind, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let kind = match kind {
        "FLAT" | "VMFS" => ExtentKind::Flat,
        "ZERO" => ExtentKind::Zero,
        other => ExtentKind::Other(other.to_owned()),
    };
    if kind == ExtentKind::Zero {
        return Ok(Extent {
            kind,
            len,
            file: String::new(),
            offset: 0,
        });
    }
    // The name may hold quotes: the last one closes it.
    let (file, offset) = rest
        .trim()
        .strip_prefix('"')
        .and_then(|r| r.rsplit_once('"'))
        .ok_or(BAD)?;
    let offset = match offset.split_whitespace().next() {
        None => 0,
        Some(o) => o
            .parse::<u64>()
            .ok()
            .and_then(|o| o.checked_mul(SECTOR))
            .ok_or(BAD)?,
    };
    if file.is_empty() {
        return Err(BAD);
    }
    Ok(Extent {
        kind,
        len,
        file: file.to_owned(),
        offset,
    })
}

/// A run of the disk's content.
#[derive(Debug)]
struct Part {
    /// First byte on the disk.
    start: u64,
    len: u64,
    /// The file and where in it the data starts; `None` reads as zeros.
    source: Option<(DatastoreFile, u64)>,
}

/// A VM disk, open for reading: its virtual content, byte for byte.
#[derive(Debug, Clone)]
pub struct DatastoreDisk {
    descriptor: Arc<Descriptor>,
    parts: Arc<[Part]>,
    len: u64,
}

impl Client {
    /// Opens the disk whose descriptor is at `location`
    /// ([`crate::Disk::location`]).
    pub async fn open_disk(&self, location: &DatastoreLocation) -> Result<DatastoreDisk> {
        let refuse = |problem| Error::UnsupportedDisk {
            file: location.to_string(),
            problem,
        };
        let file = self.open_file(location).await?;
        if file.len() > MAX_DESCRIPTOR {
            return Err(refuse(DiskProblem::NotADescriptor));
        }
        let text = file.read_at(0, MAX_DESCRIPTOR as usize).await?;
        let descriptor = Descriptor::parse(&text).map_err(refuse)?;
        if let Some(problem) = descriptor.problem() {
            return Err(refuse(problem));
        }
        let mut parts = Vec::with_capacity(descriptor.extents.len());
        let mut start = 0;
        for extent in &descriptor.extents {
            let source = if extent.kind == ExtentKind::Zero {
                None
            } else {
                let data = self.open_file(&location.sibling(&extent.file)).await?;
                let needed = extent.offset.checked_add(extent.len);
                if needed.is_none_or(|n| n > data.len()) {
                    return Err(refuse(DiskProblem::ExtentTooShort(extent.file.clone())));
                }
                Some((data, extent.offset))
            };
            parts.push(Part {
                start,
                len: extent.len,
                source,
            });
            // The parser checked that the sum fits.
            start += extent.len;
        }
        Ok(DatastoreDisk {
            descriptor: Arc::new(descriptor),
            parts: parts.into(),
            len: start,
        })
    }
}

impl DatastoreDisk {
    /// The virtual size in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn descriptor(&self) -> &Descriptor {
        &self.descriptor
    }

    /// Reads `len` bytes from `offset`; fewer only at the end of the disk.
    pub async fn read_at(&self, offset: u64, len: usize) -> Result<Bytes> {
        let mut stream = self.stream(offset, len as u64);
        let Some(first) = stream.next().await? else {
            return Ok(Bytes::new());
        };
        if stream.remaining() == 0 {
            return Ok(first);
        }
        let mut out = BytesMut::from(first);
        while let Some(chunk) = stream.next().await? {
            out.extend_from_slice(&chunk);
        }
        Ok(out.freeze())
    }

    /// Reads up to `len` bytes from `offset` in order, in pieces as they
    /// come.
    pub fn stream(&self, offset: u64, len: u64) -> DiskStream {
        DiskStream {
            disk: self.clone(),
            offset: offset.min(self.len),
            end: offset.saturating_add(len).min(self.len),
            current: None,
        }
    }
}

/// A sequential read of a [`DatastoreDisk`].
#[derive(Debug)]
pub struct DiskStream {
    disk: DatastoreDisk,
    offset: u64,
    end: u64,
    current: Option<DatastoreStream>,
}

impl DiskStream {
    /// Where on the disk the next piece starts.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Bytes still to come.
    pub fn remaining(&self) -> u64 {
        self.end - self.offset
    }

    /// The next piece, `None` at the end. Never an empty piece.
    pub async fn next(&mut self) -> Result<Option<Bytes>> {
        while self.offset < self.end {
            if let Some(stream) = &mut self.current {
                if let Some(piece) = stream.next().await? {
                    self.offset += piece.len() as u64;
                    return Ok(Some(piece));
                }
                self.current = None;
                continue;
            }
            let offset = self.offset;
            let Some(part) = self
                .disk
                .parts
                .iter()
                .find(|p| offset >= p.start && offset - p.start < p.len)
            else {
                return Ok(None);
            };
            let inside = offset - part.start;
            let len = (part.len - inside).min(self.end - offset);
            match &part.source {
                Some((file, start)) => self.current = Some(file.stream(start + inside, len)),
                None => {
                    let n = len.min(ZEROS.len() as u64);
                    self.offset += n;
                    return Ok(Some(Bytes::from_static(&ZEROS[..n as usize])));
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VMFS: &str = "# Disk DescriptorFile\nversion=1\nencoding=\"UTF-8\"\nCID=d7980f7a\n\
        parentCID=ffffffff\nisNativeSnapshot=\"no\"\ncreateType=\"vmfs\"\n\n\
        # Extent description\nRW 2048 VMFS \"test = \"a\" flat.vmdk\"\n\n\
        # The Disk Data Base\n#DDB\n\nddb.adapterType = \"lsilogic\"\n";

    #[test]
    fn a_vmfs_descriptor() {
        let d = Descriptor::parse(VMFS.as_bytes()).unwrap();
        assert_eq!(d.create_type, "vmfs");
        assert_eq!(
            d.extents,
            [Extent {
                kind: ExtentKind::Flat,
                len: 2048 * 512,
                file: "test = \"a\" flat.vmdk".into(),
                offset: 0
            }]
        );
        assert_eq!(d.problem(), None);
        let mut padded = VMFS.replace('\n', "\r\n").into_bytes();
        padded.resize(4096, 0);
        assert_eq!(Descriptor::parse(&padded), Ok(d));
    }

    #[test]
    fn refused_descriptors() {
        let problem = |from: &str, to: &str| {
            assert!(VMFS.contains(from));
            Descriptor::parse(VMFS.replace(from, to).as_bytes())
                .unwrap()
                .problem()
        };
        assert_eq!(
            problem("parentCID=ffffffff", "parentCID=12345678"),
            Some(DiskProblem::HasParent)
        );
        assert_eq!(
            problem("2048 VMFS", "2048 SESPARSE"),
            Some(DiskProblem::ExtentKind("SESPARSE".into()))
        );
        assert_eq!(
            problem("\"test = \"a\" flat.vmdk\"", "\"vsan://52ab\""),
            Some(DiskProblem::NotAFile("vsan://52ab".into()))
        );
        assert_eq!(
            problem("#DDB", "ddb.iofilters = \"vmwarevmcrypt\""),
            Some(DiskProblem::Encrypted)
        );
    }

    #[test]
    fn damaged_descriptors_are_errors() {
        for bad in ["", "KDMV", "# Disk", "\u{0}\u{0}"] {
            assert_eq!(
                Descriptor::parse(bad.as_bytes()),
                Err(DiskProblem::NotADescriptor)
            );
        }
        assert_eq!(
            Descriptor::parse(b"KDMV\xff\xfe"),
            Err(DiskProblem::NotADescriptor)
        );
        for line in [
            "",
            "RW",
            "RW x VMFS \"a\"",
            "RW 1 VMFS",
            "RW 1 VMFS a",
            "RW 1 VMFS \"",
            "RW 1 VMFS \"\"",
            "RW 1 FLAT \"a\" x",
            "RW 18446744073709551615 VMFS \"a\"",
            "RW 36028797018963967 VMFS \"a\"\nRW 36028797018963967 VMFS \"b\"",
        ] {
            let text = format!("# Disk DescriptorFile\n{line}\n");
            assert!(
                matches!(
                    Descriptor::parse(text.as_bytes()),
                    Err(DiskProblem::Damaged(_))
                ),
                "{line}"
            );
        }
    }
}
