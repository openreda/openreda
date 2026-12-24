//! What a Part prints: one
//! evaluator that turns a print rule and a Part's properties into a text or colour bands,
//! and the font and the ink the rule names. Everyone who shows or checks a Part's print
//! asks here, and has [`reda_3d::lay`] put the text in its place.

mod format;

use std::collections::BTreeMap;
use std::sync::Arc;

use reda_3d::{PrintFace, PrintText, Unprintable, face_key, misplaced_marks, misplaced_rings};
use reda_model::Uuid;
use reda_package::Package;
use reda_package::records::{Material, Region, Scope};
use reda_package::sha256_hex;
use reda_render::LetterFont;
use serde_json::Value;

use format::Inputs;

/// What a rule prints for one Part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Printed {
    /// Nothing: a confirmed blank, or a mark nobody knows.
    Nothing,
    /// One line of text.
    Text(String),
    /// Colours, in reading order.
    Bands(Vec<String>),
    /// A picture, as it is.
    Picture,
}

/// A property's value as the text the rules read.
pub fn property(value: &Value) -> String {
    (value.as_str()).map_or_else(|| value.to_string(), str::to_owned)
}

/// What a family's Part is called: its MPN, or the `Name` a Generic one has instead. Empty for
/// one that has neither.
pub(crate) fn name(properties: &BTreeMap<String, Value>, generic: bool) -> String {
    let name = if generic { "Name" } else { "MPN" };
    let name = properties.get(name).map(property).unwrap_or_default();
    name.trim().to_owned()
}

/// Finds a field of a placed Component by its name; `None` for one that is empty.
pub type Field<'a> = &'a dyn Fn(&str) -> Option<String>;

/// What a rule reads of a Part.
#[derive(Clone, Copy)]
pub struct Given<'a> {
    /// What its family's row says.
    pub properties: &'a BTreeMap<String, Value>,
    /// The fields of the Component, for a Generic Part; `None` for every other.
    pub fields: Option<Field<'a>>,
}

/// Whose print is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Whose {
    pub part: Uuid,
    pub family: Uuid,
    /// Whether the family is a Generic convention rather than one maker's series.
    pub generic: bool,
}

/// The rules that speak for one Part, and the places two of them claim.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chosen {
    /// One per place, in the order they were given.
    pub rules: Vec<Arc<Value>>,
    /// The roles for which two rules of one kind compete, so neither speaks.
    pub contested: Vec<String>,
}

/// Which of `rules` speak for `whose` Part:
/// in each place its own, else its family's, else one common to every use. A mark nobody
/// knows leaves the word to the next; a confirmed blank doesn't. For `None`, a Component that
/// isn't the Part it was, only common ones speak.
pub fn choose(rules: &[Arc<Value>], whose: Option<Whose>) -> Chosen {
    let level = |rule: &Value| {
        let owner = |id: Uuid| rule["owner"].as_str() == Some(&id.to_string());
        match (rule["scope"].as_str()?, whose) {
            ("part", Some(w)) if owner(w.part) => Some(2),
            ("family", Some(w)) if owner(w.family) => Some(1),
            ("generic", Some(w)) if w.generic && owner(w.family) => Some(1),
            ("common", _) => Some(0),
            _ => None,
        }
    };
    let mut out = Chosen::default();
    type Level<'a> = (u8, &'a Arc<Value>);
    let mut places: Vec<(&str, Vec<Level<'_>>)> = Vec::new();
    for rule in rules {
        let Some(level) = level(rule) else {
            continue;
        };
        // One for a particular region has that place to itself.
        let place = rule["role"].as_str().or(rule["id"].as_str());
        let place = place.unwrap_or_default();
        match places.iter_mut().find(|(name, _)| *name == place) {
            Some((_, there)) => there.push((level, rule)),
            None => places.push((place, vec![(level, rule)])),
        }
    }
    for (place, there) in places {
        for level in [2, 1, 0] {
            let mut own = there.iter().filter(|(l, _)| *l == level).map(|(_, r)| *r);
            let (Some(rule), other) = (own.next(), own.next()) else {
                continue;
            };
            if other.is_some() {
                out.contested.push(place.to_owned());
                break;
            }
            if rule["content"]["kind"] != "unknown" {
                out.rules.push(rule.clone());
                break;
            }
        }
    }
    out
}

/// The names of what `content` reads from `source`: a `property`, a `field` or a
/// `constant`.
pub fn reads<'a>(content: &'a Value, source: &'a str) -> impl Iterator<Item = &'a str> {
    let pieces = content["pieces"].as_array().into_iter().flatten();
    (pieces.chain([content]))
        .flat_map(|p| p["inputs"].as_array().into_iter().flatten())
        .filter(move |i| i["source"] == source)
        .filter_map(|i| i["value"].as_str())
}

/// `text`, which `rule` gives, as it is laid out.
pub fn text(rule: &Value, text: String, font: Arc<LetterFont>, ink: Option<Material>) -> PrintText {
    PrintText {
        role: rule["role"].as_str().unwrap_or_default().to_owned(),
        text,
        font,
        ink,
        spacing: rule["style"]["spacing"].as_i64().unwrap_or_default(),
        // The table's schema was checked, so one that is there can be read.
        profile: serde_json::from_value(rule["style"]["profile"].clone()).ok(),
    }
}

/// What a rule with this `content` prints for the Part `given`. `codes` gives a code table
/// by its UUID. `Err` says why it can't be written.
pub fn printed(
    content: &Value,
    given: Given<'_>,
    codes: &dyn Fn(Uuid) -> Option<Arc<Value>>,
) -> Result<Printed, String> {
    match content["kind"].as_str().unwrap_or_default() {
        "blank" | "unknown" => Ok(Printed::Nothing),
        "art" => Ok(Printed::Picture),
        "literal" => Ok(Printed::Text(property(&content["text"]))),
        "formatter" if content["formatter"] == "bands" => {
            known(content)?;
            format::bands(&inputs(content, given)?).map(Printed::Bands)
        }
        "formatter" => piece(content, given, codes).map(Printed::Text),
        "joined" => {
            let pieces = content["pieces"].as_array().into_iter().flatten();
            let texts = pieces.enumerate().map(|(i, p)| {
                piece(p, given, codes).map_err(|why| format!("in piece {}, {why}", i + 1))
            });
            texts.collect::<Result<String, _>>().map(Printed::Text)
        }
        other => Err(format!(
            "this version of REDA doesn't know the content {other:?}"
        )),
    }
}

/// One formatter's text.
fn piece(
    piece: &Value,
    given: Given<'_>,
    codes: &dyn Fn(Uuid) -> Option<Arc<Value>>,
) -> Result<String, String> {
    known(piece)?;
    let inputs = inputs(piece, given)?;
    if piece["formatter"] != "lookup" {
        return format::text(piece["formatter"].as_str().unwrap_or_default(), &inputs);
    }
    let value = inputs.get("value").ok_or("it has no input \"value\"")?;
    let table = piece["table"]["id"].as_str().and_then(|id| id.parse().ok());
    let table = table
        .and_then(codes)
        .ok_or("its code table can't be used")?;
    let mut entries = table["entries"].as_array().into_iter().flatten();
    let entry = entries.find(|e| e["value"] == **value);
    let entry = entry.ok_or_else(|| format!("{value:?} isn't in the table {}", table["name"]))?;
    Ok(property(&entry["code"]))
}

/// Every formatter is version 1 so far.
fn known(piece: &Value) -> Result<(), String> {
    match piece["version"].as_i64() {
        Some(1) => Ok(()),
        _ => Err(format!(
            "this version of REDA doesn't know version {} of the formatter {}",
            piece["version"], piece["formatter"]
        )),
    }
}

fn inputs(piece: &Value, given: Given<'_>) -> Result<Inputs, String> {
    let mut out = Inputs::new();
    for input in piece["inputs"].as_array().into_iter().flatten() {
        let named = property(&input["value"]);
        let value = match input["source"].as_str() {
            Some("constant") => named,
            Some("property") => match given.properties.get(&named) {
                Some(value) => property(value),
                None => return Err(format!("it reads {named}, which the Part hasn't")),
            },
            _ => {
                let fields = given.fields;
                let fields = fields.ok_or("it reads a field, which only a Generic Part has")?;
                fields(&named).ok_or_else(|| format!("it needs {named}, which is empty"))?
            }
        };
        if (out.insert(property(&input["name"]), value)).is_some() {
            return Err(format!("it has two inputs called {}", input["name"]));
        }
    }
    Ok(out)
}

/// The place `role` names for print in `package`: its only layout or sequence of that role.
pub fn place<'p>(package: &'p Package, role: &str) -> Result<&'p Region, String> {
    let places: Vec<&Region> = (package.surfaces.values())
        .filter(|r| r.role.as_deref() == Some(role))
        .filter(|r| matches!(r.scope, Scope::Layout { .. } | Scope::Sequence {}))
        .collect();
    match places[..] {
        [place] => Ok(place),
        _ => Err(format!(
            "its shape has {} places for the print {role:?}, not one",
            places.len()
        )),
    }
}

/// The marks of `package` that lie where they can't be printed on its `faces`, and the rings
/// without a turned body under them, by role or id, and why. One on a face REDA can't print
/// on yet isn't misplaced.
pub fn misplaced(
    package: &Package,
    faces: &BTreeMap<Uuid, Result<PrintFace, Unprintable>>,
) -> Vec<String> {
    let known = |row: Uuid| {
        let key = package.surfaces.get(&row).and_then(face_key);
        key.is_some_and(|k| matches!(faces.get(&k), Some(Ok(_))))
    };
    let marks = misplaced_marks(package, faces).into_iter();
    (marks.filter(|(row, _)| known(*row)))
        .chain(misplaced_rings(package))
        .map(|(row, why)| {
            let region = &package.surfaces[&row];
            let name = region.role.clone().unwrap_or_else(|| row.to_string());
            format!(
                "the {} {name:?} can't be printed: {why}",
                region.scope.name()
            )
        })
        .collect()
}

/// The font a Library's `record` (the object of its `font.json`) names, from the `bytes` of
/// its file. It is that font or none: another file, or one that measures otherwise than the
/// record says, is an error and never a stand-in.
pub fn font(record: &Value, bytes: &[u8]) -> Result<LetterFont, String> {
    if record["resource"].as_str() != Some(&sha256_hex(bytes)) {
        return Err("its file isn't the one it names".into());
    }
    let read = LetterFont::from_bytes(bytes).map_err(|e| format!("its file is {e}"))?;
    let (em, capital) = read.measures();
    let said = |name: &str| record[name].as_u64().unwrap_or_default();
    if said("em") != u64::from(em) {
        return Err(format!(
            "its file has {em} units to the em, not {}",
            said("em")
        ));
    }
    match capital {
        Some(capital) if said("capital") != u64::from(capital) => Err(format!(
            "the capitals of its file are {capital} units high, not {}",
            said("capital")
        )),
        Some(_) => Ok(read),
        // The file doesn't say, so the record does.
        None => {
            let capital = u16::try_from(said("capital")).ok().filter(|c| *c > 0);
            let capital = capital.ok_or("its capitals can't be that high")?;
            Ok(read.with_capital(capital))
        }
    }
}

/// The finish of a Library's `record` (the object of a `materials/` file).
pub fn material(record: &Value) -> Result<Material, String> {
    let mut finish = record["finish"].clone();
    finish["id"] = record["id"].clone();
    if let Some(kind) = record.get("kind") {
        finish["kind"] = kind.clone();
    }
    serde_json::from_value(finish).map_err(|e| format!("its finish can't be used: {e}"))
}
