//! Tests of the disk readers and of the VHD made of them: images made by
//! QEMU (`tests/fixtures/disks`), random ones made by [`build`], refused
//! ones, and damaged ones.

mod build;
mod damage;
mod refused;

use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;

use super::vhd_stream::{VhdOptions, VhdPlan};
use super::*;
use build::{Kept, Model, Pack, Rng};

/// How much of a disk is read at a time to take its digest.
const STEP: u64 = 1 << 20;

/// Runs `f` on a runtime; a test that hangs fails.
fn run<T>(f: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap()
        .block_on(async { tokio::time::timeout(Duration::from_secs(120), f).await })
        .expect("the test hangs")
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/disks")
}

/// The unpacked fixture `name`.
fn fixture(name: &str) -> Bytes {
    let f = std::fs::File::open(fixtures().join(format!("{name}.gz"))).unwrap();
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(f)
        .read_to_end(&mut out)
        .unwrap();
    out.into()
}

/// The files of a disk in memory.
#[derive(Default)]
struct Files(HashMap<String, Arc<dyn ByteSource>>);

impl Files {
    /// The files `names` of the fixtures.
    fn fixtures(names: &[&str]) -> Self {
        let mut files = Self::default();
        for n in names {
            files.add(n, fixture(n));
        }
        files
    }

    fn add(&mut self, name: &str, bytes: impl Into<Bytes>) {
        self.0.insert(name.into(), Arc::new(bytes.into()));
    }
}

impl ExtentResolver for Files {
    fn open_extent<'a>(&'a self, name: &'a str) -> BoxFuture<'a, io::Result<Arc<dyn ByteSource>>> {
        let found = self.0.get(name).cloned();
        Box::pin(async { found.ok_or_else(|| io::ErrorKind::NotFound.into()) })
    }
}

/// The other files of the fixtures kept in several.
fn extents_of(name: &str) -> Files {
    Files::fixtures(match name {
        "flat.vmdk" => &["flat-flat.vmdk"],
        "split.vmdk" => &["split-s001.vmdk", "split-s002.vmdk"],
        "split-flat.vmdk" => &["split-flat-f001.vmdk"],
        _ => &[],
    })
}

async fn open_bytes(bytes: impl Into<Bytes>) -> Result<Arc<dyn DiskReader>, DiskError> {
    open(Arc::new(bytes.into()), &NoExtents).await
}

async fn open_fixture(name: &str) -> Arc<dyn DiskReader> {
    open(Arc::new(fixture(name)), &extents_of(name))
        .await
        .unwrap()
}

/// A line of `manifest.txt`.
struct Digest {
    /// Of the chunks that are not zeros only.
    chunks: bool,
    hex: String,
    size: u64,
    name: String,
}

fn manifest() -> Vec<Digest> {
    std::fs::read_to_string(fixtures().join("manifest.txt"))
        .unwrap()
        .lines()
        .map(|l| {
            let w: Vec<&str> = l.split(' ').collect();
            Digest {
                chunks: w[0] == "chunks",
                hex: w[1].into(),
                size: w[2].parse().unwrap(),
                name: w[3].into(),
            }
        })
        .collect()
}

/// The digest as `make.sh` takes it of `size` bytes that `read` gives.
async fn digest<F>(chunks: bool, size: u64, mut read: impl FnMut(u64, usize) -> F) -> String
where
    F: Future<Output = Bytes>,
{
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut at = 0;
    while at < size {
        let n = STEP.min(size - at) as usize;
        let b = read(at, n).await;
        if !chunks {
            ctx.update(&b);
        } else if b.iter().any(|x| *x != 0) {
            for (i, c) in b.chunks(65536).enumerate() {
                if c.iter().any(|x| *x != 0) {
                    ctx.update(&(at + i as u64 * 65536).to_le_bytes());
                    ctx.update(c);
                }
            }
        }
        at += n as u64;
    }
    ctx.finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Reads the disk; of a large one, what is left out is taken as zeros.
async fn read_disk(disk: &dyn DiskReader, chunks: bool, at: u64, n: usize) -> Bytes {
    if chunks {
        let run = disk.run_at(at, n as u64).await.unwrap();
        if !run.allocated && run.len == n as u64 {
            return Bytes::new();
        }
    }
    disk.read_at(at, n).await.unwrap()
}

/// All the bytes of the VHD of `disk`.
async fn vhd_of(disk: &Arc<dyn DiskReader>, scan_zeros: bool) -> Vec<u8> {
    vhd_at_once(disk, scan_zeros, 1).await
}

/// The same, reading `at_once` blocks at a time.
async fn vhd_at_once(disk: &Arc<dyn DiskReader>, scan_zeros: bool, at_once: usize) -> Vec<u8> {
    let options = VhdOptions {
        scan_zeros,
        uuid: *b"a test's own VHD",
        at_once,
    };
    let plan = VhdPlan::new(&**disk, options, &|_| {}).await.unwrap();
    let len = plan.vhd_length();
    let mut stream = plan.stream(disk.clone());
    let mut out = Vec::new();
    while let Some(chunk) = stream.next_chunk().await {
        out.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(out.len() as u64, len);
    crate::disk_image::check_vhd(&mut out.as_slice(), len).unwrap();
    out
}

/// A reader of dynamic VHDs written for the tests, after the specification.
struct Vhd<'a> {
    file: &'a [u8],
    size: u64,
    table: usize,
}

impl<'a> Vhd<'a> {
    fn new(file: &'a [u8]) -> Self {
        let header = be64(file, 16) as usize;
        assert_eq!(&file[header..header + 8], b"cxsparse");
        assert_eq!(be32(file, header + 32), 2 << 20);
        Self {
            file,
            size: be64(file, 48),
            table: be64(file, header + 16) as usize,
        }
    }

    fn blocks(&self) -> Vec<bool> {
        (0..self.size.div_ceil(2 << 20) as usize)
            .map(|b| be32(self.file, self.table + b * 4) != u32::MAX)
            .collect()
    }

    fn read(&self, at: u64, n: usize) -> Bytes {
        let mut out = vec![0; n];
        let mut done = 0;
        while done < n {
            let at = at + done as u64;
            let (block, skip) = ((at >> 21) as usize, at as usize & ((2 << 20) - 1));
            let len = (n - done).min((2 << 20) - skip);
            let entry = be32(self.file, self.table + block * 4);
            if entry != u32::MAX {
                let start = entry as usize * 512;
                assert_eq!(self.file[start..start + 512], [0xff; 512]);
                out[done..done + len]
                    .copy_from_slice(&self.file[start + 512 + skip..start + 512 + skip + len]);
            }
            done += len;
        }
        out.into()
    }
}

#[test]
fn every_fixture_reads_as_qemu_reads_it() {
    let all = manifest();
    assert_eq!(all.len(), 24);
    run(async {
        for d in all {
            let disk = open_fixture(&d.name).await;
            assert_eq!(disk.virtual_size(), d.size, "{}", d.name);
            let kind = d.name.rsplit('.').next().unwrap();
            assert_eq!(disk.format().name().to_lowercase(), kind);
            let got = digest(d.chunks, d.size, |at, n| read_disk(&*disk, d.chunks, at, n)).await;
            assert_eq!(got, d.hex, "{}", d.name);
        }
    });
}

#[test]
fn the_vhd_of_every_fixture_holds_its_disk() {
    run(async {
        for d in manifest() {
            let disk = open_fixture(&d.name).await;
            let sparse = vhd_of(&disk, false).await;
            let scanned = vhd_of(&disk, true).await;
            for file in [&sparse, &scanned] {
                let vhd = Vhd::new(file);
                assert_eq!(vhd.size, crate::disk_image::round_up_mib(d.size));
                let sent = vhd.blocks();
                let got = digest(d.chunks, d.size, |at, n| {
                    let skip = d.chunks && !sent[(at >> 21) as usize];
                    std::future::ready(if skip { Bytes::new() } else { vhd.read(at, n) })
                })
                .await;
                assert_eq!(got, d.hex, "{}", d.name);
            }
            assert!(scanned.len() <= sparse.len());
            assert!(vhd_at_once(&disk, true, 5).await == scanned, "{}", d.name);
            // Nearly all of the large disks is left out.
            if d.chunks {
                assert!((sparse.len() as u64) < d.size / 100, "{}", d.name);
            }
        }
    });
}

/// Opens a random disk and compares it with its model, through its runs and
/// reads of random ranges, and its VHD.
async fn check_model(m: &Model, disk: Arc<dyn DiskReader>, rng: &mut Rng, what: &str) {
    let size = m.bytes.len() as u64;
    assert_eq!(disk.virtual_size(), size, "{what}");
    let stored = |at: u64| m.kept[at as usize / m.unit] == Kept::Data;
    let mut at = 0;
    while at < size {
        let run = disk.run_at(at, 1 + rng.below(size - at)).await.unwrap();
        assert!(run.len > 0 && at + run.len <= size, "{what}");
        for u in (at / m.unit as u64)..=((at + run.len - 1) / m.unit as u64) {
            assert_eq!(run.allocated, stored(u * m.unit as u64), "{what} at {at}");
        }
        at += run.len;
    }
    for _ in 0..40 {
        let at = rng.below(size);
        let longest = if rng.below(2) == 0 { 4096 } else { size };
        let n = rng.below((size - at).min(longest) + 1);
        let got = disk.read_at(at, n as usize).await.unwrap();
        assert!(
            got == m.bytes[at as usize..(at + n) as usize],
            "{what} at {at}+{n}"
        );
    }
    assert!(matches!(
        disk.read_at(size - 1, 2).await,
        Err(DiskError::OutOfRange)
    ));
    assert!(disk.read_at(u64::MAX, 2).await.is_err());
    assert!(disk.run_at(size, 1).await.is_err());

    for scan in [false, true] {
        let file = vhd_of(&disk, scan).await;
        let vhd = Vhd::new(&file);
        assert!(vhd.read(0, size as usize) == m.bytes, "{what}");
        let rest = vhd.read(size, (vhd.size - size) as usize);
        assert!(rest.iter().all(|b| *b == 0));
        for (b, sent) in vhd.blocks().into_iter().enumerate() {
            let range = (b << 21)..((b + 1) << 21).min(size as usize);
            let expected = if scan {
                m.bytes[range].iter().any(|x| *x != 0)
            } else {
                range
                    .step_by(m.unit.min(2 << 20))
                    .any(|at| stored(at as u64))
            };
            assert_eq!(sent, expected, "{what}: block {b}");
        }
    }
}

#[test]
fn random_vmdks_read_back() {
    run(async {
        let mut rng = Rng(1);
        for i in 0..40 {
            let grain = rng.pick(&[4096, 65536, 65536, 131072]);
            let size = (1 + rng.below(5 << 11)) as usize * 512;
            let m = Model::random(&mut rng, size, grain);
            let stream = rng.below(2) == 0;
            let v = build::Vmdk {
                stream,
                at_end: stream && rng.below(4) > 0,
                table_entries: rng.pick(&[512, 512, 128, 3]),
                descriptor: build::PLAIN_DESCRIPTOR,
            };
            let file = v.write(&m, &mut rng);
            let disk = open_bytes(file).await.unwrap();
            check_model(&m, disk, &mut rng, &format!("vmdk {i} {v:?}")).await;
        }
    });
}

#[test]
fn random_vhdxs_read_back() {
    run(async {
        let mut rng = Rng(2);
        for i in 0..12 {
            let sector = rng.pick(&[512, 4096]);
            let size = (1 + rng.below((9 << 20) / 4096)) as usize * 4096;
            let block = rng.pick(&[1 << 20, 1 << 20, 2 << 20, 4 << 20]);
            let m = Model::random(&mut rng, size, block);
            let v = build::Vhdx::of(&m, sector, &mut rng);
            let disk = open_bytes(v.write()).await.unwrap();
            check_model(&m, disk, &mut rng, &format!("vhdx {i}")).await;
        }
    });
}

#[test]
fn random_qcow2s_read_back() {
    run(async {
        let mut rng = Rng(3);
        for i in 0..60 {
            let extended = i % 4 == 0;
            let bits = if extended {
                rng.pick(&[14, 16, 17])
            } else {
                rng.pick(&[9, 12, 16, 16, 18, 21])
            };
            let limit = if bits < 12 { 1 << 11 } else { 5 << 11 };
            let size = (1 + rng.below(limit)) as usize * 512;
            let unit = if extended {
                (1 << bits) / 32
            } else {
                1 << bits
            };
            let m = Model::random(&mut rng, size, unit);
            let version = if extended { 3 } else { rng.pick(&[2, 3]) };
            let pack = match version {
                _ if extended => Pack::None,
                2 => rng.pick(&[Pack::None, Pack::Deflate]),
                _ => rng.pick(&[Pack::None, Pack::Deflate, Pack::Zstd]),
            };
            let q = build::Qcow2 {
                version,
                bits,
                extended,
                pack,
            };
            let disk = open_bytes(q.write(&m, &mut rng)).await.unwrap();
            check_model(&m, disk, &mut rng, &format!("qcow2 {i} {q:?}")).await;
        }
    });
}

#[test]
fn a_vmdk_of_many_extents() {
    run(async {
        let mut rng = Rng(4);
        let part = 3 << 20;
        let m = Model::random(&mut rng, 5 * part, 65536);
        let of = |i: usize| Model {
            bytes: m.bytes[i * part..(i + 1) * part].to_vec(),
            unit: m.unit,
            kept: m.kept[i * part / m.unit..(i + 1) * part / m.unit].to_vec(),
        };
        let v = build::Vmdk {
            stream: false,
            at_end: false,
            table_entries: 512,
            descriptor: "",
        };
        let mut files = Files::default();
        files.add("d-s001.vmdk", v.write(&of(0), &mut rng));
        files.add("d-s002.vmdk", v.write(&of(1), &mut rng));
        // Two flat extents of one file, the second first.
        let flat = [&m.bytes[4 * part..], &m.bytes[2 * part..3 * part]].concat();
        files.add("d com espaço-f003.vmdk", flat);
        let sectors = part / 512;
        // The third part of the model is flat, the fourth a hole.
        let mut m = m;
        m.bytes[3 * part..4 * part].fill(0);
        for (i, k) in m.kept.iter_mut().enumerate() {
            match i * m.unit / part {
                2 | 4 => *k = Kept::Data,
                3 => *k = Kept::Hole,
                _ => {}
            }
        }
        let text = format!(
            "# Disk DescriptorFile\r\nversion=1\r\nparentCID=FFFFFFFF\r\n\
             createType=\"twoGbMaxExtentSparse\"\r\n\r\n\
             RW {sectors} SPARSE \"d-s001.vmdk\"\r\n\
             rw {sectors} sparse \"d-s002.vmdk\"\r\n\
             RDONLY {sectors} FLAT \"d com espaço-f003.vmdk\" {sectors}\r\n\
             RW {sectors} ZERO\r\n\
             RW {sectors} FLAT \"d com espaço-f003.vmdk\" 0\r\n"
        );
        let disk = open(Arc::new(Bytes::from(text)), &files).await.unwrap();
        check_model(&m, disk, &mut rng, "extents").await;
    });
}

#[test]
fn a_vmfs_disk_and_its_flat_extent_alone() {
    run(async {
        let mut rng = Rng(5);
        let mut m = Model::random(&mut rng, (5 << 20) + 512, 65536);
        m.kept.fill(Kept::Data);
        // On VMFS the file may be longer than the disk.
        let mut flat = m.bytes.clone();
        let alone = open_raw(Arc::new(Bytes::from(flat.clone()))).unwrap();
        check_model(&m, alone, &mut rng, "flat").await;
        flat.resize(6 << 20, 0x55);
        let mut files = Files::default();
        files.add("web-flat.vmdk", flat);
        let text = format!(
            "# Disk DescriptorFile\nversion=1\nencoding=\"UTF-8\"\nCID=fffffffe\n\
             parentCID=ffffffff\ncreateType=\"vmfs\"\n\n# Extent description\n\
             RW {} VMFS \"web-flat.vmdk\"\n\n# The Disk Data Base\n#DDB\n\n\
             ddb.adapterType = \"lsilogic\"\nddb.thinProvisioned = \"1\"\n",
            m.bytes.len() / 512
        );
        let disk = open(Arc::new(Bytes::from(text)), &files).await.unwrap();
        assert_eq!(disk.format(), DiskFormat::Vmdk);
        check_model(&m, disk, &mut rng, "vmfs").await;
    });
}

#[test]
fn a_vhdx_past_its_first_sector_bitmaps() {
    run(async {
        // A chunk is 4 GiB with sectors of 512 bytes, 32 GiB with 4096.
        for (sector, chunk) in [(512, 4u64 << 30), (4096, 32 << 30)] {
            let block = 1 << 20;
            let mut v = build::Vhdx::new(2 * chunk + (3 << 20), block, sector);
            let per_chunk = chunk / block;
            let marked: Vec<u64> = vec![0, per_chunk - 1, per_chunk, 2 * per_chunk + 2];
            for b in &marked {
                v.blocks.push((*b, Some(vec![*b as u8 | 1; 4096])));
            }
            let disk = open_bytes(v.write()).await.unwrap();
            let mut found = Vec::new();
            let mut at = 0;
            while at < v.size {
                let run = disk.run_at(at, v.size - at).await.unwrap();
                if run.allocated {
                    found.extend((at..at + run.len).step_by(1 << 20).map(|a| a / block));
                }
                at += run.len;
            }
            assert_eq!(found, marked);
            for b in marked {
                let got = disk.read_at(b * block, 4097).await.unwrap();
                assert_eq!(got[..4096], vec![b as u8 | 1; 4096]);
                assert_eq!(got[4096], 0);
            }
        }
    });
}

#[test]
fn the_newer_vhdx_header_counts() {
    run(async {
        let ok = |v: build::Vhdx| async move { open_bytes(v.write()).await };
        let new = || build::Vhdx::new(1 << 20, 1 << 20, 512);
        // A log named with no entry of it is empty.
        let mut v = new();
        v.log = (9, false);
        ok(v).await.unwrap();
        // The older header names a log; the newer, first or second, does not.
        for sequence in [[7, 8], [8, 7]] {
            let mut v = new();
            v.sequence = sequence;
            ok(v.clone()).await.unwrap();
            v.log = (9, true);
            assert!(matches!(
                ok(v).await,
                Err(DiskError::Unsupported(UnsupportedDisk::VhdxNotClosed))
            ));
        }
        // One header damaged: the other counts.
        let mut file = new().write();
        file[(64 << 10) + 100] ^= 1;
        open_bytes(file.clone()).await.unwrap();
        // The same header twice is taken, as Disk2vhd writes it.
        file.copy_within((128 << 10)..(132 << 10), 64 << 10);
        open_bytes(file.clone()).await.unwrap();
        file[(64 << 10) + 100] ^= 1;
        file[(128 << 10) + 100] ^= 1;
        assert!(matches!(open_bytes(file).await, Err(DiskError::Corrupt(_))));
        // The first region table damaged: the second counts.
        let mut file = new().write();
        file[(192 << 10) + 100] ^= 1;
        open_bytes(file.clone()).await.unwrap();
        file[(256 << 10) + 100] ^= 1;
        assert!(matches!(open_bytes(file).await, Err(DiskError::Corrupt(_))));
    });
}

#[test]
fn a_stream_without_its_descriptor_or_footer() {
    run(async {
        let mut rng = Rng(6);
        let m = Model::random(&mut rng, 3 << 20, 65536);
        let v = build::Vmdk {
            stream: true,
            at_end: true,
            table_entries: 512,
            descriptor: "",
        };
        let file = v.write(&m, &mut rng);
        let disk = open_bytes(file.clone()).await.unwrap();
        check_model(&m, disk, &mut rng, "no descriptor").await;
        let e = open_bytes(file[..file.len() - 512].to_vec()).await;
        assert!(e.err().unwrap().to_string().contains("cut short"));
    });
}

/// A disk of `size` bytes with no data.
struct Nothing(u64);

impl DiskReader for Nothing {
    fn format(&self) -> DiskFormat {
        DiskFormat::Raw
    }
    fn virtual_size(&self) -> u64 {
        self.0
    }
    fn read_at<'a>(&'a self, _: u64, len: usize) -> BoxFuture<'a, Result<Bytes, DiskError>> {
        Box::pin(async move { Ok(vec![0; len].into()) })
    }
    fn run_at<'a>(&'a self, offset: u64, max: u64) -> BoxFuture<'a, Result<Run, DiskError>> {
        let last = offset + max == self.0;
        Box::pin(async move {
            Ok(Run {
                len: max,
                allocated: last,
            })
        })
    }
}

#[test]
fn the_limits_of_a_vhd() {
    run(async {
        let plan = async |size| VhdPlan::new(&Nothing(size), VhdOptions::default(), &|_| {}).await;
        let max = vhd_stream::MAX_VHD_SIZE;
        let p = plan(max).await.unwrap();
        assert_eq!(p.virtual_size(), max);
        // The last GiB.
        assert_eq!(p.data_size(), 1 << 30);
        assert!(matches!(
            plan(max + 512).await,
            Err(DiskError::TooLargeForVhd(_))
        ));
        assert!(matches!(plan(0).await, Err(DiskError::Empty)));
        assert_eq!(plan(512).await.unwrap().virtual_size(), 1 << 20);
        assert_eq!(plan((1 << 20) + 512).await.unwrap().virtual_size(), 2 << 20);
    });
}

#[test]
fn a_vhd_as_an_async_reader() {
    use tokio::io::AsyncRead;
    async fn read_all(mut s: vhd_stream::VhdStream, step: usize) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = vec![0; step];
        loop {
            let mut b = tokio::io::ReadBuf::new(&mut buf);
            std::future::poll_fn(|cx| Pin::new(&mut s).poll_read(cx, &mut b)).await?;
            if b.filled().is_empty() {
                return Ok(out);
            }
            out.extend_from_slice(b.filled());
        }
    }
    run(async {
        let options = VhdOptions {
            scan_zeros: false,
            uuid: *b"a test's own VHD",
            at_once: 1,
        };
        let disk = open_fixture("stream.vmdk").await;
        let told = AtomicU64::new(0);
        let plan = VhdPlan::new(&*disk, options, &|n| told.store(n, Ordering::Relaxed))
            .await
            .unwrap();
        assert_eq!(told.into_inner(), disk.virtual_size());
        let stream = plan.stream(disk.clone());
        let len = stream.vhd_length();
        let got = read_all(stream, 77_777).await.unwrap();
        assert_eq!(got.len() as u64, len);
        assert!(got == vhd_of(&disk, false).await);

        // An error of the disk is told, once, with its reason.
        let mut file = fixture("stream.vmdk").to_vec();
        let grain = file.windows(2).skip(65536).position(|w| w == [0x78, 0xda]);
        let grain = grain.or_else(|| file.windows(2).skip(65536).position(|w| w == [0x78, 0x9c]));
        file[grain.unwrap() + 65536 + 20..][..64].fill(0xff);
        let disk = open_bytes(file).await.unwrap();
        let plan = VhdPlan::new(&*disk, options, &|_| {}).await.unwrap();
        let e = read_all(plan.clone().stream(disk.clone()), 1 << 20).await;
        let e = e.unwrap_err();
        assert!(e.to_string().contains("damaged"), "{e}");
        assert!(e.get_ref().unwrap().is::<DiskError>());
        let mut s = plan.stream(disk);
        let mut errors = 0;
        while let Some(c) = s.next_chunk().await {
            errors += u32::from(c.is_err());
        }
        assert_eq!(errors, 1);
    });
}

#[test]
fn files_windows_and_folders() {
    let dir = std::env::temp_dir().join(format!("xen-disk-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    run(async {
        // In the middle of a file, as in an OVA.
        let image = fixture("zstd.qcow2");
        let mut archive = vec![0x11; 1000];
        archive.extend_from_slice(&image);
        archive.extend_from_slice(&[0x22; 1000]);
        std::fs::write(dir.join("a.ova"), &archive).unwrap();
        let file = || std::fs::File::open(dir.join("a.ova")).unwrap();
        let window = FileSource::window(file(), 1000, image.len() as u64).unwrap();
        assert_eq!(ByteSource::len(&window), image.len() as u64);
        assert!(window.read_at(image.len() as u64 - 1, 2).await.is_err());
        let last = window.read_at(image.len() as u64 - 2, 2).await.unwrap();
        assert_eq!(last, image[image.len() - 2..]);
        let disk = open(Arc::new(window), &NoExtents).await.unwrap();
        let want = open_fixture("zstd.qcow2").await;
        let size = want.virtual_size() as usize;
        assert!(disk.read_at(0, size).await.unwrap() == want.read_at(0, size).await.unwrap());
        assert!(FileSource::window(file(), 1000, archive.len() as u64).is_err());
        assert!(FileSource::window(file(), u64::MAX, 2).is_err());

        // A disk in several files, next to its descriptor.
        std::fs::write(dir.join("flat.vmdk"), fixture("flat.vmdk")).unwrap();
        let e = open_file(&dir.join("flat.vmdk")).await.err().unwrap();
        assert!(matches!(&e, DiskError::MissingExtent(n) if n == "flat-flat.vmdk"));
        assert!(e.to_string().contains("flat-flat.vmdk is missing"));
        std::fs::write(dir.join("flat-flat.vmdk"), fixture("flat-flat.vmdk")).unwrap();
        let disk = open_file(&dir.join("flat.vmdk")).await.unwrap();
        assert_eq!(disk.virtual_size(), 262_656);
        assert!(matches!(open_file(&dir).await, Err(DiskError::Io(_))));
    });
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_caches_are_bounded() {
    let c = map::Cache::new(100);
    for i in 0..50 {
        c.put(0, i, vec![0; 30].into());
        // The first stays while it is used.
        assert!(c.get(0, 0).is_some());
        assert!(c.bytes() <= 100);
    }
    assert!(c.get(0, 1).is_none());
    c.put(1, 0, vec![0; 500].into());
    assert_eq!(c.bytes(), 500);
    c.put(1, 0, vec![0; 20].into());
    assert_eq!(c.bytes(), 20);
}

/// Many blocks are read at the same time, never more than asked for, and the
/// VHD is the same.
#[test]
fn blocks_are_read_ahead() {
    struct Slow {
        reading: AtomicU64,
        most: AtomicU64,
    }
    impl DiskReader for Slow {
        fn virtual_size(&self) -> u64 {
            40 << 20
        }
        fn format(&self) -> DiskFormat {
            DiskFormat::Raw
        }
        fn run_at<'a>(&'a self, _: u64, max: u64) -> BoxFuture<'a, Result<Run, DiskError>> {
            Box::pin(async move {
                Ok(Run {
                    len: max,
                    allocated: true,
                })
            })
        }
        fn read_at<'a>(
            &'a self,
            offset: u64,
            len: usize,
        ) -> BoxFuture<'a, Result<Bytes, DiskError>> {
            Box::pin(async move {
                let now = self.reading.fetch_add(1, Ordering::SeqCst) + 1;
                self.most.fetch_max(now, Ordering::SeqCst);
                // The first blocks answer last.
                let late = 20 - (offset >> 21).min(19);
                tokio::time::sleep(Duration::from_millis(late)).await;
                self.reading.fetch_sub(1, Ordering::SeqCst);
                // Every third block is zeros.
                let block = offset >> 21;
                let byte = if block.is_multiple_of(3) {
                    0
                } else {
                    block as u8
                };
                Ok(Bytes::from(vec![byte; len]))
            })
        }
    }
    run(async {
        let slow = Arc::new(Slow {
            reading: AtomicU64::new(0),
            most: AtomicU64::new(0),
        });
        let disk: Arc<dyn DiskReader> = slow.clone();
        let one = vhd_at_once(&disk, true, 1).await;
        assert_eq!(slow.most.swap(0, Ordering::SeqCst), 1);
        assert!(vhd_at_once(&disk, true, 4).await == one);
        assert_eq!(slow.most.load(Ordering::SeqCst), 4);
        assert_eq!(slow.reading.load(Ordering::SeqCst), 0);
    });
}
