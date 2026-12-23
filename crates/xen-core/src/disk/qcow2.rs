//! qcow2 disks (QEMU's `docs/interop/qcow2`): versions 2 and 3, clusters of
//! 512 bytes to 2 MiB, deflate and zstd compression, and extended L2 entries.
//!
//! What is read is the disk's current state; internal snapshots are left out.
//! Reference counts are not needed to read, so an image that was not closed
//! (the dirty bit) is read as QEMU reads it.

use std::sync::Arc;

use bytes::Bytes;

use super::map::{Cache, Map, Mapped, Piece, Place, TABLE_CACHE, Tables, UNPACKED_CACHE};
use super::source::read_exact;
use super::unpack::{Packing, unpack};
use super::{
    ByteSource, DiskError, DiskFormat, DiskReader, UnsupportedDisk, be32, be64, check_size,
};

const DIRTY: u64 = 1;
const CORRUPT: u64 = 1 << 1;
const EXTERNAL_DATA: u64 = 1 << 2;
const COMPRESSION: u64 = 1 << 3;
const EXTENDED_L2: u64 = 1 << 4;
const KNOWN: u64 = DIRTY | CORRUPT | EXTERNAL_DATA | COMPRESSION | EXTENDED_L2;

/// The header extension with the names of features.
const FEATURE_NAMES: u32 = 0x6803_f857;

/// Bits 9 to 55 of a table entry: an offset in the file.
const OFFSET: u64 = 0x00ff_ffff_ffff_fe00;
const COMPRESSED: u64 = 1 << 62;

/// Opens the qcow2 image in `source`.
pub(super) async fn open(source: Arc<dyn ByteSource>) -> Result<Arc<dyn DiskReader>, DiskError> {
    let start = source.len().min(512) as usize;
    let start = read_exact(&*source, 0, start).await?;
    if start.len() < 72 {
        return Err(DiskError::corrupt("the file ends early"));
    }
    let version = be32(&start, 4);
    if version != 2 && version != 3 {
        return Err(UnsupportedDisk::Qcow2Version(version).into());
    }
    let bits = be32(&start, 20);
    match bits {
        9..=21 => {}
        22..=30 => return Err(UnsupportedDisk::Qcow2ClusterSize(bits).into()),
        _ => {
            return Err(DiskError::corrupt(
                "the qcow2 image has a wrong cluster size",
            ));
        }
    }
    let cluster = 1u64 << bits;
    let mut features = 0;
    let mut packing = Packing::Deflate;
    if version == 3 {
        if start.len() < 104 {
            return Err(DiskError::corrupt("the file ends early"));
        }
        let header_len = u64::from(be32(&start, 100));
        if header_len < 104 || !header_len.is_multiple_of(8) || header_len > cluster {
            return Err(DiskError::corrupt("the qcow2 header has a wrong length"));
        }
        features = be64(&start, 72);
        if features & !KNOWN != 0 {
            let bit = (features & !KNOWN).trailing_zeros() as u8;
            let name = feature_name(&*source, header_len, cluster, bit).await?;
            return Err(UnsupportedDisk::Qcow2Feature(name).into());
        }
        let kind = if header_len > 104 {
            *start
                .get(104)
                .ok_or_else(|| DiskError::corrupt("the file ends early"))?
        } else {
            0
        };
        packing = match (features & COMPRESSION != 0, kind) {
            (false, 0) => Packing::Deflate,
            (true, 1) => Packing::Zstd,
            (true, k) if k > 1 => return Err(UnsupportedDisk::Qcow2Compression(k).into()),
            _ => {
                return Err(DiskError::corrupt(
                    "the qcow2 header contradicts itself about compression",
                ));
            }
        };
    }
    if be32(&start, 32) != 0 {
        return Err(UnsupportedDisk::Qcow2Encrypted.into());
    }
    if features & EXTERNAL_DATA != 0 {
        return Err(UnsupportedDisk::Qcow2ExternalData.into());
    }
    if be64(&start, 8) != 0 {
        return Err(UnsupportedDisk::Qcow2Backing.into());
    }
    if features & CORRUPT != 0 {
        return Err(UnsupportedDisk::Qcow2MarkedCorrupt.into());
    }
    let size = check_size(be64(&start, 24))?;
    let entry = if features & EXTENDED_L2 != 0 { 16 } else { 8 };
    let qcow2 = Qcow2 {
        size,
        bits,
        entry,
        version,
        packing,
        l1: be64(&start, 40),
        tables: Tables::new(source, 0, Arc::new(Cache::new(TABLE_CACHE))),
        unpacked: Cache::new(UNPACKED_CACHE),
    };
    let l1_entries = u64::from(be32(&start, 36));
    if l1_entries < size.div_ceil(qcow2.covered()) {
        return Err(DiskError::corrupt("the L1 table does not cover the disk"));
    }
    if !qcow2.l1.is_multiple_of(cluster) || !qcow2.tables.holds(qcow2.l1, l1_entries * 8) {
        return Err(DiskError::corrupt("the L1 table is in a wrong place"));
    }
    Ok(Arc::new(Mapped::new(DiskFormat::Qcow2, qcow2)))
}

/// The name the image gives to the incompatible feature `bit`, from the
/// header extensions, else its number.
async fn feature_name(
    source: &dyn ByteSource,
    header_len: u64,
    cluster: u64,
    bit: u8,
) -> Result<String, DiskError> {
    let head = read_exact(source, 0, source.len().min(cluster).min(64 << 10) as usize).await?;
    let mut at = header_len as usize;
    while let Some(h) = head.get(at..at + 8) {
        let (kind, len) = (be32(h, 0), be32(h, 4) as usize);
        let Some(data) = head.get(at + 8..).and_then(|d| d.get(..len)) else {
            break;
        };
        if kind == 0 {
            break;
        }
        if kind == FEATURE_NAMES {
            let named = data
                .as_chunks::<48>()
                .0
                .iter()
                .find(|e| e[0] == 0 && e[1] == bit);
            if let Some(e) = named {
                let name = e[2..].split(|b| *b == 0).next().unwrap_or(&[]);
                let name = String::from_utf8_lossy(name).escape_debug().to_string();
                return Ok(name);
            }
        }
        at += 8 + len.next_multiple_of(8);
    }
    Ok(format!("incompatible feature {bit}"))
}

struct Qcow2 {
    size: u64,
    /// log2 of the cluster size.
    bits: u32,
    /// The size of an L2 entry: 8, or 16 when extended.
    entry: u64,
    version: u32,
    packing: Packing,
    /// Where the L1 table is.
    l1: u64,
    tables: Tables,
    unpacked: Cache,
}

/// What an L2 entry, or a subcluster of an extended one, stands for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unit {
    Zero,
    Data(u64),
}

/// A compressed cluster.
struct Packed {
    offset: u64,
    /// At most this many bytes: whole sectors, up to the end of the file.
    len: usize,
}

impl Qcow2 {
    fn cluster(&self) -> u64 {
        1 << self.bits
    }

    /// The bytes of the disk an L2 table maps.
    fn covered(&self) -> u64 {
        self.cluster() / self.entry * self.cluster()
    }

    /// What the `sub`th 32nd of the cluster of an extended entry is, or all
    /// of the cluster of a normal one (`sub` is then 0).
    fn unit(&self, entry: &[u8], sub: u64) -> Result<Unit, DiskError> {
        let e = be64(entry, 0);
        let at = e & OFFSET;
        if !at.is_multiple_of(self.cluster()) {
            return Err(DiskError::corrupt("a cluster is in a wrong place"));
        }
        if self.entry == 16 {
            let map = be64(entry, 8);
            let (data, zero) = (map >> sub & 1 != 0, map >> (32 + sub) & 1 != 0);
            return match (data, zero) {
                (false, _) => Ok(Unit::Zero),
                (true, false) if at != 0 => Ok(Unit::Data(at + sub * (self.cluster() / 32))),
                _ => Err(DiskError::corrupt("a cluster is in a wrong place")),
            };
        }
        // Version 2 has no zero flag.
        if at == 0 || (e & 1 != 0 && self.version >= 3) {
            Ok(Unit::Zero)
        } else {
            Ok(Unit::Data(at))
        }
    }
}

impl Map for Qcow2 {
    type Packed = Packed;

    fn size(&self) -> u64 {
        self.size
    }

    fn source(&self, _id: u32) -> &dyn ByteSource {
        &*self.tables.source
    }

    async fn map(&self, offset: u64, max: u64) -> Result<Piece<Packed>, DiskError> {
        let past_end = || DiskError::corrupt("a cluster lies past the end of the file");
        let covered = self.covered();
        let l1 = self.tables.entries(self.l1, offset / covered, 8, 1).await?;
        let l2 = be64(&l1, 0) & OFFSET;
        let in_table = offset % covered;
        if l2 == 0 {
            return Ok(Piece {
                len: max.min(covered - in_table),
                place: Place::Zero,
            });
        }
        if !l2.is_multiple_of(self.cluster()) {
            return Err(DiskError::corrupt("an L2 table is in a wrong place"));
        }
        let first = in_table >> self.bits;
        let in_cluster = in_table & (self.cluster() - 1);
        let wanted = (in_cluster + max)
            .div_ceil(self.cluster())
            .min((covered - in_table).div_ceil(self.cluster()));
        let entries = self.tables.entries(l2, first, self.entry, wanted).await?;
        let mut entries = entries.chunks_exact(self.entry as usize);
        let entry = entries
            .next()
            .ok_or_else(|| DiskError::corrupt("a table lies past the end of the file"))?;

        let e = be64(entry, 0);
        if e & COMPRESSED != 0 {
            // The offset in the low bits, above it the number of further
            // sectors the data is in.
            let shift = 62 - (self.bits - 8);
            let at = e & ((1 << shift) - 1);
            let sectors = (e >> shift & ((1 << (self.bits - 8)) - 1)) + 1;
            let left = self.tables.source.len().saturating_sub(at);
            let len = (sectors * 512 - at % 512).min(left);
            if len == 0 {
                return Err(past_end());
            }
            return Ok(Piece {
                len: max.min(self.cluster() - in_cluster),
                place: Place::Packed {
                    unit: Packed {
                        offset: at,
                        len: len as usize,
                    },
                    skip: in_cluster as usize,
                },
            });
        }

        // The units after it are taken along while they go on in the same way.
        let subs = if self.entry == 16 { 32 } else { 1 };
        let unit_len = self.cluster() / subs;
        let skip = in_cluster % unit_len;
        let mut sub = in_cluster / unit_len;
        let start = self.unit(entry, sub)?;
        let mut len = unit_len - skip;
        let mut entry = Some(entry);
        while len < max {
            sub += 1;
            if sub == subs {
                sub = 0;
                entry = entries.next().filter(|e| be64(e, 0) & COMPRESSED == 0);
            }
            let Some(entry) = entry else { break };
            let same = match (start, self.unit(entry, sub)?) {
                (Unit::Zero, Unit::Zero) => true,
                (Unit::Data(from), Unit::Data(next)) => next == from + skip + len,
                _ => false,
            };
            if !same {
                break;
            }
            len += unit_len;
        }
        let len = len.min(max);
        let place = match start {
            Unit::Zero => Place::Zero,
            Unit::Data(at) => {
                if !self.tables.holds(at + skip, len) {
                    return Err(past_end());
                }
                Place::File {
                    id: 0,
                    offset: at + skip,
                }
            }
        };
        Ok(Piece { len, place })
    }

    async fn unpack(&self, p: &Packed) -> Result<Bytes, DiskError> {
        if let Some(b) = self.unpacked.get(0, p.offset) {
            return Ok(b);
        }
        let packed = read_exact(&*self.tables.source, p.offset, p.len).await?;
        let cluster = unpack(self.packing, packed, self.cluster() as usize).await?;
        self.unpacked.put(0, p.offset, cluster.clone());
        Ok(cluster)
    }
}
