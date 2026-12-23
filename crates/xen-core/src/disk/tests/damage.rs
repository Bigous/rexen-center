//! Damaged images: an error, or a disk that reads; never a panic, a read of
//! a size the image chose, or a wait without end.

use std::sync::atomic::AtomicUsize;
use std::time::Instant;

use super::build::{Pack, VHDX_BAT, VHDX_METADATA, seal};
use super::*;

/// The longest read a reader makes by itself: a compressed grain of the
/// largest size. None of the fixtures needs more than its cluster.
const LONGEST: usize = (32 << 20) + 12;

/// An image with some bytes changed or its end cut off.
struct Damaged {
    bytes: Bytes,
    len: u64,
    changes: Vec<(u64, u8)>,
    longest: Arc<AtomicUsize>,
}

impl ByteSource for Damaged {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at<'a>(&'a self, offset: u64, len: usize) -> BoxFuture<'a, io::Result<Bytes>> {
        self.longest.fetch_max(len, Ordering::Relaxed);
        // The readers are to ask only for what is there.
        assert!(offset + len as u64 <= self.len, "a read past the end");
        let mut b = self.bytes.slice(offset as usize..offset as usize + len);
        if self
            .changes
            .iter()
            .any(|(at, _)| (offset..offset + len as u64).contains(at))
        {
            let mut v = b.to_vec();
            for (at, x) in &self.changes {
                if (offset..offset + len as u64).contains(at) {
                    v[(at - offset) as usize] = *x;
                }
            }
            b = v.into();
        }
        Box::pin(std::future::ready(Ok(b)))
    }
}

/// Goes through the runs of a disk and reads some of it.
async fn exercise(disk: &dyn DiskReader, rng: &mut Rng) -> Result<(), DiskError> {
    let size = disk.virtual_size();
    assert!(size > 0 && size.is_multiple_of(512));
    let mut at = 0;
    let mut steps = 0;
    while at < size && steps < 2000 {
        let run = disk.run_at(at, size - at).await?;
        assert!(run.len > 0 && run.len <= size - at);
        if run.allocated && steps < 8 {
            let inside = at + rng.below(run.len);
            let n = (at + run.len - inside).min(70_000);
            let got = disk.read_at(inside, n as usize).await?;
            assert_eq!(got.len() as u64, n);
        }
        at += run.len;
        steps += 1;
    }
    Ok(())
}

/// The fixtures: of a disk in several files, its descriptor.
fn images() -> Vec<(String, Bytes)> {
    manifest()
        .into_iter()
        .map(|d| {
            let bytes = fixture(&d.name);
            (d.name, bytes)
        })
        .collect()
}

#[test]
fn changed_bytes() {
    // Of each fixture, so many copies or as many as there is time for.
    const COPIES: usize = 500;
    const TIME: Duration = Duration::from_millis(500);
    let (mut done, mut refused) = (0, 0);
    run(async {
        let mut rng = Rng(8);
        for (name, bytes) in images() {
            let files = extents_of(&name);
            // Where there is something to change: all of it but zeros.
            let used: Vec<u64> = (0..(bytes.len() as u64).div_ceil(512))
                .filter(|s| {
                    let at = *s as usize * 512;
                    bytes[at..(at + 512).min(bytes.len())]
                        .iter()
                        .any(|b| *b != 0)
                })
                .collect();
            let start = Instant::now();
            for i in 0..COPIES {
                if i >= 10 && start.elapsed() > TIME {
                    break;
                }
                let longest = Arc::new(AtomicUsize::new(0));
                let source = Damaged {
                    len: bytes.len() as u64,
                    bytes: bytes.clone(),
                    changes: changes(&bytes, &used, &mut rng),
                    longest: longest.clone(),
                };
                let got = match open(Arc::new(source), &files).await {
                    Ok(disk) => exercise(&*disk, &mut rng).await,
                    Err(e) => Err(e),
                };
                done += 1;
                refused += usize::from(got.is_err());
                let longest = longest.load(Ordering::Relaxed);
                assert!(longest <= LONGEST, "{name}: a read of {longest} bytes");
            }
        }
    });
    // It must have found some damage, and not only damage.
    assert!(refused > done / 20 && refused < done, "{refused} of {done}");
    println!("{done} damaged images, {refused} refused");
}

/// One to four changes, most of them where the tables are.
fn changes(bytes: &[u8], used: &[u64], rng: &mut Rng) -> Vec<(u64, u8)> {
    (0..1 + rng.below(4))
        .map(|_| {
            let sector = match rng.below(3) {
                0 => used[0],
                1 => rng.pick(&used[..used.len().min(8)]),
                _ => rng.pick(used),
            };
            let at = (sector * 512 + rng.below(512)).min(bytes.len() as u64 - 1);
            let old = bytes[at as usize];
            let new = match rng.below(3) {
                0 => old ^ (1 << rng.below(8)),
                1 => rng.pick(&[0, 1, 0x7f, 0xff]),
                _ => rng.next() as u8,
            };
            (at, new)
        })
        .collect()
}

#[test]
fn cut_short() {
    run(async {
        let mut rng = Rng(9);
        for (name, bytes) in images() {
            let whole = open_fixture(&name).await;
            let files = extents_of(&name);
            let len = bytes.len() as u64;
            let cuts = [
                0,
                1,
                4,
                71,
                72,
                103,
                104,
                511,
                512,
                1023,
                len - 1,
                len.saturating_sub(512),
                len.saturating_sub(1024),
            ];
            let cuts = cuts.into_iter().chain((0..40).map(|_| rng.below(len)));
            for cut in cuts.collect::<Vec<_>>() {
                let source = Damaged {
                    len: cut.min(len),
                    bytes: bytes.clone(),
                    changes: Vec::new(),
                    longest: Arc::default(),
                };
                let Ok(disk) = open(Arc::new(source), &files).await else {
                    continue;
                };
                // What still reads reads right.
                if disk.virtual_size() != whole.virtual_size() {
                    // Only a descriptor can lose a line whole.
                    assert!(len < 1024, "{name} cut at {cut}");
                    continue;
                }
                let mut at = 0;
                while at < disk.virtual_size() {
                    let left = disk.virtual_size() - at;
                    let Ok(run) = disk.run_at(at, left.min(1 << 30)).await else {
                        break;
                    };
                    if run.allocated {
                        let n = run.len.min(100_000) as usize;
                        if let Ok(got) = disk.read_at(at, n).await {
                            assert!(
                                got == whole.read_at(at, n).await.unwrap(),
                                "{name} cut at {cut}"
                            );
                        }
                    }
                    at += run.len;
                }
            }
        }
    });
}

async fn corrupt(file: Vec<u8>, what: &str) {
    let r = match open_bytes(file).await {
        Ok(disk) => disk.read_at(0, disk.virtual_size() as usize).await,
        Err(e) => Err(e),
    };
    match r {
        Err(DiskError::Corrupt(_)) => {}
        Err(e) => panic!("{what}: {e:?}"),
        Ok(_) => panic!("{what}: read"),
    }
}

fn all_data(size: usize, unit: usize) -> Model {
    let mut rng = Rng(10);
    let mut m = Model::random(&mut rng, size, unit);
    m.bytes.fill(5);
    m.kept.fill(Kept::Data);
    m
}

fn put_le(f: &mut [u8], at: usize, v: u64, n: usize) {
    f[at..at + n].copy_from_slice(&v.to_le_bytes()[..n]);
}

#[test]
fn bad_tables_of_a_vmdk() {
    run(async {
        let m = all_data(4 << 20, 65536);
        for stream in [false, true] {
            let v = build::Vmdk {
                stream,
                at_end: false,
                table_entries: 16,
                descriptor: build::PLAIN_DESCRIPTOR,
            };
            let file = v.write(&m, &mut Rng(1));
            let directory = le64(&file, 56) as usize * 512;
            let table = le32(&file, directory) as usize * 512;
            let grain = le32(&file, table) as usize * 512;
            open_bytes(file.clone()).await.unwrap();
            let end = file.len() as u64 / 512;
            let mut cases: Vec<(&str, usize, u64, usize)> = vec![
                ("directory past the end", 56, end, 8),
                ("directory far past the end", 56, u64::MAX / 512, 8),
                ("directory that overflows", 56, u64::MAX - 1, 8),
                ("no directory", 56, 0, 8),
                ("huge disk", 12, 1 << 50, 8),
                ("disk that overflows", 12, u64::MAX, 8),
                ("larger disk than its directory", 12, 100 << 30, 8),
                ("grain of 0", 20, 0, 8),
                ("grain of 3 sectors", 20, 3, 8),
                ("huge grain", 20, 1 << 40, 8),
                ("no table entries", 44, 0, 4),
                ("huge tables", 44, 1 << 31, 4),
                ("descriptor past the end", 28, end, 8),
                ("descriptor that overflows", 36, u64::MAX, 8),
                ("table past the end", directory, end, 4),
                ("table far past the end", directory, u32::MAX as u64, 4),
                ("grain past the end", table, end, 4),
                ("grain far past the end", table, u32::MAX as u64, 4),
            ];
            if stream {
                cases.extend([
                    ("marker of another grain", grain, 128, 8),
                    ("grain of no size", grain + 8, 0, 4),
                    ("grain of a huge size", grain + 8, u32::MAX as u64, 4),
                    ("grain cut short", grain + 8, 20, 4),
                    ("grain that is not zlib", grain + 12, 0xffff, 2),
                    ("grain with a wrong checksum", grain + 12 + 30, 0xffff, 2),
                    ("footer that is not there", 56, u64::MAX, 8),
                ]);
            }
            for (what, at, value, n) in cases {
                let mut f = file.clone();
                put_le(&mut f, at, value, n);
                corrupt(f, what).await;
            }
        }
        // A grain that unpacks to more than a grain.
        let v = build::Vmdk {
            stream: true,
            at_end: true,
            table_entries: 512,
            descriptor: build::PLAIN_DESCRIPTOR,
        };
        let mut bomb = m.clone();
        bomb.unit = 4 << 20;
        bomb.kept.truncate(1);
        let mut f = v.write(&bomb, &mut Rng(1));
        for at in [0, f.len() - 1024] {
            put_le(&mut f, at + 20, 128, 8);
        }
        corrupt(f, "bomb").await;
    });
}

#[test]
fn bad_tables_of_a_vhdx() {
    run(async {
        let m = all_data(3 << 20, 1 << 20);
        let v = build::Vhdx::of(&m, 512, &mut Rng(1));
        let file = v.write();
        open_bytes(file.clone()).await.unwrap();
        let items = VHDX_METADATA + (64 << 10);
        let end = file.len() as u64;
        for (what, at, value, n) in [
            (
                "block past the end",
                VHDX_BAT,
                end.next_multiple_of(1 << 20) | 6,
                8,
            ),
            ("block far past the end", VHDX_BAT, !0 << 20 | 6, 8),
            ("block in the header", VHDX_BAT, 6, 8),
            ("block size of 0", items, 0, 4),
            ("block size of 3 MiB", items, 3 << 20, 4),
            ("huge block", items, 1 << 31, 4),
            ("huge disk", items + 8, 1 << 62, 8),
            ("larger disk than its table", items + 8, 60 << 40, 8),
            ("wrong sector size", items + 16, 1024, 4),
            ("sector size of 0", items + 16, 0, 4),
            ("too many items", VHDX_METADATA + 10, 0xffff, 2),
            ("missing item", VHDX_METADATA + 10, 2, 2),
            ("item past the region", VHDX_METADATA + 32 + 16, 1 << 20, 4),
            (
                "item far past the region",
                VHDX_METADATA + 32 + 16,
                u32::MAX as u64,
                4,
            ),
            ("item in the table", VHDX_METADATA + 32 + 16, 0, 4),
            ("item too short", VHDX_METADATA + 32 + 20, 4, 4),
            ("no metadata", VHDX_METADATA, 0, 8),
        ] {
            let mut f = file.clone();
            put_le(&mut f, at, value, n);
            corrupt(f, what).await;
        }
        // The region table, whose checksum is made right again.
        for (what, at, value, n) in [
            ("too many regions", 8, u32::MAX as u64, 4),
            ("missing region", 8, 1, 4),
            (
                "region past the end",
                16 + 16,
                end.next_multiple_of(1 << 20),
                8,
            ),
            ("region that overflows", 16 + 16, !0 << 20, 8),
            ("region not at a MiB", 16 + 16, (2 << 20) + 512, 8),
            ("region in the header", 48 + 16, 0, 8),
            ("huge region", 48 + 24, 0xfff0_0000, 4),
            ("empty region", 48 + 24, 0, 4),
        ] {
            let mut f = file.clone();
            for t in [192 << 10, 256 << 10] {
                put_le(&mut f, t + at, value, n);
                seal(&mut f[t..t + (64 << 10)]);
            }
            corrupt(f, what).await;
        }
        // The same region twice.
        let mut f = file.clone();
        for t in [192 << 10, 256 << 10] {
            f.copy_within(t + 16..t + 32, t + 48);
            seal(&mut f[t..t + (64 << 10)]);
        }
        corrupt(f, "a region twice").await;
        // A log past the end, or huge.
        for (at, value, n, not_closed) in [(72, end, 8, false), (68, u32::MAX as u64, 4, true)] {
            let mut v = v.clone();
            v.log = (4, false);
            let mut f = v.write();
            for h in [64 << 10, 128 << 10] {
                put_le(&mut f, h + at, value, n);
                seal(&mut f[h..h + 4096]);
            }
            match open_bytes(f).await {
                Err(DiskError::Corrupt(_)) if !not_closed => {}
                Err(DiskError::Unsupported(UnsupportedDisk::VhdxNotClosed)) if not_closed => {}
                other => panic!("{:?}", other.err()),
            }
        }
    });
}

#[test]
fn bad_tables_of_a_qcow2() {
    run(async {
        let m = all_data(4 << 20, 65536);
        let put_be = |f: &mut [u8], at: usize, v: u64, n: usize| {
            f[at..at + n].copy_from_slice(&v.to_be_bytes()[8 - n..]);
        };
        let q = build::Qcow2 {
            version: 3,
            bits: 16,
            extended: false,
            pack: Pack::None,
        };
        let file = q.write(&m, &mut Rng(1));
        open_bytes(file.clone()).await.unwrap();
        let l1 = be64(&file, 40) as usize;
        let l2 = (be64(&file, l1) & 0xff_ffff_ffff_fe00) as usize;
        let end = file.len() as u64;
        for (what, at, value, n) in [
            ("cluster size of 1", 20, 0, 4),
            ("cluster size that overflows", 20, 64, 4),
            ("huge disk", 24, 1 << 62, 8),
            ("larger disk than its table", 24, 1 << 40, 8),
            ("L1 table past the end", 40, end, 8),
            ("L1 table far past the end", 40, !0xffff, 8),
            ("L1 table not at a cluster", 40, l1 as u64 + 512, 8),
            ("huge L1 table", 36, u32::MAX as u64, 4),
            ("no L1 table", 36, 0, 4),
            ("header too short", 100, 96, 4),
            ("huge header", 100, u32::MAX as u64 - 7, 4),
            ("compression without its bit", 104, 1, 1),
            ("L2 table past the end", l1, end, 8),
            ("L2 table not at a cluster", l1, l2 as u64 + 512, 8),
            ("cluster past the end", l2, end, 8),
            ("cluster far past the end", l2, 0xff_ffff_ffff_0000, 8),
            ("cluster not at a cluster", l2, 0x10200, 8),
            ("compressed cluster past the end", l2, 1 << 62 | end, 8),
            ("compressed cluster far past", l2, (1 << 63) - 1, 8),
            (
                "compressed cluster of nothing",
                l2,
                1 << 62 | (l1 as u64 + 512),
                8,
            ),
        ] {
            let mut f = file.clone();
            put_be(&mut f, at, value, n);
            corrupt(f, what).await;
        }

        // zstd clusters: damaged, and of a window over the limit.
        for (what, bytes) in [
            ("no frame", [0u8; 16].to_vec()),
            (
                "huge window",
                vec![0x28, 0xb5, 0x2f, 0xfd, 0, 0xff, 1, 0, 0],
            ),
            (
                "huge content",
                [&[0x28, 0xb5, 0x2f, 0xfd, 0xe0][..], &[0xff; 11]].concat(),
            ),
        ] {
            let mut f = file.clone();
            f[79] = 8;
            f[104] = 1;
            let at = f.len();
            f.extend_from_slice(&bytes);
            put_be(&mut f, l2, 1 << 62 | at as u64, 8);
            corrupt(f, what).await;
        }

        // Extended entries that contradict themselves.
        let mut m = m;
        m.unit = 2048;
        m.kept = vec![Kept::Data; (4 << 20) / 2048];
        let q = build::Qcow2 {
            extended: true,
            ..q
        };
        let file = q.write(&m, &mut Rng(1));
        let l1 = be64(&file, 40) as usize;
        let l2 = (be64(&file, l1) & 0xff_ffff_ffff_fe00) as usize;
        for (what, at, value) in [
            ("stored and zero", l2 + 8, u64::MAX),
            ("stored nowhere", l2, 0),
        ] {
            let mut f = file.clone();
            put_be(&mut f, at, value, 8);
            corrupt(f, what).await;
        }
    });
}
