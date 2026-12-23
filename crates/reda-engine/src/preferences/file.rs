//! Reading `preferences.toml` key by key, and editing one key in place.

use std::io::ErrorKind;

use reda_command::{CommandError, UserDirs};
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
    let mut doc = text.parse::<DocumentMut>().map_err(|e| {
        CommandError::rejected(format!(
            "{} does not parse, so REDA will not overwrite it; fix it first: {e}",
            path.display()
        ))
    })?;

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

    for (old, _) in aliases.iter().filter(|(_, new)| *new == key) {
        remove_leaf(doc.as_table_mut(), &segments(old));
    }
    drop_retired(&mut doc);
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
    let text = match crate::fs::read_to_string(&dirs.files, &path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(CommandError::internal(format!(
                "reading {}: {e}",
                path.display()
            )));
        }
    };
    let mut doc = text.parse::<DocumentMut>().map_err(|e| {
        CommandError::rejected(format!(
            "{} does not parse, so REDA will not overwrite it; fix it first: {e}",
            path.display()
        ))
    })?;
    let (current, _) = read_doc(&doc, ALIASES);
    let defaults = defaults();
    let mut changed: Vec<String> = Vec::new();
    for key in keys {
        let key = canonical(key, ALIASES);
        if leaf(&current, key) != leaf(&defaults, key) && !changed.iter().any(|k| k == key) {
            changed.push(key.to_owned());
        }
        for (old, _) in ALIASES.iter().filter(|(_, new)| *new == key) {
            remove_leaf(doc.as_table_mut(), &segments(old));
        }
        remove_leaf(doc.as_table_mut(), &segments(key));
    }
    let (values, _) = read_doc(&doc, ALIASES);
    for key in keys {
        refuse_wheel_clash(&values, canonical(key, ALIASES))?;
    }
    drop_retired(&mut doc);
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
    let mut leaves = Vec::new();
    collect_leaves(doc.as_table(), "", &mut leaves);
    leaves.sort_by_key(|(key, _)| canonical(key, aliases) == key.as_str());

    let defaults = defaults();
    let mut values = defaults.clone();
    let mut warnings = Vec::new();
    for (key, value) in leaves {
        let key = canonical(&key, aliases).to_owned();
        if let Some(now) = retired(&key) {
            warnings.push(format!(
                "preferences.toml: {key} is dropped: Object Defaults are under {now} now"
            ));
            continue;
        }
        if leaf(&defaults, &key).is_none() {
            warnings.push(format!(
                "preferences.toml: {key} is not a Preference; ignored"
            ));
            continue;
        }
        let result = to_json(&value)
            .ok_or_else(|| "this kind of value is not supported".to_owned())
            .and_then(|v| apply(&mut values, &key, v));
        if let Err(why) = result {
            warnings.push(format!(
                "preferences.toml: {key} is invalid ({why}); using the default"
            ));
        }
    }
    (values, warnings)
}

/// Where the kind of value a retired `key` held lives now, if it is retired.
pub(super) fn retired(key: &str) -> Option<&'static str> {
    RETIRED
        .iter()
        .find(|(prefix, _)| key.starts_with(prefix))
        .map(|(_, now)| *now)
}

/// Takes every retired key out of `doc`, keeping their sections and comments.
pub(super) fn drop_retired(doc: &mut DocumentMut) {
    let mut leaves = Vec::new();
    collect_leaves(doc.as_table(), "", &mut leaves);
    for (key, _) in leaves {
        if retired(&key).is_some() {
            remove_leaf(doc.as_table_mut(), &segments(&key));
        }
    }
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
