//! What a draft still needs: each Part's sections, with every open point and its reason.

use egui::{Role, Ui, WidgetInfo};
use serde_json::Value;

use super::{Do, ROWS, id_of, items, more, scrolled, text};
use crate::settings::layout;
use crate::tr;
use crate::widgets::{self, Status, Tooltip as _};

fn section(name: &str) -> String {
    match name {
        "properties" => tr!("drafts-section-properties"),
        "geometry" => tr!("drafts-section-geometry"),
        "mappings" => tr!("drafts-section-mappings"),
        "finishes" => tr!("drafts-section-finishes"),
        "markings" => tr!("drafts-section-markings"),
        "evidence" => tr!("drafts-section-evidence"),
        _ => tr!("drafts-section-reviews"),
    }
}

/// What a state is called, and its mark.
fn state(name: &str) -> (String, Status) {
    match name {
        "complete" => (tr!("drafts-state-complete"), Status::Success),
        "intentionally_omitted" => (tr!("drafts-state-omitted"), Status::Success),
        "uncertain" => (tr!("drafts-state-uncertain"), Status::Warning),
        "missing" => (tr!("drafts-state-missing"), Status::Warning),
        _ => (tr!("drafts-state-invalid"), Status::Error),
    }
}

pub(super) fn show(ui: &mut Ui, shown: &Value) -> Option<Do> {
    let mut clicked = None;
    scrolled(ui, "drafts-needs", 400.0, |ui| {
        let parts = items(shown, "parts");
        if parts.is_empty() {
            layout::text(ui, tr!("drafts-no-parts"));
        }
        for part in parts.iter().take(ROWS) {
            layout::group(ui, &text(part, "name"));
            for one in items(part, "sections") {
                let (said, mark) = state(&text(one, "state"));
                widgets::rows(ui, |ui| {
                    let name = section(&text(one, "section"));
                    let row = widgets::list_row(&name).status(mark).trailing(&said);
                    // The row's own name has only what is at its left.
                    let name = format!("{name}: {said}");
                    (row.show(ui).response)
                        .widget_info(|| WidgetInfo::labeled(Role::ListItem, true, &name));
                });
                let open = items(one, "open");
                for (i, point) in open.iter().take(ROWS).enumerate() {
                    ui.push_id((text(part, "id"), text(one, "section"), i), |ui| {
                        clicked = point_row(ui, point).or(clicked.take());
                    });
                }
                more(ui, open.len());
            }
        }
        more(ui, parts.len());
        let other = items(shown, "other");
        if !other.is_empty() {
            layout::group(ui, &tr!("drafts-other"));
        }
        for (i, point) in other.iter().take(ROWS).enumerate() {
            ui.push_id(("other", i), |ui| {
                clicked = point_row(ui, point).or(clicked.take());
            });
        }
        more(ui, other.len());
    });
    clicked
}

/// One open point of a Part, or a diagnostic about none. A click goes to the value it is
/// about.
fn point_row(ui: &mut Ui, point: &Value) -> Option<Do> {
    let (said, mark) = match text(point, "reason") {
        reason if reason.is_empty() => {
            let state = match text(point, "severity").as_str() {
                "error" => state("invalid"),
                _ => state("uncertain"),
            };
            (text(point, "message"), state.1)
        }
        reason => (reason, state(&text(point, "state")).1),
    };
    let row = widgets::tree_row(&said, 1).status(mark);
    let response = row.show(ui).response.tooltip(&said);
    let first = items(point, "pointers").first()?;
    let record = id_of(&first["record"])?;
    response
        .clicked()
        .then(|| Do::Go(record, text(first, "path")))
}
