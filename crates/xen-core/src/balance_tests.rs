use serde_json::{Value, json};

use super::*;
use crate::load::{Figure, ObjectLoad};

const GIB: f64 = (1u64 << 30) as f64;

fn r<T>(id: &str) -> Ref<T> {
    Ref::new(format!("OpaqueRef:{id}"))
}

/// A host with 10 CPUs and 100 GiB; `other` is the memory, in percent, and
/// CPU, in percent, its listed VMs do not account for.
fn host(name: &str, cpu: f64, memory: f64) -> HostLoad {
    HostLoad {
        host: r(name),
        name: name.into(),
        cpu,
        cpu_peak: Some(cpu),
        memory,
        memory_total: 100.0 * GIB,
        cpus: 10.0,
    }
}

/// A VM using `cpus` physical CPUs (10 points each) and `memory` GiB (one
/// point each).
fn vm(name: &str, on: &str, cpus: f64, memory: f64) -> VmLoad {
    VmLoad {
        vm: r(name),
        uuid: format!("uuid-{name}"),
        name: name.into(),
        host: r(on),
        cpus,
        memory: memory * GIB,
        excluded: None,
        groups: Vec::new(),
        restart: None,
    }
}

fn pool(hosts: Vec<HostLoad>, vms: Vec<VmLoad>) -> Snapshot {
    Snapshot {
        hosts,
        vms,
        unknown: Vec::new(),
        barred: HashSet::new(),
        tolerate: 0,
    }
}

fn plan(s: &Snapshot) -> Plan {
    s.plan(&BalanceSettings::default(), &HashSet::new())
}

fn names(p: &Plan) -> Vec<(&str, &str, &str)> {
    p.moves
        .iter()
        .map(|m| (m.vm_name.as_str(), m.from_name.as_str(), m.to_name.as_str()))
        .collect()
}

#[test]
fn a_balanced_pool_gets_no_moves() {
    // 20 points apart: inside the margin of 25.
    let s = pool(
        vec![host("a", 50.0, 40.0), host("b", 30.0, 30.0)],
        vec![vm("v", "a", 1.0, 5.0)],
    );
    let p = plan(&s);
    assert_eq!(p.verdict, Verdict::Balanced);
    assert_eq!(p.moves, []);
}

#[test]
fn an_overloaded_host_sheds_the_vm_that_helps_most() {
    let s = pool(
        vec![host("a", 95.0, 50.0), host("b", 20.0, 30.0)],
        vec![
            vm("small", "a", 0.5, 4.0),
            vm("right", "a", 3.5, 8.0),
            vm("huge", "a", 5.5, 8.0),
        ],
    );
    let p = plan(&s);
    assert_eq!(names(&p), [("right", "a", "b")]);
    assert_eq!(p.verdict, Verdict::Solved);
    let m = &p.moves[0];
    assert_eq!(m.why, Why::Cpu);
    let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() + (a.1 - b.1).abs() < 1e-6;
    assert!(near(m.leaving.cpu, (95.0, 60.0)), "{m:?}");
    assert!(near(m.leaving.memory, (50.0, 42.0)), "{m:?}");
    assert!(near(m.joining.cpu, (20.0, 55.0)), "{m:?}");
    assert!(near(m.joining.memory, (30.0, 38.0)), "{m:?}");
}

#[test]
fn memory_over_its_threshold_is_the_reason_given() {
    let s = pool(
        vec![host("a", 10.0, 95.0), host("b", 10.0, 60.0)],
        vec![vm("v", "a", 0.1, 15.0)],
    );
    let p = plan(&s);
    assert_eq!(names(&p), [("v", "a", "b")]);
    assert_eq!(p.moves[0].why, Why::Memory);
}

#[test]
fn a_wide_spread_is_reason_enough() {
    let s = pool(
        vec![host("a", 60.0, 40.0), host("b", 10.0, 10.0)],
        vec![vm("v", "a", 2.0, 5.0)],
    );
    let p = plan(&s);
    assert_eq!(names(&p), [("v", "a", "b")]);
    assert_eq!(p.moves[0].why, Why::Spread);
}

#[test]
fn moves_stop_at_the_limit_and_no_vm_moves_twice() {
    let mut vms = Vec::new();
    for i in 0..12 {
        vms.push(vm(&format!("v{i:02}"), "a", 0.5, 2.0));
    }
    let s = pool(vec![host("a", 98.0, 60.0), host("b", 5.0, 10.0)], vms);
    let p = plan(&s);
    assert_eq!(p.moves.len(), 5);
    assert_eq!(p.verdict, Verdict::Improved);
    let distinct: HashSet<_> = p.moves.iter().map(|m| &m.vm).collect();
    assert_eq!(distinct.len(), 5);
    let two = s.plan(
        &BalanceSettings {
            max_moves: 2,
            ..BalanceSettings::default()
        },
        &HashSet::new(),
    );
    assert_eq!(two.moves[..], p.moves[..2]);
}

#[test]
fn a_move_that_only_shifts_the_problem_is_not_proposed() {
    // The one VM is the whole load: moving it swaps the hosts.
    let s = pool(
        vec![host("a", 90.0, 20.0), host("b", 5.0, 10.0)],
        vec![vm("v", "a", 8.5, 5.0)],
    );
    let p = plan(&s);
    assert_eq!(p.moves, []);
    assert_eq!(p.verdict, Verdict::Stuck);
}

#[test]
fn the_destination_must_have_the_memory() {
    // b is less loaded, but the VM would take it over 85 %.
    let s = pool(
        vec![
            host("a", 95.0, 60.0),
            host("b", 20.0, 40.0),
            host("c", 50.0, 20.0),
        ],
        vec![vm("v", "a", 2.0, 50.0)],
    );
    assert_eq!(names(&plan(&s)), [("v", "a", "c")]);
}

#[test]
fn excluded_barred_and_refused_moves_are_not_proposed() {
    let hosts = || {
        vec![
            host("a", 95.0, 40.0),
            host("b", 10.0, 10.0),
            host("c", 15.0, 10.0),
        ]
    };
    for why in [
        Excluded::Tagged,
        Excluded::Pinned,
        Excluded::NotOffered,
        Excluded::NoFigures,
    ] {
        let mut v = vm("v", "a", 3.0, 5.0);
        v.excluded = Some(why);
        assert_eq!(plan(&pool(hosts(), vec![v])).verdict, Verdict::Stuck);
    }
    let mut s = pool(hosts(), vec![vm("v", "a", 3.0, 5.0)]);
    assert_eq!(names(&plan(&s)), [("v", "a", "b")]);
    let refused = HashSet::from([(r("v"), r("b"))]);
    let p = s.plan(&BalanceSettings::default(), &refused);
    assert_eq!(names(&p), [("v", "a", "c")]);
    s.barred.insert((r("v"), r("c")));
    let p = s.plan(&BalanceSettings::default(), &refused);
    assert_eq!(p.verdict, Verdict::Stuck);
}

#[test]
fn anti_affinity_keeps_vms_apart() {
    let mut one = vm("db1", "a", 3.0, 5.0);
    let mut two = vm("db2", "b", 0.1, 5.0);
    one.groups = vec!["db".into()];
    two.groups = vec!["db".into()];
    let s = pool(
        vec![
            host("a", 95.0, 40.0),
            host("b", 10.0, 10.0),
            host("c", 20.0, 10.0),
        ],
        vec![one, two],
    );
    assert_eq!(names(&plan(&s)), [("db1", "a", "c")]);
}

#[test]
fn high_availability_must_hold_afterwards() {
    let mut v = vm("v", "a", 3.0, 30.0);
    v.restart = Some(30.0 * GIB);
    let mut big = vm("big", "b", 0.1, 50.0);
    big.restart = Some(50.0 * GIB);
    let mut s = pool(
        vec![
            host("a", 95.0, 50.0),
            host("b", 10.0, 50.0),
            host("c", 30.0, 70.0),
        ],
        vec![big, v],
    );
    assert_eq!(names(&plan(&s)), [("v", "a", "b")]);
    // b failing needs 50 + 30 GiB: a has 80 free once `v` left, c 30.
    s.tolerate = 1;
    assert_eq!(names(&plan(&s)), [("v", "a", "b")]);
    // Now a has 55 and c 20: `v` would not restart.
    s.hosts[0].memory = 75.0;
    s.hosts[2].memory = 80.0;
    let p = plan(&s);
    assert!(
        !names(&p).contains(&("v", "a", "b")),
        "{:?} breaks the failover plan",
        names(&p)
    );
}

#[test]
fn an_unprotected_vm_may_move_when_the_failover_plan_is_already_lost() {
    let mut big = vm("big", "b", 0.1, 60.0);
    big.restart = Some(200.0 * GIB);
    let mut s = pool(
        vec![host("a", 95.0, 50.0), host("b", 10.0, 60.0)],
        vec![big, vm("v", "a", 3.0, 5.0)],
    );
    s.tolerate = 1;
    assert_eq!(names(&plan(&s)), [("v", "a", "b")]);
    s.vms[1].restart = Some(5.0 * GIB);
    assert_eq!(plan(&s).moves, []);
}

#[test]
fn every_combination_of_failures_counts() {
    let mut s = pool(
        (0..5).map(|i| host(&format!("h{i}"), 10.0, 50.0)).collect(),
        Vec::new(),
    );
    // Two VMs that only fit together on nothing: the pair h3, h4 failing
    // leaves three hosts of 50 GiB free for four VMs of 40.
    for (i, on) in ["h3", "h3", "h4", "h4"].iter().enumerate() {
        let mut v = vm(&format!("v{i}"), on, 0.1, 25.0);
        v.restart = Some(40.0 * GIB);
        s.vms.push(v);
    }
    let holds = |s: &Snapshot| s.survives(&s.hosts, &s.placement());
    s.tolerate = 1;
    assert!(holds(&s));
    s.tolerate = 2;
    assert!(!holds(&s));
    s.vms.pop();
    assert!(holds(&s));
    s.tolerate = 5;
    assert!(!holds(&s), "nothing survives every host failing");
}

#[test]
fn equal_gains_prefer_the_smaller_vm_then_the_name() {
    let hosts = vec![host("a", 95.0, 40.0), host("b", 10.0, 10.0)];
    let s = pool(
        hosts.clone(),
        vec![vm("big", "a", 3.0, 9.0), vm("small", "a", 3.0, 3.0)],
    );
    assert_eq!(plan(&s).moves[0].vm_name, "small");
    let mut vms = vec![vm("vm10", "a", 3.0, 3.0), vm("vm2", "a", 3.0, 3.0)];
    let s = pool(hosts.clone(), vms.clone());
    assert_eq!(plan(&s).moves[0].vm_name, "vm2");
    vms.reverse();
    assert_eq!(
        plan(&pool(hosts, vms)),
        plan(&s),
        "the order does not count"
    );
}

#[test]
fn the_figures_after_some_of_the_moves() {
    let s = pool(
        vec![host("a", 90.0, 50.0), host("b", 10.0, 20.0)],
        vec![vm("v", "a", 2.0, 10.0), vm("w", "a", 1.0, 5.0)],
    );
    let (v, b, unknown) = (r("v"), r("b"), r("gone"));
    let after = s.after([(&v, &b), (&unknown, &b)]);
    assert!((after[0].cpu - 70.0).abs() < 1e-6 && (after[0].memory - 40.0).abs() < 1e-6);
    assert!((after[1].cpu - 30.0).abs() < 1e-6 && (after[1].memory - 30.0).abs() < 1e-6);
    assert_eq!(after[0].cpu_peak, None);
    assert_eq!(s.after([]), s.hosts);
}

/// Any pool: every plan keeps the rules, and leaves the pool no worse.
#[test]
fn random_pools_keep_the_rules() {
    let mut seed = 7u64;
    let mut next = |n: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    let settings = BalanceSettings::default();
    let mut proposed = 0;
    for round in 0..300 {
        let n = 2 + next(5) as usize;
        let mut hosts: Vec<HostLoad> = (0..n).map(|i| host(&format!("h{i}"), 3.0, 4.0)).collect();
        let mut vms = Vec::new();
        for i in 0..next(30) {
            let on = next(n as u64) as usize;
            let mut v = vm(
                &format!("v{i}"),
                &format!("h{on}"),
                next(25) as f64 / 10.0,
                1.0 + next(20) as f64,
            );
            if hosts[on].memory + v.memory / GIB > 97.0 {
                continue;
            }
            hosts[on].cpu = (hosts[on].cpu + v.cpus * 10.0).min(100.0);
            hosts[on].memory += v.memory / GIB;
            if next(6) == 0 {
                v.excluded = Some(Excluded::Tagged);
            }
            if next(4) == 0 {
                v.groups = vec![format!("g{}", next(3))];
            }
            if next(3) == 0 {
                v.restart = Some(v.memory);
            }
            vms.push(v);
        }
        let mut s = pool(hosts, vms);
        s.tolerate = next(2) as usize;
        let p = plan(&s);
        assert_eq!(p, plan(&s), "round {round}: not deterministic");
        proposed += p.moves.len();
        let held = s.survives(&s.hosts, &s.placement());
        let before = Snapshot::score(&s.hosts, &settings);
        let mut placement = s.placement();
        for m in &p.moves {
            let v = s.vms.iter().find(|v| v.vm == m.vm).unwrap();
            assert_eq!(v.excluded, None);
            assert_ne!(m.from, m.to);
            assert!(
                m.joining.memory.1 <= 85.0 && m.joining.cpu.1 <= 80.0,
                "{m:?}"
            );
            assert!(!s.vms.iter().any(|o| {
                o.vm != v.vm
                    && placement[&o.vm] == m.to
                    && o.groups.iter().any(|g| v.groups.contains(g))
            }));
            placement.insert(m.vm.clone(), m.to.clone());
        }
        let after = s.after(p.moves.iter().map(|m| (&m.vm, &m.to)));
        let score = Snapshot::score(&after, &settings);
        assert!(score.excess <= before.excess + 1e-6, "round {round}");
        assert_eq!(
            Snapshot::balanced(score, &settings),
            matches!(p.verdict, Verdict::Balanced | Verdict::Solved)
        );
        if held {
            assert!(s.survives(&after, &placement), "round {round}");
        }
    }
    assert!(proposed > 100, "the pools are too easy: {proposed}");
}

/// The mock's pool with both hosts in service.
fn lab() -> Value {
    let mut db = xapi_mock::fixture_records();
    let h = &mut db["host"]["OpaqueRef:host-0002"];
    h["enabled"] = json!(true);
    h["other_config"] = json!({});
    h["current_operations"] = json!({});
    db
}

fn measured(m: &ConnectionModel) -> LoadData {
    let mut data = LoadData::default();
    let cpu = |average| ObjectLoad {
        cpu: Some(Figure {
            average,
            peak: average + 0.1,
        }),
        ..ObjectLoad::default()
    };
    for h in m.hosts.values() {
        data.objects.insert(h.uuid.clone(), cpu(0.5));
    }
    for v in m.vms.values() {
        data.objects.insert(v.uuid.clone(), cpu(0.25));
    }
    data
}

#[test]
fn a_snapshot_of_the_lab_pool() {
    let db = lab();
    let m = ConnectionModel::from_database(&db);
    let data = measured(&m);
    let s = Snapshot::new(&m, &data).unwrap();
    assert_eq!(s.hosts.len(), 2);
    assert_eq!(s.hosts[0].name, "xcp-host-01");
    assert!((s.hosts[0].cpu - 50.0).abs() < 1e-9);
    assert_eq!(s.hosts[0].cpu_peak, Some(60.0));
    assert!(s.hosts[0].memory > 0.0 && s.hosts[0].memory < 100.0);
    let web = s.vms.iter().find(|v| v.name == "web-01").unwrap();
    // Its root disk is on local storage.
    assert_eq!(web.excluded, Some(Excluded::Pinned));
    assert!(web.memory > 0.0 && web.cpus > 0.0);
    assert!(s.vms.iter().all(|v| !v.name.contains("Control domain")));

    let mut tagged = db.clone();
    let vm = tagged["vm"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .find(|v| v["name_label"] == "web-01" && v["is_a_snapshot"] != true)
        .unwrap();
    vm["tags"] = json!(["prod", NO_BALANCE]);
    let m = ConnectionModel::from_database(&tagged);
    let s = Snapshot::new(&m, &data).unwrap();
    let web = s.vms.iter().find(|v| v.name == "web-01").unwrap();
    assert_eq!(web.excluded, Some(Excluded::Tagged));
}

#[test]
fn nothing_to_work_with() {
    let lab_as_is = ConnectionModel::from_database(&xapi_mock::fixture_records());
    // One host is in maintenance.
    assert_eq!(
        Snapshot::new(&lab_as_is, &measured(&lab_as_is)),
        Err(NotReady::OneHost)
    );
    let m = ConnectionModel::from_database(&lab());
    assert_eq!(
        Snapshot::new(&m, &LoadData::default()),
        Err(NotReady::NoFigures)
    );
}

#[test]
fn settings_keep_defaults_for_missing_keys() {
    let s: BalanceSettings = toml::from_str("cpu_percent = 70").unwrap();
    assert_eq!(
        s,
        BalanceSettings {
            cpu_percent: 70,
            ..BalanceSettings::default()
        }
    );
}
