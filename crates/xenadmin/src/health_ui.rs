//! The health checks in the window (this console's own; the checks are in
//! [`xen_core::health`]):
//!
//! * the **Health** tab of a pool and of a standalone server, and the
//!   **Health** page over every connected pool: what was found, by area or
//!   by object, each with its explanation and buttons for the actions of
//!   the console that help ([`fix_button`] takes them from the menus, so
//!   their names, conditions, questions and permissions are the same);
//! * the badge on the pool's icon in the tree;
//! * the report as Markdown;
//! * Options > Health.
//!
//! The findings of a connection are worked out again only when something
//! they depend on changed ([`HealthUi::frame`]). The servers' load is
//! measured only while a view is shown.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::collapsing_header::CollapsingState;
use egui::{Button, ComboBox, Context, DragValue, Grid, RichText, ScrollArea, Sense, Ui};
use xapi::{Ref, Sr, Vdi};
use xen_core::backup::{self, Jobs};
use xen_core::health::{self, Area, Check, Finding, FindingObject, Fix, HealthSettings, Severity};
use xen_core::health_run::{self, HealthHandle};
use xen_core::load::{LoadData, LoadWindow};
use xen_core::{
    ActionRequest, AppState, BackendHandle, Command, ConnectionId, ConnectionView, HostAction,
    model::ConnectionModel, storage::SrAction,
};

use crate::app::Selection;
use crate::controls::segmented;
use crate::file_dialog::{self, Filter};
use crate::health_strings::{area_name, check_text, count_text, health_strings, severity_name};
use crate::i18n::fill;
use crate::icons;
use crate::ops_ui::{Entry, OpsUi};
use crate::pool_ui::connection_name;
use crate::provision_ui::DialogRequest;
use crate::tabs::Tab;

/// How long a measurement still counts after its view closed.
const LOAD_TTL: Duration = Duration::from_secs(600);

/// A group shows this many findings until asked for more.
const GROUP_LIMIT: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Grouping {
    #[default]
    Area,
    Object,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Sorting {
    #[default]
    Severity,
    Name,
}

/// One connection's findings and what they were worked out from.
struct Cached {
    model: Arc<ConnectionModel>,
    settings: HealthSettings,
    load: Option<Arc<LoadData>>,
    jobs: Arc<Jobs>,
    minute: i64,
    at: Instant,
    cost: Duration,
    findings: Arc<Vec<Finding>>,
}

/// The disks a finding pointed at, marked on the SR's Storage tab.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkedDisks {
    pub connection: ConnectionId,
    pub sr: Ref<Sr>,
    pub disks: Vec<Ref<Vdi>>,
}

#[derive(Default)]
pub struct HealthUi {
    cache: HashMap<ConnectionId, Cached>,
    watches: HashMap<ConnectionId, HealthHandle>,
    /// The connections a view of this frame shows.
    shown: HashSet<ConnectionId>,
    load: HashMap<ConnectionId, (Arc<LoadData>, Instant)>,
    hidden: HashSet<Severity>,
    grouping: Grouping,
    sorting: Sorting,
    /// The groups shown whole.
    whole: HashSet<String>,
    /// The backup jobs, whose VMs need no snapshot schedule.
    pub jobs: Arc<Jobs>,
    pub marked: Option<MarkedDisks>,
    /// Where a button leads, taken by the app.
    pub go: Option<(Selection, Option<Tab>)>,
    pub open_alerts: bool,
    pub open_options: bool,
    pub errors: Vec<String>,
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// A finding with the connection it is from.
struct Item<'a> {
    conn: &'a ConnectionView,
    pool: &'a str,
    finding: &'a Finding,
}

impl HealthUi {
    /// Once per frame, before anything is drawn: brings the findings of
    /// every connection up to date.
    pub fn frame(&mut self, ctx: &Context, state: &AppState, backend: &BackendHandle) {
        let connected = |c: ConnectionId| {
            state
                .connection(c)
                .is_some_and(|c| c.status.is_connected() && c.model.pool().is_some())
        };
        self.cache.retain(|c, _| connected(*c));
        self.load.retain(|c, _| connected(*c));
        for (c, handle) in &self.watches {
            let data = handle.data();
            if data.rounds == 0 && data.objects.is_empty() {
                continue;
            }
            let known = self.load.get(c).is_some_and(|(d, _)| Arc::ptr_eq(d, &data));
            if !known && connected(*c) {
                self.load.insert(*c, (data, Instant::now()));
            }
        }
        self.load.retain(|_, (_, at)| at.elapsed() < LOAD_TTL);
        let now = unix_now();
        for conn in state.connections.iter().filter(|c| connected(c.id)) {
            let settings = &state.settings.health;
            let load = self.load.get(&conn.id).map(|(d, _)| d.clone());
            if let Some(old) = self.cache.get(&conn.id) {
                let same_load = match (&old.load, &load) {
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    (None, None) => true,
                    _ => false,
                };
                if same_load
                    && Arc::ptr_eq(&old.jobs, &self.jobs)
                    && old.settings == *settings
                    && old.minute == now / 60
                {
                    if Arc::ptr_eq(&old.model, &conn.model) {
                        continue;
                    }
                    // A busy pool changes many times a second: the checks
                    // take at most a twentieth of the time.
                    let wait = (old.cost * 20).saturating_sub(old.at.elapsed());
                    if !wait.is_zero() {
                        ctx.request_repaint_after(wait);
                        continue;
                    }
                }
            }
            let started = Instant::now();
            let findings = health::findings(health::Input {
                model: &conn.model,
                settings,
                now,
                load: load.as_deref(),
                backed_up: &backup::covered_vms(&self.jobs, &conn.server, &conn.model),
            });
            if settings.note_seen(&conn.model, now).is_some() {
                backend.send(Command::NoteHealthSeen {
                    connection: conn.id,
                });
            }
            self.cache.insert(
                conn.id,
                Cached {
                    model: conn.model.clone(),
                    settings: settings.clone(),
                    load,
                    jobs: self.jobs.clone(),
                    minute: now / 60,
                    at: started,
                    cost: started.elapsed(),
                    findings: Arc::new(findings),
                },
            );
        }
    }

    /// Once per frame, after everything is drawn: measures the connections
    /// that a view shows, and no others.
    pub fn end_frame(&mut self, backend: &BackendHandle) {
        let shown = std::mem::take(&mut self.shown);
        self.watches.retain(|c, _| shown.contains(c));
        for c in shown {
            self.watches.entry(c).or_insert_with(|| {
                let (handle, link) = health_run::pair(LoadWindow::QuarterHour);
                backend.send(Command::WatchLoad {
                    connection: c,
                    link,
                });
                handle
            });
        }
    }

    /// The findings of a connection (none until it is loaded).
    pub fn findings(&self, connection: ConnectionId) -> Arc<Vec<Finding>> {
        self.cache
            .get(&connection)
            .map(|c| c.findings.clone())
            .unwrap_or_default()
    }

    /// How many errors the pool's badge in the tree tells of.
    pub fn error_count(&self, connection: ConnectionId) -> usize {
        self.cache
            .get(&connection)
            .map_or(0, |c| health::counts(c.findings.iter())[0])
    }

    /// What the badge on the pool's icon says; `None`: no badge.
    pub fn badge(&self, connection: ConnectionId) -> Option<String> {
        let s = health_strings();
        match self.error_count(connection) {
            0 => None,
            1 => Some(s.badge_hint_one.to_owned()),
            n => Some(fill(s.badge_hint, &[("count", &n.to_string())])),
        }
    }

    /// The home page's button to the Health page.
    pub fn home_label(&self) -> String {
        let [errors, warnings, _] = self.totals();
        fill(
            health_strings().home_button,
            &[
                ("errors", &count_text(Severity::Error, errors)),
                ("warnings", &count_text(Severity::Warning, warnings)),
            ],
        )
    }

    /// Findings of each severity over all connections.
    pub fn totals(&self) -> [usize; 3] {
        self.cache.values().fold([0; 3], |mut sum, c| {
            for (s, n) in sum.iter_mut().zip(health::counts(c.findings.iter())) {
                *s += n;
            }
            sum
        })
    }

    /// The Health tab of `conn`'s pool or server.
    pub fn tab(
        &mut self,
        ui: &mut Ui,
        state: &AppState,
        conn: &ConnectionView,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        self.view(ui, state, &[conn], false, ops, backend);
    }

    /// The Health page: every connected pool.
    pub fn page(
        &mut self,
        ui: &mut Ui,
        state: &AppState,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        ui.heading(health_strings().page_title);
        ui.add_space(6.0);
        let conns: Vec<&ConnectionView> = state
            .connections
            .iter()
            .map(|c| &**c)
            .filter(|c| c.status.is_connected() && c.model.pool().is_some())
            .collect();
        if conns.is_empty() {
            ui.label(RichText::new(health_strings().page_none).weak());
            return;
        }
        self.view(ui, state, &conns, true, ops, backend);
    }

    fn view(
        &mut self,
        ui: &mut Ui,
        state: &AppState,
        conns: &[&ConnectionView],
        page: bool,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        self.shown.extend(conns.iter().map(|c| c.id));
        let pools: Vec<(&ConnectionView, String, Arc<Vec<Finding>>)> = conns
            .iter()
            .map(|c| (*c, connection_name(c), self.findings(c.id)))
            .collect();
        self.header(ui, &pools);
        ui.add_space(4.0);
        ui.separator();
        ScrollArea::vertical()
            .id_salt("health-scroll")
            .auto_shrink(false)
            .show(ui, |ui| {
                self.load_note(ui, conns);
                if page {
                    self.summary(ui, &pools);
                    ui.add_space(8.0);
                }
                let mut items: Vec<Item<'_>> = pools
                    .iter()
                    .flat_map(|(conn, pool, found)| {
                        found.iter().map(|finding| Item {
                            conn,
                            pool,
                            finding,
                        })
                    })
                    .collect();
                // One pool's come sorted; those of several are mixed here.
                items
                    .sort_by_key(|i| (i.finding.severity, i.finding.check.area(), i.finding.check));
                let (ignored, items): (Vec<_>, Vec<_>) =
                    items.into_iter().partition(|i| i.finding.ignored);
                self.groups(ui, state, items, page, ops, backend);
                self.ignored(ui, state, &ignored, page, backend);
            });
    }

    fn header(&mut self, ui: &mut Ui, pools: &[(&ConnectionView, String, Arc<Vec<Finding>>)]) {
        let s = health_strings();
        let counts = health::counts(pools.iter().flat_map(|(_, _, f)| f.iter()));
        ui.horizontal_wrapped(|ui| {
            for severity in Severity::ALL {
                let count = counts[severity as usize];
                icons::severity(ui, severity);
                let mut on = !self.hidden.contains(&severity);
                if ui
                    .toggle_value(&mut on, count_text(severity, count))
                    .clicked()
                {
                    if on {
                        self.hidden.remove(&severity);
                    } else {
                        self.hidden.insert(severity);
                    }
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            // Its own ids: the object's tabs above are segments too.
            ui.push_id("health-grouping", |ui| {
                segmented(
                    ui,
                    &mut self.grouping,
                    [
                        (Grouping::Area, s.group_area),
                        (Grouping::Object, s.group_object),
                    ],
                );
            });
            let label = ui.label(s.sort_label);
            let text = |sorting| match sorting {
                Sorting::Severity => s.sort_severity,
                Sorting::Name => s.sort_name,
            };
            ComboBox::from_id_salt("health-sort")
                .selected_text(text(self.sorting))
                .show_ui(ui, |ui| {
                    for sorting in [Sorting::Severity, Sorting::Name] {
                        ui.selectable_value(&mut self.sorting, sorting, text(sorting));
                    }
                })
                .response
                .labelled_by(label.id);
            if ui.button(s.refresh).clicked() {
                for (conn, ..) in pools {
                    if let Some(watch) = self.watches.get(&conn.id) {
                        watch.refresh();
                    }
                }
            }
            if ui.button(s.copy_report).clicked() {
                ui.ctx().copy_text(report(pools));
            }
            if ui.button(s.save_report).clicked() {
                self.save_report(&report(pools));
            }
            if ui.button(s.options).clicked() {
                self.open_options = true;
            }
        });
    }

    fn save_report(&mut self, text: &str) {
        let s = health_strings();
        let filter = Filter {
            name: s.filter_markdown,
            extensions: &["md"],
        };
        if let Some(path) = file_dialog::save_as("health.md", vec![filter])
            && let Err(e) = xen_core::inventory::write_file(&path, text.as_bytes())
        {
            self.errors
                .push(fill(s.save_failed, &[("error", &e.to_string())]));
        }
    }

    /// What is not known (yet) about the servers' load.
    fn load_note(&self, ui: &mut Ui, conns: &[&ConnectionView]) {
        let s = health_strings();
        let measuring = conns.iter().any(|c| {
            let first = self.watches.get(&c.id).is_none_or(|w| w.data().rounds == 0);
            first && self.load.get(&c.id).is_none_or(|(d, _)| d.rounds == 0)
        });
        if measuring {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(s.measuring).weak());
            });
        }
        let failed: Vec<String> = conns
            .iter()
            .filter_map(|c| Some((c, &self.load.get(&c.id)?.0)))
            .flat_map(|(c, load)| {
                load.failed
                    .iter()
                    .filter_map(|h| c.model.hosts.get(h).map(|h| h.name_label.clone()))
            })
            .collect();
        if !failed.is_empty() {
            ui.label(
                RichText::new(fill(s.not_measured, &[("hosts", &failed.join(", "))]))
                    .color(ui.visuals().warn_fg_color),
            );
        }
    }

    /// The page's table: a row per pool.
    fn summary(&mut self, ui: &mut Ui, pools: &[(&ConnectionView, String, Arc<Vec<Finding>>)]) {
        let s = health_strings();
        ui.add_space(4.0);
        Grid::new("health-summary")
            .num_columns(4)
            .striped(true)
            .spacing([24.0, 6.0])
            .show(ui, |ui| {
                ui.strong(s.col_pool);
                for severity in Severity::ALL {
                    ui.strong(severity_name(severity));
                }
                ui.end_row();
                for (conn, name, found) in pools {
                    if ui.link(name).clicked()
                        && let Some((pool, _)) = conn.model.pool()
                    {
                        self.go = Some((pool_selection(conn, pool), Some(Tab::Health)));
                    }
                    for n in health::counts(found.iter()) {
                        let text = RichText::new(n.to_string());
                        ui.label(if n == 0 { text.weak() } else { text });
                    }
                    ui.end_row();
                }
            });
    }

    fn groups(
        &mut self,
        ui: &mut Ui,
        state: &AppState,
        items: Vec<Item<'_>>,
        page: bool,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        let s = health_strings();
        let any = !items.is_empty();
        let items: Vec<Item<'_>> = items
            .into_iter()
            .filter(|i| !self.hidden.contains(&i.finding.severity))
            .collect();
        if items.is_empty() {
            ui.add_space(8.0);
            ui.label(if any { s.all_filtered } else { s.all_good });
            return;
        }
        // (key, title, whether the object's name is in the title)
        let mut groups: Vec<(String, String, Vec<Item<'_>>)> = Vec::new();
        match self.grouping {
            Grouping::Area => {
                let mut rest = items;
                for area in Area::ALL {
                    let (group, others): (Vec<_>, Vec<_>) = rest
                        .into_iter()
                        .partition(|i| i.finding.check.area() == area);
                    rest = others;
                    if !group.is_empty() {
                        groups.push((area.id().to_owned(), area_name(area).to_owned(), group));
                    }
                }
            }
            Grouping::Object => {
                let mut index: HashMap<String, usize> = HashMap::new();
                for item in items {
                    let f = item.finding;
                    let key = format!("{}:{}", f.object.class(), f.uuid);
                    let at = *index.entry(key.clone()).or_insert_with(|| {
                        let mut title = f.name.clone();
                        if page && !matches!(f.object, FindingObject::Pool(_)) {
                            title = format!("{title} ({})", item.pool);
                        }
                        groups.push((key, title, Vec::new()));
                        groups.len() - 1
                    });
                    groups[at].2.push(item);
                }
                if self.sorting == Sorting::Name {
                    groups.sort_by(|a, b| xen_core::objects::natural_cmp(&a.1, &b.1));
                }
            }
        }
        for (key, title, mut group) in groups {
            if self.sorting == Sorting::Name {
                group.sort_by(|a, b| {
                    xen_core::objects::natural_cmp(&a.finding.name, &b.finding.name)
                });
            }
            ui.add_space(8.0);
            ui.label(RichText::new(title).strong());
            ui.add_space(2.0);
            let limit = if self.whole.contains(&key) {
                usize::MAX
            } else {
                GROUP_LIMIT
            };
            let more = group.len().saturating_sub(limit);
            let show_pool = page && self.grouping == Grouping::Area;
            for item in group.iter().take(limit) {
                self.finding(ui, state, item, show_pool, ops, backend);
            }
            if more > 0
                && ui
                    .button(fill(s.show_more, &[("count", &more.to_string())]))
                    .clicked()
            {
                self.whole.insert(key);
            }
        }
    }

    /// One finding: its statement, and opened its explanation and buttons.
    fn finding(
        &mut self,
        ui: &mut Ui,
        state: &AppState,
        item: &Item<'_>,
        show_pool: bool,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        let s = health_strings();
        let (conn, f) = (item.conn, item.finding);
        let id = ui.make_persistent_id((
            "finding",
            conn.id,
            f.check.id(),
            f.uuid.as_str(),
            f.statement.key,
        ));
        let body = CollapsingState::load_with_default_open(ui.ctx(), id, false);
        let mut toggle = false;
        body.show_header(ui, |ui| {
            icons::severity(ui, f.severity);
            ui.vertical(|ui| {
                let text = f.statement.render(&check_text);
                let label = ui.add(egui::Label::new(text).wrap().sense(Sense::click()));
                toggle = label.clicked();
                if show_pool && !matches!(f.object, FindingObject::Pool(_)) {
                    ui.label(RichText::new(item.pool).weak().small());
                }
            });
        })
        .body(|ui| {
            ui.label(f.why(&check_text));
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                for fix in &f.fixes {
                    self.fix(ui, state, conn, fix, ops, backend);
                }
                if ui.button(s.ignore).on_hover_text(s.ignore_hint).clicked() {
                    backend.send(ignore(f, true));
                }
            });
            ui.add_space(4.0);
        });
        if toggle {
            let mut body = CollapsingState::load_with_default_open(ui.ctx(), id, false);
            body.toggle(ui);
            body.store(ui.ctx());
        }
    }

    fn fix(
        &mut self,
        ui: &mut Ui,
        state: &AppState,
        conn: &ConnectionView,
        fix: &Fix,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        let Some(button) = fix_button(state, conn, fix) else {
            return;
        };
        let mut response = ui.add_enabled(button.enabled, Button::new(button.label));
        if let Some(hint) = button.hint {
            response = response.on_disabled_hover_text(hint);
        }
        if !response.clicked() {
            return;
        }
        match button.does {
            Does::Dialog(dialog) => ops.dialog_requests.push((conn.id, dialog)),
            Does::Request(request) => ops.request(conn, request, backend),
            Does::Show(selection, tab) => {
                if let Fix::ShowDisks { sr, disks } = fix {
                    self.marked = Some(MarkedDisks {
                        connection: conn.id,
                        sr: sr.clone(),
                        disks: disks.clone(),
                    });
                }
                self.go = Some((selection, Some(tab)));
            }
            Does::Alerts => self.open_alerts = true,
        }
    }

    /// The ignored findings: those of the shown pools that are still there,
    /// and on the page also those that are not (a pool not connected, or a
    /// problem that went away).
    fn ignored(
        &self,
        ui: &mut Ui,
        state: &AppState,
        found: &[Item<'_>],
        page: bool,
        backend: &BackendHandle,
    ) {
        let s = health_strings();
        // (check, uuid) → what to say
        let mut rows: Vec<(Check, String, String)> = Vec::new();
        for i in found {
            rows.push((
                i.finding.check,
                i.finding.uuid.clone(),
                i.finding.statement.render(&check_text),
            ));
        }
        if page {
            for i in &state.settings.health.ignored {
                // One of a newer version of the console.
                let Some(check) = Check::from_id(&i.check) else {
                    continue;
                };
                if rows.iter().any(|(c, u, _)| *c == check && *u == i.uuid) {
                    continue;
                }
                let title = check_text(check.title_key());
                rows.push((check, i.uuid.clone(), format!("{title}: {}", i.name)));
            }
        }
        if rows.is_empty() {
            return;
        }
        ui.add_space(12.0);
        let title = fill(s.ignored, &[("count", &rows.len().to_string())]);
        egui::CollapsingHeader::new(title)
            .id_salt("health-ignored")
            .show(ui, |ui| {
                for (check, uuid, text) in rows {
                    ui.horizontal(|ui| {
                        if ui.button(s.restore).clicked() {
                            backend.send(Command::IgnoreFinding {
                                check,
                                uuid: uuid.clone(),
                                name: String::new(),
                                ignore: false,
                            });
                        }
                        ui.add(egui::Label::new(RichText::new(text).weak()).wrap());
                    });
                }
            });
    }
}

fn ignore(f: &Finding, ignore: bool) -> Command {
    Command::IgnoreFinding {
        check: f.check,
        uuid: f.uuid.clone(),
        name: f.name.clone(),
        ignore,
    }
}

/// The pool, or the server when it is alone, as the tree lists it.
fn pool_selection(conn: &ConnectionView, pool: &Ref<xapi::Pool>) -> Selection {
    match xen_core::pool::visible_pool(&conn.model) {
        Some(_) => Selection::Pool(conn.id, pool.clone()),
        None => conn
            .model
            .pool()
            .map(|(_, p)| Selection::Host(conn.id, p.master.clone()))
            .unwrap_or(Selection::Pool(conn.id, pool.clone())),
    }
}

// ---- the fixes ------------------------------------------------------------------

/// What a fix button does.
#[derive(Debug, Clone, PartialEq)]
enum Does {
    Dialog(DialogRequest),
    Request(ActionRequest),
    Show(Selection, Tab),
    Alerts,
}

#[derive(Debug, Clone, PartialEq)]
struct FixButton {
    label: String,
    enabled: bool,
    hint: Option<String>,
    does: Does,
}

/// The menu item that does `wanted`, wherever it is in `entries`.
fn menu_item(entries: Vec<Entry>, wanted: &Does) -> Option<FixButton> {
    entries.into_iter().find_map(|entry| match entry {
        Entry::Item {
            label,
            enabled,
            request,
        } if *wanted == Does::Request(request.clone()) => Some(FixButton {
            label: label.to_owned(),
            enabled,
            hint: None,
            does: Does::Request(request),
        }),
        Entry::Dialog {
            label,
            enabled,
            dialog,
        } if *wanted == Does::Dialog(dialog.clone()) => Some(FixButton {
            label: label.to_owned(),
            enabled,
            hint: None,
            does: Does::Dialog(dialog),
        }),
        Entry::Named {
            label,
            enabled,
            hint,
            dialog,
        } if *wanted == Does::Dialog(dialog.clone()) => Some(FixButton {
            label,
            enabled,
            hint,
            does: Does::Dialog(dialog),
        }),
        Entry::Submenu { entries, .. } => menu_item(entries, wanted),
        _ => None,
    })
}

/// The button of a finding's fix; `None` when its object is gone.
fn fix_button(state: &AppState, conn: &ConnectionView, fix: &Fix) -> Option<FixButton> {
    let s = health_strings();
    let m = &conn.model;
    let pool = |dialog| {
        menu_item(
            crate::pool_ui::pool_entries(state, conn),
            &Does::Dialog(dialog),
        )
    };
    let host = |h: &Ref<xapi::Host>, does: Does| {
        let record = m.hosts.get(h)?;
        let mut entries = crate::ops_ui::host_entries(conn, h, record);
        entries.extend(crate::pool_ui::host_entries(state, conn, h, record));
        menu_item(entries, &does)
    };
    let sr = |r: &Ref<Sr>, does: Does| {
        let record = m.srs.get(r)?;
        menu_item(crate::storage_ui::sr_entries(conn, r, record), &does)
    };
    let show = |label: &str, selection, tab| {
        Some(FixButton {
            label: label.to_owned(),
            enabled: true,
            hint: None,
            does: Does::Show(selection, tab),
        })
    };
    match fix {
        Fix::BalanceLoad => pool(DialogRequest::BalanceLoad),
        Fix::InstallUpdates => pool(DialogRequest::InstallUpdates),
        Fix::ConfigureHa => pool(DialogRequest::ConfigureHa),
        Fix::SnapshotSchedules => pool(DialogRequest::ManagePolicies),
        Fix::Dom0Memory(h) => host(h, Does::Dialog(DialogRequest::Dom0Memory(h.clone()))),
        Fix::InstallCertificate(h) => host(
            h,
            Does::Dialog(DialogRequest::InstallCertificate(h.clone())),
        ),
        Fix::ExitMaintenance(h) => host(
            h,
            Does::Request(ActionRequest::Host {
                host: h.clone(),
                action: HostAction::ExitMaintenance,
            }),
        ),
        Fix::RepairSr(r) => sr(r, Does::Dialog(DialogRequest::RepairSr(r.clone()))),
        Fix::TrimSr(r) | Fix::SetDefaultSr(r) => sr(
            r,
            Does::Request(ActionRequest::Sr {
                sr: r.clone(),
                action: match fix {
                    Fix::TrimSr(_) => SrAction::Trim,
                    _ => SrAction::SetDefault,
                },
            }),
        ),
        Fix::OpenSrStorage(r) => show(
            s.fix_storage,
            Selection::Sr(conn.id, r.clone()),
            Tab::SrStorage,
        ),
        Fix::ShowDisks { sr, .. } => show(
            s.fix_show_disks,
            Selection::Sr(conn.id, sr.clone()),
            Tab::SrStorage,
        ),
        Fix::OpenNics(h) => show(s.fix_nics, Selection::Host(conn.id, h.clone()), Tab::Nics),
        Fix::OpenSnapshots(vm) => show(
            s.fix_snapshots,
            Selection::Vm(conn.id, vm.clone()),
            Tab::Snapshots,
        ),
        Fix::InstallTools(r) => {
            let vm = m.vms.get(r)?;
            menu_item(
                crate::provision_ui::vm_entries(conn, r, vm),
                &Does::Dialog(DialogRequest::InstallTools(r.clone())),
            )
        }
        Fix::EjectCd { vm, vbd } => {
            let record = m.vms.get(vm)?;
            let drive = m.vbds.get(vbd)?;
            Some(FixButton {
                label: s.fix_eject.to_owned(),
                enabled: conn.status.is_connected()
                    && !conn.busy_vms.contains(vm)
                    && xen_core::provisioning::can_change_cd(record, drive),
                hint: None,
                does: Does::Request(ActionRequest::ChangeCd {
                    vm: vm.clone(),
                    vbd: vbd.clone(),
                    iso: None,
                }),
            })
        }
        Fix::MoveDisk(vdi) => {
            let record = m.vdis.get(vdi)?;
            Some(FixButton {
                label: s.fix_move_disk.to_owned(),
                enabled: conn.status.is_connected()
                    && !record.is_a_snapshot
                    && !xen_core::provisioning::move_targets(m, record).is_empty(),
                hint: None,
                does: Does::Dialog(DialogRequest::MoveDisk(vdi.clone())),
            })
        }
        Fix::OpenAlerts => Some(FixButton {
            label: s.fix_alerts.to_owned(),
            enabled: true,
            hint: None,
            does: Does::Alerts,
        }),
    }
}

// ---- the report -------------------------------------------------------------------

fn report(pools: &[(&ConnectionView, String, Arc<Vec<Finding>>)]) -> String {
    let s = health_strings();
    let pools: Vec<health::ReportPool<'_>> = pools
        .iter()
        .map(|(_, name, findings)| health::ReportPool {
            name: name.clone(),
            findings,
        })
        .collect();
    let words = health::ReportWords {
        title: s.report_title,
        made: fill(
            s.report_made,
            &[
                ("date", &xen_core::format::datetime_utc(unix_now(), false)),
                ("product", crate::branding::PRODUCT_NAME),
            ],
        ),
        severities: Severity::ALL.map(severity_name),
        areas: Area::ALL.map(area_name),
        nothing: s.all_good,
    };
    health::report(&pools, &words, &check_text)
}

// ---- Options > Health ---------------------------------------------------------------

/// The Health page of the Options window: edits `settings`.
pub fn options(ui: &mut Ui, settings: &mut HealthSettings) {
    let s = health_strings();
    ui.label(s.options_blurb);
    ui.add_space(6.0);
    ScrollArea::vertical()
        .id_salt("health-options")
        .max_height(380.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for area in Area::ALL {
                ui.add_space(4.0);
                ui.label(RichText::new(area_name(area)).strong());
                for check in Check::ALL.iter().copied().filter(|c| c.area() == area) {
                    let mut on = settings.is_on(check);
                    if ui
                        .checkbox(&mut on, check_text(check.title_key()))
                        .changed()
                    {
                        settings.set_on(check, on);
                    }
                    ui.add_enabled_ui(on, |ui| thresholds(ui, settings, check));
                }
            }
            ui.add_space(8.0);
            ui.label(RichText::new(s.options_balance).strong());
            let b = &mut settings.balance;
            number(ui, s.opt_cpu, &mut b.cpu_percent, 10..=100, s.unit_percent);
            number(
                ui,
                s.opt_memory,
                &mut b.memory_percent,
                10..=100,
                s.unit_percent,
            );
            number(ui, s.opt_margin, &mut b.margin, 5..=100, s.unit_points);
            number(ui, s.opt_moves, &mut b.max_moves, 1..=50, s.unit_moves);
        });
    ui.add_space(6.0);
    if ui.button(s.options_reset).clicked() {
        *settings = HealthSettings {
            ignored: std::mem::take(&mut settings.ignored),
            seen: std::mem::take(&mut settings.seen),
            ..HealthSettings::default()
        };
    }
}

fn number(
    ui: &mut Ui,
    label: &str,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    unit: &str,
) {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        let label = ui.label(label);
        ui.add(DragValue::new(value).range(range).suffix(unit))
            .labelled_by(label.id);
    });
}

fn thresholds(ui: &mut Ui, h: &mut HealthSettings, check: Check) {
    let s = health_strings();
    let days = 0..=3650;
    match check {
        Check::HostCpu => number(
            ui,
            s.opt_host_cpu,
            &mut h.cpu_percent,
            1..=100,
            s.unit_percent,
        ),
        Check::HostMemory => number(
            ui,
            s.opt_host_memory,
            &mut h.memory_free_percent,
            1..=99,
            s.unit_percent,
        ),
        Check::Dom0Memory => number(
            ui,
            s.opt_dom0_memory,
            &mut h.dom0_free_percent,
            1..=99,
            s.unit_percent,
        ),
        Check::HostDisabled => number(
            ui,
            s.opt_host_disabled,
            &mut h.disabled_days,
            days,
            s.unit_days,
        ),
        Check::HostClock => number(
            ui,
            s.opt_host_clock,
            &mut h.clock_seconds,
            1..=3600,
            s.unit_seconds,
        ),
        Check::HostCertificate => number(
            ui,
            s.opt_host_certificate,
            &mut h.certificate_days,
            days,
            s.unit_days,
        ),
        Check::SrUsage => {
            number(
                ui,
                s.opt_sr_warning,
                &mut h.sr_warning_percent,
                1..=100,
                s.unit_percent,
            );
            number(
                ui,
                s.opt_sr_error,
                &mut h.sr_error_percent,
                1..=100,
                s.unit_percent,
            );
        }
        Check::SrOvercommit => number(
            ui,
            s.opt_sr_overcommit,
            &mut h.sr_overcommit_percent,
            100..=10_000,
            s.unit_size_percent,
        ),
        Check::OrphanDisks => number(ui, s.opt_orphans, &mut h.orphan_days, days, s.unit_days),
        Check::OldSnapshots => {
            number(ui, s.opt_snapshots, &mut h.snapshot_days, days, s.unit_days);
        }
        Check::HaltedVm => number(ui, s.opt_halted, &mut h.halted_days, days, s.unit_days),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_items_are_found_in_submenus() {
        let wanted = Does::Dialog(DialogRequest::ConfigureHa);
        let entries = vec![
            Entry::Separator,
            Entry::Submenu {
                label: "HA".into(),
                enabled: true,
                entries: vec![Entry::Named {
                    label: "Configure".into(),
                    enabled: false,
                    hint: Some("why".into()),
                    dialog: DialogRequest::ConfigureHa,
                }],
            },
        ];
        let found = menu_item(entries, &wanted).unwrap();
        assert_eq!((found.label.as_str(), found.enabled), ("Configure", false));
        assert_eq!(found.hint.as_deref(), Some("why"));
        assert_eq!(menu_item(vec![Entry::Separator], &wanted), None);
    }
}
