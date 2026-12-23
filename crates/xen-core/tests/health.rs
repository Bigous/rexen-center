//! Health checks and load balancing against the mock (backend only): the
//! load watcher, the advisor asking the server, and running a plan.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{first, memory_store, wait_until};
use serde_json::json;
use xapi::{Host, Ref, Vm};
use xapi_mock::MockServer;
use xen_core::balance::{BalanceSettings, Plan, Snapshot, Verdict};
use xen_core::balance_run::BalanceInput;
use xen_core::health::{self, Check, HealthSettings};
use xen_core::health_run::{self, HealthHandle};
use xen_core::load::LoadWindow;
use xen_core::{
    ActionRequest, Command, ConnectionId, Notification, Operation, OperationFailure, OperationKind,
    OperationStatus, OperationStep, Precheck, PrecheckResult,
};

const H1: &str = "OpaqueRef:host-0001";
const H2: &str = "OpaqueRef:host-0002";
const WEB: &str = "OpaqueRef:vm-web";
/// Copies of `web-01` without disks, on the first server.
const APPS: [&str; 3] = [
    "OpaqueRef:vm-app-1",
    "OpaqueRef:vm-app-2",
    "OpaqueRef:vm-app-3",
];

fn r<T>(id: &str) -> Ref<T> {
    Ref::new(id)
}

/// The lab pool with both servers in service, the first one loaded by three
/// VMs that can move, and each server answering on its own port.
async fn lab() -> MockServer {
    let mut db = xapi_mock::fixture_records();
    let h2 = &mut db["host"][H2];
    h2["enabled"] = json!(true);
    h2["other_config"]
        .as_object_mut()
        .unwrap()
        .remove("MAINTENANCE_MODE");
    for (i, id) in APPS.iter().enumerate() {
        let n = i + 1;
        let mut vm = db["vm"][WEB].clone();
        vm["uuid"] = json!(format!("aaaaaaaa-0000-4000-8000-00000000000{n}"));
        vm["name_label"] = json!(format!("app-{n}"));
        vm["VBDs"] = json!([]);
        vm["VIFs"] = json!([]);
        vm["snapshots"] = json!([]);
        vm["resident_on"] = json!(H1);
        vm["power_state"] = json!("Running");
        db["vm"][*id] = vm;
        db["host"][H1]["resident_VMs"]
            .as_array_mut()
            .unwrap()
            .push(json!(id));
    }
    let server = MockServer::start_with_records(false, db).await;
    server.serve_member(H2).await;
    server.set_task_timing(2, Duration::from_millis(10));
    server.set_clock_offset(H1, 0);
    server.set_load(H1, "cpu_avg", Some(0.95));
    server.set_load(H2, "cpu_avg", Some(0.10));
    for id in APPS {
        // Two VCPUs each: 15 points here, 30 on the second server, which
        // has one CPU.
        server.set_load(id, "cpu_usage", Some(0.15));
    }
    server
}

async fn connect(h: &common::Harness, server: &MockServer) -> ConnectionId {
    h.connect(server, xapi_mock::PASSWORD);
    let state = h
        .wait_conn("connected", |c| c.status.is_connected() && c.rbac.is_some())
        .await;
    first(&state).id
}

async fn watch(h: &common::Harness, connection: ConnectionId) -> HealthHandle {
    let (handle, link) = health_run::pair(LoadWindow::QuarterHour);
    h.backend.send(Command::WatchLoad { connection, link });
    wait_until("a round of figures", || handle.data().rounds > 0).await;
    handle
}

fn input(h: &common::Harness, handle: &HealthHandle, settings: BalanceSettings) -> BalanceInput {
    let model = first(&h.backend.state()).model.clone();
    BalanceInput {
        snapshot: Snapshot::new(&model, &handle.data()).expect("figures of both servers"),
        settings,
    }
}

async fn recommend(h: &mut common::Harness, connection: ConnectionId, input: BalanceInput) -> Plan {
    h.backend.send(Command::Precheck {
        connection,
        id: 77,
        check: Precheck::Balance {
            input: Box::new(input),
        },
    });
    let result = loop {
        if let Notification::Precheck { id: 77, result, .. } = h.next_notification().await {
            break result;
        }
    };
    match result {
        PrecheckResult::Balance(Ok(plan)) => plan,
        other => panic!("{other:?}"),
    }
}

fn moves(plan: &Plan) -> Vec<(Ref<Vm>, Ref<Host>)> {
    plan.moves
        .iter()
        .map(|m| (m.vm.clone(), m.to.clone()))
        .collect()
}

fn all() -> Vec<(Ref<Vm>, Ref<Host>)> {
    APPS.iter().map(|v| (r(v), r(H2))).collect()
}

async fn ended(h: &common::Harness) -> Arc<Operation> {
    let find = |s: &xen_core::AppState| {
        s.operations
            .iter()
            .find(|o| matches!(o.kind, OperationKind::Balance { .. }) && !o.is_running())
            .cloned()
    };
    let state = h.wait_for("the run to end", |s| find(s).is_some()).await;
    find(&state).unwrap()
}

fn on_second(server: &MockServer) -> Vec<String> {
    let mut on: Vec<String> = server
        .residents()
        .into_iter()
        .filter(|(vm, host)| host == H2 && APPS.contains(&vm.as_str()))
        .map(|(vm, _)| vm)
        .collect();
    on.sort();
    on
}

#[tokio::test(flavor = "multi_thread")]
async fn the_watcher_measures_every_server_and_its_clock() {
    let server = lab().await;
    server.set_clock_offset(H2, 90);
    let h = common::harness();
    let conn = connect(&h, &server).await;
    let handle = watch(&h, conn).await;
    let data = handle.data();
    let model = first(&h.backend.state()).model.clone();
    let cpu = |id: &str| {
        data.host(&model.hosts[&r::<Host>(id)])
            .and_then(|l| l.cpu)
            .unwrap()
            .average
    };
    assert!((cpu(H1) - 0.95).abs() < 1e-6);
    assert!((cpu(H2) - 0.10).abs() < 1e-6);
    assert_eq!(data.failed, []);
    let clock = data.clocks[&r::<Host>(H2)];
    assert!((clock.offset - 90.0).abs() < 3.0, "{clock:?}");
    // The checks see it.
    let found = health::findings(health::Input {
        model: &model,
        settings: &HealthSettings::default(),
        now: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64,
        load: Some(&data),
        backed_up: &Default::default(),
    });
    let of = |c: Check| found.iter().filter(|f| f.check == c).count();
    assert_eq!(of(Check::HostCpu), 1, "{found:#?}");
    assert_eq!(of(Check::HostClock), 1, "{found:#?}");
    // Refresh measures again now; the figures follow.
    server.set_load(H1, "cpu_avg", Some(0.30));
    let before = data.rounds;
    handle.refresh();
    wait_until("another round", || handle.data().rounds > before + 1).await;
    let data = handle.data();
    let now = data
        .host(&model.hosts[&r::<Host>(H1)])
        .unwrap()
        .cpu
        .unwrap();
    assert!((now.average - 0.30).abs() < 1e-6);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_watcher_asks_nothing_more() {
    let server = lab().await;
    let h = common::harness();
    let conn = connect(&h, &server).await;
    let handle = watch(&h, conn).await;
    drop(handle);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let asked = || {
        server
            .calls()
            .iter()
            .filter(|c| *c == "http/rrd_updates")
            .count()
    };
    let before = asked();
    // More than one round (12 × 150 ms).
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(asked(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_hangs_does_not_hold_up_the_others() {
    let server = lab().await;
    // It accepts the connection and says nothing.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = silent.local_addr().unwrap().to_string();
    server.set_field("host", H2, "address", json!(address));
    let h = common::harness();
    let conn = connect(&h, &server).await;
    let (handle, link) = health_run::pair(LoadWindow::QuarterHour);
    h.backend.send(Command::WatchLoad {
        connection: conn,
        link,
    });
    wait_until("the first server", || !handle.data().objects.is_empty()).await;
    let data = handle.data();
    let model = first(&h.backend.state()).model.clone();
    assert!(data.host(&model.hosts[&r::<Host>(H1)]).is_some());
    assert_eq!(data.rounds, 0, "the round is not over");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_does_not_answer_is_named() {
    let server = lab().await;
    // Nothing listens there.
    server.set_field("host", H2, "address", json!("127.0.0.1:9"));
    let h = common::harness();
    let conn = connect(&h, &server).await;
    let handle = watch(&h, conn).await;
    let data = handle.data();
    assert_eq!(data.failed, [r::<Host>(H2)]);
    let model = first(&h.backend.state()).model.clone();
    assert!(data.host(&model.hosts[&r::<Host>(H1)]).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recommendation_is_checked_with_the_server_and_applied() {
    let server = lab().await;
    let mut h = common::harness();
    let conn = connect(&h, &server).await;
    let handle = watch(&h, conn).await;
    let start = input(&h, &handle, BalanceSettings::default());
    let plan = recommend(&mut h, conn, start.clone()).await;
    assert!(!plan.moves.is_empty(), "{plan:#?}\n{:#?}", start.snapshot);
    assert_ne!(plan.verdict, Verdict::Stuck);
    assert_eq!(plan, recommend(&mut h, conn, start).await, "the same input");
    assert!(
        server
            .calls()
            .iter()
            .any(|c| c == "VM.assert_can_boot_here")
    );
    // web-01 has a local disk.
    assert!(plan.moves.iter().all(|m| m.vm != r::<Vm>(WEB)));
    // Nothing moved by itself.
    assert_eq!(on_second(&server), [] as [String; 0]);

    let moves = moves(&plan);
    h.backend.send(Command::Action {
        connection: conn,
        request: ActionRequest::Balance {
            moves: moves.clone(),
        },
    });
    let op = ended(&h).await;
    assert!(matches!(op.status, OperationStatus::Succeeded), "{op:#?}");
    let mut expected: Vec<String> = moves.iter().map(|m| m.0.as_str().to_owned()).collect();
    expected.sort();
    assert_eq!(on_second(&server), expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_moves_are_replaced_by_others() {
    let server = lab().await;
    let mut h = common::harness();
    let conn = connect(&h, &server).await;
    let handle = watch(&h, conn).await;
    let start = input(&h, &handle, BalanceSettings::default());
    let first_choice = recommend(&mut h, conn, start.clone()).await.moves[0]
        .vm
        .clone();
    server.refuse_boot(
        first_choice.as_str(),
        H2,
        Some(("VM_REQUIRES_NETWORK", &["x", "y"])),
    );
    let plan = recommend(&mut h, conn, start.clone()).await;
    assert!(!plan.moves.is_empty());
    assert!(plan.moves.iter().all(|m| m.vm != first_choice));
    for id in APPS {
        server.refuse_boot(id, H2, Some(("VM_REQUIRES_NETWORK", &["x", "y"])));
    }
    let plan = recommend(&mut h, conn, start).await;
    assert_eq!((plan.verdict, plan.moves.len()), (Verdict::Stuck, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_move_ends_the_run() {
    let server = lab().await;
    let h = common::harness();
    let conn = connect(&h, &server).await;
    server.refuse_boot(
        APPS[1],
        H2,
        Some(("HOST_NOT_ENOUGH_FREE_MEMORY", &["1", "0"])),
    );
    h.backend.send(Command::Action {
        connection: conn,
        request: ActionRequest::Balance { moves: all() },
    });
    let op = ended(&h).await;
    let OperationStatus::Failed(OperationFailure::Xapi(e)) = &op.status else {
        panic!("{op:#?}");
    };
    assert!(e.to_string().contains("HOST_NOT_ENOUGH_FREE_MEMORY"), "{e}");
    // The one before stays where it went; the one after was not started.
    assert_eq!(on_second(&server), [APPS[0]]);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_finishes_the_current_move_and_starts_no_other() {
    let server = lab().await;
    server.set_task_timing(10, Duration::from_millis(60));
    let h = common::spawn(common::fast_options(memory_store().0));
    let conn = connect(&h, &server).await;
    h.backend.send(Command::Action {
        connection: conn,
        request: ActionRequest::Balance { moves: all() },
    });
    let running = |s: &xen_core::AppState| {
        s.operations
            .iter()
            .find(|o| {
                o.task.is_some()
                    && matches!(&o.step, Some(OperationStep::BalancingMove { vm, host, index: 1, count: 3 })
                        if vm == "app-1" && host == "xcp-host-02")
            })
            .map(|o| (o.id, o.can_cancel()))
    };
    let state = h.wait_for("the first move", |s| running(s).is_some()).await;
    let (id, can_cancel) = running(&state).unwrap();
    assert!(can_cancel);
    h.backend.send(Command::CancelOperation { operation: id });
    let op = ended(&h).await;
    assert!(matches!(op.status, OperationStatus::Cancelled), "{op:#?}");
    assert_eq!(on_second(&server), [APPS[0]]);
    assert!(!server.calls().iter().any(|c| c == "task.cancel"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vm_that_stopped_meanwhile_is_passed_over() {
    let server = lab().await;
    let h = common::harness();
    let conn = connect(&h, &server).await;
    server.set_vm_power_state(APPS[0], "Halted");
    h.wait_conn("halted", |c| {
        c.model.vms[&r::<Vm>(APPS[0])].power_state == xapi::VmPowerState::Halted
    })
    .await;
    h.backend.send(Command::Action {
        connection: conn,
        request: ActionRequest::Balance { moves: all() },
    });
    assert!(matches!(ended(&h).await.status, OperationStatus::Succeeded));
    assert_eq!(on_second(&server), [APPS[1], APPS[2]]);
}
