//! A selected Rule Area in Properties: the summary card of
//! the design notes. The
//! card draws the area's shape with its size beside the name and the Rank, rules and
//! Locked badges. "Rules that name it" lists the rule records that name the area, each
//! row opening its Board Setup page, or notes that the area changes nothing. The Rule
//! Area section holds the name, the rank (a link to Board Setup ▸ Rule Areas, where areas
//! are ranked), the shape, the Layers it covers and Locked.

use egui::{Pos2, Rect, Sense, Stroke, Ui, vec2};
use reda_engine::model::{DesignRule, PcbDocument, Project, RuleArea};
use reda_engine::preferences::Units;
use serde_json::json;

use super::{Out, text_field, units};
use crate::layout::SettingsWindow;
use crate::messages::CheckKind;
use crate::panels::messages::Action;
use crate::properties::Shared;
use crate::settings::board_setup::AreaShape;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, BadgeTone, Status, Tooltip as _};

/// The size of the shape's drawing in the card.
const DRAWING: egui::Vec2 = egui::vec2(84.0, 64.0);

/// Draws the card when exactly one Rule Area is selected; returns what its edits ask
/// for, or `None` when the selection is something else.
pub(super) fn show(ui: &mut Ui, shell: &Shell, project: &Project) -> Option<Vec<Out>> {
    let [uuid] = shell.selection().objects[..] else {
        return None;
    };
    let pcb = project.pcb()?;
    let area = pcb.rule_area(uuid)?;
    let records = reda_engine::pcb::rule_area::naming_records(pcb, uuid);
    let shape = AreaShape::of(area);
    let units = units(shell);
    let mut out = Vec::new();
    egui::ScrollArea::vertical().show(ui, |ui| {
        let t = ui.tokens();
        ui.label(
            t.ty.body
                .rich(tr!("properties-rule-area-title"))
                .color(t.color.text.muted),
        );
        widgets::summary_card(ui, |ui| {
            ui.horizontal(|ui| {
                drawing(ui, area, &shape.size(units));
                ui.vertical(|ui| {
                    ui.label(
                        t.ty.body_strong
                            .rich(&area.name)
                            .color(t.color.text.primary),
                    );
                    ui.horizontal_wrapped(|ui| badges(ui, area, records.len()));
                });
            });
        });
        widgets::section(tr!("properties-rule-area-rules"))
            .count(records.len().to_string())
            .default_open(true)
            .show(ui, |ui| rules(ui, pcb, &records, &mut out));
        widgets::section(tr!("properties-rule-area-section"))
            .default_open(true)
            .show(ui, |ui| identity(ui, pcb, area, &shape, units, &mut out));
    });
    Some(out)
}

/// Rank, how many records name it, and Locked.
fn badges(ui: &mut Ui, area: &RuleArea, records: usize) {
    let rank = tr!("properties-rule-area-rank", rank = area.rank);
    ui.add(widgets::badge(rank).tone(BadgeTone::Neutral));
    if records == 0 {
        let none = tr!("properties-rule-area-no-rules");
        ui.add(widgets::badge(none).status(Status::Warning));
    } else {
        let count = tr!("properties-rule-area-rule-count", count = records);
        ui.add(widgets::badge(count).tone(BadgeTone::Accent));
    }
    if area.locked {
        let locked = tr!("properties-rule-area-locked");
        ui.add(widgets::badge(locked).tone(BadgeTone::Neutral));
    }
}

/// The area's own outline, dashed as on the board and fitted to the drawing, with its size
/// in the middle.
fn drawing(ui: &mut Ui, area: &RuleArea, size: &str) {
    let t = ui.tokens();
    let (rect, _) = ui.allocate_exact_size(DRAWING, Sense::hover());
    let points = crate::new_project::preview::contour_points(&area.vertices);
    if let Some(line) = fitted(&points, rect.shrink(2.0)) {
        let ink = t.color.icon.edge;
        ui.painter().extend(egui::Shape::dashed_line(
            &line,
            Stroke::new(t.stroke.accent_line, ink),
            4.0,
            3.0,
        ));
    }
    let galley =
        ui.painter()
            .layout_no_wrap(size.to_owned(), t.ty.small.font_id(), t.color.text.muted);
    if galley.size().x <= rect.width() - 4.0 {
        let at = rect.center() - galley.size() / 2.0;
        ui.painter().galley(at, galley, t.color.text.muted);
    }
}

/// `points` (mm, y up) scaled into `rect`, closed; `None` with nothing to draw.
fn fitted(points: &[(f64, f64)], rect: Rect) -> Option<Vec<Pos2>> {
    let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
    for p in points {
        lo = (lo.0.min(p.0), lo.1.min(p.1));
        hi = (hi.0.max(p.0), hi.1.max(p.1));
    }
    let (w, h) = (hi.0 - lo.0, hi.1 - lo.1);
    if points.len() < 2 || !(w > 0.0 && h > 0.0) {
        return None;
    }
    let scale = (rect.width() as f64 / w).min(rect.height() as f64 / h);
    let used = vec2((w * scale) as f32, (h * scale) as f32);
    let origin = rect.center() - used / 2.0;
    let at = |(x, y): (f64, f64)| {
        Pos2::new(
            origin.x + ((x - lo.0) * scale) as f32,
            origin.y + ((hi.1 - y) * scale) as f32,
        )
    };
    let mut line: Vec<Pos2> = points.iter().map(|p| at(*p)).collect();
    line.push(line[0]);
    Some(line)
}

/// The name, the rank, the shape, the Layers and Locked.
fn identity(
    ui: &mut Ui,
    pcb: &PcbDocument,
    area: &RuleArea,
    shape: &AreaShape,
    units: Units,
    out: &mut Vec<Out>,
) {
    widgets::form(("rule-area-properties", area.uuid)).show(ui, |ui| {
        let key = format!("rule-area-name-{}", area.uuid);
        let label = tr!("properties-rule-area-name");
        let shown = Shared::Same(area.name.clone());
        if let Some(text) = text_field(ui, &key, &label, &shown, true)
            && !text.trim().is_empty()
            && text.trim() != area.name
        {
            out.push(Out::Run(
                "pcb.rule_area.set",
                json!({"rule_area": area.uuid, "name": text.trim()}),
            ));
        }
        ui.end_row();
        widgets::form_row(ui, tr!("properties-rule-area-rank-label"), |ui| {
            let of = tr!(
                "properties-rule-area-rank-of",
                rank = area.rank,
                count = pcb.rule_areas().count()
            );
            let link = ui
                .add(widgets::link(of))
                .tooltip(tr!("properties-rule-area-rank-tip"));
            if link.clicked() {
                let page = tr!("board-setup-page-rule-areas");
                out.push(Out::Messages(Action::ShowPage(
                    SettingsWindow::BoardSetup,
                    page,
                )));
            }
        });
        widgets::form_row(ui, tr!("properties-rule-area-shape"), |ui| {
            ui.label(shape.label(units))
        });
        widgets::form_row(ui, tr!("properties-rule-area-layers"), |ui| {
            ui.label(tr!("properties-rule-area-whole-stackup"))
        });
    });
    let mut locked = area.locked;
    let check = widgets::checkbox(&mut locked, tr!("properties-rule-area-locked"));
    if ui.add(check).changed() {
        out.push(Out::Run(
            "pcb.lock",
            json!({"objects": [area.uuid], "locked": locked}),
        ));
    }
}

/// The records that name the area, each a link to its Board Setup page, and what deleting
/// the area does to them; a note when there are none.
fn rules(ui: &mut Ui, pcb: &PcbDocument, records: &[&DesignRule], out: &mut Vec<Out>) {
    if records.is_empty() {
        note(ui, tr!("properties-rule-area-unused"));
        return;
    }
    for record in records {
        let (window, page) = crate::messages::rule_page(CheckKind::Drc, record.kind.id());
        let scope = owner_name(pcb, record);
        let text = tr!(
            "properties-rule-area-record",
            kind = record.kind.id(),
            scope = scope.as_str()
        );
        if ui.add(widgets::link(text)).clicked() {
            out.push(Out::Messages(Action::ShowPage(window, page)));
        }
    }
    let t = ui.tokens();
    let text = tr!("properties-rule-area-delete-note", count = records.len());
    ui.add(egui::Label::new(t.ty.small.rich(text).color(t.color.text.muted)).wrap());
}

/// Whom an area record is for: a Differential Pair, a class pair, a Net Class or every
/// Net, and the Layers it is limited to.
fn owner_name(pcb: &PcbDocument, record: &DesignRule) -> String {
    let class = |c| {
        pcb.net_class(c)
            .map_or(reda_engine::pcb::DEFAULT_NET_CLASS, |c| c.name.as_str())
    };
    let scope = &record.scope;
    let owner = if let Some(pair) = scope.diff_pair.and_then(|p| pcb.diff_pair(p)) {
        pair.name.clone()
    } else if let Some([a, b]) = scope.net_class_pair {
        format!("{} / {}", class(a), class(b))
    } else if let Some(c) = scope.net_class {
        class(c).to_owned()
    } else {
        tr!("properties-rule-area-board-wide")
    };
    match &scope.layers {
        Some(layers) => format!(
            "{owner} · {}",
            crate::properties::rules::layer_scope_label(pcb, layers)
        ),
        None => owner,
    }
}

/// A warning line of small text after its status mark.
fn note(ui: &mut Ui, text: String) {
    let t = ui.tokens();
    ui.horizontal_top(|ui| {
        ui.add(widgets::status_mark(Status::Warning));
        ui.add(egui::Label::new(t.ty.small.rich(text).color(t.color.text.primary)).wrap());
    });
}
