//! Reading `preferences.toml` key by key, and editing one key in place.

use std::io::ErrorKind;

use reda_command::{CommandError, UserDirs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use toml_edit::{DocumentMut, Item, Table, TableLike};

use super::{ALIASES, KEPT_AT_DEFAULT, Preferences, RETIRED};

/// The Preferences as read from the file, with a warning for every key that was ignored.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    pub values: Preferences,
    pub warnings: Vec<String>,
}

/// Reads the user's `preferences.toml`. A missing file means every default; a file that
/// cannot be read or parsed gives the defaults and a warning.
pub fn load(dirs: &UserDirs) -> Loaded {
    let path = dirs.preferences_file();
    match crate::fs::read_to_string(&dirs.files, &path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == ErrorKind::NotFound => parse(""),
        Err(e) => Loaded {
            values: Preferences::default(),
            warnings: vec![format!("could not read {}: {e}", path.display())],
        },
    }
}

/// Reads the text of a `preferences.toml`.
pub fn parse(text: &str) -> Loaded {
    parse_with(text, ALIASES)
}

pub(super) fn parse_with(text: &str, aliases: &[(&str, &str)]) -> Loaded {
    match text.parse::<DocumentMut>() {
        Ok(doc) => {
            let (mut values, mut warnings) = read_doc(&doc, aliases);
            untangle_wheel(&mut values, &mut warnings);
            Loaded {
                values: serde_json::from_value(values).expect("read_doc keeps the values valid"),
                warnings,
            }
        }
        Err(e) => Loaded {
            values: Preferences::default(),
            warnings: vec![format!(
                "preferences.toml does not parse, so every Preference is at its default: {e}"
            )],
        },
    }
}

/// The user's file, to change and write back. The settings of an earlier REDA are brought
/// forward first ([`settings`](crate::settings)): without a copy of them nothing is written.
pub(super) fn to_change(dirs: &UserDirs) -> Result<DocumentMut, CommandError> {
    crate::settings::before_write(dirs)?;
    let path = dirs.preferences_file();
    let text = match crate::fs::read_to_string(&dirs.files, &path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(CommandError::internal(format!(
                "reading {}: {e}",
                path.display()
            )));
        }
    };
    text.parse::<DocumentMut>().map_err(|e| {
        CommandError::rejected(format!(
            "{} does not parse, so REDA will not overwrite it; fix it first: {e}",
            path.display()
        ))
    })
}

/// What bringing the file of an earlier REDA forward does to one key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct KeyChange {
    pub key: String,
    /// What the file said.
    pub value: Value,
    pub now: KeyFate,
    /// The new name (each, with a comma between, where it was split), where the value is set
    /// now, or why it can't be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// What became of a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyFate {
    /// It has another name now and keeps its value.
    Renamed,
    /// It is gone, and its value with it.
    Dropped,
    /// Its value can't be read any more: the default is used.
    Reset,
    /// This REDA doesn't know it. It stays in the file, unused.
    Unknown,
}

/// The `text` of an earlier REDA's file as this one writes it, with every key that isn't as
/// it was. Compatible values, comments and unknown keys stay. An error says why it doesn't
/// parse.
pub fn brought_forward(text: &str) -> Result<(String, Vec<KeyChange>), String> {
    let mut doc = text.parse::<DocumentMut>().map_err(|e| e.to_string())?;
    let (_, ignored) = read_leaves(&doc, ALIASES);
    let mut leaves = Vec::new();
    collect_leaves(doc.as_table(), "", &mut leaves);
    let mut changes = Vec::new();
    for (key, item) in &leaves {
        let new = currents(key, ALIASES);
        let why = ignored.iter().find(|i| i.written == *key);
        let (now, detail) = match why {
            Some(i) => (i.fate, i.detail.clone()),
            None if new != [key.as_str()] => (KeyFate::Renamed, Some(new.join(", "))),
            None => continue,
        };
        if now != KeyFate::Unknown {
            remove_leaf(doc.as_table_mut(), &segments(key));
        }
        // The current spelling wins where both are in the file.
        if now == KeyFate::Renamed
            && let Some(value) = item.as_value()
        {
            for new in new
                .iter()
                .filter(|new| !leaves.iter().any(|(k, _)| k == *new))
            {
                set_leaf(doc.as_table_mut(), &segments(new), value.clone());
            }
        }
        changes.push(KeyChange {
            key: key.clone(),
            value: to_json(item).unwrap_or_else(|| Value::String(item.to_string())),
            now,
            detail,
        });
    }
    Ok((doc.to_string(), changes))
}

/// Sets one Preference in the user's file and returns its new value. The file is re-read
/// first and only the touched key changes; `null` removes the key, and so does setting the
/// default value, except for a key of [`KEPT_AT_DEFAULT`]. The write goes through a temp
/// file and a rename.
pub fn set(dirs: &UserDirs, key: &str, value: Value) -> Result<Value, CommandError> {
    set_with(dirs, key, value, ALIASES)
}

pub(super) fn set_with(
    dirs: &UserDirs,
    key: &str,
    value: Value,
    aliases: &[(&str, &str)],
) -> Result<Value, CommandError> {
    let key = canonical(key, aliases);
    let defaults = defaults();
    let Some(default) = leaf(&defaults, key).cloned() else {
        return Err(CommandError::invalid_params(
            "/key",
            format!("{key} is not a Preference"),
        ));
    };

    let path = dirs.preferences_file();
    let mut doc = to_change(dirs)?;

    let reset = value.is_null();
    let (mut current, _) = read_doc(&doc, aliases);
    let new = if reset {
        apply(&mut current, key, default.clone())
            .map_err(|why| CommandError::rejected(format!("{key}: {why}")))?;
        default.clone()
    } else {
        apply(&mut current, key, value)
            .map_err(|why| CommandError::invalid_params("/value", format!("{key}: {why}")))?;
        leaf(&current, key).cloned().expect("a known key")
    };
    refuse_wheel_clash(&current, key)?;

    drop_old_spellings(&mut doc, key, aliases);
    if reset || (new == default && !KEPT_AT_DEFAULT.contains(&key)) {
        remove_leaf(doc.as_table_mut(), &segments(key));
    } else {
        set_leaf(doc.as_table_mut(), &segments(key), to_toml(&new)?);
    }

    crate::fs::write(&dirs.files, &path, doc.to_string().into_bytes())
        .map_err(|e| CommandError::internal(format!("writing {}: {e}", path.display())))?;
    Ok(new)
}

/// Puts `keys` back to their defaults in one write, keeping every other line, and returns
/// the keys whose value changed, sorted. Every key must be a Preference (checked by the
/// caller); an old spelling is removed too.
pub fn reset(dirs: &UserDirs, keys: &[String]) -> Result<Vec<String>, CommandError> {
    let path = dirs.preferences_file();
    let mut doc = to_change(dirs)?;
    let text = doc.to_string();
    let (current, _) = read_doc(&doc, ALIASES);
    let defaults = defaults();
    let mut changed: Vec<String> = Vec::new();
    for key in keys {
        let key = canonical(key, ALIASES);
        if leaf(&current, key) != leaf(&defaults, key) && !changed.iter().any(|k| k == key) {
            changed.push(key.to_owned());
        }
        drop_old_spellings(&mut doc, key, ALIASES);
        remove_leaf(doc.as_table_mut(), &segments(key));
    }
    let (values, _) = read_doc(&doc, ALIASES);
    for key in keys {
        refuse_wheel_clash(&values, canonical(key, ALIASES))?;
    }
    let after = doc.to_string();
    if after != text {
        crate::fs::write(&dirs.files, &path, after.into_bytes())
            .map_err(|e| CommandError::internal(format!("writing {}: {e}", path.display())))?;
    }
    changed.sort();
    Ok(changed)
}

/// `prefs` with the dotted `key` set to `value`, checked as a write would check it, without
/// touching the file: for values a front end keeps for the session. Refuses an unknown key
/// with why.
pub fn applied(prefs: &Preferences, key: &str, value: Value) -> Result<Preferences, String> {
    let key = canonical(key, ALIASES);
    if leaf(&defaults(), key).is_none() {
        return Err(format!("{key} is not a Preference"));
    }
    let mut json = serde_json::to_value(prefs).expect("Preferences serialise");
    apply(&mut json, key, value).map_err(|why| format!("{key}: {why}"))?;
    Ok(serde_json::from_value(json).expect("apply keeps the values valid"))
}

/// The value of a dotted key (or an old spelling of one) in `prefs`, with the current
/// spelling of the key; `None` when the key is not a Preference.
pub fn value_of<'k>(prefs: &Preferences, key: &'k str) -> Option<(&'k str, Value)> {
    let key = canonical(key, ALIASES);
    let json = serde_json::to_value(prefs).expect("Preferences serialise");
    Some((key, leaf(&json, key)?.clone()))
}

/// The wheel table of a valid Preferences value.
fn wheel_of(values: &Value) -> super::Wheel {
    serde_json::from_value(values["canvas"]["wheel"].clone()).expect("a valid wheel table")
}

/// Refuses a change that leaves `key`, a wheel action's key, sharing its combination
/// with another action in `values`.
fn refuse_wheel_clash(values: &Value, key: &str) -> Result<(), CommandError> {
    let Some(action) = super::WheelAction::of_key(key) else {
        return Ok(());
    };
    match wheel_of(values).refusal(action) {
        Some(why) => Err(CommandError::rejected(format!("{key}: {why}"))),
        None => Ok(()),
    }
}

/// A wheel table whose actions share a combination (written by hand) falls back to the
/// REDA table's bindings, with a warning naming the two.
fn untangle_wheel(values: &mut Value, warnings: &mut Vec<String>) {
    let mut wheel = wheel_of(values);
    let Some((a, b)) = wheel.clash() else {
        return;
    };
    warnings.push(format!(
        "preferences.toml: {} and {} share {} ({} and {}); using the REDA wheel table",
        a.title(),
        b.title(),
        wheel.binding(a).describe(),
        a.key(),
        b.key()
    ));
    let reda = super::WheelPreset::Reda.table();
    for action in super::WheelAction::ALL {
        wheel.bind(action, reda.binding(action));
    }
    values["canvas"]["wheel"] = serde_json::to_value(wheel).expect("Preferences serialise");
}

/// The defaults as JSON: every leaf is a key.
pub(super) fn defaults() -> Value {
    serde_json::to_value(Preferences::default()).expect("Preferences serialise")
}

pub(super) fn canonical<'a>(key: &'a str, aliases: &[(&'a str, &'a str)]) -> &'a str {
    aliases
        .iter()
        .find(|(old, _)| *old == key)
        .map_or(key, |(_, new)| new)
}

/// The keys `key` is read as: those that took its place, or itself.
fn currents<'a>(key: &'a str, aliases: &[(&'a str, &'a str)]) -> Vec<&'a str> {
    let new: Vec<&str> = (aliases.iter())
        .filter(|(old, _)| *old == key)
        .map(|(_, new)| *new)
        .collect();
    if new.is_empty() { vec![key] } else { new }
}

/// Takes the old spellings of `key` out of `doc`. The other keys one of them was split into
/// keep its value, each under its own name unless it is there already.
pub(super) fn drop_old_spellings(doc: &mut DocumentMut, key: &str, aliases: &[(&str, &str)]) {
    let table = doc.as_table_mut();
    for (old, _) in aliases.iter().filter(|(_, new)| *new == key) {
        let mut leaves = Vec::new();
        collect_leaves(table, "", &mut leaves);
        let held = |key: &str| leaves.iter().find(|(k, _)| k == key).map(|(_, item)| item);
        if let Some(value) = held(old).and_then(Item::as_value) {
            for other in currents(old, aliases) {
                if other != key && held(other).is_none() {
                    set_leaf(table, &segments(other), value.clone());
                }
            }
        }
        remove_leaf(table, &segments(old));
    }
}

pub(super) fn segments(key: &str) -> Vec<&str> {
    key.split('.').collect()
}

/// The value at a dotted key, if the key is a leaf (not a section).
pub(super) fn leaf<'v>(json: &'v Value, key: &str) -> Option<&'v Value> {
    let mut node = json;
    for segment in key.split('.') {
        node = node.as_object()?.get(segment)?;
    }
    (!node.is_object()).then_some(node)
}

/// Sets `key` in a valid Preferences value, keeping it valid: refuses a value that does
/// not fit the schema or its range rules. Leaves `json` normalised (`2` becomes `2.0` for
/// a float).
pub(super) fn apply(json: &mut Value, key: &str, value: Value) -> Result<(), String> {
    let mut candidate = json.clone();
    let mut node = &mut candidate;
    for segment in key.split('.') {
        node = node
            .get_mut(segment)
            .expect("apply is only called for known keys");
    }
    *node = value;
    let prefs: Preferences = serde_json::from_value(candidate).map_err(|e| e.to_string())?;
    prefs.check().map_err(|(_, why)| why)?;
    *json = serde_json::to_value(prefs).expect("Preferences serialise");
    Ok(())
}

/// Every key in the file applied over the defaults, old (aliased) spellings first so the
/// current spelling wins. Returns the values and a warning per ignored key.
pub(super) fn read_doc(doc: &DocumentMut, aliases: &[(&str, &str)]) -> (Value, Vec<String>) {
    let (values, ignored) = read_leaves(doc, aliases);
    let warnings = (ignored.into_iter())
        .map(
            |Ignored {
                 key, detail, fate, ..
             }| {
                let detail = detail.unwrap_or_default();
                match fate {
                    KeyFate::Dropped => format!("preferences.toml: {key} is dropped: {detail}"),
                    KeyFate::Reset => {
                        format!("preferences.toml: {key} is invalid ({detail}); using the default")
                    }
                    _ => format!("preferences.toml: {key} is not a Preference; ignored"),
                }
            },
        )
        .collect();
    (values, warnings)
}

/// A key of the file that has no effect.
struct Ignored {
    /// As it is in the file.
    written: String,
    /// Its current spelling.
    key: String,
    fate: KeyFate,
    detail: Option<String>,
}

/// [`read_doc`], with the keys that were ignored.
fn read_leaves(doc: &DocumentMut, aliases: &[(&str, &str)]) -> (Value, Vec<Ignored>) {
    let mut leaves = Vec::new();
    collect_leaves(doc.as_table(), "", &mut leaves);
    leaves.sort_by_key(|(key, _)| canonical(key, aliases) == key.as_str());
    let leaves = (leaves.iter()).flat_map(|(written, value)| {
        let keys = currents(written, aliases).into_iter();
        keys.map(move |key| (written, key, value))
    });

    let defaults = defaults();
    let mut values = defaults.clone();
    let mut ignored = Vec::new();
    for (written, key, value) in leaves {
        let (fate, detail) = if let Some(now) = retired(key) {
            let now = format!("Object Defaults are under {now} now");
            (KeyFate::Dropped, Some(now))
        } else if leaf(&defaults, key).is_none() {
            (KeyFate::Unknown, None)
        } else {
            let result = to_json(value)
                .ok_or_else(|| "this kind of value is not supported".to_owned())
                .and_then(|v| apply(&mut values, key, v));
            match result {
                Ok(()) => continue,
                Err(why) => (KeyFate::Reset, Some(why)),
            }
        };
        ignored.push(Ignored {
            written: written.clone(),
            key: key.to_owned(),
            fate,
            detail,
        });
    }
    (values, ignored)
}

/// Where the kind of value a retired `key` held lives now, if it is retired.
pub(super) fn retired(key: &str) -> Option<&'static str> {
    RETIRED
        .iter()
        .find(|(prefix, _)| key.starts_with(prefix))
        .map(|(_, now)| *now)
}

pub(super) fn collect_leaves(table: &dyn TableLike, prefix: &str, out: &mut Vec<(String, Item)>) {
    for (name, item) in table.iter() {
        let key = format!("{prefix}{name}");
        match item.as_table_like() {
            Some(inner) => collect_leaves(inner, &format!("{key}."), out),
            None => out.push((key, item.clone())),
        }
    }
}

pub(super) fn to_json(item: &Item) -> Option<Value> {
    value_to_json(item.as_value()?)
}

fn value_to_json(value: &toml_edit::Value) -> Option<Value> {
    use toml_edit::Value as T;
    Some(match value {
        T::String(s) => Value::String(s.value().clone()),
        T::Integer(i) => Value::from(*i.value()),
        T::Float(f) => Value::from(*f.value()),
        T::Boolean(b) => Value::Bool(*b.value()),
        T::Datetime(d) => Value::String(d.value().to_string()),
        T::Array(a) => Value::Array(a.iter().map(value_to_json).collect::<Option<_>>()?),
        T::InlineTable(t) => Value::Object(
            t.iter()
                .map(|(k, v)| Some((k.to_owned(), value_to_json(v)?)))
                .collect::<Option<Map<_, _>>>()?,
        ),
    })
}

pub(super) fn to_toml(value: &Value) -> Result<toml_edit::Value, CommandError> {
    Ok(match value {
        Value::Bool(b) => (*b).into(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.into(),
            None => n.as_f64().unwrap_or_default().into(),
        },
        Value::String(s) => s.as_str().into(),
        Value::Array(items) => {
            let mut array = toml_edit::Array::new();
            for item in items {
                array.push(to_toml(item)?);
            }
            array.into()
        }
        Value::Object(map) => {
            let mut table = toml_edit::InlineTable::new();
            for (k, v) in map {
                table.insert(k, to_toml(v)?);
            }
            table.into()
        }
        Value::Null => {
            return Err(CommandError::internal(
                "a Preference value cannot be null in TOML",
            ));
        }
    })
}

/// Sets the leaf at `path`, creating sections as needed. An existing value keeps its
/// surrounding whitespace and trailing comment.
pub(super) fn set_leaf(table: &mut dyn TableLike, path: &[&str], value: toml_edit::Value) {
    match path {
        [] => {}
        [leaf] => match table.get_mut(leaf) {
            Some(Item::Value(old)) => {
                let decor = old.decor().clone();
                *old = value;
                *old.decor_mut() = decor;
            }
            Some(item) => *item = Item::Value(value),
            None => {
                table.insert(leaf, Item::Value(value));
            }
        },
        [section, rest @ ..] => {
            let item = table
                .entry(section)
                .or_insert_with(|| Item::Table(Table::new()));
            if !item.is_table_like() {
                *item = Item::Table(Table::new());
            }
            let inner = item.as_table_like_mut().expect("made a table above");
            set_leaf(inner, rest, value);
        }
    }
}

/// Removes the leaf at `path` if it is there. Sections are kept, with any comments.
pub(super) fn remove_leaf(table: &mut dyn TableLike, path: &[&str]) {
    match path {
        [] => {}
        [leaf] => {
            table.remove(leaf);
        }
        [section, rest @ ..] => {
            if let Some(inner) = table.get_mut(section).and_then(Item::as_table_like_mut) {
                remove_leaf(inner, rest);
                // A section left with nothing in it goes too, so the file keeps no empty
                // `[a.b]` headers.
                if inner.is_empty() {
                    table.remove(section);
                }
            }
        }
    }
}
