//! File > Export Inventory...: the pools' contents as CSV files
//! ([`xen_core::inventory`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::{Button, Context, RichText, ScrollArea};
use xen_core::health::Finding;
use xen_core::inventory;
use xen_core::model::ConnectionModel;
use xen_core::{AppState, ConnectionId};

use crate::controls::{ButtonRole, dialog_buttons};
use crate::file_dialog::{self, Filter, Pick};
use crate::health_strings::health_strings;
use crate::health_ui::HealthUi;
use crate::i18n::{fill, strings};
use crate::pool_ui::{connection_name, window};

enum Work {
    Editing,
    Running(Receiver<Result<usize, String>>),
    Done(usize),
    Failed(String),
}

struct Dialog {
    /// The pools left out.
    unticked: HashSet<ConnectionId>,
    zip: bool,
    path: String,
    work: Work,
}

#[derive(Default)]
pub struct InventoryUi {
    dialog: Option<Dialog>,
}

pub fn zip_filter() -> Filter {
    Filter {
        name: health_strings().filter_zip,
        extensions: &["zip"],
    }
}

/// `path` with the extension of a ZIP file when it has none.
fn zip_path(path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    if path.extension().is_none() {
        path.with_extension("zip")
    } else {
        path
    }
}

type Pools = Vec<(Arc<ConnectionModel>, Arc<Vec<Finding>>)>;

fn export(pools: &Pools, zip: bool, path: &Path) -> std::io::Result<usize> {
    let now = crate::health_ui::unix_now();
    let sources: Vec<inventory::Source<'_>> = pools
        .iter()
        .map(|(model, findings)| inventory::Source {
            model,
            findings,
            now,
        })
        .collect();
    let tables = inventory::tables(&sources);
    if zip {
        inventory::write_zip(path, &tables)?;
    } else {
        inventory::write_folder(path, &tables)?;
    }
    Ok(tables.len())
}

impl InventoryUi {
    pub fn open(&mut self) {
        self.dialog = Some(Dialog {
            unticked: HashSet::new(),
            zip: false,
            path: String::new(),
            work: Work::Editing,
        });
    }

    pub fn windows(&mut self, ctx: &Context, state: &AppState, health: &HealthUi) {
        let Some(d) = &mut self.dialog else {
            return;
        };
        if let Work::Running(answer) = &d.work {
            match answer.try_recv() {
                Ok(Ok(files)) => d.work = Work::Done(files),
                Ok(Err(e)) => d.work = Work::Failed(e),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => d.work = Work::Failed(String::new()),
            }
        }
        let s = health_strings();
        let conns: Vec<_> = state
            .connections
            .iter()
            .filter(|c| c.status.is_connected() && c.model.pool().is_some())
            .collect();
        let mut open = true;
        let mut close = false;
        window(s.export_title.to_owned())
            .id(egui::Id::unique("export-inventory"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(s.export_blurb);
                ui.add_space(8.0);
                let running = matches!(d.work, Work::Running(_));
                ui.add_enabled_ui(!running, |ui| {
                    ui.label(s.export_pools);
                    ScrollArea::vertical()
                        .id_salt("export-pools")
                        .max_height(140.0)
                        .show(ui, |ui| {
                            for c in &conns {
                                let mut on = !d.unticked.contains(&c.id);
                                if ui.checkbox(&mut on, connection_name(c)).changed() {
                                    if on {
                                        d.unticked.remove(&c.id);
                                    } else {
                                        d.unticked.insert(c.id);
                                    }
                                }
                            }
                        });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(s.export_as);
                        ui.radio_value(&mut d.zip, false, s.export_folder);
                        ui.radio_value(&mut d.zip, true, s.export_zip);
                    });
                    ui.add_space(4.0);
                    let label = ui.label(s.export_to);
                    let pick = if d.zip {
                        Pick::Save(vec![zip_filter()])
                    } else {
                        Pick::Folder
                    };
                    let row = file_dialog::path_row(ui, &mut d.path, pick, |edit| {
                        edit.hint_text(s.export_browse_hint)
                    });
                    if row.changed() {
                        d.work = Work::Editing;
                    }
                    row.edit.labelled_by(label.id);
                });
                let path = d.path.trim().to_owned();
                let replaces = !path.is_empty()
                    && matches!(d.work, Work::Editing)
                    && if d.zip {
                        zip_path(&path).exists()
                    } else {
                        inventory::folder_has_export(Path::new(&path))
                    };
                if replaces {
                    ui.colored_label(ui.visuals().warn_fg_color, s.export_exists);
                }
                ui.add_space(4.0);
                match &d.work {
                    Work::Editing => {}
                    Work::Running(_) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(s.export_running);
                        });
                    }
                    Work::Done(files) => {
                        let text = if d.zip {
                            fill(
                                s.export_done_zip,
                                &[("path", &zip_path(&path).display().to_string())],
                            )
                        } else {
                            fill(
                                s.export_done,
                                &[("files", &files.to_string()), ("path", &path)],
                            )
                        };
                        ui.label(RichText::new(text).strong());
                    }
                    Work::Failed(e) => {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            fill(s.export_failed, &[("error", e)]),
                        );
                    }
                }
                let pools: Vec<_> = conns
                    .iter()
                    .filter(|c| !d.unticked.contains(&c.id))
                    .collect();
                dialog_buttons(ui, |row| {
                    let valid = !running && !path.is_empty() && !pools.is_empty();
                    if row
                        .add_enabled(ButtonRole::Primary, valid, Button::new(s.export_button))
                        .clicked()
                    {
                        let pools: Pools = pools
                            .iter()
                            .map(|c| (c.model.clone(), health.findings(c.id)))
                            .collect();
                        let (tell, answer) = channel();
                        let zip = d.zip;
                        let to = if zip {
                            zip_path(&path)
                        } else {
                            PathBuf::from(&path)
                        };
                        let ctx = ctx.clone();
                        std::thread::spawn(move || {
                            let done = export(&pools, zip, &to).map_err(|e| e.to_string());
                            let _ = tell.send(done);
                            ctx.request_repaint();
                        });
                        d.work = Work::Running(answer);
                    }
                    let done = matches!(d.work, Work::Done(_));
                    let label = if done {
                        strings().close
                    } else {
                        strings().cancel
                    };
                    if row.button(ButtonRole::Cancel, label).clicked() {
                        close = true;
                    }
                });
            });
        if close || !open {
            self.dialog = None;
        }
    }
}
