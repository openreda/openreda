//! A selected Tuning Pattern in Properties: the summary card of
//! the design notes. The
//! card names the Net the pattern is on, with its Layer (which can't be changed) and a
//! Locked mark, says its shape and what it adds, and has **Show in navigator**, which
//! opens the Board navigator at the pattern's row under what it tunes.
//!
//! Below them it holds the gauge of the member's figure now against the pattern's aim, so
//! one that has drifted can be seen,
//! with Update and Explode. The Shape and Aim sections are the Tuning Tool's own controls
//! ([`routing_tool::tuning`](super::routing_tool::tuning)), each change one
//! `pcb.tuning.set`; the Pattern section has the Net, the Layer, what it adds and Locked. A
//! locked pattern's controls are disabled.
//!
//! What it adds is the Board navigator's figure, the same `pcb.tuning.list` returns.

use std::sync::{Arc, Mutex};

use egui::Ui;
use reda_engine::model::{Project, Uuid};
use reda_engine::pcb::Copper;
use reda_engine::pcb::length::Meter;
use reda_engine::pcb::tuning::tool::{Placed, placed};
use serde_json::json;

use super::Out;
use super::routing_tool::{CardGauge, gauge_block, note, section, tuning};
use crate::panels::navigator::tuning::{adds_text, listing, shape_name};
use crate::pcb::gauge;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, BadgeTone, Status, Tooltip as _};

/// The last pattern read since the board changed, with its figures.
#[derive(Default)]
struct Read(Mutex<Option<(Uuid, Arc<Placed>)>>);

/// `pattern`'s figures now, measured once per change of the board.
fn figures(project: &Project, pattern: Uuid) -> Option<Arc<Placed>> {
    let pcb = project.pcb()?;
    let read = project.derived(pcb.uuid, Read::default);
    let mut last = read.0.lock().ok()?;
    if let Some((uuid, now)) = &*last
        && *uuid == pattern
    {
        return Some(now.clone());
    }
    let copper = Copper::of(project)?;
    let meter = Meter::new(pcb, &copper);
    let now = Arc::new(placed(pcb, &meter, pcb.tuning_pattern(pattern)?));
    *last = Some((pattern, now.clone()));
    Some(now)
}

/// Draws the card when exactly one Tuning Pattern is selected; returns what its links ask
/// for, or `None` when the selection is something else.
pub(super) fn show(ui: &mut Ui, shell: &Shell, project: &Project) -> Option<Vec<Out>> {
    let [uuid] = shell.selection().objects[..] else {
        return None;
    };
    let pcb = project.pcb()?;
    let pattern = pcb.tuning_pattern(uuid)?;
    let rows = listing(project);
    let row = rows.get(uuid)?;
    let units = super::units(shell);
    let now = figures(project, uuid)?;
    let figure = now.gauge.as_ref().map(|g| {
        let (passes, words) = gauge::words_to_aim(g, units);
        let view = gauge::view(g, units);
        CardGauge {
            view,
            passes,
            words,
        }
    });
    let layer = pcb
        .layers()
        .layer(pattern.layer)
        .map(|l| crate::panels::layers::layer_name(pcb, l))
        .unwrap_or_default();
    let drifted = figure.as_ref().is_some_and(|f| !f.passes);
    let mut out = Vec::new();
    egui::ScrollArea::vertical().show(ui, |ui| {
        let t = ui.tokens();
        ui.label(
            t.ty.body
                .rich(tr!("properties-tuning-title"))
                .color(t.color.text.muted),
        );
        widgets::summary_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    t.ty.body_strong
                        .rich(&row.net_name)
                        .color(t.color.text.primary),
                );
                ui.add(widgets::badge(&layer).tone(BadgeTone::Neutral))
                    .tooltip(tr!("properties-tuning-layer-tip"));
                if pattern.locked {
                    ui.add(widgets::badge(tr!("properties-tuning-locked")))
                        .tooltip(tr!("nav-pattern-locked-hint"));
                }
                if drifted {
                    let drifted = tr!("properties-tuning-drifted");
                    ui.add(widgets::badge(drifted).status(Status::Error))
                        .tooltip(tr!("properties-tuning-drifted-tip"));
                }
            });
            let shape = shape_name(pattern.shape);
            let adds = adds_text(&row.adds, units);
            ui.label(
                t.ty.body
                    .rich(tr!(
                        "properties-tuning-adds",
                        shape = shape.as_str(),
                        value = adds.as_str()
                    ))
                    .color(t.color.text.primary),
            );
            if let Some(figure) = &figure {
                gauge_block(ui, figure);
            }
            ui.horizontal_wrapped(|ui| {
                let update = widgets::button(tr!("nav-pattern-update"));
                let update = if drifted { update.primary() } else { update };
                let patterns = || json!({"patterns": [uuid]});
                if ui
                    .add_enabled(!pattern.locked, update)
                    .tooltip(tr!("properties-tuning-update-tip"))
                    .disabled_tooltip(tr!("nav-pattern-why-update"))
                    .clicked()
                {
                    out.push(Out::Run("pcb.tuning.update", patterns()));
                }
                let explode = widgets::button(tr!("nav-pattern-explode"));
                if ui
                    .add_enabled(!pattern.locked, explode)
                    .tooltip(tr!("properties-tuning-explode-tip"))
                    .disabled_tooltip(tr!("nav-pattern-why-explode"))
                    .clicked()
                {
                    out.push(Out::Run("pcb.tuning.explode", patterns()));
                }
            });
            // Opens the Board navigator at the pattern's row under what it tunes.
            if ui
                .add(widgets::link(tr!("properties-show-in-navigator")))
                .clicked()
            {
                out.push(Out::ShowInNavigator(
                    crate::panels::navigator::Row::Pattern(uuid),
                ));
            }
        });
        section(
            ui,
            tr!("properties-tuning-tool-tab-shape"),
            "pattern-shape",
            |ui| {
                tuning::pattern_shape(ui, shell, pattern, &mut out);
            },
        );
        section(
            ui,
            tr!("properties-tuning-tool-aim-section"),
            "pattern-aim",
            |ui| {
                tuning::pattern_aim(ui, shell, pattern, &now, &mut out);
            },
        );
        section(
            ui,
            tr!("properties-tuning-section"),
            "pattern-identity",
            |ui| {
                widgets::form(("tuning-pattern-properties", uuid)).show(ui, |ui| {
                    widgets::form_row(ui, tr!("properties-tuning-net"), |ui| {
                        ui.label(&row.net_name)
                    });
                    widgets::form_row(ui, tr!("properties-tuning-layer"), |ui| {
                        ui.label(&layer).tooltip(tr!("properties-tuning-layer-tip"))
                    });
                    widgets::form_row(ui, tr!("properties-tuning-adds-label"), |ui| {
                        ui.label(adds_text(&row.adds, units))
                    });
                });
                let mut locked = pattern.locked;
                let check = widgets::checkbox(&mut locked, tr!("properties-tuning-locked"));
                if ui.add(check).changed() {
                    out.push(Out::Run(
                        "pcb.lock",
                        json!({"objects": [uuid], "locked": locked}),
                    ));
                }
                if pattern.locked {
                    note(ui, tr!("nav-pattern-locked-hint"));
                }
            },
        );
    });
    Some(out)
}
