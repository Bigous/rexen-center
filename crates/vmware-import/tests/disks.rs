//! Reading datastore files and disks.

mod common;

use std::time::Duration;

use common::{connect_with, esxi_file, quick, started};
use vmware_import::mock::{FileFailure, MockInventory, MockVm, MockVsphere, pattern};
use vmware_import::{ConnectOptions, DiskProblem, Error};

const FLAT: &str = "web/web-flat.vmdk";
const MIB: usize = 1024 * 1024;

fn flat() -> Vec<u8> {
    pattern(MIB, 1)
}

#[tokio::test]
async fn ranges() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    let file = client.open_file(&esxi_file(FLAT)).await.unwrap();
    assert_eq!(file.len(), MIB as u64);
    let all = flat();
    for (offset, len) in [(0, 1), (511, 513), (70_000, 200_000), (MIB - 1, 1)] {
        assert_eq!(
            file.read_at(offset as u64, len).await.unwrap(),
            all[offset..offset + len]
        );
        let last = server.calls().pop().unwrap();
        assert_eq!(last.range, Some((offset as u64, (offset + len - 1) as u64)));
    }
    // Past the end: what there is.
    assert_eq!(
        file.read_at(MIB as u64 - 5, 100).await.unwrap(),
        all[MIB - 5..]
    );
    let calls = server.calls().len();
    assert!(file.read_at(MIB as u64, 1).await.unwrap().is_empty());
    assert!(file.read_at(u64::MAX, usize::MAX).await.unwrap().is_empty());
    assert!(file.read_at(0, 0).await.unwrap().is_empty());
    assert_eq!(server.calls().len(), calls);
    // Side by side.
    let (a, b) = tokio::join!(file.read_at(0, 300_000), file.read_at(300_000, 300_000));
    assert_eq!(a.unwrap(), all[..300_000]);
    assert_eq!(b.unwrap(), all[300_000..600_000]);
    assert_eq!(server.changing_calls(), []);
}

#[tokio::test]
async fn a_stream_is_one_request() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    let file = client.open_file(&esxi_file(FLAT)).await.unwrap();
    let calls = server.calls().len();
    let mut stream = file.stream(100, u64::MAX);
    let mut got = Vec::new();
    while let Some(piece) = stream.next().await.unwrap() {
        assert!(!piece.is_empty());
        got.extend_from_slice(&piece);
        assert_eq!(stream.offset(), 100 + got.len() as u64);
    }
    assert_eq!(stream.remaining(), 0);
    assert_eq!(got, flat()[100..]);
    assert_eq!(server.calls().len(), calls + 1);
}

#[tokio::test]
async fn dropped_connections_are_resumed() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    let file = client.open_file(&esxi_file(FLAT)).await.unwrap();
    // More drops than the retry limit, but each time some data comes.
    server.fail_file(FLAT, FileFailure::DropAfter(100_000), 9);
    let before = server.calls().len();
    assert_eq!(file.read_at(0, MIB).await.unwrap(), flat());
    let starts: Vec<u64> = server.calls()[before..]
        .iter()
        .filter_map(|c| c.range.map(|r| r.0))
        .collect();
    assert_eq!(starts.len(), 10);
    assert!(starts.windows(2).all(|w| w[0] < w[1]), "{starts:?}");
    // Temporary server errors, also while opening.
    server.fail_file(FLAT, FileFailure::Status(503), 3);
    let file = client.open_file(&esxi_file(FLAT)).await.unwrap();
    server.fail_file(FLAT, FileFailure::Status(500), 3);
    assert_eq!(file.read_at(5, 5).await.unwrap(), flat()[5..10]);
}

#[tokio::test]
async fn retries_are_bounded() {
    let server = MockVsphere::start(MockInventory::esxi_lab()).await;
    let options = ConnectOptions {
        retries: 2,
        stall_timeout: Duration::from_millis(100),
        ..quick()
    };
    let client = connect_with(&server, options).await;
    let file = client.open_file(&esxi_file(FLAT)).await.unwrap();
    for failure in [FileFailure::DropAfter(10), FileFailure::StallAfter(10)] {
        server.fail_file(FLAT, failure, 1000);
        let before = server.calls().len();
        let e = file.read_at(0, MIB).await.unwrap_err();
        assert!(
            matches!(
                e,
                Error::Interrupted {
                    offset: 30,
                    attempts: 3,
                    ..
                }
            ),
            "{e:?}"
        );
        assert_eq!(server.calls().len(), before + 3);
        server.clear_failures();
    }
    server.fail_file(FLAT, FileFailure::Status(500), 1000);
    let e = file.read_at(0, 10).await.unwrap_err();
    assert!(matches!(e, Error::Http { status: 500, .. }), "{e:?}");
    server.clear_failures();
    // A stall that ends.
    server.fail_file(FLAT, FileFailure::StallAfter(70_000), 1);
    assert_eq!(file.read_at(0, MIB).await.unwrap(), flat());
    server.stop();
    let e = file.read_at(0, 10).await.unwrap_err();
    assert!(matches!(e, Error::Interrupted { .. }), "{e:?}");
}

#[tokio::test]
async fn servers_without_ranges_are_detected() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    let file = client.open_file(&esxi_file(FLAT)).await.unwrap();
    server.set_ignore_ranges(true);
    for (offset, len) in [(0, 10), (10, 10)] {
        let e = file.read_at(offset, len).await.unwrap_err();
        assert!(matches!(e, Error::RangeIgnored { .. }), "{e:?}");
    }
    // The whole file is what was asked for.
    assert_eq!(file.read_at(0, MIB).await.unwrap(), flat());
    // Without HEAD, the size comes from a range.
    server.set_no_head(true);
    let e = client.open_file(&esxi_file(FLAT)).await.unwrap_err();
    assert!(matches!(e, Error::RangeIgnored { .. }), "{e:?}");
    server.set_ignore_ranges(false);
    let file = client.open_file(&esxi_file(FLAT)).await.unwrap();
    assert_eq!(file.len(), MIB as u64);
    server.change(|i| i.put_file(&esxi_file("empty"), Vec::new()));
    assert!(
        client
            .open_file(&esxi_file("empty"))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn files_that_fail() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    let e = client.open_file(&esxi_file("no/such")).await.unwrap_err();
    assert!(
        matches!(e, Error::FileNotFound { ref file } if file == "[datastore1] no/such"),
        "{e:?}"
    );
    server.fail_file(FLAT, FileFailure::Status(403), 1);
    let e = client.open_file(&esxi_file(FLAT)).await.unwrap_err();
    assert!(matches!(e, Error::NoPermission { privilege: None }));
    let e = client.open_file(&esxi_file("../x")).await.unwrap_err();
    assert!(matches!(e, Error::BadDatastorePath(_)));
    let file = client.open_file(&esxi_file(FLAT)).await.unwrap();
    server.change(|i| i.put_file(&esxi_file(FLAT), vec![1; 4096]));
    for offset in [0, 100_000] {
        let e = file.read_at(offset, 10).await.unwrap_err();
        assert!(matches!(e, Error::FileChanged { .. }), "{e:?}");
    }
}

#[tokio::test]
async fn disks() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    let disk = client.open_disk(&esxi_file("web/web.vmdk")).await.unwrap();
    assert_eq!(disk.len(), MIB as u64);
    assert_eq!(disk.descriptor().create_type, "vmfs");
    assert_eq!(disk.read_at(0, MIB).await.unwrap(), flat());
    assert_eq!(disk.read_at(1000, 24).await.unwrap(), flat()[1000..1024]);

    // Several extents, one of them zeros and one inside a larger file.
    let descriptor = "# Disk DescriptorFile\nCID=1\nparentCID=ffffffff\n\
                      createType=\"twoGbMaxExtentFlat\"\n\
                      RW 100 FLAT \"a.bin\" 3\nRW 300 ZERO\nRW 8 FLAT \"b.bin\" 0\n";
    let (a, b) = (pattern(60_000, 5), pattern(4096, 6));
    server.change(|i| {
        i.put_file(&esxi_file("multi/multi.vmdk"), descriptor);
        i.put_file(&esxi_file("multi/a.bin"), a.clone());
        i.put_file(&esxi_file("multi/b.bin"), b.clone());
    });
    let mut content = a[1536..1536 + 51_200].to_vec();
    content.resize(content.len() + 300 * 512, 0);
    content.extend_from_slice(&b);
    let disk = client
        .open_disk(&esxi_file("multi/multi.vmdk"))
        .await
        .unwrap();
    assert_eq!(disk.len(), content.len() as u64);
    assert_eq!(disk.read_at(0, usize::MAX).await.unwrap(), content);
    assert_eq!(
        disk.read_at(51_000, 160_000).await.unwrap(),
        content[51_000..content.len().min(211_000)]
    );
    let mut stream = disk.stream(51_190, 20);
    let mut got = Vec::new();
    while let Some(piece) = stream.next().await.unwrap() {
        got.extend_from_slice(&piece);
    }
    assert_eq!(got, content[51_190..51_210]);
}

#[tokio::test]
async fn disks_that_cannot_be_read() {
    let mut lab = MockInventory::esxi_lab();
    let mut short = MockVm::linux("short");
    short.disks[0].content = pattern(1024, 0).into();
    lab.add_vm(short);
    lab.put_file(&esxi_file("short/short-flat.vmdk"), vec![0; 512]);
    lab.put_file(&esxi_file("big.vmdk"), vec![b'#'; MIB]);
    lab.put_file(&esxi_file("text.vmdk"), "hello");
    let (_server, client) = started(lab).await;
    let problem = async |path: &str| match client.open_disk(&esxi_file(path)).await {
        Err(Error::UnsupportedDisk { problem, .. }) => problem,
        other => panic!("{path}: {other:?}"),
    };
    let kind = |k: &str| DiskProblem::ExtentKind(k.into());
    assert_eq!(
        problem("bad-linked-clone/bad-linked-clone.vmdk").await,
        DiskProblem::HasParent
    );
    assert_eq!(
        problem("bad-encrypted/bad-encrypted.vmdk").await,
        DiskProblem::Encrypted
    );
    assert_eq!(
        problem("bad-sesparse/bad-sesparse.vmdk").await,
        kind("SESPARSE")
    );
    assert_eq!(
        problem("bad-sparse/bad-sparse.vmdk").await,
        kind("VMFSSPARSE")
    );
    assert_eq!(problem("bad-rdm/bad-rdm.vmdk").await, kind("VMFSRDM"));
    assert_eq!(
        problem("short/short.vmdk").await,
        DiskProblem::ExtentTooShort("short-flat.vmdk".into())
    );
    assert_eq!(problem("big.vmdk").await, DiskProblem::NotADescriptor);
    assert_eq!(problem("text.vmdk").await, DiskProblem::NotADescriptor);
}
