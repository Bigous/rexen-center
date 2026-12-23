//! Connecting, certificates, logins and logouts.

mod common;

use std::time::Duration;

use common::{connect_with, esxi_file, quick, started};
use vmware_import::mock::{MockInventory, MockVsphere, PASSWORD, USERNAME};
use vmware_import::{ApiType, Client, ConnectOptions, Error, Fingerprint};

#[tokio::test]
async fn an_unknown_certificate_is_asked_about_first() {
    let server = MockVsphere::start(MockInventory::esxi()).await;
    for trust in [None, Some(Fingerprint([7; 32]))] {
        let e = Client::connect(&server.address(), USERNAME, PASSWORD.into(), trust)
            .await
            .unwrap_err();
        let Error::UntrustedCertificate { host, fingerprint } = e else {
            panic!("{e:?}");
        };
        assert_eq!(host, server.address());
        assert_eq!(fingerprint, server.fingerprint());
    }
    // Nothing was sent.
    assert!(server.calls().is_empty());
    let client = connect_with(&server, quick()).await;
    assert_eq!(client.about().api_type, ApiType::Esxi);
    assert_eq!(client.about().version, "8.0.2");
    assert_eq!(server.sessions(), 1);
    client.logout().await.unwrap();
    client.logout().await.unwrap();
    assert_eq!(server.sessions(), 0);
    assert_eq!(server.call_count("Logout"), 1);
    assert!(matches!(
        client.inventory().await,
        Err(Error::SessionExpired)
    ));
    // The API version of the server is asked for once known.
    let actions: Vec<_> = server
        .calls()
        .into_iter()
        .filter_map(|c| c.soap_action)
        .collect();
    assert_eq!(
        actions,
        ["urn:vim25/6.5", "urn:vim25/6.5", "urn:vim25/8.0.2.0"]
    );
}

#[tokio::test]
async fn wrong_logins() {
    let server = MockVsphere::start(MockInventory::vcenter()).await;
    for (user, password) in [(USERNAME, "wrong"), ("nobody", PASSWORD), ("", "")] {
        let e = Client::connect(
            &server.address(),
            user,
            password.into(),
            Some(server.fingerprint()),
        )
        .await
        .unwrap_err();
        assert!(matches!(e, Error::WrongLogin), "{e:?}");
    }
    assert_eq!(server.sessions(), 0);
}

#[tokio::test]
async fn dropping_the_last_handle_logs_out() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    let file = client.open_file(&esxi_file("web/web.vmdk")).await.unwrap();
    let clone = client.clone();
    drop(client);
    drop(clone);
    // The file still needs the session.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(server.sessions(), 1);
    assert!(!file.read_at(0, 10).await.unwrap().is_empty());
    drop(file);
    assert!(server.wait_logged_out().await);
    assert_eq!(server.call_count("Logout"), 1);
}

#[tokio::test]
async fn failures_and_panics_log_out() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    server.fault("RetrievePropertiesEx", "SystemError");
    let work = async move { client.inventory().await.map(drop) };
    let e = work.await.unwrap_err();
    assert!(matches!(e, Error::Fault { ref kind, .. } if kind == "SystemError"));
    assert!(server.wait_logged_out().await);
    server.clear_failures();

    let client = connect_with(&server, quick()).await;
    let task = tokio::spawn(async move {
        let _client = client;
        std::future::pending::<()>().await;
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(server.sessions(), 1);
    task.abort();
    assert!(server.wait_logged_out().await);
}

#[tokio::test]
async fn a_failed_logout_is_tried_again_on_drop() {
    let (server, client) = started(MockInventory::esxi()).await;
    server.fault("Logout", "SystemError");
    assert!(client.logout().await.is_err());
    server.clear_failures();
    drop(client);
    assert!(server.wait_logged_out().await);
}

#[tokio::test]
async fn an_abandoned_or_lost_login_logs_out() {
    let server = MockVsphere::start(MockInventory::esxi()).await;
    // The caller gives up at some point of the login.
    for ms in 0..30 {
        let attempt = connect_with(&server, quick());
        let _ = tokio::time::timeout(Duration::from_millis(ms), attempt).await;
    }
    // Those still on their way get in, and then out.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(server.call_count("Login") > 0);
    assert!(server.wait_logged_out().await);
    // The answer to the login makes no sense, but there is a session.
    server.answer("Login", 200, "<garbage>");
    let e = Client::connect(
        &server.address(),
        USERNAME,
        PASSWORD.into(),
        Some(server.fingerprint()),
    )
    .await
    .unwrap_err();
    assert!(matches!(e, Error::Protocol(_)), "{e:?}");
    assert!(server.wait_logged_out().await);
}

#[tokio::test]
async fn expired_sessions_are_told_apart() {
    let (server, client) = started(MockInventory::esxi_lab()).await;
    let file = client
        .open_file(&esxi_file("web/web-flat.vmdk"))
        .await
        .unwrap();
    server.expire_sessions();
    assert!(matches!(
        client.inventory().await,
        Err(Error::SessionExpired)
    ));
    assert!(matches!(
        file.read_at(0, 512).await,
        Err(Error::SessionExpired)
    ));
    assert!(matches!(
        client.open_disk(&esxi_file("web/web.vmdk")).await,
        Err(Error::SessionExpired)
    ));
    // Nothing is left to log out of.
    client.logout().await.unwrap();
    server.fault("CreateContainerView", "NoPermission");
    let client = connect_with(&server, quick()).await;
    let e = client.inventory().await.unwrap_err();
    assert!(
        matches!(e, Error::NoPermission { privilege: Some(ref p) } if p == "System.View"),
        "{e:?}"
    );
}

#[tokio::test]
async fn the_session_is_kept_alive() {
    let server = MockVsphere::start(MockInventory::esxi()).await;
    let options = ConnectOptions {
        keep_alive: Duration::from_millis(20),
        ..quick()
    };
    let client = connect_with(&server, options).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(server.call_count("CurrentTime") >= 2);
    client.logout().await.unwrap();
    // One may have been on its way.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let count = server.call_count("CurrentTime");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.call_count("CurrentTime"), count);
}

#[tokio::test]
async fn servers_that_are_not_vsphere() {
    let connect = async |server: &MockVsphere| {
        Client::connect(
            &server.address(),
            USERNAME,
            PASSWORD.into(),
            Some(server.fingerprint()),
        )
        .await
        .unwrap_err()
    };
    let server = MockVsphere::start(MockInventory::esxi()).await;
    let answers: [(u16, Vec<u8>); 8] = [
        (404, b"not here".to_vec()),
        (302, vec![]),
        (200, b"<html><body>Welcome</body></html>".to_vec()),
        (200, b"{\"error\": 1}".to_vec()),
        (200, vec![]),
        (200, vec![0xff, 0xfe, 0]),
        (500, b"<h1>oops".to_vec()),
        // Far more than is read.
        (200, vec![b' '; 40 * 1024 * 1024]),
    ];
    for (status, body) in answers {
        server.answer("RetrieveServiceContent", status, body);
        let e = connect(&server).await;
        assert!(matches!(e, Error::NotVsphere(_)), "{status}: {e:?}");
    }
    // The password was never sent.
    assert_eq!(server.call_count("Login"), 0);

    let mut old = MockInventory::esxi();
    old.version = "6.0".into();
    let server = MockVsphere::start(old).await;
    let e = connect(&server).await;
    assert!(matches!(e, Error::UnsupportedVersion { ref version } if version == "6.0"));

    let address = server.address();
    drop(server);
    let e = Client::connect(&address, USERNAME, PASSWORD.into(), None)
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Transport(_)), "{e:?}");
    let e = Client::connect("http://vc", USERNAME, PASSWORD.into(), None).await;
    assert!(matches!(e, Err(Error::InvalidAddress(_))));
}
