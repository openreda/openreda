//! The Multi-Track Tool in Properties (prototype
//! `props-tool-multi`, variants B and C).
//!
//! - **Head:** how many Tracks and their Layer, the Bundle's cross-section with the first
//!   width and spacing marked, and its Nets in order as a numbered legend. A Bundle has
//!   no live figures to meter, and no length gauge.
//! - **Spacing:** a typed spacing (`pcb.route.spacing`, which sets
//!   `pcb.route.bundle_spacing` to `user`) with a From Rule button (`Mod+B`), and the
//!   mode; a note names a gap raised to its Nets' clearance.
//! - **Width:** the width mode every Track follows (`pcb.route.width_mode`), and in `user`
//!   one typed width for every Track (`pcb.route.width`), clipped per Net and never
//!   written to the Nets.
//! - **Vias:** the pattern as tiles (`pcb.route.bundle_via_pattern`, `5`) and their size:
//!   one Via per Track, all of one size and type.
//!
//! In the compact layout the Bundle tab holds the drawing, legend, spacing and width; the
//! Routing tab the Vias. The obstacle mode, smoothing and corners are on the Routing Bar.

use egui::Ui;
use reda_engine::model::geom::Nm;
use reda_engine::pcb::route::WidthMode;
use reda_engine::pcb::route::bundle::sizing::SpacingMode;
use reda_engine::preferences::{BundleViaPattern, ToolLayout};
use serde_json::json;

use super::drawings::{self, Marks, XTrack};
use super::{
    Head, Out, compact, length_field, mode_dropdown, note, number, pattern_tiles, row, section,
};
use super::{summary, units};
use crate::pcb::route::bundle::sizing::BundleReadout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::widgets::Tooltip as _;
use crate::{tr, widgets};

/// The Tool's options in `layout`; returns what its edits ask for.
pub(super) fn show(ui: &mut Ui, shell: &Shell, layout: ToolLayout) -> Vec<Out> {
    let mut out = Vec::new();
    let readout = shell.router().bundle_readout(shell);
    let r = readout.as_ref();
    let head = head(shell, r);
    match layout {
        ToolLayout::Summary => summary(ui, head, |ui| {
            section(ui, tr!("properties-multi-tool-spacing"), "spacing", |ui| {
                spacing_rows(ui, shell, r, &mut out);
            });
            section(ui, tr!("properties-multi-tool-width"), "width", |ui| {
                width_rows(ui, shell, r, true, &mut out);
            });
            section(ui, tr!("properties-pair-tool-vias"), "vias", |ui| {
                vias(ui, shell, r, true, &mut out);
            });
        }),
        ToolLayout::Compact => {
            let tabs = [
                tr!("properties-multi-tool-tab-bundle"),
                tr!("properties-pair-tool-tab-routing"),
            ];
            compact(ui, "multi", head, &tabs, |ui, tab, drawing| match tab {
                0 => {
                    drawing(ui, true);
                    widgets::cell_heading(ui, tr!("properties-multi-tool-spacing"));
                    spacing_cells(ui, shell, r, &mut out);
                    widgets::cell_heading(ui, tr!("properties-multi-tool-width"));
                    width_rows(ui, shell, r, false, &mut out);
                }
                _ => {
                    widgets::cell_heading(ui, tr!("properties-pair-tool-vias"));
                    vias(ui, shell, r, false, &mut out);
                }
            });
        }
    }
    out
}

/// The Bundle's Track count and Layer, and its cross-section.
fn head<'a>(shell: &'a Shell, r: Option<&BundleReadout>) -> Head<'a> {
    let readout = r.cloned();
    let pcb = shell.engine().project().and_then(|p| p.pcb());
    let subject = r.zip(pcb).map(|(r, pcb)| {
        let layer = pcb
            .layers()
            .layer(r.layer)
            .map(|l| crate::pcb::layer_control::chip_name(pcb, l))
            .unwrap_or_default();
        (
            tr!("properties-multi-tool-tracks", count = r.nets.len() as i64),
            layer,
        )
    });
    let units = units(shell);
    let mm = |n: Nm| n.0 as f64 / 1e6;
    // Across the run, left first, once the order is known.
    let (tracks, spacing, marks) = match r {
        Some(r) => {
            let order: Vec<usize> = if r.order.len() == r.widths.len() {
                r.order.clone()
            } else {
                (0..r.widths.len()).collect()
            };
            let tracks: Vec<XTrack> = order
                .iter()
                .map(|&t| XTrack {
                    width: mm(r.widths[t]),
                    pair_with_next: false,
                })
                .collect();
            let marks = Marks {
                width: order
                    .first()
                    .map(|&t| number(r.widths[t], units))
                    .unwrap_or_default(),
                spacing: number(r.spacing, units),
                gap: String::new(),
            };
            (tracks, mm(r.spacing), marks)
        }
        None => (
            vec![
                XTrack {
                    width: 0.2,
                    pair_with_next: false,
                };
                4
            ],
            0.15,
            Marks::default(),
        ),
    };
    Head {
        tool: tr!("properties-multi-tool-title"),
        subject,
        idle: tr!("properties-multi-tool-idle"),
        figures: Vec::new(),
        // The Multi-Track Tool has no gauge.
        gauge: None,
        // The Nets in order under the drawing, inside the card (prototype B and C).
        drawing: Box::new(move |ui: &mut Ui, well: bool| {
            drawings::cross_section(ui, well, &tracks, spacing, 0.0, &marks);
            if let Some(r) = &readout {
                legend(ui, shell, r);
            }
        }),
    }
}

/// The Nets in order across the Bundle, numbered, in two columns.
fn legend(ui: &mut Ui, shell: &Shell, r: &BundleReadout) {
    let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
        return;
    };
    let t = ui.tokens();
    let order: Vec<usize> = if r.order.len() == r.nets.len() {
        r.order.clone()
    } else {
        (0..r.nets.len()).collect()
    };
    let names: Vec<String> = order
        .iter()
        .enumerate()
        .map(|(i, &k)| {
            let name = pcb.net(r.nets[k]).map(|n| n.name.as_str()).unwrap_or("");
            format!("{}  {name}", i + 1)
        })
        .collect();
    let half = names.len().div_ceil(2).max(1);
    ui.columns(2, |c| {
        for (i, name) in names.iter().enumerate() {
            let ui = &mut c[i / half];
            ui.label(t.ty.small.rich(name).color(t.color.text.primary));
        }
    });
}

/// The spacing's note, with a warning mark where a gap was raised.
fn spacing_note(ui: &mut Ui, shell: &Shell, r: Option<&BundleReadout>) {
    let text = spacing_note_text(shell, r);
    if r.is_none_or(|r| r.raised.is_empty()) {
        note(ui, text);
        return;
    }
    let t = ui.tokens();
    ui.horizontal_top(|ui| {
        ui.add(widgets::status_mark(widgets::Status::Warning));
        ui.add(egui::Label::new(t.ty.small.rich(text).color(t.color.text.primary)).wrap());
    });
}

/// What the spacing's note says: the gap raised to its Nets' clearance, where one is,
/// else where the spacing comes from.
fn spacing_note_text(shell: &Shell, r: Option<&BundleReadout>) -> String {
    let Some(r) = r else {
        return tr!("properties-multi-tool-spacing-rule");
    };
    if let Some(g) = r.raised.first()
        && let Some(pcb) = shell.engine().project().and_then(|p| p.pcb())
    {
        let name = |t: usize| {
            pcb.net(r.nets[t])
                .map(|n| n.name.clone())
                .unwrap_or_default()
        };
        return tr!(
            "properties-multi-tool-raised",
            left = name(g.left),
            right = name(g.right),
            gap = crate::pcb::view::format_length(g.gap, units(shell))
        );
    }
    match (r.picked, r.spacing_mode) {
        (true, _) => tr!("properties-multi-tool-spacing-picked"),
        (false, SpacingMode::Rule) => tr!("properties-multi-tool-spacing-rule"),
        (false, SpacingMode::User) => tr!("properties-multi-tool-spacing-user"),
    }
}

/// The typed spacing and its From Rule button, in `w`.
fn spacing_field(
    ui: &mut Ui,
    shell: &Shell,
    r: Option<&BundleReadout>,
    w: f32,
    out: &mut Vec<Out>,
) {
    let t = ui.tokens();
    let gap = t.space.gap;
    let button = widgets::button(tr!("properties-multi-tool-from-rule"));
    let room = (w - button.width(ui) - gap).max(t.size.of(60.0));
    length_field(
        ui,
        shell,
        "spacing",
        &tr!("properties-multi-tool-spacing"),
        r.map(|r| r.spacing),
        "pcb.route.spacing",
        "spacing",
        room,
        out,
    );
    let rule = r.is_none_or(|r| r.spacing_mode == SpacingMode::Rule && !r.picked);
    let clicked = ui
        .add(button.on(rule))
        .tooltip(tr!("properties-multi-tool-from-rule-hint"))
        .clicked();
    if clicked {
        out.push(Out::Run(
            "pcb.route.mode",
            json!({ "mode": "spacing_rule" }),
        ));
    }
}

/// The mode the spacing follows: `rule` or `user`. Picking `user` keeps the value shown.
fn spacing_mode(ui: &mut Ui, r: Option<&BundleReadout>, w: f32, out: &mut Vec<Out>) {
    let current = r.map_or(SpacingMode::Rule, |r| r.spacing_mode);
    let mut value = current;
    let options = [
        (SpacingMode::Rule, tr!("properties-multi-tool-mode-rule")),
        (SpacingMode::User, tr!("properties-multi-tool-mode-user")),
    ];
    let _ = w;
    let response = ui.add(widgets::segmented(&mut value, &options));
    crate::a11y::name(
        &response,
        egui::Role::RadioGroup,
        true,
        &tr!("properties-multi-tool-spacing-mode"),
        None,
        None,
    );
    if value != current {
        match value {
            SpacingMode::Rule => out.push(Out::Run(
                "pcb.route.mode",
                json!({ "mode": "spacing_rule" }),
            )),
            SpacingMode::User => {
                if let Some(r) = r {
                    out.push(Out::Run(
                        "pcb.route.spacing",
                        json!({ "spacing": r.spacing.0 }),
                    ));
                }
            }
        }
    }
}

/// The summary's spacing rows: the value with From Rule, then the mode, then the note.
fn spacing_rows(ui: &mut Ui, shell: &Shell, r: Option<&BundleReadout>, out: &mut Vec<Out>) {
    row(ui, &tr!("properties-multi-tool-spacing"), |ui, w| {
        spacing_field(ui, shell, r, w, out);
    });
    row(ui, &tr!("properties-multi-tool-mode"), |ui, w| {
        spacing_mode(ui, r, w, out);
    });
    spacing_note(ui, shell, r);
}

/// The compact layout's spacing: one wide cell named by where it comes from, with the
/// value and From Rule; typing is `user`, From Rule is `rule`.
fn spacing_cells(ui: &mut Ui, shell: &Shell, r: Option<&BundleReadout>, out: &mut Vec<Out>) {
    let name = match r.map(|r| (r.picked, r.spacing_mode)) {
        Some((true, _)) => tr!("properties-multi-tool-spacing-picked-name"),
        Some((false, SpacingMode::User)) => tr!("properties-multi-tool-spacing-user-name"),
        _ => tr!("properties-multi-tool-spacing-rule-name"),
    };
    let mut edits = Vec::new();
    widgets::cells(
        ui,
        vec![widgets::wide_cell(name, |ui: &mut Ui, w: f32| {
            ui.horizontal(|ui| spacing_field(ui, shell, r, w, &mut edits));
        })],
    );
    out.extend(edits);
    spacing_note(ui, shell, r);
}

/// The width mode every Track follows and, in `user`, the width typed for every Track.
fn width_rows(
    ui: &mut Ui,
    shell: &Shell,
    r: Option<&BundleReadout>,
    summary: bool,
    out: &mut Vec<Out>,
) {
    let router = shell.router();
    // `user` always: it is where one width for every Track is typed.
    let mut offered = router.bundle_width_modes(shell);
    if !offered.contains(&WidthMode::User) {
        offered.push(WidthMode::User);
    }
    let current = r.map_or(shell.preferences().pcb.route.width_mode, |r| r.width_mode);
    let label = tr!("properties-multi-tool-width-mode");
    let typed = |ui: &mut Ui, w: f32, out: &mut Vec<Out>| {
        let t = ui.tokens();
        length_field(
            ui,
            shell,
            "bundle-width",
            &tr!("properties-multi-tool-every-track"),
            r.map(|r| r.widths.iter().copied().max().unwrap_or_default()),
            "pcb.route.width",
            "width",
            w.min(t.size.of(110.0)),
            out,
        );
    };
    if summary {
        row(ui, &tr!("properties-multi-tool-width"), |ui, w| {
            mode_dropdown(
                ui,
                "bundle-width",
                &label,
                "pcb.route.width_mode",
                current,
                &offered,
                w,
                out,
            );
        });
        if current == WidthMode::User {
            row(ui, &tr!("properties-multi-tool-every-track"), |ui, w| {
                typed(ui, w, out)
            });
        }
    } else {
        let (mut picked, mut entered) = (Vec::new(), Vec::new());
        let mut cells = vec![widgets::cell(
            tr!("properties-multi-tool-width-from"),
            |ui: &mut Ui, w: f32| {
                mode_dropdown(
                    ui,
                    "bundle-width",
                    &label,
                    "pcb.route.width_mode",
                    current,
                    &offered,
                    w,
                    &mut picked,
                );
            },
        )];
        if current == WidthMode::User {
            cells.push(widgets::cell(
                tr!("properties-multi-tool-every-track"),
                |ui: &mut Ui, w: f32| typed(ui, w, &mut entered),
            ));
        }
        widgets::cells(ui, cells);
        out.extend(picked);
        out.extend(entered);
    }
    note(
        ui,
        if current == WidthMode::User {
            tr!("properties-multi-tool-width-user")
        } else {
            let layer = r
                .zip(shell.engine().project().and_then(|p| p.pcb()))
                .and_then(|(r, pcb)| {
                    let l = pcb.layers().layer(r.layer)?;
                    Some(crate::pcb::layer_control::chip_name(pcb, l))
                })
                .unwrap_or_default();
            tr!("properties-multi-tool-width-own", layer = layer)
        },
    );
}

/// The Via pattern's tiles and the Vias' size.
fn vias(ui: &mut Ui, shell: &Shell, r: Option<&BundleReadout>, summary: bool, out: &mut Vec<Out>) {
    let t = ui.tokens();
    let current = shell.preferences().pcb.route.bundle_via_pattern;
    let options = [
        (
            BundleViaPattern::SideBySide,
            tr!("pref-pcb-route-bundle-via-pattern-side-by-side"),
            drawings::bundle_side_by_side as widgets::TilePaint,
        ),
        (
            BundleViaPattern::Staggered,
            tr!("pref-pcb-route-bundle-via-pattern-staggered"),
            drawings::bundle_staggered as widgets::TilePaint,
        ),
        (
            BundleViaPattern::DiagonalLeft,
            tr!("pref-pcb-route-bundle-via-pattern-diagonal-left"),
            drawings::bundle_diagonal_left as widgets::TilePaint,
        ),
        (
            BundleViaPattern::DiagonalRight,
            tr!("pref-pcb-route-bundle-via-pattern-diagonal-right"),
            drawings::bundle_diagonal_right as widgets::TilePaint,
        ),
    ];
    let chosen = options
        .iter()
        .find(|(v, _, _)| *v == current)
        .map(|(_, name, _)| name.clone())
        .unwrap_or_default();
    // Four tiles leave no room for captions under them: the chosen one is named above.
    let label = format!("{} · {chosen}", tr!("properties-pair-tool-pattern"));
    ui.label(t.ty.small.rich(label).color(t.color.text.muted));
    let w = ui.available_width();
    pattern_tiles(
        ui,
        "pcb.route.bundle_via_pattern",
        current,
        &options,
        false,
        w,
        out,
    );
    let units = units(shell);
    let size = r.and_then(|r| r.via).map_or_else(
        || tr!("properties-pair-tool-via-size-none"),
        |(diameter, hole)| {
            format!(
                "{} / {}",
                number(diameter, units),
                crate::pcb::view::format_length(hole, units)
            )
        },
    );
    if summary {
        row(ui, &tr!("properties-pair-tool-via-size"), |ui, _| {
            ui.label(size);
        });
        note(ui, tr!("properties-multi-tool-vias-note"));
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
