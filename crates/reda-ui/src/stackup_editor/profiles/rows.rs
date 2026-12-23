//! A profile's rows against the stack's bands: each copper Layer's band carries its Track
//! (or pair, with the side copper of a coplanar kind), and the row's fields sit on the
//! same line to the right: the include tick, the width, the gap or side gap, and the
//! impedance, or what stands in for it when the row has no solution. An excluded Layer is
//! a thin row.

use egui::{
    Align, Align2, Layout, Rect, Role, Sense, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo,
};
use egui::{pos2, vec2};
use reda_engine::model::geom::Nm;
use reda_engine::model::{
    DielectricKind, ImpedanceProfile, PcbDocument, ProfileRow, ProfileSolve, RowSolved,
    StackupEntry, Uuid,
};
use serde_json::json;

use super::super::fields::{Dim, Edits, Field, Look, View};
use super::super::preview::{COPPER, CORE, PREPREG, mask_color};
use crate::theme::{Tokens, TokensExt as _};
use crate::widgets::{Glyph, Tooltip as _};
use crate::{tr, widgets};

/// The width of the stack's column.
const STACK: f32 = 56.0;
/// Room left of the stack for the bracket to the Reference Layers.
const BRACKET: f32 = 12.0;
/// Between the stack and a row's fields.
const AFTER_STACK: f32 = 10.0;
/// The least and most width of the rows' Layer names.
const NAME: f32 = 56.0;
const NAME_MAX: f32 = 120.0;
/// The height of an excluded Layer's thin row.
const THIN: f32 = 18.0;
/// The copper strip through the middle of a copper band.
const STRIP: f32 = 8.0;

/// From the pane's left edge to the start of a row's fields after its tick, where the
/// Solve switch lines up.
pub(super) fn indent(t: &Tokens) -> f32 {
    t.size.of(BRACKET + STACK + AFTER_STACK + NAME) + t.control_height()
}

fn solve_of(dim: Dim) -> ProfileSolve {
    match dim {
        Dim::Width => ProfileSolve::Width,
        Dim::Gap => ProfileSolve::Gap,
        Dim::SideGap => ProfileSolve::SideGap,
    }
}

/// A length in mm to the micrometre, without trailing zeros.
pub(super) fn short_mm(n: Nm) -> String {
    let text = format!("{:.3}", n.0 as f64 / 1e6);
    let text = text.trim_end_matches('0');
    match text.strip_suffix('.') {
        Some(whole) => format!("{whole}.0"),
        None => text.to_owned(),
    }
}

/// A figure with a real minus sign and one decimal.
pub(super) fn signed(value: f64) -> String {
    if value < 0.0 {
        format!("−{:.1}", -value)
    } else {
        format!("+{value:.1}")
    }
}

/// One band of the drawn stack, top to bottom.
enum Band<'a> {
    Mask,
    Sheet(DielectricKind),
    Copper(&'a ProfileRow),
}

pub(super) fn show(
    ui: &mut Ui,
    pcb: &PcbDocument,
    profile: &ImpedanceProfile,
    view: &mut View,
    edits: &mut Edits,
) {
    let t = ui.tokens();
    let stack = pcb.stackup();
    let mut bands = vec![Band::Mask];
    for entry in &stack.entries {
        match entry {
            StackupEntry::Dielectric(d) => bands.push(Band::Sheet(d.kind)),
            StackupEntry::Copper(c) => {
                if let Some(row) = profile.rows.iter().find(|r| r.layer == c.layer) {
                    bands.push(Band::Copper(row));
                }
            }
        }
    }
    bands.push(Band::Mask);
    let picked = picked(profile, view);
    let height = |band: &Band| match band {
        Band::Mask => t.size.of(4.0),
        Band::Sheet(DielectricKind::Core) => t.size.of(11.0),
        Band::Sheet(_) => t.size.of(8.0),
        Band::Copper(row) if row.included => t.control_height() + t.size.of(2.0),
        Band::Copper(_) => t.size.of(THIN),
    };
    let total: f32 = bands.iter().map(height).sum();
    // The Layer names share one column, as wide as the widest of them within reason.
    let name_width = profile
        .rows
        .iter()
        .map(|r| {
            ui.painter()
                .layout_no_wrap(
                    layer_name(pcb, r.layer),
                    t.ty.body.font_id(),
                    t.color.text.primary,
                )
                .size()
                .x
        })
        .fold(t.size.of(NAME), f32::max)
        .min(t.size.of(NAME_MAX));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), total), Sense::hover());
    let left = rect.left() + t.size.of(BRACKET);
    let mut y = rect.top();
    let mut centres = Vec::new();
    for band in &bands {
        let h = height(band);
        let at = Rect::from_min_size(pos2(left, y), vec2(t.size.of(STACK), h));
        y += h;
        let row = match band {
            Band::Mask => {
                ui.painter()
                    .rect_filled(at, 0.0, mask_color(stack.mask_color.as_deref()));
                continue;
            }
            Band::Sheet(kind) => {
                let fill = if *kind == DielectricKind::Core {
                    CORE
                } else {
                    PREPREG
                };
                ui.painter().rect_filled(at, 0.0, fill);
                continue;
            }
            Band::Copper(row) => *row,
        };
        centres.push((row.layer, at.center().y));
        let line = Rect::from_x_y_ranges(rect.x_range(), at.y_range());
        let response = ui.interact(
            line,
            ui.make_persistent_id(("profile-row", profile.uuid, row.layer)),
            Sense::click(),
        );
        let on = picked == Some(row.layer);
        let label = tr!(
            "stackup-profile-row-of",
            name = profile.name.as_str(),
            layer = layer_name(pcb, row.layer)
        );
        response.widget_info(|| WidgetInfo::selected(Role::Row, true, on, &label));
        if response.clicked() {
            view.profile_row = Some(row.layer);
        }
        if on || response.hovered() {
            let fill = if on {
                t.color.accent.subtle
            } else {
                t.color.fill.hover
            };
            let behind = line.with_min_x(at.right() + t.size.of(4.0));
            ui.painter().rect_filled(behind, t.radius.control, fill);
        }
        ui.painter().rect_filled(at, 0.0, PREPREG);
        let strip = Rect::from_center_size(at.center(), vec2(at.width(), t.size.of(STRIP)));
        if row.included && covered(row) {
            tracks(ui, strip, profile, on);
        } else {
            ui.painter().rect_filled(strip, 0.0, COPPER);
        }
        let fields_rect = line.with_min_x(at.right() + t.size.of(AFTER_STACK));
        let layer = layer_name(pcb, row.layer);
        fields(
            ui,
            fields_rect,
            &layer,
            name_width,
            profile,
            row,
            view,
            edits,
        );
    }
    // The bracket from the picked row's Track to its Reference Layers.
    let y_of = |layer: Uuid| centres.iter().find(|(l, _)| *l == layer).map(|(_, y)| *y);
    if let Some(row) = picked.and_then(|l| profile.rows.iter().find(|r| r.layer == l))
        && row.included
        && let Some(from) = y_of(row.layer)
    {
        let accent = Stroke::new(t.stroke.accent_line, t.color.accent.solid);
        let x = left - t.size.of(7.0);
        let painter = ui.painter();
        painter.circle_filled(pos2(x, from), t.size.of(3.0), t.color.accent.solid);
        let references = [row.top_reference, row.bottom_reference];
        for to in references.into_iter().flatten().filter_map(y_of) {
            painter.line_segment([pos2(x, from), pos2(x, to)], accent);
            painter.line_segment([pos2(x, to), pos2(left - t.size.of(1.0), to)], accent);
            let band = Rect::from_center_size(
                pos2(left + t.size.of(STACK) / 2.0, to),
                vec2(t.size.of(STACK), t.size.of(STRIP)),
            );
            painter.rect_stroke(band, 0.0, accent, StrokeKind::Outside);
        }
    }
}

/// The picked row of `profile`, by copper Layer: the one last clicked, else the first
/// included row with a solution.
pub(super) fn picked(profile: &ImpedanceProfile, view: &View) -> Option<Uuid> {
    view.profile_row
        .filter(|l| profile.rows.iter().any(|r| r.layer == *l))
        .or_else(|| {
            let covered = |r: &&ProfileRow| r.included && covered(r);
            profile.rows.iter().find(covered).map(|r| r.layer)
        })
}

/// Whether a row's stored solve has figures.
fn covered(row: &ProfileRow) -> bool {
    row.solved.as_ref().and_then(RowSolved::figures).is_some()
}

/// The Track or pair of a row on its strip, with the side copper of a coplanar kind.
fn tracks(ui: &Ui, strip: Rect, profile: &ImpedanceProfile, on: bool) {
    let t = ui.tokens();
    let painter = ui.painter();
    let n = if profile.kind.is_pair() { 2.0 } else { 1.0 };
    let (width, gap) = (t.size.of(12.0), t.size.of(7.0));
    let total = n * width + (n - 1.0) * gap;
    let mut x = strip.center().x - total / 2.0;
    if profile.kind.is_coplanar() {
        for (from, to) in [(strip.left(), x - gap), (x + total + gap, strip.right())] {
            let at = Rect::from_x_y_ranges(from..=to, strip.y_range());
            painter.rect_filled(at, 0.0, COPPER);
        }
    }
    for _ in 0..n as usize {
        let at = Rect::from_min_size(pos2(x, strip.top()), vec2(width, strip.height()));
        painter.rect_filled(at, 0.0, COPPER);
        if on {
            let stroke = Stroke::new(t.stroke.accent_line, t.color.accent.solid);
            painter.rect_stroke(at, 0.0, stroke, StrokeKind::Outside);
        }
        x += width + gap;
    }
}

pub(super) fn layer_name(pcb: &PcbDocument, layer: Uuid) -> String {
    pcb.layers()
        .layer(layer)
        .map(|l| crate::panels::layers::layer_name(pcb, l))
        .unwrap_or_default()
}

/// A row's fields on its band's line, the Layer's name `name_width` wide.
#[expect(clippy::too_many_arguments)]
fn fields(
    ui: &mut Ui,
    rect: Rect,
    layer: &str,
    name_width: f32,
    profile: &ImpedanceProfile,
    row: &ProfileRow,
    view: &mut View,
    edits: &mut Edits,
) {
    let t = ui.tokens();
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(("profile-fields", profile.uuid, row.layer))
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let ui = &mut child;
    let mut on = row.included;
    let tick = ui.add(widgets::checkbox(&mut on, ""));
    let label = tr!(
        "stackup-profile-include",
        layer = layer,
        name = profile.name.as_str()
    );
    tick.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, row.included, &label));
    if on != row.included {
        edits.set(Field::Included(profile.uuid, row.layer), json!(on));
    }
    let ink = if row.included {
        t.color.text.primary
    } else {
        t.color.text.muted
    };
    let (name, _) = ui.allocate_exact_size(vec2(name_width, t.ty.body.line), Sense::hover());
    ui.painter_at(name).text(
        name.left_center(),
        Align2::LEFT_CENTER,
        layer,
        t.ty.body.font_id(),
        ink,
    );
    if !row.included {
        ui.label(
            t.ty.small
                .rich(tr!("stackup-profile-not-included"))
                .color(t.color.text.muted),
        );
        return;
    }
    let figures = row.solved.as_ref().and_then(RowSolved::figures);
    let mut dims = vec![(Dim::Width, figures.and_then(|f| f.width), 64.0)];
    if profile.kind.is_pair() {
        dims.push((Dim::Gap, figures.and_then(|f| f.gap), 56.0));
    }
    if profile.kind.is_coplanar() {
        dims.push((Dim::SideGap, figures.and_then(|f| f.side_gap), 56.0));
    }
    for (dim, used, width) in dims {
        cell(
            ui,
            profile,
            row,
            layer,
            dim,
            used,
            t.size.of(width),
            view,
            edits,
        );
    }
    match &row.solved {
        Some(RowSolved::Figures(f)) => {
            let ohms = f.impedance as f64 / 1e3;
            let target = profile.target as f64 / 1e3;
            let text = format!("{ohms:.1} Ω");
            let z = ui.label(t.ty.numeric.rich(&text).color(t.color.text.primary));
            let name = tr!(
                "stackup-profile-impedance-of",
                name = profile.name.as_str(),
                layer = layer
            );
            z.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{name}: {text}")));
            let deviation = (ohms - target) / target * 100.0;
            if deviation.abs() >= 0.05 {
                let tolerance = f64::from(profile.tolerance) / 100.0;
                let ink = if deviation.abs() > tolerance {
                    t.color.error.text
                } else {
                    t.color.warning.text
                };
                let text = format!("{} %", signed(deviation));
                ui.label(t.ty.numeric_small.rich(text).color(ink));
            }
        }
        Some(RowSolved::NoSolution(none)) => {
            let text = match (&none.reachable, &none.reason) {
                (Some(range), _) => tr!(
                    "stackup-profile-no-solution-range",
                    low = format!("{:.1}", range.min as f64 / 1e3),
                    high = format!("{:.1}", range.max as f64 / 1e3)
                ),
                (None, Some(reason)) => {
                    tr!(
                        "stackup-profile-no-solution-reason",
                        reason = reason.as_str()
                    )
                }
                (None, None) => tr!("stackup-profile-no-solution"),
            };
            ui.label(t.ty.small.rich(text).color(t.color.warning.text));
        }
        None => {}
    }
}

/// One dimension of a row as a field: typed, held (a typed value of the solved
/// dimension, with a lock), or solved (the program's value in the solved style). An
/// untyped dimension the profile does not solve shows the value the solve used, from
/// the board-wide rules, as its hint.
#[expect(clippy::too_many_arguments)]
pub(super) fn cell(
    ui: &mut Ui,
    profile: &ImpedanceProfile,
    row: &ProfileRow,
    layer: &str,
    dim: Dim,
    used: Option<Nm>,
    width: f32,
    view: &mut View,
    edits: &mut Edits,
) {
    let t = ui.tokens();
    let solves = profile.solve == solve_of(dim);
    let typed = row.typed(solve_of(dim));
    let solved = solves && typed.is_none() && used.is_some();
    let hint = match (typed, used) {
        (Some(_), _) => String::new(),
        (None, Some(used)) => short_mm(used),
        (None, None) => tr!("stackup-profile-none"),
    };
    let what = match dim {
        Dim::Width => tr!("stackup-profile-width"),
        Dim::Gap => tr!("stackup-profile-gap"),
        Dim::SideGap => tr!("stackup-profile-side-gap"),
    };
    let label = tr!(
        "stackup-profile-dimension-of",
        name = profile.name.as_str(),
        layer = layer,
        dimension = what.as_str()
    );
    let look = Look {
        numeric: true,
        solved,
        width: Some(width),
        ..Default::default()
    };
    let stored = typed.map(|n| n.mm_exact()).unwrap_or_default();
    let field = Field::Row(profile.uuid, row.layer, dim);
    let response = view.styled(ui, field, &stored, &hint, &label, edits, look);
    if solves && typed.is_some() {
        let at = pos2(
            response.rect.right() - t.size.of(9.0),
            response.rect.center().y,
        );
        Glyph::Lock.paint(ui.painter(), at, t.color.text.muted);
        response.tooltip(tr!("stackup-profile-held", dimension = what.as_str()));
    } else if solved {
        response.tooltip(tr!("stackup-profile-solved", dimension = what.as_str()));
    }
}
