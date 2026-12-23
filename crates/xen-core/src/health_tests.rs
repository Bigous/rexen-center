use std::collections::HashMap;

use serde_json::{Value, json};

use super::*;
use crate::load::{ClockReading, Figure, ObjectLoad};

/// 2026-11-25T12:00:00Z.
const NOW: i64 = 1_795_608_000;
const GIB: i64 = 1 << 30;

fn lab() -> Value {
    xapi_mock::fixture_records()
}

fn model(db: &Value) -> ConnectionModel {
    ConnectionModel::from_database(db)
}

fn run_with(m: &ConnectionModel, s: &HealthSettings, load: Option<&LoadData>) -> Vec<Finding> {
    findings(Input {
        model: m,
        settings: s,
        now: NOW,
        load,
        backed_up: &HashSet::new(),
    })
}

fn run(m: &ConnectionModel) -> Vec<Finding> {
    run_with(m, &HealthSettings::default(), None)
}

/// The statements of one check.
fn of(found: &[Finding], check: Check) -> Vec<String> {
    found
        .iter()
        .filter(|f| f.check == check)
        .map(Finding::statement_en)
        .collect()
}

fn of_db(db: &Value, check: Check) -> Vec<String> {
    of(&run(&model(db)), check)
}

fn rec<'a>(db: &'a mut Value, class: &str, id: &str) -> &'a mut Value {
    &mut db[class][format!("OpaqueRef:{id}")]
}

fn copy(db: &mut Value, class: &str, from: &str, to: &str, changes: Value) {
    let mut r = rec(db, class, from).clone();
    assert!(r.is_object(), "{class} {from}");
    for (k, v) in changes.as_object().unwrap() {
        r[k] = v.clone();
    }
    db[class][format!("OpaqueRef:{to}")] = r;
}

fn host_ref(n: u32) -> Ref<Host> {
    Ref::new(format!("OpaqueRef:host-000{n}"))
}

fn cpu(average: f64) -> ObjectLoad {
    ObjectLoad {
        cpu: Some(Figure {
            average,
            peak: average,
        }),
        ..ObjectLoad::default()
    }
}

#[test]
fn the_lab_pool_gives_the_expected_findings() {
    let found = run(&model(&lab()));
    let got: Vec<(Severity, &str, String)> = found
        .iter()
        .map(|f| (f.severity, f.check.id(), f.statement_en()))
        .collect();
    let expected = [
        (
            Severity::Error,
            "sr_broken",
            "'ISO library' is not connected on 'xcp-host-02'.",
        ),
        (
            Severity::Warning,
            "host_disabled",
            "'xcp-host-02' is in maintenance mode.",
        ),
        (
            Severity::Information,
            "not_mobile",
            "'web-01' cannot be migrated off 'xcp-host-01': its disk 'web-01 root' is on local storage.",
        ),
    ];
    let expected: Vec<_> = expected
        .iter()
        .map(|(s, c, t)| (*s, *c, (*t).to_owned()))
        .collect();
    assert_eq!(got, expected);
    assert_eq!(counts(&found), [1, 1, 1]);
    assert_eq!(
        found[0].fixes,
        [Fix::RepairSr(Ref::new("OpaqueRef:sr-iso"))]
    );
    assert_eq!(found[1].fixes, [Fix::ExitMaintenance(host_ref(2))]);
    assert_eq!(
        found[2].fixes,
        [Fix::MoveDisk(Ref::new("OpaqueRef:vdi-web-root"))]
    );
}

#[test]
fn a_real_shaped_server_gives_no_nonsense() {
    let m = model(&xapi_mock::capture_records());
    let mut settings = HealthSettings::default();
    settings.set_on(Check::NoSchedule, true);
    for f in run_with(&m, &settings, None) {
        let text = f.statement_en();
        assert!(!text.contains('{') && !text.contains("NaN"), "{text}");
        assert!(!f.why_en().contains('{'), "{}", f.why_en());
        // A standalone server: nothing about pools.
        assert!(
            !matches!(
                f.check,
                Check::HostVersions | Check::NotMobile | Check::ManagementNic | Check::HaTolerance
            ),
            "{text}"
        );
    }
}

#[test]
fn an_empty_model_has_no_findings() {
    assert_eq!(run(&ConnectionModel::default()), []);
    assert_eq!(
        run_with(
            &ConnectionModel::default(),
            &HealthSettings::default(),
            Some(&LoadData::default())
        ),
        []
    );
}

#[test]
fn every_check_has_its_texts_and_ids_are_unique() {
    let mut ids = HashSet::new();
    for c in Check::ALL.iter().copied() {
        assert!(ids.insert(c.id()));
        assert_eq!(Check::from_id(c.id()), Some(c));
        assert_ne!(c.title_key(), c.id());
        assert_ne!(c.why_key(), c.id());
    }
    let mut keys = HashSet::new();
    for (k, t) in TEXTS {
        assert!(keys.insert(k), "{k} twice");
        assert!(!t.is_empty());
    }
}

#[test]
fn cpu_load_needs_figures_and_follows_the_threshold() {
    let m = model(&lab());
    let host = &m.hosts[&host_ref(1)];
    let mut load = LoadData::default();
    let with =
        |load: &LoadData, s: &HealthSettings| of(&run_with(&m, s, Some(load)), Check::HostCpu);
    let s = HealthSettings::default();
    assert!(with(&load, &s).is_empty(), "no figures, no finding");
    load.objects.insert(host.uuid.clone(), cpu(0.79));
    assert!(with(&load, &s).is_empty());
    load.objects.insert(host.uuid.clone(), cpu(0.86));
    assert_eq!(
        with(&load, &s),
        ["The CPUs of 'xcp-host-01' averaged 86% over the last 15 minutes."]
    );
    let raised = HealthSettings {
        cpu_percent: 90,
        ..HealthSettings::default()
    };
    assert!(with(&load, &raised).is_empty(), "at once");
}

#[test]
fn free_memory_of_a_server() {
    let mut db = lab();
    assert!(of_db(&db, Check::HostMemory).is_empty());
    // 32 GB, 2 of the control domain: web-01 takes 28.
    rec(&mut db, "vm_metrics", "vm-metrics-web")["memory_actual"] = json!(28 * GIB);
    assert_eq!(
        of_db(&db, Check::HostMemory),
        ["'xcp-host-01' has 1.9 GB of memory free (6% of 32 GB)."]
    );
    rec(&mut db, "host", "host-0001")["metrics"] = json!("OpaqueRef:NULL");
    assert!(of_db(&db, Check::HostMemory).is_empty(), "no metrics");
}

#[test]
fn control_domain_memory() {
    let m = model(&lab());
    let dom0 = &m.vms[&Ref::new("OpaqueRef:vm-dom0-01")];
    let run = |free: Option<f64>| {
        let mut load = LoadData::default();
        load.objects.insert(
            dom0.uuid.clone(),
            ObjectLoad {
                internal_free: free,
                ..ObjectLoad::default()
            },
        );
        of(
            &run_with(&m, &HealthSettings::default(), Some(&load)),
            Check::Dom0Memory,
        )
    };
    assert!(run(None).is_empty());
    assert!(run(Some(GIB as f64)).is_empty());
    let expected =
        ["The control domain of 'xcp-host-01' has 100 MB of its 2 GB of memory free (5%)."];
    let low = 100.0 * 1024.0 * 1024.0;
    assert_eq!(run(Some(low)), expected, "bytes");
    assert_eq!(run(Some(low / 1024.0)), expected, "KiB");
}

#[test]
fn versions_that_differ() {
    let mut db = lab();
    assert!(of_db(&db, Check::HostVersions).is_empty());
    rec(&mut db, "host", "host-0002")["software_version"]["product_version"] = json!("8.2.1");
    // A key only one server reports says nothing.
    rec(&mut db, "host", "host-0002")["software_version"]["xen"] = json!("4.17.5-4");
    assert_eq!(
        of_db(&db, Check::HostVersions),
        [
            "The servers of 'Lab Pool' do not run the same software: XCP-ng 8.3.0 on xcp-host-01, XCP-ng 8.2.1 on xcp-host-02."
        ]
    );
    rec(&mut db, "host", "host-0001")["software_version"]["xen"] = json!("4.17.5-6");
    assert!(of_db(&db, Check::HostVersions)[0].contains("Xen 4.17.5-6 on xcp-host-01"));
}

#[test]
fn a_disabled_server_and_since_when() {
    let mut db = lab();
    let m = model(&db);
    let mut s = HealthSettings::default();
    s.seen = s.note_seen(&m, NOW - 3 * DAY).unwrap();
    assert_eq!(
        of(&run_with(&m, &s, None), Check::HostDisabled),
        ["'xcp-host-02' has been in maintenance mode since at least Nov 22, 2026."]
    );
    // Not long enough yet, or not known.
    s.disabled_days = 5;
    assert!(of(&run_with(&m, &s, None), Check::HostDisabled).is_empty());
    s.disabled_days = 2;
    assert_eq!(of(&run_with(&m, &s, None), Check::HostDisabled).len(), 1);
    s.seen.clear();
    assert!(of(&run_with(&m, &s, None), Check::HostDisabled).is_empty());
    // Disabled without the maintenance flag.
    rec(&mut db, "host", "host-0002")["other_config"] = json!({});
    assert_eq!(
        of_db(&db, Check::HostDisabled),
        ["'xcp-host-02' is disabled: no VM can start on it."]
    );
    // One that is down is not "disabled".
    rec(&mut db, "host_metrics", "host-metrics-02")["live"] = json!(false);
    assert!(of_db(&db, Check::HostDisabled).is_empty());
}

#[test]
fn what_was_seen_is_forgotten_when_it_is_over() {
    let mut db = lab();
    let mut s = HealthSettings::default();
    let first = s.note_seen(&model(&db), 100).unwrap();
    assert!(first.keys().any(|k| k.starts_with("host_disabled:")));
    assert!(first.keys().any(|k| k.starts_with("halted_vm:")));
    s.seen = first;
    s.seen.insert(
        "host_disabled:elsewhere".into(),
        Seen {
            since: 5,
            pool: "another pool".into(),
        },
    );
    assert_eq!(s.note_seen(&model(&db), 200), None, "nothing new");
    rec(&mut db, "host", "host-0002")["enabled"] = json!(true);
    let later = s.note_seen(&model(&db), 300).unwrap();
    assert!(later.contains_key("host_disabled:elsewhere"));
    assert_eq!(
        later
            .keys()
            .filter(|k| k.starts_with("host_disabled:"))
            .count(),
        1
    );
    assert!(later.values().all(|s| s.since != 300), "kept their dates");
}

#[test]
fn clocks_that_differ_beyond_what_was_measured() {
    let m = model(&lab());
    let run = |a: Option<f64>, b: Option<f64>, uncertainty: f64| {
        let clocks: HashMap<_, _> = [(1, a), (2, b)]
            .into_iter()
            .filter_map(|(n, o)| {
                Some((
                    host_ref(n),
                    ClockReading {
                        offset: o?,
                        uncertainty,
                    },
                ))
            })
            .collect();
        let load = LoadData {
            clocks,
            ..LoadData::default()
        };
        of(
            &run_with(&m, &HealthSettings::default(), Some(&load)),
            Check::HostClock,
        )
    };
    assert!(run(Some(0.0), Some(4.0), 0.5).is_empty());
    // This computer's own error cancels out.
    assert!(run(Some(3600.0), Some(3600.0), 0.5).is_empty());
    assert_eq!(
        run(Some(0.0), Some(-42.0), 0.5),
        ["The clock of 'xcp-host-02' is 42 seconds behind that of the coordinator 'xcp-host-01'."]
    );
    assert!(run(Some(0.0), Some(8.0), 2.0).is_empty(), "too uncertain");
    assert!(run(None, Some(42.0), 0.5).is_empty());
    assert!(run(Some(0.0), None, 0.5).is_empty());
}

#[test]
fn certificates_near_and_past_their_end() {
    let mut db = lab();
    assert!(of_db(&db, Check::HostCertificate).is_empty());
    rec(&mut db, "certificate", "cert-host-01")["not_after"] = json!("20261205T12:00:00Z");
    rec(&mut db, "certificate", "cert-host-02")["not_after"] = json!("20261101T00:00:00Z");
    let found = run(&model(&db));
    let got: Vec<_> = found
        .iter()
        .filter(|f| f.check == Check::HostCertificate)
        .map(|f| (f.severity, f.statement_en()))
        .collect();
    assert_eq!(
        got,
        [
            (
                Severity::Error,
                "The certificate of 'xcp-host-02' expired on Nov 1, 2026.".to_owned()
            ),
            (
                Severity::Warning,
                "The certificate of 'xcp-host-01' expires on Dec 5, 2026 (10 days left)."
                    .to_owned()
            ),
        ]
    );
    // XCP-ng 8.2 has no Certificate records.
    db["certificate"] = json!({});
    assert!(of_db(&db, Check::HostCertificate).is_empty());
}

#[test]
fn storage_use_and_overcommitment() {
    let mut db = lab();
    let size = 2_199_023_255_552i64;
    let sr = |db: &mut Value, used: i64| {
        rec(db, "sr", "sr-nfs")["physical_utilisation"] = json!(size / 100 * used);
    };
    sr(&mut db, 80);
    assert!(of_db(&db, Check::SrUsage).is_empty());
    sr(&mut db, 85);
    let found = run(&model(&db));
    let f = found.iter().find(|f| f.check == Check::SrUsage).unwrap();
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(
        f.statement_en(),
        "'NFS VM storage' is 85% full: 307.2 GB of 2 TB left."
    );
    sr(&mut db, 95);
    let found = run(&model(&db));
    let f = found.iter().find(|f| f.check == Check::SrUsage).unwrap();
    assert_eq!(f.severity, Severity::Error);
    // An ISO library may be full, and an SR may not know its size.
    rec(&mut db, "sr", "sr-iso")["physical_utilisation"] = json!(107374182400i64);
    rec(&mut db, "sr", "sr-nfs")["physical_size"] = json!(-1);
    assert!(of_db(&db, Check::SrUsage).is_empty());

    let mut db = lab();
    assert!(of_db(&db, Check::SrOvercommit).is_empty());
    rec(&mut db, "sr", "sr-nfs")["virtual_allocation"] = json!(size * 5 / 2);
    assert_eq!(
        of_db(&db, Check::SrOvercommit),
        ["The virtual disks of 'NFS VM storage' may grow to 5 TB, 2.5 times its size of 2 TB."]
    );
    // A thick SR takes its space at once.
    rec(&mut db, "sr", "sr-nfs")["type"] = json!("lvmoiscsi");
    assert!(of_db(&db, Check::SrOvercommit).is_empty());
}

#[test]
fn unplugged_storage() {
    let mut db = lab();
    rec(&mut db, "pbd", "pbd-iso-02")["currently_attached"] = json!(true);
    assert!(of_db(&db, Check::SrBroken).is_empty());
    rec(&mut db, "pbd", "pbd-nfs-01")["currently_attached"] = json!(false);
    rec(&mut db, "pbd", "pbd-nfs-02")["currently_attached"] = json!(false);
    assert_eq!(
        of_db(&db, Check::SrBroken),
        ["'NFS VM storage' is not connected on any server."]
    );
    // Detached on purpose: no PBD at all.
    rec(&mut db, "sr", "sr-nfs")["PBDs"] = json!([]);
    assert!(of_db(&db, Check::SrBroken).is_empty());
}

#[test]
fn no_default_storage_offers_the_shared_one_first() {
    let mut db = lab();
    assert!(of_db(&db, Check::DefaultSr).is_empty());
    rec(&mut db, "pool", "pool-0001")["default_SR"] = json!("OpaqueRef:NULL");
    let found = run(&model(&db));
    let f = found.iter().find(|f| f.check == Check::DefaultSr).unwrap();
    assert_eq!(
        f.statement_en(),
        "'Lab Pool' has no default storage repository."
    );
    assert_eq!(
        f.fixes.first(),
        Some(&Fix::SetDefaultSr(Ref::new("OpaqueRef:sr-nfs")))
    );
    assert!(
        !f.fixes
            .contains(&Fix::SetDefaultSr(Ref::new("OpaqueRef:sr-iso")))
    );
}

#[test]
fn disks_attached_to_nothing() {
    let mut db = lab();
    // The hidden scratch disk and the ISOs do not count.
    assert!(of_db(&db, Check::OrphanDisks).is_empty());
    rec(&mut db, "vdi", "vdi-hidden")["other_config"] = json!({});
    assert_eq!(
        of_db(&db, Check::OrphanDisks),
        ["'NFS VM storage' has a virtual disk attached to no VM, holding 4 GB: 'hidden scratch'."]
    );
    for t in ["ha_statefile", "redo_log", "metadata", "suspend"] {
        rec(&mut db, "vdi", "vdi-hidden")["type"] = json!(t);
        assert!(of_db(&db, Check::OrphanDisks).is_empty(), "{t}");
    }
    rec(&mut db, "vdi", "vdi-hidden")["type"] = json!("user");
    let mut ids = vec![json!("OpaqueRef:vdi-hidden")];
    for i in 0..11 {
        let id = format!("vdi-extra-{i}");
        copy(
            &mut db,
            "vdi",
            "vdi-hidden",
            &id,
            json!({"uuid": format!("extra-{i}"), "name_label": format!("extra {i}")}),
        );
        ids.push(json!(format!("OpaqueRef:{id}")));
    }
    rec(&mut db, "sr", "sr-nfs")["VDIs"] = json!(ids);
    let text = &of_db(&db, Check::OrphanDisks)[0];
    assert!(text.contains("12 virtual disks"), "{text}");
    assert!(text.ends_with("'extra 9', and 2 more."), "{text}");

    // With an age, only those seen for that long.
    let m = model(&db);
    let mut s = HealthSettings {
        orphan_days: 7,
        ..HealthSettings::default()
    };
    assert!(of(&run_with(&m, &s, None), Check::OrphanDisks).is_empty());
    s.seen = s.note_seen(&m, NOW - 8 * DAY).unwrap();
    assert_eq!(of(&run_with(&m, &s, None), Check::OrphanDisks).len(), 1);
}

#[test]
fn multipath_with_paths_down() {
    let mut db = lab();
    let set = |db: &mut Value, config: Value| {
        rec(db, "pbd", "pbd-nfs-01")["other_config"] = config;
    };
    set(
        &mut db,
        json!({"multipathed": "true", "mpath-3600a": "[4, 4]", "iscsi_sessions": "4"}),
    );
    assert!(of_db(&db, Check::Multipath).is_empty());
    set(
        &mut db,
        json!({"multipathed": "true", "mpath-3600a": "[4, 4]", "mpath-3600b": "[2, 4]"}),
    );
    assert_eq!(
        of_db(&db, Check::Multipath),
        ["'NFS VM storage' has only 2 of 4 paths up on 'xcp-host-01'."]
    );
    set(
        &mut db,
        json!({"multipathed": "true", "mpath-3600a": "[0, 4]"}),
    );
    assert_eq!(
        of_db(&db, Check::Multipath),
        ["'NFS VM storage' has no path up on 'xcp-host-01' (of 4)."]
    );
    // Without multipath, or with something unreadable, nothing.
    set(&mut db, json!({"mpath-3600a": "[0, 4]"}));
    assert!(of_db(&db, Check::Multipath).is_empty());
    set(&mut db, json!({"multipathed": "true", "mpath-3600a": "?"}));
    assert!(of_db(&db, Check::Multipath).is_empty());
}

/// Bonds eth0 and eth1 of the first server; the bond manages it.
fn with_bond(db: &mut Value) {
    copy(
        db,
        "pif",
        "pif-01-eth0",
        "pif-01-bond0",
        json!({
            "uuid": "bond-pif", "device": "bond0", "physical": false,
            "metrics": "OpaqueRef:NULL", "bond_master_of": ["OpaqueRef:bond-1"],
        }),
    );
    for n in ["pif-01-eth0", "pif-01-eth1"] {
        rec(db, "pif", n)["bond_slave_of"] = json!("OpaqueRef:bond-1");
        rec(db, "pif", n)["management"] = json!(false);
    }
    rec(db, "host", "host-0001")["PIFs"] = json!([
        "OpaqueRef:pif-01-eth0",
        "OpaqueRef:pif-01-eth1",
        "OpaqueRef:pif-01-bond0"
    ]);
    db["bond"] = json!({"OpaqueRef:bond-1": {
        "uuid": "bond-1", "master": "OpaqueRef:pif-01-bond0",
        "slaves": ["OpaqueRef:pif-01-eth0", "OpaqueRef:pif-01-eth1"],
        "mode": "balance-slb", "links_up": 2,
    }});
    for n in ["pifm-01-eth0", "pifm-01-eth1"] {
        rec(db, "pif_metrics", n)["carrier"] = json!(true);
    }
}

#[test]
fn bonds_missing_a_link() {
    let mut db = lab();
    with_bond(&mut db);
    assert!(of_db(&db, Check::BondLink).is_empty());
    rec(&mut db, "pif_metrics", "pifm-01-eth1")["carrier"] = json!(false);
    let found = run(&model(&db));
    let f = found.iter().find(|f| f.check == Check::BondLink).unwrap();
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(f.fixes, [Fix::OpenNics(host_ref(1))]);
    assert!(
        f.statement_en()
            .ends_with("of 'xcp-host-01' has no link on NIC 1."),
        "{}",
        f.statement_en()
    );
    rec(&mut db, "pif_metrics", "pifm-01-eth0")["carrier"] = json!(false);
    let found = run(&model(&db));
    let f = found.iter().find(|f| f.check == Check::BondLink).unwrap();
    assert_eq!(f.severity, Severity::Error);
    // Links the server says nothing about are not down.
    db["pif_metrics"] = json!({});
    assert!(of_db(&db, Check::BondLink).is_empty());
}

fn ha_on(db: &mut Value, ntol: i64, plan: i64) {
    let pool = rec(db, "pool", "pool-0001");
    pool["ha_enabled"] = json!(true);
    pool["ha_host_failures_to_tolerate"] = json!(ntol);
    pool["ha_plan_exists_for"] = json!(plan);
}

#[test]
fn a_single_management_nic_matters_with_ha() {
    let mut db = lab();
    assert!(of_db(&db, Check::ManagementNic).is_empty());
    ha_on(&mut db, 1, 1);
    assert_eq!(of_db(&db, Check::ManagementNic).len(), 2);
    with_bond(&mut db);
    assert_eq!(
        of_db(&db, Check::ManagementNic),
        ["The management interface of 'xcp-host-02' is on a single NIC (NIC 0)."]
    );
}

#[test]
fn old_snapshots_that_no_schedule_took() {
    let mut db = lab();
    assert!(of_db(&db, Check::OldSnapshots).is_empty(), "24 days");
    rec(&mut db, "vm", "vm-web-snap")["snapshot_time"] = json!("20261001T10:30:00Z");
    let found = run(&model(&db));
    let f = found
        .iter()
        .find(|f| f.check == Check::OldSnapshots)
        .unwrap();
    assert_eq!(
        f.statement_en(),
        "'web-01' has a snapshot older than 30 days, holding 10 GB."
    );
    assert_eq!(f.fixes, [Fix::OpenSnapshots(Ref::new("OpaqueRef:vm-web"))]);
    rec(&mut db, "vm", "vm-web-snap")["is_vmss_snapshot"] = json!(true);
    assert!(of_db(&db, Check::OldSnapshots).is_empty());
    rec(&mut db, "vm", "vm-web-snap")["is_vmss_snapshot"] = json!(false);
    rec(&mut db, "vm", "vm-web-snap")["snapshot_time"] = json!("19700101T00:00:00Z");
    assert!(of_db(&db, Check::OldSnapshots).is_empty(), "no date");
}

#[test]
fn guest_tools_missing_or_old() {
    let mut db = lab();
    assert!(of_db(&db, Check::GuestTools).is_empty());
    let gm = |db: &mut Value, k: &str, v: Value| {
        rec(db, "vm_guest_metrics", "vm-guest-metrics-web")[k] = v;
    };
    gm(&mut db, "PV_drivers_up_to_date", json!(false));
    assert_eq!(
        of_db(&db, Check::GuestTools),
        ["'web-01' runs an old version of the guest tools (8.3)."]
    );
    gm(&mut db, "PV_drivers_version", json!({}));
    assert_eq!(
        of_db(&db, Check::GuestTools),
        ["'web-01' runs without the guest tools."]
    );
    // Just started: it may still report.
    rec(&mut db, "vm_metrics", "vm-metrics-web")["start_time"] = json!("20261125T11:59:30Z");
    assert!(of_db(&db, Check::GuestTools).is_empty());
    rec(&mut db, "vm", "vm-web")["guest_metrics"] = json!("OpaqueRef:NULL");
    assert!(of_db(&db, Check::GuestTools).is_empty(), "not known");
}

#[test]
fn vms_tied_to_their_server() {
    let mut db = lab();
    rec(&mut db, "vdi", "vdi-web-root")["SR"] = json!("OpaqueRef:sr-nfs");
    assert!(
        of_db(&db, Check::NotMobile).is_empty(),
        "shared ISO library"
    );
    // An ISO on a server's own storage is an oversight.
    rec(&mut db, "sr", "sr-iso")["shared"] = json!(false);
    let found = run(&model(&db));
    let f = found.iter().find(|f| f.check == Check::NotMobile).unwrap();
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(
        f.fixes,
        [Fix::EjectCd {
            vm: Ref::new("OpaqueRef:vm-web"),
            vbd: Ref::new("OpaqueRef:vbd-web-cd"),
        }]
    );
    rec(&mut db, "sr", "sr-iso")["shared"] = json!(true);
    rec(&mut db, "vm", "vm-web")["other_config"] = json!({"pci": "0/0000:04:01.0"});
    assert_eq!(
        of_db(&db, Check::NotMobile),
        ["'web-01' cannot be migrated off 'xcp-host-01': it uses a device of the server."]
    );
    // Without shared storage no VM could move: nothing to say.
    rec(&mut db, "sr", "sr-nfs")["shared"] = json!(false);
    assert!(of_db(&db, Check::NotMobile).is_empty());
}

#[test]
fn vms_halted_for_long() {
    let mut db = lab();
    assert!(of_db(&db, Check::HaltedVm).is_empty(), "no date known");
    let uuid = rec(&mut db, "vm", "vm-db")["uuid"].clone();
    let message = |time: &str| {
        json!({"OpaqueRef:m1": {
            "uuid": "m1", "name": "VM_SHUTDOWN", "priority": 5, "cls": "VM",
            "obj_uuid": uuid, "timestamp": time, "body": "",
        }})
    };
    db["message"] = message("20261120T12:00:00Z");
    assert!(of_db(&db, Check::HaltedVm).is_empty());
    db["message"] = message("20261001T12:00:00Z");
    assert_eq!(
        of_db(&db, Check::HaltedVm),
        ["'db-01' has been shut down for at least 55 days and holds 25 GB of disks."]
    );
    // Without the message, from when it was first seen halted.
    db["message"] = json!({});
    let m = model(&db);
    let mut s = HealthSettings::default();
    s.seen = s.note_seen(&m, NOW - 40 * DAY).unwrap();
    assert_eq!(
        of(&run_with(&m, &s, None), Check::HaltedVm),
        ["'db-01' has been shut down for at least 40 days and holds 25 GB of disks."],
        "build-runner has no disks"
    );
}

#[test]
fn anti_affinity_groups_on_one_server() {
    let mut db = lab();
    copy(
        &mut db,
        "vm",
        "vm-web",
        "vm-web2",
        json!({"uuid": "web2", "name_label": "web-02", "tags": ["anti-affinity:web"], "VBDs": [], "snapshots": []}),
    );
    rec(&mut db, "vm", "vm-web")["tags"] = json!(["anti-affinity: web", "production"]);
    assert_eq!(
        of_db(&db, Check::AntiAffinity),
        [
            "The VMs of the anti-affinity group 'web' run on the same server 'xcp-host-01': 'web-01', 'web-02'."
        ]
    );
    rec(&mut db, "vm", "vm-web2")["resident_on"] = json!("OpaqueRef:host-0002");
    assert!(of_db(&db, Check::AntiAffinity).is_empty());
}

#[test]
fn high_availability_that_cannot_keep_its_promise() {
    let mut db = lab();
    assert!(of_db(&db, Check::HaTolerance).is_empty());
    ha_on(&mut db, 1, 1);
    assert!(of_db(&db, Check::HaTolerance).is_empty());
    ha_on(&mut db, 0, 1);
    assert_eq!(
        of_db(&db, Check::HaTolerance),
        ["High availability is on in 'Lab Pool', but set to tolerate no server failure."]
    );
    ha_on(&mut db, 2, 1);
    assert_eq!(
        of_db(&db, Check::HaTolerance),
        [
            "'Lab Pool' can no longer restart its protected VMs after 2 server failures (only after 1)."
        ]
    );
    assert!(of_db(&db, Check::HaNotAgile).is_empty(), "not protected");
    rec(&mut db, "vm", "vm-web")["ha_restart_priority"] = json!("best-effort");
    assert!(of_db(&db, Check::HaNotAgile).is_empty(), "no promise made");
    rec(&mut db, "vm", "vm-web")["ha_restart_priority"] = json!("restart");
    assert_eq!(
        of_db(&db, Check::HaNotAgile),
        [
            "'web-01' is protected by high availability but could not restart on another server: its disk 'web-01 root' is on local storage."
        ]
    );
}

#[test]
fn vms_without_schedule_or_backup_only_when_asked() {
    let mut db = lab();
    assert!(of_db(&db, Check::NoSchedule).is_empty(), "off by default");
    let mut s = HealthSettings::default();
    s.set_on(Check::NoSchedule, true);
    let m = model(&db);
    assert_eq!(
        of(&run_with(&m, &s, None), Check::NoSchedule),
        ["A running VM of 'Lab Pool' is in no snapshot schedule and no backup job: 'web-01'."]
    );
    let backed_up = HashSet::from([m.vms[&Ref::new("OpaqueRef:vm-web")].uuid.clone()]);
    let found = findings(Input {
        model: &m,
        settings: &s,
        now: NOW,
        load: None,
        backed_up: &backed_up,
    });
    assert!(of(&found, Check::NoSchedule).is_empty());
    rec(&mut db, "vm", "vm-web")["snapshot_schedule"] = json!("OpaqueRef:vmss-1");
    db["vmss"] =
        json!({"OpaqueRef:vmss-1": {"uuid": "s", "name_label": "nightly", "enabled": true}});
    assert!(of(&run_with(&model(&db), &s, None), Check::NoSchedule).is_empty());
}

#[test]
fn alerts_of_the_highest_priority() {
    let mut db = lab();
    let message = |p: i64| {
        json!({
            "uuid": "m", "name": "HOST_CRASHED", "priority": p, "cls": "Host",
            "obj_uuid": "1c0e3b3c-0000-4000-8000-000000000001",
            "timestamp": "20261120T12:00:00Z", "body": "",
        })
    };
    db["message"] = json!({"OpaqueRef:m1": message(2)});
    assert!(of_db(&db, Check::Alerts).is_empty());
    db["message"] = json!({"OpaqueRef:m1": message(1)});
    assert_eq!(
        of_db(&db, Check::Alerts),
        ["'Lab Pool' has an unread alert of the highest priority."]
    );
}

#[test]
fn ignoring_a_finding_and_switching_a_check_off() {
    let m = model(&lab());
    let mut s = HealthSettings::default();
    let first = run_with(&m, &s, None)[0].clone();
    s.ignore(first.check, &first.uuid, &first.name);
    s.ignore(first.check, &first.uuid, &first.name);
    assert_eq!(s.ignored.len(), 1);
    let found = run_with(&m, &s, None);
    assert!(found[0].ignored && found[0].same(&first));
    assert_eq!(counts(&found), [0, 1, 1]);
    // It survives the settings file.
    let text = toml::to_string_pretty(&s).unwrap();
    assert_eq!(toml::from_str::<HealthSettings>(&text).unwrap(), s);
    // Options keep it.
    let edited = HealthSettings {
        cpu_percent: 70,
        ..HealthSettings::default()
    };
    s.set_options(&edited);
    assert_eq!((s.cpu_percent, s.ignored.len()), (70, 1));
    s.restore(first.check, &first.uuid);
    assert!(s.ignored.is_empty());

    s.set_on(first.check, false);
    assert!(
        run_with(&m, &s, None)
            .iter()
            .all(|f| f.check != first.check)
    );
    s.set_on(first.check, true);
    assert!(s.checks.is_empty(), "only what differs is kept");
}

#[test]
fn names_cannot_break_statements_or_the_report() {
    let s = Statement {
        key: "sr_broken_partly",
        args: vec![
            ("name", "{hosts} *x*".into()),
            ("hosts", names(vec!["{name}".into()])),
        ],
    };
    assert_eq!(s.render(&text), "'{hosts} *x*' is not connected on {name}.");
    let mut db = lab();
    rec(&mut db, "sr", "sr-iso")["name_label"] = json!("ISO <b>\n# *library*");
    let found = run(&model(&db));
    let words = ReportWords {
        title: "Health report",
        made: "Now".into(),
        severities: ["Error", "Warning", "Information"],
        areas: [
            "Servers", "Storage", "Network", "VMs", "HA", "Pool", "Alerts",
        ],
        nothing: "Nothing found.",
    };
    let pools = [
        ReportPool {
            name: "Lab Pool".into(),
            findings: &found,
        },
        ReportPool {
            name: "Empty".into(),
            findings: &[],
        },
    ];
    let md = report(&pools, &words, &text);
    assert!(
        md.starts_with("# Health report\n\nNow\n\n## Lab Pool\n\n### Servers\n\n- **Warning**: ")
    );
    assert!(md.contains(r"'ISO \<b\> \# \*library\*'"), "{md}");
    assert!(md.ends_with("## Empty\n\nNothing found.\n"), "{md}");
}
