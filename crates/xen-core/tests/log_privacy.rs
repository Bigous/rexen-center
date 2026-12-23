//! Logs never contain passwords or session references, even at TRACE level
//! with every dependency's logging on (reqwest, hyper, rustls…).

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::{first, harness, wait_until};
use vmware_import::mock::{MockInventory, MockVsphere};
use xapi::Ref;
use xapi_mock::MockServer;
use xen_core::{Command, Notification, VmAction, vmware_run};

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
async fn logs_never_contain_passwords_or_session_refs() {
    let captured = Captured::default();
    let writer = captured.clone();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("trace"))
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .init();

    let server = MockServer::start(true).await;
    let mut h = harness();
    h.connect(&server, xapi_mock::PASSWORD);
    match h.next_notification().await {
        Notification::CertificatePrompt(p) => p.accept(),
        other => panic!("unexpected {other:?}"),
    }
    let state = h.wait_conn("connected", |c| c.status.is_connected()).await;
    let conn = first(&state).id;
    h.backend.send(Command::Vm {
        connection: conn,
        vm: Ref::new("OpaqueRef:vm-db"),
        action: VmAction::Start,
    });
    wait_until("task done", || server.call_count("task.destroy") == 1).await;
    // A console session: its tunnel carries the session reference in a
    // cookie, which must not reach the log either.
    let (console, link) = xen_core::console::pair();
    h.backend.send(Command::OpenConsole {
        connection: conn,
        target: xen_core::ConsoleTarget::Vm(Ref::new("OpaqueRef:vm-db")),
        link,
    });
    wait_until("console session in scancode mode", || {
        console.status() == xen_core::ConsoleStatus::Connected { scancodes: true }
    })
    .await;
    console.send_ctrl_alt_del();
    wait_until("keys", || {
        server.console("OpaqueRef:vm-db").scancodes().len() == 6
    })
    .await;
    // Clipboard text both ways and a painted screen: the console's
    // statistics are logged, and hold none of it.
    console.send(xen_vnc::Input::CutText("clipboard-to-the-guest".into()));
    server
        .console("OpaqueRef:vm-db")
        .cut_text("clipboard-from-the-guest");
    server
        .console("OpaqueRef:vm-db")
        .fill(xen_vnc::Rect::new(0, 0, 32, 32), [201, 202, 203]);
    wait_until("clipboard and pixels", || {
        server.console("OpaqueRef:vm-db").cut_texts().len() == 1
            && console.screen().lock().framebuffer.pixel(5, 5) == Some([201, 202, 203, 255])
            && console
                .take_events()
                .iter()
                .any(|e| matches!(e, xen_core::console::ConsoleEvent::CutText(_)))
    })
    .await;
    let stats = console.stats();
    assert!(stats.updates >= 2 && stats.bytes > 0 && stats.requests >= 2);
    drop(console);
    wait_until("console closed", || {
        server.console("OpaqueRef:vm-db").active_sessions() == 0
    })
    .await;
    // Performance data: the RRD requests carry the session reference in
    // their query string.
    let (perf, link) = xen_core::performance::pair();
    h.backend.send(Command::OpenPerformance {
        connection: conn,
        target: xen_core::PerfTarget::Vm(Ref::new("OpaqueRef:vm-db")),
        link,
    });
    wait_until("performance updates", || perf.data().updates >= 2).await;
    drop(perf);
    // An operation run as another user (role elevation).
    h.backend.send(Command::RunElevated {
        connection: conn,
        request: xen_core::ActionRequest::Vm {
            vm: Ref::new("OpaqueRef:vm-web"),
            action: VmAction::Pause,
        },
        username: "vm-power-admin-user".into(),
        password: "vm-power-admin-password".into(),
        request_id: 1,
    });
    match h.next_notification().await {
        Notification::Elevation {
            outcome: xen_core::ElevationOutcome::Authorized { .. },
            ..
        } => {}
        other => panic!("unexpected {other:?}"),
    }
    wait_until("elevated task done", || {
        server.call_count("task.destroy") == 2
    })
    .await;
    // A backup: the exports carry the session reference in their query
    // string.
    let to = std::env::temp_dir().join(format!("rexen-log-privacy-{}", std::process::id()));
    std::fs::create_dir_all(&to).unwrap();
    h.backend.send(Command::Action {
        connection: conn,
        request: xen_core::ActionRequest::RunBackup(Box::new(xen_core::backup::Job {
            name: "nightly".into(),
            server: server.address(),
            vms: vec!["0b0b0b0b-0000-4000-8000-000000000002".into()],
            mode: xen_core::backup::Mode::Incremental,
            destination: to.display().to_string(),
            ..Default::default()
        })),
    });
    let state = h
        .wait_for("backup ended", |s| {
            s.operations
                .iter()
                .any(|o| matches!(o.kind, xen_core::OperationKind::Backup(_)) && !o.is_running())
        })
        .await;
    let backup = state
        .operations
        .iter()
        .find(|o| matches!(o.kind, xen_core::OperationKind::Backup(_)))
        .unwrap();
    assert!(
        matches!(backup.status, xen_core::OperationStatus::Succeeded),
        "{:?}",
        backup.status
    );
    std::fs::remove_dir_all(&to).unwrap();
    // An import from VMware: its password goes in a SOAP call, its session
    // cookie in every request.
    let vsphere = MockVsphere::start(MockInventory::esxi_lab()).await;
    let (handle, link) = vmware_run::pair();
    h.backend.send(Command::ConnectVmware {
        target: vmware_run::SourceTarget::Login {
            address: vsphere.address(),
            username: vmware_import::mock::USERNAME.into(),
            password: vmware_import::mock::PASSWORD.into(),
            trust: Some(vsphere.fingerprint()),
        },
        link,
    });
    wait_until("the VMs of VMware", || {
        matches!(handle.state(), vmware_run::SourceState::Ready(_))
    })
    .await;
    let vmware_run::SourceState::Ready(source) = handle.state() else {
        unreachable!()
    };
    let web = source.inventory().vms.iter().find(|v| v.name == "web");
    let web = web.unwrap().clone();
    let request = vmware_run::VmwareImport {
        vms: vec![vmware_run::VmSpec {
            moref: web.moref.clone(),
            srs: vec![(web.disks[0].key, Ref::new("OpaqueRef:sr-nfs"))],
            boot: vmware_run::boot_mode_of(&web),
            template: None,
        }],
        source,
        networks: Vec::new(),
        keep_macs: true,
        affinity: None,
        start: false,
        at_once: 1,
        control: vmware_run::Control::new([web.name.clone()]),
    };
    h.backend.send(Command::Action {
        connection: conn,
        request: xen_core::ActionRequest::ImportVmware(Box::new(request)),
    });
    let is_import = |o: &xen_core::Operation| {
        matches!(o.kind, xen_core::OperationKind::ImportVmware { .. }) && !o.is_running()
    };
    let state = h
        .wait_for("import ended", |s| {
            s.operations.iter().any(|o| is_import(o))
        })
        .await;
    let import = state.operations.iter().find(|o| is_import(o)).unwrap();
    assert!(
        matches!(import.status, xen_core::OperationStatus::Succeeded),
        "{:?}",
        import.status
    );
    // Re-login after a forgotten session and after a restart.
    server.invalidate_sessions();
    wait_until("re-login", || {
        server.call_count("session.login_with_password") == 2
    })
    .await;
    h.wait_conn("connected", |c| c.status.is_connected()).await;
    server.restart().await;
    wait_until("re-login", || {
        server.call_count("session.login_with_password") == 3
    })
    .await;
    h.wait_conn("connected", |c| c.status.is_connected()).await;
    let backend = h.backend;
    tokio::task::spawn_blocking(move || {
        backend.shutdown_blocking(std::time::Duration::from_secs(5));
    })
    .await
    .unwrap();

    let log = String::from_utf8_lossy(&captured.0.lock().unwrap()).into_owned();
    assert!(log.contains("connected"), "nothing captured");
    assert!(log.contains("xapi call"), "call tracing not captured");
    assert!(log.contains("console"), "console tracing not captured");
    assert!(
        log.contains("console statistics") && log.contains("updates_per_second"),
        "console statistics not captured"
    );
    for text in ["clipboard-to-the-guest", "clipboard-from-the-guest"] {
        assert!(!log.contains(text), "clipboard text in the log");
    }
    assert!(
        log.contains("rrd request"),
        "performance tracing not captured"
    );
    assert!(log.len() > 10_000, "too little captured: {}", log.len());
    assert!(!log.contains(xapi_mock::PASSWORD), "password in the log");
    assert!(
        !log.contains("vm-power-admin-password"),
        "elevated password in the log"
    );
    assert!(
        !log.contains(vmware_import::mock::PASSWORD),
        "vSphere password in the log"
    );
    let cookies = vsphere.session_cookies();
    assert!(!cookies.is_empty());
    for cookie in cookies {
        assert!(!log.contains(&cookie), "vSphere session in the log");
    }
    let leaks: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("mock-session-"))
        .take(5)
        .collect();
    assert!(leaks.is_empty(), "session ref in the log: {leaks:#?}");
}
