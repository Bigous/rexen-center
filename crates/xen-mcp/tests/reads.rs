//! The read tools a plan is made with: templates, ISOs, running tasks
//! and a VM's load summary, from the cache and the RRDs.

mod common;

use common::{Client, config, new_calls, store_for};
use serde_json::json;
use xapi_mock::MockServer;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn templates_isos_tasks_and_the_load_summary() {
    let mock = MockServer::start(true).await;
    let store = store_for(&mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, true);
    let mut c = Client::start(store, config(""), "plan-reads").await;
    c.wait_connected().await;
    let before = mock.calls().len();

    let templates = c.ok("list_templates", json!({})).await;
    assert_eq!(templates["count"], 2, "{templates}");
    let debian = &templates["templates"][0];
    assert_eq!(debian["name"], "Debian Bookworm 12");
    assert_eq!(debian["kind"], "default");
    assert_eq!(debian["needs_sr"], true);
    assert_eq!(debian["can_create"], true);
    assert_eq!(debian["disks"][0]["new"], true);
    assert!(debian["disks"][0]["size_bytes"].as_u64().unwrap() > 0);
    let custom = &templates["templates"][1];
    assert_eq!(custom["name"], "Web server template");
    assert_eq!(custom["kind"], "custom");
    assert_eq!(custom["needs_sr"], false);
    let only = c
        .ok(
            "list_templates",
            json!({"include_default": false, "name": "web"}),
        )
        .await;
    assert_eq!(only["count"], 1);
    // Snapshots and VMs are not templates.
    assert!(
        templates["templates"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["name"] != "web-01" && t["name"] != "web-01 before upgrade")
    );

    let isos = c.ok("list_isos", json!({})).await;
    let names: Vec<&str> = isos["isos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"debian-12.iso"), "{names:?}");
    assert!(names.contains(&"ubuntu-24.04-live-server.iso"), "{names:?}");
    assert!(!names.contains(&"web-01 root"), "{names:?}");
    let one = c.ok("list_isos", json!({"name": "UBUNTU"})).await;
    assert_eq!(one["count"], 1);
    assert_eq!(one["isos"][0]["sr"]["name"], "ISO library");
    assert_eq!(one["isos"][0]["size_bytes"], 2147483648u64);

    let tasks = c.ok("list_tasks", json!({})).await;
    assert_eq!(tasks["count"], 0, "{tasks}");
    assert_eq!(
        new_calls(&mock, before),
        Vec::<String>::new(),
        "answered from the cache"
    );

    let summary = c
        .ok(
            "get_vm_metrics_summary",
            json!({"vm": "web-01", "interval": "5s", "points": 20}),
        )
        .await;
    assert_eq!(summary["object"]["name"], "web-01");
    assert_eq!(summary["interval"], "5s");
    let series = summary["series"].as_array().unwrap();
    assert!(!series.is_empty(), "{summary}");
    for s in series {
        let (lo, avg, hi) = (
            s["minimum"].as_f64().unwrap(),
            s["average"].as_f64().unwrap(),
            s["maximum"].as_f64().unwrap(),
        );
        assert!(lo <= avg && avg <= hi, "{s}");
        assert!(s["samples"].as_u64().unwrap() >= 1 && s["samples"].as_u64().unwrap() <= 20);
        assert!(s.get("points").is_none(), "a summary, not the series");
    }
    assert!(
        summary["cpu_average_percent"].as_f64().is_some(),
        "{summary}"
    );
    let msg = c
        .err(
            "get_vm_metrics_summary",
            json!({"vm": "Debian Bookworm 12"}),
        )
        .await;
    assert!(msg.contains("no VM has"), "{msg}");
    let msg = c.err("list_isos", json!({"colour": "red"})).await;
    assert!(msg.contains("unknown argument 'colour'"), "{msg}");
}
