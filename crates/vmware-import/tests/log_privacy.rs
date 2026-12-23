//! Neither the password nor a session cookie is ever in a log, an error or a
//! `Debug` output, even at TRACE level with every dependency's logging on.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::{connect_with, esxi_file, quick};
use vmware_import::Client;
use vmware_import::mock::{FileFailure, MockInventory, MockVsphere, PASSWORD, USERNAME};

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_secret_is_logged() {
    const WRONG: &str = "mistyped-password";
    let captured = Captured::default();
    let writer = captured.clone();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("trace"))
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .init();

    let server = MockVsphere::start(MockInventory::vcenter_lab()).await;
    let mut shown = String::new();
    for (password, trust) in [(PASSWORD, None), (WRONG, Some(server.fingerprint()))] {
        let e = Client::connect(&server.address(), USERNAME, password.into(), trust)
            .await
            .unwrap_err();
        shown.push_str(&format!("{e} {e:?}\n"));
    }
    let client = connect_with(&server, quick()).await;
    let inventory = client.inventory().await.unwrap();
    let location = inventory.vms[0].disks[0].location.clone().unwrap();
    let disk = client.open_disk(&location).await.unwrap();
    server.fail_file("-flat.vmdk", FileFailure::DropAfter(100), 2);
    disk.read_at(0, 200_000).await.unwrap();
    let stream = disk.stream(0, 10);
    shown.push_str(&format!("{client:?} {disk:?} {stream:?} {inventory:?}\n"));
    server.fail_file("-flat.vmdk", FileFailure::DropAfter(0), 1000);
    let e = disk.read_at(0, 200_000).await.unwrap_err();
    shown.push_str(&format!("{e} {e:?}\n"));
    let e = client.open_file(&esxi_file("nothing")).await.unwrap_err();
    shown.push_str(&format!("{e} {e:?}\n"));
    server.expire_sessions();
    let e = client.inventory().await.unwrap_err();
    shown.push_str(&format!("{e} {e:?}\n"));
    let second = connect_with(&server, quick()).await;
    second.logout().await.unwrap();
    // A logout by drop, and one that fails.
    drop(connect_with(&server, quick()).await);
    assert!(server.wait_logged_out().await);
    let last = connect_with(&server, quick()).await;
    server.stop();
    let e = last.logout().await.unwrap_err();
    shown.push_str(&format!("{e} {e:?}\n"));
    drop((last, client, disk, stream));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let log = String::from_utf8_lossy(&captured.0.lock().unwrap()).into_owned();
    // The capture works, down to the dependencies.
    assert!(log.contains("vSphere call"), "{log:.2000}");
    assert!(log.contains("TRACE") && log.contains("hyper"));
    let mut secrets = server.session_cookies();
    assert!(secrets.len() >= 5);
    secrets.extend([PASSWORD, WRONG, "password&quot;", "vmware_soap_session"].map(str::to_owned));
    for secret in &secrets {
        for (what, text) in [("log", &log), ("output", &shown)] {
            let found = text.lines().find(|l| l.contains(secret.as_str()));
            assert!(found.is_none(), "{secret} in the {what}: {found:?}");
        }
    }
}
