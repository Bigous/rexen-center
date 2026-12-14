//! The approval of an assistant's changes (`approval = "window"` in
//! `mcp.toml`): the MCP server, another process of the same user, leaves
//! a request in the configuration folder ([`xen_mcp::approval`]); this
//! window shows it and writes the person's answer.
//!
//! A thread keeps the window's sign of life fresh and looks for
//! requests, so the window is not redrawn for it: it asks for a frame
//! only when a request comes or goes. It does this only where the folder
//! exists, which an MCP server makes when its approvals go through the
//! window.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egui::{Context, Id, RichText, ScrollArea};
use xen_mcp::approval::{ALIVE_EVERY, Approvals, Request};

use crate::controls::{ButtonRole, dialog_buttons};
use crate::i18n::fill;
use crate::mcp_strings::mcp_strings;
use crate::window_frame::dialog_window;

/// How often the folder is looked at.
const SCAN_EVERY: Duration = Duration::from_millis(300);
const WIDTH: f32 = 520.0;
const STEPS_HEIGHT: f32 = 300.0;

/// The dialog's id (the tests read its size).
pub const DIALOG_ID: &str = "mcp-approval";

#[derive(Default)]
struct Shared {
    pending: Mutex<Vec<Request>>,
    stop: AtomicBool,
}

/// The watcher of the approvals folder; it stops when dropped.
struct Watcher {
    approvals: Approvals,
    shared: Arc<Shared>,
}

impl Watcher {
    fn start(approvals: Approvals, ctx: Option<Context>) -> Self {
        let shared = Arc::new(Shared::default());
        let (folder, state) = (approvals.clone(), shared.clone());
        let spawned = std::thread::Builder::new()
            .name("mcp-approvals".into())
            .spawn(move || {
                let mut alive_at: Option<Instant> = None;
                let mut warned = false;
                while !state.stop.load(Ordering::Relaxed) {
                    // No MCP server wants the window's approvals: nothing
                    // is written.
                    if !folder.wanted() {
                        alive_at = None;
                        std::thread::sleep(SCAN_EVERY);
                        continue;
                    }
                    if alive_at.is_none_or(|t| t.elapsed() >= ALIVE_EVERY) {
                        alive_at = Some(Instant::now());
                        if let Err(e) = folder.mark_alive()
                            && !warned
                        {
                            warned = true;
                            tracing::warn!(error = %e, dir = %folder.dir().display(), "cannot use the MCP approvals folder");
                        }
                    }
                    let found = folder.pending();
                    let changed = {
                        let mut pending =
                            state.pending.lock().unwrap_or_else(PoisonError::into_inner);
                        let changed = *pending != found;
                        *pending = found;
                        changed
                    };
                    if changed && let Some(ctx) = &ctx {
                        ctx.request_repaint();
                    }
                    std::thread::sleep(SCAN_EVERY);
                }
                folder.mark_gone();
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "the MCP approvals watcher did not start");
        }
        Self { approvals, shared }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        // The thread removes it too, a moment later; a window that is
        // closing says so at once.
        self.approvals.mark_gone();
    }
}

/// The approval dialog and what feeds it.
#[derive(Default)]
pub struct McpApprovalUi {
    /// `None`: this window answers no requests (the tests' windows,
    /// unless they add it).
    watcher: Option<Watcher>,
    /// The request shown, kept while its answer is being written.
    current: Option<Request>,
    /// The request last brought to the person's attention.
    announced: Option<String>,
    pub errors: Vec<String>,
}

impl McpApprovalUi {
    /// Answers the requests left in `approvals`; `ctx` is asked for a
    /// frame when one comes.
    pub fn new(approvals: Approvals, ctx: Option<Context>) -> Self {
        Self {
            watcher: Some(Watcher::start(approvals, ctx)),
            ..Self::default()
        }
    }

    /// The window is closing: no request is answered any more.
    pub fn close(&mut self) {
        self.watcher = None;
        self.current = None;
    }

    /// Draws the dialog for the oldest request waiting.
    pub fn window(&mut self, ctx: &Context) {
        let Some(watcher) = &self.watcher else {
            return;
        };
        let pending = watcher
            .shared
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        // The request shown stays until it is answered or withdrawn.
        if self
            .current
            .as_ref()
            .is_some_and(|c| !pending.iter().any(|r| r.id == c.id))
        {
            self.current = None;
        }
        if self.current.is_none() {
            self.current = pending.first().cloned();
        }
        let Some(request) = self.current.clone() else {
            return;
        };
        if self.announced.as_deref() != Some(request.id.as_str()) {
            self.announced = Some(request.id.clone());
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        }
        let s = mcp_strings();
        let consistent = request.is_consistent();
        let waiting = pending.iter().filter(|r| r.id != request.id).count();
        let mut answer = None;
        dialog_window(s.dialog_title)
            .id(Id::unique(DIALOG_ID))
            .collapsible(false)
            .resizable(false)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .min_width(WIDTH)
            .max_width(WIDTH)
            .show(ctx, |ui| {
                let weak = ui.visuals().weak_text_color();
                let error = ui.visuals().error_fg_color;
                let client = if request.client.trim().is_empty() {
                    s.unnamed_client
                } else {
                    request.client.trim()
                };
                ui.label(fill(s.intro, &[("client", client)]));
                ui.add_space(6.0);
                ui.label(RichText::new(&request.title).strong().size(16.0));
                if !request.rationale.trim().is_empty() {
                    ui.label(fill(
                        s.rationale,
                        &[("rationale", request.rationale.trim())],
                    ));
                }
                ui.add_space(6.0);
                ScrollArea::vertical()
                    .id_salt("mcp-approval-steps")
                    .max_height(STEPS_HEIGHT)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (i, step) in request.steps.iter().enumerate() {
                            ui.label(fill(
                                s.step,
                                &[("n", &(i + 1).to_string()), ("summary", &step.summary)],
                            ));
                            ui.indent(("mcp-approval-step", i), |ui| {
                                for what in &step.creates {
                                    ui.label(fill(s.creates, &[("what", what)]));
                                }
                                for what in &step.destroys {
                                    ui.colored_label(error, fill(s.destroys, &[("what", what)]));
                                }
                                for note in &step.notes {
                                    ui.label(fill(s.note, &[("note", note)]));
                                }
                                // What will run, exactly as the server
                                // holds it.
                                ui.label(
                                    RichText::new(format!("{} {}", step.tool, step.arguments))
                                        .monospace()
                                        .small()
                                        .color(weak),
                                );
                            });
                            ui.add_space(4.0);
                        }
                    });
                ui.separator();
                if consistent {
                    ui.label(RichText::new(s.footer).small().color(weak));
                } else {
                    ui.colored_label(error, s.changed);
                }
                if waiting > 0 {
                    ui.label(
                        RichText::new(fill(s.more_waiting, &[("count", &waiting.to_string())]))
                            .small()
                            .color(weak),
                    );
                }
                dialog_buttons(ui, |row| {
                    if row
                        .add_enabled(
                            ButtonRole::Primary,
                            consistent,
                            egui::Button::new(s.approve),
                        )
                        .clicked()
                    {
                        answer = Some(true);
                    }
                    if row.button(ButtonRole::Cancel, s.reject).clicked() {
                        answer = Some(false);
                    }
                });
            });
        if let Some(approved) = answer {
            if let Err(e) = watcher.approvals.decide(&request, approved) {
                self.errors
                    .push(fill(s.failed, &[("error", &e.to_string())]));
            }
            // Answered: gone from the list before the watcher looks again.
            watcher
                .shared
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|r| r.id != request.id);
            self.current = None;
            ctx.request_repaint();
        }
    }
}
