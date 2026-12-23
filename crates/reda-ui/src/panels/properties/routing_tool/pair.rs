//! The Differential Pair Tool in Properties (prototype `props-tool-pair`, variants B and C).
//!
//! - **Head:** the pair and its Layer, its cross-section with the width and gap marked,
//!   and while a pair is in flight its uncoupled length and skew against their limits,
//!   the figures the Routing Bar shows ([`crate::pcb::route::pair::PairReadout`]).
//! - **Width and gap:** each a typed value (`pcb.route.width`, `pcb.route.gap`, clipped to
//!   the rule with a note) and its mode (`pcb.route.pair_width_mode`,
//!   `pcb.route.pair_gap_mode`), with the rule's limits on the route's Layer.
//! - **Vias:** the pattern as tiles (`pcb.route.pair_via_pattern`) and both Vias' size.
//! - **Splitting** round obstacles the pair can't push (`pcb.route.pair_split`).
//!
//! In the compact layout the Pair tab holds the drawing, width, gap and the Vias, as in
//! the prototype; the Routing tab splitting, the one routing setting left in Properties
//! (the obstacle mode, smoothing and corners are on the Routing Bar).

use egui::Ui;
use reda_engine::model::geom::Nm;
use reda_engine::pcb::rules::SizeRange;
use reda_engine::preferences::{PairViaPattern, ToolLayout, Units};

use super::drawings::{self, Marks, XTrack};
use super::{
    Head, Out, card_gauge, check, compact, length_field, mode_dropdown, note, pattern_tiles,
    section,
};
use super::{number, row, summary, units};
use crate::pcb::route::pair::{Dimension, PairPreview, PairReadout};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::{tr, widgets};

/// The Tool's options in `layout`; returns what its edits ask for.
pub(super) fn show(ui: &mut Ui, shell: &Shell, layout: ToolLayout) -> Vec<Out> {
    let mut out = Vec::new();
    let preview = shell.router().pair_preview();
    let head = head(shell, preview.as_ref());
    match layout {
        ToolLayout::Summary => summary(ui, head, |ui| {
            let w = ui.available_width();
            section(
                ui,
                tr!("properties-pair-tool-width-gap"),
                "width-gap",
                |ui| {
                    width_gap_rows(ui, shell, preview.as_ref(), &mut out);
                    if let Some(text) = limits_note(shell) {
                        note(ui, text);
                    }
                },
            );
            section(ui, tr!("properties-pair-tool-vias"), "vias", |ui| {
                vias(ui, shell, true, w, &mut out);
            });
            section(
                ui,
                tr!("properties-pair-tool-obstacles"),
                "obstacles",
                |ui| {
                    split(ui, shell, &mut out);
                },
            );
        }),
        ToolLayout::Compact => {
            let tabs = [
                tr!("properties-pair-tool-tab-pair"),
                tr!("properties-pair-tool-tab-routing"),
            ];
            compact(ui, "pair", head, &tabs, |ui, tab, drawing| match tab {
                0 => {
                    let w = ui.available_width();
                    drawing(ui, true);
                    width_gap_cells(ui, shell, preview.as_ref(), &mut out);
                    widgets::cell_heading(ui, tr!("properties-pair-tool-vias"));
                    vias(ui, shell, false, w, &mut out);
                }
                _ => {
                    widgets::cell_heading(ui, tr!("properties-pair-tool-obstacles"));
                    split(ui, shell, &mut out);
                }
            });
        }
    }
    out
}

/// The pair and its Layer, its cross-section and its running figures.
fn head<'a>(shell: &'a Shell, preview: Option<&PairPreview>) -> Head<'a> {
    let pcb = shell.engine().project().and_then(|p| p.pcb());
    let subject = preview.zip(pcb).map(|(p, pcb)| {
        let name = pcb
            .diff_pair(p.pair)
            .map(|d| d.name.clone())
            .unwrap_or_default();
        let layer = pcb
            .layers()
            .layer(p.layer)
            .map(|l| crate::pcb::layer_control::chip_name(pcb, l))
            .unwrap_or_default();
        (name, layer)
    });
    let units = units(shell);
    let number = |n: Nm| number(n, units);
    let sizes = preview.map(|p| (p.width, p.gap));
    let marks = sizes.map_or_else(Marks::default, |(w, g)| Marks {
        width: number(w),
        spacing: String::new(),
        gap: number(g),
    });
    let mm = |n: Nm| n.0 as f64 / 1e6;
    // With nothing in flight the drawing is a pair at a gap of three quarters its width.
    let (width, gap) = sizes.map_or((0.2, 0.15), |(w, g)| (mm(w), mm(g)));
    Head {
        tool: tr!("properties-pair-tool-title"),
        subject,
        idle: tr!("properties-pair-tool-idle"),
        figures: figures(shell),
        // The narrow gauge whenever the Routing Bar docks one.
        gauge: card_gauge(shell),
        drawing: Box::new(move |ui: &mut Ui, well: bool| {
            let tracks = [
                XTrack {
                    width,
                    pair_with_next: true,
                },
                XTrack {
                    width,
                    pair_with_next: false,
                },
            ];
            drawings::cross_section(ui, well, &tracks, 0.0, gap, &marks);
        }),
    }
}

/// The uncoupled length and the skew against their limits, as the Routing Bar has them.
fn figures(shell: &Shell) -> Vec<widgets::MeterFigure> {
    shell
        .router()
        .pair_readout()
        .map_or_else(Vec::new, |r| meters(r, units(shell)).into())
}

/// `r`'s uncoupled length and skew against their limits, as meters: a pair's in flight
/// here, a selected pair's on its card.
pub(in crate::panels::properties) fn meters(
    r: &PairReadout,
    units: Units,
) -> [widgets::MeterFigure; 2] {
    let number = |v: i64, time: bool| crate::pcb::gauge::number(v, time, units).0;
    let full = |v: i64, time: bool| crate::pcb::gauge::figure(v, time, units);
    let share = |v: i64, max: i64| (max > 0).then(|| v as f32 / max as f32);
    let mut uncoupled = widgets::meter_figure(
        tr!("route-bar-uncoupled"),
        match r.uncoupled_max {
            Some(_) => number(r.uncoupled.0, false),
            None => full(r.uncoupled.0, false),
        },
    );
    if let Some(max) = r.uncoupled_max {
        uncoupled = uncoupled.limit(full(max.0, false), share(r.uncoupled.0, max.0));
    }
    let mut skew = widgets::meter_figure(
        tr!("route-bar-skew"),
        match (r.skew, r.skew_max) {
            (Some(v), Some(_)) => number(v, r.skew_time),
            (Some(v), None) => full(v, r.skew_time),
            (None, _) => tr!("gauge-unknown"),
        },
    );
    if let Some(max) = r.skew_max {
        skew = skew.limit(full(max, r.skew_time), r.skew.and_then(|v| share(v, max)));
    }
    [uncoupled, skew]
}

/// What `d` is for the pair in flight, with its name, its mode's Preference and Command.
struct Sized {
    d: Dimension,
    label: String,
    mode_label: String,
    key: &'static str,
    command: &'static str,
    param: &'static str,
}

fn dimensions() -> [Sized; 2] {
    [
        Sized {
            d: Dimension::Width,
            label: tr!("properties-pair-tool-width"),
            mode_label: tr!("properties-pair-tool-width-mode"),
            key: "pcb.route.pair_width_mode",
            command: "pcb.route.width",
            param: "width",
        },
        Sized {
            d: Dimension::Gap,
            label: tr!("properties-pair-tool-gap"),
            mode_label: tr!("properties-pair-tool-gap-mode"),
            key: "pcb.route.pair_gap_mode",
            command: "pcb.route.gap",
            param: "gap",
        },
    ]
}

fn value(preview: Option<&PairPreview>, d: Dimension) -> Option<Nm> {
    preview.map(|p| match d {
        Dimension::Width => p.width,
        Dimension::Gap => p.gap,
    })
}

/// The typed value and its mode beside it, in `w`.
fn value_and_mode(
    ui: &mut Ui,
    shell: &Shell,
    preview: Option<&PairPreview>,
    s: &Sized,
    w: f32,
    out: &mut Vec<Out>,
) {
    let t = ui.tokens();
    let gap = t.space.gap;
    let mode_w = (w * 0.44).min(t.size.of(MODE_WIDTH));
    let salt = s.param;
    length_field(
        ui,
        shell,
        salt,
        &s.label,
        value(preview, s.d),
        s.command,
        s.param,
        w - mode_w - gap,
        out,
    );
    mode(ui, shell, s, mode_w, out);
}

/// The width of a mode drop-down beside its value, at the default text size.
const MODE_WIDTH: f32 = 84.0;

fn mode(ui: &mut Ui, shell: &Shell, s: &Sized, w: f32, out: &mut Vec<Out>) {
    let router = shell.router();
    let offered = router.pair_modes_offered(shell, s.d);
    let current = router.pair_mode(shell, s.d);
    mode_dropdown(ui, s.param, &s.mode_label, s.key, current, &offered, w, out);
}

/// The summary's rows: each value and its mode on one line.
fn width_gap_rows(ui: &mut Ui, shell: &Shell, preview: Option<&PairPreview>, out: &mut Vec<Out>) {
    for s in dimensions() {
        row(ui, &s.label, |ui, w| {
            value_and_mode(ui, shell, preview, &s, w, out)
        });
    }
}

/// The compact layout's cells: each value with its limits, and its mode beside it.
fn width_gap_cells(ui: &mut Ui, shell: &Shell, preview: Option<&PairPreview>, out: &mut Vec<Out>) {
    let router = shell.router();
    for s in dimensions() {
        let name = match router.pair_range(shell, s.d) {
            Some(range) => format!("{} · {}", s.label, range_text(shell, &range)),
            None => s.label.clone(),
        };
        let from = tr!("properties-pair-tool-from", what = s.label.as_str());
        // Each cell collects its own edits: both are drawn by one call.
        let (mut typed, mut picked) = (Vec::new(), Vec::new());
        let value_cell = widgets::cell(name, |ui: &mut Ui, w: f32| {
            let v = value(preview, s.d);
            length_field(
                ui, shell, s.param, &s.label, v, s.command, s.param, w, &mut typed,
            );
        });
        let mode_cell = widgets::cell(from, |ui: &mut Ui, w: f32| {
            mode(ui, shell, &s, w, &mut picked);
        });
        widgets::cells(ui, vec![value_cell, mode_cell]);
        out.extend(typed);
        out.extend(picked);
    }
}

/// `min – max` of a range in the panel's units; an unset end is left open.
fn range_text(shell: &Shell, range: &SizeRange) -> String {
    let units = units(shell);
    let n = |v: Option<Nm>| v.map(|v| number(v, units)).unwrap_or_default();
    format!("{} – {}", n(range.min), n(range.max))
}

/// The limits under the summary's rows, while a pair is in flight.
fn limits_note(shell: &Shell) -> Option<String> {
    let router = shell.router();
    let width = router.pair_range(shell, Dimension::Width)?;
    let gap = router.pair_range(shell, Dimension::Gap)?;
    let unit = match units(shell) {
        reda_engine::preferences::Units::Mm => "mm",
        reda_engine::preferences::Units::Mil => "mil",
    };
    Some(tr!(
        "properties-pair-tool-limits",
        width = range_text(shell, &width),
        gap = range_text(shell, &gap),
        unit = unit
    ))
}

/// The Via pattern's tiles and both Vias' size.
fn vias(ui: &mut Ui, shell: &Shell, summary: bool, w: f32, out: &mut Vec<Out>) {
    let t = ui.tokens();
    let current = shell.preferences().pcb.route.pair_via_pattern;
    let options = [
        (
            PairViaPattern::SideBySide,
            tr!("pref-pcb-route-pair-via-pattern-side-by-side"),
            drawings::pair_side_by_side as widgets::TilePaint,
        ),
        (
            PairViaPattern::Staggered,
            tr!("pref-pcb-route-pair-via-pattern-staggered"),
            drawings::pair_staggered as widgets::TilePaint,
        ),
    ];
    let chosen = options
        .iter()
        .find(|(v, _, _)| *v == current)
        .map(|(_, name, _)| name.clone())
        .unwrap_or_default();
    let label = if summary {
        tr!("properties-pair-tool-pattern")
    } else {
        format!("{} · {chosen}", tr!("properties-pair-tool-pattern"))
    };
    ui.label(t.ty.small.rich(label).color(t.color.text.muted));
    pattern_tiles(
        ui,
        "pcb.route.pair_via_pattern",
        current,
        &options,
        summary,
        w,
        out,
    );
    let size = shell.router().pair_via_size(shell).map(|(diameter, hole)| {
        let units = units(shell);
        let d = number(diameter, units);
        format!("{d} / {}", crate::pcb::view::format_length(hole, units))
    });
    let size = size.unwrap_or_else(|| tr!("properties-pair-tool-via-size-none"));
    if summary {
        row(ui, &tr!("properties-pair-tool-via-size"), |ui, _| {
            ui.label(size);
        });
        note(ui, tr!("properties-pair-tool-vias-note"));
    } else {
        widgets::cells(
            ui,
            vec![widgets::cell(
                tr!("properties-pair-tool-via-size"),
                move |ui: &mut Ui, _| {
                    ui.label(size);
                },
            )],
        );
    }
}

/// Splitting round obstacles the pair can't push.
fn split(ui: &mut Ui, shell: &Shell, out: &mut Vec<Out>) {
    let on = shell.preferences().pcb.route.pair_split;
    check(
        ui,
        "pcb.route.pair_split",
        on,
        tr!("properties-pair-tool-split"),
        out,
    );
}
