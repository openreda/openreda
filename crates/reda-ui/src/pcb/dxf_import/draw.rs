//! Drawing the DXF import dialog: the preview on the left; on the right the settings,
//! the mapping table, Place with cursor and the skipped count; Import and Cancel below.

use egui::{Id, Role, Ui, WidgetInfo};
use reda_engine::import_dxf::import::{LayerRow, OutlineReport, Report};
use reda_engine::import_dxf::units::Unit;
use reda_engine::model::geom::Nm;

use super::DxfImportDialog;
use super::preview::{self, Scene};
use crate::command_dialog::Outcome;
use crate::settings::{layout, strong};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Column, Tooltip as _};

/// The widest the dialog opens.
const MAX_WIDTH: f32 = 1040.0;
/// The preview's share of the dialog's width.
const PREVIEW_SHARE: f32 = 0.45;
/// How wide a settings field is.
const FIELD_WIDTH: f32 = 160.0;
/// How wide a row's target dropdown is.
const TARGET_WIDTH: f32 = 190.0;

/// Every unit a drawing can be read in, in the Unit dropdown's order.
const UNITS: [Unit; 11] = [
    Unit::Mm,
    Unit::Cm,
    Unit::Dm,
    Unit::M,
    Unit::Um,
    Unit::Nm,
    Unit::Inch,
    Unit::Mil,
    Unit::Microinch,
    Unit::Foot,
    Unit::Yard,
];

fn unit_name(unit: Unit) -> String {
    let key = match unit {
        Unit::Nm => "dxf-unit-nm",
        Unit::Um => "dxf-unit-um",
        Unit::Mm => "dxf-unit-mm",
        Unit::Cm => "dxf-unit-cm",
        Unit::Dm => "dxf-unit-dm",
        Unit::M => "dxf-unit-m",
        Unit::Microinch => "dxf-unit-microinch",
        Unit::Mil => "dxf-unit-mil",
        Unit::Inch => "dxf-unit-inch",
        Unit::Foot => "dxf-unit-foot",
        Unit::Yard => "dxf-unit-yard",
    };
    crate::i18n::translate(key, &[])
}

pub(super) fn show(
    dialog: &mut DxfImportDialog,
    ctx: &egui::Context,
    shell: &mut Shell,
) -> Outcome {
    let sketch = dialog.sketch(shell).map(|s| {
        let pcb = super::board(shell).expect("a sketch is of the board");
        (s.report.clone(), Scene::of(pcb, s))
    });
    let ready = dialog.run_params(shell);
    let mut outcome = Outcome::Open;
    let tall = (ctx.content_rect().height() * 0.8).clamp(360.0, 760.0);
    let wide = (ctx.content_rect().width() - 32.0).clamp(560.0, ctx.tokens().size.of(MAX_WIDTH));
    let preview_width = ((wide - 40.0) * PREVIEW_SHARE).floor();
    let right_width = wide - 40.0 - preview_width;
    let height = tall - 120.0;
    let title = match dialog.path() {
        Some(path) => tr!(
            "dxf-import-title-file",
            file = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
                .as_str()
        ),
        None => tr!("dxf-import-title"),
    };
    let modal = crate::modal::Dialog::new(Id::NULL.with("dxf-import"), title)
        .width(wide)
        .min_size(egui::vec2(wide - 20.0, tall))
        .show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(preview_width);
                    let side = preview_width.min(height);
                    let size = egui::vec2(preview_width, side);
                    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
                    let label = tr!("dxf-import-preview");
                    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, label.clone()));
                    match &sketch {
                        Ok((_, scene)) => preview::paint(ui, shell, rect, scene),
                        Err(_) => {
                            ui.painter().rect_filled(
                                rect,
                                ui.tokens().radius.mark,
                                ui.tokens().color.surface.well,
                            );
                        }
                    }
                });
                ui.add_space(ui.tokens().space.section);
                ui.vertical(|ui| {
                    ui.set_width(right_width);
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .auto_shrink([false, true])
                        .id_salt("dxf-import-settings")
                        .show(ui, |ui| {
                            let report = sketch.as_ref().ok().map(|(r, _)| r);
                            settings(ui, dialog, shell, report);
                            if let Err(why) = &sketch {
                                layout::error(ui, why);
                            }
                            if let Some(report) = report {
                                for warning in &report.warnings {
                                    layout::warning(ui, warning);
                                }
                                ui.add_space(ui.tokens().space.stack);
                                mapping(ui, dialog, shell, report);
                                ui.add_space(ui.tokens().space.stack);
                                bottom(ui, dialog, report);
                            }
                        });
                });
            });
            if let Some(error) = &dialog.error {
                layout::error(ui, error);
            }
            crate::modal::buttons(ui, |ui| {
                let run = ui.add_enabled(
                    ready.is_ok(),
                    widgets::button(tr!("dxf-import-run")).primary(),
                );
                match &ready {
                    Ok(params) if run.clicked() => outcome = Outcome::Run(params.clone()),
                    Ok(_) => {}
                    Err(why) => {
                        run.disabled_tooltip(why.clone());
                    }
                }
                if ui.add(widgets::button(tr!("dialog-cancel"))).clicked() {
                    outcome = Outcome::Cancel;
                }
            });
        });
    if modal.should_close() && outcome == Outcome::Open {
        outcome = Outcome::Cancel;
    }
    outcome
}

/// Right, top: unit, scale, the resulting size, line width and Close gaps up to.
fn settings(ui: &mut Ui, dialog: &mut DxfImportDialog, shell: &Shell, report: Option<&Report>) {
    let units = shell.board_view().units;
    widgets::form("dxf-import-settings-form").show(ui, |ui| {
        let label = tr!("dxf-import-unit");
        ui.add(widgets::form_name(&label));
        let file_unit = report.and_then(|r| r.file_unit);
        let shown = report.map_or_else(String::new, |r| unit_name(r.unit));
        let picked = &mut dialog.unit;
        widgets::dropdown(Id::NULL.with("dxf-import-unit"), shown)
            .width(FIELD_WIDTH)
            .show(ui, |ui| {
                for unit in UNITS {
                    let name = match file_unit {
                        Some(f) if f == unit => tr!("dxf-unit-from-file", unit = unit_name(unit)),
                        _ => unit_name(unit),
                    };
                    let current = report.map(|r| r.unit);
                    if ui
                        .add(widgets::choice(current == Some(unit), name))
                        .clicked()
                    {
                        *picked = Some(unit);
                    }
                }
            })
            .response
            .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label.clone()));
        ui.end_row();

        field(ui, tr!("dxf-import-scale"), &mut dialog.scale);
        let label = tr!("dxf-import-size");
        ui.add(widgets::form_name(&label));
        let size = report.map_or_else(String::new, |r| {
            let mm = |v: f64| Nm((v * 1e6).round() as i64);
            tr!(
                "dxf-import-size-value",
                width = crate::pcb::view::format_length(mm(r.size.width), units),
                height = crate::pcb::view::format_length(mm(r.size.height), units)
            )
        });
        ui.label(size);
        ui.end_row();
        field(ui, tr!("dxf-import-line-width"), &mut dialog.line_width);
        field(ui, tr!("dxf-import-close-gaps"), &mut dialog.close_gaps);
    });
}

fn field(ui: &mut Ui, label: String, text: &mut String) {
    ui.add(widgets::form_name(&label));
    let response = ui.add(widgets::text_field(text).width(FIELD_WIDTH));
    response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, label.clone()));
    ui.end_row();
}

/// Right, middle: one row per DXF layer with its entity count and target, and in the
/// Board Outline row, under its name, what it does to the board's outline.
fn mapping(ui: &mut Ui, dialog: &mut DxfImportDialog, shell: &Shell, report: &Report) {
    strong(ui, tr!("dxf-import-layers"));
    let Some(pcb) = super::board(shell) else {
        return;
    };
    let targets = super::targets(pcb);
    let mut picked = None;
    widgets::table("dxf-import-mapping")
        .columns([
            Column::fill(),
            Column::auto().number(),
            Column::fixed(TARGET_WIDTH),
        ])
        .show(ui, |table| {
            table.header(|h| {
                h.text(tr!("dxf-import-layer"));
                h.text(tr!("dxf-import-entities"));
                h.text(tr!("dxf-import-target"));
            });
            for row in &report.layers {
                let outline = (report.outline.as_ref()).filter(|o| o.layer == row.name);
                table.row(|r| {
                    r.ui(|ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if let Some(colour) = swatch(ui, shell, pcb, row) {
                                    ui.add(widgets::swatch(colour));
                                } else {
                                    ui.add(widgets::swatch_none());
                                }
                                ui.add_space(ui.tokens().space.gap);
                                ui.label(&row.name);
                            });
                            if let Some(outline) = outline {
                                outline_notes(ui, dialog, outline);
                            }
                        });
                    });
                    r.text(row.entities.to_string());
                    r.ui(|ui| {
                        let label = tr!("dxf-import-target-of", layer = row.name.as_str());
                        widgets::dropdown(
                            Id::NULL.with(("dxf-import-target", &row.name)),
                            super::target_name(row),
                        )
                        .width(TARGET_WIDTH)
                        .show(ui, |ui| {
                            for (value, name) in &targets {
                                let current = *value == row.target;
                                if ui.add(widgets::choice(current, name)).clicked() {
                                    picked = Some((row.name.clone(), value.clone()));
                                }
                            }
                        })
                        .response
                        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label.clone()));
                    });
                });
            }
        });
    if let Some((row, target)) = picked {
        dialog.set_target(&row, &target);
    }
}

/// A row's colour in the preview, or `None` for a skipped row.
fn swatch(
    ui: &Ui,
    shell: &Shell,
    pcb: &reda_engine::model::PcbDocument,
    row: &LayerRow,
) -> Option<egui::Color32> {
    if row.target == "skip" {
        return None;
    }
    let ink = preview::Ink::of(pcb, row);
    Some(preview::colour(ui, shell, ink))
}

/// What the Board Outline row does, said beside it.
fn outline_notes(ui: &mut Ui, dialog: &mut DxfImportDialog, outline: &OutlineReport) {
    let layer = outline.layer.as_str();
    if outline.builds_outline {
        let note = if outline.replaces {
            tr!(
                "dxf-import-replaces",
                layer = layer,
                cutouts = outline.board_cutouts
            )
        } else {
            tr!(
                "dxf-import-builds",
                layer = layer,
                cutouts = outline.board_cutouts
            )
        };
        layout::muted(ui, note);
    } else {
        layout::warning(ui, tr!("dxf-import-no-loop", layer = layer));
    }
    if outline.locked {
        layout::warning(ui, tr!("dxf-import-locked"));
        let label = tr!("dxf-import-include-locked");
        ui.add(widgets::checkbox(&mut dialog.include_locked, label));
    }
    let gaps = (outline.problems.iter())
        .filter(|p| p.kind == reda_engine::import_dxf::outline::ProblemKind::Gap)
        .count();
    let crossings = outline.problems.len() - gaps;
    if gaps + crossings > 0 {
        layout::warning(
            ui,
            tr!("dxf-import-problems", gaps = gaps, crossings = crossings),
        );
    }
    if outline.on_reference > 0 {
        layout::muted(
            ui,
            tr!("dxf-import-on-reference", count = outline.on_reference),
        );
    }
}

/// Right, bottom: Place with cursor, and the skipped count that opens the full list.
fn bottom(ui: &mut Ui, dialog: &mut DxfImportDialog, report: &Report) {
    ui.add(widgets::checkbox(
        &mut dialog.place_with_cursor,
        tr!("dxf-import-place-with-cursor"),
    ));
    let skipped: usize = report.skipped.values().sum();
    if skipped == 0 {
        layout::muted(ui, tr!("dxf-import-skipped-none"));
        return;
    }
    let link = ui.add(widgets::link(tr!("dxf-import-skipped", count = skipped)));
    widgets::menu(&link)
        .named(tr!("dxf-import-skipped-list"))
        .show(|ui| {
            for (kind, count) in &report.skipped {
                ui.add(widgets::menu_item(tr!(
                    "dxf-import-skipped-row",
                    kind = kind.as_str(),
                    count = *count
                )));
            }
        });
}
