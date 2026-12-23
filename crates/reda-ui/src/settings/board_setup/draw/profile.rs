//! The Impedance Profile of a Track width or pair record on the rule pages:
//! the drop-down that gives
//! the record one or clears it, and the solved values shown in place of typed ones.

use egui::{Role, Ui, WidgetInfo};
use reda_engine::model::{PcbDocument, RuleKind};
use reda_engine::pcb::impedance::rules::named;

use super::super::model::profile::{Solved, short};
use super::super::model::{BoardSetupDraft, RecordKey, RuleField};
use super::{LENGTH_WIDTH, value_field};
use crate::settings::{Problem, layout};
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Tooltip as _};

/// How `owner`'s profile drop-down is announced: "DDR: Track width Impedance Profile".
pub(super) fn label(owner: &str, kind: RuleKind) -> String {
    let rule = super::kind_name(kind);
    tr!("board-rule-profile-of", owner = owner, kind = rule)
}

/// The drop-down of the profile `key`'s record of `kind` names, announced as `label`:
/// "None", then the board's profiles of a fitting kind. A name the board has no profile of
/// that kind for is kept, with a warning.
pub(super) fn picker(
    ui: &mut Ui,
    pcb: &PcbDocument,
    board: &mut BoardSetupDraft,
    key: &RecordKey,
    kind: RuleKind,
    label: &str,
) {
    let now = board.profile(key, kind).map(str::to_owned);
    let names = BoardSetupDraft::fitting_profiles(pcb, kind);
    let known = (now.as_deref()).is_none_or(|n| named(pcb, n).is_some_and(|p| p.kind.fits(kind)));
    let shown = |name: &Option<String>| match name {
        None => tr!("board-rule-profile-none"),
        Some(name) => name.clone(),
    };
    let mut chosen = now.clone();
    ui.horizontal(|ui| {
        let combo = widgets::dropdown(("board-rule-profile", label), shown(&now))
            .width(LENGTH_WIDTH)
            .show(ui, |ui| {
                widgets::choice_value(ui, &mut chosen, None, shown(&None));
                for name in &names {
                    widgets::choice_value(ui, &mut chosen, Some(name.clone()), name.clone());
                }
            });
        combo.response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::ComboBox, true, label);
            info.current_text_value = Some(shown(&now));
            info
        });
        if names.is_empty() && now.is_none() {
            combo
                .response
                .tooltip(tr!("board-rule-profile-no-profiles"));
        }
        if !known {
            ui.add(widgets::status_mark(widgets::Status::Warning))
                .tooltip(tr!("board-rule-profile-unknown"));
        }
    });
    if chosen != now {
        board.set_profile(key, kind, chosen);
    }
}

/// Which Layers a solved value covers, for its tooltip.
fn layers(solved: &Solved, profile: &str) -> String {
    let mut lines = vec![tr!("board-rule-profile-supplies", name = profile)];
    lines.extend(solved.layers.iter().map(|(layer, value)| match value {
        Some(value) => format!("{layer}: {} mm", short(*value)),
        None => tr!("board-rule-profile-not-covered", layer = layer.as_str()),
    }));
    lines.join("\n")
}

/// A value the profile supplies, in the accent ink, announced as "<label>: <value>".
pub(super) fn solved_text(ui: &mut Ui, label: &str, solved: &Solved, profile: &str) {
    let t = ui.tokens();
    let (text, ink) = if solved.text.is_empty() {
        (tr!("board-rule-profile-no-value"), t.color.text.muted)
    } else {
        (solved.text.clone(), t.color.accent.text)
    };
    let response = ui.label(t.ty.numeric.rich(&text).color(ink));
    let announced = tr!(
        "board-rule-profile-solved",
        label = label,
        value = text.as_str()
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &announced));
    response.tooltip(layers(solved, profile));
}

/// Which value of which record a cell holds, and what it is announced as.
pub(super) struct Cell<'a> {
    pub key: &'a RecordKey,
    pub field: RuleField,
    pub label: &'a str,
    pub problem: Option<&'a Problem>,
}

/// The cell of `field` on `key`'s record. Where the record names a profile, a preferred
/// value shows what the profile solves in place of the typed one, and an empty minimum or
/// maximum shows the width at the tolerance's end as its hint. Otherwise it is the typed
/// value's own widget. The board-wide record's typed preferred value applies on the Layers
/// its profile leaves out, so its field stays beside the solved value while there are any.
pub(super) fn value_cell(
    ui: &mut Ui,
    pcb: Option<&PcbDocument>,
    board: &BoardSetupDraft,
    cell: &Cell<'_>,
    value: &mut String,
) {
    let Cell {
        key, field, label, ..
    } = *cell;
    let typed = |ui: &mut Ui, value: &mut String| {
        value_field(
            ui,
            field,
            label,
            value,
            *key != RecordKey::BOARD,
            cell.problem,
        );
    };
    let solved = pcb.and_then(|pcb| board.solved(pcb, key, field));
    let (Some(solved), Some(profile)) = (solved, board.profile(key, field.rule().0)) else {
        typed(ui, value);
        return;
    };
    if !field.rule().1.is_preferred() {
        let width = ui.tokens().size.of(LENGTH_WIDTH);
        let response = ui.add(
            widgets::text_field(value)
                .width(width)
                .hint(&solved.text)
                .invalid(cell.problem.is_some()),
        );
        response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, label));
        response.tooltip(layers(&solved, profile));
        if let Some(problem) = cell.problem {
            crate::settings::problem_label(ui, problem);
        }
        return;
    }
    solved_text(ui, label, &solved, profile);
    if *key == RecordKey::BOARD && solved.layers.iter().any(|(_, v)| v.is_none()) {
        typed(ui, value);
        layout::muted(ui, tr!("board-rule-profile-elsewhere"));
    }
}
