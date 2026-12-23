//! Backups in the window against the mock: a job made with the wizard and
//! run at once, its increments and history, a point verified and restored
//! (the disks hash to the originals), the restore test, a run cancelled,
//! Properties, Enable, Delete, the Snapshots tab, the scheduler's entry,
//! a role that may not, and the health check that knows the jobs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xapi::Ref;
use xen_core::ConfigPaths;
use xen_core::backup::{self, Job, Jobs, Mode, Outcome, State};

use super::provisioning::{catch_up, conn_id, last_enabled, press, select, select_vm, shows, tab};
use super::xva::{open_menu, succeeded, wait_end};
use super::*;
use crate::backup_strings::backup_strings;
use crate::backup_ui::{BackupUi, JobPage, RestorePage};

const DB: &str = "OpaqueRef:vm-db";
const DB_UUID: &str = "0b0b0b0b-0000-4000-8000-000000000002";
const DB_VDI: &str = "OpaqueRef:vdi-db-root";
const RUN: &str = "Backing up the VMs of job 'nightly' on 'Lab Pool'";
const RESTORE: &str = "Restoring VM 'db-01' to 'Lab Pool'";

pub(super) struct Folders(PathBuf);

impl Folders {
    pub(super) fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("rexen-backup-ui-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("to")).unwrap();
        std::fs::create_dir_all(dir.join("config")).unwrap();
        Self(dir)
    }

    pub(super) fn config(&self) -> PathBuf {
        self.0.join("config")
    }

    pub(super) fn to(&self) -> PathBuf {
        self.0.join("to")
    }

    fn jobs(&self) -> Jobs {
        Jobs::load(&self.config().join(backup::CONFIG_FILE)).unwrap()
    }

    fn state(&self, job: &str) -> backup::JobState {
        State::load(&self.config().join(backup::STATE_FILE))
            .job
            .get(job)
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn store(&self) -> Arc<Store> {
        Arc::new(Store::open(
            ConfigPaths::at(self.config()),
            Arc::new(xen_core::MemorySecretStore::new()),
        ))
    }

    fn points(&self) -> Vec<String> {
        backup::scan(&self.to())
            .into_iter()
            .flat_map(|v| v.points)
            .map(|p| p.name)
            .collect()
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn window_with(
    runtime: &tokio::runtime::Runtime,
    jobs: impl FnOnce(&MockServer, &Path) -> Vec<Job>,
) -> (Folders, MockServer, Harness<'static, XenAdminApp>) {
    let folders = Folders::new();
    let server = runtime.block_on(MockServer::start(false));
    server.set_task_timing(1, Duration::from_millis(10));
    server.set_xva_blocks(64 << 10, 4);
    let jobs = jobs(&server, &folders.to());
    if !jobs.is_empty() {
        Jobs { jobs }
            .save(&folders.config().join(backup::CONFIG_FILE))
            .unwrap();
    }
    let dir = folders.config();
    let mut h = app_harness_wrapped(runtime, folders.store(), move |app| {
        app.with_backups(BackupUi::new(Some(dir)))
    });
    connect_through_dialog(&mut h, &server.address(), xapi_mock::PASSWORD);
    step_until(&mut h, "tree", |h| {
        shows(h, "Lab Pool") && first_conn(h).is_some_and(|c| c.rbac.is_some())
    });
    settle(&mut h);
    (folders, server, h)
}

pub(super) fn job(server: &MockServer, to: &Path) -> Job {
    Job {
        name: "nightly".into(),
        server: server.address(),
        vms: vec![DB_UUID.into()],
        mode: Mode::Incremental,
        destination: to.display().to_string(),
        ..Job::default()
    }
}

fn open_backups(h: &mut Harness<'_, XenAdminApp>) {
    open_menu(h, strings().menu_tools);
    press(h, backup_strings().menu_backups);
    assert!(h.state().backup.manage.is_some());
}

/// The dialog is as big as its contents, not as the main window.
fn fits(h: &Harness<'_, XenAdminApp>, id: &str) {
    let rect = h
        .ctx
        .memory(|m| m.area_rect(egui::Id::unique(id)))
        .unwrap_or_else(|| panic!("no dialog {id}"));
    assert!(
        rect.height() < 700.0 && rect.width() < 1000.0,
        "{id}: {rect:?}"
    );
}

fn type_in(h: &mut Harness<'_, XenAdminApp>, label: &str, text: &str) {
    h.get_by_label(label).focus();
    settle(h);
    h.get_by_label(label).type_text(text);
}

/// Runs the job shown and waits for its end.
fn run_now(h: &mut Harness<'_, XenAdminApp>) {
    let count = |h: &Harness<'_, XenAdminApp>| {
        h.state()
            .backend
            .state()
            .operations
            .iter()
            .filter(|o| i18n::operation_title(&o.kind, &o.server) == RUN && !o.is_running())
            .count()
    };
    let before = count(h);
    step_until(h, "Run Now", |h| {
        last_enabled(h, backup_strings().button_run)
    });
    press(h, backup_strings().button_run);
    step_until(h, "the run's end", |h| count(h) > before);
    // The files are looked at once a second.
    std::thread::sleep(Duration::from_millis(1050));
    catch_up(h);
}

#[test]
fn a_job_is_made_and_run_and_its_vm_restored() {
    let runtime = runtime();
    let (folders, server, mut h) = window_with(&runtime, |_, _| Vec::new());
    let s = backup_strings();
    let n = crate::net_strings::net_strings();
    open_backups(&mut h);
    assert!(shows(&h, s.no_jobs));
    fits(&h, "backups");

    // ---- the wizard
    press(&mut h, s.button_new);
    assert!(!last_enabled(&h, n.next), "a name is needed");
    type_in(&mut h, s.name_label, "nightly");
    settle(&mut h);
    press(&mut h, n.next);
    let page = |h: &Harness<'_, XenAdminApp>| h.state().backup.job.as_ref().map(|j| j.page);
    assert_eq!(page(&h), Some(JobPage::Server));
    press(&mut h, n.next);
    assert_eq!(page(&h), Some(JobPage::Vms));
    assert!(!last_enabled(&h, n.next), "a VM or a tag is needed");
    // Neither the template, the snapshot nor the control domain is there.
    assert!(!shows(&h, "Control domain on host: xcp-host-01"));
    press(&mut h, "db-01");
    assert!(shows(&h, "VMs backed up: 1"));
    press(&mut h, n.next);
    assert_eq!(page(&h), Some(JobPage::Mode));
    assert!(shows(&h, s.mode_incremental_blurb), "the snapshot's cost");
    press(&mut h, n.next);
    // The destination must be a folder.
    type_in(&mut h, s.destination_label, "backups");
    settle(&mut h);
    press(&mut h, n.next);
    assert_eq!(page(&h), Some(JobPage::Destination));
    assert!(shows(&h, s.destination_absolute));
    crate::file_dialog::tests::answer_next(folders.to().to_str());
    press(&mut h, strings().browse);
    assert!(h.query_by_label_contains(" free. The disks of").is_some());
    press(&mut h, n.next);
    assert_eq!(page(&h), Some(JobPage::Schedule));
    assert!(h.query_by_label_contains("Next run: ").is_some());
    press(&mut h, s.every_week);
    assert!(!last_enabled(&h, n.next), "a day is needed");
    press(&mut h, "Monday");
    press(&mut h, n.next);
    assert_eq!(page(&h), Some(JobPage::Retention));
    press(&mut h, n.next);
    assert_eq!(page(&h), Some(JobPage::Test));
    press(&mut h, n.next);
    assert_eq!(page(&h), Some(JobPage::Finish));
    assert!(shows(&h, "Weekly at 2:00 AM on Monday"));
    press(&mut h, s.run_now);
    press(&mut h, s.finish);
    assert!(h.state().backup.job.is_none());

    // ---- its first run
    let status = wait_end(&mut h, RUN);
    assert!(succeeded(&status), "{status:?}");
    let jobs = folders.jobs();
    assert_eq!(jobs.jobs.len(), 1);
    let j = &jobs.jobs[0];
    assert_eq!(
        (j.name.as_str(), j.vms.as_slice()),
        ("nightly", &[DB_UUID.to_owned()][..])
    );
    assert_eq!(j.schedule.days, [backup::Day::Mon]);
    assert_eq!(j.server, server.address());
    std::thread::sleep(Duration::from_millis(1050));
    catch_up(&mut h);
    let first = server.vdi_content_digest(DB_VDI);
    // ---- and an increment
    server.write_vdi(DB_VDI, 1, 0xAB);
    let second = server.vdi_content_digest(DB_VDI);
    assert_ne!(first, second);
    run_now(&mut h);
    assert_eq!(folders.state("nightly").runs.len(), 2);
    let points = folders.points();
    assert_eq!(points.len(), 2, "{points:?}");
    assert!(points[0].ends_with("-delta") && points[1].ends_with("-full"));
    // The history opens to the VMs.
    let heads = h.query_all_by_label("[+] 1 of 1 VMs").count();
    assert_eq!(heads, 2);
    h.get_all_by_label("[+] 1 of 1 VMs").next().unwrap().click();
    settle(&mut h);
    assert!(h.query_by_label_contains("db-01: Incremental, ").is_some());
    fits(&h, "backups");

    // ---- Restore...
    press(&mut h, s.button_restore);
    step_until(&mut h, "the points", |h| shows(h, s.point_complete));
    assert!(shows(&h, "db-01 (Lab Pool)"));
    assert!(!last_enabled(&h, n.next), "a point is needed");
    let vm = &backup::scan(&folders.to())[0];
    let dates: Vec<String> = vm
        .points
        .iter()
        .map(|p| {
            let t = p.manifest.as_ref().unwrap().created;
            crate::vmss_ui::short_text(t + backup::local_offset(t))
        })
        .collect();
    // Both may be of the same minute: the newest is the first row.
    let row = |h: &mut Harness<'_, XenAdminApp>, i: usize| {
        let same: Vec<_> = h
            .get_all_by_label(&dates[i])
            .filter(|n| {
                n.accesskit_node()
                    .bounding_box()
                    .is_some_and(|b| b.x0 > 0.0)
            })
            .collect();
        let at = same.len() - if dates[0] == dates[1] { 2 - i } else { 1 };
        same[at].click();
        h.step();
        settle(h);
    };
    row(&mut h, 0);
    assert_eq!(
        h.state().backup.restore.as_ref().unwrap().point.as_ref(),
        Some(&vm.points[0].dir)
    );
    press(&mut h, s.verify_button);
    let verify = format!("Verifying the backup {} of VM 'db-01'", vm.points[0].name);
    assert!(succeeded(&wait_end(&mut h, &verify)));
    assert!(shows(&h, &format!("{verify}: succeeded")));
    press(&mut h, n.next);
    let page = |h: &Harness<'_, XenAdminApp>| h.state().backup.restore.as_ref().map(|r| r.page);
    assert_eq!(page(&h), Some(RestorePage::Home));
    press(&mut h, "Lab Pool");
    press(&mut h, n.next);
    assert_eq!(page(&h), Some(RestorePage::Storage));
    assert!(last_enabled(&h, n.next));
    press(&mut h, n.next);
    assert_eq!(page(&h), Some(RestorePage::Network));
    press(&mut h, n.next);
    assert_eq!(page(&h), Some(RestorePage::Finish));
    press(&mut h, s.verify_first);
    let vms = server.refs("vm");
    press(&mut h, s.restore_button);
    let status = wait_end(&mut h, RESTORE);
    assert!(succeeded(&status), "{status:?}");
    let made: Vec<String> = server
        .refs("vm")
        .into_iter()
        .filter(|v| !vms.contains(v))
        .collect();
    assert_eq!(made.len(), 1);
    let disks: Vec<String> = refs_of(&server, "vm", &made[0], "VBDs")
        .iter()
        .filter(|b| server.field("vbd", b, "type") == Some("Disk".into()))
        .map(|b| server.field("vbd", b, "VDI").unwrap())
        .map(|v| server.vdi_content_digest(v.as_str().unwrap()))
        .collect();
    assert!(disks.contains(&second), "the increment is there");
    let mac = |vm: &str| {
        let vif = &refs_of(&server, "vm", vm, "VIFs")[0];
        server.field("vif", vif, "MAC").unwrap()
    };
    assert_ne!(mac(&made[0]), mac(DB), "a new MAC address");
}

fn refs_of(server: &MockServer, class: &str, r: &str, field: &str) -> Vec<String> {
    server
        .field(class, r, field)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

#[test]
fn the_snapshot_is_the_jobs_and_deleting_the_job_can_take_all() {
    let runtime = runtime();
    let (folders, server, mut h) = window_with(&runtime, |s, to| vec![job(s, to)]);
    let s = backup_strings();
    open_backups(&mut h);
    run_now(&mut h);
    let kept = |server: &MockServer| {
        server
            .refs("vm")
            .into_iter()
            .filter(|v| {
                server
                    .field("vm", v, "other_config")
                    .is_some_and(|o| o.get(backup::MARK_JOB).is_some())
            })
            .count()
    };
    assert_eq!(kept(&server), 1);
    press(&mut h, s.button_close);
    assert!(h.state().backup.manage.is_none());

    // ---- the Snapshots tab says whose it is, and so does deleting it
    select_vm(&mut h, DB);
    tab(&mut h, crate::prov_strings::prov_strings().tab_snapshots);
    let owned = "Kept by the backup job 'nightly' as the base of its next increment.";
    step_until(&mut h, "the note", |h| shows(h, owned));
    let name = server
        .refs("vm")
        .into_iter()
        .filter_map(|v| server.field("vm", &v, "name_label"))
        .find(|n| n.as_str().is_some_and(|n| n.contains("(nightly)")))
        .unwrap();
    press(&mut h, name.as_str().unwrap());
    press(&mut h, crate::prov_strings::prov_strings().delete);
    assert!(
        h.query_by_label_contains("Without it, the next run makes a full backup.")
            .is_some()
    );
    press(&mut h, crate::i18n::strings().cancel);
    assert_eq!(kept(&server), 1);

    // ---- No keeps the job
    open_backups(&mut h);
    press(&mut h, s.button_delete);
    fits(&h, "backups");
    press(&mut h, s.no);
    assert_eq!(folders.jobs().jobs.len(), 1);
    // ---- Yes, with the files and the snapshot
    press(&mut h, s.button_delete);
    let files = fill(
        s.delete_files,
        &[("folder", &folders.to().display().to_string())],
    );
    press(&mut h, &files);
    press(&mut h, s.yes);
    assert!(folders.jobs().jobs.is_empty());
    assert!(folders.state("nightly").runs.is_empty());
    step_until(&mut h, "the snapshot gone", |_| kept(&server) == 0);
    step_until(&mut h, "the points gone", |_| {
        std::fs::read_dir(folders.to()).unwrap().next().is_none()
    });
    assert!(h.state().errors.is_empty(), "{:?}", h.state().errors);
}

#[test]
fn properties_enable_and_the_schedulers_entry() {
    let runtime = runtime();
    let (folders, server, mut h) = window_with(&runtime, |s, to| {
        let mut other = job(s, to);
        other.name = "other".into();
        other.server = "192.0.2.77".into();
        other.vms = vec!["web-01".into()];
        vec![job(s, to), other]
    });
    let s = backup_strings();
    open_backups(&mut h);
    // ---- Disable and Enable: counted from now
    press(&mut h, s.button_disable);
    assert!(!folders.jobs().get("nightly").unwrap().enabled);
    press(&mut h, s.button_enable);
    assert!(folders.jobs().get("nightly").unwrap().enabled);
    let seen = folders.state("nightly").first_seen.unwrap();
    assert!(backup::now() - seen < 30);

    // ---- Properties
    press(&mut h, s.button_properties);
    fits(&h, "backup-job-properties");
    let title = fill(s.properties_title, &[("name", "nightly")]);
    assert!(shows(&h, &title));
    for page in [s.page_vms, s.page_mode, s.page_destination, s.page_schedule] {
        press(&mut h, page);
        fits(&h, "backup-job-properties");
    }
    press(&mut h, s.page_test);
    press(&mut h, s.test_on);
    press(&mut h, s.page_mode);
    press(&mut h, s.mode_full);
    press(&mut h, s.page_vms);
    press(&mut h, "db-01");
    press(&mut h, s.ok);
    assert!(shows(&h, s.err_no_vms), "what is wrong is told");
    press(&mut h, "db-01");
    press(&mut h, s.ok);
    assert!(h.state().backup.job.is_none());
    let jobs = folders.jobs();
    let j = jobs.get("nightly").unwrap();
    assert_eq!(j.mode, Mode::Full);
    assert_eq!(j.vms, [DB_UUID]);
    assert!(j.test_sr.is_some());
    assert!(jobs.get("other").is_some(), "the others are kept");

    // ---- a job of a server that is not connected
    press(&mut h, "other");
    assert!(!last_enabled(&h, s.button_run));
    assert!(shows(&h, "Connect to 192.0.2.77 to run this job."));

    // ---- the run tests the restore as well
    press(&mut h, "nightly");
    let vms = server.refs("vm").len();
    run_now(&mut h);
    let runs = folders.state("nightly").runs;
    assert_eq!(runs[0].outcome, Outcome::Succeeded, "{runs:?}");
    assert!(runs[0].vms[0].test.is_some());
    assert_eq!(server.refs("vm").len(), vms, "the test's VM is gone");

    // ---- Schedule on This Computer...
    press(&mut h, s.button_schedule);
    fits(&h, "backup-schedule-help");
    press(&mut h, s.scheduler_cron);
    let entry = h
        .get_all_by_role(Role::MultilineTextInput)
        .last()
        .and_then(|n| n.value())
        .unwrap_or_default();
    assert!(entry.contains("*/15 * * * * "), "{entry}");
    assert!(entry.contains(" --backup"), "{entry}");
    press(&mut h, s.copy);
}

#[test]
fn a_run_is_cancelled_from_the_events() {
    let runtime = runtime();
    let (folders, server, mut h) = window_with(&runtime, |s, to| {
        let mut j = job(s, to);
        j.mode = Mode::Full;
        vec![j]
    });
    server.set_xva_blocks(256 << 10, 8);
    server.set_transfer_pace(4 << 10, Duration::from_millis(30));
    let vms = server.refs("vm").len();
    open_backups(&mut h);
    press(&mut h, backup_strings().button_run);
    step_until(&mut h, "the transfer", |h| {
        h.query_by_label_contains("0 of 1 VMs done: db-01 (")
            .is_some()
    });
    // While it runs it can be neither run again nor deleted.
    assert!(!last_enabled(&h, backup_strings().button_run));
    assert!(!last_enabled(&h, backup_strings().button_delete));
    let op = h
        .state()
        .backend
        .state()
        .operations
        .iter()
        .find(|o| i18n::operation_title(&o.kind, &o.server) == RUN)
        .unwrap()
        .clone();
    assert!(op.can_cancel());
    h.state()
        .backend
        .send(Command::CancelOperation { operation: op.id });
    let status = wait_end(&mut h, RUN);
    assert!(
        matches!(status, xen_core::OperationStatus::Cancelled),
        "{status:?}"
    );
    assert_eq!(server.refs("vm").len(), vms);
    assert!(folders.points().is_empty());
    assert_eq!(folders.state("nightly").runs[0].outcome, Outcome::Cancelled);
}

#[test]
fn a_damaged_point_is_shown_and_cannot_be_restored() {
    let runtime = runtime();
    let (folders, _server, mut h) = window_with(&runtime, |s, to| vec![job(s, to)]);
    let s = backup_strings();
    let n = crate::net_strings::net_strings();
    open_backups(&mut h);
    run_now(&mut h);
    let dir = backup::scan(&folders.to())[0].points[0].dir.clone();
    let vhd = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().contains(".vhd"))
        .unwrap();
    // The same size, another content: found when verifying.
    let mut bytes = std::fs::read(&vhd).unwrap();
    let half = bytes.len() / 2;
    bytes[half] ^= 0xff;
    std::fs::write(&vhd, &bytes).unwrap();
    press(&mut h, s.button_close);
    let c = conn_id(&h);
    // From the server's menu.
    select(&mut h, Selection::Host(c, Ref::new("OpaqueRef:host-0001")));
    open_menu(&mut h, strings().menu_file);
    press(&mut h, s.menu_restore);
    step_until(&mut h, "the points", |h| shows(h, s.point_complete));
    let created = backup::Point::read(&dir).manifest.unwrap().created;
    let date = crate::vmss_ui::short_text(created + backup::local_offset(created));
    press(&mut h, &date);
    press(&mut h, s.verify_button);
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    let title = format!("Verifying the backup {name} of VM 'db-01'");
    assert!(!succeeded(&wait_end(&mut h, &title)));
    assert!(
        h.query_all_by_label_contains("A file of the backup is damaged: ")
            .next()
            .is_some()
    );
    // Cut short: found when looking.
    std::fs::write(&vhd, &bytes[..half]).unwrap();
    press(&mut h, s.source_look);
    step_until(&mut h, "the point", |h| {
        h.query_by_label_contains("Incomplete: ").is_some()
    });
    press(&mut h, &date);
    assert!(!last_enabled(&h, n.next));
    assert!(!last_enabled(&h, s.verify_button));
}

#[test]
fn the_health_check_knows_the_jobs() {
    use xen_core::health::Check;
    let runtime = runtime();
    let web = "0b0b0b0b-0000-4000-8000-000000000001";
    let said = |h: &Harness<'_, XenAdminApp>| -> String {
        let c = conn_id(h);
        h.state()
            .health
            .findings(c)
            .iter()
            .filter(|f| f.check == Check::NoSchedule)
            .map(|f| f.statement_en())
            .collect()
    };
    let shown = |jobs: bool| {
        let store_on = |h: &mut Harness<'_, XenAdminApp>| {
            let mut health = h.state().backend.state().settings.health.clone();
            health.set_on(Check::NoSchedule, true);
            h.state()
                .backend
                .send(Command::SetHealthOptions(Box::new(health)));
            catch_up(h);
        };
        let (_folders, _server, mut h) = window_with(&runtime, |s, to| {
            let mut j = job(s, to);
            j.vms = vec![web.into()];
            if jobs { vec![j] } else { Vec::new() }
        });
        store_on(&mut h);
        said(&h)
    };
    assert!(shown(false).contains("web-01"), "{}", shown(false));
    assert!(!shown(true).contains("web-01"));
}
