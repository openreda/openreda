//! Accepting a draft: what would change, what stands in the way, and the warnings to
//! acknowledge. What is approved is the candidate that is shown, and no other.

use std::collections::BTreeSet;

use egui::Ui;
use serde_json::{Value, json};

use super::{Do, ROWS, items, more, scrolled, text};
use crate::settings::layout;
use crate::{tr, widgets};

pub(super) const COMMAND: &str = "authoring.draft.accept";

pub(super) fn show(ui: &mut Ui, acknowledged: &mut BTreeSet<String>, shown: &Value) -> Option<Do> {
    let candidate = text(shown, "candidate");
    let diagnostics = items(shown, "diagnostics");
    scrolled(ui, "drafts-accept", 340.0, |ui| {
        let drifted = items(shown, "drifted");
        for one in drifted {
            layout::error(ui, tr!("drafts-drifted", name = text(one, "name")));
        }
        for one in diagnostics.iter().filter(|d| d["severity"] == "error") {
            layout::error(ui, text(one, "message"));
        }
        let changes = items(shown, "changes");
        layout::group(ui, &tr!("drafts-changes"));
        if changes.is_empty() {
            layout::muted(ui, tr!("drafts-same"));
        }
        widgets::rows(ui, |ui| {
            for change in changes.iter().take(ROWS) {
                let what = match text(change, "what").as_str() {
                    "added" => tr!("drafts-change-added"),
                    "removed" => tr!("drafts-change-removed"),
                    _ => tr!("drafts-change-changed"),
                };
                widgets::list_row(text(change, "name"))
                    .trailing(what)
                    .show(ui);
            }
        });
        more(ui, changes.len());
        let affected = items(shown, "affected");
        let others: Vec<&Value> = (affected.iter())
            .filter(|a| a["in_draft"] != true)
            .collect();
        if !others.is_empty() {
            layout::group(ui, &tr!("drafts-affected", count = others.len()));
            let names = others.iter().take(ROWS).map(|a| text(a, "name"));
            layout::text(ui, names.collect::<Vec<_>>().join(", "));
            more(ui, others.len());
        }
        let warnings = diagnostics.iter().filter(|d| d["severity"] == "warning");
        let warnings: Vec<&Value> = warnings.collect();
        if !warnings.is_empty() {
            layout::group(ui, &tr!("drafts-acknowledge"));
        }
        for one in warnings {
            let id = text(one, "id");
            let mut on = acknowledged.contains(&id);
            layout::warning(ui, text(one, "message"));
            let seen = ui.push_id(&id, |ui| {
                ui.add(widgets::checkbox(&mut on, tr!("drafts-seen")))
            });
            if seen.inner.changed() {
                match on {
                    true => acknowledged.insert(id),
                    false => acknowledged.remove(&id),
                };
            }
        }
    });
    let wanted = items(shown, "to_acknowledge").iter();
    let seen = wanted
        .filter_map(Value::as_str)
        .all(|id| acknowledged.contains(id));
    if items(shown, "records").is_empty() && items(shown, "changes").is_empty() {
        return None; // There is nothing to accept.
    }
    let eligible = shown["eligible"] == true;
    let line = match (eligible, seen) {
        (false, _) => tr!("drafts-not-ready"),
        (true, false) => tr!("drafts-acknowledge-all"),
        (true, true) => tr!("drafts-ready"),
    };
    layout::text(ui, line);
    let mut clicked = None;
    ui.horizontal(|ui| {
        let accept = widgets::button(tr!("drafts-accept")).primary();
        if ui.add_enabled(eligible && seen, accept).clicked() {
            let params = json!({"candidate": candidate, "acknowledgements": acknowledged});
            let said = tr!("drafts-accepted");
            clicked = Some(Do::Edit(COMMAND, params, said));
        }
        if !items(shown, "drifted").is_empty()
            && ui.add(widgets::button(tr!("drafts-rebase"))).clicked()
        {
            let params = json!({"expected_revision": shown["revision"]});
            let said = tr!("drafts-rebased");
            clicked = Some(Do::Edit("authoring.draft.rebase", params, said));
        }
    });
    clicked
}
