use super::*;
use std::sync::Arc;

const TOML: &str = r#"
[[job]]
name = "nightly"
server = "192.0.2.10"
vms = ["web-01"]
tags = ["backup"]
mode = "incremental"
destination = "/mnt/backups"
schedule = { every = "day", at = "02:00" }
"#;

fn utc(_: i64) -> i64 {
    0
}

fn brasilia(_: i64) -> i64 {
    -3 * 3600
}

/// 2026-12-22, a Tuesday, at `h:m`.
fn at(h: i64, m: i64) -> i64 {
    20_809 * 86_400 + h * 3600 + m * 60
}

fn job(schedule: Schedule) -> Job {
    Job {
        name: "j".into(),
        server: "s".into(),
        vms: vec!["a".into()],
        destination: std::env::temp_dir().to_string_lossy().into_owned(),
        schedule,
        ..Job::default()
    }
}

#[test]
fn a_job_file_is_read_with_its_defaults() {
    // The destination of the example is a Unix path.
    if cfg!(windows) {
        return;
    }
    let jobs = Jobs::parse(TOML).unwrap();
    let j = &jobs.jobs[0];
    assert_eq!((j.keep, j.full_every, j.concurrency), (14, 7, 2));
    assert!(j.compress && j.enabled && j.test_sr.is_none());
    // Written back and read again.
    let text = toml::to_string(&jobs).unwrap();
    assert_eq!(Jobs::parse(&text).unwrap(), jobs);
}

#[test]
fn mistakes_in_the_job_file_are_errors() {
    if cfg!(windows) {
        return;
    }
    for (from, to, why) in [
        ("mode =", "color = 1\nmode =", "unknown field `color`"),
        ("at = \"02:00\"", "at = \"2h\"", "not a time"),
        ("at = \"02:00\"", "at = \"24:00\"", "not a time"),
        ("\"day\"", "\"week\"", "names no day"),
        ("/mnt/backups", "backups", "not an absolute path"),
        ("\"incremental\"", "\"some\"", "unknown variant"),
        ("mode =", "keep = 0\nmode =", "`keep`"),
        ("mode =", "concurrency = 9\nmode =", "`concurrency`"),
        ("vms = [\"web-01\"]\ntags = [\"backup\"]", "", "names no VM"),
    ] {
        let text = TOML.replace(from, to);
        assert_ne!(text, TOML);
        let e = Jobs::parse(&text).unwrap_err();
        assert!(e.contains(why), "{to}: {e}");
    }
    let e = Jobs::parse(&format!("{TOML}{TOML}")).unwrap_err();
    assert!(e.contains("same name"), "{e}");
}

#[test]
fn next_runs_and_what_is_due() {
    let daily = job(Schedule::default());
    assert_eq!(Day::of(at(0, 0)), Day::Tue);
    assert_eq!(daily.next_run(at(1, 0), utc), Some(at(2, 0)));
    assert_eq!(daily.next_run(at(2, 0), utc), Some(at(26, 0)));
    // 02:00 in Brasilia is 05:00 UTC.
    assert_eq!(daily.next_run(at(4, 0), brasilia), Some(at(5, 0)));
    let hourly = job(Schedule {
        every: Every::Hour,
        at: "00:15".into(),
        days: vec![],
    });
    assert_eq!(hourly.next_run(at(1, 20), utc), Some(at(2, 15)));
    assert_eq!(hourly.next_run(at(1, 10), utc), Some(at(1, 15)));
    let weekly = job(Schedule {
        every: Every::Week,
        at: "02:00".into(),
        days: vec![Day::Tue, Day::Fri],
    });
    assert_eq!(weekly.next_run(at(3, 0), utc), Some(at(3 * 24 + 2, 0)));

    let ran = |t: i64| JobState {
        last_start: Some(t),
        ..JobState::default()
    };
    assert!(!daily.is_due(Some(&ran(at(2, 1))), at(9, 0), utc));
    // The computer was off at 02:00: the run is made up for.
    assert!(daily.is_due(Some(&ran(at(-20, 0))), at(9, 0), utc));
    assert!(!daily.is_due(Some(&ran(at(-20, 0))), at(1, 59), utc));
    // Never seen: only close to its time.
    assert!(daily.is_due(None, at(2, 10), utc));
    assert!(!daily.is_due(None, at(9, 0), utc));
    let seen = JobState {
        first_seen: Some(at(9, 0)),
        ..JobState::default()
    };
    assert!(!daily.is_due(Some(&seen), at(20, 0), utc));
    assert!(daily.is_due(Some(&seen), at(26, 0), utc));
    // Enabled again after days: what it missed meanwhile does not count.
    let again = JobState {
        first_seen: Some(at(9, 0)),
        ..ran(at(-70, 0))
    };
    assert!(!daily.is_due(Some(&again), at(10, 0), utc));
    assert!(daily.is_due(Some(&again), at(26, 0), utc));
    let off = Job {
        enabled: false,
        ..daily.clone()
    };
    assert!(!off.is_due(None, at(2, 10), utc));
    assert_eq!(off.next_run(at(2, 10), utc), None);
}

fn vm(uuid: &str, name: &str, tags: &[&str]) -> VmRecord {
    VmRecord {
        uuid: uuid.into(),
        name_label: name.into(),
        tags: tags.iter().map(|t| (*t).to_owned()).collect(),
        ..VmRecord::default()
    }
}

fn add(m: &mut ConnectionModel, v: VmRecord) -> Ref<Vm> {
    let r = Ref::new(format!("OpaqueRef:{}", v.uuid));
    m.vms.insert(r.clone(), Arc::new(v));
    r
}

#[test]
fn vms_are_named_by_uuid_name_or_tag() {
    let mut m = ConnectionModel::default();
    let web = add(&mut m, vm("u-web", "web", &["x"]));
    let db = add(&mut m, vm("u-db", "db", &["backup"]));
    add(&mut m, vm("u-t1", "twin", &[]));
    let t2 = add(&mut m, vm("u-t2", "twin", &[]));
    for (uuid, f) in [("u-snap", 0), ("u-tpl", 1), ("u-dom0", 2)] {
        let mut v = vm(uuid, "web", &["backup"]);
        v.is_a_snapshot = f == 0;
        v.is_a_template = f == 1;
        v.is_control_domain = f == 2;
        add(&mut m, v);
    }
    let j = Job {
        vms: ["web", "twin", "gone", "U-T2", "u-snap"]
            .map(str::to_owned)
            .to_vec(),
        tags: vec!["backup".into()],
        ..job(Schedule::default())
    };
    let r = j.resolve(&m);
    assert_eq!(r.vms, [web, t2, db]);
    assert_eq!(
        r.problems,
        [
            ("twin".into(), VmProblem::Ambiguous(2)),
            ("gone".into(), VmProblem::NotFound),
            ("u-snap".into(), VmProblem::NotFound),
        ]
    );
    let jobs = Jobs { jobs: vec![j] };
    assert_eq!(covered_vms(&jobs, "s", &m).len(), 3);
    assert!(covered_vms(&jobs, "other", &m).is_empty());
}

// ---- points ---------------------------------------------------------------------------

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("rexen-backup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Self(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn manifest(kind: PointKind, created: i64, chain: &str, parent: Option<&str>) -> Manifest {
    Manifest {
        format: MANIFEST_FORMAT,
        app: "0".into(),
        job: "j".into(),
        kind,
        created,
        pool: Named::default(),
        vm: Named {
            uuid: "u-web".into(),
            name: "web".into(),
        },
        chain: chain.into(),
        parent: parent.map(str::to_owned),
        xva: None,
        files: vec![FileEntry {
            name: "d.vhd".into(),
            size: 3,
            sha256: String::new(),
        }],
        disks: vec![DiskEntry {
            uuid: "d".into(),
            name: "disk".into(),
            description: String::new(),
            size: 10,
            sr: Named::default(),
            device: "0".into(),
            bootable: true,
            read_only: false,
            file: Some("d.vhd".into()),
            delta: kind == PointKind::Delta,
            vhd_size: 3,
            snapshot: format!("snap-{created}"),
        }],
        nics: vec![],
        cds: vec![],
        vtpm: false,
        agent: false,
        config: VmRecord::default(),
    }
}

/// Writes a chain: a full and `deltas` deltas, `day` apart.
fn write_chain(folder: &Path, day: i64, deltas: i64) -> Vec<String> {
    let chain = format!("chain-{day}");
    let mut names: Vec<String> = Vec::new();
    for i in 0..=deltas {
        let kind = if i == 0 {
            PointKind::Full
        } else {
            PointKind::Delta
        };
        let created = at((day + i) * 24, 0);
        let name = point_name(created, kind);
        let dir = folder.join(&name);
        std::fs::create_dir_all(&dir).unwrap();
        let m = manifest(kind, created, &chain, names.last().map(String::as_str));
        std::fs::write(dir.join(MANIFEST_FILE), serde_json::to_string(&m).unwrap()).unwrap();
        std::fs::write(dir.join("d.vhd"), b"abc").unwrap();
        names.push(name);
    }
    names
}

fn with_health(points: Vec<Point>) -> Vec<(Point, bool)> {
    points
        .into_iter()
        .map(|p| {
            let ok = chain_of(&p.dir).is_ok();
            (p, ok)
        })
        .collect()
}

#[test]
fn points_are_found_and_chained() {
    let d = Dir::new("points");
    let folder = d.0.join("pool").join("u-web");
    let names = write_chain(&folder, 0, 2);
    assert_eq!(names[0], "20261222T000000Z-full");
    // Unfinished and foreign folders are not points.
    std::fs::create_dir_all(folder.join("20261230T000000Z-full.tmp")).unwrap();
    std::fs::create_dir_all(folder.join("notes")).unwrap();

    let found = scan(&d.0);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].vm.name, "web");
    let listed: Vec<&str> = found[0].points.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(listed, [&*names[2], &*names[1], &*names[0]]);
    // The VM's own folder can be chosen as well.
    assert_eq!(scan(&folder)[0].points.len(), 3);

    let chain = chain_of(&folder.join(&names[2])).unwrap();
    assert_eq!(chain.len(), 3);
    let files = disk_files(&chain, "d").unwrap();
    assert_eq!(files.len(), 3);
    assert!(files[0].0.starts_with(folder.join(&names[0])));
    assert!(disk_files(&chain, "other").is_err());

    // A file cut short, then a missing parent.
    std::fs::write(folder.join(&names[1]).join("d.vhd"), b"a").unwrap();
    assert!(chain_of(&folder.join(&names[0])).is_ok());
    assert!(matches!(
        chain_of(&folder.join(&names[2])),
        Err(PointError::MissingFile(_))
    ));
    std::fs::remove_dir_all(folder.join(&names[1])).unwrap();
    assert_eq!(
        chain_of(&folder.join(&names[2])),
        Err(PointError::MissingParent(names[1].clone()))
    );
}

#[test]
fn a_manifest_of_another_format_or_with_outside_files_is_refused() {
    let d = Dir::new("format");
    let names = write_chain(&d.0, 0, 0);
    let path = d.0.join(&names[0]).join(MANIFEST_FILE);
    let text = std::fs::read_to_string(&path).unwrap();
    // A later format may lack today's fields: its number is what is told.
    let e = Manifest::parse(r#"{"format": 7, "new": true}"#).unwrap_err();
    assert_eq!(e, PointError::Format(7));
    assert!(e.to_string().contains("format 7"));
    let outside = text.replace("\"name\":\"d.vhd\"", "\"name\":\"../secret\"");
    assert_ne!(outside, text);
    std::fs::write(&path, outside).unwrap();
    std::fs::write(d.0.join("secret"), b"abc").unwrap();
    assert!(matches!(
        chain_of(&d.0.join(&names[0])),
        Err(PointError::MissingFile(_))
    ));
}

#[test]
fn retention_removes_whole_chains_only() {
    let d = Dir::new("retention");
    let a = write_chain(&d.0, 0, 2);
    let b = write_chain(&d.0, 10, 2);
    let c = write_chain(&d.0, 20, 0);
    let gone = |keep| -> Vec<String> {
        expired(&with_health(points_of(&d.0)), keep)
            .iter()
            .map(|p| file_name(p))
            .collect()
    };
    assert!(gone(7).is_empty());
    // The fifth newest is the first chain's second: that chain stays whole.
    assert!(gone(5).is_empty());
    assert_eq!(gone(4), a);
    assert_eq!(gone(2), a);
    assert_eq!(gone(1), [a.clone(), b.clone()].concat());
    // The newest chain cannot be restored: the one before it stays.
    std::fs::remove_file(d.0.join(&c[0]).join("d.vhd")).unwrap();
    assert_eq!(gone(1), a);
    // A manifest that cannot be read: its folder is left alone.
    std::fs::write(d.0.join(&a[0]).join(MANIFEST_FILE), b"{").unwrap();
    assert!(!gone(1).contains(&a[0]));
}

// ---- the plan ---------------------------------------------------------------------------

/// The snapshot a job keeps, with disk `disk`.
fn base(m: &mut ConnectionModel, point: &str, disk: &str) {
    let vdi = Ref::new("OpaqueRef:base-vdi");
    m.vdis.insert(
        vdi.clone(),
        Arc::new(xapi::VdiRecord {
            uuid: disk.into(),
            ..Default::default()
        }),
    );
    let vbd = Ref::new("OpaqueRef:base-vbd");
    m.vbds.insert(
        vbd.clone(),
        Arc::new(xapi::VbdRecord {
            vdi,
            ..Default::default()
        }),
    );
    let mut s = vm("u-base", "base", &[]);
    s.is_a_snapshot = true;
    s.vbds = vec![vbd];
    for (k, v) in [(MARK_JOB, "j"), (MARK_VM, "u-web"), (MARK_POINT, point)] {
        s.other_config.insert(k.into(), v.into());
    }
    add(m, s);
}

#[test]
fn a_delta_needs_its_point_and_its_snapshot() {
    let d = Dir::new("plan");
    let web = vm("u-web", "web", &[]);
    let j = Job {
        full_every: 3,
        ..job(Schedule::default())
    };
    let empty = ConnectionModel::default();
    assert_eq!(plan(&j, &web, &[], true, &empty), Plan::Full(None));

    let names = write_chain(&d.0, 0, 2);
    let points = points_of(&d.0);
    let last = points[2].manifest.as_ref().unwrap().disks[0]
        .snapshot
        .clone();
    let mut m = ConnectionModel::default();
    base(&mut m, &names[2], &last);
    let delta = Plan::Delta {
        parent: names[2].clone(),
        chain: "chain-0".into(),
        bases: vec![("d".into(), last.clone(), 10)],
    };
    assert_eq!(plan(&j, &web, &points, true, &m), delta);

    let full = |note| Plan::Full(Some(note));
    assert_eq!(
        plan(&j, &web, &points, false, &m),
        full(Note::PreviousMissing)
    );
    assert_eq!(plan(&j, &web, &[], true, &m), full(Note::PreviousMissing));
    assert_eq!(
        plan(&j, &web, &points, true, &empty),
        full(Note::BaseMissing)
    );
    // The snapshot is of another point, or has another disk.
    let mut other = ConnectionModel::default();
    base(&mut other, &names[1], &last);
    assert_eq!(
        plan(&j, &web, &points, true, &other),
        full(Note::BaseMismatch)
    );
    let mut other = ConnectionModel::default();
    base(&mut other, &names[2], "another");
    assert_eq!(
        plan(&j, &web, &points, true, &other),
        full(Note::BaseMismatch)
    );
    // Enough deltas: a new chain, as expected.
    let two = Job { full_every: 2, ..j };
    assert_eq!(plan(&two, &web, &points, true, &m), Plan::Full(None));
}

#[test]
fn the_settings_kept_leave_the_pool_behind() {
    let mut v = vm("u", "web", &["t"]);
    v.vcpus_max = 4;
    v.nvram.insert("EFI-variables".into(), "x".into());
    v.other_config.insert(MARK_JOB.into(), "j".into());
    v.other_config.insert("mac_seed".into(), "s".into());
    v.other_config.insert("folder".into(), "/a".into());
    v.affinity = Ref::new("OpaqueRef:host");
    v.is_a_template = true;
    let c = portable_config(&v);
    assert_eq!((c.vcpus_max, c.tags.len(), c.nvram.len()), (4, 1, 1));
    assert_eq!(c.other_config.len(), 1);
    assert!(!c.is_a_template && c.uuid.is_empty() && c.affinity == Ref::default());
    // Through the manifest's JSON and back.
    let text = serde_json::to_string(&c).unwrap();
    assert_eq!(serde_json::from_str::<VmRecord>(&text).unwrap(), c);
}

#[test]
fn the_state_keeps_the_last_runs() {
    let d = Dir::new("state");
    let path = d.0.join(STATE_FILE);
    let mut s = State::default();
    for i in 0..40 {
        s.record(
            "night.ly \"x\"",
            Run {
                start: i,
                end: i + 1,
                outcome: Outcome::Failed,
                error: None,
                vms: vec![VmRun {
                    vm: "web".into(),
                    uuid: "u".into(),
                    outcome: Outcome::Failed,
                    kind: Some(PointKind::Delta),
                    point: String::new(),
                    bytes: 7,
                    seconds: 1,
                    notes: vec![Note::BaseMissing],
                    error: Some(Failure {
                        code: "SR_FULL".into(),
                        params: vec!["1".into()],
                        text: "full".into(),
                    }),
                    test: None,
                }],
            },
        );
    }
    s.save(&path).unwrap();
    let read = State::load(&path);
    assert_eq!(read, s);
    let runs = &read.job["night.ly \"x\""].runs;
    assert_eq!((runs.len(), runs[0].start, runs[0].bytes()), (30, 10, 7));
    std::fs::write(&path, "not toml [").unwrap();
    assert_eq!(State::load(&path), State::default());
}

#[test]
fn scheduler_entries_quote_the_program() {
    let cron = scheduler_entry(Scheduler::Cron, "/opt/50% off/it's/rexencenter");
    assert!(
        cron.contains("'/opt/50\\% off/it'\\''s/rexencenter' --backup"),
        "{cron}"
    );
    let unit = scheduler_entry(Scheduler::Systemd, "/opt/50% off/rexencenter");
    assert!(
        unit.contains("ExecStart=\"/opt/50%% off/rexencenter\" --backup"),
        "{unit}"
    );
    assert!(unit.contains("OnCalendar=*:0/15"));
    let plist = scheduler_entry(Scheduler::Launchd, "/Apps/A&B/rexencenter");
    assert!(plist.contains("<string>/Apps/A&amp;B/rexencenter</string>"));
    assert!(plist.contains("<integer>900</integer>"));
    let task = scheduler_entry(Scheduler::Schtasks, r"C:\Program Files\rexencenter.exe");
    assert!(task.contains(r#"/TR "\"C:\Program Files\rexencenter.exe\" --backup""#));
}
