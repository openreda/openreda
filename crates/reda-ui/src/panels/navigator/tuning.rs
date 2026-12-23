//! Tuning Patterns in the Board navigator:
//! a pattern has no mode of its own, so it is a child row under every owner it tunes: its
//! Net in Nets mode, its pair in Pairs mode and each Signal Path whose copper it sits on.
//! Each row is a view of the one object: it shows the shape, what it adds and a locked
//! mark, a click acts on the pattern, and its context menu runs the pattern Commands that
//! exist.
//!
//! The rows are [`reda_engine::pcb::tuning::list`]'s, the same `pcb.tuning.list` returns,
//! built from the committed board once per change of it ([`listing`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use egui::{Align, Role, Ui, WidgetInfo};
use reda_engine::model::{Measurement, PcbDocument, Project, TuningShape, Uuid};
use reda_engine::pcb::Copper;
use reda_engine::pcb::length::Meter;
use reda_engine::pcb::tuning::list::{PatternRow, nets_of};
use reda_engine::preferences::Units;
use serde_json::json;

use super::cells::delay;
use super::rows::Target;
use super::{Look, Out};
use crate::pcb::view::format_length;
use crate::selection::Selection;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Glyph, Tooltip as _};

/// Every pattern's row, built once per change of the board, with the patterns each Net
/// lists in Nets mode.
#[derive(Default)]
pub struct Listing {
    pub rows: Vec<PatternRow>,
    /// Each Net's patterns, as indices into `rows`.
    by_net: BTreeMap<Uuid, Vec<usize>>,
}

impl Listing {
    fn new(pcb: &PcbDocument, rows: Vec<PatternRow>) -> Listing {
        let mut by_net: BTreeMap<Uuid, Vec<usize>> = BTreeMap::new();
        for (i, row) in rows.iter().enumerate() {
            for net in pcb.tuning_pattern(row.id).map(nets_of).unwrap_or_default() {
                by_net.entry(net).or_default().push(i);
            }
        }
        Listing { rows, by_net }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn get(&self, pattern: Uuid) -> Option<&PatternRow> {
        self.rows.iter().find(|r| r.id == pattern)
    }

    /// The rows of `patterns`, in the listing's order.
    pub fn of(&self, patterns: &[Uuid]) -> Vec<&PatternRow> {
        self.rows
            .iter()
            .filter(|r| patterns.contains(&r.id))
            .collect()
    }

    /// The patterns listed under Net `net` in Nets mode.
    pub fn on_net(&self, net: Uuid) -> Vec<&PatternRow> {
        self.by_net
            .get(&net)
            .map(|rows| rows.iter().map(|i| &self.rows[*i]).collect())
            .unwrap_or_default()
    }
}

/// `project`'s patterns, as `pcb.tuning.list` gives them, from the committed board.
pub fn listing(project: &Project) -> Arc<Listing> {
    let Some(pcb) = project.pcb() else {
        return Arc::default();
    };
    project.derived(pcb.uuid, || {
        let Some(copper) = Copper::of(project) else {
            return Listing::default();
        };
        let meter = Meter::new(pcb, &copper);
        Listing::new(pcb, reda_engine::pcb::tuning::list::patterns(pcb, &meter))
    })
}

/// What the viewer asked of pattern rows: the pattern selected when last drawn, and the
/// one to scroll to.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub selected: Option<Uuid>,
    pub scroll_to: Option<Uuid>,
    /// Show in navigator: the pattern to show.
    pub show: Option<Uuid>,
}

/// The pattern the selection holds alone, if it does.
pub(super) fn selected(selection: &Selection, pcb: &PcbDocument) -> Option<Uuid> {
    match selection.objects[..] {
        [one] if pcb.tuning_pattern(one).is_some() => Some(one),
        _ => None,
    }
}

/// The shape's name.
pub fn shape_name(shape: TuningShape) -> String {
    match shape {
        TuningShape::Accordion => tr!("tuning-shape-accordion"),
        TuningShape::Trombone => tr!("tuning-shape-trombone"),
        TuningShape::Sawtooth => tr!("tuning-shape-sawtooth"),
    }
}

/// What a pattern adds, as text: `+6 mm`, or `+12.3 ps` where it tunes in time.
pub fn adds_text(adds: &Measurement, units: Units) -> String {
    match *adds {
        Measurement::Delay(fs) => format!("+{}", delay(fs.max(0).unsigned_abs())),
        Measurement::Length(n) => format!("+{}", format_length(n, units)),
        ref other => crate::messages::measurement(other),
    }
}

/// Where a mode's table puts a pattern row's cells after the lock mark and the shape.
#[derive(Clone, Copy)]
pub(super) struct Cells {
    /// Whether the third column names the row's kind, as a chain row's does.
    pub kind: bool,
    /// The empty cells before the one that holds what it adds.
    pub before: usize,
    /// The empty cells after it.
    pub after: usize,
}

/// The child rows of `patterns` under the row named `owner`. Returns the row clicked.
#[allow(clippy::too_many_arguments)]
pub(super) fn rows(
    table: &mut widgets::TableBody<'_>,
    patterns: &[&PatternRow],
    owner: &str,
    layout: Cells,
    selection: &Selection,
    look: Look,
    view: &mut View,
    out: &mut Vec<Out>,
) -> Option<Target> {
    let mut clicked = None;
    for row in patterns {
        let shape = shape_name(row.shape);
        let name = tr!("nav-pattern", shape = shape.as_str(), owner = owner);
        let selected = selection.objects.contains(&row.id);
        let response = table.row_with(look.row(selected), |cells| {
            cells.ui(|ui| lock_mark(ui, row.locked, &name));
            cells.ui(|ui| {
                ui.add_space(widgets::TREE_INDENT);
                ui.label(shape.as_str());
            });
            if layout.kind {
                cells.muted(tr!("nav-pattern-kind"));
            }
            for _ in 0..layout.before {
                cells.empty();
            }
            let adds = adds_text(&row.adds, look.units);
            let label = tr!(
                "nav-pattern-adds",
                pattern = name.as_str(),
                value = adds.as_str()
            );
            super::readout(cells, &adds, &label);
            for _ in 0..layout.after {
                cells.empty();
            }
        });
        super::name_row(&response, selected, &name);
        if view.scroll_to == Some(row.id) {
            response.scroll_to_me(Some(Align::Center));
            view.scroll_to = None;
        }
        if response.clicked() {
            clicked = Some(Target::Object(row.id));
        }
        context_menu(&response, row, out);
    }
    clicked
}

/// The locked mark: a lock while the pattern is locked, else a blank of the same size.
fn lock_mark(ui: &mut Ui, locked: bool, pattern: &str) {
    if !locked {
        ui.allocate_exact_size(egui::Vec2::splat(widgets::glyph::BOX), egui::Sense::hover());
        return;
    }
    let ink = ui.tokens().color.text.muted;
    let mark = ui.add(widgets::glyph(Glyph::Lock).color(ink));
    let label = tr!("nav-pattern-locked", pattern = pattern);
    mark.widget_info(|| WidgetInfo::labeled(Role::Group, true, &label));
    mark.tooltip(tr!("nav-pattern-locked-hint"));
}

/// The row's context menu: Update (`pcb.tuning.update`), Explode (`pcb.tuning.explode`) and
/// Remove (`pcb.tuning.delete`), each disabled on a locked pattern, saying why.
fn context_menu(response: &egui::Response, row: &PatternRow, out: &mut Vec<Out>) {
    widgets::row_context_menu(response, |ui| {
        for (id, name, why) in [
            (
                "pcb.tuning.update",
                tr!("nav-pattern-update"),
                tr!("nav-pattern-why-update"),
            ),
            (
                "pcb.tuning.explode",
                tr!("nav-pattern-explode"),
                tr!("nav-pattern-why-explode"),
            ),
            (
                "pcb.tuning.delete",
                tr!("nav-pattern-remove"),
                tr!("nav-pattern-why-remove"),
            ),
        ] {
            let item = ui
                .add_enabled(!row.locked, widgets::menu_item(name))
                .disabled_tooltip(why);
            if item.clicked() {
                out.push(Out::Run(id.to_owned(), json!({"patterns": [row.id]})));
            }
        }
    });
}

/// Where Show in navigator and a selection on the canvas find a pattern: the owners
/// whose rows must open in each mode.
pub(super) struct Owners {
    pub nets: Vec<Uuid>,
    pub pair: Option<Uuid>,
    pub paths: BTreeSet<Uuid>,
}

pub(super) fn owners(pcb: &PcbDocument, row: &PatternRow) -> Owners {
    Owners {
        nets: pcb.tuning_pattern(row.id).map(nets_of).unwrap_or_default(),
        pair: row.pair,
        paths: row.paths.iter().copied().collect(),
    }
}
