//! Drawing of General-tab sections and list tables.

use egui::{
    CollapsingHeader, Color32, CornerRadius, Grid, Rect, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use xen_core::format::disk_size;

use super::storage::{PartKind, SrUsage};
use super::{Meter, Section, Table};
use crate::i18n::fill;
use crate::tab_strings::tab_strings;
use crate::theme::{self, Tone};

/// Draws General-tab sections as collapsible groups. Like the original,
/// only "General" starts expanded; the expanded set is remembered per
/// object kind (`kind`), not per object.
pub fn sections(ui: &mut Ui, kind: &str, sections: &[Section]) {
    let general = tab_strings().sec_general;
    for section in sections {
        CollapsingHeader::new(RichText::new(section.title).strong())
            .id_salt(("general-section", kind, section.title))
            .default_open(section.title == general)
            .show(ui, |ui| {
                Grid::new(("general-rows", kind, section.title))
                    .num_columns(2)
                    .spacing([24.0, 6.0])
                    .min_col_width(140.0)
                    .show(ui, |ui| {
                        for row in &section.rows {
                            ui.label(RichText::new(&row.label).weak());
                            if row.warn {
                                ui.colored_label(ui.visuals().error_fg_color, &row.value);
                            } else {
                                ui.label(&row.value);
                            }
                            ui.end_row();
                        }
                    });
            });
        ui.add_space(4.0);
    }
}

/// Draws a list table with a header row; scrolls sideways when wide.
pub fn table(ui: &mut Ui, id: &str, table: &Table) {
    if table.rows.is_empty() {
        ui.label(RichText::new(tab_strings().empty_list).weak());
        return;
    }
    ScrollArea::horizontal()
        .id_salt(("table-scroll", id))
        .show(ui, |ui| {
            Grid::new(("table", id))
                .num_columns(table.columns.len())
                .with_row_color({
                    // The first line is the headings.
                    let marked: Vec<bool> = table.rows.iter().map(|r| r.marked).collect();
                    move |line, style| {
                        let at = line.checked_sub(1);
                        if at.and_then(|i| marked.get(i)).copied().unwrap_or(false) {
                            Some(style.visuals.selection.bg_fill)
                        } else {
                            (line % 2 == 1).then_some(style.visuals.faint_bg_color)
                        }
                    }
                })
                .spacing([18.0, 6.0])
                .show(ui, |ui| {
                    for column in &table.columns {
                        ui.strong(*column);
                    }
                    ui.end_row();
                    for row in &table.rows {
                        for (i, cell) in row.cells.iter().enumerate() {
                            match row.meter {
                                Some(meter) if meter.column == i => meter_cell(ui, meter, cell),
                                _ if row.marked => {
                                    let color = ui.visuals().selection.stroke.color;
                                    ui.label(RichText::new(cell).color(color));
                                }
                                _ if row.greyed => {
                                    ui.label(RichText::new(cell).weak());
                                }
                                _ => {
                                    ui.label(cell);
                                }
                            }
                        }
                        ui.end_row();
                    }
                });
        });
}

/// The colour of a usage bar `fraction` full: amber above 80% and red above
/// 90% when `warn`.
fn meter_color(ui: &Ui, fraction: f32, warn: bool) -> Color32 {
    match fraction {
        f if warn && f > 0.9 => theme::tone(ui, Tone::Error),
        f if warn && f > 0.8 => theme::tone(ui, Tone::Warning),
        _ => theme::series(ui.visuals(), 0),
    }
}

/// A table cell as a small bar with its text after it.
fn meter_cell(ui: &mut Ui, meter: Meter, text: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(90.0, 8.0), Sense::hover());
        let radius = CornerRadius::same(3);
        ui.painter()
            .rect_filled(rect, radius, ui.visuals().extreme_bg_color);
        let full = Rect::from_min_size(
            rect.min,
            vec2(
                rect.width() * meter.fraction().clamp(0.0, 1.0),
                rect.height(),
            ),
        );
        ui.painter()
            .rect_filled(full, radius, meter_color(ui, meter.fraction(), meter.warn));
        ui.painter().rect_stroke(
            rect,
            radius,
            ui.visuals().widgets.noninteractive.bg_stroke,
            StrokeKind::Inside,
        );
        ui.label(text);
    });
}

/// The colour of a part of an SR's usage bar.
fn part_color(ui: &Ui, kind: PartKind) -> Color32 {
    match kind {
        PartKind::Disk(i) => theme::series(ui.visuals(), i),
        PartKind::OtherDisks => theme::muted(ui.visuals()),
        PartKind::OtherData => theme::muted(ui.visuals()).gamma_multiply(0.55),
    }
}

/// An SR's usage on its Storage tab (this console's own): what is used of
/// what, a bar split by its biggest disks, the other disks, the space no
/// disk accounts for and the free space, and a key with their sizes.
pub fn sr_usage_bar(ui: &mut Ui, usage: &SrUsage) {
    let t = tab_strings();
    let free = (usage.total - usage.used).max(0);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(fill(
                t.usage_summary,
                &[
                    ("used", &disk_size(usage.used)),
                    ("total", &disk_size(usage.total)),
                ],
            ))
            .strong(),
        );
        ui.label(RichText::new("·").weak());
        ui.label(fill(t.usage_free, &[("free", &disk_size(free))]));
        if usage.allocated > 0 {
            ui.label(RichText::new("·").weak());
            ui.label(
                RichText::new(fill(
                    t.usage_allocated,
                    &[("allocated", &disk_size(usage.allocated))],
                ))
                .weak(),
            );
        }
    });
    let width = ui.available_width();
    let (bar, _) = ui.allocate_exact_size(vec2(width, 16.0), Sense::hover());
    let radius = CornerRadius::same(4);
    let visuals = ui.visuals().clone();
    ui.painter()
        .rect_filled(bar, radius, visuals.extreme_bg_color);
    let total = usage.total.max(1) as f32;
    let mut x = bar.left();
    for (i, part) in usage.parts.iter().enumerate() {
        let w = (part.bytes as f32 / total * bar.width()).min(bar.right() - x);
        if w <= 0.0 {
            continue;
        }
        let rect = Rect::from_min_max(pos2(x, bar.top()), pos2(x + w, bar.bottom()));
        let corners = CornerRadius {
            nw: if i == 0 { 4 } else { 0 },
            sw: if i == 0 { 4 } else { 0 },
            ne: 0,
            se: 0,
        };
        ui.painter()
            .rect_filled(rect, corners, part_color(ui, part.kind));
        let response = ui.interact(rect, ui.scope_id().with(("usage-part", i)), Sense::hover());
        response.on_hover_text(format!("{}  {}", part.name, disk_size(part.bytes)));
        x += w;
        // A thin gap between parts.
        if x < bar.right() {
            ui.painter()
                .vline(x, bar.y_range(), Stroke::new(1.0, visuals.extreme_bg_color));
        }
    }
    ui.painter().rect_stroke(
        bar,
        radius,
        visuals.widgets.noninteractive.bg_stroke,
        StrokeKind::Inside,
    );
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let swatch = |ui: &mut Ui, fill: Color32, outline: bool| {
            let (rect, _) = ui.allocate_exact_size(vec2(9.0, 9.0), Sense::hover());
            ui.painter().rect_filled(rect, 2.0, fill);
            if outline {
                ui.painter().rect_stroke(
                    rect,
                    2.0,
                    ui.visuals().widgets.noninteractive.bg_stroke,
                    StrokeKind::Inside,
                );
            }
        };
        for part in &usage.parts {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                swatch(ui, part_color(ui, part.kind), false);
                ui.label(
                    RichText::new(format!("{}  {}", part.name, disk_size(part.bytes))).small(),
                );
            });
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            swatch(ui, visuals.extreme_bg_color, true);
            ui.label(RichText::new(format!("{}  {}", t.usage_free_label, disk_size(free))).small());
        });
    });
}
