//! Server updates against the mock (backend only, no UI): what is pending,
//! installing, and the rolling pool update — its order, the coordinator's
//! restart, HA, VMs that cannot move, failures, Cancel, Resume and Discard.

mod common;

use std::time::Duration;

use common::{first, memory_store, wait_until};
use serde_json::{Value, json};
use xapi::{Host, Ref, Vm};
use xapi_mock::MockServer;
use xen_core::host_updates::{
    self as rules, Finding, Halt, HostStatus, INSTALL_TIME, PLAN_KEY, Plan, UpdateMode, UpdateSpec,
    errors,
};
use xen_core::rbac::{self, RbacCheck};
use xen_core::{
    ActionRequest, Command, ConnectionId, Notification, Operation, OperationFailure, OperationKind,
    OperationStatus, Precheck, PrecheckResult, VmAction,
};

const POOL: &str = "OpaqueRef:pool-0001";
const H1: &str = "OpaqueRef:host-0001";
const H2: &str = "OpaqueRef:host-0002";
const H3: &str = "OpaqueRef:host-0003";
const WEB: &str = "OpaqueRef:vm-web";
const DB: &str = "OpaqueRef:vm-db";
const NFS: &str = "OpaqueRef:sr-nfs";

const KERNEL: (&str, &str, &str) = ("kernel", "4.19.19", "8.0.44.1.xcpng8.3");
const XAPI: (&str, &str, &str) = ("xapi-core", "25.6.0", "1.9.xcpng8.3");

fn host(r: &str) -> Ref<Host> {
    Ref::new(r)
}

fn vm(r: &str) -> Ref<Vm> {
    Ref::new(r)
}

/// The lab pool with its second server out of maintenance mode and a third
/// one, every server with updates pending.
async fn lab() -> MockServer {
    lab_of(true).await
}

/// The same with two servers only (the third has no storage, so it cannot
/// take part in HA).
async fn lab_of(third: bool) -> MockServer {
    let mut records = xapi_mock::fixture_records();
    let h2 = &mut records["host"][H2];
    h2["enabled"] = json!(true);
    h2["other_config"]
        .as_object_mut()
        .unwrap()
        .remove("MAINTENANCE_MODE");
    let mut h3 = records["host"][H2].clone();
    h3["uuid"] = json!("1c0e3b3c-0000-4000-8000-000000000003");
    h3["name_label"] = json!("xcp-host-03");
    h3["hostname"] = json!("xcp-host-03");
    h3["metrics"] = json!("OpaqueRef:host-metrics-03");
    h3["resident_VMs"] = json!([]);
    h3["PIFs"] = json!([]);
    h3["PBDs"] = json!([]);
    if third {
        records["host"][H3] = h3;
        records["host_metrics"]["OpaqueRef:host-metrics-03"] =
            records["host_metrics"]["OpaqueRef:host-metrics-02"].clone();
    }
    let server = MockServer::start_with_records(false, records).await;
    for h in [H1, H2, H3] {
        server.set_pending_updates(h, &[KERNEL, XAPI]);
    }
    server
}

fn options() -> xen_core::BackendOptions {
    xen_core::BackendOptions {
        updates_busy_retry: Duration::from_millis(20),
        ..common::fast_options(memory_store().0)
    }
}

async fn connect_as(
    h: &common::Harness,
    server: &MockServer,
    user: &str,
    password: &str,
) -> ConnectionId {
    h.backend.send(Command::Connect {
        server: server.address(),
        username: user.into(),
        password: Some(password.into()),
        remember_password: false,
    });
    let state = h
        .wait_conn("connected", |c| c.status.is_connected() && c.rbac.is_some())
        .await;
    first(&state).id
}

async fn connect(h: &common::Harness, server: &MockServer) -> ConnectionId {
    connect_as(h, server, xapi_mock::USERNAME, xapi_mock::PASSWORD).await
}

fn is_update(o: &Operation) -> bool {
    matches!(o.kind, OperationKind::HostUpdates(_))
}

/// Sends `request` and waits for its history entry to end.
async fn run(h: &common::Harness, conn: ConnectionId, request: ActionRequest) -> Operation {
    let before = h
        .backend
        .state()
        .operations
        .iter()
        .map(|o| o.id)
        .max()
        .unwrap_or(0);
    h.backend.send(Command::Action {
        connection: conn,
        request,
    });
    let ended = |o: &&std::sync::Arc<Operation>| o.id > before && is_update(o) && !o.is_running();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let state = h.backend.state();
        if let Some(op) = state.operations.iter().find(ended) {
            return (**op).clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the update operation did not end: {:#?}",
            state
                .operations
                .iter()
                .filter(|o| is_update(o))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn rolling() -> UpdateSpec {
    UpdateSpec {
        restart_timeout: Duration::from_secs(20),
        ..UpdateSpec::default()
    }
}

fn install(spec: UpdateSpec) -> ActionRequest {
    ActionRequest::InstallUpdates(Box::new(spec))
}

fn ok(op: &Operation) {
    assert!(
        matches!(op.status, OperationStatus::Succeeded),
        "{:?}",
        op.status
    );
}

fn failed_with(op: &Operation, code: &str) -> Vec<String> {
    match &op.status {
        OperationStatus::Failed(OperationFailure::Xapi(e)) => match &**e {
            xapi::Error::Api { code: c, params } if c == code => params.clone(),
            other => panic!("expected {code}, got {other:?}"),
        },
        other => panic!("expected {code}, got {other:?}"),
    }
}

fn field(server: &MockServer, class: &str, r: &str, f: &str) -> Value {
    server.field(class, r, f).unwrap_or(Value::Null)
}

fn resident(server: &MockServer, r: &str) -> Value {
    field(server, "vm", r, "resident_on")
}

async fn start_db_on_h2(h: &common::Harness, conn: ConnectionId, server: &MockServer) {
    h.backend.send(Command::Vm {
        connection: conn,
        vm: vm(DB),
        action: VmAction::StartOn(host(H2)),
    });
    wait_until("db-01 running on host 2", || {
        server.vm_power_state(DB) == "Running" && resident(server, DB) == json!(H2)
    })
    .await;
    // The cache has it too: the run reads where each VM is from there.
    h.wait_conn("db-01 seen on host 2", |c| {
        c.model
            .vms
            .get(&vm(DB))
            .is_some_and(|v| v.resident_on == host(H2))
    })
    .await;
}

async fn check_now(h: &common::Harness, conn: ConnectionId, hosts: usize) {
    h.backend
        .send(Command::CheckHostUpdates { connection: conn });
    h.wait_conn("checked", |c| {
        !c.updates.checking && c.updates.hosts.len() == hosts
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_updates_are_listed_per_server() {
    let server = lab().await;
    server.set_pending_updates(H3, &[]);
    server.fail_updates_on(H2, true);
    // The plugin is busy at first: asked again.
    server.set_updater_busy(2);
    let h = common::spawn(options());
    let conn = connect(&h, &server).await;
    assert!(first(&h.backend.state()).updates.hosts.is_empty());

    check_now(&h, conn, 3).await;
    let state = h.backend.state();
    let view = first(&state);
    let status = |r: &str| rules::host_status(&view.model, &view.updates, &host(r));
    assert_eq!(status(H1), (HostStatus::Available(2), false));
    assert_eq!(status(H2), (HostStatus::Failed, false));
    assert_eq!(status(H3), (HostStatus::UpToDate, false));
    let packages = view.updates.hosts[&host(H1)].result.as_ref().unwrap();
    assert_eq!(packages[0].name, "kernel");
    assert_eq!(packages[0].full_version(), "4.19.19-8.0.44.1.xcpng8.3");
    let pool = rules::pool_status(&view.model, &view.updates);
    assert_eq!((pool.outdated, pool.failed, pool.packages), (1, 1, 2));
    assert!(pool.mixed && pool.needs_attention());
    let busy = server
        .plugin_calls()
        .iter()
        .filter(|(p, f)| p == "updater.py" && f == "check_update")
        .count();
    assert_eq!(busy, 5, "two busy answers, then one per server");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restricted_role_is_not_asked() {
    let server = lab().await;
    let h = common::spawn(options());
    let conn = connect_as(&h, &server, "vm-operator-user", "vm-operator-password").await;
    h.backend
        .send(Command::CheckHostUpdates { connection: conn });
    h.wait_conn("denied", |c| c.updates.denied).await;
    assert!(server.plugin_calls().is_empty());
    let state = h.backend.state();
    let view = first(&state);
    for mode in [UpdateMode::InstallOnly, UpdateMode::Rolling] {
        let request = install(UpdateSpec { mode, ..rolling() });
        assert!(matches!(
            rbac::check(&view.model, view.rbac.as_deref(), &request.rbac_methods()),
            RbacCheck::Denied { .. }
        ));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn install_only_leaves_the_servers_waiting_for_a_restart() {
    let server = lab().await;
    let h = common::spawn(options());
    let conn = connect(&h, &server).await;
    let op = run(
        &h,
        conn,
        install(UpdateSpec {
            mode: UpdateMode::InstallOnly,
            ..rolling()
        }),
    )
    .await;
    ok(&op);
    assert_eq!(server.updates_installed(), vec![H1, H2, H3]);
    assert!(server.host_reboots().is_empty());
    assert!(
        field(&server, "pool", POOL, "other_config")
            .get(PLAN_KEY)
            .is_none()
    );
    let state = h
        .wait_conn("restart required", |c| {
            c.model.hosts.values().all(|h| rules::restart_required(h))
        })
        .await;
    let view = first(&state);
    assert_eq!(
        rules::host_status(&view.model, &view.updates, &host(H1)),
        (HostStatus::UpToDate, true)
    );
    // The install time is the server's clock, in seconds.
    let installed = field(&server, "host", H1, "other_config")[INSTALL_TIME]
        .as_str()
        .unwrap()
        .parse::<i64>()
        .unwrap();
    assert_eq!(installed, server.clock());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rolling_update_restarts_every_server_once_and_no_vm_stops() {
    let server = lab().await;
    let mut h = common::spawn(options());
    let conn = connect(&h, &server).await;
    start_db_on_h2(&h, conn, &server).await;

    // The wizard's questions first: nothing stands in the way.
    h.backend.send(Command::Precheck {
        connection: conn,
        id: 1,
        check: Precheck::HostUpdates { rolling: true },
    });
    let checks = loop {
        if let Notification::Precheck {
            id: 1,
            result: PrecheckResult::HostUpdates(checks),
            ..
        } = h.next_notification().await
        {
            break checks;
        }
    };
    let state = h.backend.state();
    let found = rules::findings(&first(&state).model, &checks, &rolling());
    assert!(found.iter().all(|f| !f.blocking()), "{found:?}");
    assert_eq!(
        rules::hosts_to_restart(&first(&state).model, &checks).len(),
        3
    );

    let calls_before = server.calls().len();
    let op = run(&h, conn, install(rolling())).await;
    ok(&op);
    assert!(matches!(
        &op.kind,
        OperationKind::HostUpdates(xen_core::UpdatesKind::Rolling { resume: false, .. })
    ));

    // The coordinator first, each server once; every install before any
    // restart.
    assert_eq!(server.updates_installed(), vec![H1, H2, H3]);
    assert_eq!(server.host_reboots(), vec![H1, H2, H3]);
    let calls: Vec<String> = server.calls()[calls_before..].to_vec();
    let last_install = calls
        .iter()
        .rposition(|c| c == "Async.host.call_plugin")
        .unwrap();
    let first_reboot = calls.iter().position(|c| c == "Async.host.reboot").unwrap();
    assert!(last_install < first_reboot);
    // No VM was stopped, and each is back where it was.
    for stop in [
        "Async.VM.clean_shutdown",
        "Async.VM.hard_shutdown",
        "Async.VM.suspend",
    ] {
        assert!(!calls.iter().any(|c| c == stop), "{stop}");
    }
    assert_eq!(server.vm_power_state(WEB), "Running");
    assert_eq!(server.vm_power_state(DB), "Running");
    assert_eq!(resident(&server, WEB), json!(H1));
    assert_eq!(resident(&server, DB), json!(H2));
    // Every server is enabled, up to date and needs no restart; the record
    // is gone.
    for r in [H1, H2, H3] {
        assert_eq!(field(&server, "host", r, "enabled"), json!(true), "{r}");
    }
    assert!(
        field(&server, "pool", POOL, "other_config")
            .get(PLAN_KEY)
            .is_none()
    );
    let state = h
        .wait_conn("up to date", |c| {
            c.status.is_connected()
                && [H1, H2, H3].iter().all(|r| {
                    rules::host_status(&c.model, &c.updates, &host(r))
                        == (HostStatus::UpToDate, false)
                })
        })
        .await;
    // The coordinator's restart forgot the session: the same connection
    // logged in again and the run went on.
    assert_eq!(first(&state).id, conn);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ha_is_turned_off_for_the_run_and_put_back() {
    let server = lab_of(false).await;
    let h = common::spawn(options());
    let conn = connect(&h, &server).await;
    h.backend.send(Command::Action {
        connection: conn,
        request: ActionRequest::EnableHa {
            heartbeat_sr: Ref::new(NFS),
            ntol: 1,
            startup: Vec::new(),
        },
    });
    wait_until("HA on", || {
        field(&server, "pool", POOL, "ha_enabled") == json!(true)
    })
    .await;
    let state = h
        .wait_conn("HA seen", |c| {
            c.model.pool().is_some_and(|(_, p)| p.ha_enabled)
        })
        .await;

    // Not accepted yet: the Prechecks page blocks.
    let checks = rules::Prechecks::default();
    let found = rules::findings(&first(&state).model, &checks, &rolling());
    assert!(found.contains(&Finding::HaEnabled { accepted: false }));

    let calls_before = server.calls().len();
    let op = run(
        &h,
        conn,
        install(UpdateSpec {
            disable_ha: true,
            ..rolling()
        }),
    )
    .await;
    ok(&op);
    let calls: Vec<String> = server.calls()[calls_before..].to_vec();
    let at = |m: &str| {
        calls
            .iter()
            .position(|c| c == m)
            .unwrap_or_else(|| panic!("{m}"))
    };
    assert!(at("Async.pool.disable_ha") < at("Async.host.call_plugin"));
    assert!(at("Async.host.reboot") < at("Async.pool.enable_ha"));
    assert_eq!(field(&server, "pool", POOL, "ha_enabled"), json!(true));
    assert_eq!(
        field(&server, "pool", POOL, "ha_host_failures_to_tolerate"),
        json!(1)
    );
    assert_eq!(server.host_reboots(), vec![H1, H2]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_vm_that_cannot_move_is_halted_and_brought_back() {
    let server = lab().await;
    // web-01 cannot be migrated (no tools feature for it).
    let allowed = json!(["clean_shutdown", "hard_shutdown", "suspend"]);
    server.set_field("vm", WEB, "allowed_operations", allowed);
    let h = common::spawn(options());
    let conn = connect(&h, &server).await;

    // Left alone, the coordinator cannot be emptied: the run stops there,
    // the server enabled again and nothing restarted.
    let op = run(&h, conn, install(rolling())).await;
    failed_with(&op, "VM_LACKS_FEATURE");
    assert!(server.host_reboots().is_empty());
    assert_eq!(field(&server, "host", H1, "enabled"), json!(true));
    assert_eq!(server.vm_power_state(WEB), "Running");
    // The record stays: Discard removes it.
    assert!(
        field(&server, "pool", POOL, "other_config")
            .get(PLAN_KEY)
            .is_some()
    );
    let state = h
        .wait_conn("plan seen", |c| {
            c.model
                .pool()
                .is_some_and(|(_, p)| p.other_config.contains_key(PLAN_KEY))
        })
        .await;
    let found = rules::findings(
        &first(&state).model,
        &rules::Prechecks::default(),
        &rolling(),
    );
    assert!(found.contains(&Finding::PlanRecorded));
    ok(&run(
        &h,
        conn,
        ActionRequest::DiscardRollingUpdate { restore_ha: true },
    )
    .await);
    assert!(
        field(&server, "pool", POOL, "other_config")
            .get(PLAN_KEY)
            .is_none()
    );

    // As the wizard resolves it: shut down for the restart, started after.
    server.set_pending_updates(H1, &[KERNEL]);
    let calls_before = server.calls().len();
    let op = run(
        &h,
        conn,
        install(UpdateSpec {
            halt: vec![(vm(WEB), Halt::ShutDown)],
            ..rolling()
        }),
    )
    .await;
    ok(&op);
    let calls: Vec<String> = server.calls()[calls_before..].to_vec();
    let at = |m: &str| {
        calls
            .iter()
            .position(|c| c == m)
            .unwrap_or_else(|| panic!("{m}"))
    };
    assert!(at("Async.VM.clean_shutdown") < at("Async.host.reboot"));
    assert!(at("Async.host.reboot") < at("Async.VM.start_on"));
    assert_eq!(server.vm_power_state(WEB), "Running");
    assert_eq!(resident(&server, WEB), json!(H1));
    assert_eq!(server.host_reboots(), vec![H1, H2, H3]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_install_stops_before_any_restart() {
    let server = lab().await;
    server.fail_updates_on(H2, true);
    let h = common::spawn(options());
    let conn = connect(&h, &server).await;
    let op = run(&h, conn, install(rolling())).await;
    let params = failed_with(&op, "1");
    assert!(params[0].contains("failed with code"), "{params:?}");
    assert_eq!(server.updates_installed(), vec![H1]);
    assert!(server.host_reboots().is_empty());
    for r in [H1, H2, H3] {
        assert_eq!(field(&server, "host", r, "enabled"), json!(true));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_stays_down_stops_the_run_and_it_resumes_from_there() {
    let server = lab().await;
    server.keep_down_after_reboot(H2, true);
    let h = common::spawn(options());
    let conn = connect(&h, &server).await;
    let spec = UpdateSpec {
        restart_timeout: Duration::from_secs(2),
        ..rolling()
    };
    let op = run(&h, conn, install(spec)).await;
    assert_eq!(
        failed_with(&op, errors::RESTART_TIMEOUT),
        vec!["xcp-host-02"]
    );
    assert_eq!(server.host_reboots(), vec![H1, H2]);
    // The record says how far it got.
    let text = field(&server, "pool", POOL, "other_config")[PLAN_KEY]
        .as_str()
        .unwrap()
        .to_owned();
    let plan = Plan::parse(&text).unwrap();
    assert_eq!(plan.progress(), (1, 3));
    assert!(plan.hosts[1].disabled && !plan.hosts[1].agent_start.is_empty());
    drop(h);

    // The server comes back at last.
    let metrics = "OpaqueRef:host-metrics-02";
    server.set_field("host_metrics", metrics, "live", json!(true));
    let mut other = field(&server, "host", H2, "other_config");
    other["boot_time"] = json!(format!("{}.", server.clock() + 500));
    other["agent_start_time"] = json!(format!("{}.", server.clock() + 550));
    server.set_field("host", H2, "other_config", other);

    // Another console (or this one, opened again) finds the record and
    // resumes: only what is left is done.
    let h = common::spawn(options());
    let conn = connect(&h, &server).await;
    let state = h.backend.state();
    let recorded = first(&state).model.pool().and_then(|(_, p)| Plan::read(p));
    assert_eq!(recorded, Some(Ok(plan)));
    let op = run(
        &h,
        conn,
        install(UpdateSpec {
            resume: true,
            ..rolling()
        }),
    )
    .await;
    ok(&op);
    assert!(matches!(
        &op.kind,
        OperationKind::HostUpdates(xen_core::UpdatesKind::Rolling { resume: true, .. })
    ));
    assert_eq!(server.host_reboots(), vec![H1, H2, H3]);
    assert_eq!(server.updates_installed(), vec![H1, H2, H3]);
    for r in [H1, H2, H3] {
        assert_eq!(field(&server, "host", r, "enabled"), json!(true), "{r}");
    }
    assert!(
        field(&server, "pool", POOL, "other_config")
            .get(PLAN_KEY)
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_stops_between_steps() {
    let server = lab().await;
    server.set_task_timing(4, Duration::from_millis(100));
    let h = common::spawn(options());
    let conn = connect(&h, &server).await;
    h.backend.send(Command::Action {
        connection: conn,
        request: install(rolling()),
    });
    // While the first server installs.
    let state = h
        .wait_for("installing", |s| {
            s.operations.iter().any(|o| is_update(o) && o.can_cancel())
        })
        .await;
    let op = state.operations.iter().find(|o| is_update(o)).unwrap().id;
    h.backend.send(Command::CancelOperation { operation: op });
    let state = h
        .wait_for("cancelled", |s| {
            s.operation(op).is_some_and(|o| !o.is_running())
        })
        .await;
    assert!(matches!(
        state.operation(op).unwrap().status,
        OperationStatus::Cancelled
    ));
    // The install under way finished; nothing else started.
    assert_eq!(server.updates_installed(), vec![H1]);
    assert!(server.host_reboots().is_empty());
    assert!(!server.calls().iter().any(|c| c == "task.cancel"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_of_a_newer_version_is_not_resumed() {
    let server = lab().await;
    let mut other = field(&server, "pool", POOL, "other_config");
    other[PLAN_KEY] = json!(r#"{"version": 99, "hosts": []}"#);
    server.set_field("pool", POOL, "other_config", other);
    let h = common::spawn(options());
    let conn = connect(&h, &server).await;
    let op = run(
        &h,
        conn,
        install(UpdateSpec {
            resume: true,
            ..rolling()
        }),
    )
    .await;
    assert_eq!(failed_with(&op, errors::PLAN_UNREADABLE), vec!["99"]);
    assert!(server.updates_installed().is_empty());
    // Discard still removes it.
    ok(&run(
        &h,
        conn,
        ActionRequest::DiscardRollingUpdate { restore_ha: false },
    )
    .await);
    assert!(
        field(&server, "pool", POOL, "other_config")
            .get(PLAN_KEY)
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connected_servers_are_checked_by_themselves_when_the_preference_is_on() {
    let auto = || xen_core::BackendOptions {
        updates_auto_check: true,
        updates_auto_check_delay: Duration::from_millis(100),
        ..options()
    };
    // On by default: checked a moment after connecting, without asking.
    let server = lab().await;
    let h = common::spawn(auto());
    connect(&h, &server).await;
    let state = h
        .wait_conn("checked by itself", |c| {
            !c.updates.checking && c.updates.hosts.len() == 3
        })
        .await;
    let view = first(&state);
    assert_eq!(
        rules::host_status(&view.model, &view.updates, &host(H1)).0,
        HostStatus::Available(2)
    );
    drop(h);

    // Off: the servers are left alone.
    let server = lab().await;
    let h = common::spawn(auto());
    let mut preferences = h.backend.state().settings.preferences.clone();
    preferences.check_server_updates = false;
    h.backend.send(Command::SetPreferences(preferences));
    h.wait_for("preference saved", |s| {
        !s.settings.preferences.check_server_updates
    })
    .await;
    connect(&h, &server).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(server.plugin_calls().is_empty());
    assert!(first(&h.backend.state()).updates.hosts.is_empty());
}
