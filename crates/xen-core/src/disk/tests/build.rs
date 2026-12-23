//! Writers of disk images for tests: the variants no tool here makes, and
//! random ones. Each writes a sound image unless told otherwise.

use std::io::Write;

use crate::disk::vhdx;

/// A repeatable source of random numbers (SplitMix64).
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// From 0 to `n - 1`.
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    pub fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u64) as usize]
    }

    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            v.swap(i, self.below(i as u64 + 1) as usize);
        }
    }
}

/// How a grain, cluster or block is kept in the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// Left out.
    Hole,
    /// Said to be zeros.
    Zero,
    Data,
}

/// A disk and how each of its units of `unit` bytes is kept.
#[derive(Debug, Clone)]
pub struct Model {
    pub bytes: Vec<u8>,
    pub unit: usize,
    pub kept: Vec<Kept>,
}

impl Model {
    /// A disk of `size` bytes with runs of random units.
    pub fn random(rng: &mut Rng, size: usize, unit: usize) -> Self {
        let mut bytes = vec![0; size];
        let mut kept = Vec::new();
        let mut state = Kept::Hole;
        for b in bytes.chunks_mut(unit) {
            if rng.below(3) > 0 {
                state = rng.pick(&[Kept::Hole, Kept::Zero, Kept::Data, Kept::Data]);
            }
            kept.push(state);
            if state != Kept::Data {
                continue;
            }
            match rng.below(4) {
                // Stored zeros.
                0 => {}
                1 => b.fill(rng.next() as u8),
                2 => b.iter_mut().for_each(|x| *x = rng.next() as u8),
                _ => b
                    .iter_mut()
                    .enumerate()
                    .for_each(|(i, x)| *x = (i / 97) as u8),
            }
        }
        Self { bytes, unit, kept }
    }

    /// The units that hold data, in the order they are written to the file:
    /// some next to each other, some not.
    fn stored(&self, rng: &mut Rng) -> Vec<usize> {
        let mut runs: Vec<Vec<usize>> = Vec::new();
        for i in (0..self.kept.len()).filter(|i| self.kept[*i] == Kept::Data) {
            match runs.last_mut() {
                Some(r) if rng.below(4) > 0 => r.push(i),
                _ => runs.push(vec![i]),
            }
        }
        rng.shuffle(&mut runs);
        runs.concat()
    }

    /// The bytes of unit `i`, with zeros after the end of the disk.
    fn unit_bytes(&self, i: usize) -> Vec<u8> {
        let start = i * self.unit;
        let mut b = self.bytes[start..(start + self.unit).min(self.bytes.len())].to_vec();
        b.resize(self.unit, 0);
        b
    }
}

pub fn put(file: &mut Vec<u8>, at: usize, bytes: &[u8]) {
    if file.len() < at + bytes.len() {
        file.resize(at + bytes.len(), 0);
    }
    file[at..at + bytes.len()].copy_from_slice(bytes);
}

/// Grows `file` to a multiple of `to` and returns its length.
fn pad(file: &mut Vec<u8>, to: usize) -> usize {
    file.resize(file.len().next_multiple_of(to), 0);
    file.len()
}

fn zlib(b: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(b).unwrap();
    e.finish().unwrap()
}

fn deflate(b: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(b).unwrap();
    e.finish().unwrap()
}

pub const PLAIN_DESCRIPTOR: &str = "# Disk DescriptorFile\nversion=1\nCID=12345678\n\
    parentCID=ffffffff\ncreateType=\"monolithicSparse\"\n\n\
    # Extent description\nRW 1 SPARSE \"disk.vmdk\"\n";

/// A VMDK sparse extent.
#[derive(Debug, Clone, Copy)]
pub struct Vmdk<'a> {
    pub stream: bool,
    /// The grain directory is given by a footer.
    pub at_end: bool,
    pub table_entries: usize,
    /// Empty: none.
    pub descriptor: &'a str,
}

impl Vmdk<'_> {
    pub fn write(&self, m: &Model, rng: &mut Rng) -> Vec<u8> {
        let grain = m.unit;
        let capacity = m.bytes.len() / 512;
        let header = |directory: u64| {
            let mut h = vec![0u8; 512];
            h[..4].copy_from_slice(b"KDMV");
            h[4..8].copy_from_slice(&(if self.stream { 3u32 } else { 1 }).to_le_bytes());
            let flags = 1 | 4 | if self.stream { 3 << 16 } else { 0 };
            h[8..12].copy_from_slice(&u32::to_le_bytes(flags));
            h[12..20].copy_from_slice(&(capacity as u64).to_le_bytes());
            h[20..28].copy_from_slice(&(grain as u64 / 512).to_le_bytes());
            if !self.descriptor.is_empty() {
                h[28..36].copy_from_slice(&1u64.to_le_bytes());
                h[36..44].copy_from_slice(&20u64.to_le_bytes());
            }
            h[44..48].copy_from_slice(&(self.table_entries as u32).to_le_bytes());
            h[56..64].copy_from_slice(&directory.to_le_bytes());
            h[73..77].copy_from_slice(b"\n \r\n");
            h[77] = u8::from(self.stream);
            h
        };
        let mut f = header(u64::MAX);
        put(&mut f, 512, self.descriptor.as_bytes());
        put(&mut f, 21 * 512, &[]);
        let mut entries: Vec<u32> = m.kept.iter().map(|k| u32::from(*k == Kept::Zero)).collect();
        for i in m.stored(rng) {
            entries[i] = (pad(&mut f, 512) / 512) as u32;
            if self.stream {
                let start = i * grain;
                let z = zlib(&m.bytes[start..(start + grain).min(m.bytes.len())]);
                f.extend_from_slice(&(start as u64 / 512).to_le_bytes());
                f.extend_from_slice(&(z.len() as u32).to_le_bytes());
                f.extend_from_slice(&z);
            } else {
                f.extend_from_slice(&m.unit_bytes(i));
            }
        }
        pad(&mut f, 512);
        let mut directory = Vec::new();
        for (n, t) in entries.chunks(self.table_entries).enumerate() {
            // A table of holes is left out.
            if t.iter().all(|e| *e == 0) {
                directory.push(0);
                continue;
            }
            if self.stream {
                f.extend_from_slice(&marker(4, 1));
            }
            directory.push((pad(&mut f, 512) / 512) as u32);
            let mut t = t.to_vec();
            t.resize(self.table_entries, 0);
            f.extend(t.iter().flat_map(|e| e.to_le_bytes()));
            pad(&mut f, 512);
            let _ = n;
        }
        if self.stream {
            f.extend_from_slice(&marker(1, 2));
        }
        let at = (pad(&mut f, 512) / 512) as u64;
        f.extend(directory.iter().flat_map(|e| e.to_le_bytes()));
        pad(&mut f, 512);
        if self.at_end {
            f.extend_from_slice(&marker(1, 3));
            f.extend_from_slice(&header(at));
            f.extend_from_slice(&marker(0, 0));
        } else {
            put(&mut f, 0, &header(at));
        }
        f
    }
}

fn marker(sectors: u64, kind: u32) -> [u8; 512] {
    let mut m = [0; 512];
    m[..8].copy_from_slice(&sectors.to_le_bytes());
    m[12..16].copy_from_slice(&kind.to_le_bytes());
    m
}

/// A VHDX of `size` bytes with its blocks: `None` for a zeroed one, else its
/// first bytes.
#[derive(Debug, Clone)]
pub struct Vhdx {
    pub size: u64,
    pub block: u64,
    pub sector: u32,
    /// The bits of the file parameters: 1 fixed, 2 has a parent.
    pub parameters: u32,
    /// The log GUID in the header, and whether the log holds an entry of it.
    pub log: (u8, bool),
    /// The sequence numbers of the headers.
    pub sequence: [u64; 2],
    pub blocks: Vec<(u64, Option<Vec<u8>>)>,
}

pub const MIB: usize = 1 << 20;
/// Where [`Vhdx::write`] puts the metadata and the BAT.
pub const VHDX_METADATA: usize = 2 * MIB;
pub const VHDX_BAT: usize = 3 * MIB;

impl Vhdx {
    pub fn new(size: u64, block: u64, sector: u32) -> Self {
        Self {
            size,
            block,
            sector,
            parameters: 0,
            log: (0, false),
            sequence: [7, 8],
            blocks: Vec::new(),
        }
    }

    pub fn of(m: &Model, sector: u32, rng: &mut Rng) -> Self {
        let mut v = Self::new(m.bytes.len() as u64, m.unit as u64, sector);
        v.blocks = m
            .stored(rng)
            .into_iter()
            .map(|i| (i as u64, Some(m.unit_bytes(i))))
            .collect();
        for (i, _) in m.kept.iter().enumerate().filter(|(_, k)| **k == Kept::Zero) {
            v.blocks.push((i as u64, None));
        }
        v
    }

    pub fn write(&self) -> Vec<u8> {
        let mut f = b"vhdxfile".to_vec();
        for (i, sequence) in self.sequence.iter().enumerate() {
            let mut h = vec![0u8; 4096];
            h[..4].copy_from_slice(b"head");
            h[8..16].copy_from_slice(&sequence.to_le_bytes());
            // Only the newer header has the log.
            if *sequence == *self.sequence.iter().max().unwrap() {
                h[48..64].fill(self.log.0);
            } else {
                h[48..64].fill(0xee);
            }
            h[66] = 1;
            h[68..72].copy_from_slice(&(MIB as u32).to_le_bytes());
            h[72..80].copy_from_slice(&(MIB as u64).to_le_bytes());
            seal(&mut h);
            put(&mut f, (i + 1) << 16, &h);
        }
        if self.log.1 {
            let mut e = vec![0u8; 4096];
            e[..4].copy_from_slice(b"loge");
            e[32..48].fill(self.log.0);
            put(&mut f, MIB + 3 * 4096, &e);
        }
        let entries = self.size.div_ceil(self.block);
        let chunk = (u64::from(self.sector) << 23) / self.block;
        let bat_len = ((entries + entries / chunk + 1) as usize * 8).next_multiple_of(MIB);
        let mut t = vec![0u8; 64 << 10];
        t[..4].copy_from_slice(b"regi");
        t[8] = 2;
        for (i, (g, at, len)) in [
            (vhdx::METADATA, VHDX_METADATA, MIB),
            (vhdx::BAT, VHDX_BAT, bat_len),
        ]
        .into_iter()
        .enumerate()
        {
            let e = &mut t[16 + i * 32..][..32];
            e[..16].copy_from_slice(&g);
            e[16..24].copy_from_slice(&(at as u64).to_le_bytes());
            e[24..28].copy_from_slice(&(len as u32).to_le_bytes());
            e[28] = 1;
        }
        seal(&mut t);
        put(&mut f, 192 << 10, &t);
        put(&mut f, 256 << 10, &t);

        let mut t = vec![0u8; 32];
        t[..8].copy_from_slice(b"metadata");
        t[10] = 3;
        let mut values = Vec::new();
        for (g, value) in [
            (
                vhdx::FILE_PARAMETERS,
                [
                    (self.block as u32).to_le_bytes(),
                    self.parameters.to_le_bytes(),
                ]
                .concat(),
            ),
            (vhdx::DISK_SIZE, self.size.to_le_bytes().to_vec()),
            (vhdx::LOGICAL_SECTOR, self.sector.to_le_bytes().to_vec()),
        ] {
            t.extend_from_slice(&g);
            t.extend_from_slice(&((64 << 10) + values.len() as u32).to_le_bytes());
            t.extend_from_slice(&(value.len() as u32).to_le_bytes());
            t.extend_from_slice(&[4, 0, 0, 0, 0, 0, 0, 0]);
            values.extend_from_slice(&value);
        }
        put(&mut f, VHDX_METADATA, &t);
        put(&mut f, VHDX_METADATA + (64 << 10), &values);

        put(&mut f, VHDX_BAT + bat_len, &[]);
        for (block, data) in &self.blocks {
            let entry = match data {
                None => 2,
                Some(d) => {
                    let at = pad(&mut f, MIB);
                    f.extend_from_slice(d);
                    put(&mut f, at + self.block as usize, &[]);
                    at as u64 | 6
                }
            };
            let i = (block + block / chunk) as usize;
            put(&mut f, VHDX_BAT + i * 8, &entry.to_le_bytes());
        }
        f
    }
}

/// Writes the CRC of a VHDX header or region table.
pub fn seal(b: &mut [u8]) {
    let crc = vhdx::crc32c(b, 4);
    b[4..8].copy_from_slice(&crc.to_le_bytes());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pack {
    None,
    Deflate,
    Zstd,
}

/// A qcow2 image. The unit of the model is a cluster, or with `extended` a
/// 32nd of one.
#[derive(Debug, Clone, Copy)]
pub struct Qcow2 {
    pub version: u32,
    pub bits: u32,
    pub extended: bool,
    /// How (some of) the clusters are compressed; not with `extended`.
    pub pack: Pack,
}

impl Qcow2 {
    pub fn write(&self, m: &Model, rng: &mut Rng) -> Vec<u8> {
        let cluster = 1usize << self.bits;
        let subs = cluster / m.unit;
        let entry = if self.extended { 2 } else { 1 };
        let per_table = cluster / 8 / entry;
        let count = m.bytes.len().div_ceil(cluster);
        let mut l2 = vec![0u64; count * entry];
        let l1_len = count.div_ceil(per_table);
        let mut f = vec![0; cluster];
        let l1_at = pad(&mut f, cluster);
        put(&mut f, l1_at + l1_len * 8, &[]);
        let mut order = m.stored(rng);
        if self.extended {
            order.iter_mut().for_each(|u| *u /= subs);
            let mut seen = std::collections::HashSet::new();
            order.retain(|c| seen.insert(*c));
        }
        for c in order {
            if self.extended {
                let at = pad(&mut f, cluster);
                l2[c * 2] = at as u64 | 1 << 63;
                for s in (0..subs).filter(|s| c * subs + s < m.kept.len()) {
                    let u = c * subs + s;
                    if m.kept[u] == Kept::Data {
                        l2[c * 2 + 1] |= 1 << s;
                        put(&mut f, at + s * m.unit, &m.unit_bytes(u));
                    } else {
                        // Never to be read.
                        put(&mut f, at + s * m.unit, &vec![0xaa; m.unit]);
                    }
                }
                continue;
            }
            let data = m.unit_bytes(c);
            let packed = match self.pack {
                _ if rng.below(5) == 0 => None,
                Pack::None => None,
                Pack::Deflate => Some(deflate(&data)),
                Pack::Zstd => Some(ruzstd::encoding::compress_to_vec(
                    data.as_slice(),
                    ruzstd::encoding::CompressionLevel::Fastest,
                )),
            };
            match packed.filter(|p| p.len() < cluster) {
                None => {
                    l2[c] = pad(&mut f, cluster) as u64 | 1 << 63;
                    f.extend_from_slice(&data);
                }
                Some(p) => {
                    // Right after what was written last, as QEMU does.
                    let at = f.len() as u64;
                    let sectors = (at % 512 + p.len() as u64 - 1) / 512;
                    l2[c] = at | sectors << (62 - (self.bits - 8)) | 1 << 62;
                    f.extend_from_slice(&p);
                }
            }
        }
        for (u, _) in m.kept.iter().enumerate().filter(|(_, k)| **k == Kept::Zero) {
            if self.extended {
                l2[u / subs * 2 + 1] |= 1 << (32 + u % subs);
            } else if self.version >= 3 {
                l2[u] = 1;
            }
        }
        for (i, t) in l2.chunks(cluster / 8).enumerate() {
            if t.iter().all(|e| *e == 0) {
                continue;
            }
            let at = pad(&mut f, cluster);
            let t: Vec<u8> = t.iter().flat_map(|e| e.to_be_bytes()).collect();
            put(&mut f, at + cluster, &[]);
            put(&mut f, at, &t);
            put(&mut f, l1_at + i * 8, &(at as u64 | 1 << 63).to_be_bytes());
        }
        let mut h = vec![0u8; if self.version == 2 { 72 } else { 112 }];
        h[..4].copy_from_slice(b"QFI\xfb");
        h[4..8].copy_from_slice(&self.version.to_be_bytes());
        h[20..24].copy_from_slice(&self.bits.to_be_bytes());
        h[24..32].copy_from_slice(&(m.bytes.len() as u64).to_be_bytes());
        h[36..40].copy_from_slice(&(l1_len as u32).to_be_bytes());
        h[40..48].copy_from_slice(&(l1_at as u64).to_be_bytes());
        if self.version == 3 {
            let zstd = self.pack == Pack::Zstd;
            h[79] = u8::from(self.extended) << 4 | u8::from(zstd) << 3;
            h[100..104].copy_from_slice(&112u32.to_be_bytes());
            h[104] = u8::from(zstd);
        }
        put(&mut f, 0, &h);
        f
    }
}
