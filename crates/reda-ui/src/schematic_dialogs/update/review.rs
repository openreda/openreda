//! Looking at the mechanical differences before a native Model takes the place of a STEP one:
//! the tick every dialog with such an Edit shows, and what it gives the Edit.

use std::collections::BTreeMap;

use egui::{Role, Ui, WidgetInfo};
use reda_engine::model::Uuid;
use reda_engine::schematic::Mechanical;
use serde_json::{Value, json};

use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets;

/// What a row of a preview wants looked at, and whether all of it was.
pub fn of(row: &Value) -> (Vec<Mechanical>, bool) {
    let kinds = |key: &str| -> Vec<Mechanical> {
        serde_json::from_value(row[key].clone()).unwrap_or_default()
    };
    let review = kinds("review");
    let done = !review.is_empty() && kinds("unreviewed").is_empty();
    (review, done)
}

/// The `reviewed` of an Edit.
pub fn given(reviewed: &BTreeMap<Uuid, Vec<Mechanical>>) -> Value {
    (reviewed.iter())
        .map(|(of, what)| json!({"of": of, "what": what}))
        .collect()
}

fn name(what: Mechanical) -> String {
    match what {
        Mechanical::Geometry => tr!("library-review-geometry"),
        Mechanical::Configurations => tr!("library-review-configurations"),
        Mechanical::Contacts => tr!("library-review-contacts"),
        Mechanical::Placement => tr!("library-review-placement"),
        Mechanical::Layout => tr!("library-review-layout"),
        Mechanical::LocalEdits => tr!("library-review-local-edits"),
    }
}

/// The kinds of difference, in words.
pub fn names(review: &[Mechanical]) -> String {
    let names: Vec<String> = review.iter().map(|what| name(*what)).collect();
    names.join(", ")
}

/// The tick under the differences of `designator`; nothing when there is nothing to look at.
/// Returns what a click sets it to.
pub fn tick(ui: &mut Ui, designator: &str, review: &[Mechanical], done: bool) -> Option<bool> {
    if review.is_empty() {
        return None;
    }
    let t = ui.tokens();
    let why = t.ty.body.rich(tr!("library-review-why"));
    ui.label(why.color(t.color.text.muted));
    let mut on = done;
    let text = tr!("library-review-done", what = names(review));
    let response = ui.add(widgets::checkbox(&mut on, text));
    let label = match designator {
        "" => tr!("library-review-done", what = names(review)),
        one => tr!("library-review-done-of", designator = one),
    };
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, &label));
    response.clicked().then_some(on)
}
