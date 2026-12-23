//! Backups in the window (see [`xen_core::backup`] for the rules and
//! [`xen_core::backup_run`] for the work). This console's own: the
//! original has none.
//!
//! * **Backups...** (Tools menu): the jobs of `backups.toml` with their
//!   status, VMs, next run, last result and size, New..., Properties,
//!   Enable / Disable, Run Now, Delete (asked first; the restore points
//!   are kept unless its box is ticked), and the selected job's run
//!   history. **Schedule on This Computer...** shows the entry to add to
//!   the system's scheduler.
//! * **New Backup Job** and a job's **Properties**, which share their pages.
//! * **Restore from Backup...** (File menu, and the menus of pools and
//!   servers): the folder, the VM and the restore point (which can be
//!   verified or tested from there), then where the VM goes.
//!
//! The job file and the state may be written by `rexencenter --backup` at
//! any time: they are read again when they change, and a change made here
//! is applied to the file as it is then.
//!
//! Times are this computer's local ones, as the schedules are.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant, SystemTime};

use egui::{Button, ComboBox, Context, DragValue, Grid, RichText, ScrollArea, TextEdit, Ui};
use xapi::{Host, Network, Ref, Sr, Vm};
use xen_core::backup::{
    self, CONFIG_FILE, Day, Every, Failure, FoundVm, Job, JobError, Jobs, Manifest, Mode, Outcome,
    Point, PointError, PointKind, Run, STATE_FILE, Scheduler, State, VmProblem, VmRun,
};
use xen_core::backup_run::{self, RestoreSpec};
use xen_core::rbac::{self, RbacCheck};
use xen_core::{
    ActionRequest, AppState, BackendHandle, BackupKind, Command, ConnectionId, ConnectionModel,
    ConnectionView, Operation, OperationKind, OperationStatus, format, objects,
};

use crate::backup_strings::{backup_strings, job_error, note_text, point_state};
use crate::controls::{ButtonRole, dialog_buttons};
use crate::file_dialog::{Pick, path_row};
use crate::i18n::{self, fill};
use crate::ops_ui::{Entry, OpsUi};
use crate::pool_ui::{connection_name, window};
use crate::provision_ui::DialogRequest;
use crate::vmss_ui::{clock_text, short_text};
use crate::window_frame::dialog_window;
use crate::xva_ui::{error_label, nav, page_list, summary, target_picker, writable};

// ---- menu entries ----------------------------------------------------------------------

/// "Restore from Backup..." of a pool (`None`) or a server.
pub fn restore_entry(conn: &ConnectionView, host: Option<Ref<Host>>) -> Entry {
    Entry::Dialog {
        label: backup_strings().menu_restore,
        enabled: conn.status.is_connected(),
        dialog: DialogRequest::RestoreFromBackup(host),
    }
}

/// The job a snapshot belongs to, as the Snapshots tab tells it.
pub fn snapshot_note(snapshot: &xapi::VmRecord) -> Option<String> {
    let job = backup::owner_of(snapshot)?;
    Some(fill(backup_strings().snapshot_owned, &[("job", job)]))
}

/// What deleting snapshots means to the jobs that own some of them.
pub fn delete_warning(model: &ConnectionModel, snapshots: &[Ref<Vm>]) -> Option<String> {
    let jobs: BTreeSet<&str> = snapshots
        .iter()
        .filter_map(|r| backup::owner_of(model.vms.get(r)?))
        .collect();
    let lines: Vec<String> = jobs
        .iter()
        .map(|job| fill(backup_strings().snapshot_delete, &[("job", job)]))
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

// ---- texts -----------------------------------------------------------------------------

fn local_text(t: i64) -> String {
    short_text(t + backup::local_offset(t))
}

fn duration_text(seconds: i64) -> String {
    let s = backup_strings();
    let (h, m, sec) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    let args = [
        ("h", h.to_string()),
        ("m", m.to_string()),
        ("s", sec.to_string()),
    ];
    let args = args.each_ref().map(|(k, v)| (*k, v.as_str()));
    fill(
        match (h, m) {
            (0, 0) => s.duration_s,
            (0, _) => s.duration_m,
            _ => s.duration_h,
        },
        &args,
    )
}

fn size_text(bytes: u64) -> String {
    format::disk_size(i64::try_from(bytes).unwrap_or(i64::MAX))
}

fn outcome_text(o: Outcome) -> &'static str {
    let s = backup_strings();
    match o {
        Outcome::Succeeded => s.succeeded,
        Outcome::Failed => s.failed,
        Outcome::Cancelled => s.cancelled,
    }
}

fn kind_text(k: PointKind) -> &'static str {
    let s = backup_strings();
    match k {
        PointKind::Full => s.kind_full,
        PointKind::Delta => s.kind_delta,
    }
}

/// A recorded failure in the console's language (its own text for what
/// has no code).
fn failure_text(f: &Failure) -> String {
    if f.code.is_empty() {
        return f.text.clone();
    }
    i18n::describe_xapi_error(&xapi::Error::Api {
        code: f.code.clone(),
        params: f.params.clone(),
    })
}

fn at_text(time: (i64, i64)) -> String {
    clock_text(time.0 * 3600 + time.1 * 60)
}

fn day_text(d: Day, long: bool) -> &'static str {
    // The snapshot schedules count from Sunday.
    let i = Day::ALL.iter().position(|x| *x == d).unwrap_or(0) + 1;
    crate::vmss_strings::day_name((i % 7) as u8, long)
}

fn schedule_text(job: &Job) -> String {
    let s = backup_strings();
    let time = job.schedule.time().unwrap_or((0, 0));
    match job.schedule.every {
        Every::Hour => fill(s.hourly_at, &[("minute", &time.1.to_string())]),
        Every::Day => fill(s.daily_at, &[("time", &at_text(time))]),
        Every::Week => {
            let mut days = job.schedule.days.clone();
            days.sort_unstable();
            let days: Vec<&str> = days.iter().map(|d| day_text(*d, true)).collect();
            fill(
                s.weekly_at,
                &[("time", &at_text(time)), ("days", &days.join(", "))],
            )
        }
    }
}

/// How a finished operation ended, with its title.
fn result_text(op: &Operation) -> String {
    let s = backup_strings();
    let what = i18n::operation_title(&op.kind, &op.server);
    match &op.status {
        OperationStatus::Failed(why) => {
            let error = i18n::describe_operation_failure(None, why);
            fill(s.result_failed, &[("what", &what), ("error", &error)])
        }
        OperationStatus::Cancelled => fill(s.result_cancelled, &[("what", &what)]),
        _ => fill(s.result_ok, &[("what", &what)]),
    }
}

// ---- the files -------------------------------------------------------------------------

/// What tells that a file changed.
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// `backups.toml` and `backup-state.toml` as last read.
#[derive(Default)]
struct Files {
    jobs: Arc<Jobs>,
    error: Option<String>,
    state: State,
    /// Jobs another process runs, too.
    running: HashSet<String>,
    looked: Option<Instant>,
    stamps: Option<[Stamp; 2]>,
}

impl Files {
    fn look(&mut self, dir: &Path) {
        self.looked = Some(Instant::now());
        let paths = [dir.join(CONFIG_FILE), dir.join(STATE_FILE)];
        let stamps = [stamp(&paths[0]), stamp(&paths[1])];
        if self.stamps == Some(stamps) {
            return;
        }
        self.stamps = Some(stamps);
        match Jobs::load(&paths[0]) {
            Ok(jobs) => {
                self.error = None;
                if *self.jobs != jobs {
                    self.jobs = Arc::new(jobs);
                }
            }
            Err(e) => {
                self.error = Some(e);
                self.jobs = Arc::default();
            }
        }
        self.state = State::load(&paths[1]);
    }

    fn look_running(&mut self, dir: &Path) {
        self.running = self
            .jobs
            .jobs
            .iter()
            .filter(|j| backup_run::is_running(dir, &j.name))
            .map(|j| j.name.clone())
            .collect();
    }
}

/// The connection to a job's server.
fn connection_of<'a>(state: &'a AppState, job: &Job) -> Option<&'a ConnectionView> {
    state
        .connections
        .iter()
        .map(|c| &**c)
        .find(|c| c.status.is_connected() && job.is_for(&c.server, &c.model))
}

// ---- the job's pages -------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobPage {
    General,
    Server,
    Vms,
    Mode,
    Destination,
    Schedule,
    Retention,
    Test,
    Finish,
}

/// What is known of a destination folder.
struct Folder {
    path: String,
    exists: bool,
    free: Option<u64>,
}

/// New Backup Job, or a job's Properties.
pub struct JobDialog {
    new: bool,
    pub(crate) page: JobPage,
    pub(crate) job: Job,
    connection: Option<ConnectionId>,
    search: String,
    folder: Option<Folder>,
    pub(crate) run_now: bool,
    error: Option<String>,
}

/// What a job dialog ended with.
enum JobEnd {
    Open,
    Closed,
    Save,
}

impl JobDialog {
    fn new(state: &AppState) -> Self {
        let first = state.connections.iter().find(|c| c.status.is_connected());
        Self {
            new: true,
            page: JobPage::General,
            job: Job {
                server: first.map(|c| c.server.clone()).unwrap_or_default(),
                ..Job::default()
            },
            connection: first.map(|c| c.id),
            search: String::new(),
            folder: None,
            run_now: false,
            error: None,
        }
    }

    fn properties(state: &AppState, job: Job) -> Self {
        Self {
            new: false,
            connection: connection_of(state, &job).map(|c| c.id),
            job,
            ..Self::new(state)
        }
    }

    fn pages(&self) -> Vec<JobPage> {
        let mut p = vec![JobPage::General];
        if self.new {
            p.push(JobPage::Server);
        }
        p.extend([
            JobPage::Vms,
            JobPage::Mode,
            JobPage::Destination,
            JobPage::Schedule,
            JobPage::Retention,
            JobPage::Test,
        ]);
        if self.new {
            p.push(JobPage::Finish);
        }
        p
    }

    fn page_name(&self, p: JobPage) -> &'static str {
        let s = backup_strings();
        match p {
            JobPage::General if self.new => s.page_name,
            JobPage::General => s.page_general,
            JobPage::Server => s.page_server,
            JobPage::Vms => s.page_vms,
            JobPage::Mode => s.page_mode,
            JobPage::Destination => s.page_destination,
            JobPage::Schedule => s.page_schedule,
            JobPage::Retention => s.page_retention,
            JobPage::Test => s.page_test,
            JobPage::Finish => s.page_finish,
        }
    }

    fn conn<'a>(&self, state: &'a AppState) -> Option<&'a ConnectionView> {
        state
            .connection(self.connection?)
            .map(|c| &**c)
            .filter(|c| c.status.is_connected())
    }

    /// What keeps the wizard on this page.
    fn page_error(&self, jobs: &Jobs) -> Option<JobError> {
        match self.page {
            JobPage::General if self.job.name.trim().is_empty() => Some(JobError::NoName),
            JobPage::General if self.new && jobs.get(self.job.name.trim()).is_some() => {
                Some(JobError::DuplicateName)
            }
            JobPage::Server if self.job.server.is_empty() => Some(JobError::NoServer),
            JobPage::Vms if self.job.vms.is_empty() && self.job.tags.is_empty() => {
                Some(JobError::NoVms)
            }
            JobPage::Schedule
                if self.job.schedule.every == Every::Week && self.job.schedule.days.is_empty() =>
            {
                Some(JobError::NoDays)
            }
            JobPage::Finish => self.job.check().err(),
            _ => None,
        }
    }

    /// The destination page's own check, made when leaving it.
    fn folder_error(&self) -> Option<&'static str> {
        let s = backup_strings();
        let path = Path::new(self.job.destination.trim());
        if !path.is_absolute() {
            Some(s.destination_absolute)
        } else if !path.is_dir() {
            Some(s.destination_missing)
        } else if !writable(path) {
            Some(s.destination_readonly)
        } else {
            None
        }
    }

    fn page_ui(&mut self, ui: &mut Ui, state: &AppState) {
        let conn = self.conn(state);
        match self.page {
            JobPage::General => self.general_page(ui),
            JobPage::Server => self.server_page(ui, state),
            JobPage::Vms => self.vms_page(ui, conn, state.settings.preferences.show_hidden_objects),
            JobPage::Mode => self.mode_page(ui),
            JobPage::Destination => self.destination_page(ui, conn),
            JobPage::Schedule => self.schedule_page(ui),
            JobPage::Retention => self.retention_page(ui),
            JobPage::Test => self.test_page(ui, conn),
            JobPage::Finish => self.finish_page(ui, conn),
        }
    }

    fn general_page(&mut self, ui: &mut Ui) {
        let s = backup_strings();
        if self.new {
            ui.label(s.name_blurb);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let l = ui.label(s.name_label);
                ui.add(TextEdit::singleline(&mut self.job.name).desired_width(380.0))
                    .labelled_by(l.id);
            });
            return;
        }
        summary(
            ui,
            "backup-job-general",
            &[
                (s.name_label.to_owned(), self.job.name.clone()),
                (s.server_label.to_owned(), self.job.server.clone()),
            ],
        );
        ui.add_space(6.0);
        ui.checkbox(&mut self.job.enabled, s.job_enabled);
    }

    fn server_page(&mut self, ui: &mut Ui, state: &AppState) {
        let s = backup_strings();
        ui.label(s.server_blurb);
        ui.add_space(6.0);
        let mut any = false;
        for c in state.connections.iter().filter(|c| c.status.is_connected()) {
            any = true;
            let on = self.connection == Some(c.id);
            let name = connection_name(c);
            let label = if name == c.server {
                name
            } else {
                format!("{name} ({})", c.server)
            };
            if ui.selectable_label(on, label).clicked() && !on {
                self.connection = Some(c.id);
                self.job.server = c.server.clone();
                self.job.vms.clear();
                self.job.tags.clear();
                self.job.test_sr = None;
            }
        }
        if !any {
            ui.label(RichText::new(s.server_none).weak());
        }
        let Some(conn) = self.conn(state) else { return };
        ui.add_space(8.0);
        let saved = &state.settings.servers;
        if !saved.iter().any(|x| x.address == conn.server) {
            ui.colored_label(ui.visuals().warn_fg_color, s.server_not_saved);
        }
        self.role_note(ui, conn);
    }

    /// Tells a user who may not run the job, before it is saved.
    fn role_note(&self, ui: &mut Ui, conn: &ConnectionView) {
        let methods = ActionRequest::RunBackup(Box::new(self.job.clone())).rbac_methods();
        if let RbacCheck::Denied { authorized } =
            rbac::check(&conn.model, conn.rbac.as_deref(), &methods)
        {
            let roles: Vec<String> = authorized
                .iter()
                .map(|r| i18n::role_name(&r.name_label))
                .collect();
            ui.colored_label(
                ui.visuals().warn_fg_color,
                fill(
                    backup_strings().server_denied,
                    &[("user", &conn.username), ("roles", &roles.join(", "))],
                ),
            );
        }
    }

    fn vms_page(&mut self, ui: &mut Ui, conn: Option<&ConnectionView>, show_hidden: bool) {
        let s = backup_strings();
        ui.label(s.vms_blurb);
        ui.add_space(6.0);
        let Some(conn) = conn else {
            ui.label(
                RichText::new(fill(s.vms_disconnected, &[("server", &self.job.server)])).weak(),
            );
            for (entry, tag) in self
                .job
                .vms
                .iter()
                .map(|v| (v.clone(), false))
                .chain(self.job.tags.iter().map(|t| (t.clone(), true)))
                .collect::<Vec<_>>()
            {
                ui.horizontal(|ui| {
                    ui.label(&entry);
                    if ui.button(s.remove).clicked() {
                        let list = if tag {
                            &mut self.job.tags
                        } else {
                            &mut self.job.vms
                        };
                        list.retain(|x| *x != entry);
                    }
                });
            }
            return;
        };
        let m = &conn.model;
        ui.add(
            TextEdit::singleline(&mut self.search)
                .desired_width(220.0)
                .hint_text(s.vms_search),
        );
        let needle = self.search.trim().to_lowercase();
        let names = |entry: &str, v: &xapi::VmRecord| {
            v.uuid.eq_ignore_ascii_case(entry) || v.name_label == entry
        };
        ScrollArea::vertical()
            .id_salt("backup-vms-scroll")
            .max_height(190.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (_, v) in xen_core::vapp::selectable_vms(m, show_hidden)
                    .into_iter()
                    .filter(|(_, v)| {
                        needle.is_empty() || v.name_label.to_lowercase().contains(&needle)
                    })
                {
                    let mut on = self.job.vms.iter().any(|e| names(e, v));
                    if ui.checkbox(&mut on, &v.name_label).changed() {
                        if on {
                            self.job.vms.push(v.uuid.clone());
                        } else {
                            self.job.vms.retain(|e| !names(e, v));
                        }
                    }
                }
            });
        ui.add_space(6.0);
        let tags: BTreeSet<String> = m
            .vms
            .values()
            .filter(|v| xen_core::vapp::is_real_vm(v))
            .flat_map(|v| v.tags.iter().cloned())
            .chain(self.job.tags.iter().cloned())
            .collect();
        if tags.is_empty() {
            ui.label(RichText::new(s.vms_no_tags).weak());
        } else {
            ui.label(s.vms_tags);
            ui.horizontal_wrapped(|ui| {
                for t in tags {
                    let mut on = self.job.tags.contains(&t);
                    if ui.checkbox(&mut on, &t).changed() {
                        if on {
                            self.job.tags.push(t);
                        } else {
                            self.job.tags.retain(|x| *x != t);
                        }
                    }
                }
            });
        }
        ui.add_space(6.0);
        let found = self.job.resolve(m);
        for (entry, problem) in &found.problems {
            let text = match problem {
                VmProblem::NotFound => fill(s.vms_missing, &[("name", entry)]),
                VmProblem::Ambiguous(n) => fill(
                    s.vms_ambiguous,
                    &[("count", &n.to_string()), ("name", entry)],
                ),
            };
            ui.horizontal(|ui| {
                ui.colored_label(ui.visuals().warn_fg_color, text);
                if ui.button(s.remove).clicked() {
                    self.job.vms.retain(|x| x != entry);
                }
            });
        }
        ui.label(fill(
            s.vms_count,
            &[("count", &found.vms.len().to_string())],
        ));
    }

    fn mode_page(&mut self, ui: &mut Ui) {
        let s = backup_strings();
        let j = &mut self.job;
        ui.label(s.mode_blurb);
        ui.add_space(6.0);
        ui.radio_value(&mut j.mode, Mode::Incremental, s.mode_incremental);
        ui.label(RichText::new(s.mode_incremental_blurb).weak());
        ui.add_enabled_ui(j.mode == Mode::Incremental, |ui| {
            ui.horizontal(|ui| {
                let l = ui.label(s.full_every);
                ui.add(DragValue::new(&mut j.full_every).range(1..=1000))
                    .labelled_by(l.id);
            });
        });
        ui.add_space(6.0);
        ui.radio_value(&mut j.mode, Mode::Full, s.mode_full);
        ui.label(RichText::new(s.mode_full_blurb).weak());
        ui.add_space(8.0);
        ui.separator();
        ui.checkbox(&mut j.compress, s.compress);
        ui.horizontal(|ui| {
            let l = ui.label(s.concurrency);
            ui.add(DragValue::new(&mut j.concurrency).range(1..=8))
                .labelled_by(l.id);
        });
    }

    fn destination_page(&mut self, ui: &mut Ui, conn: Option<&ConnectionView>) {
        let s = backup_strings();
        ui.label(s.destination_blurb);
        ui.add_space(6.0);
        let l = ui.label(s.destination_label);
        let row = path_row(ui, &mut self.job.destination, Pick::Folder, |e| e);
        row.edit.labelled_by(l.id);
        let path = self.job.destination.trim();
        if self.folder.as_ref().is_none_or(|f| f.path != path) {
            let dir = Path::new(path);
            let exists = dir.is_absolute() && dir.is_dir();
            self.folder = Some(Folder {
                path: path.to_owned(),
                exists,
                free: exists.then(|| xen_core::xva::free_space(dir)).flatten(),
            });
        }
        let Some(folder) = &self.folder else { return };
        ui.add_space(6.0);
        if path.is_empty() {
        } else if !Path::new(path).is_absolute() {
            ui.colored_label(ui.visuals().error_fg_color, s.destination_absolute);
        } else if !folder.exists {
            ui.colored_label(ui.visuals().error_fg_color, s.destination_missing);
        } else if let (Some(free), Some(conn)) = (folder.free, conn) {
            let m = &conn.model;
            let used: i64 = self
                .job
                .resolve(m)
                .vms
                .iter()
                .filter_map(|r| m.vms.get(r))
                .map(|v| xen_core::xva::export_space(m, v))
                .sum();
            ui.label(fill(
                s.destination_free,
                &[
                    ("free", &size_text(free)),
                    ("used", &format::disk_size(used)),
                ],
            ));
            if u64::try_from(used).unwrap_or(0) > free {
                ui.colored_label(ui.visuals().warn_fg_color, s.destination_little);
            }
        }
    }

    fn schedule_page(&mut self, ui: &mut Ui) {
        let s = backup_strings();
        ui.label(s.schedule_blurb);
        ui.add_space(6.0);
        let sch = &mut self.job.schedule;
        ui.horizontal(|ui| {
            for (every, label) in [
                (Every::Hour, s.every_hour),
                (Every::Day, s.every_day),
                (Every::Week, s.every_week),
            ] {
                ui.radio_value(&mut sch.every, every, label);
            }
        });
        let (mut h, mut m) = sch.time().unwrap_or((2, 0));
        ui.horizontal(|ui| {
            if sch.every == Every::Hour {
                let l = ui.label(s.at_minute);
                ui.add(DragValue::new(&mut m).range(0..=59))
                    .labelled_by(l.id);
            } else {
                let l = ui.label(s.at_time);
                ui.add(DragValue::new(&mut h).range(0..=23))
                    .labelled_by(l.id);
                ui.label(":");
                ui.add(
                    DragValue::new(&mut m)
                        .range(0..=59)
                        .custom_formatter(|v, _| format!("{v:02}")),
                );
                ui.label(at_text((h, m)));
            }
        });
        sch.at = format!("{h:02}:{m:02}");
        if sch.every == Every::Week {
            ui.horizontal_wrapped(|ui| {
                for d in Day::ALL {
                    let mut on = sch.days.contains(&d);
                    if ui.checkbox(&mut on, day_text(d, true)).changed() {
                        if on {
                            sch.days.push(d);
                            sch.days.sort_unstable();
                        } else {
                            sch.days.retain(|x| *x != d);
                        }
                    }
                }
            });
        } else {
            sch.days.clear();
        }
        ui.add_space(6.0);
        let next = Job {
            enabled: true,
            ..self.job.clone()
        }
        .next_run(backup::now(), backup::local_offset);
        if let Some(t) = next {
            ui.label(fill(s.next_run, &[("time", &local_text(t))]));
        }
        ui.add_space(6.0);
        ui.label(RichText::new(s.schedule_window).weak());
    }

    fn retention_page(&mut self, ui: &mut Ui) {
        let s = backup_strings();
        ui.label(s.retention_blurb);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let l = ui.label(s.keep);
            ui.add(DragValue::new(&mut self.job.keep).range(1..=1000))
                .labelled_by(l.id);
        });
    }

    fn test_page(&mut self, ui: &mut Ui, conn: Option<&ConnectionView>) {
        let s = backup_strings();
        ui.label(s.test_blurb);
        ui.add_space(6.0);
        let srs = conn
            .map(|c| xen_core::xva::import_srs(&c.model, None))
            .unwrap_or_default();
        let mut on = self.job.test_sr.is_some();
        let possible = on || !srs.is_empty();
        if ui
            .add_enabled(possible, egui::Checkbox::new(&mut on, s.test_on))
            .changed()
        {
            self.job.test_sr = on
                .then(|| srs.first().map(|(_, sr)| sr.uuid.clone()))
                .flatten();
        }
        let Some(chosen) = &mut self.job.test_sr else {
            return;
        };
        let known = srs.iter().find(|(_, sr)| sr.uuid == *chosen);
        ui.horizontal(|ui| {
            ui.label(s.test_sr);
            ComboBox::from_id_salt("backup-test-sr")
                .width(300.0)
                .selected_text(known.map_or(chosen.as_str(), |(_, sr)| &sr.name_label))
                .show_ui(ui, |ui| {
                    for (_, sr) in &srs {
                        ui.selectable_value(chosen, sr.uuid.clone(), sr_text(sr));
                    }
                });
        });
        if conn.is_some() && known.is_none() {
            ui.colored_label(ui.visuals().warn_fg_color, s.test_missing);
        }
    }

    fn finish_page(&mut self, ui: &mut Ui, conn: Option<&ConnectionView>) {
        let s = backup_strings();
        let j = &self.job;
        ui.label(s.finish_blurb);
        ui.add_space(6.0);
        let mut vms: Vec<String> = Vec::new();
        for entry in &j.vms {
            let known = conn.and_then(|c| {
                c.model
                    .vms
                    .values()
                    .find(|v| v.uuid.eq_ignore_ascii_case(entry))
            });
            vms.push(known.map_or_else(|| entry.clone(), |v| v.name_label.clone()));
        }
        let mut vms = vms.join(", ");
        if !j.tags.is_empty() {
            if !vms.is_empty() {
                vms.push('\n');
            }
            vms.push_str(&format!("{} {}", s.vms_tags, j.tags.join(", ")));
        }
        let mut rows = vec![
            (s.summary_name, j.name.trim().to_owned()),
            (
                s.summary_server,
                conn.map_or_else(|| j.server.clone(), connection_name),
            ),
            (s.summary_vms, vms),
            (
                s.summary_mode,
                match j.mode {
                    Mode::Full => s.mode_full,
                    Mode::Incremental => s.mode_incremental,
                }
                .to_owned(),
            ),
            (s.summary_destination, j.destination.clone()),
            (s.summary_schedule, schedule_text(j)),
            (s.summary_keep, j.keep.to_string()),
        ];
        if let Some(uuid) = &j.test_sr {
            let name = conn
                .and_then(|c| c.model.srs.values().find(|x| x.uuid == *uuid))
                .map_or_else(|| uuid.clone(), |x| x.name_label.clone());
            rows.push((s.summary_test, name));
        }
        let rows: Vec<(String, String)> = rows.into_iter().map(|(k, v)| (k.into(), v)).collect();
        summary(ui, "backup-job-summary", &rows);
        ui.add_space(6.0);
        ui.checkbox(&mut self.run_now, s.run_now);
        if let Some(conn) = conn {
            self.role_note(ui, conn);
        }
    }

    fn show(&mut self, ctx: &Context, state: &AppState, jobs: &Jobs) -> JobEnd {
        if self.new {
            self.wizard(ctx, state, jobs)
        } else {
            self.properties_window(ctx, state, jobs)
        }
    }

    fn wizard(&mut self, ctx: &Context, state: &AppState, jobs: &Jobs) -> JobEnd {
        let s = backup_strings();
        let n = crate::net_strings::net_strings();
        let pages = self.pages();
        let index = pages.iter().position(|p| *p == self.page).unwrap_or(0);
        let mut open = true;
        let mut end = JobEnd::Open;
        dialog_window(s.wizard_title)
            .id(egui::Id::unique("new-backup-job"))
            .collapsible(false)
            .resizable(false)
            .fixed_size([780.0, 480.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    let names: Vec<&str> = pages.iter().map(|p| self.page_name(*p)).collect();
                    page_list(ui, &names, index);
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_min_width(ui.available_width());
                        ScrollArea::vertical()
                            .id_salt("backup-job-page")
                            .max_height(390.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.heading(self.page_name(self.page));
                                self.page_ui(ui, state);
                            });
                        error_label(ui, &self.error);
                    });
                });
                ui.add_space(8.0);
                let last = self.page == JobPage::Finish;
                let wrong = self.page_error(jobs);
                // An empty page needs no telling what it lacks.
                if wrong == Some(JobError::DuplicateName) {
                    ui.colored_label(ui.visuals().error_fg_color, s.err_name_taken);
                }
                let (previous, next, cancel) = nav(
                    ui,
                    index > 0,
                    wrong.is_none(),
                    if last { s.finish } else { n.next },
                );
                if previous && index > 0 {
                    self.error = None;
                    self.page = pages[index - 1];
                }
                if next {
                    self.error = (self.page == JobPage::Destination)
                        .then(|| self.folder_error())
                        .flatten()
                        .map(str::to_owned);
                    if self.error.is_some() {
                        // Stays.
                    } else if last {
                        end = JobEnd::Save;
                    } else {
                        self.page = pages[index + 1];
                    }
                }
                if cancel {
                    end = JobEnd::Closed;
                }
            });
        if open { end } else { JobEnd::Closed }
    }

    fn properties_window(&mut self, ctx: &Context, state: &AppState, jobs: &Jobs) -> JobEnd {
        let s = backup_strings();
        // Another process or window deleted it.
        if jobs.get(&self.job.name).is_none() {
            return JobEnd::Closed;
        }
        let mut end = JobEnd::Open;
        window(fill(s.properties_title, &[("name", &self.job.name)]))
            .id(egui::Id::unique("backup-job-properties"))
            .show(ctx, |ui| {
                let mut divider = 0.0;
                let row = ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(150.0);
                        let pages: Vec<_> = self
                            .pages()
                            .into_iter()
                            .map(|p| (p, self.page_name(p), ""))
                            .collect();
                        if let Some(p) = crate::controls::page_list(ui, &self.page, pages) {
                            self.page = p;
                            self.error = None;
                        }
                    });
                    divider = crate::controls::divider_gap(ui);
                    ui.vertical(|ui| {
                        ui.set_width(600.0);
                        ScrollArea::vertical()
                            .id_salt("backup-job-props")
                            .max_height(380.0)
                            .show(ui, |ui| self.page_ui(ui, state));
                    });
                });
                crate::controls::paint_divider(ui, divider, row.response.rect);
                error_label(ui, &self.error);
                ui.add_space(8.0);
                dialog_buttons(ui, |row| {
                    if row.button(ButtonRole::Primary, s.ok).clicked() {
                        match self.job.check() {
                            Ok(()) => end = JobEnd::Save,
                            Err(e) => self.error = Some(job_error(e)),
                        }
                    }
                    if row.button(ButtonRole::Cancel, s.cancel).clicked() {
                        end = JobEnd::Closed;
                    }
                });
            });
        end
    }
}

fn sr_text(sr: &xapi::SrRecord) -> String {
    fill(
        backup_strings().sr_free,
        &[
            ("name", &sr.name_label),
            (
                "free",
                &format::disk_size(sr.physical_size - sr.physical_utilisation),
            ),
        ],
    )
}

// ---- the Backups dialog ----------------------------------------------------------------

/// The question before a job is deleted.
pub(crate) struct DeleteQuestion {
    job: String,
    pub(crate) files: bool,
    pub(crate) snapshots: bool,
}

#[derive(Default)]
pub struct Manage {
    pub(crate) selected: Option<String>,
    /// The runs of the history shown with their VMs, by start.
    expanded: HashSet<i64>,
    pub(crate) question: Option<DeleteQuestion>,
}

enum ManageAction {
    New,
    Properties(String),
    Enable(String, bool),
    Run(ConnectionId, Job),
    Delete(DeleteQuestion),
    Restore(String),
    Schedule,
}

/// The snapshots `job` keeps on the pool of `model`.
fn kept_snapshots(model: &ConnectionModel, job: &str) -> Vec<Ref<Vm>> {
    model
        .vms
        .iter()
        .filter(|(_, v)| backup::owner_of(v) == Some(job))
        .map(|(r, _)| r.clone())
        .collect()
}

impl Manage {
    fn show(
        &mut self,
        ctx: &Context,
        state: &AppState,
        files: &Files,
        has_folder: bool,
    ) -> Result<Vec<ManageAction>, ()> {
        let s = backup_strings();
        let jobs = &files.jobs.jobs;
        if self
            .selected
            .as_ref()
            .is_none_or(|n| files.jobs.get(n).is_none())
        {
            self.selected = jobs.first().map(|j| j.name.clone());
            self.question = None;
        }
        let current = self.selected.as_ref().and_then(|n| files.jobs.get(n));
        let running = |j: &Job| files.running.contains(&j.name);
        let mut actions = Vec::new();
        let mut close = false;
        window(s.title.to_owned())
            .id(egui::Id::unique("backups"))
            .show(ctx, |ui| {
                ui.set_width(780.0);
                ui.label(s.blurb);
                if !has_folder {
                    ui.colored_label(ui.visuals().error_fg_color, s.no_folder);
                }
                if let Some(e) = &files.error {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        fill(s.bad_file, &[("error", e)]),
                    );
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let usable = has_folder && files.error.is_none();
                    if ui.add_enabled(usable, Button::new(s.button_new)).clicked() {
                        actions.push(ManageAction::New);
                    }
                    let idle = current.filter(|j| !running(j));
                    if ui
                        .add_enabled(current.is_some(), Button::new(s.button_properties))
                        .clicked()
                        && let Some(j) = current
                    {
                        actions.push(ManageAction::Properties(j.name.clone()));
                    }
                    let on = current.is_some_and(|j| j.enabled);
                    let label = if on {
                        s.button_disable
                    } else {
                        s.button_enable
                    };
                    if ui
                        .add_enabled(current.is_some(), Button::new(label))
                        .clicked()
                        && let Some(j) = current
                    {
                        actions.push(ManageAction::Enable(j.name.clone(), !on));
                    }
                    let conn = current.and_then(|j| connection_of(state, j));
                    let mut run =
                        ui.add_enabled(idle.is_some() && conn.is_some(), Button::new(s.button_run));
                    if let Some(j) = idle
                        && conn.is_none()
                    {
                        run = run.on_disabled_hover_text(fill(
                            s.connect_first,
                            &[("server", &j.server)],
                        ));
                    }
                    if run.clicked()
                        && let (Some(j), Some(c)) = (idle, conn)
                    {
                        actions.push(ManageAction::Run(c.id, j.clone()));
                    }
                    if ui
                        .add_enabled(idle.is_some(), Button::new(s.button_delete))
                        .clicked()
                        && let Some(j) = idle
                    {
                        self.question = Some(DeleteQuestion {
                            job: j.name.clone(),
                            files: false,
                            snapshots: true,
                        });
                    }
                    if ui
                        .add_enabled(current.is_some(), Button::new(s.button_restore))
                        .clicked()
                        && let Some(j) = current
                    {
                        actions.push(ManageAction::Restore(j.destination.clone()));
                    }
                });
                ui.separator();
                ScrollArea::vertical()
                    .id_salt("backup-jobs-scroll")
                    .max_height(170.0)
                    .show(ui, |ui| self.jobs_grid(ui, state, files));
                if jobs.is_empty() && files.error.is_none() {
                    ui.label(RichText::new(s.no_jobs).weak());
                }
                if let Some(j) = current {
                    if connection_of(state, j).is_none() {
                        ui.label(
                            RichText::new(fill(s.connect_first, &[("server", &j.server)])).weak(),
                        );
                    }
                    ui.separator();
                    self.history(ui, j, files);
                }
                self.delete_question(ui, state, files, &mut actions);
                ui.add_space(8.0);
                dialog_buttons(ui, |row| {
                    if row.add_leading(Button::new(s.button_schedule)).clicked() {
                        actions.push(ManageAction::Schedule);
                    }
                    if row.button(ButtonRole::Cancel, s.button_close).clicked() {
                        close = true;
                    }
                });
            });
        if close { Err(()) } else { Ok(actions) }
    }

    fn jobs_grid(&mut self, ui: &mut Ui, state: &AppState, files: &Files) {
        let s = backup_strings();
        if files.jobs.jobs.is_empty() {
            return;
        }
        let now = backup::now();
        Grid::new("backup-jobs")
            .num_columns(7)
            .striped(true)
            .spacing([14.0, 4.0])
            .show(ui, |ui| {
                for h in [
                    s.col_name,
                    s.col_status,
                    s.col_server,
                    s.col_vms,
                    s.col_next,
                    s.col_last,
                    s.col_size,
                ] {
                    ui.strong(h);
                }
                ui.end_row();
                for j in &files.jobs.jobs {
                    let on = self.selected.as_ref() == Some(&j.name);
                    if ui.selectable_label(on, &j.name).clicked() && !on {
                        self.selected = Some(j.name.clone());
                        self.expanded.clear();
                        self.question = None;
                    }
                    ui.label(if files.running.contains(&j.name) {
                        s.running
                    } else if j.enabled {
                        s.enabled
                    } else {
                        s.disabled
                    });
                    let conn = connection_of(state, j);
                    ui.label(conn.map_or_else(|| j.server.clone(), connection_name));
                    ui.label(conn.map_or_else(
                        || s.unknown.to_owned(),
                        |c| j.resolve(&c.model).vms.len().to_string(),
                    ));
                    let remembered = files.state.job.get(&j.name);
                    // Never run and not yet seen by `--backup`: its next
                    // time, not the last one.
                    ui.label(if j.is_due(remembered, now, backup::local_offset) {
                        s.due_now.to_owned()
                    } else {
                        j.next_run(now, backup::local_offset)
                            .map(local_text)
                            .unwrap_or_default()
                    });
                    let last = remembered.and_then(|x| x.runs.last());
                    match last {
                        None => {
                            ui.label(s.never_run);
                            ui.label("");
                        }
                        Some(r) => {
                            outcome_label(ui, r.outcome);
                            ui.label(size_text(r.bytes()));
                        }
                    }
                    ui.end_row();
                }
            });
    }

    fn history(&mut self, ui: &mut Ui, job: &Job, files: &Files) {
        let s = backup_strings();
        ui.strong(fill(s.history, &[("name", &job.name)]));
        let runs: Vec<&Run> = files
            .state
            .job
            .get(&job.name)
            .map(|j| j.runs.iter().rev().collect())
            .unwrap_or_default();
        if runs.is_empty() {
            ui.label(RichText::new(s.history_empty).weak());
            return;
        }
        ScrollArea::vertical()
            .id_salt("backup-history-scroll")
            .max_height(190.0)
            .show(ui, |ui| {
                Grid::new("backup-history")
                    .num_columns(5)
                    .striped(true)
                    .spacing([14.0, 4.0])
                    .show(ui, |ui| {
                        for h in [
                            s.col_started,
                            s.col_duration,
                            s.col_result,
                            s.col_size,
                            s.col_details,
                        ] {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for r in runs {
                            let open = self.expanded.contains(&r.start);
                            ui.label(local_text(r.start));
                            ui.label(duration_text(r.end - r.start));
                            outcome_label(ui, r.outcome);
                            ui.label(size_text(r.bytes()));
                            ui.vertical(|ui| {
                                ui.set_max_width(360.0);
                                if let Some(e) = r.error.as_ref().filter(|_| r.vms.is_empty()) {
                                    ui.label(failure_text(e));
                                }
                                if r.vms.is_empty() {
                                    return;
                                }
                                let good = r
                                    .vms
                                    .iter()
                                    .filter(|v| v.outcome == Outcome::Succeeded)
                                    .count();
                                let head = fill(
                                    s.vms_of,
                                    &[
                                        ("done", &good.to_string()),
                                        ("count", &r.vms.len().to_string()),
                                    ],
                                );
                                let mark = if open { "[-]" } else { "[+]" };
                                if ui
                                    .selectable_label(open, format!("{mark} {head}"))
                                    .clicked()
                                {
                                    if open {
                                        self.expanded.remove(&r.start);
                                    } else {
                                        self.expanded.insert(r.start);
                                    }
                                }
                                if open {
                                    for v in &r.vms {
                                        vm_run(ui, v);
                                    }
                                }
                            });
                            ui.end_row();
                        }
                    });
            });
    }

    fn delete_question(
        &mut self,
        ui: &mut Ui,
        state: &AppState,
        files: &Files,
        actions: &mut Vec<ManageAction>,
    ) {
        let s = backup_strings();
        let Some(q) = &mut self.question else { return };
        let Some(job) = files.jobs.get(&q.job) else {
            self.question = None;
            return;
        };
        ui.separator();
        ui.strong(s.delete_title);
        ui.label(fill(s.delete_text, &[("name", &job.name)]));
        ui.checkbox(
            &mut q.files,
            fill(s.delete_files, &[("folder", &job.destination)]),
        );
        match connection_of(state, job) {
            Some(c) => {
                let count = kept_snapshots(&c.model, &job.name).len();
                if count > 0 {
                    ui.checkbox(
                        &mut q.snapshots,
                        fill(s.delete_snapshots, &[("count", &count.to_string())]),
                    );
                }
            }
            None if job.mode == Mode::Incremental => {
                ui.label(
                    RichText::new(fill(s.delete_snapshots_left, &[("server", &job.server)])).weak(),
                );
            }
            None => {}
        }
        let mut answer = None;
        ui.horizontal(|ui| {
            if ui.button(s.yes).clicked() {
                answer = Some(true);
            }
            if ui.button(s.no).clicked() {
                answer = Some(false);
            }
        });
        if let Some(yes) = answer
            && let Some(q) = self.question.take()
            && yes
        {
            actions.push(ManageAction::Delete(q));
        }
    }
}

fn outcome_label(ui: &mut Ui, o: Outcome) {
    let text = RichText::new(outcome_text(o));
    ui.label(match o {
        Outcome::Succeeded => text,
        Outcome::Failed => text.color(ui.visuals().error_fg_color),
        Outcome::Cancelled => text.weak(),
    });
}

/// One VM of an opened run.
fn vm_run(ui: &mut Ui, v: &VmRun) {
    let s = backup_strings();
    let what = match (&v.error, v.kind) {
        (Some(e), _) => failure_text(e),
        (None, Some(k)) => format!("{}, {}", kind_text(k), size_text(v.bytes)),
        (None, None) => outcome_text(v.outcome).to_owned(),
    };
    let text = format!("{}: {what}", v.vm);
    if v.error.is_some() {
        ui.colored_label(ui.visuals().error_fg_color, text);
    } else {
        ui.label(text);
    }
    for n in &v.notes {
        ui.label(RichText::new(note_text(*n)).weak());
    }
    if let Some(t) = &v.test {
        match &t.error {
            Some(e) => {
                let why = failure_text(e);
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    fill(s.test_failed, &[("error", &why)]),
                );
            }
            None if t.agent => {
                ui.label(RichText::new(s.test_passed_agent).weak());
            }
            None => {
                ui.label(RichText::new(s.test_passed).weak());
            }
        }
    }
}

// ---- Schedule on This Computer ---------------------------------------------------------

pub struct ScheduleHelp {
    scheduler: Scheduler,
    program: String,
}

impl ScheduleHelp {
    fn new() -> Self {
        let program = std::env::current_exe().map_or_else(
            |_| xen_core::branding::BINARY_NAME.to_owned(),
            |p| p.display().to_string(),
        );
        Self {
            scheduler: Scheduler::here()[0],
            program,
        }
    }

    fn show(&mut self, ctx: &Context) -> bool {
        let s = backup_strings();
        let mut open = true;
        let mut close = false;
        window(s.schedule_title.to_owned())
            .id(egui::Id::unique("backup-schedule-help"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(620.0);
                let command = format!("{} --backup", xen_core::branding::BINARY_NAME);
                ui.label(fill(s.schedule_help, &[("command", &command)]));
                ui.add_space(6.0);
                if Scheduler::here().len() > 1 {
                    let tabs = Scheduler::here().iter().map(|x| {
                        let name = match x {
                            Scheduler::Systemd => s.scheduler_systemd,
                            Scheduler::Cron => s.scheduler_cron,
                            Scheduler::Launchd => s.scheduler_launchd,
                            Scheduler::Schtasks => s.scheduler_schtasks,
                        };
                        (*x, name)
                    });
                    crate::controls::tab_view(ui, &mut self.scheduler, tabs);
                    ui.add_space(6.0);
                }
                let text = backup::scheduler_entry(self.scheduler, &self.program);
                ScrollArea::vertical()
                    .id_salt("backup-schedule-entry")
                    .max_height(320.0)
                    .show(ui, |ui| {
                        ui.add(
                            TextEdit::multiline(&mut text.as_str())
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY),
                        );
                    });
                ui.add_space(8.0);
                dialog_buttons(ui, |row| {
                    if row.add_leading(Button::new(s.copy)).clicked() {
                        row.ui().ctx().copy_text(text.clone());
                    }
                    if row.button(ButtonRole::Cancel, s.button_close).clicked() {
                        close = true;
                    }
                });
            });
        open && !close
    }
}

// ---- Restore from Backup ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestorePage {
    Source,
    Home,
    Rbac,
    Storage,
    Network,
    Finish,
}

/// A VM of the folder, with whether each of its points can be restored.
struct Found {
    vm: FoundVm,
    state: Vec<Result<(), PointError>>,
}

fn look_in(folder: &Path) -> Vec<Found> {
    backup::scan(folder)
        .into_iter()
        .map(|vm| Found {
            state: vm
                .points
                .iter()
                .map(|p| backup::chain_of(&p.dir).map(|_| ()))
                .collect(),
            vm,
        })
        .collect()
}

pub struct RestoreWizard {
    pub(crate) page: RestorePage,
    pub(crate) folder: String,
    looking: Option<Receiver<Vec<Found>>>,
    found: Option<Vec<Found>>,
    vm: usize,
    pub(crate) point: Option<PathBuf>,
    /// The operation started from the first page: newest before it.
    checked_after: Option<u64>,
    target: Option<(ConnectionId, Option<Ref<Host>>)>,
    /// Disk → SR; a full point has one entry for all.
    pub(crate) srs: Vec<(String, Ref<Sr>)>,
    /// Interface → network (`None`: left out).
    pub(crate) networks: Vec<(String, Option<Ref<Network>>)>,
    /// The point and target `srs` and `networks` were made for.
    made_for: Option<(PathBuf, ConnectionId, Option<Ref<Host>>)>,
    pub(crate) keep_macs: bool,
    pub(crate) verify: bool,
    pub(crate) start: bool,
}

/// What the restore wizard asks for: the restore itself, or a button of
/// its first page.
type RestoreStep = (Option<(ConnectionId, ActionRequest)>, Option<SourceAction>);

/// What the first page asks for.
enum SourceAction {
    Verify(PathBuf),
    Test(PathBuf, String),
}

impl RestoreWizard {
    fn new(folder: String, target: Option<(ConnectionId, Option<Ref<Host>>)>) -> Self {
        let mut w = Self {
            page: RestorePage::Source,
            folder,
            looking: None,
            found: None,
            vm: 0,
            point: None,
            checked_after: None,
            target,
            srs: Vec::new(),
            networks: Vec::new(),
            made_for: None,
            keep_macs: false,
            verify: false,
            start: false,
        };
        w.look(None);
        w
    }

    /// Reads the folder in the background: it may be on a slow share.
    fn look(&mut self, ctx: Option<&Context>) {
        self.found = None;
        self.point = None;
        self.vm = 0;
        self.checked_after = None;
        let folder = PathBuf::from(self.folder.trim());
        if self.folder.trim().is_empty() {
            self.looking = None;
            return;
        }
        let (tell, answer) = channel();
        let ctx = ctx.cloned();
        std::thread::spawn(move || {
            let _ = tell.send(look_in(&folder));
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
        self.looking = Some(answer);
    }

    fn point(&self) -> Option<(&Point, &Result<(), PointError>)> {
        let f = self.found.as_ref()?.get(self.vm)?;
        let dir = self.point.as_ref()?;
        let i = f.vm.points.iter().position(|p| p.dir == *dir)?;
        Some((&f.vm.points[i], &f.state[i]))
    }

    fn manifest(&self) -> Option<&Manifest> {
        self.point()?.0.manifest.as_ref().ok()
    }

    fn conn<'a>(&self, state: &'a AppState) -> Option<&'a ConnectionView> {
        state
            .connection(self.target.as_ref()?.0)
            .map(|c| &**c)
            .filter(|c| c.status.is_connected())
    }

    fn host(&self) -> Option<Ref<Host>> {
        self.target.as_ref()?.1.clone()
    }

    pub(crate) fn request(&self) -> Option<ActionRequest> {
        Some(ActionRequest::RestoreBackup(Box::new(RestoreSpec {
            point: self.point.clone()?,
            vm_name: self.manifest()?.vm.name.clone(),
            affinity: self.host(),
            srs: self.srs.clone(),
            networks: self
                .networks
                .iter()
                .filter_map(|(d, n)| Some((d.clone(), n.clone()?)))
                .collect(),
            keep_macs: self.keep_macs,
            verify: self.verify,
            start: self.start,
        })))
    }

    /// The role page's answer: `None` when the role does.
    fn denied(&self, conn: &ConnectionView) -> Option<String> {
        let methods = self.request()?.rbac_methods();
        match rbac::check(&conn.model, conn.rbac.as_deref(), &methods) {
            RbacCheck::Allowed => None,
            RbacCheck::Denied { .. } => Some(fill(
                backup_strings().rbac_denied,
                &[("role", &i18n::session_roles_text(conn))],
            )),
        }
    }

    fn pages(&self, state: &AppState) -> Vec<RestorePage> {
        let mut p = vec![RestorePage::Source, RestorePage::Home];
        let limited = self
            .conn(state)
            .and_then(|c| c.rbac.as_ref())
            .is_some_and(|r| !r.is_local_superuser);
        if limited {
            p.push(RestorePage::Rbac);
        }
        p.extend([
            RestorePage::Storage,
            RestorePage::Network,
            RestorePage::Finish,
        ]);
        p
    }

    fn page_name(p: RestorePage) -> &'static str {
        let s = backup_strings();
        match p {
            RestorePage::Source => s.page_source,
            RestorePage::Home => s.page_home,
            RestorePage::Rbac => s.page_rbac,
            RestorePage::Storage => s.page_storage,
            RestorePage::Network => s.page_network,
            RestorePage::Finish => s.page_finish,
        }
    }

    /// The disks and interfaces go back where they were when that is
    /// still there, else to the first choice.
    fn prefill(&mut self, conn: &ConnectionView, show_hidden: bool) {
        let host = self.host();
        let Some(point) = self.point.clone() else {
            return;
        };
        let key = (point, conn.id, host.clone());
        if self.made_for.as_ref() == Some(&key) {
            return;
        }
        let Some(m) = self.manifest().cloned() else {
            return;
        };
        let model = &conn.model;
        let srs = xen_core::xva::import_srs(model, host.as_ref());
        let sr_for = |uuid: &str| {
            srs.iter()
                .find(|(_, sr)| sr.uuid == uuid)
                .or(srs.first())
                .map(|(r, _)| (*r).clone())
        };
        self.srs = if m.xva.is_some() {
            let was = m.disks.first().map_or("", |d| d.sr.uuid.as_str());
            sr_for(was)
                .map(|r| (String::new(), r))
                .into_iter()
                .collect()
        } else {
            m.disks
                .iter()
                .filter_map(|d| Some((d.uuid.clone(), sr_for(&d.sr.uuid)?)))
                .collect()
        };
        let networks = xen_core::xva::import_networks(model, host.as_ref(), show_hidden);
        self.networks = m
            .nics
            .iter()
            .map(|n| {
                let to = networks
                    .iter()
                    .find(|(_, x)| x.uuid == n.network.uuid)
                    .or_else(|| {
                        networks
                            .iter()
                            .find(|(_, x)| x.name_label == n.network.name)
                    })
                    .or(networks.first())
                    .map(|(r, _)| (*r).clone());
                (n.device.clone(), to)
            })
            .collect();
        self.made_for = Some(key);
    }

    fn page_ok(&self, state: &AppState) -> bool {
        match self.page {
            RestorePage::Source => self.point().is_some_and(|(_, state)| state.is_ok()),
            RestorePage::Home => self.conn(state).is_some(),
            RestorePage::Rbac => self.conn(state).is_some_and(|c| self.denied(c).is_none()),
            RestorePage::Storage => {
                let needed = self.manifest().map_or(1, |m| {
                    if m.xva.is_some() {
                        usize::from(!m.disks.is_empty())
                    } else {
                        m.disks.len()
                    }
                });
                self.srs.len() >= needed
            }
            _ => true,
        }
    }

    fn source_page(&mut self, ui: &mut Ui, state: &AppState) -> Option<SourceAction> {
        let s = backup_strings();
        ui.label(s.source_blurb);
        let l = ui.label(s.source_label);
        let mut look = false;
        let row = path_row(ui, &mut self.folder, Pick::Folder, |e| e);
        look |= row.browsed;
        look |= row.edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if row.edit.changed() {
            // What is shown is another folder's.
            self.found = None;
            self.looking = None;
            self.point = None;
        }
        row.edit.labelled_by(l.id);
        if ui
            .add_enabled(!self.folder.trim().is_empty(), Button::new(s.source_look))
            .clicked()
        {
            look = true;
        }
        if look {
            self.look(Some(ui.ctx()));
        }
        if let Some(answer) = &self.looking {
            match answer.try_recv() {
                Ok(found) => {
                    self.found = Some(found);
                    self.looking = None;
                }
                Err(TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(s.source_looking);
                    });
                    ui.ctx().request_repaint_after(Duration::from_millis(200));
                }
                Err(TryRecvError::Disconnected) => self.looking = None,
            }
        }
        let found = self.found.as_ref()?;
        if found.is_empty() {
            ui.label(RichText::new(s.source_none).weak());
            return None;
        }
        ui.add_space(4.0);
        ui.strong(s.source_vms);
        let mut vm = self.vm;
        ScrollArea::vertical()
            .id_salt("restore-vms")
            .max_height(84.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (i, f) in found.iter().enumerate() {
                    let text = if f.vm.pool.name.is_empty() {
                        f.vm.vm.name.clone()
                    } else {
                        format!("{} ({})", f.vm.vm.name, f.vm.pool.name)
                    };
                    ui.selectable_value(&mut vm, i, text);
                }
            });
        if vm != self.vm {
            self.vm = vm;
            self.point = None;
            self.checked_after = None;
        }
        let f = &found[vm.min(found.len() - 1)];
        ui.add_space(4.0);
        ui.strong(s.source_points);
        let mut chosen = self.point.clone();
        ScrollArea::vertical()
            .id_salt("restore-points")
            .max_height(130.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                Grid::new("restore-points-grid")
                    .num_columns(5)
                    .striped(true)
                    .spacing([14.0, 4.0])
                    .show(ui, |ui| {
                        for h in [s.col_date, s.col_kind, s.col_size, s.col_job, s.col_state] {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for (p, state) in f.vm.points.iter().zip(&f.state) {
                            let on = chosen.as_ref() == Some(&p.dir);
                            let m = p.manifest.as_ref().ok();
                            let date = m.map_or_else(|| p.name.clone(), |m| local_text(m.created));
                            if ui.selectable_label(on, date).clicked() {
                                chosen = Some(p.dir.clone());
                            }
                            ui.label(m.map_or("", |m| kind_text(m.kind)));
                            ui.label(m.map(|m| size_text(m.size())).unwrap_or_default());
                            ui.label(m.map_or("", |m| m.job.as_str()));
                            match state {
                                Ok(()) => ui.label(s.point_complete),
                                Err(e) => {
                                    ui.colored_label(ui.visuals().error_fg_color, point_state(e))
                                }
                            };
                            ui.end_row();
                        }
                    });
            });
        if chosen != self.point {
            self.point = chosen;
            self.checked_after = None;
        }
        let ok = self.page_ok(state);
        let name = self.manifest().map(|m| m.vm.name.clone());
        let mut action = None;
        ui.horizontal(|ui| {
            let verify = ui.add_enabled(ok, Button::new(s.verify_button));
            let connected = state.connections.iter().any(|c| c.status.is_connected());
            let test = ui.add_enabled(ok && connected, Button::new(s.test_button));
            if let (Some(dir), Some(name)) = (self.point.clone(), name) {
                if verify.clicked() {
                    self.checked_after =
                        Some(state.operations.iter().map(|o| o.id).max().unwrap_or(0));
                    action = Some(SourceAction::Verify(dir));
                } else if test.clicked() {
                    self.checked_after =
                        Some(state.operations.iter().map(|o| o.id).max().unwrap_or(0));
                    action = Some(SourceAction::Test(dir, name));
                }
            }
        });
        self.check_result(ui, state);
        action
    }

    /// What came of Verify Backup or Test Restore.
    fn check_result(&self, ui: &mut Ui, state: &AppState) {
        let (Some(after), Some(dir)) = (self.checked_after, &self.point) else {
            return;
        };
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        let Some(op) = state.operations.iter().find(|o| {
            o.id > after
                && matches!(&o.kind, OperationKind::Backup(
                    BackupKind::Verify { point, .. } | BackupKind::Test { point, .. }
                ) if *point == name)
        }) else {
            return;
        };
        if op.is_running() {
            ui.label(i18n::operation_title(&op.kind, &op.server));
            ui.add(egui::ProgressBar::new(op.progress.unwrap_or(0.0) as f32).show_percentage());
        } else if matches!(op.status, OperationStatus::Failed(_)) {
            ui.colored_label(ui.visuals().error_fg_color, result_text(op));
        } else {
            ui.label(result_text(op));
        }
    }

    fn storage_page(&mut self, ui: &mut Ui, conn: &ConnectionView) {
        let s = backup_strings();
        ui.label(s.storage_blurb);
        ui.add_space(6.0);
        let host = self.host();
        let srs = xen_core::xva::import_srs(&conn.model, host.as_ref());
        if srs.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, s.sr_none);
            return;
        }
        let Some(m) = self.manifest().cloned() else {
            return;
        };
        let total: u64 = m.disks.iter().map(|d| d.size).sum();
        let rows: Vec<(String, u64)> = if m.xva.is_some() {
            vec![(s.all_disks.to_owned(), total)]
        } else {
            m.disks.iter().map(|d| (d.name.clone(), d.size)).collect()
        };
        Grid::new("restore-disks")
            .num_columns(3)
            .striped(true)
            .spacing([14.0, 4.0])
            .show(ui, |ui| {
                for h in [s.col_disk, s.col_disk_size, s.col_sr] {
                    ui.strong(h);
                }
                ui.end_row();
                for (i, ((name, size), (_, sr))) in rows.iter().zip(&mut self.srs).enumerate() {
                    ui.label(name);
                    ui.label(size_text(*size));
                    let known = srs.iter().find(|(r, _)| *r == sr);
                    ComboBox::from_id_salt(("restore-sr", i))
                        .width(300.0)
                        .selected_text(known.map(|(_, x)| sr_text(x)).unwrap_or_default())
                        .show_ui(ui, |ui| {
                            for (r, x) in &srs {
                                ui.selectable_value(sr, (*r).clone(), sr_text(x));
                            }
                        });
                    ui.end_row();
                }
            });
        for (r, sr) in &srs {
            let size: u64 = rows
                .iter()
                .zip(&self.srs)
                .filter(|(_, (_, to))| to == *r)
                .map(|((_, size), _)| size)
                .sum();
            let free = sr.physical_size - sr.physical_utilisation;
            if size > u64::try_from(free).unwrap_or(0) {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    fill(
                        s.sr_little,
                        &[
                            ("name", &sr.name_label),
                            ("free", &format::disk_size(free)),
                            ("size", &size_text(size)),
                        ],
                    ),
                );
            }
        }
    }

    fn network_page(&mut self, ui: &mut Ui, conn: &ConnectionView, show_hidden: bool) {
        let s = backup_strings();
        ui.label(s.network_blurb);
        ui.add_space(6.0);
        let Some(m) = self.manifest().cloned() else {
            return;
        };
        if m.nics.is_empty() {
            ui.label(RichText::new(s.network_none).weak());
            return;
        }
        let host = self.host();
        let networks = xen_core::xva::import_networks(&conn.model, host.as_ref(), show_hidden);
        let name = |r: &Option<Ref<Network>>| {
            r.as_ref()
                .and_then(|r| conn.model.networks.get(r))
                .map_or_else(
                    || s.not_connected.to_owned(),
                    |n| objects::network_name(&conn.model, n),
                )
        };
        Grid::new("restore-nics")
            .num_columns(3)
            .striped(true)
            .spacing([14.0, 4.0])
            .show(ui, |ui| {
                for h in [s.col_interface, s.col_mac, s.col_network] {
                    ui.strong(h);
                }
                ui.end_row();
                for (nic, (_, to)) in m.nics.iter().zip(&mut self.networks) {
                    ui.label(fill(s.interface, &[("device", &nic.device)]));
                    ui.label(&nic.mac);
                    ComboBox::from_id_salt(("restore-net", &nic.device))
                        .width(260.0)
                        .selected_text(name(to))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(to, None, s.not_connected);
                            for (r, n) in &networks {
                                ui.selectable_value(
                                    to,
                                    Some((*r).clone()),
                                    objects::network_name(&conn.model, n),
                                );
                            }
                        });
                    ui.end_row();
                }
            });
        ui.add_space(6.0);
        ui.checkbox(&mut self.keep_macs, s.keep_macs);
        if self.keep_macs {
            ui.colored_label(ui.visuals().warn_fg_color, s.keep_macs_warning);
        }
    }

    fn finish_page(&mut self, ui: &mut Ui, conn: &ConnectionView) {
        let s = backup_strings();
        let model = &conn.model;
        ui.label(s.restore_finish_blurb);
        ui.add_space(6.0);
        let Some(m) = self.manifest().cloned() else {
            return;
        };
        let home = self
            .host()
            .and_then(|h| model.hosts.get(&h))
            .map_or_else(|| connection_name(conn), |h| h.name_label.clone());
        let names = |list: Vec<String>| {
            let mut out: Vec<String> = Vec::new();
            for n in list {
                if !out.contains(&n) {
                    out.push(n);
                }
            }
            out.join(", ")
        };
        let srs = names(
            self.srs
                .iter()
                .filter_map(|(_, r)| Some(model.srs.get(r)?.name_label.clone()))
                .collect(),
        );
        let nets = names(
            self.networks
                .iter()
                .filter_map(|(_, r)| model.networks.get(r.as_ref()?))
                .map(|n| objects::network_name(model, n))
                .collect(),
        );
        let rows = [
            (s.summary_vm, m.vm.name.clone()),
            (
                s.summary_point,
                format!("{} ({})", local_text(m.created), kind_text(m.kind)),
            ),
            (s.summary_home, home),
            (s.summary_storage, srs),
            (s.summary_network, nets),
        ]
        .map(|(k, v)| (k.to_owned(), v));
        summary(ui, "restore-summary", &rows);
        if m.vtpm && m.xva.is_none() {
            ui.colored_label(ui.visuals().warn_fg_color, s.note_vtpm);
        }
        ui.add_space(8.0);
        ui.checkbox(&mut self.verify, s.verify_first);
        ui.checkbox(&mut self.start, s.start_vm);
    }

    fn show(&mut self, ctx: &Context, state: &AppState) -> Result<RestoreStep, ()> {
        let s = backup_strings();
        let n = crate::net_strings::net_strings();
        let show_hidden = state.settings.preferences.show_hidden_objects;
        // Its connection went away.
        if self.conn(state).is_none()
            && !matches!(self.page, RestorePage::Source | RestorePage::Home)
        {
            self.page = RestorePage::Home;
        }
        let pages = self.pages(state);
        let index = pages.iter().position(|p| *p == self.page).unwrap_or(0);
        let mut open = true;
        let mut out = Ok((None, None));
        dialog_window(s.restore_title)
            .id(egui::Id::unique("restore-from-backup"))
            .collapsible(false)
            .resizable(false)
            .fixed_size([780.0, 480.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    let names: Vec<&str> = pages.iter().map(|p| Self::page_name(*p)).collect();
                    page_list(ui, &names, index);
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_min_width(ui.available_width());
                        ScrollArea::vertical()
                            .id_salt("restore-page")
                            .max_height(400.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.heading(Self::page_name(self.page));
                                let conn = self.conn(state);
                                match (self.page, conn) {
                                    (RestorePage::Source, _) => {
                                        if let Some(a) = self.source_page(ui, state) {
                                            out = Ok((None, Some(a)));
                                        }
                                    }
                                    (RestorePage::Home, _) => {
                                        ui.label(s.home_blurb);
                                        ui.add_space(6.0);
                                        target_picker(ui, state, &mut self.target);
                                    }
                                    (_, None) => {}
                                    (RestorePage::Rbac, Some(c)) => match self.denied(c) {
                                        Some(why) => {
                                            ui.colored_label(ui.visuals().error_fg_color, why);
                                        }
                                        None => {
                                            ui.label(s.rbac_ok);
                                        }
                                    },
                                    (RestorePage::Storage, Some(c)) => self.storage_page(ui, c),
                                    (RestorePage::Network, Some(c)) => {
                                        self.network_page(ui, c, show_hidden);
                                    }
                                    (RestorePage::Finish, Some(c)) => self.finish_page(ui, c),
                                }
                            });
                    });
                });
                ui.add_space(8.0);
                let last = self.page == RestorePage::Finish;
                let (previous, next, cancel) = nav(
                    ui,
                    index > 0,
                    self.page_ok(state),
                    if last { s.restore_button } else { n.next },
                );
                if previous && index > 0 {
                    self.page = pages[index - 1];
                }
                if next {
                    if last {
                        if let (Some(c), Some(r)) = (self.conn(state), self.request()) {
                            out = Ok((Some((c.id, r)), None));
                        }
                    } else {
                        if self.page == RestorePage::Home
                            && let Some(c) = self.conn(state)
                        {
                            self.prefill(c, show_hidden);
                        }
                        self.page = pages[index + 1];
                    }
                }
                if cancel {
                    out = Err(());
                }
            });
        if open { out } else { Err(()) }
    }
}

// ---- Test Restore ----------------------------------------------------------------------

pub struct TestDialog {
    point: PathBuf,
    vm: String,
    connection: Option<ConnectionId>,
    sr: Option<Ref<Sr>>,
}

impl TestDialog {
    fn show(
        &mut self,
        ctx: &Context,
        state: &AppState,
    ) -> Result<Option<(ConnectionId, ActionRequest)>, ()> {
        let s = backup_strings();
        let conns: Vec<&ConnectionView> = state
            .connections
            .iter()
            .map(|c| &**c)
            .filter(|c| c.status.is_connected())
            .collect();
        if !conns.iter().any(|c| Some(c.id) == self.connection) {
            self.connection = conns.first().map(|c| c.id);
            self.sr = None;
        }
        let conn = conns
            .iter()
            .copied()
            .find(|c| Some(c.id) == self.connection)
            .ok_or(())?;
        let srs = xen_core::xva::import_srs(&conn.model, None);
        if !srs.iter().any(|(r, _)| Some(*r) == self.sr.as_ref()) {
            self.sr = srs.first().map(|(r, _)| (*r).clone());
        }
        let mut open = true;
        let mut out = Ok(None);
        window(s.test_title.to_owned())
            .id(egui::Id::unique("backup-test-restore"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(fill(s.test_dialog_blurb, &[("vm", &self.vm)]));
                ui.add_space(6.0);
                Grid::new("backup-test-grid").num_columns(2).show(ui, |ui| {
                    ui.label(s.test_pool);
                    let mut to = self.connection;
                    ComboBox::from_id_salt("backup-test-pool")
                        .width(300.0)
                        .selected_text(connection_name(conn))
                        .show_ui(ui, |ui| {
                            for c in &conns {
                                ui.selectable_value(&mut to, Some(c.id), connection_name(c));
                            }
                        });
                    ui.end_row();
                    ui.label(s.test_sr);
                    let known = srs.iter().find(|(r, _)| Some(*r) == self.sr.as_ref());
                    ComboBox::from_id_salt("backup-test-storage")
                        .width(300.0)
                        .selected_text(known.map(|(_, x)| sr_text(x)).unwrap_or_default())
                        .show_ui(ui, |ui| {
                            for (r, x) in &srs {
                                ui.selectable_value(&mut self.sr, Some((*r).clone()), sr_text(x));
                            }
                        });
                    ui.end_row();
                    self.connection = to;
                });
                if srs.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, s.sr_none);
                }
                ui.add_space(8.0);
                dialog_buttons(ui, |row| {
                    if row
                        .add_enabled(
                            ButtonRole::Primary,
                            self.sr.is_some(),
                            Button::new(s.test_start),
                        )
                        .clicked()
                        && let Some(sr) = &self.sr
                    {
                        out = Ok(Some((
                            conn.id,
                            ActionRequest::TestBackup {
                                point: self.point.clone(),
                                vm_name: self.vm.clone(),
                                sr: sr.clone(),
                            },
                        )));
                    }
                    if row.button(ButtonRole::Cancel, s.cancel).clicked() {
                        out = Err(());
                    }
                });
            });
        if open { out } else { Err(()) }
    }
}

// ---- the dialogs together --------------------------------------------------------------

/// The backup dialogs of the window.
#[derive(Default)]
pub struct BackupUi {
    /// The configuration folder (`None`: settings are kept in memory).
    dir: Option<PathBuf>,
    files: Files,
    pub(crate) manage: Option<Manage>,
    pub(crate) job: Option<JobDialog>,
    pub(crate) schedule: Option<ScheduleHelp>,
    pub(crate) restore: Option<RestoreWizard>,
    pub(crate) test: Option<TestDialog>,
    /// Deletions of restore points under way: what went wrong, if anything.
    deleting: Vec<Receiver<Option<String>>>,
    pub errors: Vec<String>,
}

impl BackupUi {
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            ..Self::default()
        }
    }

    /// The jobs, for the health checks.
    pub fn jobs(&self) -> Arc<Jobs> {
        self.files.jobs.clone()
    }

    /// Once per frame: reads the files again when it is time.
    pub fn frame(&mut self, ctx: &Context) {
        let Some(dir) = &self.dir else { return };
        let every = if self.manage.is_some() || self.job.is_some() {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(10)
        };
        if self.files.looked.is_none_or(|t| t.elapsed() >= every) {
            self.files.look(dir);
            if self.manage.is_some() {
                self.files.look_running(dir);
            }
        }
        if self.manage.is_some() {
            ctx.request_repaint_after(every);
        }
    }

    pub fn open_manage(&mut self) {
        self.files.looked = None;
        self.manage = Some(Manage::default());
    }

    pub fn open_restore(&mut self, target: Option<(ConnectionId, Option<Ref<Host>>)>) {
        // Where the first job writes is the likely folder.
        let folder = self
            .files
            .jobs
            .jobs
            .first()
            .map(|j| j.destination.clone())
            .unwrap_or_default();
        self.restore = Some(RestoreWizard::new(folder, target));
    }

    /// Changes `backups.toml` as it is now.
    fn change(&mut self, f: impl FnOnce(&mut Jobs)) -> bool {
        let Some(dir) = self.dir.clone() else {
            return false;
        };
        let path = dir.join(CONFIG_FILE);
        let done = Jobs::load(&path).and_then(|mut jobs| {
            f(&mut jobs);
            std::fs::create_dir_all(&dir)
                .and_then(|()| jobs.save(&path))
                .map_err(|e| e.to_string())
        });
        self.files.stamps = None;
        self.files.look(&dir);
        match done {
            Ok(()) => true,
            Err(e) => {
                self.errors
                    .push(fill(backup_strings().save_failed, &[("error", &e)]));
                false
            }
        }
    }

    fn change_state(&mut self, f: impl FnOnce(&mut State)) {
        let Some(dir) = self.dir.clone() else { return };
        if let Err(e) = backup_run::update_state(&dir, f) {
            self.errors.push(fill(
                backup_strings().save_failed,
                &[("error", &e.to_string())],
            ));
        }
        self.files.stamps = None;
        self.files.look(&dir);
    }

    fn save_job(&mut self, mut job: Job) -> bool {
        job.name = job.name.trim().to_owned();
        job.destination = job.destination.trim().to_owned();
        let name = job.name.clone();
        let old = self.files.jobs.get(&name);
        let timed = old.is_none_or(|o| o.schedule != job.schedule || o.enabled != job.enabled);
        let saved = self.change(
            |jobs| match jobs.jobs.iter_mut().find(|j| j.name == job.name) {
                Some(j) => *j = job,
                None => jobs.jobs.push(job),
            },
        );
        if saved && timed {
            self.count_from_now(&name);
        }
        saved
    }

    /// The job is due from its next time on, not from the last one.
    fn count_from_now(&mut self, job: &str) {
        let now = backup::now();
        self.change_state(|s| {
            s.job.entry(job.to_owned()).or_default().first_seen = Some(now);
        });
    }

    fn delete_job(
        &mut self,
        ctx: &Context,
        state: &AppState,
        q: DeleteQuestion,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        let Some(job) = self.files.jobs.get(&q.job).cloned() else {
            return;
        };
        if !self.change(|jobs| jobs.jobs.retain(|j| j.name != q.job)) {
            return;
        }
        self.change_state(|s| {
            s.job.remove(&q.job);
        });
        if q.snapshots
            && let Some(conn) = connection_of(state, &job)
        {
            let snapshots = kept_snapshots(&conn.model, &job.name);
            if !snapshots.is_empty() {
                ops.request(conn, ActionRequest::DeleteSnapshots { snapshots }, backend);
            }
        }
        if q.files
            && let Some(dir) = self.dir.clone()
        {
            let (tell, answer) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let done = backup_run::delete_points(&dir, Path::new(&job.destination), &job.name);
                let _ = tell.send(done.err().map(|e| {
                    fill(
                        backup_strings().delete_failed,
                        &[("name", &job.name), ("error", &e)],
                    )
                }));
                ctx.request_repaint();
            });
            self.deleting.push(answer);
        }
    }

    /// Draws the open dialogs and does what they ask.
    pub fn windows(
        &mut self,
        ctx: &Context,
        state: &AppState,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        let errors = &mut self.errors;
        self.deleting.retain(|r| match r.try_recv() {
            Ok(e) => {
                errors.extend(e);
                false
            }
            Err(TryRecvError::Empty) => true,
            Err(TryRecvError::Disconnected) => false,
        });
        if let Some(d) = &mut self.manage {
            match d.show(ctx, state, &self.files, self.dir.is_some()) {
                Err(()) => self.manage = None,
                Ok(actions) => {
                    for a in actions {
                        self.act(ctx, state, a, ops, backend);
                    }
                }
            }
        }
        if let Some(d) = &mut self.job {
            match d.show(ctx, state, &self.files.jobs.clone()) {
                JobEnd::Open => {}
                JobEnd::Closed => self.job = None,
                JobEnd::Save => {
                    let (job, run, conn) = (d.job.clone(), d.run_now, d.connection);
                    if self.save_job(job.clone()) {
                        self.job = None;
                        if let Some(m) = &mut self.manage {
                            m.selected = Some(job.name.trim().to_owned());
                        }
                        let saved = self.files.jobs.get(job.name.trim()).cloned();
                        if run
                            && let Some(conn) = conn.and_then(|c| state.connection(c))
                            && let Some(job) = saved
                        {
                            ops.request(conn, ActionRequest::RunBackup(Box::new(job)), backend);
                        }
                    }
                }
            }
        }
        if let Some(d) = &mut self.schedule
            && !d.show(ctx)
        {
            self.schedule = None;
        }
        if let Some(d) = &mut self.restore {
            match d.show(ctx, state) {
                Err(()) => self.restore = None,
                Ok((Some((c, request)), _)) => {
                    self.restore = None;
                    if let Some(conn) = state.connection(c) {
                        ops.request(conn, request, backend);
                    }
                }
                Ok((None, Some(SourceAction::Verify(dir)))) => {
                    backend.send(Command::VerifyBackup { dir });
                }
                Ok((None, Some(SourceAction::Test(point, vm)))) => {
                    self.test = Some(TestDialog {
                        point,
                        vm,
                        connection: None,
                        sr: None,
                    });
                }
                Ok((None, None)) => {}
            }
        }
        if let Some(d) = &mut self.test {
            match d.show(ctx, state) {
                Err(()) => self.test = None,
                Ok(None) => {}
                Ok(Some((c, request))) => {
                    self.test = None;
                    if let Some(conn) = state.connection(c) {
                        ops.request(conn, request, backend);
                    }
                }
            }
        }
    }

    fn act(
        &mut self,
        ctx: &Context,
        state: &AppState,
        action: ManageAction,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        match action {
            ManageAction::New => self.job = Some(JobDialog::new(state)),
            ManageAction::Properties(name) => {
                if let Some(job) = self.files.jobs.get(&name).cloned() {
                    self.job = Some(JobDialog::properties(state, job));
                }
            }
            ManageAction::Enable(name, on) => {
                let changed = self.change(|jobs| {
                    if let Some(j) = jobs.jobs.iter_mut().find(|j| j.name == name) {
                        j.enabled = on;
                    }
                });
                if changed && on {
                    self.count_from_now(&name);
                }
            }
            ManageAction::Run(c, job) => {
                if let Some(conn) = state.connection(c) {
                    // The next look finds its lock.
                    self.files.running.insert(job.name.clone());
                    self.files.looked = Some(Instant::now());
                    ops.request(conn, ActionRequest::RunBackup(Box::new(job)), backend);
                }
            }
            ManageAction::Delete(q) => self.delete_job(ctx, state, q, ops, backend),
            ManageAction::Restore(folder) => {
                self.restore = Some(RestoreWizard::new(folder, None));
            }
            ManageAction::Schedule => self.schedule = Some(ScheduleHelp::new()),
        }
    }
}
