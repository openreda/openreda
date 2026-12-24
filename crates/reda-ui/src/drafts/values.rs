//! The values of a draft: its records, and one value at a time to change. A change is an
//! `authoring.draft.patch` that says what the value was.

use egui::{Ui, vec2};
use reda_engine::model::Uuid;
use serde_json::{Value, json};

use super::{Do, ROWS, id_of, items, more, scrolled};
use crate::settings::layout;
use crate::{tr, widgets};

/// The lists of a definition with records in them.
pub(super) const LISTS: [&str; 10] = [
    "parts",
    "families",
    "symbols",
    "footprints",
    "models",
    "materials",
    "markings",
    "evidence",
    "fonts",
    "codes",
];
/// The width of the list of records, in points.
const RECORDS: f32 = 250.0;

/// Which value is being changed.
#[derive(Default)]
pub(super) struct Values {
    record: Option<Uuid>,
    /// The JSON Pointer of the value chosen.
    path: Option<String>,
    /// What is typed for it; `None` until the value is shown.
    typed: Option<String>,
    /// Where a new value goes, and what it is.
    new: (String, String),
}

impl Values {
    pub(super) fn go(&mut self, record: Uuid, path: String) {
        *self = Values {
            record: Some(record),
            path: Some(path),
            ..Values::default()
        };
    }
}

/// The record's UUID, as each kind keeps it.
fn record_id(value: &Value) -> Option<Uuid> {
    let own = [
        &value["row"]["id"],
        &value["part"]["uuid"],
        &value["symbol"]["uuid"],
        &value["footprint"]["uuid"],
        &value["id"],
    ];
    own.into_iter().find_map(id_of)
}

fn record_name(value: &Value) -> String {
    let own = [
        &value["row"]["properties"]["MPN"],
        &value["part"]["name"],
        &value["symbol"]["name"],
        &value["footprint"]["name"],
        &value["name"],
        &value["title"],
        &value["role"],
        &value["source"]["name"],
    ];
    let name = own.into_iter().find_map(Value::as_str);
    let id = || record_id(value).map_or(String::new(), |id| id.to_string());
    name.map_or_else(id, str::to_owned)
}

/// Every single value in `value`, by its JSON Pointer.
fn leaves(value: &Value, at: &str, out: &mut Vec<(String, Value)>) {
    let step = |name: &str| name.replace('~', "~0").replace('/', "~1");
    match value {
        Value::Object(fields) if !fields.is_empty() => {
            for (name, field) in fields {
                leaves(field, &format!("{at}/{}", step(name)), out);
            }
        }
        Value::Array(list) if !list.is_empty() => {
            for (i, item) in list.iter().enumerate() {
                leaves(item, &format!("{at}/{i}"), out);
            }
        }
        _ => out.push((at.to_owned(), value.clone())),
    }
}

/// What `typed` stands for in place of `before`: text stays text.
fn meant(typed: &str, before: &Value) -> Value {
    match before {
        Value::String(_) => typed.into(),
        _ => serde_json::from_str(typed).unwrap_or_else(|_| typed.into()),
    }
}

pub(super) fn written(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

pub(super) fn show(ui: &mut Ui, values: &mut Values, shown: &Value, revision: &str) -> Option<Do> {
    let definition = &shown["definition"];
    let mut clicked = None;
    ui.horizontal_top(|ui| {
        ui.allocate_ui(vec2(RECORDS, 400.0), |ui| {
            ui.vertical(|ui| {
                ui.set_width(RECORDS);
                scrolled(ui, "drafts-records", 400.0, |ui| {
                    records(ui, values, definition)
                });
            });
        });
        ui.vertical(|ui| {
            let found = LISTS.iter().flat_map(|list| items(definition, list));
            let found = found.filter(|r| record_id(r).is_some());
            let record = { found }.find(|r| record_id(r) == values.record);
            match record {
                Some(record) => clicked = one(ui, values, record, revision),
                None => drop(layout::muted(ui, tr!("drafts-pick-record"))),
            }
        });
    });
    clicked
}

fn records(ui: &mut Ui, values: &mut Values, definition: &Value) {
    for list in LISTS {
        let rows = items(definition, list);
        if rows.is_empty() {
            continue;
        }
        layout::group(ui, &list_name(list));
        widgets::rows(ui, |ui| {
            for record in rows.iter().take(ROWS) {
                let id = record_id(record);
                let row = widgets::list_row(record_name(record));
                if row
                    .selected(id == values.record)
                    .show(ui)
                    .response
                    .clicked()
                {
                    *values = Values {
                        record: id,
                        ..Values::default()
                    };
                }
            }
        });
        more(ui, rows.len());
    }
}

fn list_name(list: &str) -> String {
    match list {
        "parts" => tr!("drafts-list-parts"),
        "families" => tr!("drafts-list-families"),
        "symbols" => tr!("drafts-list-symbols"),
        "footprints" => tr!("drafts-list-footprints"),
        "models" => tr!("drafts-list-models"),
        "materials" => tr!("drafts-list-materials"),
        "markings" => tr!("drafts-list-markings"),
        "evidence" => tr!("drafts-list-evidence"),
        "fonts" => tr!("drafts-list-fonts"),
        _ => tr!("drafts-list-codes"),
    }
}

fn one(ui: &mut Ui, values: &mut Values, record: &Value, revision: &str) -> Option<Do> {
    let mut all = Vec::new();
    leaves(record, "", &mut all);
    // A place that a fault names may hold several values, or none yet.
    if let Some(path) = &values.path
        && !all.iter().any(|(at, _)| at == path)
    {
        let inside = all
            .iter()
            .find(|(at, _)| at.starts_with(&format!("{path}/")));
        match inside {
            Some((at, _)) => values.path = Some(at.clone()),
            None => {
                values.new.0 = path.clone();
                values.path = None;
            }
        }
    }
    let mut clicked = None;
    scrolled(ui, "drafts-values", 310.0, |ui| {
        widgets::rows(ui, |ui| {
            for (at, value) in all.iter().take(ROWS) {
                let chosen = values.path.as_ref() == Some(at);
                let row = widgets::list_row(at).trailing(written(value));
                let response = row.selected(chosen).show(ui).response;
                if chosen && values.typed.is_none() {
                    response.scroll_to_me(Some(egui::Align::Center));
                }
                if response.clicked() {
                    values.path = Some(at.clone());
                    values.typed = Some(written(value));
                }
            }
        });
        more(ui, all.len());
    });
    let edit = |op: &str, path: &str, more: Value| {
        let mut operation = json!({"op": op, "target": values.record, "path": path});
        if let (Some(into), Value::Object(more)) = (operation.as_object_mut(), more) {
            into.extend(more);
        }
        let params = json!({"expected_revision": revision, "operations": [operation]});
        Do::Edit(
            "authoring.draft.patch",
            params,
            tr!("drafts-changed", path = path),
        )
    };
    let chosen = values.path.as_ref();
    if let Some((at, value)) = all.iter().find(|(at, _)| Some(at) == chosen) {
        let typed = values.typed.get_or_insert_with(|| written(value));
        ui.horizontal(|ui| {
            let field = ui.add(widgets::text_field(typed).width(300.0));
            labelled(&field, &tr!("drafts-value"));
            let new = meant(typed, value);
            let set = widgets::button(tr!("drafts-set"));
            if ui.add_enabled(new != *value, set).clicked() {
                clicked = Some(edit(
                    "replace",
                    at,
                    json!({"expected": value, "value": new}),
                ));
            }
            if ui.add(widgets::button(tr!("drafts-remove"))).clicked() {
                clicked = Some(edit("remove", at, json!({"expected": value})));
            }
        });
    }
    ui.horizontal(|ui| {
        let (path, value) = &mut values.new;
        let at = ui.add(
            widgets::text_field(path)
                .width(220.0)
                .hint(tr!("drafts-new-path")),
        );
        labelled(&at, &tr!("drafts-new-path"));
        let field = widgets::text_field(value).width(150.0);
        let field = ui.add(field.hint(tr!("drafts-value")));
        labelled(&field, &tr!("drafts-new-value"));
        let ready = path.starts_with('/') && !value.is_empty();
        let add = widgets::button(tr!("drafts-add"));
        if ui.add_enabled(ready, add).clicked() {
            clicked = Some(edit(
                "add",
                path,
                json!({"value": meant(value, &Value::Null)}),
            ));
        }
    });
    clicked
}

/// Names a field for whoever can't see what is beside it.
pub(super) fn labelled(field: &egui::Response, name: &str) {
    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name));
}

/// Says to a screen reader what the list `field`, which shows `value`, is for.
pub(super) fn list_named(field: &egui::Response, name: &str, value: &str) {
    field.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, true, name);
        info.current_text_value = Some(value.to_owned());
        info
    });
}
