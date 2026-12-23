//! Pool > Balance Load...: the load balancing advisor's dialog
//! ([`xen_core::balance`]).
//!
//! It measures the pool over the chosen window, shows each server's CPU and
//! memory now and after the ticked moves, and lists the recommended moves,
//! which the server has been asked about. Apply migrates them, after one
//! question that names them. The proposal does not change by itself while
//! the dialog is open.

use std::collections::HashSet;
use std::sync::Arc;

use egui::{Context, CornerRadius, Grid, Rect, RichText, ScrollArea, Sense, StrokeKind, Ui, vec2};
use xapi::{Host, Ref, Vm};
use xen_core::balance::{
    BalanceSettings, Excluded, HostLoad, Move, NotReady, Plan, Snapshot, Verdict, Why,
};
use xen_core::balance_run::BalanceInput;
use xen_core::health_run::{self, HealthHandle};
use xen_core::load::LoadWindow;
use xen_core::{
    ActionRequest, AppState, BackendHandle, Command, ConnectionId, ConnectionView, OperationId,
    OperationKind, Precheck, PrecheckResult,
};

use crate::controls::{ButtonRole, dialog_buttons, segmented};
use crate::health_strings::health_strings;
use crate::i18n::{self, fill, strings};
use crate::ops_ui::{Confirmation, Entry, OpsUi};
use crate::pool_ui::connection_name;
use crate::provision_ui::DialogRequest;
use crate::theme::{self, Tone};
use crate::window_frame::dialog_window;

const ID_BASE: u64 = 1 << 58;

/// "Balance Load..." of the Pool menu.
pub fn menu_entry(conn: &ConnectionView) -> Entry {
    Entry::Dialog {
        label: health_strings().balance_menu,
        enabled: conn.status.is_connected() && xen_core::balance::available(&conn.model),
        dialog: DialogRequest::BalanceLoad,
    }
}

/// The question before the moves of `request`.
pub fn confirmation(conn: &ConnectionView, moves: &[(Ref<Vm>, Ref<Host>)]) -> Confirmation {
    let s = health_strings();
    let m = &conn.model;
    let host = |r: &Ref<Host>| {
        m.hosts
            .get(r)
            .map(|h| h.name_label.clone())
            .unwrap_or_default()
    };
    let lines: Vec<String> = moves
        .iter()
        .filter_map(|(vm, to)| Some((m.vms.get(vm)?, to)))
        .map(|(vm, to)| {
            fill(
                s.balance_move,
                &[
                    ("vm", &vm.name_label),
                    ("from", &host(&vm.resident_on)),
                    ("to", &host(to)),
                ],
            )
        })
        .collect();
    Confirmation {
        title: s.balance_confirm_title,
        text: fill(s.balance_confirm, &[("moves", &lines.join("\n"))]),
        yes: s.balance_confirm_yes,
        no_default: false,
    }
}

enum Proposal {
    /// Waiting for the figures.
    Measuring,
    /// The moves are being checked with the server.
    Checking(Box<Snapshot>, u64),
    NotReady(NotReady),
    Failed(Box<Snapshot>, Arc<xapi::Error>),
    Ready(Box<Snapshot>, Plan),
}

struct Dialog {
    connection: ConnectionId,
    watch: HealthHandle,
    window: LoadWindow,
    settings: BalanceSettings,
    /// The figures of rounds up to this one are too old.
    after_round: u64,
    proposal: Proposal,
    unticked: HashSet<Ref<Vm>>,
    /// Apply was pressed when this was the newest operation.
    applied: Option<OperationId>,
}

#[derive(Default)]
pub struct BalanceUi {
    dialog: Option<Dialog>,
    next_id: u64,
}

impl BalanceUi {
    pub fn open(&mut self, state: &AppState, conn: &ConnectionView, backend: &BackendHandle) {
        let window = xen_core::balance::DEFAULT_WINDOW;
        let (watch, link) = health_run::pair(window);
        backend.send(Command::WatchLoad {
            connection: conn.id,
            link,
        });
        self.dialog = Some(Dialog {
            connection: conn.id,
            watch,
            window,
            settings: state.settings.health.balance,
            after_round: 0,
            proposal: Proposal::Measuring,
            unticked: HashSet::new(),
            applied: None,
        });
    }

    /// How many moves the shown proposal has.
    #[cfg(test)]
    pub fn proposed(&self) -> Option<usize> {
        match &self.dialog.as_ref()?.proposal {
            Proposal::Ready(_, plan) => Some(plan.moves.len()),
            _ => None,
        }
    }

    /// The server's answer about the proposed moves.
    pub fn on_precheck(&mut self, id: u64, result: &PrecheckResult) -> bool {
        let PrecheckResult::Balance(answer) = result else {
            return false;
        };
        if let Some(d) = &mut self.dialog
            && matches!(d.proposal, Proposal::Checking(_, asked) if asked == id)
            && let Proposal::Checking(snapshot, _) =
                std::mem::replace(&mut d.proposal, Proposal::Measuring)
        {
            d.unticked.clear();
            d.proposal = match answer {
                Ok(plan) => Proposal::Ready(snapshot, plan.clone()),
                Err(e) => Proposal::Failed(snapshot, e.clone()),
            };
        }
        true
    }

    pub fn windows(
        &mut self,
        ctx: &Context,
        state: &AppState,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) {
        let Some(d) = &mut self.dialog else {
            return;
        };
        let conn = state
            .connection(d.connection)
            .filter(|c| c.status.is_connected());
        let Some(conn) = conn else {
            self.dialog = None;
            return;
        };
        // Its moves are in the Events panel from here on.
        if d.applied.is_some_and(|newest| {
            state.operations.iter().any(|o| {
                o.id > newest
                    && o.connection == Some(d.connection)
                    && matches!(o.kind, OperationKind::Balance { .. })
            })
        }) {
            self.dialog = None;
            return;
        }
        if matches!(d.proposal, Proposal::Measuring) {
            let data = d.watch.data();
            if data.rounds > d.after_round && data.window == d.window {
                d.proposal = match Snapshot::new(&conn.model, &data) {
                    Ok(snapshot) => {
                        self.next_id += 1;
                        let id = ID_BASE + self.next_id;
                        backend.send(Command::Precheck {
                            connection: conn.id,
                            id,
                            check: Precheck::Balance {
                                input: Box::new(BalanceInput {
                                    snapshot: snapshot.clone(),
                                    settings: d.settings,
                                }),
                            },
                        });
                        Proposal::Checking(Box::new(snapshot), id)
                    }
                    Err(e) => Proposal::NotReady(e),
                };
            }
        }
        if d.show(ctx, state, conn, ops, backend) {
            self.dialog = None;
        }
    }
}

impl Dialog {
    fn measure_again(&mut self) {
        self.after_round = self.watch.data().rounds;
        self.proposal = Proposal::Measuring;
        self.watch.refresh();
    }

    fn ticked<'a>(&'a self, plan: &'a Plan) -> impl Iterator<Item = &'a Move> {
        plan.moves.iter().filter(|m| !self.unticked.contains(&m.vm))
    }

    /// Draws the dialog; `true` when it is to close.
    fn show(
        &mut self,
        ctx: &Context,
        state: &AppState,
        conn: &ConnectionView,
        ops: &mut OpsUi,
        backend: &BackendHandle,
    ) -> bool {
        let s = health_strings();
        let mut open = true;
        let mut close = false;
        dialog_window(fill(s.balance_title, &[("pool", &connection_name(conn))]))
            .id(egui::Id::unique("balance-load"))
            .open(&mut open)
            .collapsible(false)
            .fixed_size([680.0, 500.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(s.balance_blurb);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(s.balance_window);
                    let mut window = self.window;
                    let text = |w| match w {
                        LoadWindow::QuarterHour => s.window_quarter,
                        LoadWindow::Hour => s.window_hour,
                        LoadWindow::Day => s.window_day,
                    };
                    if segmented(ui, &mut window, LoadWindow::ALL.map(|w| (w, text(w)))) {
                        self.window = window;
                        self.after_round = self.watch.data().rounds;
                        self.proposal = Proposal::Measuring;
                        self.watch.set_window(window);
                    }
                    if ui.button(s.balance_refresh).clicked() {
                        self.measure_again();
                    }
                });
                ui.add_space(8.0);
                ScrollArea::vertical()
                    .id_salt("balance-scroll")
                    .max_height(350.0)
                    .min_scrolled_height(350.0)
                    .auto_shrink(false)
                    .show(ui, |ui| self.contents(ui, conn));
                let moves: Vec<(Ref<Vm>, Ref<Host>)> = match &self.proposal {
                    Proposal::Ready(_, plan) => self
                        .ticked(plan)
                        .map(|m| (m.vm.clone(), m.to.clone()))
                        .collect(),
                    _ => Vec::new(),
                };
                dialog_buttons(ui, |row| {
                    if row
                        .add_enabled(
                            ButtonRole::Primary,
                            !moves.is_empty(),
                            egui::Button::new(s.balance_apply),
                        )
                        .clicked()
                    {
                        self.applied =
                            Some(state.operations.iter().map(|o| o.id).max().unwrap_or(0));
                        ops.request(conn, ActionRequest::Balance { moves }, backend);
                    }
                    if row.button(ButtonRole::Cancel, strings().cancel).clicked() {
                        close = true;
                    }
                });
            });
        close || !open
    }

    fn contents(&mut self, ui: &mut Ui, conn: &ConnectionView) {
        let s = health_strings();
        let wait = |ui: &mut Ui, text: &str| {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(text);
            });
        };
        match &self.proposal {
            Proposal::Measuring => wait(ui, s.balance_measuring),
            Proposal::NotReady(NotReady::OneHost) => {
                ui.label(s.balance_one_host);
            }
            Proposal::NotReady(NotReady::NoFigures) => {
                ui.label(s.balance_no_figures);
            }
            Proposal::Checking(snapshot, _) => {
                self.hosts(ui, snapshot, None);
                ui.add_space(10.0);
                wait(ui, s.balance_checking);
            }
            Proposal::Failed(snapshot, error) => {
                self.hosts(ui, snapshot, None);
                ui.add_space(10.0);
                let error = i18n::describe_xapi_error_in(Some(conn), error);
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    fill(s.balance_failed, &[("error", &error)]),
                );
            }
            Proposal::Ready(snapshot, plan) => {
                let after = (!plan.moves.is_empty())
                    .then(|| snapshot.after(self.ticked(plan).map(|m| (&m.vm, &m.to))));
                self.hosts(ui, snapshot, after.as_deref());
                ui.add_space(10.0);
                let mut toggled = None;
                ui.label(match plan.verdict {
                    Verdict::Balanced => s.balance_balanced,
                    Verdict::Solved => s.balance_solved,
                    Verdict::Improved => s.balance_improved,
                    Verdict::Stuck => s.balance_stuck,
                });
                if !plan.moves.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new(s.balance_moves).strong());
                }
                for m in &plan.moves {
                    let mut on = !self.unticked.contains(&m.vm);
                    if ui.checkbox(&mut on, move_title(m)).changed() {
                        toggled = Some((m.vm.clone(), on));
                    }
                    ui.indent(("balance-move", m.vm.as_str()), |ui| {
                        ui.label(RichText::new(why(m)).weak());
                        ui.label(RichText::new(effect(m)).weak());
                    });
                    ui.add_space(4.0);
                }
                notes(ui, snapshot);
                if let Some((vm, on)) = toggled {
                    if on {
                        self.unticked.remove(&vm);
                    } else {
                        self.unticked.insert(vm);
                    }
                }
            }
        }
    }

    /// The servers' CPU and memory, now and after the ticked moves.
    fn hosts(&self, ui: &mut Ui, snapshot: &Snapshot, after: Option<&[HostLoad]>) {
        let s = health_strings();
        let limits = &self.settings;
        Grid::new("balance-hosts")
            .num_columns(4)
            .spacing([14.0, 4.0])
            .show(ui, |ui| {
                ui.strong(s.balance_col_server);
                ui.label("");
                ui.strong(s.balance_col_cpu);
                ui.strong(s.balance_col_memory);
                ui.end_row();
                for (i, now) in snapshot.hosts.iter().enumerate() {
                    let mut line = |name: &str, when: &str, h: &HostLoad| {
                        ui.label(name);
                        ui.label(RichText::new(when).weak());
                        let response = bar(ui, h.cpu, limits.cpu_percent);
                        if let Some(peak) = h.cpu_peak {
                            response
                                .on_hover_text(fill(s.balance_peak, &[("peak", &percent(peak))]));
                        }
                        bar(ui, h.memory, limits.memory_percent);
                        ui.end_row();
                    };
                    line(&now.name, s.balance_now, now);
                    if let Some(then) = after.and_then(|a| a.get(i)) {
                        line("", s.balance_after, then);
                    }
                }
            });
    }
}

fn percent(value: f64) -> String {
    format!("{value:.0}")
}

/// A percentage as a bar with a mark at the threshold; red above it.
fn bar(ui: &mut Ui, value: f64, limit: u32) -> egui::Response {
    ui.horizontal(|ui| {
        let (rect, response) = ui.allocate_exact_size(vec2(150.0, 10.0), Sense::hover());
        let radius = CornerRadius::same(3);
        let visuals = ui.visuals().clone();
        let painter = ui.painter();
        painter.rect_filled(rect, radius, visuals.extreme_bg_color);
        let fraction = (value / 100.0).clamp(0.0, 1.0) as f32;
        let color = if value > f64::from(limit) {
            theme::tone_for(visuals.dark_mode, Tone::Error)
        } else {
            theme::series(&visuals, 0)
        };
        let full = Rect::from_min_size(rect.min, vec2(rect.width() * fraction, rect.height()));
        painter.rect_filled(full, radius, color);
        painter.rect_stroke(
            rect,
            radius,
            visuals.widgets.noninteractive.bg_stroke,
            StrokeKind::Inside,
        );
        painter.vline(
            rect.left() + rect.width() * (limit as f32 / 100.0).min(1.0),
            rect.y_range(),
            egui::Stroke::new(1.0, visuals.text_color()),
        );
        ui.label(format!("{}%", percent(value)));
        response
    })
    .inner
}

fn move_title(m: &Move) -> String {
    fill(
        health_strings().balance_move,
        &[
            ("vm", &m.vm_name),
            ("from", &m.from_name),
            ("to", &m.to_name),
        ],
    )
}

fn why(m: &Move) -> String {
    let s = health_strings();
    let template = match m.why {
        Why::Cpu => s.balance_why_cpu,
        Why::Memory => s.balance_why_memory,
        Why::Spread => s.balance_why_spread,
    };
    fill(template, &[("from", &m.from_name), ("to", &m.to_name)])
}

fn effect(m: &Move) -> String {
    let (l, j) = (&m.leaving, &m.joining);
    fill(
        health_strings().balance_effect,
        &[
            ("from_cpu_after", &percent(l.cpu.1)),
            ("from_cpu", &percent(l.cpu.0)),
            ("to_cpu_after", &percent(j.cpu.1)),
            ("to_cpu", &percent(j.cpu.0)),
            ("from_memory_after", &percent(l.memory.1)),
            ("from_memory", &percent(l.memory.0)),
            ("to_memory_after", &percent(j.memory.1)),
            ("to_memory", &percent(j.memory.0)),
            ("from", &m.from_name),
            ("to", &m.to_name),
        ],
    )
}

/// What was left out of the plan.
fn notes(ui: &mut Ui, snapshot: &Snapshot) {
    let s = health_strings();
    if !snapshot.unknown.is_empty() {
        ui.add_space(4.0);
        let hosts = snapshot.unknown.join(", ");
        ui.label(RichText::new(fill(s.balance_unknown, &[("hosts", &hosts)])).weak());
    }
    let count = |why| {
        snapshot
            .vms
            .iter()
            .filter(|v| v.excluded == Some(why))
            .count()
    };
    let reasons: Vec<String> = [
        (Excluded::Tagged, s.balance_excluded_tagged),
        (Excluded::Pinned, s.balance_excluded_pinned),
        (Excluded::NotOffered, s.balance_excluded_not_offered),
        (Excluded::NoFigures, s.balance_excluded_no_figures),
    ]
    .into_iter()
    .map(|(why, text)| (count(why), text))
    .filter(|(n, _)| *n > 0)
    .map(|(n, text)| fill(text, &[("count", &n.to_string())]))
    .collect();
    if !reasons.is_empty() {
        let total = snapshot.vms.iter().filter(|v| v.excluded.is_some()).count();
        ui.add_space(4.0);
        ui.label(
            RichText::new(fill(
                s.balance_excluded,
                &[
                    ("count", &total.to_string()),
                    ("reasons", &reasons.join(", ")),
                ],
            ))
            .weak(),
        );
    }
}
