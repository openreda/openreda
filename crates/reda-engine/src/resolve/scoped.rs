//! Checking some records of a Library over its accepted state, without reading the rest: what
//! a draft proposes, and what in the Library depends on that. The checks are the ones
//! [`super::resolve`] makes, on the same records, so both come to the same end.
//!
//! The records to check are in a folder laid out as an editable Library, which holds only
//! them. What they need besides is taken from the accepted state, whose index is read and of
//! whose records only those that are needed.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use reda_library::OrderCode;
use reda_model::{Body, Uuid};
use reda_package::sha256_hex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::family::{Facts, Ran, RanHow, order_code};
use super::fault::Fault;
use super::proofs::{Did, How, Proofs, Tools};
use super::snapshot::{Entry, Pin, RecordKind, Records, Snapshot};
use super::sources::{Of, Sources};
use super::{Graph, Outcome, Problem, add_parts, binding, pinned, stopped, tables};
use crate::contacts::linked_faults;

/// The digest of the code that checks a Part, which `build.rs` works out.
const CHECKER: &str = env!("REDA_PART_CHECKER");

/// How thorough a check is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Depth {
    /// Schemas, links and properties. Nothing is proved, measured or laid out.
    Quick,
    /// Everything.
    Full,
}

/// Who has a Manufacturer's order code already.
pub(crate) type Taken<'a> = &'a dyn Fn(&str, &str) -> Option<Uuid>;

/// What to check, and against what.
pub(crate) struct Ask<'a> {
    /// The Library's folder and UUID; a draft of no Library has none.
    pub library: Option<(&'a Path, Uuid)>,
    /// The Library's accepted state.
    pub base: Option<Snapshot>,
    /// The folder with the records to check.
    pub stage: &'a Path,
    /// The documents those name that they don't bring along.
    pub documents: &'a BTreeSet<Uuid>,
    /// The folders to find pinned Libraries in.
    pub registered: &'a [PathBuf],
    /// The folder whose `.reda/proved/` has the proofs.
    pub proofs: &'a Path,
    pub tools: &'a Tools,
    pub depth: Depth,
    /// Whether each Model is proved again, also one whose proof is known.
    pub again: bool,
    /// What an earlier check found, to use again where nothing it is about changed.
    pub memory: Option<&'a Memory>,
    pub taken: Taken<'a>,
}

/// What a check found out about one record.
#[derive(Clone, Debug)]
pub(crate) struct Judged {
    pub id: Uuid,
    pub kind: RecordKind,
    pub name: String,
    /// The file it is or would be in, below the Library's folder.
    pub source: String,
    /// Its revision, when it is sound.
    pub pin: Option<Pin>,
    pub faults: Vec<Fault>,
    pub ran: Vec<Ran>,
    /// The Manufacturer and MPN of a Part.
    code: Option<(String, String)>,
    /// Taken from an earlier check.
    pub reused: bool,
    /// Why an earlier check couldn't be used again.
    pub because: Option<String>,
}

/// What a check found.
pub(crate) struct Answer {
    pub base: Option<Snapshot>,
    /// Each record that was checked, by its UUID.
    pub judged: Vec<Judged>,
    /// What isn't about one record: a file nobody can read, a pinned Library that isn't there.
    pub problems: Vec<Problem>,
    /// What isn't a fault but wasn't proved.
    pub notes: Vec<Problem>,
    /// What was done to prove each shape.
    pub shapes: BTreeMap<Uuid, Did>,
    /// The sound records as the accepted state would have them, with those that pinned
    /// Libraries bring in.
    pub records: Records,
    /// The records of pinned Libraries.
    pub elsewhere: BTreeSet<Pin>,
    pub memory: Memory,
}

/// What a full check found, kept so that the next one makes only the checks that what changed
/// is about. A record's state is the digest of its revision and the states of all it needs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Memory {
    checker: String,
    states: BTreeMap<Uuid, String>,
    parts: BTreeMap<Uuid, Kept>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    /// The digest of its row.
    row: String,
    name: String,
    source: String,
    revision: String,
    needs: Vec<Uuid>,
    faults: Vec<Fault>,
    ran: Vec<Ran>,
    code: Option<(String, String)>,
}

/// The states of the records a check can see.
struct States<'a> {
    own: &'a Sources,
    others: &'a [Snapshot],
    known: BTreeMap<Uuid, String>,
}

impl States<'_> {
    fn of(&mut self, id: Uuid) -> String {
        if let Some(known) = self.known.get(&id) {
            return known.clone();
        }
        // A circle ends here; the check says so by itself.
        self.known.insert(id, "circle".into());
        let mut said = String::new();
        let mut needs = BTreeSet::new();
        if let Some(own) = self.own.candidates.get(&id) {
            for one in own {
                for (_, bytes) in &one.files {
                    said += &sha256_hex(bytes);
                }
                // Its faults come from its own files or from what it is linked to.
                for fault in &one.faults {
                    said += &fault.message;
                }
                needs.extend(one.links.iter().map(|link| link.target));
            }
        } else {
            for entry in self.others.iter().flat_map(|s| s.revisions(id)) {
                said += &entry.pin.revision;
                needs.extend(entry.dependencies.iter().map(|pin| pin.id));
            }
        }
        for need in needs {
            said += &format!(" {need} {}", self.of(need));
        }
        let state = sha256_hex(said.as_bytes());
        self.known.insert(id, state.clone());
        state
    }
}

/// Makes the check.
pub(crate) fn check(ask: Ask<'_>) -> Result<Answer, String> {
    let quick = ask.depth == Depth::Quick;
    let how = match (ask.depth, ask.again) {
        (Depth::Quick, _) => How::Quick,
        (Depth::Full, true) => How::Again,
        (Depth::Full, false) => How::Known,
    };
    let proofs = Proofs::of(ask.proofs, !quick, ask.tools).how(how);
    let mut problems = Vec::new();
    let mut own = Sources {
        partial: true,
        ..Sources::default()
    };
    let mut others: Vec<Snapshot> = Vec::new();
    let mut pins = Vec::new();
    if let Some((root, uuid)) = ask.library {
        // The Library's own record doesn't change, but what it pins is needed.
        own.dependencies(root, uuid);
        own.candidates.clear();
        let info = super::library_info(root)?;
        pins = pinned(root, &info, &own, ask.registered, &mut problems);
    }
    let has_base = ask.base.is_some();
    if let Some(base) = &ask.base {
        for id in ask.documents {
            for entry in (base.revisions(*id)).filter(|e| e.kind == RecordKind::Evidence) {
                own.documents.insert(*id);
                let rows = tables::rows("evidence", &base.bytes(entry)?)?;
                for value in (rows.iter()).filter_map(|row| row.value["values"].as_array()) {
                    let named = value.iter().filter_map(|v| Some((v["name"].as_str()?, v)));
                    own.values
                        .extend(named.map(|(name, v)| ((*id, name.to_owned()), v.clone())));
                }
            }
        }
    }
    others.extend(ask.base);
    others.extend(pins);
    own.read(ask.stage, &proofs, Of::All);
    stopped(&ask.tools.signals)?;

    let mut states = States {
        own: &own,
        others: &others,
        known: BTreeMap::new(),
    };
    for id in own.candidates.keys() {
        states.of(*id);
    }
    let mut memory = Memory {
        checker: CHECKER.to_owned(),
        ..Memory::default()
    };
    let mut judged: Vec<Judged> = Vec::new();
    let mut because: BTreeMap<Uuid, String> = BTreeMap::new();
    let mut rows: BTreeMap<Uuid, String> = BTreeMap::new();
    let mut again: BTreeSet<Uuid> = BTreeSet::new();
    let before = ask.memory.filter(|_| !quick);
    for family in &own.families {
        for row in &family.rows {
            let Some(id) = row.value["id"].as_str().and_then(|id| id.parse().ok()) else {
                continue;
            };
            let digest = sha256_hex(row.value.to_string().as_bytes());
            rows.insert(id, digest.clone());
            let Some(before) = before else { continue };
            match reusable(before, id, &digest, &mut states, &own) {
                Err(why) => {
                    because.insert(id, why);
                }
                Ok(kept) => {
                    again.insert(id);
                    memory.parts.insert(id, kept.clone());
                    judged.push(reused(id, kept));
                }
            }
        }
    }
    let mut known = states.known;
    for family in &mut own.families {
        (family.rows).retain(|row| {
            let id = row.value["id"].as_str().and_then(|id| id.parse().ok());
            id.is_none_or(|id| !again.contains(&id))
        });
    }

    let looks = add_parts(&mut own, &others, &proofs, quick, &mut problems);
    stopped(&ask.tools.signals)?;
    let mut ran: BTreeMap<Uuid, Vec<Ran>> = (looks.into_iter())
        .map(|(id, look)| (id, look.ran))
        .collect();
    let direct: Vec<Uuid> = (own.candidates.iter())
        .filter(|(_, found)| found[0].kind == RecordKind::Part)
        .map(|(id, _)| *id)
        .collect();
    for id in direct {
        let library = ask.library.map(|(root, _)| root);
        let found = part_with_a_file(&own, &others, id, ask.stage, library, &proofs, quick);
        let (faults, checks) = found?;
        ran.insert(id, checks);
        let here = own.candidates.get_mut(&id).and_then(|c| c.first_mut());
        here.into_iter()
            .for_each(|c| c.faults.extend(faults.clone()));
    }

    let mut graph = Graph::new(&own, &others);
    graph.over = has_base;
    for id in own.candidates.keys() {
        // Its result stays in the graph.
        let _ = graph.settle(*id);
    }
    let settled = graph.settled;
    for (id, result) in &settled {
        let faults = result.as_ref().err().into_iter().flatten();
        for (cause, fault) in faults.filter_map(|f| Some((f.cause?, f))) {
            let faulty = own.candidates.get(&cause).and_then(|c| c.first());
            if let (Some(ran), Some(faulty)) = (ran.get_mut(id), faulty) {
                block(ran, faulty.kind, &fault.message);
            }
        }
    }
    let mut out = Outcome::default();
    let mut elsewhere = BTreeSet::new();
    for (id, result) in &settled {
        let Some(first) = own.candidates[id].first() else {
            continue;
        };
        if let Ok(needs) = result {
            let entry = Entry {
                pin: first.pin(),
                kind: first.kind,
                dependencies: needs.pins.iter().cloned().collect(),
            };
            (out.records).insert(entry.pin.clone(), (entry, first.files.clone()));
            for (other, pin) in &needs.others {
                if !(has_base && *other == 0) {
                    let had: BTreeSet<Pin> = out.records.keys().cloned().collect();
                    out.copy(&others[*other], pin)?;
                    elsewhere.extend(out.records.keys().filter(|p| !had.contains(p)).cloned());
                }
            }
        }
        let code = order_code(first, ask.stage);
        judged.push(Judged {
            id: *id,
            kind: first.kind,
            name: first.name.clone(),
            source: first.source.clone(),
            pin: result.is_ok().then(|| first.pin()),
            faults: result.as_ref().err().cloned().unwrap_or_default(),
            ran: ran.get(id).cloned().unwrap_or_default(),
            code: code.clone(),
            reused: false,
            because: because.remove(id),
        });
        if let Some(row) = rows.remove(id)
            && !quick
        {
            memory.parts.insert(
                *id,
                Kept {
                    row,
                    name: first.name.clone(),
                    source: first.source.clone(),
                    revision: first.pin().revision.to_string(),
                    needs: first.links.iter().map(|link| link.target).collect(),
                    faults: result.as_ref().err().cloned().unwrap_or_default(),
                    ran: ran.remove(id).unwrap_or_default(),
                    code,
                },
            );
        }
    }
    if has_base && !quick {
        damaged(&others[0], &out.records, &mut problems);
    }
    // Only what the kept Parts need is worth remembering.
    let mut states = States {
        own: &own,
        others: &others,
        known: std::mem::take(&mut known),
    };
    let needed: BTreeSet<Uuid> = (memory.parts.values().flat_map(|p| &p.needs))
        .copied()
        .collect();
    memory.states = needed.into_iter().map(|id| (id, states.of(id))).collect();
    problems.extend(own.lost.iter().map(|lost| Problem {
        path: lost.path.clone(),
        id: lost.family,
        message: lost.why.clone(),
    }));
    judged.sort_by_key(|j| j.id);
    // Who else has a code isn't something a Part needs, so it is looked up every time.
    order_codes(&mut judged, if quick { &|_, _| None } else { ask.taken });
    let base = has_base.then(|| others.swap_remove(0));
    Ok(Answer {
        base,
        judged,
        problems,
        notes: own.notes,
        shapes: proofs.log(),
        records: out.records,
        elsewhere,
        memory,
    })
}

/// Marks the checks in `ran` that read a record of `kind` with a fault: what they found says
/// nothing about the record once it is correct.
fn block(ran: &mut [Ran], kind: RecordKind, why: &str) {
    for one in ran {
        let reads = match kind {
            RecordKind::Marking => matches!(&*one.check, "markings" | "print_fit"),
            RecordKind::Evidence => one.check == "properties",
            RecordKind::Symbol => one.check == "mapping",
            RecordKind::Footprint => matches!(&*one.check, "contacts" | "mapping"),
            RecordKind::Shape => !matches!(&*one.check, "properties" | "mapping"),
            RecordKind::Material => matches!(&*one.check, "finishes" | "markings" | "print_fit"),
            _ => true,
        };
        if reads && !matches!(one.how, RanHow::Blocked(_)) {
            one.how = RanHow::Blocked(why.to_owned());
        }
    }
}

/// What was found about the Part `id` before, when nothing it is about has changed; else why
/// not.
fn reusable<'m>(
    before: &'m Memory,
    id: Uuid,
    row: &str,
    states: &mut States<'_>,
    own: &Sources,
) -> Result<&'m Kept, String> {
    if before.checker != CHECKER {
        return Err("another version of REDA checked it before".into());
    }
    let kept = (before.parts.get(&id)).ok_or("it wasn't checked before")?;
    if kept.row != row {
        return Err("the Part itself changed".into());
    }
    for need in &kept.needs {
        if before.states.get(need) != Some(&states.of(*need)) {
            let name = match own.candidates.get(need).and_then(|c| c.first()) {
                Some(own) => format!("the {} {}", own.kind.name(), own.name),
                None => need.to_string(),
            };
            return Err(format!("{name}, or something it needs, changed"));
        }
    }
    Ok(kept)
}

fn reused(id: Uuid, kept: &Kept) -> Judged {
    let pin = Pin {
        id,
        revision: kept.revision.clone().into(),
    };
    Judged {
        id,
        kind: RecordKind::FamilyPart,
        name: kept.name.clone(),
        source: kept.source.clone(),
        pin: kept.faults.is_empty().then_some(pin),
        faults: kept.faults.clone(),
        ran: kept.ran.clone(),
        code: kept.code.clone(),
        reused: true,
        because: None,
    }
}

/// Marks each Part whose Manufacturer and MPN another has too, here or in the Library.
fn order_codes(judged: &mut [Judged], taken: Taken<'_>) {
    let key = |(maker, mpn): &(String, String)| OrderCode::new(maker, mpn);
    let mut codes: BTreeMap<OrderCode, Vec<(Uuid, String)>> = BTreeMap::new();
    for part in judged.iter() {
        if let Some(code) = &part.code {
            let own = (part.id, part.source.clone());
            codes.entry(key(code)).or_default().push(own);
        }
    }
    let here: BTreeSet<Uuid> = judged.iter().map(|j| j.id).collect();
    for part in judged {
        let Some(code) = &part.code else { continue };
        let (maker, mpn) = code;
        let other = codes[&key(code)].iter().find(|(id, _)| *id != part.id);
        let why = match other {
            Some((other, source)) => format!("{maker} {mpn} is also Part {other} in {source}"),
            None => match taken(maker, mpn).filter(|other| !here.contains(other)) {
                Some(other) => format!("{maker} {mpn} is also Part {other} in the Library"),
                None => continue,
            },
        };
        (part.faults).push(Fault::new("identity.order_code", why).at("/properties/MPN"));
        part.pin = None;
    }
}

/// Checks the Pin map of a Part with a file of its own on every alternate Footprint, and
/// the contacts of the Models those place.
fn part_with_a_file(
    own: &Sources,
    others: &[Snapshot],
    id: Uuid,
    stage: &Path,
    library: Option<&Path>,
    proofs: &Proofs,
    quick: bool,
) -> Result<(Vec<Fault>, Vec<Ran>), String> {
    use reda_library::LibraryFiles as _;
    let candidate = &own.candidates[&id][0];
    let part = crate::library::DiskLibraryFiles.read_part(&stage.join(&candidate.source))?;
    let facts = Facts::new(own, others, proofs);
    let mut faults = Vec::new();
    let mut ran = Vec::new();
    let mut did = |check, alternate, how| {
        ran.push(Ran {
            check: Cow::Borrowed(check),
            alternate,
            how,
        });
    };
    did("properties", None, RanHow::Done);
    let symbol = part.symbol.and_then(|s| facts.symbol(s));
    if let Some(symbol) = &symbol {
        let said = binding::symbol_faults(&part.pin_map, symbol);
        faults.extend(Fault::all("mapping.pins", said).map(|f| f.at("/pin_map")));
    }
    let footprints: Vec<_> = (part.footprints.iter())
        .map(|f| (*f, facts.footprint(*f)))
        .collect();
    let there: Vec<_> = footprints.iter().filter_map(|(_, f)| f.clone()).collect();
    if there.len() == footprints.len() {
        let said = binding::unknown_pads(&part.pin_map, &there);
        faults.extend(Fault::all("mapping.pads", said).map(|f| f.at("/pin_map")));
    }
    let find = |hash: &str| {
        let folders = [Some(stage), library];
        crate::models::find_in(folders.into_iter().flatten(), hash)
    };
    for (alternate, footprint) in &footprints {
        let Some(footprint) = footprint else {
            let why = || RanHow::Blocked("the Footprint is missing".into());
            did("mapping", Some(*alternate), why());
            did("contacts", Some(*alternate), why());
            continue;
        };
        let at = format!("/footprints/{alternate}");
        match (&symbol, part.symbol) {
            (Some(symbol), _) => {
                let said = binding::pad_faults(&part.pin_map, symbol, footprint);
                faults.extend(Fault::all("mapping.pads", said).map(|f| f.at(&at)));
                did("mapping", Some(*alternate), RanHow::Done);
            }
            (None, Some(_)) => {
                let why = RanHow::Blocked("the Symbol is missing".into());
                did("mapping", Some(*alternate), why);
            }
            // A Mechanical Part has no Pins to map.
            (None, None) => {}
        }
        for body in &footprint.bodies {
            let Body::Model(body) = body else { continue };
            if body.native.is_none() {
                continue;
            }
            if quick {
                let why = "a quick check leaves it out; validate at level full";
                did("contacts", Some(*alternate), RanHow::Skipped(why.into()));
                continue;
            }
            match crate::models::contacts_of(&body.uses(), &find, proofs.kept()) {
                None => {
                    let why = format!("the Model {} isn't in the Library", body.file_name);
                    did("contacts", Some(*alternate), RanHow::Blocked(why));
                }
                Some(Err(why)) => {
                    let why = format!("the Model {}: {why}", body.file_name);
                    did("contacts", Some(*alternate), RanHow::Blocked(why));
                }
                Some(Ok(shapes)) => {
                    let said = linked_faults(&shapes, body, footprint);
                    faults.extend(Fault::all("contact.pads", said).map(|f| f.at(&at)));
                    did("contacts", Some(*alternate), RanHow::Done);
                }
            }
        }
    }
    Ok((faults, ran))
}

/// Says which of the accepted records that `records` lead to aren't what the accepted state
/// lists: its index is all that was read of them until now.
fn damaged(base: &Snapshot, records: &Records, problems: &mut Vec<Problem>) {
    use super::Source as _;
    let mut open: Vec<Pin> = (records.values())
        .flat_map(|(entry, _)| entry.dependencies.iter().cloned())
        .collect();
    let mut seen = BTreeSet::new();
    while let Some(pin) = open.pop() {
        let Some(entry) = base.entries.get(&pin) else {
            continue;
        };
        if !seen.insert(pin.clone()) {
            continue;
        }
        open.extend(entry.dependencies.iter().cloned());
        if let Err(why) = base.main(entry.kind, &pin) {
            problems.push(Problem {
                path: super::RESOLVED.to_owned(),
                id: Some(pin.id),
                message: format!(
                    "the accepted state is damaged: {why}. Run library.resolve to make it again"
                ),
            });
        }
    }
}

/// The property values `of` a record names its documents in, found anywhere in it.
pub(crate) fn documents_in(value: &Value, out: &mut BTreeSet<Uuid>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| documents_in(item, out)),
        Value::Object(fields) => {
            for (name, field) in fields {
                let one = std::slice::from_ref(field);
                match name.as_str() {
                    "evidence" => out.extend(
                        (field.as_array().map_or(one, Vec::as_slice).iter())
                            .filter_map(|id| id.as_str()?.parse::<Uuid>().ok()),
                    ),
                    _ => documents_in(field, out),
                }
            }
        }
        _ => {}
    }
}
