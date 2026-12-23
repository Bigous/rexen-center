//! VHDX disks ([MS-VHDX]): fixed and dynamic, with sectors of 512 or 4096
//! bytes.
//!
//! The current one of two headers says where the log is; the region table
//! says where the block table (BAT) and the metadata are. After the entries
//! of each chunk of blocks the BAT has the entry of a sector bitmap, which
//! only a differencing disk uses.
//!
//! The log is not replayed: a disk whose log holds entries is refused as not
//! closed cleanly. Blocks whose content the specification leaves undefined
//! (not present, undefined, unmapped) read as zeros, as it allows.

use std::sync::Arc;

use bytes::Bytes;

use super::map::{Cache, Map, Mapped, Piece, Place, TABLE_CACHE, Tables};
use super::source::read_exact;
use super::{
    ByteSource, DiskError, DiskFormat, DiskReader, UnsupportedDisk, check_size, le16, le32, le64,
};

const MIB: u64 = 1 << 20;
const HEADERS: [u64; 2] = [64 << 10, 128 << 10];
const HEADER_LEN: usize = 4 << 10;
const REGION_TABLES: [u64; 2] = [192 << 10, 256 << 10];
const TABLE_LEN: usize = 64 << 10;
/// The most entries of the region and metadata tables.
const MAX_ENTRIES: usize = 2047;
/// A log over this size is not looked into (Windows makes 1 MiB).
const MAX_LOG: u64 = 64 * MIB;

/// A GUID as it is written in the file.
type Guid = [u8; 16];

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> Guid {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6],
        d[7],
    ]
}

fn guid_text(g: &[u8]) -> String {
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    format!(
        "{:08x}-{:04x}-{:04x}-{}-{}",
        le32(g, 0),
        le16(g, 4),
        le16(g, 6),
        hex(&g[8..10]),
        hex(&g[10..16])
    )
}

pub(super) const BAT: Guid = guid(
    0x2dc2_7766,
    0xf623,
    0x4200,
    [0x9d, 0x64, 0x11, 0x5e, 0x9b, 0xfd, 0x4a, 0x08],
);
pub(super) const METADATA: Guid = guid(
    0x8b7c_a206,
    0x4790,
    0x4b9a,
    [0xb8, 0xfe, 0x57, 0x5f, 0x05, 0x0f, 0x88, 0x6e],
);
pub(super) const FILE_PARAMETERS: Guid = guid(
    0xcaa1_6737,
    0xfa36,
    0x4d43,
    [0xb3, 0xb6, 0x33, 0xf0, 0xaa, 0x44, 0xe7, 0x6b],
);
pub(super) const DISK_SIZE: Guid = guid(
    0x2fa5_4224,
    0xcd1b,
    0x4876,
    [0xb2, 0x11, 0x5d, 0xbe, 0xd8, 0x3b, 0xf4, 0xb8],
);
pub(super) const LOGICAL_SECTOR: Guid = guid(
    0x8141_bf1d,
    0xa96f,
    0x4709,
    [0xba, 0x47, 0xf2, 0x33, 0xa8, 0xfa, 0xab, 0x5f],
);
/// Known, and of no use to a reader.
const DISK_ID: Guid = guid(
    0xbeca_12ab,
    0xb2e6,
    0x4523,
    [0x93, 0xef, 0xc3, 0x09, 0xe0, 0x00, 0xc7, 0x46],
);
const PHYSICAL_SECTOR: Guid = guid(
    0xcda3_48c7,
    0x445d,
    0x4471,
    [0x9c, 0xc9, 0xe9, 0x88, 0x52, 0x51, 0xc5, 0x56],
);
const PARENT_LOCATOR: Guid = guid(
    0xa8d3_5f2d,
    0xb30b,
    0x454d,
    [0xab, 0xf7, 0xd3, 0xd8, 0x48, 0x34, 0xab, 0x0c],
);

/// CRC-32C (Castagnoli), of `b` with the four bytes at `hole` taken as 0.
pub(super) fn crc32c(b: &[u8], hole: usize) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 {
                    0x82f6_3b78 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    let mut c = u32::MAX;
    for (i, x) in b.iter().enumerate() {
        let x = if (hole..hole + 4).contains(&i) { 0 } else { *x };
        c = TABLE[((c ^ u32::from(x)) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

/// Whether `b` starts with `signature` and its CRC-32C (at 4) is right.
fn is_sound(b: &[u8], signature: &[u8]) -> bool {
    b.starts_with(signature) && le32(b, 4) == crc32c(b, 4)
}

/// Opens the VHDX in `source`.
pub(super) async fn open(source: Arc<dyn ByteSource>) -> Result<Arc<dyn DiskReader>, DiskError> {
    let header = current_header(&*source).await?;
    // The log first: what it holds may change everything else.
    check_log(&*source, &header).await?;
    let version = le16(&header, 66);
    if version != 1 {
        return Err(UnsupportedDisk::VhdxVersion(version).into());
    }
    let (bat, metadata) = regions(&*source).await?;
    let m = Metadata::read(&*source, metadata).await?;
    let vhdx = Vhdx {
        blocks_per_chunk: (m.sector << 23) / m.block,
        size: m.size,
        block: m.block,
        bat: bat.0,
        tables: Tables::new(source, 0, Arc::new(Cache::new(TABLE_CACHE))),
    };
    let last = vhdx.entry_of(m.size.div_ceil(m.block) - 1);
    if (last + 1) * 8 > bat.1 {
        return Err(DiskError::corrupt("the VHDX block table is too small"));
    }
    Ok(Arc::new(Mapped::new(DiskFormat::Vhdx, vhdx)))
}

/// The valid header with the highest sequence number.
async fn current_header(source: &dyn ByteSource) -> Result<Bytes, DiskError> {
    let mut found: Option<Bytes> = None;
    for at in HEADERS {
        let h = read_exact(source, at, HEADER_LEN).await?;
        if !is_sound(&h, b"head") {
            continue;
        }
        found = match found {
            None => Some(h),
            Some(first) => match le64(&h, 8).cmp(&le64(&first, 8)) {
                std::cmp::Ordering::Greater => Some(h),
                std::cmp::Ordering::Less => Some(first),
                // Disk2vhd writes the same header twice.
                std::cmp::Ordering::Equal if h == first => Some(first),
                std::cmp::Ordering::Equal => {
                    return Err(DiskError::corrupt("the two VHDX headers do not agree"));
                }
            },
        };
    }
    found.ok_or_else(|| DiskError::corrupt("no valid VHDX header"))
}

/// Refuses a disk whose log holds entries. The log is empty when the header
/// names no log, or when no entry carries the GUID it names. An entry that is
/// not whole counts too: whether it matters is not for this reader to decide.
async fn check_log(source: &dyn ByteSource, header: &[u8]) -> Result<(), DiskError> {
    let log = &header[48..64];
    if log == [0; 16] {
        return Ok(());
    }
    let (len, offset) = (u64::from(le32(header, 68)), le64(header, 72));
    if len > MAX_LOG {
        return Err(UnsupportedDisk::VhdxNotClosed.into());
    }
    let mut done = 0;
    while done < len {
        let n = (len - done).min(MIB);
        let at = offset
            .checked_add(done)
            .ok_or_else(|| DiskError::corrupt("the VHDX log is in a wrong place"))?;
        let part = read_exact(source, at, n as usize).await?;
        let mut sectors = part.as_chunks::<4096>().0.iter();
        if sectors.any(|s| s.starts_with(b"loge") && &s[32..48] == log) {
            return Err(UnsupportedDisk::VhdxNotClosed.into());
        }
        done += n;
    }
    Ok(())
}

/// The offset and length of a region.
type Region = (u64, u64);

/// The regions of the BAT and of the metadata.
async fn regions(source: &dyn ByteSource) -> Result<(Region, Region), DiskError> {
    let mut table = None;
    for at in REGION_TABLES {
        let t = read_exact(source, at, TABLE_LEN).await?;
        if is_sound(&t, b"regi") {
            table = Some(t);
            break;
        }
    }
    let table = table.ok_or_else(|| DiskError::corrupt("no valid VHDX region table"))?;
    let count = le32(&table, 8) as usize;
    if count > MAX_ENTRIES {
        return Err(DiskError::corrupt("the VHDX region table is too long"));
    }
    let (mut bat, mut metadata) = (None, None);
    for e in table[16..].as_chunks::<32>().0.iter().take(count) {
        let known = match &e[..16] {
            g if g == BAT => &mut bat,
            g if g == METADATA => &mut metadata,
            g if le32(e, 28) & 1 != 0 => {
                return Err(UnsupportedDisk::VhdxRequiredItem(guid_text(g)).into());
            }
            _ => continue,
        };
        let (offset, len) = (le64(e, 16), u64::from(le32(e, 24)));
        if offset < MIB
            || !offset.is_multiple_of(MIB)
            || !len.is_multiple_of(MIB)
            || !super::source::holds(source, offset, len)
        {
            return Err(DiskError::corrupt("a VHDX region is in a wrong place"));
        }
        if known.replace((offset, len)).is_some() {
            return Err(DiskError::corrupt("a VHDX region is given twice"));
        }
    }
    match (bat, metadata) {
        (Some(b), Some(m)) => Ok((b, m)),
        _ => Err(DiskError::corrupt("a VHDX region is missing")),
    }
}

struct Metadata {
    size: u64,
    block: u64,
    sector: u64,
}

impl Metadata {
    async fn read(source: &dyn ByteSource, (at, len): Region) -> Result<Self, DiskError> {
        let missing = || DiskError::corrupt("the VHDX metadata is incomplete");
        if len < TABLE_LEN as u64 {
            return Err(missing());
        }
        let table = read_exact(source, at, TABLE_LEN).await?;
        let count = usize::from(le16(&table, 10));
        if !table.starts_with(b"metadata") || count > MAX_ENTRIES {
            return Err(DiskError::corrupt("no valid VHDX metadata table"));
        }
        let (mut parameters, mut size, mut sector) = (None, None, None);
        for e in table[32..].as_chunks::<32>().0.iter().take(count) {
            let (known, need) = match &e[..16] {
                g if g == FILE_PARAMETERS => (&mut parameters, 8),
                g if g == DISK_SIZE => (&mut size, 8),
                g if g == LOGICAL_SECTOR => (&mut sector, 4),
                g if g == DISK_ID || g == PHYSICAL_SECTOR || g == PARENT_LOCATOR => continue,
                g if le32(e, 24) & 4 != 0 => {
                    return Err(UnsupportedDisk::VhdxRequiredItem(guid_text(g)).into());
                }
                _ => continue,
            };
            let (offset, item) = (u64::from(le32(e, 16)), le32(e, 20));
            if item < need || offset < TABLE_LEN as u64 || offset + u64::from(need) > len {
                return Err(DiskError::corrupt(
                    "a VHDX metadata item is in a wrong place",
                ));
            }
            let value = read_exact(source, at + offset, need as usize).await?;
            if known.replace(value).is_some() {
                return Err(DiskError::corrupt("a VHDX metadata item is given twice"));
            }
        }
        let parameters = parameters.ok_or_else(missing)?;
        if le32(&parameters, 4) & 2 != 0 {
            return Err(UnsupportedDisk::VhdxDifferencing.into());
        }
        let block = u64::from(le32(&parameters, 0));
        if !block.is_power_of_two() || !(MIB..=256 * MIB).contains(&block) {
            return Err(DiskError::corrupt("the VHDX has a wrong block size"));
        }
        let sector = u64::from(le32(&sector.ok_or_else(missing)?, 0));
        if sector != 512 && sector != 4096 {
            return Err(DiskError::corrupt("the VHDX has a wrong sector size"));
        }
        let size = check_size(le64(&size.ok_or_else(missing)?, 0))?;
        if !size.is_multiple_of(sector) {
            return Err(DiskError::corrupt(
                "the VHDX's size is not a multiple of its sector size",
            ));
        }
        Ok(Self {
            size,
            block,
            sector,
        })
    }
}

struct Vhdx {
    size: u64,
    block: u64,
    /// The payload blocks between two sector bitmap entries of the BAT.
    blocks_per_chunk: u64,
    /// Where the BAT is.
    bat: u64,
    tables: Tables,
}

impl Vhdx {
    /// The number in the BAT of a block's entry.
    fn entry_of(&self, block: u64) -> u64 {
        block + block / self.blocks_per_chunk
    }
}

impl Map for Vhdx {
    type Packed = std::convert::Infallible;

    fn size(&self) -> u64 {
        self.size
    }

    fn source(&self, _id: u32) -> &dyn ByteSource {
        &*self.tables.source
    }

    async fn map(&self, offset: u64, max: u64) -> Result<Piece<Self::Packed>, DiskError> {
        let block = offset / self.block;
        let skip = offset % self.block;
        let entry = self
            .tables
            .entries(self.bat, self.entry_of(block), 8, 1)
            .await?;
        let entry = le64(&entry, 0);
        let len = max.min(self.block - skip);
        let place = match entry & 7 {
            // Not present, undefined, zero, unmapped (5 in version 0.95).
            0 | 1 | 2 | 3 | 5 => Place::Zero,
            6 => {
                let at = entry >> 20 << 20;
                // QEMU has written disks whose last block is cut short.
                if at < MIB
                    || !at
                        .checked_add(skip)
                        .is_some_and(|at| self.tables.holds(at, len))
                {
                    return Err(DiskError::corrupt("a block lies outside the file"));
                }
                Place::File {
                    id: 0,
                    offset: at + skip,
                }
            }
            // 7 is of differencing disks only, 4 of none.
            _ => return Err(DiskError::corrupt("a block has a wrong state")),
        };
        Ok(Piece { len, place })
    }

    async fn unpack(&self, packed: &Self::Packed) -> Result<Bytes, DiskError> {
        match *packed {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32c_of_the_check_string() {
        // The check value of CRC-32C; the hole is past the end.
        assert_eq!(crc32c(b"123456789", 100), 0xe306_9283);
    }

    #[test]
    fn guids_read_as_text() {
        assert_eq!(guid_text(&BAT), "2dc27766-f623-4200-9d64-115e9bfd4a08");
    }
}
