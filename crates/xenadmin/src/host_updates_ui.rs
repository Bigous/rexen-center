//! Server updates in the window (this console's own; see
//! [`xen_core::host_updates`] for the rules):
//!
//! * the **Updates** view of the notifications area: one block per
//!   connected pool or standalone server with what is pending on each
//!   server, Check Now, Install Updates..., and Resume... / Discard for a
//!   rolling update that was interrupted;
//! * the **Updates** row of a pool's and a server's General tab;
//! * the **Install Updates** wizard: Select Servers, Permissions (a
//!   restricted role; blocking), Update Mode, Prechecks (each problem with
//!   its answer, Check Again), Install (the operation's progress, Cancel)
//!   and Summary.

use std::time::{Duration, SystemTime};

use egui::{Button, ComboBox, Context, DragValue, Grid, ProgressBar, RichText, ScrollArea, Ui};
use xapi::{Host, Ref, Vm};
use xen_core::host_updates::{
    self as rules, Finding, Halt, HostStatus, Plan, PlanError, Prechecks, UpdateMode, UpdateSpec,
};
use xen_core::rbac::{self, RbacCheck};
use xen_core::{
    ActionRequest, AppState, BackendHandle, Command, ConnectionId, ConnectionView, OperationId,
    OperationKind, OperationStatus, Precheck, PrecheckResult, objects,
};

use crate::controls::{ButtonRole, dialog_buttons};
use crate::host_updates_strings::host_updates_strings;
use crate::i18n::{self, fill};
use crate::ops_ui::{Entry, OpsUi};
use crate::pool_ui::{connection_name, window};
use crate::provision_ui::DialogRequest;
use crate::window_frame::dialog_window;
use crate::xva_ui::{nav, page_list};

const ID_BASE: u64 = 1 << 57;

// ---- status texts ----------------------------------------------------------------

fn count_text(n: usize) -> String {
    let s = host_updates_strings();
    if n == 1 {
        s.status_one.to_owned()
    } else {
        fill(s.status_many, &[("count", &n.to_string())])
    }
}

/// The Updates status of one server and whether it deserves attention.
pub fn host_status_text(conn: &ConnectionView, host: &Ref<Host>) -> (String, bool) {
    let s = host_updates_strings();
    let (status, restart) = rules::host_status(&conn.model, &conn.updates, host);
    let (mut text, mut warn) = match status {
        HostStatus::Unknown if conn.updates.denied => (s.status_denied.to_owned(), false),
        HostStatus::Unknown => (s.status_unknown.to_owned(), false),
        HostStatus::UpToDate => (s.status_up_to_date.to_owned(), false),
        HostStatus::Available(n) => (count_text(n), true),
        HostStatus::Failed => {
            let error = conn
                .updates
                .hosts
                .get(host)
                .and_then(|c| c.result.as_ref().err());
            let error = error
                .map(|e| i18n::describe_xapi_error_in(Some(conn), e))
                .unwrap_or_default();
            (fill(s.status_failed, &[("error", &error)]), true)
        }
    };
    if restart {
        text = format!("{text}, {}", s.status_restart);
        warn = true;
    }
    (text, warn)
}

/// The Updates status of a pool (or standalone server) in one line.
pub fn pool_status_text(conn: &ConnectionView) -> (String, bool) {
    let s = host_updates_strings();
    let status = rules::pool_status(&conn.model, &conn.updates);
    if status.hosts == 1
        && let Some(host) = conn.model.hosts.keys().next()
    {
        return host_status_text(conn, host);
    }
    let mut parts = Vec::new();
    if status.outdated > 0 {
        parts.push(fill(
            s.pool_outdated,
            &[
                ("outdated", &status.outdated.to_string()),
                ("hosts", &status.hosts.to_string()),
                ("packages", &status.packages.to_string()),
            ],
        ));
    }
    if status.restart > 0 {
        parts.push(fill(
            s.pool_restart,
            &[("count", &status.restart.to_string())],
        ));
    }
    if status.failed > 0 {
        parts.push(fill(
            s.pool_failed,
            &[("count", &status.failed.to_string())],
        ));
    }
    if parts.is_empty() {
        let text = if status.unknown == status.hosts {
            if conn.updates.denied {
                s.status_denied
            } else {
                s.status_unknown
            }
        } else {
            s.status_up_to_date
        };
        return (text.to_owned(), false);
    }
    (parts.join(", "), true)
}

fn ago_text(t: SystemTime) -> String {
    let secs = SystemTime::now()
        .duration_since(t)
        .unwrap_or_default()
        .as_secs();
    let when = if secs < 60 {
        host_updates_strings().under_minute.to_owned()
    } else {
        crate::tabs::pretty_duration(secs as i64)
    };
    fill(host_updates_strings().checked_ago, &[("when", &when)])
}

/// The recorded rolling update of `conn`'s pool, if any.
fn recorded(conn: &ConnectionView) -> Option<Result<Plan, PlanError>> {
    conn.model.pool().and_then(|(_, p)| Plan::read(p))
}

fn plan_text(conn: &ConnectionView, plan: &Result<Plan, PlanError>) -> String {
    let s = host_updates_strings();
    let pool = connection_name(conn);
    match plan {
        Ok(plan) => {
            let (done, total) = plan.progress();
            fill(
                s.plan_interrupted,
                &[
                    ("pool", &pool),
                    ("done", &done.to_string()),
                    ("total", &total.to_string()),
                ],
            )
        }
        Err(PlanError::Newer(_)) => fill(s.plan_newer, &[("pool", &pool)]),
        Err(PlanError::Unreadable(_)) => fill(s.plan_unreadable, &[("pool", &pool)]),
    }
}

/// Whether an update operation of this client runs on `conn`.
fn running(state: &AppState, conn: ConnectionId) -> bool {
    state.operations.iter().any(|o| {
        o.connection == Some(conn)
            && o.is_running()
            && matches!(o.kind, OperationKind::HostUpdates(_))
    })
}

// ---- menus -----------------------------------------------------------------------

/// "Install Updates..." of the pool and server menus.
pub fn menu_entry(conn: &ConnectionView) -> Entry {
    Entry::Dialog {
        label: host_updates_strings().menu_install,
        enabled: conn.status.is_connected(),
        dialog: DialogRequest::InstallUpdates,
    }
}

// ---- the Updates view ------------------------------------------------------------

/// What the Updates view asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewAction {
    Install(ConnectionId),
    Discard(ConnectionId),
}

/// How many pools and servers have something to do (the view's title).
pub fn count(state: &AppState) -> usize {
    state
        .connections
        .iter()
        .filter(|c| c.status.is_connected())
        .filter(|c| {
            rules::pool_status(&c.model, &c.updates).needs_attention() || recorded(c).is_some()
        })
        .count()
}

/// The view's title, with the count when there is one.
pub fn title(state: &AppState) -> String {
    let s = host_updates_strings();
    match count(state) {
        0 => s.view_title.to_owned(),
        n => fill(s.view_title_count, &[("count", &n.to_string())]),
    }
}

/// The view's buttons on the notifications area's tab row.
pub fn actions(ui: &mut Ui, state: &AppState, backend: &BackendHandle) {
    let s = host_updates_strings();
    let connected: Vec<_> = state
        .connections
        .iter()
        .filter(|c| c.status.is_connected())
        .collect();
    let checking = connected.iter().any(|c| c.updates.checking);
    let label = if checking { s.checking } else { s.check_now };
    if ui
        .add_enabled(!checking && !connected.is_empty(), Button::new(label))
        .clicked()
    {
        for c in connected {
            backend.send(Command::CheckHostUpdates { connection: c.id });
        }
    }
}

/// Draws the view.
pub fn show(ui: &mut Ui, state: &AppState) -> Option<ViewAction> {
    let s = host_updates_strings();
    let mut action = None;
    ScrollArea::vertical()
        .auto_shrink(false)
        .id_salt("updates-scroll")
        .show(ui, |ui| {
            let connected: Vec<_> = state
                .connections
                .iter()
                .filter(|c| c.status.is_connected())
                .collect();
            if connected.is_empty() {
                ui.label(RichText::new(s.no_servers).weak());
                return;
            }
            for conn in connected {
                let busy = running(state, conn.id);
                let (text, warn) = pool_status_text(conn);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(connection_name(conn)).strong());
                    let text = RichText::new(text);
                    ui.label(if warn {
                        text.color(ui.visuals().warn_fg_color)
                    } else {
                        text
                    });
                    if conn.updates.checking {
                        ui.spinner();
                    } else if let Some(t) = conn.updates.last_checked() {
                        ui.label(RichText::new(ago_text(t)).weak());
                    }
                    if ui
                        .add_enabled(!busy, Button::new(s.install_button))
                        .clicked()
                    {
                        action = Some(ViewAction::Install(conn.id));
                    }
                });
                if !busy && let Some(plan) = recorded(conn) {
                    ui.horizontal(|ui| {
                        ui.colored_label(ui.visuals().warn_fg_color, plan_text(conn, &plan));
                        if plan.is_ok() && ui.button(s.resume_button).clicked() {
                            action = Some(ViewAction::Install(conn.id));
                        }
                        if ui.button(s.discard_button).clicked() {
                            action = Some(ViewAction::Discard(conn.id));
                        }
                    });
                }
                if rules::pool_status(&conn.model, &conn.updates).mixed {
                    ui.label(RichText::new(s.pool_mixed).weak());
                }
                host_grid(ui, conn);
                ui.add_space(8.0);
            }
        });
    action
}

/// One row per server, its packages under it.
fn host_grid(ui: &mut Ui, conn: &ConnectionView) {
    let s = host_updates_strings();
    Grid::new(("updates-grid", conn.id))
        .num_columns(3)
        .striped(true)
        .spacing([14.0, 4.0])
        .show(ui, |ui| {
            for title in [s.col_server, s.col_status, s.col_version] {
                ui.label(RichText::new(title).strong());
            }
            ui.end_row();
            for (host, rec) in objects::sorted_hosts(&conn.model) {
                let (text, warn) = host_status_text(conn, host);
                ui.label(&rec.name_label);
                let text = RichText::new(text);
                ui.label(if warn {
                    text.color(ui.visuals().warn_fg_color)
                } else {
                    text
                });
                ui.label("");
                ui.end_row();
                let packages = conn
                    .updates
                    .hosts
                    .get(host)
                    .and_then(|c| c.result.as_ref().ok());
                for p in packages.into_iter().flatten() {
                    ui.label("");
                    ui.label(RichText::new(&p.name).weak())
                        .on_hover_text(&p.description);
                    ui.label(RichText::new(p.full_version()).weak());
                    ui.end_row();
                }
            }
        });
}

// ---- the wizard ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Select,
    Rbac,
    Mode,
    Prechecks,
    Install,
    Summary,
}

/// The mode as the Update Mode page offers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModeChoice {
    /// Restart the servers too (a pool: one at a time).
    Restart,
    InstallOnly,
}

/// The Install Updates wizard.
pub struct Wizard {
    pub(crate) connection: Option<ConnectionId>,
    pub(crate) page: Page,
    pub(crate) mode: ModeChoice,
    pub(crate) move_back: bool,
    pub(crate) timeout_minutes: u32,
    /// The answers given on the Prechecks page.
    pub(crate) halt: Vec<(Ref<Vm>, Halt)>,
    pub(crate) disable_ha: bool,
    /// Continuing the recorded rolling update.
    pub(crate) resume: bool,
    /// The question sent and not yet answered.
    pending: Option<u64>,
    pub(crate) checks: Option<Prechecks>,
    /// The operations that existed when Install was pressed: the first
    /// update operation after them is this wizard's.
    after: Option<OperationId>,
    pub(crate) operation: Option<OperationId>,
    /// The plan as last seen on the pool (the Summary's rows once the
    /// record is gone).
    last_plan: Option<Plan>,
    cancel_sent: bool,
}

impl Wizard {
    pub(crate) fn new(connection: Option<ConnectionId>) -> Self {
        Self {
            connection,
            page: Page::Select,
            mode: ModeChoice::Restart,
            move_back: true,
            timeout_minutes: (rules::DEFAULT_RESTART_TIMEOUT.as_secs() / 60) as u32,
            halt: Vec::new(),
            disable_ha: false,
            resume: false,
            pending: None,
            checks: None,
            after: None,
            operation: None,
            last_plan: None,
            cancel_sent: false,
        }
    }

    pub(crate) fn spec(&self) -> UpdateSpec {
        UpdateSpec {
            mode: match self.mode {
                ModeChoice::Restart => UpdateMode::Rolling,
                ModeChoice::InstallOnly => UpdateMode::InstallOnly,
            },
            halt: self.halt.clone(),
            disable_ha: self.disable_ha,
            move_back: self.move_back,
            restart_timeout: Duration::from_secs(u64::from(self.timeout_minutes) * 60),
            resume: self.resume,
        }
    }

    fn rbac_needed(conn: &ConnectionView) -> bool {
        conn.rbac.as_ref().is_some_and(|r| !r.is_local_superuser)
    }

    fn rbac_blocked(&self, conn: &ConnectionView) -> Option<String> {
        let methods = ActionRequest::InstallUpdates(Box::new(self.spec())).rbac_methods();
        match rbac::check(&conn.model, conn.rbac.as_deref(), &methods) {
            RbacCheck::Allowed => None,
            RbacCheck::Denied { .. } => Some(fill(
                host_updates_strings().rbac_blocked,
                &[("role", &i18n::session_roles_text(conn))],
            )),
        }
    }

    fn pages(&self, conn: Option<&ConnectionView>) -> Vec<Page> {
        let mut p = vec![Page::Select];
        if conn.is_some_and(Self::rbac_needed) {
            p.push(Page::Rbac);
        }
        if !self.resume {
            p.push(Page::Mode);
        }
        p.extend([Page::Prechecks, Page::Install, Page::Summary]);
        p
    }

    fn page_name(page: Page) -> &'static str {
        let s = host_updates_strings();
        match page {
            Page::Select => s.page_select,
            Page::Rbac => s.page_rbac,
            Page::Mode => s.page_mode,
            Page::Prechecks => s.page_prechecks,
            Page::Install => s.page_install,
            Page::Summary => s.page_summary,
        }
    }

    pub(crate) fn findings(&self, conn: &ConnectionView) -> Vec<Finding> {
        match &self.checks {
            Some(checks) => rules::findings(&conn.model, checks, &self.spec()),
            None => Vec::new(),
        }
    }

    fn ask(&mut self, conn: &ConnectionView, backend: &BackendHandle, next_id: &mut u64) {
        *next_id += 1;
        let id = ID_BASE + *next_id;
        self.pending = Some(id);
        self.checks = None;
        backend.send(Command::Precheck {
            connection: conn.id,
            id,
            check: Precheck::HostUpdates {
                rolling: self.mode == ModeChoice::Restart,
            },
        });
    }

    fn take(&mut self, id: u64, result: &PrecheckResult) -> bool {
        if self.pending != Some(id) {
            return false;
        }
        self.pending = None;
        if let PrecheckResult::HostUpdates(checks) = result {
            // Answers for VMs that are no longer in the way are dropped.
            let blocked: Vec<&Ref<Vm>> = checks
                .blockers
                .iter()
                .filter_map(|(_, r)| r.as_ref().ok())
                .flatten()
                .map(|(vm, _)| vm)
                .collect();
            self.halt.retain(|(vm, _)| blocked.contains(&vm));
            self.checks = Some(checks.clone());
        }
        true
    }

    /// The wizard's operation, once it shows in the history.
    fn find_operation(&mut self, state: &AppState) {
        if self.operation.is_some() {
            return;
        }
        let Some(after) = self.after else {
            return;
        };
        self.operation = state
            .operations
            .iter()
            .find(|o| {
                o.id > after
                    && o.connection == self.connection
                    && matches!(o.kind, OperationKind::HostUpdates(_))
            })
            .map(|o| o.id);
    }

    fn select_page(&mut self, ui: &mut Ui, state: &AppState) {
        let s = host_updates_strings();
        ui.heading(s.select_title);
        ui.label(s.select_blurb);
        ui.add_space(6.0);
        let connected: Vec<_> = state
            .connections
            .iter()
            .filter(|c| c.status.is_connected())
            .collect();
        if connected.is_empty() {
            ui.label(RichText::new(s.select_none).weak());
            return;
        }
        Grid::new("updates-select")
            .num_columns(2)
            .spacing([16.0, 6.0])
            .show(ui, |ui| {
                for conn in &connected {
                    let chosen = self.connection == Some(conn.id);
                    if ui.radio(chosen, connection_name(conn)).clicked() && !chosen {
                        self.connection = Some(conn.id);
                        self.checks = None;
                        self.halt.clear();
                    }
                    let (text, warn) = pool_status_text(conn);
                    let text = RichText::new(text);
                    ui.label(if warn {
                        text.color(ui.visuals().warn_fg_color)
                    } else {
                        text.weak()
                    });
                    ui.end_row();
                }
            });
        let chosen = self.connection.and_then(|c| state.connection(c));
        if let Some(conn) = chosen
            && let Some(plan) = recorded(conn)
        {
            ui.add_space(8.0);
            ui.colored_label(ui.visuals().warn_fg_color, plan_text(conn, &plan));
            if plan.is_ok() {
                ui.label(s.select_resume_note);
            }
        }
    }

    fn mode_page(&mut self, ui: &mut Ui, conn: &ConnectionView) {
        let s = host_updates_strings();
        let pool = conn.model.hosts.len() > 1;
        ui.heading(s.mode_title);
        ui.add_space(6.0);
        let (label, hint) = if pool {
            (s.mode_rolling, s.mode_rolling_hint)
        } else {
            (s.mode_standalone, s.mode_standalone_hint)
        };
        let before = self.mode;
        ui.radio_value(&mut self.mode, ModeChoice::Restart, label);
        ui.indent("updates-mode-restart", |ui| {
            ui.label(RichText::new(hint).weak());
            ui.add_enabled_ui(self.mode == ModeChoice::Restart, |ui| {
                if pool {
                    ui.checkbox(&mut self.move_back, s.mode_move_back);
                }
                ui.horizontal(|ui| {
                    ui.label(s.mode_timeout);
                    ui.add(DragValue::new(&mut self.timeout_minutes).range(5..=180));
                });
            });
        });
        ui.add_space(6.0);
        ui.radio_value(&mut self.mode, ModeChoice::InstallOnly, s.mode_install_only);
        ui.indent("updates-mode-install", |ui| {
            ui.label(RichText::new(s.mode_install_only_hint).weak());
        });
        if before != self.mode {
            self.checks = None;
        }
    }

    fn host_name(conn: &ConnectionView, host: &Ref<Host>) -> String {
        conn.model
            .hosts
            .get(host)
            .map(|h| h.name_label.clone())
            .unwrap_or_default()
    }

    fn prechecks_page(&mut self, ui: &mut Ui, conn: &ConnectionView) -> bool {
        let s = host_updates_strings();
        let mut again = false;
        ui.heading(s.prechecks_title);
        ui.add_space(4.0);
        let Some(checks) = self.checks.clone() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(s.prechecks_running);
            });
            return false;
        };
        // What will be done, per server.
        let restart = rules::hosts_to_restart(&conn.model, &checks);
        for (host, result) in &checks.updates {
            let name = Self::host_name(conn, host);
            let text = match result {
                Ok(p) if p.len() == 1 => fill(s.will_install_one, &[("host", &name)]),
                Ok(p) if !p.is_empty() => fill(
                    s.will_install,
                    &[("host", &name), ("count", &p.len().to_string())],
                ),
                Ok(_) if restart.contains(host) && self.mode == ModeChoice::Restart => {
                    fill(s.will_restart_only, &[("host", &name)])
                }
                Ok(_) => fill(s.will_skip, &[("host", &name)]),
                Err(_) => continue,
            };
            ui.label(text);
        }
        ui.add_space(6.0);
        let findings = self.findings(conn);
        let blocked = findings.iter().any(Finding::blocking);
        let has_blockers = findings
            .iter()
            .any(|f| matches!(f, Finding::Blocker { .. }));
        if findings.is_empty() {
            ui.label(s.prechecks_ok);
        } else if blocked {
            ui.colored_label(ui.visuals().error_fg_color, s.prechecks_blocked);
        }
        if has_blockers {
            ui.horizontal(|ui| {
                ui.label(s.resolve_all);
                for (how, label) in [
                    (Halt::ShutDown, s.halt_shut_down),
                    (Halt::Suspend, s.halt_suspend),
                ] {
                    if ui.button(label).clicked() {
                        self.halt = findings
                            .iter()
                            .filter_map(|f| match f {
                                Finding::Blocker { vm, .. } => Some((vm.clone(), how)),
                                _ => None,
                            })
                            .collect();
                    }
                }
            });
        }
        for (index, finding) in findings.iter().enumerate() {
            let color = if finding.blocking() {
                ui.visuals().error_fg_color
            } else {
                ui.visuals().warn_fg_color
            };
            let host = |h: &Ref<Host>| Self::host_name(conn, h);
            match finding {
                Finding::NothingToDo => {
                    ui.colored_label(color, s.find_nothing);
                }
                Finding::HostNotLive { host: h } => {
                    ui.colored_label(color, fill(s.find_not_live, &[("host", &host(h))]));
                }
                Finding::HostDisabled { host: h } => {
                    ui.colored_label(color, fill(s.find_disabled, &[("host", &host(h))]));
                }
                Finding::CheckFailed { host: h, .. } => {
                    let error = checks
                        .updates
                        .iter()
                        .find(|(c, _)| c == h)
                        .and_then(|(_, r)| r.as_ref().err())
                        .map(|e| i18n::describe_xapi_error_in(Some(conn), e))
                        .unwrap_or_default();
                    ui.colored_label(
                        color,
                        fill(
                            s.find_check_failed,
                            &[("host", &host(h)), ("error", &error)],
                        ),
                    );
                }
                Finding::EvacuationUnknown { host: h, error } => {
                    ui.colored_label(
                        color,
                        fill(
                            s.find_evacuation_unknown,
                            &[("host", &host(h)), ("error", error)],
                        ),
                    );
                }
                Finding::Blocker {
                    host: h,
                    vm,
                    reason,
                    chosen,
                } => {
                    let name = conn
                        .model
                        .vms
                        .get(vm)
                        .map(|v| v.name_label.clone())
                        .unwrap_or_default();
                    let mut params = reason.clone();
                    let code = if params.is_empty() {
                        String::new()
                    } else {
                        params.remove(0)
                    };
                    let reason = i18n::short_error(&xapi::Error::Api { code, params });
                    ui.colored_label(
                        color,
                        fill(
                            s.find_blocker,
                            &[("vm", &name), ("host", &host(h)), ("reason", &reason)],
                        ),
                    );
                    let mut choice = *chosen;
                    let text = match choice {
                        None => s.choose,
                        Some(Halt::ShutDown) => s.halt_shut_down,
                        Some(Halt::Suspend) => s.halt_suspend,
                    };
                    ui.indent(("updates-blocker", index), |ui| {
                        ComboBox::from_id_salt(("updates-halt", index))
                            .selected_text(text)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut choice, None, s.choose);
                                ui.selectable_value(
                                    &mut choice,
                                    Some(Halt::ShutDown),
                                    s.halt_shut_down,
                                );
                                ui.selectable_value(
                                    &mut choice,
                                    Some(Halt::Suspend),
                                    s.halt_suspend,
                                );
                            });
                    });
                    if choice != *chosen {
                        self.halt.retain(|(v, _)| v != vm);
                        if let Some(how) = choice {
                            self.halt.push((vm.clone(), how));
                        }
                    }
                }
                Finding::HaEnabled { .. } => {
                    ui.colored_label(color, s.find_ha);
                    ui.indent("updates-ha", |ui| {
                        ui.checkbox(&mut self.disable_ha, s.find_ha_accept);
                    });
                }
                Finding::PendingTasks { names } => {
                    ui.colored_label(color, fill(s.find_tasks, &[("names", &names.join(", "))]));
                }
                Finding::PlanRecorded => {
                    ui.colored_label(color, s.find_plan);
                }
            }
        }
        ui.add_space(8.0);
        if ui.button(s.check_again).clicked() {
            again = true;
        }
        again
    }

    /// The servers' rows of the Install and Summary pages. `succeeded`:
    /// the run ended well, so every server is done whatever the last
    /// record seen said.
    fn host_rows(&self, ui: &mut Ui, conn: &ConnectionView, succeeded: bool) {
        let s = host_updates_strings();
        let installed = |n: usize| {
            if n == 1 {
                s.host_installed_one.to_owned()
            } else {
                fill(s.host_installed_n, &[("count", &n.to_string())])
            }
        };
        Grid::new("updates-progress")
            .num_columns(2)
            .striped(true)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                ui.label(RichText::new(s.col_server).strong());
                ui.label(RichText::new(s.col_result).strong());
                ui.end_row();
                match &self.last_plan {
                    Some(plan) => {
                        for h in &plan.hosts {
                            ui.label(&h.name);
                            ui.label(if (h.done || succeeded) && h.packages > 0 {
                                fill(
                                    s.host_done_installed,
                                    &[("installed", &installed(h.packages))],
                                )
                            } else if h.done || succeeded {
                                s.host_done.to_owned()
                            } else if !h.agent_start.is_empty() {
                                s.host_restarting.to_owned()
                            } else if h.installed && h.packages > 0 {
                                installed(h.packages)
                            } else if h.installed {
                                s.host_nothing.to_owned()
                            } else {
                                s.host_pending.to_owned()
                            });
                            ui.end_row();
                        }
                    }
                    // An install without restarts keeps no record: the
                    // servers' status says how far it is.
                    None => {
                        for (host, rec) in objects::sorted_hosts(&conn.model) {
                            ui.label(&rec.name_label);
                            ui.label(host_status_text(conn, host).0);
                            ui.end_row();
                        }
                    }
                }
            });
    }

    fn install_page(
        &mut self,
        ui: &mut Ui,
        state: &AppState,
        conn: &ConnectionView,
        backend: &BackendHandle,
    ) {
        let s = host_updates_strings();
        ui.heading(s.install_title);
        ui.add_space(4.0);
        let op = self.operation.and_then(|id| state.operation(id));
        match op {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(s.install_starting);
                });
            }
            Some(op) => {
                let step = op.step.as_ref().map(i18n::operation_step);
                ui.label(step.unwrap_or_else(|| i18n::operation_title(&op.kind, &op.server)));
                ui.add(
                    ProgressBar::new(op.progress.unwrap_or(0.0) as f32)
                        .desired_width(420.0)
                        .show_percentage(),
                );
                ui.add_space(6.0);
                self.host_rows(ui, conn, false);
                ui.add_space(8.0);
                if self.cancel_sent {
                    ui.label(RichText::new(s.install_cancelling).weak());
                } else if ui
                    .button(s.install_cancel)
                    .on_hover_text(s.install_cancel_hint)
                    .clicked()
                {
                    self.cancel_sent = true;
                    backend.send(Command::CancelOperation { operation: op.id });
                }
            }
        }
        ui.add_space(6.0);
        ui.label(RichText::new(s.install_close_note).weak());
    }

    fn summary_page(&self, ui: &mut Ui, state: &AppState, conn: &ConnectionView) {
        let s = host_updates_strings();
        ui.heading(s.summary_title);
        ui.add_space(4.0);
        let status = self
            .operation
            .and_then(|id| state.operation(id))
            .map(|o| &o.status);
        let succeeded = matches!(status, Some(OperationStatus::Succeeded));
        match status {
            Some(OperationStatus::Succeeded) => {
                ui.label(s.summary_ok);
            }
            Some(OperationStatus::Cancelled) => {
                ui.colored_label(ui.visuals().warn_fg_color, s.summary_cancelled);
            }
            Some(OperationStatus::Failed(failure)) => {
                let error = i18n::describe_operation_failure(Some(conn), failure);
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    fill(s.summary_failed, &[("error", &error)]),
                );
                if recorded(conn).is_some() {
                    ui.label(s.summary_resume_note);
                }
            }
            _ => {}
        }
        ui.add_space(6.0);
        self.host_rows(ui, conn, succeeded);
    }

    /// Draws the wizard. `Ok(Some(request))`: start it; `Err(())`: close.
    fn show(
        &mut self,
        ctx: &Context,
        state: &AppState,
        backend: &BackendHandle,
        next_id: &mut u64,
    ) -> Result<Option<ActionRequest>, ()> {
        let s = host_updates_strings();
        let n = crate::net_strings::net_strings();
        let conn = self
            .connection
            .and_then(|c| state.connection(c))
            .filter(|c| c.status.is_connected() || self.page == Page::Install)
            .cloned();
        // The connection went away before anything started.
        if conn.is_none() && !matches!(self.page, Page::Select | Page::Summary) {
            self.page = Page::Select;
        }
        self.find_operation(state);
        if let Some(conn) = &conn
            && let Some(Ok(plan)) = recorded(conn)
            && self.after.is_some()
        {
            self.last_plan = Some(plan);
        }
        if self.page == Page::Install
            && self
                .operation
                .and_then(|id| state.operation(id))
                .is_some_and(|o| !o.is_running())
        {
            self.page = Page::Summary;
        }
        let pages = self.pages(conn.as_deref());
        let index = pages.iter().position(|p| *p == self.page).unwrap_or(0);
        let mut open = true;
        let mut outcome = Ok(None);
        let mut again = false;
        dialog_window(s.wizard_title)
            .id(egui::Id::unique("install-updates-wizard"))
            .collapsible(false)
            .resizable(false)
            .fixed_size([760.0, 460.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    let names: Vec<&str> = pages.iter().map(|p| Self::page_name(*p)).collect();
                    page_list(ui, &names, index);
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_min_width(566.0);
                        ui.set_max_width(566.0);
                        ScrollArea::vertical()
                            .id_salt("install-updates-page")
                            .max_height(370.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| match (self.page, &conn) {
                                (Page::Select, _) | (_, None) => self.select_page(ui, state),
                                (Page::Rbac, Some(conn)) => {
                                    ui.heading(s.page_rbac);
                                    match self.rbac_blocked(conn) {
                                        Some(why) => {
                                            ui.colored_label(ui.visuals().error_fg_color, why);
                                        }
                                        None => {
                                            ui.label(s.rbac_ok);
                                        }
                                    }
                                }
                                (Page::Mode, Some(conn)) => self.mode_page(ui, conn),
                                (Page::Prechecks, Some(conn)) => {
                                    again = self.prechecks_page(ui, conn);
                                }
                                (Page::Install, Some(conn)) => {
                                    self.install_page(ui, state, conn, backend);
                                }
                                (Page::Summary, Some(conn)) => self.summary_page(ui, state, conn),
                            });
                    });
                });
                ui.add_space(8.0);
                if matches!(self.page, Page::Install | Page::Summary) {
                    dialog_buttons(ui, |row| {
                        if row.button(ButtonRole::Primary, s.button_close).clicked() {
                            outcome = Err(());
                        }
                    });
                    return;
                }
                let install = self.page == Page::Prechecks;
                let ok = match (self.page, &conn) {
                    (_, None) => false,
                    (Page::Select, Some(conn)) => {
                        !running(state, conn.id) && !matches!(recorded(conn), Some(Err(_)))
                    }
                    (Page::Rbac, Some(conn)) => self.rbac_blocked(conn).is_none(),
                    (Page::Prechecks, Some(conn)) => {
                        self.checks.is_some() && !self.findings(conn).iter().any(Finding::blocking)
                    }
                    _ => true,
                };
                let (previous, next, cancel) = nav(
                    ui,
                    index > 0,
                    ok,
                    if install { s.button_install } else { n.next },
                );
                if previous {
                    self.page = pages[index - 1];
                }
                if next && let Some(conn) = &conn {
                    if self.page == Page::Select {
                        // An interrupted run is resumed as it was started.
                        self.resume = matches!(recorded(conn), Some(Ok(_)));
                        if self.resume {
                            self.mode = ModeChoice::Restart;
                        }
                    }
                    if install {
                        self.after = Some(state.operations.iter().map(|o| o.id).max().unwrap_or(0));
                        outcome = Ok(Some(ActionRequest::InstallUpdates(Box::new(self.spec()))));
                        self.page = Page::Install;
                    } else {
                        let pages = self.pages(Some(conn));
                        let index = pages.iter().position(|p| *p == self.page).unwrap_or(0);
                        self.page = pages[(index + 1).min(pages.len() - 1)];
                        if self.page == Page::Prechecks {
                            again = true;
                        }
                    }
                }
                if cancel {
                    outcome = Err(());
                }
            });
        if again && let Some(conn) = &conn {
            self.ask(conn, backend, next_id);
        }
        if !open {
            return Err(());
        }
        outcome
    }
}

// ---- the dialogs together --------------------------------------------------------

/// The question before a rolling update is discarded.
pub struct DiscardQuestion {
    pub(crate) connection: ConnectionId,
    pub(crate) restore_ha: bool,
}

/// The server update dialogs of the window.
#[derive(Default)]
pub struct HostUpdatesUi {
    pub(crate) wizard: Option<Wizard>,
    pub(crate) discard: Option<DiscardQuestion>,
    next_id: u64,
}

impl HostUpdatesUi {
    /// Opens the wizard, with `connection` chosen.
    pub fn open(&mut self, connection: Option<ConnectionId>) {
        self.wizard = Some(Wizard::new(connection));
    }

    pub fn ask_discard(&mut self, connection: ConnectionId) {
        self.discard = Some(DiscardQuestion {
            connection,
            restore_ha: true,
        });
    }

    pub fn act(&mut self, action: ViewAction) {
        match action {
            ViewAction::Install(c) => self.open(Some(c)),
            ViewAction::Discard(c) => self.ask_discard(c),
        }
    }

    pub fn on_precheck(&mut self, id: u64, result: &PrecheckResult) -> bool {
        self.wizard.as_mut().is_some_and(|w| w.take(id, result))
    }

    /// Draws the open dialogs and runs what they ask.
    pub fn windows(
        &mut self,
        ctx: &Context,
        state: &AppState,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        if let Some(w) = self.wizard.as_mut() {
            match w.show(ctx, state, backend, &mut self.next_id) {
                Ok(Some(request)) => {
                    if let Some(conn) = w.connection.and_then(|c| state.connection(c)) {
                        // Asked in the wizard already.
                        ops.dispatch(conn, request, backend);
                    }
                }
                Ok(None) => {}
                Err(()) => self.wizard = None,
            }
        }
        if let Some(q) = self.discard.as_mut() {
            let s = host_updates_strings();
            let Some(conn) = state.connection(q.connection) else {
                self.discard = None;
                return;
            };
            let ha_off = matches!(recorded(conn), Some(Ok(plan)) if plan.ha.as_ref().is_some_and(|h| h.disabled));
            let mut answer = None;
            window(s.discard_title.to_owned())
                .id(egui::Id::unique("discard-rolling-update"))
                .max_width(460.0)
                .show(ctx, |ui| {
                    ui.label(fill(s.discard_text, &[("pool", &connection_name(conn))]));
                    if ha_off {
                        ui.add_space(6.0);
                        ui.checkbox(&mut q.restore_ha, s.discard_restore_ha);
                    }
                    ui.add_space(8.0);
                    dialog_buttons(ui, |row| {
                        if row.button(ButtonRole::Primary, s.discard_button).clicked() {
                            answer = Some(true);
                        }
                        let cancel = crate::net_strings::net_strings().cancel;
                        if row.button(ButtonRole::Cancel, cancel).clicked() {
                            answer = Some(false);
                        }
                    });
                });
            if let Some(yes) = answer {
                if yes {
                    let request = ActionRequest::DiscardRollingUpdate {
                        restore_ha: q.restore_ha && ha_off,
                    };
                    ops.dispatch(conn, request, backend);
                }
                self.discard = None;
            }
        }
    }
}
