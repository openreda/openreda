//! Reading what an editable Library holds into candidates: every record found, what it
//! refers to and what is wrong with it. A fault stays with the record it is about.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use reda_library::{ElementKind, LibraryFiles as _};
use reda_model::{Footprint, Symbol, Uuid};
use reda_package::{IssueKind, Package, PackageFiles, original, sha256_hex};
use serde_json::Value;

use super::fault::Fault;
use super::proofs::{self, Phase, Proofs, Proved};
use super::snapshot::{Pin, RecordKind};
use super::{Problem, files, sizes, tables};
use crate::library::DiskLibraryFiles;
use crate::part_print;

/// Where the packages of generated shapes are, below the Library's folder.
pub const GENERATED: &str = ".reda/models";

/// Something a record refers to.
#[derive(Clone, Debug)]
pub(super) struct Link {
    pub target: Uuid,
    pub kind: RecordKind,
    /// The revision it is pinned to; whichever is there when it says none.
    pub revision: Option<String>,
}

/// A record found in the Library's own files.
#[derive(Clone, Debug)]
pub(super) struct Candidate {
    pub id: Uuid,
    pub kind: RecordKind,
    /// What a person calls it.
    pub name: String,
    /// The file it was read from, below the Library's folder.
    pub source: String,
    /// Its files, the main one first.
    pub files: Vec<(String, Vec<u8>)>,
    pub links: Vec<Link>,
    pub faults: Vec<Fault>,
}

impl Candidate {
    pub fn new(id: Uuid, kind: RecordKind, source: &str, bytes: Vec<u8>) -> Candidate {
        Candidate {
            id,
            kind,
            name: id.to_string(),
            source: source.to_owned(),
            files: vec![(kind.file().to_owned(), bytes)],
            links: Vec::new(),
            faults: Vec::new(),
        }
    }

    pub fn pin(&self) -> Pin {
        Pin {
            id: self.id,
            revision: sha256_hex(&self.files[0].1).into(),
        }
    }

    fn link(&mut self, kind: RecordKind, target: Uuid) {
        self.links.push(Link {
            target,
            kind,
            revision: None,
        });
    }
}

/// A file that couldn't be read, so that nobody can tell what it held.
#[derive(Clone, Debug)]
pub(super) struct Lost {
    pub path: String,
    pub why: String,
    pub kinds: &'static [RecordKind],
    /// The family it is about, when it is about one.
    pub family: Option<Uuid>,
}

/// What is said of a Part with a file of its own that has the look a family gave it.
pub(crate) const NOT_PACKED: &str = "was copied from a family, and its Library doesn't accept how \
     it looks with it, so it can't go into a collection; for one, take it from the family's \
     Library";

/// A family whose files could be read.
pub(super) struct Family {
    pub id: Uuid,
    pub folder: String,
    pub value: Value,
    pub rows: Vec<tables::Row>,
}

/// Everything found in a Library's own files.
#[derive(Default)]
pub(super) struct Sources {
    pub candidates: BTreeMap<Uuid, Vec<Candidate>>,
    pub lost: Vec<Lost>,
    pub notes: Vec<Problem>,
    pub families: Vec<Family>,
    pub shapes: BTreeMap<Uuid, Arc<Proved>>,
    pub symbols: BTreeMap<Uuid, Symbol>,
    pub footprints: BTreeMap<Uuid, Footprint>,
    /// The other Libraries it is pinned to.
    pub pinned: Vec<Pin>,
    /// Property values of its evidence, by document and name.
    pub values: BTreeMap<(Uuid, String), Value>,
    /// Only some of a Library's files are read, over its accepted state: what isn't among
    /// them is looked for there.
    pub partial: bool,
    /// The documents of the accepted state whose `values` are here.
    pub documents: BTreeSet<Uuid>,
}

/// How much of a Library is read. The evidence, print rules, fonts and Materials always are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Of {
    /// Everything.
    All,
    /// One family, and its shapes.
    Family(Uuid),
    /// One shape, and the families that use it.
    Shape(Uuid),
}

/// Reads the Library at `root`, whose own UUID is `library`.
pub(super) fn read_all(root: &Path, library: Uuid, proofs: &Proofs, of: Of) -> Sources {
    let mut found = Sources::default();
    found.dependencies(root, library);
    found.read(root, proofs, of);
    found
}

impl Sources {
    /// Reads every record in the folder `root` but the Library's own.
    pub fn read(&mut self, root: &Path, proofs: &Proofs, of: Of) {
        read_records(self, root, proofs, of);
    }
}

fn read_records(found: &mut Sources, root: &Path, proofs: &Proofs, of: Of) {
    for kind in ElementKind::EDITABLE {
        found.elements(root, kind);
    }
    let folders = |kind: &str, found: &mut Sources, kinds: &'static [RecordKind]| {
        let names = files::names(root, kind).unwrap_or_else(|why| {
            found.lose(kind, why, kinds, None);
            Vec::new()
        });
        // Notes, and what file managers leave, aren't records.
        let flat = matches!(kind, "markings" | "materials");
        (names.into_iter())
            .filter(|n| !n.starts_with('.') && (!flat || n.ends_with(".json")))
            .collect::<Vec<_>>()
    };
    use RecordKind::*;
    for name in folders("markings", found, &[Marking, Codes]) {
        found.markings(root, &format!("markings/{name}"));
    }
    for name in folders("materials", found, &[Material]) {
        found.single(root, &format!("materials/{name}"), Material, &name);
    }
    for name in folders("fonts", found, &[Font]) {
        found.single(root, &format!("fonts/{name}/font.json"), Font, &name);
    }
    found.corrections(root);
    // The families and the shapes read the evidence.
    found.evidence(root, "evidence.json");
    let shapes = folders("models", found, &[Shape, Appearance, Evidence]);
    let shapes: Vec<(Uuid, String)> = (shapes.into_iter())
        .filter_map(|name| Some((name.parse().ok()?, format!("models/{name}"))))
        .collect();
    let families = folders("families", found, &[Family, FamilyPart, Evidence]);
    for (_, folder) in &shapes {
        found.evidence(root, &format!("{folder}/evidence.json"));
    }
    for name in &families {
        found.evidence(root, &format!("families/{name}/evidence.json"));
    }
    for name in families {
        if !matches!(of, Of::Family(id) if name != id.to_string()) {
            found.family(root, &name);
        }
    }
    let uses = |family: &self::Family, shape: Uuid| {
        let mut sizes = family.value["sizes"].as_array().into_iter().flatten();
        let shape = shape.to_string();
        sizes.any(|s| s["shape"] == shape)
    };
    if let Of::Shape(shape) = of {
        found.families.retain(|f| uses(f, shape));
    }
    let shapes: Vec<(Uuid, String)> = (shapes.into_iter())
        .filter(|(id, _)| match of {
            Of::All => true,
            Of::Family(_) => found.families.iter().any(|f| uses(f, *id)),
            Of::Shape(shape) => shape == *id,
        })
        // A draft may hold a document that lies in a shape's folder, and not the shape.
        .filter(|(_, folder)| {
            let there = || files::read(root, &format!("{folder}/source.json"));
            !found.partial || !matches!(there(), Ok(None))
        })
        .collect();
    proofs.start(Phase::Models);
    for read in each(&shapes, |(id, folder)| {
        let read = found.shape(root, *id, folder, proofs);
        proofs.step(Phase::Models, shapes.len());
        read
    }) {
        found.add_shape(read);
    }
}

/// `work` done for each of `items`, on every processor there is: proving a shape is slow,
/// and none waits for another. The results are in the order of the items.
fn each<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let many = std::thread::available_parallelism().map_or(1, usize::from);
    let many = many.min(items.len());
    if many < 2 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let run = || {
        let mut out = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(i) else {
                return out;
            };
            out.push((i, work(item)));
        }
    };
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..many).map(|_| scope.spawn(run)).collect();
        (threads.into_iter())
            .flat_map(|t| t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, result)| result).collect()
}

/// A shape as it was read, to be put with the rest.
struct ReadShape {
    own: Candidate,
    proved: Option<Proved>,
    notes: Vec<Problem>,
}

impl Sources {
    pub fn add(&mut self, candidate: Candidate) {
        self.candidates
            .entry(candidate.id)
            .or_default()
            .push(candidate);
    }

    /// The record with this UUID, when exactly one thing has it.
    pub fn only(&self, id: Uuid, kind: RecordKind) -> Option<&Candidate> {
        match self.candidates.get(&id)?.as_slice() {
            [one] if one.kind == kind => Some(one),
            _ => None,
        }
    }

    fn lose(
        &mut self,
        path: &str,
        why: String,
        kinds: &'static [RecordKind],
        family: Option<Uuid>,
    ) {
        self.lost.push(Lost {
            path: path.to_owned(),
            why,
            kinds,
            family,
        });
    }

    fn note(&mut self, path: &str, message: impl Into<String>) {
        self.notes.push(Problem {
            path: path.to_owned(),
            id: None,
            message: message.into(),
        });
    }

    /// `dependencies.json`, which is also the Library's own record.
    pub fn dependencies(&mut self, root: &Path, library: Uuid) {
        const FILE: &str = "dependencies.json";
        let rows = files::read(root, FILE).and_then(|bytes| match bytes {
            Some(bytes) => tables::rows("dependencies", &bytes),
            None => Ok(Vec::new()),
        });
        let rows = match rows {
            Ok(rows) => rows,
            Err(why) => return self.lose(FILE, why, &[RecordKind::Library], None),
        };
        let schema = |row: &tables::Row| {
            row.faults
                .iter()
                .map(|f| Fault::schema(f))
                .collect::<Vec<_>>()
        };
        let mut faults: Vec<Fault> = rows.iter().flat_map(schema).collect();
        let mut values: Vec<Value> = rows.into_iter().map(|r| r.value).collect();
        values.sort_by_key(|v| v["id"].to_string());
        for value in &values {
            let id: Option<Uuid> = value["id"].as_str().and_then(|id| id.parse().ok());
            if let (Some(id), Some(revision)) = (id, value["revision"].as_str()) {
                if self.pinned.iter().any(|p| p.id == id) {
                    let why = format!("Library {id} is pinned twice");
                    faults.push(Fault::new("identity.duplicate", why));
                }
                self.pinned.push(Pin {
                    id,
                    revision: revision.to_owned().into(),
                });
            }
        }
        let bytes = tables::table("dependencies", 1, &values);
        let mut own = Candidate::new(library, RecordKind::Library, FILE, bytes);
        own.faults = faults;
        self.add(own);
    }

    /// The Symbols, Footprints or Parts with a file each.
    fn elements(&mut self, root: &Path, kind: ElementKind) {
        let (record, kinds): (_, &'static [RecordKind]) = match kind {
            ElementKind::Symbol => (RecordKind::Symbol, &[RecordKind::Symbol]),
            ElementKind::Footprint => (RecordKind::Footprint, &[RecordKind::Footprint]),
            ElementKind::Part => (RecordKind::Part, &[RecordKind::Part]),
            ElementKind::BoardTemplate => return,
        };
        let names = match files::names(root, kind.folder()) {
            Ok(names) => names,
            Err(why) => return self.lose(kind.folder(), why, kinds, None),
        };
        let mut disk = DiskLibraryFiles;
        for name in names {
            if Path::new(&name)
                .extension()
                .is_none_or(|e| e != kind.extension())
            {
                continue;
            }
            let source = format!("{}/{name}", kind.folder());
            let read = files::read(root, &source).and_then(|bytes| {
                let bytes = bytes.ok_or("is gone")?;
                let path = root.join(&source);
                let own = |id| Candidate::new(id, record, &source, bytes.clone());
                Ok(match kind {
                    ElementKind::Symbol => {
                        let symbol = disk.read_symbol(&path)?;
                        let mut own = own(symbol.uuid);
                        own.name.clone_from(&symbol.name);
                        self.symbols.insert(own.id, symbol);
                        (own, None)
                    }
                    ElementKind::Footprint => {
                        let footprint = disk.read_footprint(&path)?;
                        let mut own = own(footprint.uuid);
                        own.name.clone_from(&footprint.name);
                        (own, Some(footprint))
                    }
                    _ => {
                        let part = disk.read_part(&path)?;
                        let mut own = own(part.uuid);
                        own.name = part.name;
                        if part.appearance.is_some() {
                            self.notes.push(Problem {
                                path: source.clone(),
                                id: Some(own.id),
                                message: format!("Part {} {NOT_PACKED}", own.name),
                            });
                        }
                        if let Some(symbol) = part.symbol {
                            own.link(RecordKind::Symbol, symbol);
                        }
                        for footprint in part.footprints {
                            own.link(RecordKind::Footprint, footprint);
                        }
                        (own, None)
                    }
                })
            });
            match read {
                Err(why) => self.lose(&source, why, kinds, None),
                Ok((mut own, footprint)) => {
                    if let Some(footprint) = footprint {
                        let find = |hash: &str| crate::models::read_file(root, hash);
                        let wanted = crate::models::Wanted::of([&footprint], &find);
                        for (_, file) in wanted.files() {
                            self.placed_model(root, &file, &mut own);
                        }
                        self.footprints.insert(own.id, footprint);
                    }
                    self.add(own);
                }
            }
        }
    }

    /// The file of a Model that `user` places, as a resource: a STEP, or a record of one of
    /// REDA's own.
    fn placed_model(&mut self, root: &Path, file: &str, user: &mut Candidate) {
        let id = Uuid::NIL.named(file);
        match files::read(root, file) {
            Ok(Some(bytes)) => {
                if !self.candidates.contains_key(&id) {
                    self.add(Candidate::new(id, RecordKind::Resource, file, bytes));
                }
                user.link(RecordKind::Resource, id);
            }
            Ok(None) if self.partial => user.link(RecordKind::Resource, id),
            Ok(None) => {
                let why = format!("its Model {file} is missing");
                user.faults
                    .push(Fault::new("geometry.model_missing", why).at("/bodies"));
            }
            Err(why) => user
                .faults
                .push(Fault::new("geometry.model_unreadable", why)),
        }
    }

    /// The resource with the digest `digest`, from `resources/`. It is the record `id`,
    /// or one named for the digest.
    fn resource(&mut self, root: &Path, digest: &str, id: Option<Uuid>, user: &mut Candidate) {
        let id = id.unwrap_or_else(|| Uuid::NIL.named(digest));
        let file = format!("resources/{digest}");
        let wrapped = || files::read(root, &format!("{file}.json"));
        let bytes = files::read(root, &file).and_then(|b| b.map_or_else(wrapped, |b| Ok(Some(b))));
        match bytes.map(|b| b.map(|b| original(digest, b))) {
            Ok(Some(bytes)) if sha256_hex(&bytes) == digest => {
                if !self.candidates.contains_key(&id) {
                    self.add(Candidate::new(id, RecordKind::Resource, &file, bytes));
                }
                user.links.push(Link {
                    target: id,
                    kind: RecordKind::Resource,
                    revision: Some(digest.to_owned()),
                });
            }
            Ok(Some(_)) => {
                let why = format!("{file} holds something else than its name says");
                user.faults.push(Fault::new("resource.mismatch", why));
            }
            Ok(None) if self.partial => user.links.push(Link {
                target: id,
                kind: RecordKind::Resource,
                revision: Some(digest.to_owned()),
            }),
            Ok(None) => {
                let why = format!("{file} is missing");
                user.faults.push(Fault::new("resource.missing", why));
            }
            Err(why) => user.faults.push(Fault::new("resource.unreadable", why)),
        }
    }

    /// Links `user` to every document and resource named anywhere in `value`.
    fn mentions(&mut self, root: &Path, value: &Value, user: &mut Candidate) {
        match value {
            Value::Array(items) => {
                (items.iter()).for_each(|item| self.mentions(root, item, user));
            }
            Value::Object(fields) => {
                for (name, field) in fields {
                    match (name.as_str(), field) {
                        ("evidence", Value::String(_) | Value::Array(_)) => {
                            let one = std::slice::from_ref(field);
                            for id in field.as_array().map_or(one, Vec::as_slice) {
                                let id = id.as_str().and_then(|id| id.parse().ok());
                                id.into_iter()
                                    .for_each(|id| user.link(RecordKind::Evidence, id));
                            }
                        }
                        ("resource", Value::String(digest)) => {
                            self.resource(root, digest, None, user);
                        }
                        ("resource", Value::Object(pin)) => {
                            let text = |key: &str| pin.get(key).and_then(Value::as_str);
                            let id = text("id").and_then(|id| id.parse().ok());
                            if let (Some(id), Some(digest)) = (id, text("revision")) {
                                self.resource(root, digest, Some(id), user);
                            }
                        }
                        _ => self.mentions(root, field, user),
                    }
                }
            }
            _ => {}
        }
    }

    /// A file of marking rows, or of code tables.
    fn markings(&mut self, root: &Path, source: &str) {
        const BOTH: &[RecordKind] = &[RecordKind::Marking, RecordKind::Codes];
        let bytes = match files::read(root, source) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return,
            Err(why) => return self.lose(source, why, BOTH, None),
        };
        let codes = tables::parse(&bytes).is_ok_and(|v| v.get("codes").is_some());
        let (table, kind) = match codes {
            true => ("codes", RecordKind::Codes),
            false => ("markings", RecordKind::Marking),
        };
        let rows = match tables::rows(table, &bytes) {
            Ok(rows) => rows,
            Err(why) => return self.lose(source, why, BOTH, None),
        };
        for row in rows {
            let Some(mut own) = self.row(source, table, 1, kind, &row) else {
                continue;
            };
            if own.faults.is_empty() && kind == RecordKind::Marking {
                (own.faults).extend(Fault::all("marking.invalid", marking_faults(&row.value)));
                let content = &row.value["content"];
                let tables = (content["pieces"].as_array().into_iter().flatten())
                    .chain([content])
                    .map(|piece| (piece.get("table"), RecordKind::Codes));
                let pins = [
                    (content.get("font"), RecordKind::Font),
                    (row.value.pointer("/style/material"), RecordKind::Material),
                ];
                for (pin, kind) in pins.into_iter().chain(tables) {
                    let Some(pin) = pin.filter(|p| p.is_object()) else {
                        continue;
                    };
                    let target = pin["id"].as_str().and_then(|id| id.parse().ok());
                    own.links.extend(target.map(|target| Link {
                        target,
                        kind,
                        revision: pin["revision"].as_str().map(str::to_owned),
                    }));
                }
            }
            if let Some(name) = row.value["name"].as_str().or(row.value["role"].as_str()) {
                own.name = name.to_owned();
            }
            self.mentions(root, &row.value, &mut own);
            self.add(own);
        }
    }

    /// A row as a record of its own: a table with nothing but it.
    fn row(
        &mut self,
        source: &str,
        table: &str,
        format: i64,
        kind: RecordKind,
        row: &tables::Row,
    ) -> Option<Candidate> {
        let Some(id) = row.value["id"].as_str().and_then(|id| id.parse().ok()) else {
            let why = "a row has no UUID, so nobody can tell what it is".to_owned();
            let kinds: &'static [RecordKind] = match kind {
                RecordKind::Marking => &[RecordKind::Marking],
                RecordKind::Codes => &[RecordKind::Codes],
                _ => &[RecordKind::Evidence],
            };
            self.lose(source, why, kinds, None);
            return None;
        };
        let bytes = tables::table(table, format, std::slice::from_ref(&row.value));
        let mut own = Candidate::new(id, kind, source, bytes);
        own.faults = row.faults.iter().map(|f| Fault::schema(f)).collect();
        Some(own)
    }

    /// A file that holds one Material or font.
    fn single(&mut self, root: &Path, source: &str, kind: RecordKind, named: &str) {
        let (table, kinds): (_, &'static [RecordKind]) = match kind {
            RecordKind::Font => ("font", &[RecordKind::Font]),
            _ => ("material", &[RecordKind::Material]),
        };
        let bytes = match files::read(root, source) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return self.lose(source, "is missing".into(), kinds, None),
            Err(why) => return self.lose(source, why, kinds, None),
        };
        let value = match tables::object(table, &bytes) {
            Ok(value) => value,
            Err(why) => return self.lose(source, why, kinds, None),
        };
        let id = value["id"].as_str().unwrap_or_default();
        let Ok(id) = id.parse() else {
            return;
        };
        let mut own = Candidate::new(id, kind, source, tables::single(table, &value));
        own.name = value["name"].as_str().unwrap_or_default().to_owned();
        if named.trim_end_matches(".json") != id.to_string() {
            let why = format!("it is {id}, which its file isn't named for");
            own.faults.push(Fault::new("identity.file_name", why));
        }
        self.mentions(root, &value, &mut own);
        if kind == RecordKind::Material {
            let unknown = value["kind"].as_str().and_then(reda_package::kind::unknown);
            own.faults
                .extend(unknown.map(|why| Fault::new("material.kind", why).at("/kind")));
        }
        if kind == RecordKind::Font {
            let digest = value["resource"].as_str().unwrap_or_default();
            if let Some(file) = self.only(Uuid::NIL.named(digest), RecordKind::Resource) {
                let bytes = &file.files[0].1;
                if value["bytes"].as_u64() != Some(bytes.len() as u64) {
                    let why = format!("its file doesn't have {} bytes", value["bytes"]);
                    own.faults.push(Fault::new("font.bytes", why).at("/bytes"));
                }
                let unusable = part_print::font(&value, bytes).err();
                own.faults.extend(Fault::all("font.unusable", unusable));
            }
        }
        self.add(own);
    }

    /// The documents a shape or a family was drawn from, or what several use at the
    /// Library's root.
    fn evidence(&mut self, root: &Path, source: &str) {
        const KIND: &[RecordKind] = &[RecordKind::Evidence];
        let bytes = match files::read(root, source) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return,
            Err(why) => return self.lose(source, why, KIND, None),
        };
        let format = tables::parse(&bytes)
            .ok()
            .and_then(|v| v["format"].as_i64());
        let rows = match tables::rows("evidence", &bytes) {
            Ok(rows) => rows,
            Err(why) => return self.lose(source, why, KIND, None),
        };
        for row in rows {
            let format = format.unwrap_or(2);
            let Some(mut own) = self.row(source, "evidence", format, KIND[0], &row) else {
                continue;
            };
            if let Some(title) = row.value["title"].as_str() {
                own.name = title.to_owned();
            }
            for value in row.value["values"].as_array().into_iter().flatten() {
                if let Some(name) = value["name"].as_str() {
                    let key = (own.id, name.to_owned());
                    if self
                        .values
                        .insert(key, value.clone())
                        .is_some_and(|old| old != *value)
                    {
                        let why = format!("it gives {name:?} two values");
                        own.faults
                            .push(Fault::new("evidence.ambiguous", why).at("/values"));
                    }
                }
            }
            let scales = Fault::all("evidence.scale", scale_faults(&row.value));
            own.faults.extend(scales.map(|f| f.at("/values")));
            // The same document may be listed beside every shape that was read from it.
            let same = self.only(own.id, KIND[0]);
            if same.is_none_or(|same| same.files != own.files) {
                self.add(own);
            }
        }
    }

    /// The history of corrected properties. Nothing depends on it, so a fault in it is
    /// only said.
    fn corrections(&mut self, root: &Path) {
        const FILE: &str = "corrections.json";
        let rows = match files::read(root, FILE) {
            Ok(None) => return,
            Ok(Some(bytes)) => tables::rows("corrections", &bytes),
            Err(why) => Err(why),
        };
        let rows = match rows {
            Ok(rows) => rows,
            Err(why) => return self.note(FILE, why),
        };
        let mut next: BTreeMap<String, u64> = BTreeMap::new();
        for row in rows {
            let part = row.value["target"].as_str().unwrap_or_default().to_owned();
            if let Some(fault) = row.faults.first() {
                self.note(FILE, format!("the correction of {part}: {fault}"));
                continue;
            }
            let index = next.entry(part.clone()).or_default();
            if row.value["index"].as_u64() != Some(*index) {
                let why = format!("the corrections of {part} don't count up from 0 in order");
                self.note(FILE, why);
                continue;
            }
            *index += 1;
        }
    }

    /// The shape in `folder`: its source manifest there, and its package beside it when
    /// it was made by hand, or below [`GENERATED`] when a script made it.
    fn shape(&self, root: &Path, id: Uuid, folder: &str, proofs: &Proofs) -> ReadShape {
        let source = format!("{folder}/source.json");
        let mut read = ReadShape {
            own: Candidate::new(id, RecordKind::Shape, &source, Vec::new()),
            proved: None,
            notes: Vec::new(),
        };
        match self.package(root, folder, &mut read, proofs) {
            Err(why) => read.own.faults.push(Fault::new("geometry.package", why)),
            Ok(proved) => read.proved = Some(proved),
        }
        read
    }

    fn add_shape(&mut self, read: ReadShape) {
        let mut own = read.own;
        self.notes.extend(read.notes);
        if let Some(proved) = read.proved {
            let package = &proved.package;
            own.files = shape_files(&package.files);
            let folder = own.source.trim_end_matches("/source.json");
            for (variant, bytes) in &package.files.variants {
                let Ok(variant) = variant.parse() else {
                    continue;
                };
                let kind = RecordKind::Appearance;
                let mut finish = Candidate::new(variant, kind, folder, bytes.clone());
                finish.name = format!("finish {variant}");
                finish.links.push(Link {
                    target: own.id,
                    kind: RecordKind::Shape,
                    revision: Some(package.revision.clone()),
                });
                self.add(finish);
            }
            self.shapes.insert(own.id, Arc::new(proved));
        }
        self.add(own);
    }

    fn package(
        &self,
        root: &Path,
        folder: &str,
        read: &mut ReadShape,
        proofs: &Proofs,
    ) -> Result<Proved, String> {
        let own = &mut read.own;
        let id = own.id;
        let bytes = files::read(root, &own.source)?.ok_or("its source.json is missing")?;
        let shape = tables::object("shape", &bytes).map_err(|e| format!("source.json {e}"))?;
        if tables::single("shape", &shape) != bytes {
            return Err(
                "source.json isn't one compact line with sorted keys and a final LF".into(),
            );
        }
        if shape["id"].as_str() != Some(&id.to_string()) {
            return Err(format!(
                "source.json is for {}, not for this folder's shape",
                shape["id"]
            ));
        }
        let dimensions = shape["dimensions"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let derived = sizes::derived_faults(dimensions);
        own.faults
            .extend(Fault::all("evidence.derived", derived).map(|f| f.at("/dimensions")));
        for (i, dimension) in dimensions.iter().enumerate() {
            if dimension.get("value").is_some() {
                let wrong = self.dimension(dimension, None).err();
                own.faults
                    .extend(wrong.map(|f| f.at(format!("/dimensions/{i}"))));
            }
            for said in ["value", "source"] {
                let document = dimension[said]["evidence"].as_str();
                let document = document.and_then(|id| id.parse().ok());
                (document.into_iter()).for_each(|id| own.link(RecordKind::Evidence, id));
            }
        }
        let made = format!("{GENERATED}/{id}");
        let direct = shape["construction"]["mode"] == "direct";
        let there = |folder: &str| {
            files::below(root, &format!("{folder}/package.json")).map(|path| path.is_file())
        };
        let at = match (direct, there(folder)?, there(&made)?) {
            (_, true, true) => {
                return Err(format!(
                    "there are two packages for it, in {folder} and in {made}; keep one"
                ));
            }
            (true, true, false) => folder.to_owned(),
            (false, false, true) => made,
            (true, false, _) => return Err(format!("its package isn't in {folder}")),
            (false, true, false) => {
                return Err("source.json says a script makes it, so its package \
                            can't be beside it"
                    .into());
            }
            (false, false, false) => {
                return Err(format!("its package isn't in {made}; run its script first"));
            }
        };
        // A link among its files would bring in something from elsewhere.
        for file in files::tree(root, &at)? {
            files::below(root, &format!("{at}/{file}"))?;
        }
        let (read_files, mut issues) = PackageFiles::from_dir(&files::below(root, &at)?);
        if proofs.is_stopped() {
            return Err("the check was stopped".into());
        }
        let (proved, found) = proofs.read(read_files);
        issues.extend(found);
        let refused: Vec<_> = issues.iter().filter(|i| i.refuses()).collect();
        if let Some(first) = refused.first() {
            let more = match refused.len() {
                1 => String::new(),
                n => format!(" (and {} more; run model.package.check)", n - 1),
            };
            return Err(format!(
                "its package is refused: {} {}{more}",
                first.file, first.message
            ));
        }
        let proved = proved.ok_or("its package can't be read")?;
        let package = &proved.package;
        if package.manifest.id != id {
            return Err(format!(
                "its package is of the shape {}",
                package.manifest.id
            ));
        }
        if package.manifest.inputs != sha256_hex(&bytes) {
            return Err("its package was made from another source.json; make it again".into());
        }
        let (warnings, open): (Vec<_>, Vec<_>) =
            (issues.iter()).partition(|i| i.kind == IssueKind::Warning);
        let unproven = open.first().map(|first| {
            let count = open.len();
            format!(
                "{count} things REDA couldn't prove, the first: {}",
                first.message
            )
        });
        let notes = unproven
            .into_iter()
            .chain(warnings.iter().map(|w| w.message.clone()));
        read.notes.extend(notes.map(|message| Problem {
            path: at.clone(),
            id: Some(id),
            message,
        }));
        let misplaced = match proved.whole {
            true => part_print::misplaced(package, &proved.faces),
            false => Default::default(),
        };
        own.faults.extend(Fault::all("marking.layout", misplaced));
        for why in proofs::unprintable(&proved) {
            read.notes.push(Problem {
                path: at.clone(),
                id: Some(id),
                message: format!("some of its print can't be drawn or checked yet: {why}"),
            });
        }
        Ok(proved)
    }

    /// Checks a dimension against its document, and the largest size it allows against
    /// what `package` records.
    pub fn dimension(&self, dimension: &Value, package: Option<&Package>) -> Result<(), Fault> {
        let name = dimension["name"].as_str().unwrap_or_default();
        if dimension.get("from").is_some() {
            return Ok(()); // [`sizes::derived_faults`] works it out.
        }
        let value = &dimension["value"];
        let document: Option<Uuid> = value["evidence"].as_str().and_then(|id| id.parse().ok());
        let (Some(document), Some(called)) = (document, value["name"].as_str()) else {
            let why = format!("the dimension {name} doesn't say where it was read");
            return Err(Fault::new("evidence.source_missing", why));
        };
        let Some(recorded) = self.values.get(&(document, called.to_owned())) else {
            // A document of another Library is checked there.
            let here =
                self.candidates.contains_key(&document) || self.documents.contains(&document);
            return match here {
                true => Err(Fault::new(
                    "evidence.value_missing",
                    format!("{called:?}, for the dimension {name}, isn't in its document"),
                )),
                false => Ok(()),
            };
        };
        let size = sizes::chosen(recorded).map_err(|why| Fault::new("evidence.size", why))?;
        let Some(size) = size else {
            return Ok(());
        };
        if dimension["nm"].as_i64() != Some(size.nm)
            || dimension.get("basis").is_some_and(|b| *b != size.basis)
        {
            let why = format!(
                "the dimension {name} is {} nm, but its document gives {} nm ({})",
                dimension["nm"], size.nm, size.basis
            );
            let there = dimension["nm"].clone();
            return Err(Fault::new("evidence.mismatch", why).values(size.nm, there));
        }
        if size.largest <= size.nm {
            return Ok(());
        }
        for state in package.into_iter().flat_map(|p| p.configurations.values()) {
            let maximum = state.maximum.unwrap_or_default();
            let said = match name {
                "length" => maximum.length,
                "width" => maximum.width,
                "height" => maximum.height,
                _ => return Ok(()),
            };
            if said != Some(size.largest) {
                let why = format!(
                    "its {name} may be {} nm, which the shape's `maximum` doesn't say",
                    size.largest
                );
                return Err(Fault::new("geometry.maximum", why));
            }
        }
        Ok(())
    }

    /// A family and its rows. The rows are resolved once everything they name is read.
    fn family(&mut self, root: &Path, name: &str) {
        const KINDS: &[RecordKind] = &[RecordKind::Family, RecordKind::FamilyPart];
        let folder = format!("families/{name}");
        let id: Option<Uuid> = name.parse().ok();
        let mut read = |file: &str| {
            let path = format!("{folder}/{file}");
            let bytes = files::read(root, &path).and_then(|b| b.ok_or("is missing".into()));
            bytes.map_err(|why| self.lose(&path, why, KINDS, id)).ok()
        };
        let (Some(family), Some(parts)) = (read("family.json"), read("parts.json")) else {
            return;
        };
        let value = match tables::object("family", &family) {
            Ok(value) => value,
            Err(why) => return self.lose(&format!("{folder}/family.json"), why, KINDS, id),
        };
        if id.is_none_or(|id| value["id"].as_str() != Some(&id.to_string())) {
            let why = format!(
                "is for the family {}, which its folder isn't named for",
                value["id"]
            );
            return self.lose(&format!("{folder}/family.json"), why, KINDS, id);
        }
        let id = id.unwrap_or_default();
        let rows = match tables::rows("parts", &parts) {
            Ok(rows) => rows,
            Err(why) => return self.lose(&format!("{folder}/parts.json"), why, KINDS, Some(id)),
        };
        let source = format!("{folder}/family.json");
        let bytes = tables::single("family", &value);
        let mut own = Candidate::new(id, RecordKind::Family, &source, bytes);
        own.name = value["name"].as_str().unwrap_or_default().to_owned();
        for said in ["sources", "sizes", "pinouts"] {
            self.mentions(root, &value[said], &mut own);
        }
        let mut sizes = BTreeSet::new();
        for size in value["sizes"].as_array().into_iter().flatten() {
            let size = size["name"].as_str().unwrap_or_default();
            if !sizes.insert(size) {
                let why = format!("it has two sizes called {size:?}");
                own.faults
                    .push(Fault::new("identity.duplicate", why).at("/sizes"));
            }
        }
        let mut pinouts = BTreeSet::new();
        for pinout in value["pinouts"].as_array().into_iter().flatten() {
            let name = pinout["name"].as_str().unwrap_or_default();
            if !pinouts.insert(name) {
                let why = format!("it has two pinouts called {name:?}");
                own.faults
                    .push(Fault::new("identity.duplicate", why).at("/pinouts"));
            }
        }
        self.add(own);
        self.families.push(Family {
            id,
            folder,
            value,
            rows,
        });
    }
}

/// The files of a shape's record: its seven Documents and its resources.
fn shape_files(files: &PackageFiles) -> Vec<(String, Vec<u8>)> {
    let documents = (files.documents.iter()).map(|(d, b)| (d.file_name().to_owned(), b.clone()));
    let resources = (files.resources.iter()).map(|(d, b)| (format!("resources/{d}"), b.clone()));
    let mut out: Vec<_> = documents.chain(resources).collect();
    // The main one first.
    out.sort_by_key(|(name, _)| (name != RecordKind::Shape.file(), name.clone()));
    out
}

/// The rules between a marking row's fields that its schema states with conditions.
fn marking_faults(row: &Value) -> Option<String> {
    let has = |key: &str| row.get(key).is_some();
    let anchored = has("anchor") && has("states");
    if has("role") == (has("anchor") || has("states")) || (!has("role") && !anchored) {
        return Some("it needs a `role`, or an `anchor` with its `states`, and not both".into());
    }
    let content = &row["content"];
    let mut pieces = match content["kind"].as_str() {
        Some("formatter") => std::slice::from_ref(content).iter(),
        _ => (content["pieces"].as_array().map_or(&[][..], Vec::as_slice)).iter(),
    };
    if pieces.any(|p| (p["formatter"] == "lookup") != p.get("table").is_some()) {
        return Some("`lookup` needs a `table`, and no other formatter takes one".into());
    }
    None
}

/// The rules for a size read off a drawing: what set its scale is a size the same document
/// prints.
fn scale_faults(document: &Value) -> Vec<String> {
    let values = document["values"].as_array().map_or(&[][..], Vec::as_slice);
    let printed = |name: &Value| {
        let mut named = values.iter().filter(|v| v["name"] == *name);
        named.any(|v| v.get("scaled").is_none())
    };
    (values.iter())
        .filter(|v| match (v.get("scaled"), v.get("scale")) {
            (None, None) => false,
            (Some(_), Some(scale)) => !printed(scale),
            _ => true,
        })
        .map(|v| {
            format!(
                "{} needs both `scaled` and `scale`, the name of a size printed in the same \
                 document that set the scale",
                v["name"]
            )
        })
        .collect()
}
