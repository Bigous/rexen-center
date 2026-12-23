//! VMDK disks (VMware Virtual Disk Format 5.0): a text descriptor and one or
//! more extents.
//!
//! * `monolithicSparse` and `streamOptimized`: one file, a sparse extent with
//!   the descriptor inside. The grains (64 KiB) are found through a grain
//!   directory and grain tables. In a `streamOptimized` file each grain is
//!   compressed, after a marker with its place on the disk, and the header
//!   may say that the directory is given by the footer at the end of the file.
//! * `twoGbMaxExtentSparse`, `twoGbMaxExtentFlat`, `monolithicFlat` and the
//!   `vmfs` kinds: a descriptor file naming the files that hold the disk,
//!   one after the other, each sparse or flat (its bytes as they are).
//!
//! Refused: a disk with a parent, snapshots (`seSparse`, `vmfsSparse`),
//! encrypted disks, devices, and one part of a disk opened alone.
//!
//! The redundant grain directory is used only when there is no other, and a
//! disk not shut down cleanly is read as it is, as QEMU does.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;

use bytes::Bytes;

use super::map::{Cache, Map, Mapped, Piece, Place, TABLE_CACHE, Tables, UNPACKED_CACHE};
use super::source::{holds, read_exact};
use super::unpack::{Packing, unpack};
use super::{
    ByteSource, DiskError, DiskFormat, DiskReader, ExtentResolver, UnsupportedDisk, check_size,
    le16, le32, le64,
};

/// Of a sparse extent.
const MAGIC: &[u8] = b"KDMV";
/// Of a `vmfsSparse` extent.
const COWD_MAGIC: &[u8] = b"COWD";
/// Of an `seSparse` extent (0x00000000cafebabe).
const SESPARSE_MAGIC: &[u8] = &[0xbe, 0xba, 0xfe, 0xca, 0, 0, 0, 0];

/// The longest descriptor read (QEMU's limit).
const MAX_DESCRIPTOR: u64 = 1 << 20;
/// The most extents of a disk: 8 TiB in files of 2 GiB. Each is an open file.
const MAX_EXTENTS: usize = 4096;
/// The largest grain taken: 16 MiB (all known tools write 64 KiB).
const MAX_GRAIN_SECTORS: u64 = 16 << 11;
/// The most grain table entries a table has (QEMU's limit; always 512).
const MAX_TABLE_ENTRIES: u32 = 512;

const FLAG_NEWLINES: u32 = 1;
const FLAG_ZERO_GRAINS: u32 = 1 << 2;
const FLAG_COMPRESSED: u32 = 1 << 16;
const FLAG_MARKERS: u32 = 1 << 17;
const DIRECTORY_AT_END: u64 = u64::MAX;
const MARKER_FOOTER: u32 = 3;

/// Whether a file starting with `head` is a VMDK: a sparse extent or a
/// descriptor.
pub(super) fn is_vmdk(head: &[u8]) -> bool {
    head.starts_with(MAGIC)
        || head.starts_with(COWD_MAGIC)
        || head.starts_with(SESPARSE_MAGIC)
        || is_descriptor(head)
}

/// A descriptor starts with comments, the first normally
/// `# Disk DescriptorFile`, and then `version=`.
fn is_descriptor(head: &[u8]) -> bool {
    for line in head.split(|b| *b == b'\n') {
        let line = line.trim_ascii().to_ascii_lowercase();
        if line.starts_with(b"#") {
            if line[1..]
                .trim_ascii_start()
                .starts_with(b"disk descriptorfile")
            {
                return true;
            }
        } else if !line.is_empty() {
            return line.starts_with(b"version=") || line.starts_with(b"version =");
        }
    }
    false
}

/// Opens the VMDK in `source`: a descriptor or a sparse extent.
pub(super) async fn open(
    source: Arc<dyn ByteSource>,
    resolver: &dyn ExtentResolver,
) -> Result<Arc<dyn DiskReader>, DiskError> {
    let head = read_exact(&*source, 0, source.len().min(512) as usize).await?;
    let tables = Arc::new(Cache::new(TABLE_CACHE));
    if is_descriptor(&head) {
        let len = source.len().min(MAX_DESCRIPTOR) as usize;
        let text = read_exact(&*source, 0, len).await?;
        return open_extents(&Descriptor::parse(&text)?, resolver, tables).await;
    }
    let header = header_of(&source).await?;
    let descriptor = match header.descriptor {
        Some((offset, len)) => {
            let text = read_exact(&*source, offset, len.min(MAX_DESCRIPTOR) as usize).await?;
            let descriptor = Descriptor::parse(&text)?;
            descriptor.check()?;
            Some(descriptor)
        }
        None => None,
    };
    if header.capacity == 0 {
        // Nothing but a descriptor in the header of a sparse extent.
        if let Some(d) = &descriptor {
            return open_extents(d, resolver, tables).await;
        }
    }
    // One part of a disk has no descriptor, or (QEMU's) an empty one. A
    // compressed disk is always whole.
    let extents = descriptor.as_ref().map_or(0, |d| d.extents.len());
    if extents > 1 || (extents == 0 && !header.compressed) {
        return Err(UnsupportedDisk::VmdkPart.into());
    }
    let len = header.capacity;
    let extent = Extent {
        start: 0,
        len,
        data: Data::Sparse(Sparse::new(&source, header, 0, tables)?),
    };
    disk(vec![source], vec![extent], len)
}

/// Opens the extents a descriptor names, one after the other.
async fn open_extents(
    descriptor: &Descriptor,
    resolver: &dyn ExtentResolver,
    tables: Arc<Cache>,
) -> Result<Arc<dyn DiskReader>, DiskError> {
    descriptor.check()?;
    if descriptor.extents.is_empty() {
        return Err(DiskError::corrupt("the VMDK descriptor names no extents"));
    }
    let mut sources = Vec::new();
    let mut extents = Vec::new();
    let mut start = 0u64;
    for e in &descriptor.extents {
        let len = e
            .sectors
            .checked_mul(512)
            .filter(|l| *l > 0)
            .ok_or_else(|| DiskError::corrupt("a VMDK extent has a wrong size"))?;
        let mut open = async || -> Result<(Arc<dyn ByteSource>, u32), DiskError> {
            check_name(&e.name)?;
            let source = resolver
                .open_extent(&e.name)
                .await
                .map_err(|err| match err.kind() {
                    io::ErrorKind::NotFound => DiskError::MissingExtent(e.name.clone()),
                    _ => DiskError::Io(io::Error::new(err.kind(), format!("{}: {err}", e.name))),
                })?;
            sources.push(source.clone());
            Ok((source, sources.len() as u32 - 1))
        };
        let data = match e.kind {
            ExtentKind::Zero => Data::Zero,
            ExtentKind::Flat => {
                let (source, id) = open().await?;
                let offset = e
                    .offset
                    .checked_mul(512)
                    .filter(|o| holds(&*source, *o, len))
                    .ok_or_else(|| {
                        DiskError::corrupt(format!(
                            "{} is shorter than the VMDK descriptor says",
                            e.name
                        ))
                    })?;
                Data::Flat { id, offset }
            }
            ExtentKind::Sparse => {
                let (source, id) = open().await?;
                let header = header_of(&source).await?;
                if header.capacity < len {
                    return Err(DiskError::corrupt(format!(
                        "{} holds less than the VMDK descriptor says",
                        e.name
                    )));
                }
                Data::Sparse(Sparse::new(&source, header, id, tables.clone())?)
            }
        };
        extents.push(Extent { start, len, data });
        start = start
            .checked_add(len)
            .ok_or_else(|| DiskError::corrupt("a VMDK extent has a wrong size"))?;
    }
    disk(sources, extents, start)
}

fn disk(
    sources: Vec<Arc<dyn ByteSource>>,
    extents: Vec<Extent>,
    size: u64,
) -> Result<Arc<dyn DiskReader>, DiskError> {
    let vmdk = Vmdk {
        size: check_size(size)?,
        sources,
        extents,
        unpacked: Cache::new(UNPACKED_CACHE),
    };
    Ok(Arc::new(Mapped::new(DiskFormat::Vmdk, vmdk)))
}

/// The name must be a file next to the descriptor, not a path.
fn check_name(name: &str) -> Result<(), DiskError> {
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\'])
        || name.contains(char::is_control)
        // A drive or a stream of a file.
        || (cfg!(windows) && name.contains(':'));
    if bad {
        let shown: String = name.chars().take(200).collect();
        return Err(DiskError::BadExtentName(shown.escape_debug().to_string()));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExtentKind {
    Zero,
    Flat,
    Sparse,
}

/// A line of the descriptor: `RW 4192256 SPARSE "disk-s001.vmdk"`, with the
/// sector where the data starts after the name for the flat kinds.
#[derive(Debug)]
struct ExtentLine {
    sectors: u64,
    kind: ExtentKind,
    name: String,
    offset: u64,
}

#[derive(Debug, Default)]
struct Descriptor {
    /// The `key = "value"` lines: keys in lower case, values without quotes.
    values: HashMap<String, String>,
    extents: Vec<ExtentLine>,
    /// The first extent of a kind that is refused.
    refused: Option<UnsupportedDisk>,
}

impl Descriptor {
    fn parse(text: &[u8]) -> Result<Self, DiskError> {
        // An embedded descriptor is padded with zeros.
        let end = text.iter().position(|b| *b == 0).unwrap_or(text.len());
        let text = match std::str::from_utf8(&text[..end]) {
            Ok(t) => t.to_owned(),
            // The older encodings Windows writes are near enough to Latin-1.
            Err(_) => text[..end].iter().map(|b| *b as char).collect(),
        };
        let mut d = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let access = line.split_whitespace().next().unwrap_or("");
            if ["RW", "RDONLY", "NOACCESS"]
                .iter()
                .any(|a| access.eq_ignore_ascii_case(a))
            {
                d.extent(line)?;
            } else if let Some((key, value)) = line.split_once('=') {
                d.values.insert(
                    key.trim().to_lowercase(),
                    value.trim().trim_matches('"').to_owned(),
                );
            }
        }
        Ok(d)
    }

    fn extent(&mut self, line: &str) -> Result<(), DiskError> {
        let bad = || DiskError::corrupt("a line of the VMDK descriptor cannot be read");
        if self.extents.len() == MAX_EXTENTS {
            return Err(DiskError::corrupt(
                "the VMDK descriptor names too many files",
            ));
        }
        fn word(s: &str) -> (&str, &str) {
            let s = s.trim_start();
            s.split_at(s.find(char::is_whitespace).unwrap_or(s.len()))
        }
        let (access, rest) = word(line);
        let (sectors, rest) = word(rest);
        let (kind, rest) = word(rest);
        let sectors = sectors.parse().map_err(|_| bad())?;
        let (kind, refused) = match kind.to_ascii_uppercase().as_str() {
            _ if access.eq_ignore_ascii_case("NOACCESS") => (
                ExtentKind::Zero,
                Some(UnsupportedDisk::VmdkExtentType("NOACCESS".into())),
            ),
            "ZERO" => (ExtentKind::Zero, None),
            "FLAT" | "VMFS" => (ExtentKind::Flat, None),
            "SPARSE" => (ExtentKind::Sparse, None),
            "SESPARSE" => (ExtentKind::Sparse, Some(UnsupportedDisk::VmdkSeSparse)),
            "VMFSSPARSE" => (ExtentKind::Sparse, Some(UnsupportedDisk::VmdkVmfsSparse)),
            "VMFSRDM" | "VMFSRAW" => (ExtentKind::Flat, Some(UnsupportedDisk::VmdkDevice)),
            "" => return Err(bad()),
            k => (
                ExtentKind::Flat,
                Some(UnsupportedDisk::VmdkExtentType(
                    k.chars()
                        .take(32)
                        .collect::<String>()
                        .escape_debug()
                        .to_string(),
                )),
            ),
        };
        self.refused = self.refused.take().or(refused);
        let (name, offset) = if kind == ExtentKind::Zero {
            (String::new(), 0)
        } else {
            let (name, rest) = rest
                .trim_start()
                .strip_prefix('"')
                .and_then(|r| r.split_once('"'))
                .ok_or_else(bad)?;
            let (offset, _) = word(rest);
            let offset = if offset.is_empty() {
                0
            } else {
                offset.parse().map_err(|_| bad())?
            };
            (name.to_owned(), offset)
        };
        self.extents.push(ExtentLine {
            sectors,
            kind,
            name,
            offset,
        });
        Ok(())
    }

    fn value(&self, key: &str) -> &str {
        self.values.get(key).map_or("", String::as_str)
    }

    /// Refuses the kinds of disk that cannot be read alone.
    fn check(&self) -> Result<(), DiskError> {
        // First what the disk is, as a snapshot also has a parent.
        let by_type = match self.value("createtype").to_ascii_lowercase().as_str() {
            "sesparse" => Some(UnsupportedDisk::VmdkSeSparse),
            "vmfssparse" => Some(UnsupportedDisk::VmdkVmfsSparse),
            "fulldevice"
            | "partitioneddevice"
            | "vmfsraw"
            | "vmfsrawdevicemap"
            | "vmfsrdm"
            | "vmfsrdmp"
            | "vmfspassthroughrawdevicemap" => Some(UnsupportedDisk::VmdkDevice),
            _ => None,
        };
        if let Some(u) = by_type.or(self.refused.clone()) {
            return Err(u.into());
        }
        // Workstation's encryption is in the descriptor; vSphere's is a filter.
        if self.values.keys().any(|k| k.starts_with("encryption"))
            || self
                .value("ddb.iofilters")
                .to_ascii_lowercase()
                .contains("vmcrypt")
            || self
                .value("iofilters")
                .to_ascii_lowercase()
                .contains("vmcrypt")
        {
            return Err(UnsupportedDisk::VmdkEncrypted.into());
        }
        let parent = self.value("parentcid");
        if !self.value("parentfilenamehint").is_empty()
            || !(parent.is_empty() || parent.eq_ignore_ascii_case("ffffffff"))
        {
            return Err(UnsupportedDisk::VmdkParent.into());
        }
        Ok(())
    }
}

/// The header of a sparse extent, checked; sizes and offsets in bytes.
struct Header {
    capacity: u64,
    grain: u64,
    /// The entries of a grain table.
    entries: u64,
    directory: u64,
    /// Where the embedded descriptor is and its length.
    descriptor: Option<(u64, u64)>,
    compressed: bool,
    markers: bool,
    zero_grains: bool,
}

/// Reads the header of the sparse extent in `source`, or its footer when the
/// header says so.
async fn header_of(source: &Arc<dyn ByteSource>) -> Result<Header, DiskError> {
    let first = read_exact(&**source, 0, source.len().min(512) as usize).await?;
    if first.starts_with(COWD_MAGIC) {
        return Err(UnsupportedDisk::VmdkVmfsSparse.into());
    }
    if first.starts_with(SESPARSE_MAGIC) {
        return Err(UnsupportedDisk::VmdkSeSparse.into());
    }
    if !first.starts_with(MAGIC) {
        return Err(DiskError::corrupt("a VMDK extent has no header"));
    }
    if first.len() < 512 {
        return Err(DiskError::corrupt("the file ends early"));
    }
    if le64(&first, 56) != DIRECTORY_AT_END {
        return Header::parse(&first);
    }
    // At the end: the footer's marker, the footer, the end-of-stream marker.
    let last = match source.len().checked_sub(1536) {
        Some(at) => read_exact(&**source, at, 1536).await?,
        None => return Err(DiskError::corrupt("the file ends early")),
    };
    if le32(&last, 8) != 0
        || le32(&last, 12) != MARKER_FOOTER
        || !last[512..].starts_with(MAGIC)
        || last[1024..1040] != [0; 16]
    {
        return Err(DiskError::corrupt(
            "the footer of the VMDK is missing, so the file was probably cut short",
        ));
    }
    let footer = Header::parse(&last[512..1024])?;
    Ok(Header {
        // The footer may leave the descriptor out.
        descriptor: footer.descriptor.or(descriptor_of(&first)?),
        ..footer
    })
}

fn descriptor_of(h: &[u8]) -> Result<Option<(u64, u64)>, DiskError> {
    match (le64(h, 28), le64(h, 36)) {
        (0, _) | (_, 0) => Ok(None),
        (offset, len) => Ok(Some((bytes_of(offset)?, bytes_of(len)?))),
    }
}

/// `sectors` in bytes.
fn bytes_of(sectors: u64) -> Result<u64, DiskError> {
    sectors
        .checked_mul(512)
        .ok_or_else(|| DiskError::corrupt("a number in the VMDK header is too large"))
}

impl Header {
    fn parse(h: &[u8]) -> Result<Self, DiskError> {
        let (version, flags) = (le32(h, 4), le32(h, 8));
        // 2 adds zeroed grains, 3 changed block tracking; read as 1.
        if !(1..=3).contains(&version) {
            return Err(UnsupportedDisk::VmdkVersion(version).into());
        }
        if flags & FLAG_NEWLINES != 0 && h[73..77] != *b"\n \r\n" {
            return Err(DiskError::corrupt(
                "its line ends were changed by a transfer in text mode",
            ));
        }
        let capacity = bytes_of(le64(h, 12))?;
        let descriptor = descriptor_of(h)?;
        let grain = le64(h, 20);
        let entries = le32(h, 44);
        if !grain.is_power_of_two() || grain > MAX_GRAIN_SECTORS {
            return Err(DiskError::corrupt("the VMDK has a wrong grain size"));
        }
        if !(1..=MAX_TABLE_ENTRIES).contains(&entries) {
            return Err(DiskError::corrupt("the VMDK has a wrong grain table size"));
        }
        let compressed = match (flags & FLAG_COMPRESSED != 0, le16(h, 77)) {
            // The kind of compression counts, as in QEMU, not the flag.
            (_, 1) => true,
            (_, 0) => false,
            (_, c) => return Err(UnsupportedDisk::VmdkCompression(c).into()),
        };
        let directory = match (le64(h, 56), le64(h, 48)) {
            // Only the redundant one.
            (0, redundant) => redundant,
            (d, _) => d,
        };
        if capacity > 0 && (directory == 0 || directory == DIRECTORY_AT_END) {
            return Err(DiskError::corrupt("the VMDK has no grain directory"));
        }
        Ok(Self {
            capacity,
            grain: grain * 512,
            entries: u64::from(entries),
            directory: if capacity == 0 {
                0
            } else {
                bytes_of(directory)?
            },
            descriptor,
            compressed,
            markers: flags & FLAG_MARKERS != 0,
            zero_grains: flags & FLAG_ZERO_GRAINS != 0,
        })
    }
}

/// A sparse extent: a grain directory of grain tables of grains.
struct Sparse {
    header: Header,
    id: u32,
    tables: Tables,
}

impl Sparse {
    fn new(
        source: &Arc<dyn ByteSource>,
        header: Header,
        id: u32,
        cache: Arc<Cache>,
    ) -> Result<Self, DiskError> {
        // `check_size` limits a disk; here no product may overflow.
        check_size(header.capacity)?;
        let tables = Tables::new(source.clone(), id, cache);
        let directory = header.capacity.div_ceil(header.grain * header.entries) * 4;
        if !tables.holds(header.directory, directory) {
            return Err(DiskError::corrupt(
                "the grain directory lies past the end of the file",
            ));
        }
        Ok(Self { header, id, tables })
    }

    /// Where the piece at `offset` of the extent is.
    async fn map(&self, offset: u64, max: u64) -> Result<Piece<Packed>, DiskError> {
        let h = &self.header;
        let past_end = || DiskError::corrupt("a grain lies past the end of the file");
        let covered = h.grain * h.entries;
        let table = self
            .tables
            .entries(h.directory, offset / covered, 4, 1)
            .await?;
        let table = u64::from(le32(&table, 0));
        let in_table = offset % covered;
        if self.is_hole(table) {
            return Ok(Piece {
                len: max.min(covered - in_table),
                place: Place::Zero,
            });
        }
        let first = in_table / h.grain;
        let skip = in_table % h.grain;
        let wanted = (skip + max).div_ceil(h.grain).min(h.entries - first);
        let entries = self.tables.entries(table * 512, first, 4, wanted).await?;
        let entry = |i: usize| u64::from(le32(&entries, i * 4));
        let count = entries.len() / 4;
        let start = entry(0);
        // What the grains from here to the `n`th hold of the range.
        let reach = |n: usize| max.min(n as u64 * h.grain - skip);
        if self.is_hole(start) {
            let n = (1..count)
                .find(|i| !self.is_hole(entry(*i)))
                .unwrap_or(count);
            return Ok(Piece {
                len: reach(n),
                place: Place::Zero,
            });
        }
        if h.compressed {
            if !self.tables.holds(start * 512, 13) {
                return Err(past_end());
            }
            let lba = (offset - skip) / 512;
            return Ok(Piece {
                len: reach(1),
                place: Place::Packed {
                    unit: Packed {
                        id: self.id,
                        offset: start * 512,
                        lba: h.markers.then_some(lba),
                        grain: h.grain as usize,
                    },
                    skip: skip as usize,
                },
            });
        }
        // Grains one after the other in the file are read at once.
        let grain_sectors = h.grain / 512;
        let n = (1..count)
            .find(|i| entry(*i) != start + *i as u64 * grain_sectors)
            .unwrap_or(count);
        let (at, len) = (start * 512 + skip, reach(n));
        if !self.tables.holds(at, len) {
            return Err(past_end());
        }
        Ok(Piece {
            len,
            place: Place::File {
                id: self.id,
                offset: at,
            },
        })
    }

    /// Whether an entry of a table stands for zeros: none, or (when the
    /// header says so) the mark of a zeroed grain.
    fn is_hole(&self, entry: u64) -> bool {
        entry == 0 || (entry == 1 && self.header.zero_grains)
    }
}

enum Data {
    Zero,
    Flat { id: u32, offset: u64 },
    Sparse(Sparse),
}

struct Extent {
    /// Where it starts on the disk.
    start: u64,
    len: u64,
    data: Data,
}

/// A compressed grain.
struct Packed {
    id: u32,
    offset: u64,
    /// The sector its marker must name; `None` without markers.
    lba: Option<u64>,
    grain: usize,
}

struct Vmdk {
    size: u64,
    sources: Vec<Arc<dyn ByteSource>>,
    /// In the order of the disk, without gaps.
    extents: Vec<Extent>,
    unpacked: Cache,
}

impl Map for Vmdk {
    type Packed = Packed;

    fn size(&self) -> u64 {
        self.size
    }

    fn source(&self, id: u32) -> &dyn ByteSource {
        &*self.sources[id as usize]
    }

    async fn map(&self, offset: u64, max: u64) -> Result<Piece<Packed>, DiskError> {
        let i = self
            .extents
            .partition_point(|e| e.start + e.len <= offset)
            .min(self.extents.len() - 1);
        let e = &self.extents[i];
        let inside = offset - e.start;
        let len = max.min(e.len - inside);
        match &e.data {
            Data::Zero => Ok(Piece {
                len,
                place: Place::Zero,
            }),
            Data::Flat { id, offset } => Ok(Piece {
                len,
                place: Place::File {
                    id: *id,
                    offset: offset + inside,
                },
            }),
            Data::Sparse(s) => s.map(inside, len).await,
        }
    }

    async fn unpack(&self, p: &Packed) -> Result<Bytes, DiskError> {
        if let Some(b) = self.unpacked.get(p.id, p.offset) {
            return Ok(b);
        }
        let source = self.source(p.id);
        let left = source.len().saturating_sub(p.offset);
        // Data that does not get smaller is a little longer than the grain.
        let limit = 12 + 2 * p.grain as u64;
        let packed = match p.lba {
            None => read_exact(source, p.offset, left.min(limit) as usize).await?,
            Some(lba) => {
                let guess = left.min(12 + p.grain as u64) as usize;
                let got = read_exact(source, p.offset, guess).await?;
                if got.len() < 12 || le64(&got, 0) != lba {
                    return Err(DiskError::corrupt(
                        "a compressed grain is not where the grain table says",
                    ));
                }
                let end = 12 + u64::from(le32(&got, 8));
                if end == 12 || end > limit {
                    return Err(DiskError::corrupt("a compressed grain has a wrong size"));
                }
                if end <= got.len() as u64 {
                    got.slice(12..end as usize)
                } else {
                    read_exact(source, p.offset, end as usize)
                        .await?
                        .slice(12..)
                }
            }
        };
        let grain = unpack(Packing::Zlib, packed, p.grain).await?;
        self.unpacked.put(p.id, p.offset, grain.clone());
        Ok(grain)
    }
}
