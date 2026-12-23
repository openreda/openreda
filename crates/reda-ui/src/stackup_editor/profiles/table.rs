//! The expanded view: the picked profile as one wide table in a pane under the editor,
//! for comparing Layers (prototype variant A's
//! table). Every Layer is a row with both references, the width (and gap or side gap),
//! mask, finish, impedance, deviation, common mode, delay and the widths at the
//! tolerance's ends. Its controls are the rows' own: each edit is one row Command.

use egui::{Role, Ui, WidgetInfo};
use reda_engine::model::{ImpedanceProfile, PcbDocument, ProfileRow, RowSolved};

use super::super::fields::{Dim, Edits, Field, View};
use super::report::{deviation, deviation_ink, deviation_text, impedance_name, limits, ps_per_mm};
use super::rows::{cell, layer_name, picked};
use super::structure::{Flag, flag, outer, reference};
use super::{figure, tolerance};
use crate::theme::{Tokens, TokensExt as _};
use crate::widgets::{Column, RowLook, Selection, TableRow};
use crate::{tr, widgets};

/// The least width of the Layer column.
const LAYER: f32 = 80.0;

/// The height the pane's content needs for `profile`: what it measured last frame, else
/// an estimate from its title line, the header and a row of controls per Layer.
pub(in crate::stackup_editor) fn height(
    t: &Tokens,
    view: &View,
    profile: &ImpedanceProfile,
) -> f32 {
    view.table_height.unwrap_or_else(|| {
        let header = t.ty.small.line + 2.0 * t.space.row_y;
        let row = t.control_height() + 2.0 * t.space.row_y;
        t.control_height() + 2.0 * t.space.gap + header + profile.rows.len() as f32 * row
    })
}

/// The pane's content: the title with Close, then the table.
pub(in crate::stackup_editor) fn show(
    ui: &mut Ui,
    pcb: &PcbDocument,
    view: &mut View,
    edits: &mut Edits,
) {
    let Some(profile) = view.profile.and_then(|uuid| {
        pcb.stackup()
            .impedance_profiles
            .iter()
            .find(|p| p.uuid == uuid)
    }) else {
        return;
    };
    let t = ui.tokens();
    ui.horizontal(|ui| {
        let title = tr!("stackup-profile-table-title", name = profile.name.as_str());
        crate::settings::strong(ui, title);
        let close = ui.add(widgets::button(tr!("stackup-profile-table-close")).flat());
        let label = tr!(
            "stackup-profile-table-close-of",
            name = profile.name.as_str()
        );
        close.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
        if close.clicked() {
            view.expanded = false;
        }
    });
    ui.add_space(t.space.gap);
    let top = ui.min_rect().top();
    let title = ui.cursor().top() - top;
    let out = egui::ScrollArea::both()
        .id_salt(("profile-table", profile.uuid))
        .auto_shrink(false)
        .show(ui, |ui| table(ui, pcb, profile, view, edits));
    // The rows show in the scroll area's viewport, which a sideways scrollbar shortens.
    let label = tr!("stackup-profile-table-view", name = profile.name.as_str());
    ui.interact(out.inner_rect, out.id.with("view"), egui::Sense::hover())
        .widget_info(|| WidgetInfo::labeled(Role::Group, true, &label));
    let outer = ui.min_rect().bottom() - out.inner_rect.top();
    let bar = (outer - out.inner_rect.height()).max(0.0);
    let needed = (title + out.content_size.y + bar).ceil();
    if view.table_height != Some(needed) {
        view.table_height = Some(needed);
        ui.ctx().request_repaint();
    }
}

fn table(
    ui: &mut Ui,
    pcb: &PcbDocument,
    profile: &ImpedanceProfile,
    view: &mut View,
    edits: &mut Edits,
) {
    let t = ui.tokens();
    let (pair, side) = (profile.kind.is_pair(), profile.kind.is_coplanar());
    let px = |w: f32| t.size.of(w);
    // About the prototype's widths; the Layer takes what is left, and the table scrolls
    // sideways rather than squeeze it below `LAYER`.
    let mut fixed = vec![px(98.0), px(98.0), px(70.0)];
    if pair {
        fixed.push(px(56.0));
    }
    if side {
        fixed.push(px(60.0));
    }
    fixed.extend([px(30.0), px(36.0), px(56.0), px(54.0)]);
    if pair {
        fixed.push(px(56.0));
    }
    fixed.extend([px(40.0), px(96.0)]);
    // The figures from the impedance to the delay line up on the right.
    let numbers = fixed.len() - 4 - usize::from(pair)..fixed.len() - 1;
    let mut columns = vec![Column::fixed(px(18.0)), Column::fill()];
    for (i, width) in fixed.iter().enumerate() {
        let column = Column::fixed(*width);
        columns.push(if numbers.contains(&i) {
            column.number()
        } else {
            column
        });
    }
    let gaps = widgets::COLUMN_GAP * (columns.len() - 1) as f32 + 2.0 * t.space.row_x;
    let least = px(18.0) + px(LAYER) + fixed.iter().sum::<f32>() + gaps;
    let count = columns.len();
    let width_at = tr!(
        "stackup-profile-width-at-tolerance",
        tolerance = figure(tolerance(profile))
    );
    let on = picked(profile, view);
    widgets::table(("profile-table-rows", profile.uuid))
        .columns(columns)
        .width(ui.available_width().max(least))
        .show(ui, |table| {
            table.header(|h| {
                h.empty();
                h.text(tr!("stackup-profile-layer"));
                h.text(tr!("stackup-profile-reference-above"));
                h.text(tr!("stackup-profile-reference-below"));
                h.text(tr!("stackup-profile-solve-width"));
                if pair {
                    h.text(tr!("stackup-profile-solve-gap"));
                }
                if side {
                    h.text(tr!("stackup-profile-solve-side-gap"));
                }
                h.text(tr!("stackup-profile-mask"));
                h.text(tr!("stackup-profile-finish"));
                h.text(impedance_name(profile));
                h.text(tr!("stackup-profile-deviation"));
                if pair {
                    h.text("Zcommon");
                }
                h.text(tr!("stackup-delay-unit"));
                h.text(&width_at);
            });
            for row in &profile.rows {
                let selection = if on == Some(row.layer) {
                    Selection::Live
                } else {
                    Selection::None
                };
                let response = table.row_with(RowLook::selected(selection), |cells| {
                    line(cells, pcb, profile, row, count, view, edits);
                });
                if response.clicked() {
                    view.profile_row = Some(row.layer);
                }
            }
        });
}

/// One Layer's row of the table.
fn line(
    cells: &mut TableRow<'_>,
    pcb: &PcbDocument,
    profile: &ImpedanceProfile,
    row: &ProfileRow,
    count: usize,
    view: &mut View,
    edits: &mut Edits,
) {
    let (pair, side) = (profile.kind.is_pair(), profile.kind.is_coplanar());
    let layer = layer_name(pcb, row.layer);
    let who = format!("{} {layer}", profile.name);
    cells.ui(|ui| {
        let mut on = row.included;
        let tick = ui.add(widgets::checkbox(&mut on, ""));
        let label = tr!(
            "stackup-profile-include",
            layer = layer.as_str(),
            name = profile.name.as_str()
        );
        tick.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, row.included, &label));
        if on != row.included {
            edits.set(
                Field::Included(profile.uuid, row.layer),
                serde_json::json!(on),
            );
        }
    });
    if !row.included {
        cells.muted(&layer);
        cells.muted(tr!("stackup-profile-table-not-included"));
        for _ in 3..count {
            cells.empty();
        }
        return;
    }
    cells.text(&layer);
    for above in [true, false] {
        cells.ui(|ui| {
            let width = ui.available_width();
            reference(ui, pcb, profile, row, &who, above, width, edits);
        });
    }
    let figures = row.solved.as_ref().and_then(RowSolved::figures);
    let mut dims = vec![(Dim::Width, figures.and_then(|f| f.width))];
    if pair {
        dims.push((Dim::Gap, figures.and_then(|f| f.gap)));
    }
    if side {
        dims.push((Dim::SideGap, figures.and_then(|f| f.side_gap)));
    }
    for (dim, used) in dims {
        cells.ui(|ui| {
            let width = ui.available_width();
            cell(ui, profile, row, &layer, dim, used, width, view, edits);
        });
    }
    for which in [Flag::Mask, Flag::Finish] {
        if outer(profile, row) {
            cells.ui(|ui| flag(ui, profile, row, &who, which, false, edits));
        } else {
            cells.empty();
        }
    }
    let Some(f) = figures else {
        // Impedance, deviation, common mode and delay are blank; the last column says
        // why.
        let blanks = 3 + usize::from(pair);
        for _ in 0..blanks {
            cells.empty();
        }
        if matches!(row.solved, Some(RowSolved::NoSolution(_))) {
            cells.ui(|ui| {
                let t = ui.tokens();
                let text = tr!("stackup-profile-no-solution");
                ui.label(t.ty.body.rich(text).color(t.color.warning.text));
            });
        } else {
            cells.empty();
        }
        return;
    };
    cells.text(format!("{:.1} Ω", f.impedance as f64 / 1e3));
    let deviation = deviation(profile, f);
    cells.ui(|ui| {
        let t = ui.tokens();
        let ink = deviation_ink(ui, profile, deviation);
        ui.label(t.ty.numeric.rich(deviation_text(deviation)).color(ink));
    });
    if pair {
        let common = f.common_mode.map(|z| format!("{:.1} Ω", z as f64 / 1e3));
        cells.text(common.unwrap_or_default());
    }
    cells.text(format!("{:.2}", ps_per_mm(f)));
    cells.text(limits(f));
}
