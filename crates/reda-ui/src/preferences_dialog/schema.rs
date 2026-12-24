//! Which settings each page shows and how each is edited, read from the Preferences
//! schema (`reda_engine::preferences::schema`), so a Preference added to the engine shows
//! on its section's page without a change here. Labels come from the catalogue
//! (`pref-<key>`, dots and underscores written as `-`), else from the schema's
//! description.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use reda_engine::preferences::{self, pages};
use serde_json::Value;

use super::PageId;
use crate::{i18n, tr};

/// One setting as a page shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    /// The dotted Preference key, such as `schematic.repeat_placement`.
    pub key: String,
    pub kind: Kind,
    pub label: String,
    /// The schema's description, shown on hover and searched.
    pub description: String,
    /// The heading a nested setting sits under (a layer colour's theme), if any.
    pub heading: Option<String>,
}

/// How a setting is edited.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// A checkbox.
    Toggle,
    /// One of a few values.
    Choice(Vec<Choice>),
    /// A number typed in.
    Number,
    /// A whole number of at least 1, or blank for none (unlimited).
    Count,
    /// Text, or blank for none.
    Text,
    /// A list of text, such as folders.
    List,
    /// A length (or with `area`, an area) typed with its unit, which it keeps; a bare
    /// number is in the editor's default units. `optional` ones can be left blank.
    Length { area: bool, optional: bool },
    /// A share stored in thousandths of a percent, typed in percent.
    Percent,
    /// Any of a few values, each ticked on its own.
    Flags(Vec<Choice>),
    /// A colour `#rrggbb`, picked with the colour button.
    Colour,
}

/// One value of a [`Kind::Choice`].
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// The value as the file writes it, such as `"follow_os"` or `1.25`.
    pub value: Value,
    pub label: String,
}

/// Where each page's settings come first; other keys of a section follow in key order.
const ORDER: &[&str] = &[
    "general.theme",
    "general.density",
    "general.text_size",
    "general.ui_scale",
    "general.ui_font",
    "general.mono_font",
    "general.animate",
    "general.system_title_bar",
    "general.reopen_last_project",
    "general.undo_depth",
    "general.default_layout",
    "default_units",
    "repeat_placement",
    "electrical_snap",
    "editing.auto_pan.style",
    "editing.auto_pan.speed",
    "editing.highlight.select",
    "editing.highlight.zoom",
    "editing.highlight.closeness",
    "editing.highlight.dim",
    "editing.highlight.dim_strength",
    "editing.highlight.mask_strength",
    "canvas.wheel.zoom",
    "canvas.wheel.scroll_x",
    "canvas.wheel.scroll_y",
    "canvas.wheel.step_layer",
    "canvas.wheel.zoom_speed",
    "canvas.wheel.reverse_zoom",
    "canvas.wheel.touchpad",
    "display.cursor",
    "display.inactive_layer_mode",
];

/// Keys no page shows: the base Keymap has only one choice in v0.1. All settings still
/// lists them.
pub const HIDDEN: &[&str] = &["keymap.base"];

/// Key prefixes no page shows, which only All settings lists: the Fanout window's last
/// settings.
pub const HIDDEN_UNDER: &[&str] = &["pcb.fanout."];

/// Whether a page leaves `key` to All settings.
pub fn hidden(key: &str) -> bool {
    HIDDEN.contains(&key) || HIDDEN_UNDER.iter().any(|p| key.starts_with(p))
}

/// Every Preference key, in key order.
pub fn preference_keys() -> Vec<String> {
    preferences::keys()
}

/// The settings `page` shows, in order: every key on All settings, else the page's own
/// keys (from [`pages::page_of`]) without the hidden ones. On the Editing pages, which
/// hold a value per Document type, the Schematic values come first under their heading,
/// then the PCB ones.
///
/// The lists only change with the build (the schema and the catalogue are fixed while
/// the app runs), so each page's is made once and the window's every frame reads it.
pub fn settings_on(page: PageId) -> Vec<Setting> {
    static PAGES: Mutex<BTreeMap<&'static str, Vec<Setting>>> = Mutex::new(BTreeMap::new());
    let mut pages = PAGES.lock().unwrap_or_else(PoisonError::into_inner);
    pages
        .entry(page.id())
        .or_insert_with(|| make_settings_on(page))
        .clone()
}

fn make_settings_on(page: PageId) -> Vec<Setting> {
    let schema = preferences::schema();
    if page == PageId::ALL_SETTINGS {
        return preference_keys()
            .into_iter()
            .map(|k| setting_in(schema, k))
            .collect();
    }
    let mut keys: Vec<String> = pages::keys_on(page.id(), false)
        .into_iter()
        .filter(|k| !hidden(k))
        .collect();
    let rank = |key: &str| {
        let leaf = key.split_once('.').map_or(key, |(_, rest)| rest);
        let order = ORDER
            .iter()
            .position(|o| *o == key || *o == leaf)
            .unwrap_or(ORDER.len());
        (per_document(key).is_some_and(|s| s != "schematic"), order)
    };
    keys.sort_by_key(|k| rank(k));
    if page == PageId::ROUTING {
        // Drawn by hand: under the spec's headings, in its order.
        super::routing_page::arrange(&mut keys);
        return keys
            .into_iter()
            .map(|k| Setting {
                heading: super::routing_page::heading(&k),
                ..setting_in(schema, k)
            })
            .collect();
    }
    keys.into_iter().map(|k| setting_in(schema, k)).collect()
}

/// The setting of one key, wherever it is shown.
pub fn setting(key: &str) -> Setting {
    setting_in(preferences::schema(), key.to_owned())
}

/// The Document type section of a key on an Editing page, where each Document type has
/// its own value.
fn per_document(key: &str) -> Option<&str> {
    let section = key.split('.').next()?;
    pages::is_in(pages::page_of(key), "editing").then_some(section)
}

/// Every setting whose label, description or key contains `query` (ignoring case), with
/// its page, in page order. An empty query finds nothing.
pub fn search(query: &str) -> Vec<(PageId, Setting)> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    PageId::tree()
        .into_iter()
        .filter(|&page| page != PageId::ALL_SETTINGS)
        .flat_map(|page| settings_on(page).into_iter().map(move |s| (page, s)))
        .filter(|(_, s)| matches(s, query))
        .collect()
}

/// Whether `setting` matches the search `query`: its label, description, key or heading
/// contains it, ignoring case. An empty query matches everything.
pub fn matches(setting: &Setting, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    [&setting.label, &setting.description, &setting.key]
        .iter()
        .any(|t| t.to_lowercase().contains(&query))
        || setting
            .heading
            .as_ref()
            .is_some_and(|h| h.to_lowercase().contains(&query))
}

fn setting_in(schema: &Value, key: String) -> Setting {
    let node = node(schema, &key);
    let resolved = resolve(schema, node);
    let description = node["description"]
        .as_str()
        .or_else(|| resolved["description"].as_str())
        .unwrap_or_default()
        .to_owned();
    let label = catalogue(&key)
        .or_else(|| check_title(&key))
        .unwrap_or_else(|| sentence(&description, &key));
    let document = per_document(&key)
        .and_then(PageId::from_id)
        .map(PageId::title);
    let heading = document.or_else(|| {
        key.rsplit_once('.').and_then(|(parent, _)| {
            // Only nested settings (deeper than `section.name`) get a heading.
            parent.contains('.').then(|| {
                catalogue(parent).unwrap_or_else(|| {
                    let parent_node = self::node(schema, parent);
                    let text = parent_node["description"].as_str().unwrap_or_default();
                    sentence(text, parent)
                })
            })
        })
    });
    Setting {
        kind: kind(schema, node, &key),
        label,
        description,
        heading,
        key,
    }
}

/// The schema node of a dotted key, as its parent's `properties` has it.
fn node<'s>(schema: &'s Value, key: &str) -> &'s Value {
    let mut node = schema;
    for segment in key.split('.') {
        node = &resolve(schema, node)["properties"][segment];
    }
    node
}

/// Follows a `$ref` into `$defs`.
fn resolve<'s>(schema: &'s Value, node: &'s Value) -> &'s Value {
    match node["$ref"]
        .as_str()
        .and_then(|r| r.strip_prefix("#/$defs/"))
    {
        Some(name) => &schema["$defs"][name],
        None => node,
    }
}

fn kind(schema: &Value, node: &Value, key: &str) -> Kind {
    let node = resolve(schema, node);
    // An optional value: one of its type and null.
    let variants = node["anyOf"]
        .as_array()
        .or_else(|| node["oneOf"].as_array());
    if let Some(variants) = variants
        && variants.len() == 2
        && let Some(null) = variants.iter().position(|v| v["type"] == "null")
    {
        let inner = kind(schema, &variants[1 - null], key);
        return match inner {
            Kind::Length { area, .. } => Kind::Length {
                area,
                optional: true,
            },
            other => other,
        };
    }
    if let Some(variants) = node["oneOf"].as_array() {
        let format = |f: &str| variants.iter().any(|v| v["format"] == f);
        if format("length") || format("area") {
            return Kind::Length {
                area: format("area"),
                optional: false,
            };
        }
    }
    if node["type"] == "string" && node["pattern"] == RGB_PATTERN {
        return Kind::Colour;
    }
    // A share in thousandths of a percent (`Ratio`), by its schema's format.
    if node["type"] == "integer" && node["format"] == "ratio" {
        return Kind::Percent;
    }
    // An Object Default's set, such as what a Keepout keeps out, is ticked choice by
    // choice. Other sets (the Hotspots left out) offer only some of their type's values
    // and stay a count until they have an editor of their own.
    if node["type"] == "array"
        && key.starts_with("defaults.")
        && let Kind::Choice(choices) = kind(schema, &node["items"], key)
        && !choices.is_empty()
    {
        return Kind::Flags(choices);
    }
    // The obstacle modes `Shift+R` cycles: ticked mode by mode, named as the obstacle
    // mode's values are. `highlight` is not one of them.
    if key == "pcb.route.obstacle_modes"
        && let Kind::Choice(choices) = kind(schema, &node["items"], "pcb.route.obstacle_mode")
    {
        let cycled = choices.into_iter().filter(|c| c.value != "highlight");
        return Kind::Flags(cycled.collect());
    }
    if let Some(values) = node["enum"].as_array() {
        // A number from a list of steps, such as the UI scale: shown as a percentage.
        if values.iter().all(Value::is_number) {
            let steps = values.iter().filter_map(|v| {
                let percent = (v.as_f64()? * 100.0).round();
                Some(Choice {
                    value: v.clone(),
                    label: format!("{percent} %"),
                })
            });
            return Kind::Choice(steps.collect());
        }
        let values = values.iter().filter_map(Value::as_str);
        return Kind::Choice(values.map(|v| choice(key, v, None)).collect());
    }
    if let Some(variants) = node["oneOf"].as_array() {
        // Documented values come one per variant (`const`), the rest together (`enum`).
        let choices = variants
            .iter()
            .flat_map(|v| {
                let described = v["const"]
                    .as_str()
                    .map(|value| choice(key, value, v["description"].as_str()));
                let listed = v["enum"].as_array().into_iter().flatten();
                let listed = listed.filter_map(|e| Some(choice(key, e.as_str()?, None)));
                described.into_iter().chain(listed).collect::<Vec<_>>()
            })
            .collect();
        return Kind::Choice(choices);
    }
    let types: Vec<&str> = match &node["type"] {
        Value::String(t) => vec![t.as_str()],
        Value::Array(ts) => ts.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let nullable = types.contains(&"null");
    if types.contains(&"boolean") {
        Kind::Toggle
    } else if types.contains(&"integer") && nullable {
        Kind::Count
    } else if types.contains(&"integer") || types.contains(&"number") {
        Kind::Number
    } else if types.contains(&"array") {
        Kind::List
    } else {
        Kind::Text
    }
}

/// The pattern of a colour written `#rrggbb` (`reda_model::Rgb`'s schema).
const RGB_PATTERN: &str = "^#[0-9a-fA-F]{6}$";

fn choice(key: &str, value: &str, description: Option<&str>) -> Choice {
    let label = catalogue(&format!("{key}.{value}"))
        .or_else(|| description.map(|d| sentence(d, value)))
        .unwrap_or_else(|| humanise(value));
    Choice {
        value: Value::from(value),
        label,
    }
}

/// A Library check severity's label: its check's title.
fn check_title(key: &str) -> Option<String> {
    let check = key.strip_prefix(super::LIBRARY_SEVERITIES)?;
    Some(crate::messages::check_title(check))
}

/// The catalogue's label for a key, `pref-<key>` with `.` and `_` written as `-`.
fn catalogue(key: &str) -> Option<String> {
    let id = format!("pref-{}", key.replace(['.', '_'], "-"));
    i18n::has_key(&id).then(|| i18n::translate(&id, &[]))
}

/// The one-line caption under a setting, where the catalogue has one
/// (`pref-<key>-caption`).
pub fn caption(key: &str) -> Option<String> {
    catalogue(&format!("{key}.caption"))
}

/// A description as a label: without its closing full stop. A missing one falls back to
/// the key's last segment.
fn sentence(description: &str, key: &str) -> String {
    let text = description.trim().trim_end_matches('.');
    if text.is_empty() {
        humanise(key.rsplit('.').next().unwrap_or(key))
    } else {
        text.to_owned()
    }
}

/// `follow_os` as `Follow os`.
fn humanise(value: &str) -> String {
    let text = value.replace('_', " ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// What a blank [`Kind::Count`] means, for its hint.
pub fn blank_count(key: &str) -> String {
    match key.starts_with("pcb.view3d.") {
        true => tr!("pref-auto"),
        false => tr!("pref-unlimited"),
    }
}
