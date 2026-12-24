//! The lock of a collection: exactly what a build takes, by digest, so that a change
//! anywhere shows before anything is built.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::Uuid;
use reda_package::{Sha256, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::definition::{Definition, FORMAT, LibraryPin};
use super::select::Selection;
use crate::resolve::{RecordKind, parse_strict};

/// How many Parts a difference names.
const NAMED: usize = 10;

/// What a build takes. It holds no path, no time and nothing about the machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    /// The collection.
    pub collection: Uuid,
    pub version: String,
    /// The digest of the definition, spaces and the order of its keys left out.
    pub definition: String,
    /// The Libraries the Parts come from, at their accepted revisions.
    pub libraries: Vec<LibraryPin>,
    pub tools: Tools,
    pub logos: bool,
    /// The logos that go in, each at the digest of its file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artwork: Vec<Artwork>,
    /// How many records the Parts need, themselves too.
    pub records: usize,
    /// The digest over the kind, UUID and revision of each.
    pub records_digest: String,
    /// The Parts, by UUID.
    #[serde(skip)]
    pub parts: Vec<LockedPart>,
}

/// A manufacturer's logo that goes in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artwork {
    pub id: Uuid,
    pub revision: String,
}

/// The programs that decide what a build gives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tools {
    /// The version of REDA.
    pub reda: String,
    /// The format of the file.
    pub collection: u32,
    pub encoder: Encoder,
    /// The scripts that made the families, by digest. They ran before and don't run now.
    pub generators: Vec<Generator>,
}

/// How the file is compressed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Encoder {
    pub codec: String,
    pub build: String,
    pub level: u32,
}

/// A script that made a family.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generator {
    pub name: String,
    pub version: String,
    pub digest: String,
}

/// A Part that goes in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockedPart {
    pub id: Uuid,
    pub library: Uuid,
    pub revision: String,
}

/// The lock of `selection`, built by the REDA `version`.
pub fn locked(
    definition: &Definition,
    selection: &Selection,
    version: &str,
) -> Result<Lock, String> {
    let mut generators = BTreeSet::new();
    let mut records = Sha256::default();
    for pin in selection.records.keys() {
        let (state, entry) = selection.entry(pin);
        let line = format!("{} {} {}\n", entry.kind.name(), pin.id, pin.revision);
        records.update(line.as_bytes());
        if entry.kind == RecordKind::Family {
            let family = parse_strict(&state.bytes(entry)?)?;
            let generator = family["family"]["generator"].clone();
            if !generator.is_null() {
                let read = serde_json::from_value(generator);
                generators.insert(read.map_err(|e| format!("family {}: {e}", pin.id))?);
            }
        }
    }
    // A Library none of whose Parts goes in has no say.
    let used: BTreeSet<usize> = selection.parts.iter().map(|p| p.input).collect();
    let inputs = &selection.inputs;
    let library = |i: &usize| LibraryPin {
        library: inputs[*i].info.uuid,
        revision: inputs[*i].revision().to_owned(),
    };
    let said = serde_json::to_value(definition).map_err(|e| e.to_string())?;
    Ok(Lock {
        collection: definition.id,
        version: definition.version.clone(),
        definition: sha256_hex(format!("{said}\n").as_bytes()),
        libraries: used.iter().map(library).collect(),
        tools: Tools {
            reda: version.to_owned(),
            collection: super::CONTAINER_FORMAT,
            encoder: super::encoder(),
            generators: generators.into_iter().collect(),
        },
        logos: definition.logos,
        artwork: (selection.logos.iter())
            .map(|file| Artwork {
                id: file.pin.id,
                revision: file.pin.revision.to_string(),
            })
            .collect(),
        records: selection.records.len(),
        records_digest: records.hex(),
        parts: (selection.parts.iter())
            .map(|p| LockedPart {
                id: p.pin.id,
                library: inputs[p.input].info.uuid,
                revision: p.pin.revision.to_string(),
            })
            .collect(),
    })
}

/// The bytes of a lock: its head in one line, then a line per Part, so that Git shows what
/// changed.
pub fn write_lock(lock: &Lock) -> Vec<u8> {
    let head = json!(lock);
    let mut out = format!("{{\"format\":{FORMAT},\"lock\":{head},\"parts\":[\n");
    for (i, part) in lock.parts.iter().enumerate() {
        out += if i == 0 { "" } else { ",\n" };
        out += &json!(part).to_string();
    }
    out += "\n]}\n";
    out.into_bytes()
}

/// The lock in `bytes`.
pub fn read_lock(bytes: &[u8]) -> Result<Lock, String> {
    let edited = || "isn't as library.collection.lock writes it; run it again".to_owned();
    // The Parts are read a line at a time: there may be a million. Any other layout isn't
    // what REDA writes, which the last check says.
    let text = std::str::from_utf8(bytes).map_err(|_| "isn't text")?;
    let split = text
        .split_once("\n")
        .filter(|(head, _)| head.ends_with('['));
    let rows = split.and_then(|(head, rows)| Some((head, rows.strip_suffix("\n]}\n")?)));
    let mut value = match rows {
        Some((head, _)) => parse_strict(format!("{head}]}}").as_bytes())?,
        None => parse_strict(bytes)?,
    };
    if value["format"] != FORMAT {
        return Err(format!(
            "is format {}; this version of REDA reads {FORMAT}",
            value["format"]
        ));
    }
    let mut read = |name: &str| -> Value { value[name].take() };
    let mut lock: Lock = serde_json::from_value(read("lock")).map_err(|e| e.to_string())?;
    lock.parts = match rows {
        Some((_, rows)) => (rows.split(",\n").filter(|row| !row.is_empty()))
            .map(|row| serde_json::from_str(row).map_err(|_| edited()))
            .collect::<Result<_, String>>()?,
        None => serde_json::from_value(read("parts")).map_err(|e| e.to_string())?,
    };
    match write_lock(&lock) == bytes {
        true => Ok(lock),
        false => Err(edited()),
    }
}

impl Lock {
    /// The digest of its bytes.
    pub fn digest(&self) -> String {
        sha256_hex(&write_lock(self))
    }

    /// What differs in `now`, for people: nothing when it is the same.
    pub fn differences(&self, now: &Lock) -> Vec<String> {
        let mut out = Vec::new();
        let mut changed = |what: &str, was: String, is: String| {
            if was != is {
                out.push(format!("{what} was {was} and is {is}"));
            }
        };
        let id = |l: &Lock| l.collection.to_string();
        changed("the collection", id(self), id(now));
        changed("the version", self.version.clone(), now.version.clone());
        changed(
            "the definition",
            self.definition.clone(),
            now.definition.clone(),
        );
        let on = |l: &Lock| if l.logos { "on" } else { "off" }.to_owned();
        changed("logos", on(self), on(now));
        let tools = |l: &Lock| json!(l.tools).to_string();
        changed("the tools", tools(self), tools(now));
        let libraries = |l: &Lock| -> BTreeMap<Uuid, String> {
            (l.libraries.iter())
                .map(|p| (p.library, p.revision.clone()))
                .collect()
        };
        let (was, is) = (libraries(self), libraries(now));
        for id in was.keys().chain(is.keys()).collect::<BTreeSet<_>>() {
            let at = |of: &BTreeMap<Uuid, String>| of.get(id).cloned().unwrap_or("absent".into());
            changed(&format!("Library {id}"), at(&was), at(&is));
        }
        let artwork = |l: &Lock| -> BTreeMap<Uuid, String> {
            (l.artwork.iter())
                .map(|a| (a.id, a.revision.clone()))
                .collect()
        };
        let (was, is) = (artwork(self), artwork(now));
        for id in was.keys().chain(is.keys()).collect::<BTreeSet<_>>() {
            let at = |of: &BTreeMap<Uuid, String>| of.get(id).cloned().unwrap_or("absent".into());
            changed(&format!("logo {id}"), at(&was), at(&is));
        }
        let parts = |l: &Lock| -> BTreeMap<Uuid, (Uuid, String)> {
            (l.parts.iter())
                .map(|p| (p.id, (p.library, p.revision.clone())))
                .collect()
        };
        let (was, is) = (parts(self), parts(now));
        let mut names = |what: &str, ids: Vec<&Uuid>| {
            if !ids.is_empty() {
                let some: Vec<String> = ids.iter().take(NAMED).map(|u| u.to_string()).collect();
                let more = match ids.len().saturating_sub(NAMED) {
                    0 => String::new(),
                    n => format!(" and {n} more"),
                };
                out.push(format!(
                    "{} {what}: {}{more}",
                    if ids.len() == 1 {
                        "1 Part".into()
                    } else {
                        format!("{} Parts", ids.len())
                    },
                    some.join(", ")
                ));
            }
        };
        names(
            "added",
            is.keys().filter(|id| !was.contains_key(id)).collect(),
        );
        names(
            "gone",
            was.keys().filter(|id| !is.contains_key(id)).collect(),
        );
        let other = |id: &&Uuid| is.get(id).is_some_and(|now| *now != was[id]);
        names("changed", was.keys().filter(other).collect());
        if out.is_empty() && self != now {
            out.push("the records its Parts need differ".into());
        }
        out
    }
}
