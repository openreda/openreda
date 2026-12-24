//! The record of how a Part of a family looks, which a Project keeps:
//! the rules that speak for it, the
//! finishes it chooses and the properties both go by, each rule and Material by its digest.
//! It follows from what the Library accepted, so the same Part gives the same record
//! everywhere. [`crate::appearance`] reads it back.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use reda_model::Uuid;
use reda_package::sha256_hex;
use serde_json::{Value, json};

use super::snapshot::{Pin, RecordKind, Revision, Snapshot, Source, path};
use super::tables;
use crate::logo::Of;
use crate::part_print::{Whose, choose, reads};

/// The properties a record always has: which Part it is, and what a Value that says
/// otherwise is held against.
const ALWAYS: [&str; 3] = ["MPN", "Manufacturer", "Value"];

/// The print rules of one Library, each read once.
pub(super) type Rules = BTreeMap<Pin, Arc<Value>>;

/// The records of how one Part looks, each `None` when there is nothing to say.
#[derive(Debug, Default)]
pub(super) struct Record {
    /// With what its family says of it.
    pub plain: Option<Vec<u8>>,
    /// With its manufacturer's logos too: the same when there are none.
    pub whole: Option<Vec<u8>>,
}

/// The record of the Part `of` in `from`, which a family makes, which needs `needs` and
/// whose `part` object is `part`. It says nothing for one that prints nothing, chooses no
/// finish and has no logo.
pub(super) fn record(
    from: &dyn Source,
    of: &Pin,
    needs: &[(RecordKind, Pin)],
    part: &Value,
    rules: &mut Rules,
) -> Result<Record, String> {
    let pin = |id: &Value, kind: RecordKind| -> Result<&Pin, String> {
        let mut own = needs.iter();
        let found = own.find(|(k, p)| *k == kind && *id == p.id.to_string());
        found.map(|(_, pin)| pin).ok_or_else(|| {
            let own = path(RecordKind::FamilyPart, of);
            format!("{own} needs the {} {id}", kind.name())
        })
    };
    let mut own = Vec::new();
    for id in part["markings"].as_array().into_iter().flatten() {
        let pin = pin(id, RecordKind::Marking)?;
        if !rules.contains_key(pin) {
            let mut whole = tables::parse(&from.main(RecordKind::Marking, pin)?)?;
            rules.insert(pin.clone(), Arc::new(whole["markings"][0].take()));
        }
        own.push((pin, rules[pin].clone()));
    }
    let id = |name: &str| part[name].as_str().and_then(|id| id.parse::<Uuid>().ok());
    let whose = Whose {
        part: of.id,
        family: id("family").ok_or("it names no family")?,
        generic: part["generic"] == true,
    };
    // Those of other Parts stay behind. A common one is kept beside one that overrules it, for
    // a Component that isn't this Part any more.
    let all: Vec<Arc<Value>> = own.iter().map(|(_, rule)| rule.clone()).collect();
    let mut kept = choose(&all, Some(whose)).rules;
    kept.extend(choose(&all, None).rules);
    own.retain(|(_, rule)| kept.contains(rule));
    let mut finishes = BTreeMap::new();
    for (role, id) in part["finishes"].as_object().into_iter().flatten() {
        finishes.insert(role.as_str(), pin(id, RecordKind::Material)?);
    }
    let logos: Vec<&Pin> = match id("shape") {
        Some(shape) => {
            let maker = part["properties"]["Manufacturer"].as_str();
            let of = Of {
                manufacturer: maker.unwrap_or_default(),
                family: whose.family,
                shape,
            };
            let on = from.logos().iter().filter(|file| file.logo.is_on(of));
            on.map(|file| &file.pin).collect()
        }
        None => Vec::new(),
    };
    let nothing = own.is_empty() && finishes.is_empty();
    if nothing && logos.is_empty() {
        return Ok(Record::default());
    }
    let read: BTreeSet<&str> = (own.iter())
        .flat_map(|(_, rule)| reads(&rule["content"], "property"))
        .chain(ALWAYS)
        .collect();
    let properties: BTreeMap<&str, &Value> = (part["properties"].as_object().into_iter().flatten())
        .filter(|(name, _)| read.contains(name.as_str()))
        .map(|(name, value)| (name.as_str(), value))
        .collect();
    let markings: Vec<&Pin> = own.iter().map(|(pin, _)| *pin).collect();
    let mut record = json!({
        "part": of.id, "family": part["family"], "shape": part["shape"],
        "markings": markings, "finishes": finishes, "properties": properties,
    });
    if whose.generic {
        record["generic"] = true.into();
    }
    let plain = (!nothing).then(|| tables::single("appearance", &record));
    if logos.is_empty() {
        return Ok(Record {
            whole: plain.clone(),
            plain,
        });
    }
    record["logos"] = json!(logos);
    let whole = Some(tables::single("appearance", &record));
    Ok(Record { plain, whole })
}

/// The record with the digest `digest` of the family's Part `part` in the accepted state of
/// the Library at `library`, and everything it needs, by digest.
pub(crate) fn look_files(library: &Path, part: Uuid, digest: &str) -> Option<ByDigest> {
    let state = Snapshot::index(library).ok()??;
    (state.revisions(part))
        .filter(|e| e.kind == RecordKind::FamilyPart)
        .find_map(|e| look_files_in(&state, &e.pin, digest))
}

/// Files with their digests.
pub(crate) type ByDigest = Vec<(String, Vec<u8>)>;

/// [`look_files`] of the Part `part` in `from`.
pub(crate) fn look_files_in(from: &dyn Source, part: &Pin, digest: &str) -> Option<ByDigest> {
    let kind = RecordKind::FamilyPart;
    let needs = from.needs(kind, part).ok()?;
    let row = tables::parse(&from.main(kind, part).ok()?).ok()?;
    let record = record(from, part, &needs, &row["part"], &mut Rules::new()).ok()?;
    let mut records = record.whole.into_iter().chain(record.plain);
    let record = records.find(|bytes| sha256_hex(bytes) == digest)?;
    // Whatever a record names is among what it needs, or what the ones before it do.
    let mut known: BTreeMap<Revision, (RecordKind, Pin)> = BTreeMap::new();
    let learn = |needs: Vec<(RecordKind, Pin)>, known: &mut BTreeMap<_, _>| {
        known.extend(needs.into_iter().map(|n| (n.1.revision.clone(), n)));
    };
    learn(needs, &mut known);
    let mut out = BTreeMap::new();
    let mut open = vec![(digest.to_owned(), record)];
    while let Some((digest, bytes)) = open.pop() {
        for named in crate::appearance::named_by(&bytes) {
            if let Some(file) = from.logos().iter().find(|f| f.pin.revision == named) {
                out.insert(named, file.bytes.clone());
                continue;
            }
            if !out.contains_key(&named)
                && let Some((kind, pin)) = known.get(named.as_str()).cloned()
                && let Ok(bytes) = from.main(kind, &pin)
            {
                learn(from.needs(kind, &pin).unwrap_or_default(), &mut known);
                open.push((named, bytes));
            }
        }
        out.insert(digest, bytes);
    }
    Some(out.into_iter().collect())
}
