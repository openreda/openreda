//! A selected Differential Pair in Properties: the summary card of
//! the design notes. The card
//! names the pair with its origin, marks a pair that is incomplete or holds locked copper,
//! and gives its uncoupled length and skew against their limits, the figures of the
//! Board navigator's row ([`reda_engine::pcb::diff_pair::list`]) drawn as the Differential
//! Pair Tool's Properties draw them. The Pair section holds the name, the two Nets, Swap
//! polarity and Remove. A pair from the schematic is changed there and Synced, so on
//! one the name, Swap polarity and Remove are disabled, each saying why.
//!
//! Under the card, a section per Matched Group the pair is in, with each limit the group
//! sets, its source and the margin ([`super::member_groups`]).

use std::sync::{Arc, Mutex};

use egui::Ui;
use reda_engine::model::{DiffPair, Member, MemberKind, PcbDocument, Project, Uuid};
use reda_engine::pcb::Copper;
use reda_engine::pcb::diff_pair::list::{self, PairRow};
use reda_engine::pcb::length::Meter;
use serde_json::json;

use super::routing_tool::pair::meters;
use super::{Out, text_field};
use crate::pcb::route::pair::PairReadout;
use crate::properties::Shared;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, BadgeTone, Status, Tooltip as _};

/// The last pair read since the board changed, with its figures.
#[derive(Default)]
struct Read(Mutex<Option<Arc<PairRow>>>);

/// `pair`'s row of the Board navigator, measured once per change of the board.
fn row(project: &Project, pcb: &PcbDocument, pair: &DiffPair) -> Option<Arc<PairRow>> {
    let read = project.derived(pcb.uuid, Read::default);
    let mut last = read.0.lock().ok()?;
    if let Some(row) = last.as_ref().filter(|r| r.id() == pair.uuid) {
        return Some(row.clone());
    }
    let copper = Copper::of(project)?;
    let row = Arc::new(list::pair(pcb, &Meter::new(pcb, &copper), pair)?);
    *last = Some(row.clone());
    Some(row)
}

/// Whether any Track, Via or Tuning Pattern of the pair is locked, which Retrace leaves
/// as it is.
fn holds_locked(pcb: &PcbDocument, pair: &DiffPair, row: &PairRow) -> bool {
    let own = |net: Option<Uuid>| net == Some(pair.positive) || net == Some(pair.negative);
    pcb.tracks().any(|t| t.locked && own(t.net))
        || pcb.vias().any(|v| v.locked && own(v.net))
        || (row.tuning.iter()).any(|t| pcb.tuning_pattern(*t).is_some_and(|t| t.locked))
}

/// Draws the card when exactly one Differential Pair is selected; returns what its edits
/// ask for, or `None` when the selection is something else.
pub(super) fn show(ui: &mut Ui, shell: &Shell, project: &Project) -> Option<Vec<Out>> {
    let [uuid] = shell.selection().objects[..] else {
        return None;
    };
    let pcb = project.pcb()?;
    let pair = pcb.diff_pair(uuid)?;
    let row = row(project, pcb, pair);
    let units = super::units(shell);
    let mut out = Vec::new();
    egui::ScrollArea::vertical().show(ui, |ui| {
        let t = ui.tokens();
        ui.label(
            t.ty.body
                .rich(tr!("properties-diff-pair-title"))
                .color(t.color.text.muted),
        );
        widgets::summary_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    t.ty.body_strong
                        .rich(&pair.name)
                        .color(t.color.text.primary),
                );
                origin_badge(ui, pair);
                if let Some(row) = &row {
                    condition_badges(ui, pcb, pair, row);
                }
            });
            if let Some(row) = &row {
                for figure in meters(&PairReadout::of(row), units) {
                    widgets::meter_block(ui, &figure.error_over());
                }
            }
            // Opens the Board navigator in Pairs mode at this pair's row.
            if ui
                .add(widgets::link(tr!("properties-show-in-navigator")))
                .clicked()
            {
                out.push(Out::ShowInNavigator(crate::panels::navigator::Row::Pair(
                    pair.uuid,
                )));
            }
        });
        let member = Member {
            kind: MemberKind::DiffPair,
            id: pair.uuid,
        };
        super::member_groups::sections(ui, project, member, &mut out);
        widgets::section(tr!("properties-diff-pair-section"))
            .default_open(true)
            .show(ui, |ui| identity(ui, pcb, pair, &mut out));
    });
    Some(out)
}

fn origin_badge(ui: &mut Ui, pair: &DiffPair) {
    let (text, tone, tip) = if pair.from_schematic() {
        (
            tr!("properties-diff-pair-origin-schematic"),
            BadgeTone::Neutral,
            tr!("properties-diff-pair-origin-schematic-tip"),
        )
    } else {
        (
            tr!("properties-diff-pair-origin-board"),
            BadgeTone::Accent,
            tr!("properties-diff-pair-origin-board-tip"),
        )
    };
    ui.add(widgets::badge(text).tone(tone)).tooltip(tip);
}

/// What is incomplete or locked about the pair, as badges.
fn condition_badges(ui: &mut Ui, pcb: &PcbDocument, pair: &DiffPair, row: &PairRow) {
    if row.report.lengths.incomplete {
        let text = tr!("properties-diff-pair-incomplete");
        ui.add(widgets::badge(text).status(Status::Warning))
            .tooltip(tr!("properties-diff-pair-incomplete-tip"));
    }
    if holds_locked(pcb, pair, row) {
        ui.add(widgets::badge(tr!("properties-diff-pair-locked")))
            .tooltip(tr!("properties-diff-pair-locked-tip"));
    }
}

fn net_name(pcb: &PcbDocument, net: Uuid) -> String {
    pcb.net(net).map_or_else(String::new, |n| n.name.clone())
}

/// The name, the two Nets, and Swap polarity and Remove.
fn identity(ui: &mut Ui, pcb: &PcbDocument, pair: &DiffPair, out: &mut Vec<Out>) {
    let own = !pair.from_schematic();
    widgets::form(("diff-pair-properties", pair.uuid)).show(ui, |ui| {
        let key = format!("diff-pair-name-{}", pair.uuid);
        let label = tr!("properties-diff-pair-name");
        let shown = Shared::Same(pair.name.clone());
        if let Some(text) = text_field(ui, &key, &label, &shown, own) {
            out.push(Out::Run(
                "pcb.diff_pair.set",
                json!({"pair": pair.uuid, "name": text.trim()}),
            ));
        }
        ui.end_row();
        for (label, net) in [
            (tr!("properties-diff-pair-positive"), pair.positive),
            (tr!("properties-diff-pair-negative"), pair.negative),
        ] {
            widgets::form_row(ui, label, |ui| ui.label(net_name(pcb, net)));
            ui.end_row();
        }
    });
    ui.horizontal_wrapped(|ui| {
        let swap = ui
            .add_enabled(own, widgets::button(tr!("properties-diff-pair-swap")))
            .disabled_tooltip(tr!("properties-diff-pair-why-swap"));
        if swap.clicked() {
            out.push(Out::Run(
                "pcb.diff_pair.swap_polarity",
                json!({"pair": pair.uuid}),
            ));
        }
        let remove = ui
            .add_enabled(
                own,
                widgets::button(tr!("properties-diff-pair-remove")).danger(),
            )
            .disabled_tooltip(tr!("properties-diff-pair-why-remove"));
        if remove.clicked() {
            out.push(Out::Run(
                "pcb.diff_pair.remove",
                json!({"pairs": [pair.uuid]}),
            ));
        }
    });
    if !own {
        note(ui, tr!("properties-diff-pair-schematic-note"));
    }
}

/// A line of small text after a status mark: why the controls above are off.
fn note(ui: &mut Ui, text: String) {
    let t = ui.tokens();
    ui.horizontal_top(|ui| {
        ui.add(widgets::status_mark(Status::Off));
        ui.add(egui::Label::new(t.ty.small.rich(text).color(t.color.text.primary)).wrap());
    });
}
