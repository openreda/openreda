//! Reviewing a draft: each value that was read or assumed beside its document, page and
//! measurement, and what a person found.

use egui::Ui;
use serde_json::{Value, json};

use super::{Do, ROWS, items, more, scrolled, text};
use crate::settings::layout;
use crate::widgets::Status;
use crate::{tr, widgets};

#[derive(Default)]
pub(super) struct Claims {
    /// The claim that is looked at.
    chosen: Option<String>,
    note: String,
    /// Whether those that are done are listed too.
    all: bool,
}

fn standing(claim: &Value) -> (String, Status) {
    match text(claim, "standing").as_str() {
        "confirmed" => (tr!("drafts-claim-confirmed"), Status::Success),
        "rejected" => (tr!("drafts-claim-rejected"), Status::Error),
        "stale" => (tr!("drafts-claim-stale"), Status::Warning),
        "unknown" => (tr!("drafts-claim-unknown"), Status::Warning),
        _ => (tr!("drafts-claim-unreviewed"), Status::Off),
    }
}

fn value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Where a claim was read, on one line.
fn cited(source: &Value) -> String {
    let title = match text(source, "title") {
        title if title.is_empty() => text(source, "document"),
        title => title,
    };
    let mut out = title;
    for (key, name) in [
        ("revision", tr!("drafts-cited-revision")),
        ("page", tr!("drafts-cited-page")),
    ] {
        let said = text(source, key);
        if !said.is_empty() {
            out += &format!(", {name} {said}");
        }
    }
    let place = text(source, "place");
    if !place.is_empty() {
        out += &format!(": {place}");
    }
    out
}

pub(super) fn show(ui: &mut Ui, claims: &mut Claims, shown: &Value, revision: &str) -> Option<Do> {
    let all = items(shown, "claims");
    let done = |c: &Value| c["standing"] == "confirmed" && c["assumption"] != true;
    let open = all.iter().filter(|c| !done(c)).count();
    layout::text(ui, tr!("drafts-claims-open", open = open, all = all.len()));
    ui.add(widgets::checkbox(&mut claims.all, tr!("drafts-claims-all")));
    let listed: Vec<&Value> = (all.iter()).filter(|c| claims.all || !done(c)).collect();
    scrolled(ui, "drafts-claims", 130.0, |ui| {
        widgets::rows(ui, |ui| {
            for claim in listed.iter().take(ROWS) {
                let id = text(claim, "id");
                let (said, mark) = standing(claim);
                let said = match claim["assumption"] == true {
                    true => tr!("drafts-assumed", standing = said),
                    false => said,
                };
                let name = format!("{}: {}", text(claim, "about"), value(&claim["value"]));
                let row = widgets::list_row(name).status(mark).trailing(said);
                let chosen = claims.chosen.as_ref() == Some(&id);
                if row.selected(chosen).show(ui).response.clicked() {
                    claims.note = text(claim, "note");
                    claims.chosen = Some(id);
                }
            }
        });
        more(ui, listed.len());
    });
    let photos = items(shown, "photos").len();
    if photos > 0 {
        layout::muted(ui, tr!("drafts-photos", count = photos));
    }
    let chosen = claims.chosen.clone()?;
    let claim = all.iter().find(|c| text(c, "id") == chosen)?;
    one(ui, claims, claim, revision)
}

fn one(ui: &mut Ui, claims: &mut Claims, claim: &Value, revision: &str) -> Option<Do> {
    let mut clicked = None;
    layout::group(ui, &text(claim, "about"));
    layout::text(ui, value(&claim["value"]));
    if claim["assumption"] == true {
        layout::warning(ui, tr!("drafts-assumption"));
    }
    let basis = text(claim, "basis");
    if !basis.is_empty() {
        layout::muted(ui, tr!("drafts-basis", basis = basis));
    }
    for source in items(claim, "sources") {
        layout::text(ui, cited(source));
        if !source["measurement"].is_null() {
            layout::muted(ui, measured(&source["measurement"]));
        }
        let url = text(source, "url");
        // Only a page on the web is opened: a draft may name anything.
        if url.starts_with("https://") && ui.add(widgets::link(&url)).clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
    }
    if items(claim, "sources").is_empty() {
        layout::muted(ui, tr!("drafts-no-source"));
    }
    if let Some(by) = claim["by"].as_str() {
        let at = text(claim, "at");
        layout::muted(ui, tr!("drafts-claim-by", by = by, at = at));
    }
    ui.horizontal(|ui| {
        let note = widgets::text_field(&mut claims.note).width(260.0);
        ui.add(note.hint(tr!("drafts-note")));
        for (label, verdict) in [
            (tr!("drafts-confirm"), "confirmed"),
            (tr!("drafts-reject"), "rejected"),
            (tr!("drafts-unknown"), "unknown"),
        ] {
            if ui.add(widgets::button(label)).clicked() {
                let mut saying = json!({"claim": claim["id"], "verdict": verdict});
                if !claims.note.is_empty() {
                    saying["note"] = claims.note.clone().into();
                }
                let params = json!({"expected_revision": revision, "claims": [saying]});
                let said = tr!("drafts-reviewed", about = text(claim, "about"));
                clicked = Some(Do::Edit("authoring.review.set", params, said));
            }
        }
    });
    clicked
}

/// A measurement as its document gives it, such as `min 0.37, max 0.5 mm`.
fn measured(m: &Value) -> String {
    let said: Vec<String> = [
        "min",
        "typ",
        "nominal",
        "max",
        "basic",
        "reference",
        "scaled",
    ]
    .into_iter()
    .filter(|key| !m[key].is_null())
    .map(|key| format!("{key} {}", value(&m[key])))
    .collect();
    format!(
        "{}: {} {}",
        text(m, "name"),
        said.join(", "),
        text(m, "unit")
    )
}
