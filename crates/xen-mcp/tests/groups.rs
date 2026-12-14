//! The tools of the groups against the mock: listed only with their
//! group, refused by every rule, run through the window's operations, and
//! `dry_run` changing nothing.

mod common;

use common::{Client, config, new_calls, store_for};
use serde_json::{Value, json};
use xapi_mock::MockServer;

const LOCAL_02: &str = "OpaqueRef:sr-local-02";

/// A configuration with every group, the three test VMs and some targets.
fn everything(mock: &MockServer, extra: &str) -> String {
    let local = mock.record("sr", LOCAL_02).unwrap()["uuid"]
        .as_str()
        .unwrap()
        .to_owned();
    format!(
        r#"
[writes]
enabled = true
groups = ["lifecycle", "snapshots", "config", "disks", "migration", "provisioning", "organization", "alerts"]
{extra}
[writes.allow]
"{address}" = ["build-runner", "db-01", "web-01"]
[writes.allow_targets]
"{address}" = {{ srs = ["NFS VM storage", "{local}"], networks = ["Guests VLAN 20"], hosts = ["xcp-host-02"] }}
"#,
        address = mock.address()
    )
}

async fn client(mock: &MockServer, text: &str, name: &str) -> Client {
    let store = store_for(mock, xapi_mock::USERNAME, xapi_mock::PASSWORD, true);
    let mut c = Client::start(store, config(text), name).await;
    c.wait_connected().await;
    c
}

fn tool_names(tools: &Value) -> Vec<String> {
    tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_is_listed_only_with_its_group() {
    let mock = MockServer::start(true).await;
    // One group: its tools, the plan tools, and nothing destructive.
    let text = format!(
        "[writes]\nenabled = true\ngroups = [\"disks\"]\n[writes.allow]\n\"{}\" = [\"db-01\"]\n",
        mock.address()
    );
    let mut c = client(&mock, &text, "one-group").await;
    let names = tool_names(&c.request("tools/list", json!({})).await);
    let writes: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|n| !xen_mcp::tools::READ_TOOLS.contains(n))
        .collect();
    assert_eq!(
        writes,
        [
            "vm_disk_add",
            "vm_disk_attach",
            "vm_disk_detach",
            "vm_disk_resize",
            "vm_disk_move",
            "plan_propose",
            "plan_execute",
            "plan_list",
            "plan_cancel"
        ]
    );
    // A tool of another group, and a destructive one, are refused by name.
    let before = mock.calls().len();
    let msg = c
        .err("vm_start", json!({"vm": "db-01", "confirm": true}))
        .await;
    assert!(msg.contains("group 'lifecycle', which is not in"), "{msg}");
    let msg = c
        .err(
            "vm_disk_delete",
            json!({"vm": "db-01", "disk": "0", "confirm": true}),
        )
        .await;
    assert!(msg.contains("destructive = true"), "{msg}");
    assert_eq!(new_calls(&mock, before), Vec::<String>::new());
    assert!(mock.record("vdi", "OpaqueRef:vdi-db-root").is_some());

    // Every group and the destructive switch: every tool.
    let mut c = client(
        &mock,
        &everything(&mock, "destructive = true"),
        "every-group",
    )
    .await;
    let tools = c.request("tools/list", json!({})).await;
    let names = tool_names(&tools);
    for spec in xen_mcp::writes::SPECS {
        assert!(names.iter().any(|n| n == spec.name), "{}", spec.name);
    }
    for t in tools["result"]["tools"].as_array().unwrap() {
        let name = t["name"].as_str().unwrap();
        if xen_mcp::writes::spec(name).is_some() {
            let props = &t["inputSchema"]["properties"];
            assert!(props["dry_run"].is_object(), "{name}");
            assert!(props["confirm"].is_object(), "{name}");
            // A dry run needs no confirmation, so it is not required.
            let required = t["inputSchema"]["required"].as_array().unwrap();
            assert!(!required.iter().any(|r| r == "confirm"), "{name}");
            assert!(!t["description"].as_str().unwrap().is_empty(), "{name}");
        }
    }
    // Without the switch, the destructive ones are gone.
    let mut c = client(&mock, &everything(&mock, ""), "not-destructive").await;
    let names = tool_names(&c.request("tools/list", json!({})).await);
    assert!(
        !names
            .iter()
            .any(|n| n == "vm_delete" || n == "vm_disk_delete")
    );
    assert!(names.iter().any(|n| n == "vm_snapshot_delete"));
    let servers = c.ok("list_servers", json!({})).await;
    let writes = &servers["servers"][0]["writes"];
    assert_eq!(writes["destructive"], false);
    assert_eq!(writes["approval"], "confirm");
    assert_eq!(writes["allow_targets"]["hosts"], json!(["xcp-host-02"]));
    assert_eq!(writes["groups"].as_array().unwrap().len(), 8);
}

/// One call of every new tool that should pass every check, in an order
/// that works when they are really run.
fn every_new_tool() -> Vec<(&'static str, Value)> {
    vec![
        (
            "vm_set_memory",
            json!({"vm": "build-runner", "memory_bytes": 4294967296u64}),
        ),
        (
            "vm_set_name_description",
            json!({"vm": "db-01", "description": "the database"}),
        ),
        (
            "vm_cd_insert",
            json!({"vm": "web-01", "iso": "ubuntu-24.04-live-server.iso"}),
        ),
        ("vm_cd_eject", json!({"vm": "web-01"})),
        (
            "vm_vif_add",
            json!({"vm": "build-runner", "network": "Guests VLAN 20"}),
        ),
        ("vm_vif_remove", json!({"vm": "db-01", "interface": "0"})),
        (
            "vm_disk_add",
            json!({"vm": "build-runner", "sr": "NFS VM storage", "name": "scratch", "size_bytes": 1073741824u64}),
        ),
        (
            "vm_disk_resize",
            json!({"vm": "db-01", "disk": "db-01 root", "size_bytes": 64424509440u64}),
        ),
        ("vm_migrate", json!({"vm": "web-01", "host": "xcp-host-02"})),
        (
            "vm_clone",
            json!({"vm": "build-runner", "name": "build-runner-2"}),
        ),
        (
            "vm_create_from_template",
            json!({"template": "Debian Bookworm 12", "name": "new-debian", "sr": "NFS VM storage", "networks": ["Guests VLAN 20"]}),
        ),
        (
            "set_tags",
            json!({"kind": "vm", "object": "db-01", "add": ["database"]}),
        ),
        (
            "set_folder",
            json!({"kind": "sr", "object": "NFS VM storage", "folder": "/Storage/Shared"}),
        ),
        ("vm_pause", json!({"vm": "web-01"})),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dry_run_says_what_would_be_done_and_changes_nothing() {
    let mock = MockServer::start(true).await;
    // The second server is in maintenance mode in the fixture.
    mock.set_field("host", "OpaqueRef:host-0002", "enabled", json!(true));
    let mut c = client(&mock, &everything(&mock, ""), "dry-run").await;
    let before = mock.calls().len();
    for (tool, mut args) in every_new_tool() {
        args["dry_run"] = json!(true);
        let r = c.ok(tool, args).await;
        assert_eq!(r["dry_run"], true, "{tool}");
        assert_eq!(r["tool"], tool);
        assert!(!r["would"].as_str().unwrap().is_empty(), "{tool}");
        assert!(!r["calls"].as_array().unwrap().is_empty(), "{tool}: {r}");
        let objects = r["objects"].as_array().unwrap();
        assert!(
            objects
                .iter()
                .all(|o| o["uuid"].is_string() && o["name"].is_string()),
            "{tool}: {r}"
        );
        assert!(!objects.is_empty(), "{tool}");
    }
    // A dry run of an existing tool, and what it would create and destroy.
    let r = c
        .ok(
            "vm_snapshot",
            json!({"vm": "web-01", "name": "s", "dry_run": true}),
        )
        .await;
    assert_eq!(r["creates"], json!(["snapshot 's'"]));
    assert!(
        r["calls"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m == "vm.snapshot"),
        "{r}"
    );
    let r = c
        .ok(
            "vm_snapshot_delete",
            json!({"snapshot": "web-01 before upgrade", "dry_run": true}),
        )
        .await;
    assert_eq!(r["destroys"], json!(["snapshot 'web-01 before upgrade'"]));
    assert_eq!(r["objects"][0]["role"], "snapshot");
    assert_eq!(r["objects"][1]["name"], "web-01");
    // A refusal is the same refusal.
    let msg = c
        .err("vm_start", json!({"vm": "web-01", "dry_run": true}))
        .await;
    assert!(msg.contains("start is not possible for 'web-01'"), "{msg}");
    let msg = c
        .err("vm_start", json!({"vm": "legacy-app", "dry_run": true}))
        .await;
    assert!(msg.contains("is not in the write allow-list"), "{msg}");

    assert_eq!(
        new_calls(&mock, before),
        Vec::<String>::new(),
        "no call reached the server"
    );
    let audit = c.audit_lines();
    let dry: Vec<&Value> = audit.iter().filter(|l| l["outcome"] == "dry_run").collect();
    assert_eq!(dry.len(), every_new_tool().len() + 2);
    assert!(
        dry.iter()
            .all(|l| l["detail"].is_string() && l["server"].is_string())
    );
    assert_eq!(
        audit
            .iter()
            .filter(|l| l["outcome"] == "ok" && l["tool"] != "list_servers")
            .count(),
        0
    );
}

/// What the mock has for a field of an object.
fn field(mock: &MockServer, class: &str, opaque_ref: &str, name: &str) -> Value {
    mock.record(class, opaque_ref)
        .unwrap_or_else(|| panic!("{opaque_ref} is gone"))[name]
        .clone()
}

/// The object of `class` named `name`.
fn named(mock: &MockServer, class: &str, name: &str) -> Option<String> {
    mock.refs(class).into_iter().find(|r| {
        mock.record(class, r)
            .is_some_and(|rec| rec["name_label"] == name)
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_new_tools_run_through_the_windows_operations() {
    let mock = MockServer::start(true).await;
    mock.set_field("host", "OpaqueRef:host-0002", "enabled", json!(true));
    let fields = xen_core::org::definitions_xml(&[
        xen_core::org::CustomFieldDefinition::new("Owner", xen_core::org::CustomFieldType::String),
        xen_core::org::CustomFieldDefinition::new("Review", xen_core::org::CustomFieldType::Date),
    ]);
    mock.set_field(
        "pool",
        "OpaqueRef:pool-0001",
        "gui_config",
        json!({xen_core::org::CUSTOM_FIELDS_KEY: fields}),
    );
    mock.create_message(
        "HA_STATEFILE_LOST",
        1,
        "Pool",
        "5a0e3b3c-0000-4000-8000-000000000001",
        "The pool lost its HA state file",
    );
    let mut c = client(&mock, &everything(&mock, "destructive = true"), "run").await;
    let local = field(&mock, "sr", LOCAL_02, "uuid");
    // Each tool and the call that shows the window's operation ran.
    let expected = [
        "VM.set_memory_limits",
        "VM.set_name_description",
        "Async.VBD.insert",
        "Async.VBD.eject",
        "Async.VIF.create",
        "Async.VIF.destroy",
        "VDI.create",
        "Async.VDI.resize",
        "Async.VM.pool_migrate",
        "Async.VM.clone",
        "Async.VM.provision",
        "VM.add_tags",
        "SR.add_to_other_config",
        "Async.VM.pause",
    ];
    for ((tool, mut args), method) in every_new_tool().into_iter().zip(expected) {
        args["confirm"] = json!(true);
        let before = mock.calls().len();
        let r = c.ok(tool, args).await;
        assert_eq!(r["status"], "succeeded", "{tool}: {r}");
        let calls = new_calls(&mock, before);
        assert!(calls.iter().any(|m| m == method), "{tool}: {calls:?}");
        let made = matches!(tool, "vm_clone" | "vm_create_from_template");
        assert_eq!(r.get("note").is_some(), made, "{tool}: {r}");
        assert_eq!(r["created"]["uuid"].is_string(), made, "{tool}: {r}");
    }
    // What the server has now.
    let build = "OpaqueRef:vm-build";
    assert_eq!(
        field(&mock, "vm", build, "memory_static_max"),
        4294967296u64
    );
    assert_eq!(
        field(&mock, "vm", build, "memory_dynamic_min"),
        4294967296u64
    );
    assert_eq!(
        field(&mock, "vm", "OpaqueRef:vm-db", "name_description"),
        "the database"
    );
    assert_eq!(field(&mock, "vbd", "OpaqueRef:vbd-web-cd", "empty"), true);
    assert_eq!(
        field(&mock, "vm", build, "VIFs").as_array().unwrap().len(),
        1
    );
    assert_eq!(field(&mock, "vm", "OpaqueRef:vm-db", "VIFs"), json!([]));
    assert_eq!(
        field(&mock, "vm", build, "VBDs").as_array().unwrap().len(),
        1
    );
    assert_eq!(
        field(&mock, "vdi", "OpaqueRef:vdi-db-root", "virtual_size"),
        64424509440u64
    );
    assert_eq!(
        field(&mock, "vm", "OpaqueRef:vm-web", "resident_on"),
        "OpaqueRef:host-0002"
    );
    assert_eq!(
        field(&mock, "vm", "OpaqueRef:vm-db", "tags"),
        json!(["database"])
    );
    assert_eq!(mock.vm_power_state("OpaqueRef:vm-web"), "Paused");
    let r = c
        .ok("vm_unpause", json!({"vm": "web-01", "confirm": true}))
        .await;
    assert_eq!(r["vm"]["power_state"], "Running");
    let copy = named(&mock, "vm", "build-runner-2").expect("the clone");
    let debian = named(&mock, "vm", "new-debian").expect("the new VM");
    assert_eq!(field(&mock, "vm", &debian, "is_a_template"), false);
    assert_eq!(
        field(&mock, "vm", &debian, "VIFs")
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        !field(&mock, "vm", &debian, "VBDs")
            .as_array()
            .unwrap()
            .is_empty()
    );

    // The VMs this session made may be changed by it, though no list
    // names them.
    c.ok(
        "vm_set_name_description",
        json!({"vm": "build-runner-2", "description": "a copy", "confirm": true}),
    )
    .await;
    assert_eq!(field(&mock, "vm", &copy, "name_description"), "a copy");

    // Disks: detach, attach again, move, delete.
    let r = c
        .ok(
            "vm_disk_detach",
            json!({"vm": "build-runner", "disk": "scratch", "confirm": true}),
        )
        .await;
    assert_eq!(r["status"], "succeeded");
    assert_eq!(field(&mock, "vm", build, "VBDs"), json!([]));
    // The disk is kept, with no drive (the clone has a disk of that name
    // too, so the UUID says which).
    let scratch = mock
        .refs("vdi")
        .into_iter()
        .find(|r| {
            field(&mock, "vdi", r, "name_label") == "scratch"
                && field(&mock, "vdi", r, "VBDs") == json!([])
        })
        .expect("the detached disk");
    let scratch_uuid = field(&mock, "vdi", &scratch, "uuid");
    let msg = c
        .err(
            "vm_disk_attach",
            json!({"vm": "build-runner", "disk": "scratch", "confirm": true}),
        )
        .await;
    assert!(
        msg.contains("several attachable disks are named 'scratch'"),
        "{msg}"
    );
    c.ok(
        "vm_disk_attach",
        json!({"vm": "build-runner", "disk": scratch_uuid, "confirm": true}),
    )
    .await;
    assert_eq!(
        field(&mock, "vm", build, "VBDs").as_array().unwrap().len(),
        1
    );
    let before = mock.calls().len();
    let r = c
        .ok(
            "vm_disk_move",
            json!({"vm": "build-runner", "disk": "0", "sr": local, "confirm": true}),
        )
        .await;
    assert!(r.get("note").is_none(), "{r}");
    let calls = new_calls(&mock, before);
    assert!(
        calls
            .iter()
            .any(|m| m.contains("VDI.copy") || m.contains("VDI.pool_migrate")),
        "{calls:?}"
    );
    let moved = field(&mock, "vm", build, "VBDs")[0]
        .as_str()
        .unwrap()
        .to_owned();
    let moved = field(&mock, "vbd", &moved, "VDI")
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(field(&mock, "vdi", &moved, "SR"), LOCAL_02);
    let r = c
        .ok(
            "vm_disk_delete",
            json!({"vm": "build-runner", "disk": "scratch", "dry_run": true}),
        )
        .await;
    assert_eq!(r["destroys"], json!(["disk 'scratch'"]));
    c.ok(
        "vm_disk_delete",
        json!({"vm": "build-runner", "disk": "scratch", "confirm": true}),
    )
    .await;
    assert!(mock.record("vdi", &moved).is_none());
    assert_eq!(field(&mock, "vm", build, "VBDs"), json!([]));

    // Every disk of a halted VM to another SR.
    let r = c
        .ok(
            "vm_move_storage",
            json!({"vm": "db-01", "sr": local, "confirm": true}),
        )
        .await;
    assert!(r.get("note").is_none(), "{r}");
    let db_disk = named(&mock, "vdi", "db-01 root").expect("db-01's disk");
    assert_eq!(field(&mock, "vdi", &db_disk, "SR"), LOCAL_02);

    // Custom fields and alerts.
    c.ok(
        "set_custom_field",
        json!({"kind": "vm", "object": "db-01", "field": "Owner", "value": "ops", "confirm": true}),
    )
    .await;
    let key = format!("{}.Owner", xen_core::org::CUSTOM_FIELDS_KEY);
    assert_eq!(
        field(&mock, "vm", "OpaqueRef:vm-db", "other_config")[&key],
        "ops"
    );
    let msg = c
        .err(
            "set_custom_field",
            json!({"kind": "vm", "object": "db-01", "field": "Review", "value": "soon", "confirm": true}),
        )
        .await;
    assert!(msg.contains("is not a date"), "{msg}");
    let msg = c
        .err(
            "set_custom_field",
            json!({"kind": "vm", "object": "db-01", "field": "Colour", "value": "red", "confirm": true}),
        )
        .await;
    assert!(msg.contains("the pool has: Owner, Review"), "{msg}");
    let alerts = c.ok("list_alerts", json!({})).await;
    let uuid = alerts["alerts"][0]["uuid"].as_str().unwrap().to_owned();
    let r = c
        .ok("alert_dismiss", json!({"alerts": [uuid], "confirm": true}))
        .await;
    assert_eq!(r["status"], "succeeded");
    assert!(mock.refs("message").is_empty());
    assert_eq!(c.ok("list_alerts", json!({})).await["count"], 0);

    // Templates and deletion.
    let r = c
        .ok(
            "vm_convert_to_template",
            json!({"vm": "build-runner-2", "confirm": true}),
        )
        .await;
    assert_eq!(r["status"], "succeeded");
    assert_eq!(field(&mock, "vm", &copy, "is_a_template"), true);
    let disks = field(&mock, "vm", &debian, "VBDs")
        .as_array()
        .unwrap()
        .len();
    let r = c
        .ok(
            "vm_delete",
            json!({"vm": "new-debian", "delete_disks": true, "dry_run": true}),
        )
        .await;
    assert_eq!(r["destroys"][0], "VM 'new-debian'");
    assert!(
        r["destroys"].as_array().unwrap().len() > 1,
        "{r} ({disks} drives)"
    );
    let r = c
        .ok(
            "vm_delete",
            json!({"vm": "new-debian", "delete_disks": true, "confirm": true}),
        )
        .await;
    assert_eq!(r["deleted"], true, "{r}");
    assert!(mock.record("vm", &debian).is_none());

    // Another session does not inherit what this one made.
    let mut other = client(&mock, &everything(&mock, ""), "run-other").await;
    c.ok(
        "vm_clone",
        json!({"vm": "build-runner", "name": "second-copy", "confirm": true}),
    )
    .await;
    let msg = other
        .err("vm_start", json!({"vm": "second-copy", "confirm": true}))
        .await;
    assert!(msg.contains("is not in the write allow-list"), "{msg}");

    // The audit log has every write with its operation's end.
    let audit = c.audit_lines();
    let done: Vec<&Value> = audit
        .iter()
        .filter(|l| {
            l["outcome"] == "ok" && xen_mcp::writes::spec(l["tool"].as_str().unwrap()).is_some()
        })
        .collect();
    assert_eq!(done.len(), 14 + 12);
    assert!(
        done.iter().all(
            |l| l["detail"].as_str().unwrap().ends_with("succeeded") && l["server"].is_string()
        ),
        "{done:?}"
    );
}

/// One call of every VM tool of the new groups, aimed at `vm` (with its
/// disk at position 0), with targets the configuration allows.
fn every_vm_tool(vm: &str, sr: &str) -> Vec<(&'static str, Value)> {
    vec![
        ("vm_pause", json!({"vm": vm})),
        ("vm_unpause", json!({"vm": vm})),
        (
            "vm_set_memory",
            json!({"vm": vm, "memory_bytes": 1073741824u64}),
        ),
        ("vm_set_name_description", json!({"vm": vm, "name": "x"})),
        ("vm_cd_insert", json!({"vm": vm, "iso": "debian-12.iso"})),
        ("vm_cd_eject", json!({"vm": vm})),
        ("vm_vif_add", json!({"vm": vm, "network": "Guests VLAN 20"})),
        ("vm_vif_remove", json!({"vm": vm, "interface": "0"})),
        (
            "vm_disk_add",
            json!({"vm": vm, "sr": sr, "name": "d", "size_bytes": 1073741824u64}),
        ),
        (
            "vm_disk_attach",
            json!({"vm": vm, "disk": "hidden scratch"}),
        ),
        ("vm_disk_detach", json!({"vm": vm, "disk": "0"})),
        (
            "vm_disk_resize",
            json!({"vm": vm, "disk": "0", "size_bytes": 107374182400u64}),
        ),
        ("vm_disk_move", json!({"vm": vm, "disk": "0", "sr": sr})),
        ("vm_disk_delete", json!({"vm": vm, "disk": "0"})),
        ("vm_migrate", json!({"vm": vm, "host": "xcp-host-02"})),
        ("vm_move_storage", json!({"vm": vm, "sr": sr})),
        ("vm_clone", json!({"vm": vm, "name": "copy"})),
        ("vm_convert_to_template", json!({"vm": vm})),
        ("vm_delete", json!({"vm": vm})),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_new_tools_are_refused_by_every_rule_without_a_call() {
    let mock = MockServer::start(true).await;
    mock.set_field("host", "OpaqueRef:host-0002", "enabled", json!(true));
    let mut c = client(&mock, &everything(&mock, "destructive = true"), "refused").await;
    let before = mock.calls().len();

    // Without confirmation: every tool, before anything is looked at.
    let mut all = every_vm_tool("db-01", "NFS VM storage");
    all.extend(every_new_tool());
    all.push(("alert_dismiss", json!({"alerts": ["x"]})));
    all.push((
        "set_custom_field",
        json!({"kind": "vm", "object": "db-01", "field": "Owner"}),
    ));
    let mut seen = std::collections::BTreeSet::new();
    for (tool, args) in &all {
        seen.insert(*tool);
        let msg = c.err(tool, args.clone()).await;
        assert!(msg.contains("confirm: true"), "{tool}: {msg}");
        let mut no = args.clone();
        no["confirm"] = json!(false);
        assert!(c.err(tool, no).await.starts_with("refused:"), "{tool}");
    }
    // That was every tool that is not one from before groups.
    for spec in xen_mcp::writes::SPECS.iter().filter(|s| !s.legacy) {
        assert!(seen.contains(spec.name), "{} was not tried", spec.name);
    }

    // A VM that no list names: every VM tool.
    for (tool, mut args) in every_vm_tool("legacy-app", "NFS VM storage") {
        args["confirm"] = json!(true);
        let msg = c.err(tool, args).await;
        assert!(
            msg.contains("VM 'legacy-app' (0b0b0b0b-0000-4000-8000-000000000004) is not in the write allow-list"),
            "{tool}: {msg}"
        );
    }

    // A target that no list names: SRs, networks and hosts.
    let iso = c
        .err(
            "vm_disk_add",
            json!({"vm": "db-01", "sr": "ISO library", "name": "d", "size_bytes": 1073741824u64, "confirm": true}),
        )
        .await;
    assert!(
        iso.contains("SR 'ISO library'")
            && iso.contains("is not in `[writes.allow_targets]` (srs)"),
        "{iso}"
    );
    for (tool, args) in [
        (
            "vm_disk_move",
            json!({"vm": "db-01", "disk": "0", "sr": "ISO library"}),
        ),
        (
            "vm_move_storage",
            json!({"vm": "db-01", "sr": "ISO library"}),
        ),
        (
            "vm_clone",
            json!({"vm": "db-01", "name": "c", "sr": "ISO library"}),
        ),
        (
            "vm_create_from_template",
            json!({"template": "Debian Bookworm 12", "name": "n", "sr": "ISO library"}),
        ),
    ] {
        let mut args = args;
        args["confirm"] = json!(true);
        let msg = c.err(tool, args).await;
        assert!(
            msg.contains("is not in `[writes.allow_targets]` (srs)"),
            "{tool}: {msg}"
        );
    }
    // Two SRs are named "Local storage": the name says neither.
    let msg = c
        .err(
            "vm_disk_move",
            json!({"vm": "db-01", "disk": "0", "sr": "Local storage", "confirm": true}),
        )
        .await;
    assert!(
        msg.contains("several SRs are named 'Local storage'"),
        "{msg}"
    );
    for (tool, args) in [
        (
            "vm_vif_add",
            json!({"vm": "db-01", "network": "Storage network"}),
        ),
        (
            "vm_create_from_template",
            json!({"template": "Debian Bookworm 12", "name": "n", "sr": "NFS VM storage", "networks": ["Storage network"]}),
        ),
    ] {
        let mut args = args;
        args["confirm"] = json!(true);
        let msg = c.err(tool, args).await;
        assert!(
            msg.contains("network 'Storage network'") && msg.contains("(networks)"),
            "{tool}: {msg}"
        );
    }
    for (tool, args) in [
        ("vm_migrate", json!({"vm": "web-01", "host": "xcp-host-01"})),
        (
            "vm_create_from_template",
            json!({"template": "Debian Bookworm 12", "name": "n", "sr": "NFS VM storage", "host": "xcp-host-01"}),
        ),
    ] {
        let mut args = args;
        args["confirm"] = json!(true);
        let msg = c.err(tool, args).await;
        assert!(
            msg.contains("host 'xcp-host-01'") && msg.contains("(hosts)"),
            "{tool}: {msg}"
        );
    }
    // A halted VM's disk can be attached elsewhere: not the disk of a VM
    // that no list names, whatever its SR.
    let msg = c
        .err(
            "vm_disk_attach",
            json!({"vm": "build-runner", "disk": "legacy-app disk", "confirm": true}),
        )
        .await;
    assert!(
        msg.contains("belongs to 'legacy-app', which the write rules do not allow"),
        "{msg}"
    );

    // Allowed, but not offered now: the window's rules.
    for (tool, args, text) in [
        (
            "vm_pause",
            json!({"vm": "db-01"}),
            "pause is not possible for 'db-01' now",
        ),
        (
            "vm_unpause",
            json!({"vm": "web-01"}),
            "unpause is not possible",
        ),
        ("vm_cd_eject", json!({"vm": "db-01"}), "has no DVD drive"),
        (
            "vm_vif_remove",
            json!({"vm": "build-runner", "interface": "0"}),
            "has no interface",
        ),
        (
            "vm_disk_detach",
            json!({"vm": "build-runner", "disk": "0"}),
            "no disk has",
        ),
        (
            "vm_disk_resize",
            json!({"vm": "db-01", "disk": "0", "size_bytes": 1073741824u64}),
            "a disk can only grow",
        ),
        (
            "vm_disk_move",
            json!({"vm": "db-01", "disk": "0", "sr": "NFS VM storage"}),
            "cannot move to SR 'NFS VM storage'",
        ),
        (
            "vm_disk_add",
            json!({"vm": "db-01", "sr": "NFS VM storage", "name": "big", "size_bytes": 9007199254740992u64}),
            "does not fit",
        ),
        (
            "vm_migrate",
            json!({"vm": "db-01", "host": "xcp-host-02"}),
            "is not possible for 'db-01' now",
        ),
        (
            "vm_move_storage",
            json!({"vm": "web-01", "sr": "NFS VM storage"}),
            "is running: move its disks one at a time",
        ),
        (
            "vm_clone",
            json!({"vm": "web-01", "name": "c"}),
            "a copy is not possible for 'web-01'",
        ),
        (
            "vm_convert_to_template",
            json!({"vm": "web-01"}),
            "is not possible for 'web-01' now",
        ),
        (
            "vm_delete",
            json!({"vm": "web-01"}),
            "deletion is not possible for 'web-01' now",
        ),
        (
            "vm_disk_delete",
            json!({"vm": "web-01", "disk": "0"}),
            "is Running: a disk is deleted only while its VM is halted",
        ),
        (
            "vm_set_memory",
            json!({"vm": "db-01", "memory_bytes": 8589934592u64}),
            "nothing would change",
        ),
        (
            "vm_set_memory",
            json!({"vm": "db-01", "dynamic_min_bytes": 1u64, "dynamic_max_bytes": 8589934592u64}),
            "the memory must satisfy",
        ),
        (
            "vm_set_memory",
            json!({"vm": "db-01", "memory_bytes": 1u64, "dynamic_min_bytes": 1u64}),
            "give memory_bytes (a fixed amount), or",
        ),
        (
            "vm_vif_add",
            json!({"vm": "db-01", "network": "Guests VLAN 20", "mac": "02:00:00:00:0a:01"}),
            "is already used by 'web-01'",
        ),
        (
            "vm_vif_add",
            json!({"vm": "db-01", "network": "Guests VLAN 20", "mac": "nonsense"}),
            "is not a MAC address",
        ),
        (
            "vm_create_from_template",
            json!({"template": "Debian Bookworm 12", "name": "n"}),
            "makes new disks: 'sr' says where",
        ),
        (
            "vm_create_from_template",
            json!({"template": "web-01", "name": "n"}),
            "no template has",
        ),
        (
            "set_tags",
            json!({"kind": "vm", "object": "db-01", "remove": ["nope"]}),
            "nothing would change",
        ),
        (
            "set_tags",
            json!({"kind": "disk", "object": "x", "add": ["a"]}),
            "'kind' must be one of",
        ),
        (
            "set_folder",
            json!({"kind": "vm", "object": "db-01"}),
            "nothing would change",
        ),
        (
            "alert_dismiss",
            json!({"alerts": ["no-such-alert"]}),
            "no alert has the UUID",
        ),
    ] {
        let mut args = args;
        args["confirm"] = json!(true);
        let msg = c.err(tool, args).await;
        assert!(msg.contains(text), "{tool}: {msg}");
    }
    // A running VM's maximum changes with a restart: asked for by name.
    let msg = c
        .err(
            "vm_set_memory",
            json!({"vm": "web-01", "memory_bytes": 8589934592u64, "confirm": true}),
        )
        .await;
    assert!(msg.contains("allow_reboot: true"), "{msg}");
    let r = c
        .ok(
            "vm_set_memory",
            json!({"vm": "web-01", "memory_bytes": 8589934592u64, "allow_reboot": true, "dry_run": true}),
        )
        .await;
    assert!(
        r["would"].as_str().unwrap().contains("shutting it down"),
        "{r}"
    );
    assert!(
        r["calls"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m == "vm.clean_shutdown"),
        "{r}"
    );

    assert_eq!(
        new_calls(&mock, before),
        Vec::<String>::new(),
        "no call reached the server"
    );
    let audit = c.audit_lines();
    assert!(
        audit
            .iter()
            .filter(|l| xen_mcp::writes::spec(l["tool"].as_str().unwrap()).is_some())
            .all(|l| l["outcome"] != "ok"),
        "{audit:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restricted_role_is_refused_by_every_new_tool() {
    let mock = MockServer::start(true).await;
    mock.set_field("host", "OpaqueRef:host-0002", "enabled", json!(true));
    mock.create_message(
        "HA_STATEFILE_LOST",
        1,
        "Pool",
        "5a0e3b3c-0000-4000-8000-000000000001",
        "x",
    );
    let store = store_for(&mock, "read-only-user", "read-only-password", true);
    let mut c = Client::start(
        store,
        config(&everything(&mock, "destructive = true")),
        "roles",
    )
    .await;
    c.wait_connected().await;
    let alert = c.ok("list_alerts", json!({})).await["alerts"][0]["uuid"].clone();
    let before = mock.calls().len();
    let mut calls = every_new_tool();
    calls.push(("vm_unpause", json!({"vm": "web-01"})));
    calls.push(("vm_disk_detach", json!({"vm": "db-01", "disk": "0"})));
    calls.push((
        "vm_disk_attach",
        json!({"vm": "build-runner", "disk": "hidden scratch"}),
    ));
    calls.push(("vm_disk_delete", json!({"vm": "db-01", "disk": "0"})));
    calls.push((
        "vm_disk_move",
        json!({"vm": "db-01", "disk": "0", "sr": field(&mock, "sr", LOCAL_02, "uuid")}),
    ));
    calls.push((
        "vm_move_storage",
        json!({"vm": "db-01", "sr": field(&mock, "sr", LOCAL_02, "uuid")}),
    ));
    calls.push(("vm_convert_to_template", json!({"vm": "db-01"})));
    calls.push(("vm_delete", json!({"vm": "db-01"})));
    calls.push(("alert_dismiss", json!({"alerts": [alert]})));
    let mut refused = 0;
    for (tool, mut args) in calls {
        args["confirm"] = json!(true);
        let msg = c.err(tool, args).await;
        // The window would not offer two of them in this state at all;
        // every other one stops at the role.
        if msg.contains("the user read-only-user is not allowed to do this") {
            refused += 1;
        } else {
            assert!(
                msg.contains("is not possible") || msg.contains("no attachable disk"),
                "{tool}: {msg}"
            );
        }
    }
    assert!(refused >= 20, "{refused}");
    assert_eq!(new_calls(&mock, before), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tags_allow_vms_and_cannot_be_given_by_the_tools() {
    let mock = MockServer::start(true).await;
    mock.set_field("vm", "OpaqueRef:vm-legacy", "tags", json!(["mcp-managed"]));
    let text = format!(
        r#"
[writes]
enabled = true
groups = ["lifecycle", "provisioning", "organization", "config"]
[writes.allow_tags]
"{address}" = ["mcp-managed"]
"#,
        address = mock.address()
    );
    let mut c = client(&mock, &text, "tags").await;
    // The tag allows the VM; a VM without it is not allowed.
    let r = c
        .ok("vm_resume", json!({"vm": "legacy-app", "dry_run": true}))
        .await;
    assert_eq!(r["objects"][0]["name"], "legacy-app");
    let msg = c
        .err("vm_start", json!({"vm": "build-runner", "confirm": true}))
        .await;
    assert!(msg.contains("is not in the write allow-list"), "{msg}");
    // The tools cannot hand the tag out, nor take it away.
    let before = mock.calls().len();
    for args in [
        json!({"kind": "vm", "object": "build-runner", "add": ["mcp-managed"]}),
        json!({"kind": "vm", "object": "legacy-app", "remove": ["mcp-managed"]}),
        json!({"kind": "host", "object": "xcp-host-01", "add": ["x", "mcp-managed"]}),
    ] {
        let mut args = args;
        args["confirm"] = json!(true);
        let msg = c.err("set_tags", args).await;
        assert!(
            msg.contains("decides which VMs the write tools may touch"),
            "{msg}"
        );
    }
    assert_eq!(new_calls(&mock, before), Vec::<String>::new());
    // Other tags on any object, the allow tag kept.
    c.ok(
        "set_tags",
        json!({"kind": "vm", "object": "legacy-app", "add": ["old"], "confirm": true}),
    )
    .await;
    assert_eq!(
        field(&mock, "vm", "OpaqueRef:vm-legacy", "tags"),
        json!(["mcp-managed", "old"])
    );
    c.ok(
        "set_tags",
        json!({"kind": "host", "object": "xcp-host-01", "add": ["rack-3"], "confirm": true}),
    )
    .await;
    assert_eq!(
        field(&mock, "host", "OpaqueRef:host-0001", "tags"),
        json!(["rack-3"])
    );
    c.ok(
        "set_folder",
        json!({"kind": "pool", "folder": "Lab", "confirm": true}),
    )
    .await;
    // A full copy names an SR, and this server has no targets.
    let msg = c
        .err(
            "vm_clone",
            json!({"vm": "legacy-app", "name": "c", "sr": "NFS VM storage", "confirm": true}),
        )
        .await;
    assert!(
        msg.contains("has no `[writes.allow_targets]` entry"),
        "{msg}"
    );
    mock.set_field("vm", "OpaqueRef:vm-build", "tags", json!(["mcp-managed"]));
    // (The cache learns of the tag a moment later.)
    let mut tries = 0;
    let r = loop {
        let (error, value) = c
            .call(
                "vm_clone",
                json!({"vm": "build-runner", "name": "tagged-copy", "confirm": true}),
            )
            .await;
        if !error {
            break value;
        }
        tries += 1;
        assert!(tries < 50, "{value}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert_eq!(r["tagged"], "mcp-managed", "{r}");
    let copy = named(&mock, "vm", "tagged-copy").unwrap();
    assert!(
        field(&mock, "vm", &copy, "tags")
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "mcp-managed")
    );
    // So another session may manage it too.
    let mut other = client(&mock, &text, "tags-other").await;
    let r = other
        .ok("vm_start", json!({"vm": "tagged-copy", "dry_run": true}))
        .await;
    assert_eq!(r["objects"][0]["name"], "tagged-copy");
}
