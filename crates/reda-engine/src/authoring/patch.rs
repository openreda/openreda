//! Narrow edits of a definition, and the difference between two.

use std::collections::{BTreeMap, BTreeSet};

use reda_command::CommandError;
use reda_model::Uuid;
use reda_model::geom::{Millideg, Nm};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::definition::{Definition, Table, name_of, normal};
use crate::resolve::fault::step;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    /// Puts `value` where there is nothing yet, or at the end of a list with `-`.
    Add,
    Remove,
    Replace,
    /// Moves an entry of a list before the one at `before`, or to the end.
    Move,
    /// Sets a number that may be given with its unit, such as `"2.54 mm"` or `"45 deg"`.
    SetParameter,
}

/// One step of a patch.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    pub op: Op,
    /// The record; a new one has its UUID in its value. Left out otherwise, `path` is in the
    /// definition itself: `/root` or `/omissions`.
    #[serde(default)]
    pub target: Option<Uuid>,
    /// A JSON Pointer into the record; empty for the whole of it.
    #[serde(default)]
    pub path: String,
    /// What must be there now, or the patch is refused.
    #[serde(default, deserialize_with = "given")]
    #[schemars(with = "Value")]
    pub expected: Option<Value>,
    #[serde(default, deserialize_with = "given")]
    #[schemars(with = "Value")]
    pub value: Option<Value>,
    /// The entry of the list to move it before; the end when left out.
    #[serde(default)]
    pub before: Option<usize>,
    /// The list a whole new record goes in, such as `materials`.
    #[serde(default)]
    pub list: Option<String>,
}

/// Tells a `null` that is given from nothing.
fn given<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// Makes every step, or none. `Err` says which step and place failed.
pub fn apply(from: &Definition, operations: &[Operation]) -> Result<Definition, CommandError> {
    let mut out = from.clone();
    let mut last: BTreeMap<Uuid, usize> = BTreeMap::new();
    for (i, operation) in operations.iter().enumerate() {
        one(&mut out, operation).map_err(|why| refused(i, operation, why))?;
        if let Some(target) = target_of(operation) {
            last.insert(target, i);
        }
    }
    for (target, i) in last {
        let Some((table, value)) = out.get(target) else {
            continue;
        };
        if table.id(value) != Some(target) {
            let why = Refused::rejected("a record keeps its UUID; add a new record instead");
            return Err(refused(i, &operations[i], why));
        }
        let normal = normal(table, value).map_err(|(at, why)| {
            let why = Refused::rejected(format!("{at} {why}").trim());
            refused(i, &operations[i], why)
        })?;
        out.put(table, target, normal);
    }
    Ok(out)
}

/// The record `operation` is about. A new one brings its UUID in its value.
fn target_of(operation: &Operation) -> Option<Uuid> {
    let new = || {
        let list = operation.list.as_deref()?;
        let table = Table::ALL.into_iter().find(|t| t.name() == list)?;
        table.id(operation.value.as_ref()?)
    };
    operation.target.or_else(new)
}

struct Refused {
    conflict: bool,
    why: String,
    actual: Option<Value>,
}

impl Refused {
    fn rejected(why: impl Into<String>) -> Refused {
        Refused {
            conflict: false,
            why: why.into(),
            actual: None,
        }
    }
}

fn refused(i: usize, operation: &Operation, refused: Refused) -> CommandError {
    let message = format!(
        "operation {i} ({}): {}. Nothing was changed",
        match operation.path.as_str() {
            "" => "the whole record",
            path => path,
        },
        refused.why
    );
    let mut error = match refused.conflict {
        true => CommandError::conflict(message),
        false => CommandError::rejected(message),
    };
    let diagnostic = match refused.conflict {
        true => "patch.unexpected",
        false => "patch.refused",
    };
    error.details = Some(json!({
        "diagnostic": diagnostic, "operation": i, "path": operation.path,
        "target": operation.target, "actual": refused.actual,
    }));
    error
}

fn one(out: &mut Definition, operation: &Operation) -> Result<(), Refused> {
    let Some(target) = target_of(operation) else {
        return whole(out, operation);
    };
    let value = || {
        let value = operation.value.clone();
        value.ok_or_else(|| Refused::rejected("it needs a `value`"))
    };
    let found = out.get(target).map(|(table, value)| (table, value.clone()));
    if operation.path.is_empty() {
        expect(operation, found.as_ref().map(|(_, value)| value))?;
        match (operation.op, found) {
            (Op::Add, Some(_)) => return Err(Refused::rejected("the record is there already")),
            (Op::Add, None) => {
                let list = operation.list.as_deref().unwrap_or_default();
                let table = Table::ALL.into_iter().find(|t| t.name() == list);
                let table = table.ok_or_else(|| {
                    Refused::rejected("a new record needs `list`, such as `materials`")
                })?;
                out.put(table, target, value()?);
            }
            (Op::Remove, Some((table, _))) => {
                (out.records.get_mut(&table).into_iter()).for_each(|r| drop(r.remove(&target)));
            }
            (Op::Replace, Some((table, _))) => out.put(table, target, value()?),
            (_, None) => return Err(missing(target)),
            _ => return Err(Refused::rejected("it needs a `path` in the record")),
        }
        return Ok(());
    }
    let (table, mut record) = found.ok_or_else(|| missing(target))?;
    edit(&mut record, operation)?;
    out.put(table, target, record);
    Ok(())
}

fn missing(target: Uuid) -> Refused {
    Refused::rejected(format!("the draft has no record {target}"))
}

/// A step in the definition's own fields.
fn whole(out: &mut Definition, operation: &Operation) -> Result<(), Refused> {
    let mut fields = json!({"root": out.root, "omissions": out.omissions});
    let own = ["/root", "/omissions"];
    let fits = (own.iter()).any(|o| {
        operation.path == *o
            || operation
                .path
                .strip_prefix(o)
                .is_some_and(|r| r.starts_with('/'))
    });
    if !fits {
        return Err(Refused::rejected(
            "name the record in `target`, or for a new one the `list` it goes in; without them \
             only /root and /omissions can be edited",
        ));
    }
    edit(&mut fields, operation)?;
    let mut value = out.value();
    value["root"] = fields["root"].take();
    value["omissions"] = fields["omissions"].take();
    let text = serde_json::to_vec(&value).map_err(|e| Refused::rejected(e.to_string()))?;
    *out = Definition::stored(&text).map_err(Refused::rejected)?;
    Ok(())
}

fn expect(operation: &Operation, actual: Option<&Value>) -> Result<(), Refused> {
    match &operation.expected {
        Some(expected) if Some(expected) != actual => Err(Refused {
            conflict: true,
            why: format!(
                "it is {}, not {expected} as expected",
                actual.map_or("missing".into(), Value::to_string)
            ),
            actual: actual.cloned(),
        }),
        _ => Ok(()),
    }
}

fn edit(record: &mut Value, operation: &Operation) -> Result<(), Refused> {
    let path = &operation.path;
    let (parent, key) = path
        .rsplit_once('/')
        .ok_or_else(|| Refused::rejected("a `path` starts with /"))?;
    let key = key.replace("~1", "/").replace("~0", "~");
    let actual = record.pointer(path).cloned();
    expect(operation, actual.as_ref())?;
    let nowhere = || Refused::rejected(format!("there is no {path}"));
    let value = || {
        let value = operation.value.clone();
        value.ok_or_else(|| Refused::rejected("it needs a `value`"))
    };
    let place = record.pointer_mut(parent);
    let place = place.ok_or_else(|| Refused::rejected(format!("there is no {parent}")))?;
    match (operation.op, place) {
        (Op::Add, Value::Object(fields)) => {
            if fields.contains_key(&key) {
                return Err(Refused::rejected("it is there already; use replace"));
            }
            fields.insert(key, value()?);
        }
        (Op::Add, Value::Array(items)) => {
            let at = match key.as_str() {
                "-" => Some(items.len()),
                key => key.parse().ok().filter(|at| *at <= items.len()),
            };
            items.insert(at.ok_or_else(nowhere)?, value()?);
        }
        (Op::Remove, Value::Object(fields)) => {
            fields.remove(&key).ok_or_else(nowhere)?;
        }
        (Op::Remove, Value::Array(items)) => {
            let at: Option<usize> = key.parse().ok().filter(|at| *at < items.len());
            items.remove(at.ok_or_else(nowhere)?);
        }
        (Op::Move, Value::Array(items)) => {
            let at: Option<usize> = key.parse().ok().filter(|at| *at < items.len());
            let at = at.ok_or_else(nowhere)?;
            let before = operation.before.unwrap_or(items.len());
            if before > items.len() {
                return Err(Refused::rejected(format!("there is no entry {before}")));
            }
            let item = items.remove(at);
            items.insert(before - usize::from(before > at), item);
        }
        (Op::Move, _) => return Err(Refused::rejected("only an entry of a list can be moved")),
        (Op::Replace | Op::SetParameter, place) => {
            let new = match operation.op {
                Op::SetParameter => parameter(value()?, actual.as_ref())?,
                _ => value()?,
            };
            let slot = match place {
                Value::Object(fields) => fields.get_mut(&key),
                Value::Array(items) => key.parse().ok().and_then(|at: usize| items.get_mut(at)),
                _ => None,
            };
            *slot.ok_or_else(nowhere)? = new;
        }
        _ => return Err(nowhere()),
    }
    Ok(())
}

/// A number given with its unit, in nm or millidegrees.
fn parameter(value: Value, now: Option<&Value>) -> Result<Value, Refused> {
    let Value::String(text) = &value else {
        return Ok(value);
    };
    if !now.is_some_and(Value::is_i64) {
        return Ok(value);
    }
    let length = Nm::parse(text).map(|nm| nm.0);
    let number = length.or_else(|_| Millideg::parse(text).map(|a| a.0));
    match number {
        Ok(number) => Ok(number.into()),
        Err(_) => Err(Refused::rejected(format!(
            "{text:?} isn't a length such as \"2.54 mm\" or an angle such as \"45 deg\" that is \
             a whole number of nm or millidegrees"
        ))),
    }
}

/// What a change is about.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    /// The shape, the Pads, the contacts.
    Mechanical,
    /// Materials, finishes, fonts and print.
    Appearance,
    /// Pins, Pads and Symbols.
    Mapping,
    Evidence,
    Properties,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Added,
    Removed,
    Changed,
}

/// A place in a record with another value than before.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Difference {
    pub path: String,
    /// `null` when there was nothing.
    pub from: Value,
    pub to: Value,
}

/// How a record differs.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Change {
    pub id: Uuid,
    /// The list it is in, such as `materials`.
    pub list: &'static str,
    pub name: String,
    pub what: What,
    pub areas: BTreeSet<Area>,
    /// Up to 200 places. A record that is new or gone has none; a correction has the
    /// value it corrects.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub differences: Vec<Difference>,
}

/// How `to` differs from `from`, record by record, and in what is left out on purpose.
pub fn diff(from: &Definition, to: &Definition) -> Vec<Change> {
    let ids: BTreeSet<Uuid> = from.iter().chain(to.iter()).map(|(_, id, _)| id).collect();
    let records = (ids.into_iter()).filter_map(|id| between(id, from.get(id), to.get(id)));
    // A correction is about its Part.
    let corrected = |here: &Definition, there: &Definition, what: What| {
        let own = here
            .corrections
            .iter()
            .filter(|c| !there.corrections.contains(c));
        own.filter_map(|correction| {
            Some(Change {
                id: correction["target"].as_str()?.parse().ok()?,
                list: "corrections",
                name: correction["property"].as_str()?.to_owned(),
                what,
                areas: BTreeSet::from([Area::Properties]),
                differences: vec![Difference {
                    path: String::new(),
                    from: correction["old"].clone(),
                    to: correction["new"].clone(),
                }],
            })
        })
        .collect::<Vec<_>>()
    };
    let of = |here: &Definition, there: &Definition, what: What| {
        let own = here
            .omissions
            .iter()
            .filter(|o| !there.omissions.contains(o));
        own.filter_map(|omission| {
            Some(Change {
                id: omission["id"].as_str()?.parse().ok()?,
                list: "omissions",
                name: omission["what"].as_str()?.to_owned(),
                what,
                areas: BTreeSet::from([Area::Properties]),
                differences: Vec::new(),
            })
        })
        .collect::<Vec<_>>()
    };
    records
        .chain(of(from, to, What::Removed))
        .chain(of(to, from, What::Added))
        .chain(corrected(from, to, What::Removed))
        .chain(corrected(to, from, What::Added))
        .collect()
}

/// How one record differs; `None` when it doesn't.
pub fn between(
    id: Uuid,
    from: Option<(Table, &Value)>,
    to: Option<(Table, &Value)>,
) -> Option<Change> {
    let (table, value) = to.or(from)?;
    let what = match (from, to) {
        (Some(from), Some(to)) if from == to => return None,
        (Some(_), Some(_)) => What::Changed,
        (None, _) => What::Added,
        (_, None) => What::Removed,
    };
    let mut differences = Vec::new();
    if let (Some((_, from)), Some((_, to))) = (from, to) {
        compare(from, to, String::new(), &mut differences);
        differences.truncate(200);
    }
    let areas = match what {
        What::Changed => differences.iter().map(|d| area(table, &d.path)).collect(),
        _ => BTreeSet::from([area(table, "")]),
    };
    Some(Change {
        id,
        list: table.name(),
        name: name_of(table, value),
        what,
        areas,
        differences,
    })
}

fn compare(from: &Value, to: &Value, at: String, out: &mut Vec<Difference>) {
    match (from, to) {
        _ if from == to => {}
        (Value::Object(a), Value::Object(b)) => {
            let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
            for key in keys {
                let at = format!("{at}{}", step(key));
                let of = |fields: &serde_json::Map<String, Value>| {
                    fields.get(key).cloned().unwrap_or_default()
                };
                compare(&of(a), &of(b), at, out);
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (a, b)) in a.iter().zip(b).enumerate() {
                compare(a, b, format!("{at}/{i}"), out);
            }
        }
        _ => out.push(Difference {
            path: at,
            from: from.clone(),
            to: to.clone(),
        }),
    }
}

fn area(table: Table, path: &str) -> Area {
    let starts = |prefix: &str| path.starts_with(prefix);
    match table {
        Table::Models => match path.strip_prefix("/files/") {
            Some(file)
                if file.starts_with("variants")
                    || file.starts_with("resources")
                    || matches!(file, "materials.json" | "surfaces.json") =>
            {
                Area::Appearance
            }
            Some("evidence.json") => Area::Evidence,
            _ => Area::Mechanical,
        },
        Table::Footprints => Area::Mechanical,
        Table::Materials | Table::Fonts | Table::Markings | Table::Codes => Area::Appearance,
        Table::Symbols => Area::Mapping,
        Table::Evidence => Area::Evidence,
        Table::Families if starts("/pinouts") => Area::Mapping,
        Table::Families if starts("/sources") => Area::Evidence,
        Table::Families if starts("/markings") => Area::Appearance,
        Table::Families if starts("/sizes") => Area::Mechanical,
        Table::Parts if starts("/row/pinout") || starts("/part/pin_map") => Area::Mapping,
        Table::Parts if starts("/row/finishes") => Area::Appearance,
        Table::Parts if starts("/row/source") => Area::Evidence,
        Table::Families | Table::Parts => Area::Properties,
    }
}
