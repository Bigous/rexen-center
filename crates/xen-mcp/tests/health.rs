//! The health and load balancing tools against the mock.

mod common;

use common::{Client, config, store_for};
use serde_json::{Value, json};
use xapi_mock::MockServer;
use xen_core::health::Check;

const H1: &str = "OpaqueRef:host-0001";
const H2: &str = "OpaqueRef:host-0002";
const WEB: &str = "OpaqueRef:vm-web";
const APPS: [&str; 3] = [
    "OpaqueRef:vm-app-1",
    "OpaqueRef:vm-app-2",
    "OpaqueRef:vm-app-3",
];

/// The lab pool as it is, without its snapshot (its age depends on the
/// day the tests run).
async fn lab() -> MockServer {
    let mut db = xapi_mock::fixture_records();
    db["vm"]
        .as_object_mut()
        .unwrap()
        .remove("OpaqueRef:vm-web-snap");
    db["vm"][WEB]["snapshots"] = json!([]);
    let server = MockServer::start_with_records(false, db).await;
    server.serve_member(H2).await;
    server
}

/// The lab pool with both servers in service and the first overloaded by
/// three VMs that can move.
async fn loaded_lab() -> MockServer {
    let mut db = xapi_mock::fixture_records();
    db["host"][H2]["enabled"] = json!(true);
    db["host"][H2]["other_config"] = json!({});
    for (i, id) in APPS.iter().enumerate() {
        let mut vm = db["vm"][WEB].clone();
        vm["uuid"] = json!(format!("aaaaaaaa-0000-4000-8000-00000000000{i}"));
        vm["name_label"] = json!(format!("app-{}", i + 1));
        for list in ["VBDs", "VIFs", "snapshots"] {
            vm[list] = json!([]);
        }
        db["vm"][*id] = vm;
        db["host"][H1]["resident_VMs"]
            .as_array_mut()
            .unwrap()
            .push(json!(id));
    }
    let server = MockServer::start_with_records(false, db).await;
    server.serve_member(H2).await;
    server.set_load(H1, "cpu_avg", Some(0.95));
    server.set_load(H2, "cpu_avg", Some(0.10));
    for id in APPS {
        server.set_load(id, "cpu_usage", Some(0.15));
    }
    server
}

async fn client(mock: &MockServer, name: &str) -> Client {
    let store = store_for(mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, false);
    Client::start(store, config(""), name).await
}

fn checks(answer: &Value) -> Vec<&str> {
    answer["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["check"].as_str().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn findings_with_their_filters_and_the_window_s_settings() {
    let mock = lab().await;
    let store = store_for(&mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, false);
    let mut c = Client::start(store.clone(), config(""), "health").await;
    c.wait_connected().await;
    let all = c.ok("get_health", json!({})).await;
    assert_eq!(checks(&all), ["sr_broken", "host_disabled", "not_mobile"]);
    let first = &all["findings"][0];
    assert_eq!(first["severity"], "error");
    assert_eq!(first["area"], "storage");
    assert_eq!(first["object"]["name"], "ISO library");
    assert_eq!(
        first["finding"],
        "'ISO library' is not connected on 'xcp-host-02'."
    );
    assert!(first["why"].as_str().unwrap().len() > 20);
    assert_eq!(all["pools"][0]["pool"], "Lab Pool");
    assert_eq!(all["pools"][0]["errors"], 1);
    assert_eq!(all["pools"][0]["hosts_not_measured"], json!([]));

    let some = c.ok("get_health", json!({"severity": "warning"})).await;
    assert_eq!(checks(&some), ["sr_broken", "host_disabled"]);
    let some = c
        .ok("get_health", json!({"area": "vms", "server": "Lab Pool"}))
        .await;
    assert_eq!(checks(&some), ["not_mobile"]);
    let msg = c.err("get_health", json!({"severity": "bad"})).await;
    assert!(msg.contains("not one of error, warning"), "{msg}");
    let msg = c.err("get_health", json!({"area": "moon"})).await;
    assert!(msg.contains("not one of hosts"), "{msg}");
    drop(c);

    // What the user ignored and switched off in the window.
    let iso = mock.field("sr", "OpaqueRef:sr-iso", "uuid").unwrap();
    store.update_settings(|s| {
        s.health
            .ignore(Check::SrBroken, iso.as_str().unwrap(), "ISO library");
        s.health.set_on(Check::HostDisabled, false);
    });
    let mut c = Client::start(store, config(""), "health-ignored").await;
    c.wait_connected().await;
    let left = c.ok("get_health", json!({})).await;
    assert_eq!(checks(&left), ["not_mobile"]);
    assert_eq!(left["pools"][0]["ignored"], 1);
    let shown = c.ok("get_health", json!({"include_ignored": true})).await;
    assert_eq!(checks(&shown), ["sr_broken", "not_mobile"]);
    assert_eq!(shown["findings"][0]["ignored"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_advice_moves_nothing() {
    let mock = loaded_lab().await;
    let mut c = client(&mock, "balance").await;
    c.wait_connected().await;
    let found = c.ok("get_health", json!({"area": "hosts"})).await;
    assert!(checks(&found).contains(&"host_cpu"), "{found}");

    let advice = c.ok("get_balance_recommendations", json!({})).await;
    let moves = advice["moves"].as_array().unwrap();
    assert!(!moves.is_empty(), "{advice}");
    for m in moves {
        assert!(m["vm"]["name"].as_str().unwrap().starts_with("app-"));
        assert_eq!(
            (&m["from"], &m["to"]),
            (&json!("xcp-host-01"), &json!("xcp-host-02"))
        );
        let cpu = &m["source"]["cpu_percent"];
        assert!(cpu["after"].as_f64() < cpu["before"].as_f64(), "{m}");
    }
    assert_eq!(advice["hosts"][0]["cpu_percent"], 95.0);
    assert!(advice["hosts_after"][0]["cpu_percent"].as_f64().unwrap() < 95.0);
    assert!(
        advice["vms_that_stay"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["name"] == "web-01"),
        "{advice}"
    );
    assert_eq!(advice["thresholds"]["cpu_percent"], 80);
    // Each move was checked; none was made.
    assert!(mock.call_count("VM.assert_can_boot_here") >= moves.len());
    assert_eq!(mock.call_count("Async.VM.pool_migrate"), 0);
    assert!(
        mock.residents()
            .iter()
            .all(|(vm, h)| !APPS.contains(&vm.as_str()) || h == H1)
    );
    let msg = c
        .err("get_balance_recommendations", json!({"window": "2h"}))
        .await;
    assert!(msg.contains("not one of 15m"), "{msg}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_advice_for_one_host() {
    // The lab has a server in maintenance mode.
    let mock = lab().await;
    let mut c = client(&mock, "balance-one").await;
    c.wait_connected().await;
    let msg = c.err("get_balance_recommendations", json!({})).await;
    assert!(msg.contains("at least two hosts"), "{msg}");
}
