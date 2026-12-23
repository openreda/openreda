//! "Used by": the rule records that name the picked profile,
//! each a link to the Board Setup page that
//! edits it, named by its kind and scope as the prototype has them ("Track width ·
//! board-wide", "Differential pair · Net Class DDR").

use egui::{CursorIcon, Role, Sense, Ui, WidgetInfo, vec2};
use reda_engine::model::{DesignRule, ImpedanceProfile, PcbDocument, RuleKind};
use reda_engine::pcb::impedance::rules::profile_of;

use super::super::fields::Edits;
use crate::theme::TokensExt as _;
use crate::widgets::Tooltip as _;
use crate::{tr, widgets};

/// The records of `pcb` that name `profile`, in the board's order.
fn records<'a>(pcb: &'a PcbDocument, profile: &ImpedanceProfile) -> Vec<&'a DesignRule> {
    pcb.rules()
        .filter(|r| profile_of(pcb, r).is_some_and(|p| p.uuid == profile.uuid))
        .collect()
}

/// A record as "Used by" names it: its kind, then whom it is for, then the Layers and
/// Rule Area it is limited to.
fn label(pcb: &PcbDocument, record: &DesignRule) -> String {
    let rule = match record.kind {
        RuleKind::DiffPair => tr!("board-setup-diff-pair"),
        _ => tr!("board-setup-track-width"),
    };
    let class = |c| {
        pcb.net_class(c)
            .map_or(reda_engine::pcb::DEFAULT_NET_CLASS, |c| c.name.as_str())
            .to_owned()
    };
    let scope = &record.scope;
    let mut parts = vec![rule];
    parts.push(
        if let Some(pair) = scope.diff_pair.and_then(|p| pcb.diff_pair(p)) {
            tr!("stackup-profile-used-pair", name = pair.name.as_str())
        } else if let Some([a, b]) = scope.net_class_pair {
            tr!(
                "stackup-profile-used-classes",
                first = class(a),
                second = class(b)
            )
        } else if let Some(c) = scope.net_class {
            tr!("stackup-profile-used-class", name = class(c))
        } else {
            tr!("stackup-profile-used-board-wide")
        },
    );
    if let Some(layers) = &scope.layers {
        parts.push(crate::properties::rules::layer_scope_label(pcb, layers));
    }
    if let Some(area) = scope.area.and_then(|a| pcb.rule_area(a)) {
        parts.push(tr!("stackup-profile-used-area", name = area.name.as_str()));
    }
    parts.join(" · ")
}

/// "Used by" and a pill per record, as the prototype draws them; a click on one asks for
/// the record's Board Setup page.
pub(super) fn show(ui: &mut Ui, pcb: &PcbDocument, profile: &ImpedanceProfile, edits: &mut Edits) {
    let t = ui.tokens();
    ui.horizontal_wrapped(|ui| {
        ui.label(
            t.ty.small
                .rich(tr!("stackup-profile-used-by"))
                .color(t.color.text.muted),
        );
        let records = records(pcb, profile);
        if records.is_empty() {
            ui.label(
                t.ty.small
                    .rich(tr!("stackup-profile-used-by-none"))
                    .color(t.color.text.muted),
            );
        }
        for record in records {
            let text = label(pcb, record);
            if pill(ui, &text).clicked() {
                edits.page = Some(crate::properties::rules::page(record.kind));
            }
        }
    });
}

/// A record's pill: the neutral badge's look, lit under the pointer, a link to its page.
fn pill(ui: &mut Ui, text: &str) -> egui::Response {
    let t = ui.tokens();
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), t.ty.small.font_id(), t.color.text.muted);
    let pad = vec2(
        t.size.of(widgets::BADGE_PAD_X),
        t.size.of(widgets::BADGE_PAD_Y),
    );
    let (rect, response) = ui.allocate_exact_size(galley.size() + 2.0 * pad, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Link, true, text));
    let response = response
        .on_hover_cursor(CursorIcon::PointingHand)
        .tooltip(tr!("stackup-profile-used-by-tooltip"));
    let fill = if response.hovered() {
        t.color.fill.hover
    } else {
        t.color.fill.control
    };
    let ink = if response.hovered() {
        t.color.text.primary
    } else {
        t.color.text.muted
    };
    ui.painter().rect_filled(rect, rect.height() / 2.0, fill);
    ui.painter()
        .galley_with_override_text_color(rect.min + pad, galley, ink);
    response
}
