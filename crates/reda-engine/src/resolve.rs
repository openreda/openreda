//! Resolving an editable Library: every record in its folder and in the Libraries it is
//! pinned to is read, checked and followed to the end, without any network, and what
//! holds together is accepted as one verified state in `.reda/resolved/`.
//!
//! A fault stays with what it is about. A Part that needs something broken keeps the
//! state it was last accepted in, or is unavailable when it never was; every other Part
//! is accepted as it is now.

mod binding;
mod family;
pub(crate) mod fault;
pub(crate) mod files;
mod look;
mod proofs;
pub(crate) mod scoped;
mod sizes;
mod snapshot;
mod sources;
pub(crate) mod tables;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use reda_3d::{PrintBands, PrintText};
use reda_command::Signals;
use reda_library::{LIBRARY_EXTENSION, LibraryFiles as _};
use reda_model::{LibraryInfo, Uuid};
use reda_package::records::Material;
use reda_package::sha256_hex;
use reda_render::LetterFont;
use schemars::JsonSchema;
use serde::Serialize;

use crate::library::DiskLibraryFiles;
use crate::part_print;
use crate::store::transaction::{self, Lock};
use family::{Facts, Look};
use fault::Fault;
use proofs::{Phase, Proofs};
use sources::{Candidate, Lost, Sources};

pub(crate) use binding::{Maker, family_parts, listed, part_of};
pub(crate) use family::RanHow;
pub(crate) use look::{ByDigest, look_files, look_files_in};
pub(crate) use proofs::Did;
pub use proofs::Tools;
pub(crate) use snapshot::{
    Entry, MANIFEST, Records, Snapshot, Source, manifest_of, shape_digests_of, shape_files,
};
pub use snapshot::{Pin, RESOLVED, RecordKind, Revision};
pub(crate) use sources::NOT_PACKED;
pub use sources::{GENERATED, Of};
pub(crate) use tables::parse as parse_strict;

/// Something wrong, or worth knowing, in a Library's files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Problem {
    /// The file, relative to the Library's folder.
    pub path: String,
    /// The record it is about, when it is about one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    pub message: String,
}

/// What became of a Part.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PartStatus {
    /// Accepted as its files are now.
    Ready,
    /// Its files have a fault, so it stays as it was last accepted.
    Kept,
    /// Its files have a fault, and it was never accepted before.
    Unavailable,
}

/// A Part of the Library.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ResolvedPart {
    pub id: Uuid,
    /// Its MPN, or the name of a Part with a file of its own.
    pub name: String,
    pub status: PartStatus,
    /// Its accepted revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Why it isn't ready.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub why: Vec<String>,
}

/// An accepted record that others pin by its revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Pinnable {
    pub kind: RecordKind,
    pub name: String,
    pub id: Uuid,
    pub revision: String,
}

/// What resolving a Library found and accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Resolution {
    pub library: Uuid,
    pub name: String,
    /// The accepted state's revision, which another Library's `dependencies.json` pins.
    pub revision: String,
    /// The folder of the accepted state.
    pub path: PathBuf,
    /// Whether it differs from the state that was accepted before.
    pub changed: bool,
    pub parts: Vec<ResolvedPart>,
    /// The accepted fonts, Materials, code tables, resources and shapes, with the
    /// revisions that pins need.
    pub pins: Vec<Pinnable>,
    /// Every fault, with its file.
    pub problems: Vec<Problem>,
    /// What isn't a fault but wasn't proved or doesn't add up.
    pub notes: Vec<Problem>,
}

/// Resolves the Library in the folder `root`. The Libraries it is pinned to are looked
/// for in the folders `registered` and nowhere else. `Err` when nothing could be
/// accepted at all; the accepted state is then as it was.
///
/// Accepting a draft changes the same state. Both hold the Library's lock to do it, and this
/// takes back what it read when the state changed meanwhile, so neither undoes the other.
pub fn resolve(root: &Path, registered: &[PathBuf], tools: &Tools) -> Result<Resolution, String> {
    if let Some(done) = attempt(root, registered, tools, None)? {
        return Ok(done);
    }
    // The second time nobody else can come between.
    let lock = hold(root)?;
    let done = attempt(root, registered, tools, Some(&lock))?;
    done.ok_or_else(|| format!("{RESOLVED} changes while the Library is held; try again"))
}

/// The Library's lock, to change its accepted state.
fn hold(root: &Path) -> Result<Lock, String> {
    crate::fs::state_folder(root)
        .map_err(|e| format!("creating {}: {e}", root.join(".reda").display()))?;
    Lock::to_write(root).map_err(|why| why.to_string())
}

/// Puts right what was being done to the accepted state when REDA stopped: a draft that was
/// being accepted, or a state that was being swapped.
fn put_right_with(root: &Path, lock: &Lock) -> Result<bool, String> {
    let settled = transaction::settle_with(root, None, lock).map_err(|why| why.to_string())?;
    snapshot::recover(root)?;
    Ok(settled.is_some())
}

/// [`put_right_with`], when there is something to put right.
pub(crate) fn put_right(root: &Path) -> Result<(), String> {
    if !transaction::is_interrupted(root) && !snapshot::is_interrupted(root) {
        return Ok(());
    }
    let lock = Lock::to_read(root).map_err(|why| why.to_string())?;
    put_right_with(root, &lock).map(|_| ())
}

/// The revision of the accepted state as it is on disk now; `None` when there is none that
/// can be read.
fn revision_now(root: &Path) -> Option<String> {
    let manifest = format!("{RESOLVED}/{MANIFEST}");
    let bytes = files::read_up_to(root, &manifest, files::MANIFEST_LIMIT);
    bytes.ok().flatten().as_deref().map(sha256_hex)
}

/// Resolves the Library, under `held` or, when that is `None`, holding it only to swap the
/// state. `None` when somebody else changed the state meanwhile; nothing was done then.
fn attempt(
    root: &Path,
    registered: &[PathBuf],
    tools: &Tools,
    held: Option<&Lock>,
) -> Result<Option<Resolution>, String> {
    let info = library_info(root)?;
    let before = {
        let own = match held {
            Some(_) => None,
            None => Some(Lock::to_read(root).map_err(|why| why.to_string())?),
        };
        if let Some(lock) = held.or(own.as_ref()) {
            put_right_with(root, lock)?;
        }
        revision_now(root)
    };
    let mut problems = Vec::new();
    let accepted = Snapshot::load(root).unwrap_or_else(|why| {
        problems.push(Problem {
            path: RESOLVED.to_owned(),
            id: None,
            message: format!("the last accepted state is damaged and can't be used: {why}"),
        });
        None
    });
    let proofs = Proofs::of(root, true, tools);
    let mut own = sources::read_all(root, info.uuid, &proofs, Of::All);
    let others = pinned(root, &info, &own, registered, &mut problems);
    add_parts(&mut own, &others, &proofs, false, &mut problems);
    // What wasn't reached isn't unused.
    stopped(&tools.signals)?;
    proofs.tidy();
    family::order_codes(&mut own, root);

    let mut graph = Graph::new(&own, &others);
    for id in own.candidates.keys() {
        // Its result stays in the graph.
        let _ = graph.settle(*id);
    }
    let settled = graph.settled;
    let outcome = Outcome::of(&own, &others, accepted.as_ref(), &settled)?;
    problems.extend(outcome.problems);
    let bytes = snapshot::manifest(&outcome.records);
    let revision = sha256_hex(&bytes);
    let changed = accepted.as_ref().is_none_or(|a| a.revision != revision);
    stopped(&tools.signals)?;
    if !changed {
        if revision_now(root) != before {
            return Ok(None);
        }
    } else {
        let own = match held {
            Some(_) => None,
            None => Some(hold(root)?),
        };
        // What somebody else left half done may be among what was read.
        let settled = match &own {
            Some(lock) => put_right_with(root, lock)?,
            None => false,
        };
        if settled || revision_now(root) != before {
            return Ok(None);
        }
        tools.signals.report(95.0, Some(100.0), "Writing");
        snapshot::accept(root, &outcome.records)?;
    }
    Ok(Some(Resolution {
        library: info.uuid,
        name: info.name,
        revision,
        path: root.join(RESOLVED),
        changed,
        parts: outcome.parts,
        pins: outcome.pins,
        problems,
        notes: own.notes,
    }))
}

/// `Err` once the caller has asked the run to stop.
pub(crate) fn stopped(signals: &Signals) -> Result<(), String> {
    match signals.cancel.is_cancelled() {
        true => Err("it was cancelled; nothing was changed".into()),
        false => Ok(()),
    }
}

/// Puts the rows of every family in `own` with the other records, and gives how each looks.
fn add_parts(
    own: &mut Sources,
    others: &[Snapshot],
    proofs: &Proofs,
    quick: bool,
    problems: &mut Vec<Problem>,
) -> Vec<(Uuid, Look)> {
    let mut parts = Vec::new();
    let mut facts = Facts::new(own, others, proofs);
    facts.quick = quick;
    facts.all = own.families.iter().map(|f| f.rows.len()).sum();
    proofs.start(Phase::Parts);
    for family in &own.families {
        let mut lost = Vec::new();
        parts.extend(family::parts(family, &facts, &mut lost));
        problems.extend(lost.into_iter().map(|message| Problem {
            path: format!("{}/parts.json", family.folder),
            id: Some(family.id),
            message,
        }));
    }
    drop(facts);
    let mut looks = Vec::new();
    for (part, look) in parts {
        looks.push((part.id, look));
        own.add(part);
    }
    looks
}

/// A Part of a family as its files are now, and how it looks.
#[derive(Clone, Debug)]
pub struct PartLook {
    pub id: Uuid,
    /// Its MPN.
    pub name: String,
    /// The family's name for its size.
    pub size: String,
    pub shape: Uuid,
    /// The folder its shape's package is in.
    pub folder: PathBuf,
    /// The finishes it chooses, by the role of a surface or mark.
    pub finishes: BTreeMap<String, Material>,
    /// What it prints.
    pub texts: Vec<PrintText>,
    /// The colours of its bands.
    pub bands: Vec<PrintBands>,
    /// What keeps it from being ready.
    pub why: Vec<String>,
}

/// How the Parts of a Library's families look: what [`resolve`] checks, for whoever draws
/// it. Nothing is accepted or written, so it shows a Library that is being worked on too. The
/// second is what can't be read at all.
pub fn looks(
    root: &Path,
    registered: &[PathBuf],
    of: Of,
    tools: &Tools,
) -> Result<(Vec<PartLook>, Vec<Problem>), String> {
    let info = library_info(root)?;
    let proofs = Proofs::of(root, false, tools);
    let mut problems = Vec::new();
    let mut own = sources::read_all(root, info.uuid, &proofs, of);
    let others = pinned(root, &info, &own, registered, &mut problems);
    let looks = add_parts(&mut own, &others, &proofs, false, &mut problems);
    stopped(&tools.signals)?;
    problems.extend(own.lost.iter().map(|lost| Problem {
        path: lost.path.clone(),
        id: lost.family,
        message: lost.why.clone(),
    }));
    let mut graph = Graph::new(&own, &others);
    let mut out = Vec::new();
    for (id, look) in looks {
        let _ = graph.settle(id);
        let why = graph.settled.get(&id).and_then(|s| s.as_ref().err());
        let mut why: Vec<String> = messages(why.map_or(&[], Vec::as_slice));
        let Some(shape) = look.shape else {
            problems.push(Problem {
                path: own.candidates[&id][0].source.clone(),
                id: Some(id),
                message: format!("{}: {}", own.candidates[&id][0].name, why.join("; ")),
            });
            continue;
        };
        if let Of::Shape(only) = of
            && only != shape
        {
            continue;
        }
        let folder = match own.only(shape, RecordKind::Shape) {
            Some(_) => {
                let folder = root.join(format!("models/{shape}"));
                match folder.join("package.json").is_file() {
                    true => folder,
                    false => root.join(GENERATED).join(shape.to_string()),
                }
            }
            None => (others.iter())
                .find_map(|s| {
                    let mut found = s.revisions(shape).filter(|e| e.kind == RecordKind::Shape);
                    Some(s.root.join(found.next()?.folder()))
                })
                .unwrap_or_default(),
        };
        why.dedup();
        out.push(PartLook {
            id,
            name: own.candidates[&id][0].name.clone(),
            size: look.size,
            shape,
            folder,
            finishes: look.finishes,
            texts: look.texts,
            bands: look.bands,
            why,
        });
    }
    Ok((out, problems))
}

/// The font `id` of the Library at `root`, or why there is none: the very file that its
/// record names, never another.
pub fn library_font(root: &Path, id: Uuid) -> Result<LetterFont, String> {
    let record = files::read(root, &format!("fonts/{id}/font.json"))?;
    let record = record.ok_or_else(|| format!("the Library has no font {id}"))?;
    let record = tables::object("font", &record)?;
    let file = format!(
        "resources/{}",
        record["resource"].as_str().unwrap_or_default()
    );
    let bytes = files::read(root, &file)?.ok_or_else(|| format!("{file} is missing"))?;
    part_print::font(&record, &bytes)
        .map_err(|why| format!("the font {} can't be used: {why}", record["name"]))
}

/// The Library that the file or folder `path` is in: the nearest folder above it with a
/// Library's header.
pub fn library_of(path: &Path) -> Option<PathBuf> {
    let path = path.canonicalize().ok()?;
    (path.ancestors())
        .find(|folder| library_info(folder).is_ok())
        .map(Path::to_owned)
}

/// The header of the Library in `root`.
/// The UUIDs of the Libraries that an accepted state's own Library is pinned to.
pub(crate) fn library_pins(state: &Snapshot) -> Result<Vec<Uuid>, String> {
    let mut own = (state.entries.values()).filter(|e| e.kind == RecordKind::Library);
    let Some(entry) = own.next() else {
        return Ok(Vec::new());
    };
    let rows = tables::rows("dependencies", &state.bytes(entry)?)?;
    Ok((rows.iter())
        .filter_map(|row| row.value["id"].as_str()?.parse().ok())
        .collect())
}

/// The header of the Library in the folder `root`.
pub(crate) fn library_info(root: &Path) -> Result<LibraryInfo, String> {
    let names = DiskLibraryFiles.list(root)?;
    let headers: Vec<&String> = (names.iter())
        .filter(|n| {
            Path::new(n)
                .extension()
                .is_some_and(|e| e == LIBRARY_EXTENSION)
        })
        .collect();
    match headers[..] {
        [header] => DiskLibraryFiles.read_library(&root.join(header)),
        [] => Err(format!(
            "{} holds no .{LIBRARY_EXTENSION} file",
            root.display()
        )),
        _ => Err(format!(
            "{} holds several .{LIBRARY_EXTENSION} files",
            root.display()
        )),
    }
}

/// The accepted states of the Libraries `own` is pinned to, each at the pinned revision.
/// One that can't be used is a problem, and what needs it finds nothing there.
fn pinned(
    root: &Path,
    info: &LibraryInfo,
    own: &Sources,
    registered: &[PathBuf],
    problems: &mut Vec<Problem>,
) -> Vec<Snapshot> {
    let mut out = Vec::new();
    if own.pinned.is_empty() {
        return out;
    }
    let mut folders: BTreeMap<Uuid, BTreeSet<PathBuf>> = BTreeMap::new();
    for folder in registered {
        // One folder may be registered twice under different names.
        let folder = folder.canonicalize().unwrap_or_else(|_| folder.clone());
        if let Ok(info) = library_info(&folder) {
            folders.entry(info.uuid).or_default().insert(folder);
        }
    }
    let here = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    folders.insert(info.uuid, BTreeSet::from([here]));
    for pin in &own.pinned {
        match other(pin, info.uuid, &folders) {
            Ok(snapshot) => out.push(snapshot),
            Err(why) => problems.push(Problem {
                path: "dependencies.json".into(),
                id: Some(pin.id),
                message: why,
            }),
        }
    }
    out
}

/// The accepted state of the pinned Library.
fn other(
    pin: &Pin,
    from: Uuid,
    folders: &BTreeMap<Uuid, BTreeSet<PathBuf>>,
) -> Result<Snapshot, String> {
    let folder = only_folder(pin.id, folders)?;
    if let Some(circle) = circle(pin.id, from, folders) {
        let circle: Vec<String> = circle.iter().map(Uuid::to_string).collect();
        return Err(format!(
            "Libraries depend on each other in a circle: {}",
            circle.join(" → ")
        ));
    }
    let snapshot = Snapshot::load(folder)
        .map_err(|why| format!("the accepted state of Library {} is damaged: {why}", pin.id))?
        .ok_or_else(|| {
            format!(
                "Library {} in {} was never resolved; resolve it first",
                pin.id,
                folder.display()
            )
        })?;
    if pin.revision != snapshot.revision {
        return Err(format!(
            "Library {} is at revision {}, but {} is pinned; look at what changed, then pin it",
            pin.id, snapshot.revision, pin.revision
        ));
    }
    Ok(snapshot)
}

fn only_folder(id: Uuid, folders: &BTreeMap<Uuid, BTreeSet<PathBuf>>) -> Result<&Path, String> {
    let mut found = folders.get(&id).into_iter().flatten();
    match (found.next(), found.next()) {
        (Some(only), None) => Ok(only),
        (None, _) => Err(format!("Library {id} isn't registered on this computer")),
        (Some(a), Some(b)) => Err(format!(
            "Library {id} is registered from {} and from {}; keep one",
            a.display(),
            b.display()
        )),
    }
}

/// The way from the Library `at` back to `from`, when its dependencies lead there.
fn circle(at: Uuid, from: Uuid, folders: &BTreeMap<Uuid, BTreeSet<PathBuf>>) -> Option<Vec<Uuid>> {
    let mut came = BTreeMap::from([(at, from)]);
    let mut open = vec![at];
    while let Some(id) = open.pop() {
        if id == from {
            let mut way = vec![from];
            let mut step = came[&from];
            while step != from {
                way.push(step);
                step = came[&step];
            }
            way.push(from);
            way.reverse();
            return Some(way);
        }
        let Ok(folder) = only_folder(id, folders) else {
            continue;
        };
        let rows = files::read(folder, "dependencies.json").ok().flatten();
        let rows = rows.and_then(|b| tables::rows("dependencies", &b).ok());
        for row in rows.into_iter().flatten() {
            let next = row.value["id"].as_str().and_then(|id| id.parse().ok());
            if let Some(next) = next.filter(|n| !came.contains_key(n)) {
                came.insert(next, id);
                open.push(next);
            }
        }
    }
    None
}

/// What a record needs, once all of it is there: the pins, and the ones that come from
/// another Library, by its place in the list.
#[derive(Clone, Debug, Default)]
struct Needs {
    pins: BTreeSet<Pin>,
    others: Vec<(usize, Pin)>,
}

/// What following a record came to: what it needs, or its faults.
type Settled = Result<Needs, Vec<Fault>>;

fn messages(faults: &[Fault]) -> Vec<String> {
    faults.iter().map(|f| f.message.clone()).collect()
}

/// Follows what each record needs.
struct Graph<'a> {
    own: &'a Sources,
    others: &'a [Snapshot],
    /// Whether the first of `others` is the accepted state that `own` changes, so that a
    /// record of `own` takes the place of the one there.
    over: bool,
    settled: BTreeMap<Uuid, Settled>,
    /// The records being followed, to notice one that leads back.
    open: Vec<Uuid>,
}

impl<'a> Graph<'a> {
    fn new(own: &'a Sources, others: &'a [Snapshot]) -> Graph<'a> {
        Graph {
            own,
            others,
            over: false,
            settled: BTreeMap::new(),
            open: Vec::new(),
        }
    }

    /// Whether the record `id` and everything it needs is sound.
    fn settle(&mut self, id: Uuid) -> Result<(), ()> {
        if let Some(settled) = self.settled.get(&id) {
            return settled.as_ref().map(|_| ()).map_err(|_| ());
        }
        self.open.push(id);
        let result = self.follow(id);
        self.open.pop();
        let sound = result.as_ref().map(|_| ()).map_err(|_| ());
        self.settled.insert(id, result);
        sound
    }

    fn follow(&mut self, id: Uuid) -> Settled {
        let own = self.own;
        let found = own.candidates.get(&id).map_or(&[][..], Vec::as_slice);
        let candidate = match found {
            [only] => only,
            _ => {
                let places: Vec<&str> = found.iter().map(|c| c.source.as_str()).collect();
                let why = format!("{id} is defined more than once: {}", places.join(", "));
                return Err(vec![Fault::new("identity.duplicate", why)]);
            }
        };
        let mut faults = candidate.faults.clone();
        let mut needs = Needs::default();
        for link in &candidate.links {
            match self.find(link) {
                Ok((None, pin)) => {
                    needs.pins.insert(pin);
                }
                Ok((Some(other), pin)) => {
                    needs.pins.insert(pin.clone());
                    needs.others.push((other, pin));
                }
                Err(why) if !faults.contains(&why) => faults.push(why),
                Err(_) => {}
            }
        }
        match faults.is_empty() {
            true => Ok(needs),
            false => Err(faults),
        }
    }

    /// The one record a link leads to, and the other Library it is in, if it is.
    fn find(&mut self, link: &sources::Link) -> Result<(Option<usize>, Pin), Fault> {
        let fault = |code: &'static str, why: String| Err(Fault::new(code, why));
        let said = format!("the {} {}", link.kind.name(), link.target);
        let mut elsewhere: BTreeMap<Pin, usize> = BTreeMap::new();
        let replaced = usize::from(self.over && self.own.candidates.contains_key(&link.target));
        for (i, other) in self.others.iter().enumerate().skip(replaced) {
            for entry in other.revisions(link.target).filter(|e| e.kind == link.kind) {
                elsewhere.entry(entry.pin.clone()).or_insert(i);
            }
        }
        let own = self.own;
        if let Some(found) = own.candidates.get(&link.target) {
            let first = &found[0];
            if found.len() == 1 && first.kind != link.kind {
                let why = format!("needs {said}, which is a {}", first.kind.name());
                let fault = Fault::new("dependency.kind", why);
                return Err(fault.values(link.kind.name(), first.kind.name()));
            }
            let said = format!("the {} {}", link.kind.name(), first.name);
            if self.open.contains(&link.target) {
                return fault("dependency.cycle", format!("needs {said}, which needs it"));
            }
            if self.settle(link.target).is_err() {
                let why = format!("needs {said}, which has a fault ({})", first.source);
                return Err(Fault::new("dependency.fault", why).cause(link.target));
            }
            let pin = first.pin();
            if let Some(wanted) = link.revision.as_ref().filter(|r| pin.revision != **r) {
                let why = format!(
                    "pins {said} ({}) at {wanted}, but it is at {}",
                    link.target, pin.revision
                );
                let fault = Fault::new("dependency.revision", why);
                return Err(fault.values(pin.revision.to_string(), wanted.clone()));
            }
            if elsewhere.keys().any(|other| *other != pin) {
                let why =
                    format!("needs {said}, which a pinned Library has too, in another revision");
                return fault("dependency.ambiguous", why);
            }
            return Ok((None, pin));
        }
        let fits = |pin: &Pin| link.revision.as_ref().is_none_or(|r| pin.revision == *r);
        let mut fitting = elsewhere.iter().filter(|(pin, _)| fits(pin));
        match (fitting.next(), fitting.next()) {
            (Some((pin, i)), None) => Ok((Some(*i), pin.clone())),
            (Some(_), Some(_)) => fault(
                "dependency.ambiguous",
                format!("needs {said}, which the pinned Libraries have in several revisions"),
            ),
            (None, _) if !elsewhere.is_empty() => {
                let why = format!("pins {said} at a revision no pinned Library has");
                fault("dependency.revision", why)
            }
            (None, _) => fault(
                "dependency.missing",
                format!("needs {said}, which is neither here nor in a pinned Library"),
            ),
        }
    }
}

/// What is accepted, and what is said about it.
#[derive(Default)]
struct Outcome {
    records: Records,
    parts: Vec<ResolvedPart>,
    pins: Vec<Pinnable>,
    problems: Vec<Problem>,
}

impl Outcome {
    fn of(
        own: &Sources,
        others: &[Snapshot],
        accepted: Option<&Snapshot>,
        settled: &BTreeMap<Uuid, Settled>,
    ) -> Result<Outcome, String> {
        let mut out = Outcome::default();
        for (id, result) in settled {
            let (Ok(needs), Some(first)) = (result, own.candidates[id].first()) else {
                continue;
            };
            let entry = Entry {
                pin: first.pin(),
                kind: first.kind,
                dependencies: needs.pins.iter().cloned().collect(),
            };
            out.records
                .insert(entry.pin.clone(), (entry, first.files.clone()));
            for (other, pin) in &needs.others {
                out.copy(&others[*other], pin)?;
            }
        }
        // What is broken now stays as it was.
        for (id, result) in settled {
            let Some(first) = own.candidates[id].first() else {
                continue;
            };
            let faults = result.as_ref().err();
            let mut before = None;
            if let (Some(faults), Some(accepted)) = (faults, accepted) {
                before = out.keep(accepted, *id)?;
                out.fault(first, faults);
            } else if let Some(faults) = faults {
                out.fault(first, faults);
            }
            out.part(first, faults, before);
        }
        for lost in &own.lost {
            out.problems.push(Problem {
                path: lost.path.clone(),
                id: lost.family,
                message: lost.why.clone(),
            });
        }
        if let Some(accepted) = accepted {
            out.keep_lost(own, accepted)?;
        }
        out.pins = out.pinnable(own);
        out.parts
            .sort_by(|a, b| (&a.name, a.id).cmp(&(&b.name, b.id)));
        Ok(out)
    }

    /// Copies a record of another state, and everything it needs.
    fn copy(&mut self, from: &Snapshot, pin: &Pin) -> Result<(), String> {
        let mut open = vec![pin.clone()];
        while let Some(pin) = open.pop() {
            if self.records.contains_key(&pin) {
                continue;
            }
            let entry = from.entries.get(&pin);
            let entry = entry.ok_or_else(|| format!("{} is gone", pin.id))?;
            let files = from.files(entry)?;
            open.extend(entry.dependencies.iter().cloned());
            self.records.insert(pin, (entry.clone(), files));
        }
        Ok(())
    }

    /// Keeps the accepted records with this UUID, and gives the pin of the first. A Part
    /// has only one.
    fn keep(&mut self, accepted: &Snapshot, id: Uuid) -> Result<Option<Pin>, String> {
        let pins: Vec<Pin> = accepted.revisions(id).map(|e| e.pin.clone()).collect();
        for pin in &pins {
            self.copy(accepted, pin)?;
        }
        Ok(pins.into_iter().next())
    }

    /// Keeps the accepted records that a file nobody could read may have held.
    fn keep_lost(&mut self, own: &Sources, accepted: &Snapshot) -> Result<(), String> {
        for entry in accepted.entries.values() {
            let id = entry.pin.id;
            if own.candidates.contains_key(&id) {
                continue;
            }
            let content = accepted.json(entry);
            let family = content.as_ref().and_then(|c| c["part"]["family"].as_str());
            let family = family.and_then(|f| f.parse::<Uuid>().ok());
            // The finishes of a shape are in its package, so one that can't be read may
            // have held them.
            let unread = |pin: &Pin| {
                own.candidates.contains_key(&pin.id) && !own.shapes.contains_key(&pin.id)
            };
            let finish =
                entry.kind == RecordKind::Appearance && entry.dependencies.iter().any(unread);
            let about = |lost: &&Lost| {
                lost.kinds.contains(&entry.kind)
                    && (lost.family.is_none() || lost.family == family || lost.family == Some(id))
            };
            let lost = own.lost.iter().find(about);
            if lost.is_none() && !finish {
                continue;
            }
            self.keep(accepted, id)?;
            let name = match entry.kind {
                RecordKind::FamilyPart => {
                    let properties = content.as_ref().map(|c| &c["part"]["properties"]);
                    let named = properties.map(|p| p.get("MPN").unwrap_or(&p["Name"]));
                    named.and_then(|name| Some(name.as_str()?.to_owned()))
                }
                RecordKind::Part => (DiskLibraryFiles)
                    .read_part(&accepted.root.join(entry.path()))
                    .ok()
                    .map(|p| p.name),
                _ => continue,
            };
            let why = lost.map(|l| format!("{} can't be read: {}", l.path, l.why));
            self.parts.push(ResolvedPart {
                id,
                name: name.unwrap_or_else(|| id.to_string()),
                status: PartStatus::Kept,
                revision: Some(entry.pin.revision.to_string()),
                why: why.into_iter().collect(),
            });
        }
        Ok(())
    }

    fn fault(&mut self, of: &Candidate, faults: &[Fault]) {
        for why in faults {
            self.problems.push(Problem {
                path: of.source.clone(),
                id: Some(of.id),
                message: format!("{} {}: {}", of.kind.name(), of.name, why.message),
            });
        }
    }

    fn part(&mut self, of: &Candidate, faults: Option<&Vec<Fault>>, before: Option<Pin>) {
        if !matches!(of.kind, RecordKind::Part | RecordKind::FamilyPart) {
            return;
        }
        let (status, revision) = match (faults, before) {
            (None, _) => (PartStatus::Ready, Some(of.pin().revision)),
            (Some(_), Some(pin)) => (PartStatus::Kept, Some(pin.revision)),
            (Some(_), None) => (PartStatus::Unavailable, None),
        };
        self.parts.push(ResolvedPart {
            id: of.id,
            name: of.name.clone(),
            status,
            revision: revision.map(|r| r.to_string()),
            why: messages(faults.map_or(&[], Vec::as_slice)),
        });
    }

    fn pinnable(&self, own: &Sources) -> Vec<Pinnable> {
        use RecordKind::{Codes, Font, Material, Resource, Shape};
        (self.records.values())
            .filter(|(e, _)| matches!(e.kind, Codes | Font | Material | Resource | Shape))
            .map(|(e, _)| Pinnable {
                kind: e.kind,
                name: (own.only(e.pin.id, e.kind))
                    .map_or_else(|| e.pin.id.to_string(), |c| c.name.clone()),
                id: e.pin.id,
                revision: e.pin.revision.to_string(),
            })
            .collect()
    }
}
