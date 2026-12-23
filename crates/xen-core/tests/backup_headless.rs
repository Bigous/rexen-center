//! `rexencenter --backup` on the mock: which jobs run, what is printed,
//! the exit codes, and that a job that cannot start says why and stays due.

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use xapi::Endpoint;
use xapi_mock::MockServer;
use xen_core::backup::{self, Every, Job, Jobs, Mode, Outcome, Schedule, State};
use xen_core::backup_headless::{self, Options};
use xen_core::backup_run::errors;
use xen_core::secrets::ReadOnlySecrets;
use xen_core::{BackendOptions, ConfigPaths, MemorySecretStore, Store};

const DB: &str = "0b0b0b0b-0000-4000-8000-000000000002";
const WEB: &str = "0b0b0b0b-0000-4000-8000-000000000001";

struct Bench {
    server: MockServer,
    secrets: Arc<MemorySecretStore>,
    dir: PathBuf,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Bench {
    async fn new(tls: bool) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("rexen-headless-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("to")).unwrap();
        let server = MockServer::start(tls).await;
        server.set_task_timing(1, Duration::from_millis(5));
        server.set_xva_blocks(64 << 10, 6);
        let b = Self {
            server,
            secrets: Arc::new(MemorySecretStore::new()),
            dir,
        };
        b.save_server("root", Some(xapi_mock::PASSWORD));
        b
    }

    fn config(&self) -> PathBuf {
        self.dir.join("config")
    }

    fn save_server(&self, user: &str, password: Option<&str>) {
        let store = Store::open(ConfigPaths::at(self.config()), self.secrets.clone());
        let endpoint = Endpoint::parse(&self.server.address()).unwrap();
        if let Some(p) = password {
            store.save_password(user, &endpoint, p).unwrap();
        }
        store.remember_server(None, &endpoint.to_string(), user);
    }

    fn job(&self, name: &str, vms: &[&str]) -> Job {
        Job {
            name: name.into(),
            server: self.server.address(),
            vms: vms.iter().map(|v| (*v).to_owned()).collect(),
            mode: Mode::Incremental,
            destination: self.dir.join("to").display().to_string(),
            schedule: Schedule {
                every: Every::Hour,
                at: "00:00".into(),
                days: Vec::new(),
            },
            ..Job::default()
        }
    }

    /// Saves the jobs, seen for the first time `ago` seconds ago.
    fn save(&self, jobs: Vec<Job>, ago: i64) {
        let mut state = State::default();
        for j in &jobs {
            state.job.entry(j.name.clone()).or_default().first_seen = Some(backup::now() - ago);
        }
        state.save(&self.config().join(backup::STATE_FILE)).unwrap();
        Jobs { jobs }
            .save(&self.config().join(backup::CONFIG_FILE))
            .unwrap();
    }

    fn state(&self, job: &str) -> backup::JobState {
        State::load(&self.config().join(backup::STATE_FILE))
            .job
            .get(job)
            .cloned()
            .unwrap_or_default()
    }

    async fn run(&self, options: Options) -> (i32, Vec<String>) {
        self.run_until(options, std::future::pending()).await
    }

    async fn run_until(
        &self,
        options: Options,
        stop: impl Future<Output = ()>,
    ) -> (i32, Vec<String>) {
        let store = Arc::new(Store::open_read_only(
            ConfigPaths::at(self.config()),
            Arc::new(ReadOnlySecrets(self.secrets.clone())),
        ));
        let out = Mutex::new(Vec::new());
        let code = tokio::time::timeout(
            Duration::from_secs(40),
            backup_headless::run(
                store.clone(),
                BackendOptions {
                    transfer_buffer: 16 << 10,
                    task_poll_interval: Duration::from_millis(10),
                    ..common::fast_options(store)
                },
                options,
                stop,
                |line| out.lock().unwrap().push(line.to_owned()),
            ),
        )
        .await
        .expect("--backup ends");
        (code, out.into_inner().unwrap())
    }

    fn points(&self) -> usize {
        fn below(dir: &Path) -> usize {
            std::fs::read_dir(dir)
                .unwrap()
                .filter_map(Result::ok)
                .map(|e| {
                    if e.file_name() == backup::MANIFEST_FILE {
                        1
                    } else if e.path().is_dir() {
                        below(&e.path())
                    } else {
                        0
                    }
                })
                .sum()
        }
        below(&self.dir.join("to"))
    }
}

fn named(job: &str) -> Options {
    Options {
        job: Some(job.into()),
        ..Options::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runs_what_is_due_and_nothing_else() {
    let b = Bench::new(false).await;
    let mut off = b.job("off", &[WEB]);
    off.enabled = false;
    b.save(vec![b.job("nightly", &[DB]), off], 2 * 3600);
    let settings = std::fs::read(b.config().join("settings.toml")).unwrap();

    let (code, out) = b.run(Options::default()).await;
    assert_eq!(code, 0, "{out:?}");
    assert_eq!(out[0], "nightly: started");
    assert!(
        out[1].starts_with("nightly: db-01: full backup, "),
        "{out:?}"
    );
    assert_eq!(out.len(), 2, "{out:?}");
    assert_eq!(b.points(), 1);
    let s = b.state("nightly");
    assert_eq!(s.runs.len(), 1);
    assert_eq!(s.runs[0].outcome, Outcome::Succeeded);
    assert!(s.last_start.is_some());
    // It logged out, and changed nothing of the saved servers.
    assert_eq!(b.server.call_count("session.logout"), 1);
    assert_eq!(
        std::fs::read(b.config().join("settings.toml")).unwrap(),
        settings
    );

    // Not due again until the next hour.
    let (code, out) = b.run(Options::default()).await;
    assert_eq!(
        (code, out.as_slice()),
        (0, &["no backup job is due".to_owned()][..])
    );
    // Named, it runs, and so does a disabled one.
    let (code, out) = b.run(named("nightly")).await;
    assert_eq!(code, 0);
    assert!(out[1].contains("delta backup"), "{out:?}");
    let (code, _) = b.run(named("off")).await;
    assert_eq!(code, 0);
    assert_eq!(b.points(), 3);

    let (code, out) = b
        .run(Options {
            list: true,
            ..Options::default()
        })
        .await;
    assert_eq!(code, 0);
    let text = out.join("\n");
    assert!(text.contains("nightly\n  server: "), "{text}");
    assert!(text.contains("next run: disabled"), "{text}");
    assert_eq!(text.matches(" succeeded").count(), 2, "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_job_waits_for_its_time() {
    let b = Bench::new(false).await;
    // Weekly, on the day that is three days away.
    let days = backup::Day::ALL;
    let today = (backup::now() + backup::local_offset(backup::now())).div_euclid(86_400) + 3;
    let mut job = b.job("weekly", &[DB]);
    job.schedule = Schedule {
        every: Every::Week,
        at: "12:00".into(),
        days: vec![days[(today + 3).rem_euclid(7) as usize]],
    };
    Jobs { jobs: vec![job] }
        .save(&b.config().join(backup::CONFIG_FILE))
        .unwrap();
    let (code, out) = b.run(Options::default()).await;
    assert_eq!(code, 0);
    assert_eq!(out, ["no backup job is due"]);
    assert!(b.state("weekly").first_seen.is_some());
    assert_eq!(b.server.call_count("session.login_with_password"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_configuration_ends_with_2() {
    let b = Bench::new(false).await;
    b.save(vec![b.job("nightly", &[DB])], 0);
    let (code, out) = b.run(named("nigthly")).await;
    assert_eq!(code, 2);
    assert_eq!(out, ["no backup job is named 'nigthly'"]);
    let other = |p: &str| Options {
        config: Some(b.dir.join(p)),
        ..Options::default()
    };
    let (code, out) = b.run(other("none.toml")).await;
    assert_eq!(code, 2);
    assert!(out[0].ends_with("no such file"), "{out:?}");
    std::fs::write(b.dir.join("bad.toml"), "[[job]]\nname = 3\n").unwrap();
    let (code, out) = b.run(other("bad.toml")).await;
    assert_eq!(code, 2);
    assert!(
        out[0].starts_with("invalid backup configuration"),
        "{out:?}"
    );
    // No jobs at all is not an error.
    std::fs::remove_file(b.config().join(backup::CONFIG_FILE)).unwrap();
    let (code, _) = b.run(Options::default()).await;
    assert_eq!(code, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_vm_that_fails_ends_with_1() {
    let b = Bench::new(false).await;
    b.save(vec![b.job("nightly", &[DB, "gone"])], 2 * 3600);
    let (code, out) = b.run(Options::default()).await;
    assert_eq!(code, 1, "{out:?}");
    assert!(
        out.iter().any(|l| l.starts_with("nightly: gone: failed: ")),
        "{out:?}"
    );
    assert!(
        out.iter()
            .any(|l| l.starts_with("nightly: db-01: full backup")),
        "{out:?}"
    );
    assert_eq!(b.points(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_that_cannot_start_says_why_and_stays_due() {
    let b = Bench::new(false).await;
    let mut lost = b.job("lost", &[DB]);
    lost.server = "192.0.2.9".into();
    b.save(vec![lost, b.job("nightly", &[DB])], 2 * 3600);
    // The other job runs all the same.
    let (code, out) = b.run(Options::default()).await;
    assert_eq!(code, 2);
    assert_eq!(out[0], "lost: 192.0.2.9 is not a saved server");
    assert_eq!(b.points(), 1);
    let s = b.state("lost");
    assert_eq!(s.last_start, None, "still due");
    assert_eq!(s.runs[0].error.as_ref().unwrap().code, errors::NOT_STARTED);
    // Night after night: one entry.
    b.run(Options::default()).await;
    assert_eq!(b.state("lost").runs.len(), 1);
    let log = std::fs::read_to_string(b.config().join("logs/backup.jsonl")).unwrap();
    assert!(log.contains("not a saved server"), "{log}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_or_missing_password_is_told() {
    let b = Bench::new(false).await;
    b.save(vec![b.job("nightly", &[DB])], 2 * 3600);
    b.save_server("root", Some("not-the-password"));
    let (code, out) = b.run(Options::default()).await;
    assert_eq!(code, 2);
    assert!(out[0].starts_with("nightly: "), "{out:?}");
    assert!(!out.join("\n").contains("not-the-password"));
    b.save_server("someone", None);
    let (code, out) = b.run(Options::default()).await;
    assert_eq!(code, 2);
    assert!(out[0].contains("no saved password"), "{out:?}");
    assert_eq!(b.points(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_certificate_is_never_accepted() {
    let b = Bench::new(true).await;
    b.save(vec![b.job("nightly", &[DB])], 2 * 3600);
    let (code, out) = b.run(Options::default()).await;
    assert_eq!(code, 2);
    assert!(out[0].contains("not trusted yet"), "{out:?}");
    assert_eq!(b.server.call_count("session.login_with_password"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_role_that_may_not_back_up_is_told_before_anything_starts() {
    let b = Bench::new(false).await;
    b.save_server("vm-operator-user", Some("vm-operator-password"));
    b.save(vec![b.job("nightly", &[DB])], 2 * 3600);
    let (code, out) = b.run(Options::default()).await;
    assert_eq!(code, 2, "{out:?}");
    assert!(
        out[0].contains("vm-operator-user may not run this backup; it needs one of the roles: "),
        "{out:?}"
    );
    assert!(out[0].contains("pool-admin"), "{out:?}");
    assert_eq!(b.server.call_count("Async.VM.snapshot"), 0);
    assert_eq!(b.points(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_termination_signal_cancels_and_leaves_nothing() {
    let b = Bench::new(false).await;
    b.server.set_xva_blocks(256 << 10, 8);
    b.server
        .set_transfer_pace(4 << 10, Duration::from_millis(40));
    let mut job = b.job("nightly", &[DB]);
    job.mode = Mode::Full;
    b.save(vec![job, b.job("second", &[DB])], 2 * 3600);
    let to = b.dir.join("to");
    let started = async {
        // The point's folder is there: the transfer is under way.
        loop {
            let begun = std::fs::read_dir(&to).unwrap().next().is_some();
            if begun {
                tokio::time::sleep(Duration::from_millis(100)).await;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let (code, out) = b.run_until(Options::default(), Box::pin(started)).await;
    assert_eq!(code, 1, "{out:?}");
    assert_eq!(out.last().unwrap(), "nightly: cancelled");
    assert!(!out.iter().any(|l| l.starts_with("second")), "{out:?}");
    assert_eq!(std::fs::read_dir(&to).unwrap().count(), 0);
    assert_eq!(b.state("nightly").runs[0].outcome, Outcome::Cancelled);
    assert!(b.server.tasks().is_empty());
}
