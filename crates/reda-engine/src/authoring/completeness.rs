//! What a draft still needs, Part by Part.
//! It tells apart what is missing, what a person looked for and couldn't settle, what was
//! left out on purpose, and what is wrong.

use std::collections::BTreeSet;

use reda_model::Uuid;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use super::definition::{Definition, Table, name_of};
use super::folder::family_of;
use super::review::{Claim, Standing};
use super::validate::{Diagnostic, Group, Made, Pointer, Report, Weight};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Properties,
    Geometry,
    Mappings,
    Finishes,
    Markings,
    Evidence,
    Reviews,
}

impl Section {
    const ALL: [Section; 7] = [
        Section::Properties,
        Section::Geometry,
        Section::Mappings,
        Section::Finishes,
        Section::Markings,
        Section::Evidence,
        Section::Reviews,
    ];

    /// What an omission calls it.
    pub fn name(self) -> &'static str {
        match self {
            Section::Properties => "properties",
            Section::Geometry => "geometry",
            Section::Mappings => "mappings",
            Section::Finishes => "finishes",
            Section::Markings => "markings",
            Section::Evidence => "evidence",
            Section::Reviews => "reviews",
        }
    }

    fn of(group: Group, code: &str) -> Section {
        match group {
            Group::Geometry | Group::Contacts => Section::Geometry,
            Group::Mapping => Section::Mappings,
            Group::Materials => Section::Finishes,
            Group::Markings => Section::Markings,
            Group::Evidence => Section::Evidence,
            // A reference to a record that isn't there is about whatever refers to it; the
            // Part's own record is all that is certain.
            Group::Dependencies if code == "dependency.missing" => Section::Properties,
            Group::Properties | Group::Identity | Group::Dependencies => Section::Properties,
        }
    }
}

/// Where something stands, the worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// It is there and wrong, such as a reference that leads nowhere.
    Invalid,
    /// Nobody has filled it in, or looked at it, yet.
    Missing,
    /// It is there and not settled.
    Uncertain,
    IntentionallyOmitted,
    Complete,
}

/// Why something isn't complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// A check found a fault.
    Fault,
    /// Nothing is there.
    Absent,
    /// It doesn't say where it was read.
    UnfinishedEvidence,
    /// Nobody has compared it with its document yet.
    Unreviewed,
    /// It changed after somebody compared it.
    Stale,
    /// A person looked, and the sources don't settle it.
    ReviewedUnknown,
    /// It was assumed.
    Assumption,
    /// The check that would tell was left out or couldn't be made.
    Unchecked,
    /// The draft says it was left out, and why.
    Omitted,
}

/// One thing that isn't complete.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Open {
    pub state: State,
    pub why: Why,
    pub reason: String,
    /// Where to correct it.
    pub pointers: Vec<Pointer>,
    /// The diagnostic that says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
    /// The claim it is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Standings {
    pub section: Section,
    /// The worst of `open`; complete when there is none.
    pub state: State,
    pub open: Vec<Open>,
}

/// One Part.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct PartState {
    pub id: Uuid,
    pub name: String,
    pub sections: Vec<Standings>,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Completeness {
    pub draft: Uuid,
    pub revision: String,
    pub parts: Vec<PartState>,
    /// What isn't about one Part: a file nobody can read, a record no Part uses.
    pub other: Vec<Diagnostic>,
    pub complete: bool,
}

/// The records of `definition` that the Part `id` uses, itself among them.
pub fn uses(definition: &Definition, id: Uuid) -> BTreeSet<Uuid> {
    let mut out = BTreeSet::new();
    let mut open = vec![id];
    let family = definition.get(id).and_then(|(_, value)| family_of(value));
    let size = definition
        .get(id)
        .map(|(_, v)| &v["row"]["properties"]["size"]);
    while let Some(next) = open.pop() {
        let Some((table, value)) = definition.get(next) else {
            continue;
        };
        if !out.insert(next) {
            continue;
        }
        let mut said = Vec::new();
        if table == Table::Families && Some(next) == family {
            for (name, field) in value.as_object().into_iter().flatten() {
                match (name.as_str(), field) {
                    // The other sizes are other Parts'.
                    ("sizes", Value::Array(sizes)) => {
                        let own = sizes.iter().filter(|s| Some(&s["name"]) == size);
                        own.for_each(|s| uuids(s, &mut said));
                    }
                    ("markings", Value::Array(rules)) => {
                        let mut all = Vec::new();
                        rules.iter().for_each(|r| uuids(r, &mut all));
                        let foreign = |rule: &Uuid| {
                            definition.get(*rule).is_some_and(|(_, rule)| {
                                rule["scope"] == "part" && rule["owner"] != id.to_string()
                            })
                        };
                        said.extend(all.into_iter().filter(|r| !foreign(r)));
                    }
                    _ => uuids(field, &mut said),
                }
            }
        } else {
            uuids(value, &mut said);
        }
        open.extend(said);
    }
    // A family's rows don't belong to each other, whatever names them.
    out.retain(|other| *other == id || !matches!(definition.get(*other), Some((Table::Parts, _))));
    out
}

/// Every UUID said anywhere in `value`.
pub fn uuids(value: &Value, out: &mut Vec<Uuid>) {
    match value {
        Value::String(text) if text.len() == 36 => out.extend(text.parse::<Uuid>().ok()),
        Value::Array(items) => items.iter().for_each(|item| uuids(item, out)),
        Value::Object(fields) => fields.values().for_each(|field| uuids(field, out)),
        _ => {}
    }
}

/// What each Part of `definition` still needs, by the check in `report` and the review in
/// `claims`.
pub fn completeness(definition: &Definition, report: &Report, claims: &[Claim]) -> Completeness {
    let mut told: BTreeSet<&str> = BTreeSet::new();
    let mut parts = Vec::new();
    let everything: Vec<(Uuid, String)> = (definition.parts())
        .map(|(id, value)| (id, name_of(Table::Parts, value)))
        .collect();
    for (id, name) in everything {
        let used = uses(definition, id);
        let mut found: Vec<(Section, Open)> = Vec::new();
        for one in &report.diagnostics {
            // A Part with a fault of its own says it; one that only needs a broken record is
            // told by that record, unless it is another Part's.
            if !one.affected.iter().any(|a| used.contains(a)) {
                continue;
            }
            told.insert(&one.id);
            if one.code == "dependency.fault" {
                continue;
            }
            found.push((Section::of(one.group, &one.code), of_diagnostic(one)));
        }
        absent(definition, id, &used, &mut found);
        unchecked(report, id, &used, &mut found);
        for claim in claims.iter().filter(|c| used.contains(&c.record)) {
            of_claim(definition, claim, &mut found);
        }
        for (section, open) in &mut found {
            omit(definition, &used, *section, open);
        }
        let sections = Section::ALL
            .map(|section| {
                let open: Vec<Open> = (found.iter())
                    .filter(|(s, _)| *s == section)
                    .map(|(_, open)| open.clone())
                    .collect();
                Standings {
                    section,
                    state: open
                        .iter()
                        .map(|o| o.state)
                        .min()
                        .unwrap_or(State::Complete),
                    open,
                }
            })
            .into();
        parts.push(PartState { id, name, sections });
    }
    let other: Vec<Diagnostic> = (report.diagnostics.iter())
        .filter(|d| !told.contains(d.id.as_str()))
        .cloned()
        .collect();
    let settled = |state| matches!(state, State::Complete | State::IntentionallyOmitted);
    Completeness {
        draft: report.draft,
        revision: report.revision.clone(),
        complete: !parts.is_empty()
            && other.iter().all(|d| d.severity != Weight::Error)
            && (parts.iter().flat_map(|p| &p.sections)).all(|s| settled(s.state)),
        parts,
        other,
    }
}

fn of_diagnostic(one: &Diagnostic) -> Open {
    let (state, why) = match one.code.as_str() {
        "property.missing" => (State::Missing, Why::Absent),
        "evidence.source_missing" => (State::Missing, Why::UnfinishedEvidence),
        "geometry.unproved" => (State::Uncertain, Why::Unchecked),
        _ if one.severity == Weight::Warning => (State::Uncertain, Why::Fault),
        _ => (State::Invalid, Why::Fault),
    };
    Open {
        state,
        why,
        reason: one.message.clone(),
        pointers: one.pointers.clone(),
        diagnostic: Some(one.id.clone()),
        claim: None,
    }
}

fn missing(reason: &str, record: Uuid, path: &str) -> Open {
    Open {
        state: State::Missing,
        why: Why::Absent,
        reason: reason.to_owned(),
        pointers: vec![Pointer {
            record,
            path: path.to_owned(),
        }],
        diagnostic: None,
        claim: None,
    }
}

/// What no check asks for, and a finished Part has all the same.
fn absent(
    definition: &Definition,
    id: Uuid,
    used: &BTreeSet<Uuid>,
    found: &mut Vec<(Section, Open)>,
) {
    let has = |table: Table| {
        let rows = definition.records.get(&table);
        rows.is_some_and(|rows| rows.keys().any(|r| used.contains(r)))
    };
    let value = definition.get(id).map(|(_, v)| v).cloned();
    let value = value.unwrap_or_default();
    if let Some(family) = family_of(&value) {
        // The family may be the Library's own, which the draft only names.
        let whole = definition.get(family).map(|(_, value)| value);
        let nothing = whole.is_some_and(|f| f["markings"].as_array().is_none_or(Vec::is_empty));
        if nothing {
            let why = "no print rule says what is printed on it";
            found.push((Section::Markings, missing(why, family, "/markings")));
        }
        return;
    }
    let part = &value["part"];
    let mechanical = part["component_type"] == "mechanical";
    let empty = |key: &str| {
        let text = part["fields"][key].as_str();
        text.is_none_or(|t| t.trim().is_empty())
    };
    for (key, called) in [("manufacturer", "Manufacturer"), ("mpn", "MPN")] {
        if !mechanical && empty(key) {
            let path = format!("/part/fields/{key}");
            let why = format!("it has no {called}");
            found.push((Section::Properties, missing(&why, id, &path)));
        }
    }
    if part["symbol"].is_null() && !mechanical {
        let why = "it has no Symbol";
        found.push((Section::Mappings, missing(why, id, "/part/symbol")));
    }
    if part["footprints"].as_array().is_none_or(Vec::is_empty) {
        let why = "it has no Footprint";
        found.push((Section::Geometry, missing(why, id, "/part/footprints")));
    }
    for (print, footprint) in definition
        .records
        .get(&Table::Footprints)
        .into_iter()
        .flatten()
    {
        let bodies = footprint["footprint"]["bodies"].as_array();
        if used.contains(print) && bodies.is_none_or(Vec::is_empty) {
            let why = "its Footprint has no Model";
            found.push((Section::Geometry, missing(why, *print, "/footprint/bodies")));
        }
    }
    if !has(Table::Evidence) {
        let mut open = missing("nothing says where any of it was read", id, "/part");
        open.why = Why::UnfinishedEvidence;
        found.push((Section::Evidence, open));
    }
}

/// The checks that were left out or couldn't be made.
fn unchecked(report: &Report, id: Uuid, used: &BTreeSet<Uuid>, found: &mut Vec<(Section, Open)>) {
    let mut told = BTreeSet::new();
    for run in &report.coverage.checks {
        let about = run.record == id || (run.check == "geometry" && used.contains(&run.record));
        if !about || !matches!(run.status, Made::Skipped | Made::Blocked) {
            continue;
        }
        let section = match run.check.as_str() {
            "geometry" | "contacts" => Section::Geometry,
            "mapping" => Section::Mappings,
            "finishes" => Section::Finishes,
            "markings" | "print_fit" => Section::Markings,
            _ => Section::Properties,
        };
        let reason = run.reason.clone().unwrap_or_default();
        let reason = format!(
            "{}: not checked, because {reason}",
            run.check.replace('_', " ")
        );
        if told.insert((section, reason.clone())) {
            let open = Open {
                state: State::Uncertain,
                why: Why::Unchecked,
                reason,
                pointers: Vec::new(),
                diagnostic: None,
                claim: None,
            };
            found.push((section, open));
        }
    }
}

fn of_claim(definition: &Definition, claim: &Claim, found: &mut Vec<(Section, Open)>) {
    let mut add = |section, state, why, reason: String| {
        let open = Open {
            state,
            why,
            reason,
            pointers: vec![Pointer {
                record: claim.record,
                path: claim.path.clone(),
            }],
            diagnostic: None,
            claim: Some(claim.id.clone()),
        };
        found.push((section, open));
    };
    let about = &claim.about;
    // The document may be one the Library has and the draft only names.
    let gone = |document: &Uuid| {
        definition.get(*document).is_none() && definition.pins.iter().all(|p| p.id != *document)
    };
    if claim.standing == Standing::Unknown {
        let note = claim
            .note
            .as_deref()
            .map_or(String::new(), |n| format!(": {n}"));
        let why = format!("{about} was looked for and isn't known{note}");
        add(
            Section::Evidence,
            State::Uncertain,
            Why::ReviewedUnknown,
            why,
        );
        return;
    }
    if claim.sources.is_empty() {
        let why = format!("nothing says where {about} was read");
        add(
            Section::Evidence,
            State::Missing,
            Why::UnfinishedEvidence,
            why,
        );
    } else if claim.sources.iter().any(|s| gone(&s.document)) {
        let why = format!("the document {about} is from isn't in the draft or pinned");
        add(Section::Evidence, State::Invalid, Why::Fault, why);
    } else if claim.assumption {
        let why = format!("{about} is assumed, no document gives it");
        add(Section::Evidence, State::Uncertain, Why::Assumption, why);
    }
    match claim.standing {
        Standing::Confirmed | Standing::Unknown => {}
        Standing::Rejected => {
            let note = claim
                .note
                .as_deref()
                .map_or(String::new(), |n| format!(": {n}"));
            let why = format!("{about} was rejected in the review{note}");
            add(Section::Reviews, State::Invalid, Why::Fault, why);
        }
        Standing::Stale => {
            let why = format!("{about} or its document changed after it was reviewed");
            add(Section::Reviews, State::Missing, Why::Stale, why);
        }
        Standing::Unreviewed => {
            let why = format!("nobody has compared {about} with its document");
            add(Section::Reviews, State::Missing, Why::Unreviewed, why);
        }
    }
}

/// Turns something missing into something left out, when the draft says that it is. What is
/// wrong stays wrong: an omission is no excuse for a reference that leads nowhere.
fn omit(definition: &Definition, used: &BTreeSet<Uuid>, section: Section, open: &mut Open) {
    if open.state != State::Missing {
        return;
    }
    let reason = definition.omissions.iter().find(|omission| {
        let what = omission["what"].as_str().unwrap_or_default();
        let record = omission["id"]
            .as_str()
            .and_then(|id| id.parse::<Uuid>().ok());
        let Some(record) = record.filter(|id| used.contains(id)) else {
            return false;
        };
        what == section.name()
            || (open.pointers.iter()).any(|p| p.record == record && p.path == what)
    });
    if let Some(omission) = reason {
        open.state = State::IntentionallyOmitted;
        open.why = Why::Omitted;
        let reason = omission["reason"].as_str().unwrap_or_default();
        open.reason = format!("{} (left out on purpose: {reason})", open.reason);
    }
}
