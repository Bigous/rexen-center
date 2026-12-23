//! Every kind of disk that is refused, with its own reason.

use super::build::{MIB, Pack, VHDX_BAT, VHDX_METADATA, put, seal};
use super::*;

async fn refusal(bytes: impl Into<Bytes>) -> UnsupportedDisk {
    match open_bytes(bytes).await {
        Err(DiskError::Unsupported(u)) => u,
        Err(e) => panic!("{e:?}"),
        Ok(_) => panic!("opened"),
    }
}

fn descriptor(kind: &str, more: &str) -> String {
    format!("# Disk DescriptorFile\nversion=1\nparentCID=ffffffff\ncreateType=\"{kind}\"\n{more}\n")
}

/// A sound image of each format, small.
fn model() -> (Model, Rng) {
    let mut rng = Rng(7);
    (Model::random(&mut rng, 1 << 20, 65536), rng)
}

fn qcow2(version: u32) -> Vec<u8> {
    let (m, mut rng) = model();
    let q = build::Qcow2 {
        version,
        bits: 16,
        extended: false,
        pack: Pack::None,
    };
    q.write(&m, &mut rng)
}

#[test]
fn vmdks() {
    run(async {
        use UnsupportedDisk::*;
        assert_eq!(refusal(fixture("parent.vmdk")).await, VmdkParent);
        let (m, mut rng) = model();
        let v = build::Vmdk {
            stream: false,
            at_end: false,
            table_entries: 512,
            descriptor: "",
        };
        assert_eq!(refusal(v.write(&m, &mut rng)).await, VmdkPart);
        // QEMU's extents have an empty descriptor.
        assert_eq!(refusal(fixture("split-s001.vmdk")).await, VmdkPart);

        let extent = |kind: &str| format!("RW 2048 {kind} \"a-000001.vmdk\"");
        for (kind, line, want) in [
            ("vmfs", "RW 1 VMFS \"a\"\nparentCID=12345678", VmdkParent),
            (
                "vmfs",
                "RW 1 VMFS \"a\"\nparentFileNameHint=\"b.vmdk\"",
                VmdkParent,
            ),
            ("seSparse", &extent("SESPARSE"), VmdkSeSparse),
            ("seSparse", "parentCID=12345678", VmdkSeSparse),
            ("custom", &extent("SESPARSE"), VmdkSeSparse),
            ("vmfsSparse", &extent("VMFSSPARSE"), VmdkVmfsSparse),
            ("custom", &extent("VMFSSPARSE"), VmdkVmfsSparse),
            ("vmfsRawDeviceMap", &extent("VMFSRDM"), VmdkDevice),
            (
                "fullDevice",
                "RW 1 FLAT \"\\\\.\\PhysicalDrive0\" 0",
                VmdkDevice,
            ),
            ("custom", &extent("VMFSRAW"), VmdkDevice),
            ("custom", &extent("NEW"), VmdkExtentType("NEW".into())),
            (
                "custom",
                "NOACCESS 12 ZERO",
                VmdkExtentType("NOACCESS".into()),
            ),
            (
                "monolithicSparse",
                "encryption.keySafe = \"vmware:key/list\"",
                VmdkEncrypted,
            ),
            ("vmfs", "ddb.iofilters = \"vmwarevmcrypt\"", VmdkEncrypted),
        ] {
            assert_eq!(refusal(descriptor(kind, line)).await, want, "{kind} {line}");
        }

        // The extents by themselves.
        assert_eq!(
            refusal([&b"COWD\x01\0\0\0"[..], &[0; 2040]].concat()).await,
            VmdkVmfsSparse
        );
        let se = [&0xcafe_babe_u64.to_le_bytes()[..], &[0; 504]].concat();
        assert_eq!(refusal(se.clone()).await, VmdkSeSparse);
        let mut files = Files::default();
        files.add("a", se);
        let text = descriptor("custom", "RW 1 SPARSE \"a\"");
        let e = open(Arc::new(Bytes::from(text)), &files).await;
        assert!(matches!(e, Err(DiskError::Unsupported(VmdkSeSparse))));

        let v = build::Vmdk {
            descriptor: build::PLAIN_DESCRIPTOR,
            ..v
        };
        let file = v.write(&m, &mut rng);
        let mut f = file.clone();
        f[4] = 4;
        assert_eq!(refusal(f).await, VmdkVersion(4));
        let mut f = file.clone();
        f[77] = 2;
        assert_eq!(refusal(f).await, VmdkCompression(2));
        let mut f = file;
        f[75] = b'\n';
        let e = open_bytes(f).await.err().unwrap();
        assert!(e.to_string().contains("text mode"), "{e}");
    });
}

#[test]
fn vmdk_extents_that_are_not_there() {
    run(async {
        let missing = descriptor("twoGbMaxExtentFlat", "RW 1 FLAT \"a-f001.vmdk\" 0");
        let e = open_bytes(missing.clone()).await.err().unwrap();
        assert!(matches!(&e, DiskError::MissingExtent(n) if n == "a-f001.vmdk"));
        for name in [
            "../a.vmdk",
            "/etc/passwd",
            "b\\a.vmdk",
            "..",
            ".",
            "",
            "a\u{7}",
        ] {
            let text = missing.replace("a-f001.vmdk", name);
            let e = open_bytes(text).await.err().unwrap();
            assert!(matches!(e, DiskError::BadExtentName(_)), "{name}: {e:?}");
        }
        // An extent shorter than its line says, or of no size.
        let mut files = Files::default();
        files.add("a-f001.vmdk", vec![0; 512]);
        open(Arc::new(Bytes::from(missing.clone())), &files)
            .await
            .unwrap();
        for (from, to) in [("RW 1", "RW 2"), ("\" 0", "\" 1"), ("RW 1", "RW 0")] {
            let text = missing.replace(from, to);
            let e = open(Arc::new(Bytes::from(text)), &files).await;
            assert!(matches!(e, Err(DiskError::Corrupt(_))));
        }
    });
}

#[test]
fn vhdxs() {
    run(async {
        use UnsupportedDisk::*;
        let new = build::Vhdx::new(2 << 20, 1 << 20, 512);
        let mut v = new.clone();
        v.log = (3, true);
        let u = refusal(v.write()).await;
        assert_eq!(u, VhdxNotClosed);
        assert!(u.to_string().contains("was not closed cleanly"));
        let mut v = new.clone();
        v.parameters = 2;
        assert_eq!(refusal(v.write()).await, VhdxDifferencing);
        let mut v = new.clone();
        v.size += 100;
        assert_eq!(refusal(v.write()).await, SizeNotSectors((2 << 20) + 100));

        let mut f = new.write();
        for at in [64 << 10, 128 << 10] {
            f[at + 66] = 2;
            seal(&mut f[at..at + 4096]);
        }
        assert_eq!(refusal(f).await, VhdxVersion(2));
        // A third region and a fourth metadata item, unknown and required.
        for required in [true, false] {
            let mut f = new.write();
            for at in [192 << 10, 256 << 10] {
                f[at + 8] = 3;
                f[at + 80..at + 96].fill(0xab);
                f[at + 80 + 28] = u8::from(required);
                seal(&mut f[at..at + (64 << 10)]);
            }
            let mut g = new.write();
            g[VHDX_METADATA + 10] = 4;
            g[VHDX_METADATA + 128..VHDX_METADATA + 144].fill(0xab);
            g[VHDX_METADATA + 128 + 24] = u8::from(required) << 2;
            for f in [f, g] {
                if required {
                    let id = "abababab-abab-abab-abab-abababababab".into();
                    assert_eq!(refusal(f).await, VhdxRequiredItem(id));
                } else {
                    open_bytes(f).await.unwrap();
                }
            }
        }
        // A block of a differencing disk, and one of no kind.
        for state in [7, 4] {
            let mut f = new.write();
            f[VHDX_BAT] = state;
            let disk = open_bytes(f).await.unwrap();
            assert!(matches!(
                disk.read_at(0, 512).await,
                Err(DiskError::Corrupt(_))
            ));
            disk.read_at(MIB as u64, 512).await.unwrap();
        }
    });
}

#[test]
fn qcow2s() {
    run(async {
        use UnsupportedDisk::*;
        for (name, want) in [
            ("backing.qcow2", Qcow2Backing),
            ("aes.qcow2", Qcow2Encrypted),
            ("luks.qcow2", Qcow2Encrypted),
            ("external.qcow2", Qcow2ExternalData),
            ("v1.qcow", Qcow2Version(1)),
        ] {
            assert_eq!(refusal(fixture(name)).await, want, "{name}");
        }
        let with = |patches: &[(usize, u8)]| {
            let mut f = qcow2(3);
            patches.iter().for_each(|(at, b)| f[*at] = *b);
            f
        };
        assert_eq!(refusal(with(&[(7, 4)])).await, Qcow2Version(4));
        assert_eq!(refusal(with(&[(23, 22)])).await, Qcow2ClusterSize(22));
        assert_eq!(refusal(with(&[(79, 2)])).await, Qcow2MarkedCorrupt);
        assert_eq!(
            refusal(with(&[(79, 8), (104, 2)])).await,
            Qcow2Compression(2)
        );
        assert_eq!(
            refusal(with(&[(31, 100)])).await,
            SizeNotSectors((1 << 20) + 100)
        );
        // The dirty bit is of no matter to a reader.
        open_bytes(with(&[(79, 1)])).await.unwrap();

        // An unknown feature, by its number or by the name the image gives.
        let mut f = with(&[(72, 1)]);
        let Qcow2Feature(name) = refusal(f.clone()).await else {
            panic!()
        };
        assert_eq!(name, "incompatible feature 56");
        let mut table = vec![0; 8 + 96];
        table[..4].copy_from_slice(&0x6803_f857u32.to_be_bytes());
        table[7] = 96;
        table[8 + 1] = 3;
        table[8 + 48 + 1] = 56;
        table[8 + 50..8 + 58].copy_from_slice(b"time box");
        put(&mut f, 112, &table);
        assert_eq!(refusal(f).await, Qcow2Feature("time box".into()));
    });
}

#[test]
fn other_files() {
    run(async {
        for b in [&b""[..], b"x", b"conectix", &[0; 4096], b"version=1\n"] {
            let e = open_bytes(b.to_vec()).await.err().unwrap();
            // The last starts as a descriptor would.
            assert_eq!(
                matches!(e, DiskError::UnknownFormat),
                !b.starts_with(b"version")
            );
        }
        for magic in [&b"KDMV"[..], b"vhdxfile", b"QFI\xfb"] {
            assert!(matches!(
                open_bytes(magic.to_vec()).await,
                Err(DiskError::Corrupt(_))
            ));
        }
        assert!(matches!(
            open_raw(Arc::new(Bytes::from_static(b"abc"))),
            Err(DiskError::Unsupported(UnsupportedDisk::SizeNotSectors(3)))
        ));
        assert!(matches!(
            open_raw(Arc::new(Bytes::new())),
            Err(DiskError::Empty)
        ));
    });
}

#[test]
fn every_reason_has_its_own_text() {
    use UnsupportedDisk::*;
    let all = [
        SizeNotSectors(1),
        VmdkSeSparse,
        VmdkVmfsSparse,
        VmdkParent,
        VmdkPart,
        VmdkDevice,
        VmdkEncrypted,
        VmdkVersion(9),
        VmdkCompression(9),
        VmdkExtentType("X".into()),
        VhdxDifferencing,
        VhdxNotClosed,
        VhdxVersion(9),
        VhdxRequiredItem("x".into()),
        Qcow2Backing,
        Qcow2Encrypted,
        Qcow2ExternalData,
        Qcow2Version(9),
        Qcow2Compression(9),
        Qcow2ClusterSize(22),
        Qcow2MarkedCorrupt,
        Qcow2Feature("x".into()),
    ];
    let texts: std::collections::HashSet<String> = all.iter().map(ToString::to_string).collect();
    assert_eq!(texts.len(), all.len());
}
