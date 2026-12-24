//! Checking a draft. The records it
//! proposes, and those of its Library that need one it changes, are laid out as a small
//! Library and go through the checks `library.resolve` makes, over the accepted state of the
//! real one. Nothing else of the Library is read.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use reda_command::CommandError;
use reda_library::{Elements, LibraryIndex, LibraryRoot, OrderCode, Origin, scan};
use reda_model::{
    Footprint, LibraryElement, LibraryInfo, LibrarySeverities, ModelInfo, ModelUse, Part, Severity,
    Symbol, Uuid, Violation,
};
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::definition::{Definition, Table, name_of};
use super::family;
use super::folder::{self, Laid, Shelf, Want, family_of};
use super::store::Draft;
use crate::library::DiskLibraryFiles;
use crate::resolve::Tools;
use crate::resolve::fault::{Fault, step};
use crate::resolve::files;
use crate::resolve::scoped::{self, Answer, Ask, Depth, Judged, Memory, documents_in};
use crate::resolve::{Did, Pin, RanHow, RecordKind, Snapshot};

/// What a check found before, in the draft's folder.
const MEMORY: &str = "checks.json";
/// The order codes of a Library's accepted Parts, below its folder. It can be deleted.
const CODES: &str = ".reda/authoring/codes.tsv";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Schemas, links and properties.
    Quick,
    /// Exact geometry, contacts on every alternate Footprint, mappings and print too.
    #[default]
    Full,
    /// Full, and what a release needs besides.
    Release,
}

/// Where a draft is checked: its Library, and where pinned Libraries are looked for.
#[derive(Clone, Debug, Default)]
pub struct Bench {
    pub library: Option<(PathBuf, LibraryInfo)>,
    pub registered: Vec<PathBuf>,
    pub severities: LibrarySeverities,
    pub tools: Tools,
}

/// Which part of a Part a diagnostic is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Geometry,
    Contacts,
    Mapping,
    Materials,
    Markings,
    Evidence,
    Properties,
    Dependencies,
    Identity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Weight {
    /// It can't be accepted like this.
    Error,
    /// It can, once somebody has acknowledged it.
    Warning,
}

/// A property of a record.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
pub struct Pointer {
    pub record: Uuid,
    /// A JSON Pointer into the record as the definition has it.
    pub path: String,
}

/// Something wrong with a draft, or worth knowing before it is accepted.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Diagnostic {
    /// The same for the same thing said about the same record.
    pub id: String,
    /// Its kind, which never changes, such as `contact.pads`.
    pub code: String,
    pub severity: Weight,
    pub group: Group,
    pub message: String,
    /// The records it is about.
    pub affected: Vec<Uuid>,
    /// Where to correct it.
    pub pointers: Vec<Pointer>,
    pub expected: Option<Value>,
    pub actual: Option<Value>,
    /// The file it is or would be in, below the Library's folder.
    pub file: Option<String>,
    /// The record whose own fault this one comes from.
    pub cause: Option<Uuid>,
    pub remedy: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Made {
    Performed,
    /// An earlier check of the very same content counts.
    Reused,
    /// Left out on purpose. It says nothing about the record.
    Skipped,
    /// It couldn't be made, because something it needs is missing or wrong.
    Blocked,
}

/// One check of one record.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
pub struct CheckRun {
    pub record: Uuid,
    pub check: String,
    /// The alternate Footprint it was made on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternate: Option<Uuid>,
    pub status: Made,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Which checks were made.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct Coverage {
    pub performed: usize,
    pub reused: usize,
    pub skipped: usize,
    pub blocked: usize,
    pub checks: Vec<CheckRun>,
    /// The Parts whose earlier results couldn't be used again, and why.
    pub invalidated: Vec<Invalidated>,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Invalidated {
    pub record: Uuid,
    pub reason: String,
}

/// A Part a draft changes, whether or not the draft names it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Affected {
    pub id: Uuid,
    pub name: String,
    /// Whether the draft has the Part itself, or only something it needs.
    pub in_draft: bool,
    /// The revision its Library has accepted.
    pub accepted: Option<String>,
    /// The revision it would have, when it is sound.
    pub proposed: Option<String>,
}

/// What a level asks for that wasn't checked.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Missing {
    pub what: String,
    pub remedy: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Report {
    pub draft: Uuid,
    pub revision: String,
    pub level: Level,
    pub incremental: bool,
    /// The records that were looked at.
    pub scope: Vec<Uuid>,
    pub affected: Vec<Affected>,
    /// Errors first, then by group.
    pub diagnostics: Vec<Diagnostic>,
    pub coverage: Coverage,
    pub incomplete: Vec<Missing>,
    /// Whether nothing found here keeps it from being accepted.
    pub eligible: bool,
}

/// A check, with what accepting the draft needs of it.
pub struct Checked {
    pub report: Report,
    pub answer: Answer,
    /// The records as the Library's files have them now.
    pub shelf: Shelf,
}

fn internal(what: &str, why: impl std::fmt::Display) -> CommandError {
    CommandError::internal(format!("{what}: {why}"))
}

/// How a draft is checked.
#[derive(Clone, Copy, Debug)]
pub struct Asked {
    pub level: Level,
    /// Use what an earlier check found where nothing it is about has changed.
    pub incremental: bool,
    /// Prove each Model again, also one whose proof is known.
    pub again: bool,
}

/// Checks `definition`, which `draft` has or would have.
pub fn check(
    draft: &Draft,
    definition: &Definition,
    bench: &Bench,
    asked: Asked,
) -> Result<Checked, CommandError> {
    let library = bench.library.as_ref().map(|(root, _)| root.as_path());
    if let Some(root) = library {
        crate::resolve::put_right(root).map_err(CommandError::rejected)?;
    }
    let cancelled = || bench.tools.signals.cancel.is_cancelled();
    let unreadable = |why: String| {
        if cancelled() {
            return CommandError::cancelled();
        }
        CommandError::rejected(format!(
            "the Library can't be checked against: {why}. Correct the file, or run \
             library.resolve"
        ))
    };
    let base = library.map(Snapshot::index).transpose();
    let base = base.map_err(unreadable)?.flatten();
    let shelf = shelf(library, base.as_ref(), definition).map_err(unreadable)?;
    let mut shelf = shelf;
    let changed: BTreeSet<Uuid> = (definition.iter())
        .filter(|(_, id, value)| shelf.records.get(id).is_none_or(|f| f.value != **value))
        .map(|(_, id, _)| id)
        .collect();
    let mut touched = changed.clone();
    let mut around = BTreeSet::new();
    if let (Some(root), Some(base)) = (library, &base) {
        touched = reached(base, &changed);
        let wants = users(base, &touched, definition);
        let more = folder::read(root, &with_families(wants)).map_err(unreadable)?;
        around.extend((more.records.keys()).filter(|id| definition.get(**id).is_none()));
        shelf.records.extend(more.records);
        shelf.content.extend(more.content);
        for (file, resource) in more.resources {
            shelf.resources.entry(file).or_insert(resource);
        }
    }

    let stage = Stage::new(draft)?;
    let mut laid: Vec<Laid<'_>> = (definition.iter())
        .map(|(table, id, value)| Laid {
            table,
            id,
            value,
            found: shelf.records.get(&id),
        })
        .collect();
    let families: BTreeSet<Uuid> = (definition.parts().map(|(_, value)| value))
        .chain(around.iter().map(|id| &shelf.records[id].value))
        .filter_map(family_of)
        .collect();
    for (id, found) in &shelf.records {
        // A family isn't the draft's business when only a row of it is, but the row needs it.
        let wanted = around.contains(id) || families.contains(id);
        if wanted && definition.get(*id).is_none() {
            laid.push(Laid {
                table: found.table,
                id: *id,
                value: &found.value,
                found: Some(found),
            });
        }
    }
    let mut resources = shelf.resources.clone();
    resources.extend(definition.resources.clone());
    let content = |digest: &str| {
        let have = shelf.content.get(digest).cloned();
        have.or_else(|| draft.content(digest))
    };
    let files = folder::lay_out(library, &laid, &resources, &content);
    stage.write(&files.map_err(CommandError::rejected)?)?;
    let mut documents = BTreeSet::new();
    for one in &laid {
        documents_in(one.value, &mut documents);
    }

    let quick = asked.level == Level::Quick;
    let codes = match (library, &base) {
        (Some(root), Some(base)) if !quick => codes(root, base),
        _ => BTreeMap::new(),
    };
    let proofs = library.unwrap_or(&draft.folder);
    let memory = asked.incremental.then(|| remembered(draft));
    let had_base = base.is_some();
    let answer = scoped::check(Ask {
        library: (bench.library.as_ref()).map(|(root, info)| (root.as_path(), info.uuid)),
        base,
        stage: &stage.folder,
        documents: &documents,
        registered: &bench.registered,
        proofs,
        tools: &bench.tools,
        depth: if quick { Depth::Quick } else { Depth::Full },
        again: asked.again,
        memory: memory.as_ref(),
        taken: &|maker, mpn| codes.get(&OrderCode::new(maker, mpn)).copied(),
    })
    .map_err(unreadable)?;
    if !quick {
        // Only saves time; the next check does without it.
        let text = serde_json::to_vec(&answer.memory).unwrap_or_default();
        let _ = crate::fs::write_atomic(&draft.folder.join(MEMORY), &text);
    }

    let mut diagnostics = said(definition, &shelf, &answer);
    if library.is_some() && !had_base {
        diagnostics.push(unresolved());
    }
    let history = library.map(folder::corrections).transpose();
    let history = history.unwrap_or_default().unwrap_or_default();
    diagnostics.extend(corrected(definition, &shelf, &history));
    diagnostics.extend(element_checks(&stage.folder, definition, bench));
    if cancelled() {
        return Err(CommandError::cancelled());
    }
    diagnostics.sort_by(|a, b| (a.severity, a.group, &a.id).cmp(&(b.severity, b.group, &b.id)));
    diagnostics.dedup_by(|a, b| a.id == b.id);
    let coverage = coverage(&answer, quick);
    let incomplete = incomplete(asked.level);
    let sound = diagnostics.iter().all(|d| d.severity != Weight::Error);
    let report = Report {
        draft: draft.head.id,
        revision: definition.revision(),
        level: asked.level,
        incremental: asked.incremental,
        scope: answer.judged.iter().map(|j| j.id).collect(),
        affected: affected(definition, &answer, &touched),
        diagnostics,
        eligible: sound && !quick && coverage.blocked == 0 && incomplete.is_empty(),
        coverage,
        incomplete,
    };
    Ok(Checked {
        report,
        answer,
        shelf,
    })
}

/// The records of `definition`, and the families of its rows, as the Library has them.
fn shelf(
    library: Option<&Path>,
    base: Option<&Snapshot>,
    definition: &Definition,
) -> Result<Shelf, String> {
    let Some(root) = library else {
        return Ok(Shelf::default());
    };
    let wants = (definition.iter())
        .map(|(table, id, value)| {
            let mut want = Want::of(table, id, value);
            // A row that moves to another family is still in the one it was accepted in.
            if let (Some(_), Some(base)) = (want.family, base) {
                want.family = accepted_family(base, id).or(want.family);
            }
            want
        })
        .collect();
    folder::read(root, &with_families(wants))
}

/// The family an accepted row was in.
fn accepted_family(base: &Snapshot, id: Uuid) -> Option<Uuid> {
    let entry = base
        .revisions(id)
        .find(|e| e.kind == RecordKind::FamilyPart)?;
    (entry.dependencies.iter())
        .find(|pin| {
            (base.entries.get(*pin)).is_some_and(|needed| needed.kind == RecordKind::Family)
        })
        .map(|pin| pin.id)
}

fn with_families(mut wants: BTreeSet<Want>) -> BTreeSet<Want> {
    let families: Vec<Uuid> = wants.iter().filter_map(|w| w.family).collect();
    wants.extend(families.into_iter().map(|id| Want {
        table: Table::Families,
        id,
        family: None,
    }));
    wants
}

/// `changed`, and every accepted record that needs one of them, through others too.
fn reached(base: &Snapshot, changed: &BTreeSet<Uuid>) -> BTreeSet<Uuid> {
    let mut by: BTreeMap<Uuid, Vec<&Pin>> = BTreeMap::new();
    for entry in base.entries.values() {
        for pin in &entry.dependencies {
            by.entry(pin.id).or_default().push(&entry.pin);
        }
    }
    let mut seen: BTreeSet<Uuid> = changed.clone();
    let mut open: Vec<Uuid> = changed.iter().copied().collect();
    while let Some(id) = open.pop() {
        for pin in by.get(&id).into_iter().flatten() {
            if seen.insert(pin.id) {
                open.push(pin.id);
            }
        }
    }
    seen
}

/// The accepted records among `touched` that aren't in `definition`.
fn users(base: &Snapshot, touched: &BTreeSet<Uuid>, definition: &Definition) -> BTreeSet<Want> {
    let others = touched.iter().filter(|id| definition.get(**id).is_none());
    (others.flat_map(|id| base.revisions(*id)))
        .filter_map(|entry| {
            Some(Want {
                table: Table::of(entry.kind)?,
                id: entry.pin.id,
                family: accepted_family(base, entry.pin.id),
            })
        })
        .collect()
}

/// The records of the accepted state that `ids` lead to, `ids` among them: what a draft of
/// them starts with.
pub fn closure(base: &Snapshot, ids: &BTreeSet<Uuid>) -> (BTreeSet<Want>, BTreeSet<Pin>) {
    let mut wants = BTreeSet::new();
    let mut seen: BTreeSet<Pin> = BTreeSet::new();
    let mut open: Vec<Pin> = (ids.iter())
        .flat_map(|id| base.revisions(*id).map(|e| e.pin.clone()))
        .collect();
    while let Some(pin) = open.pop() {
        let Some(entry) = base.entries.get(&pin) else {
            continue;
        };
        if !seen.insert(pin.clone()) {
            continue;
        }
        open.extend(entry.dependencies.iter().cloned());
        if let Some(table) = Table::of(entry.kind) {
            wants.insert(Want {
                table,
                id: pin.id,
                family: accepted_family(base, pin.id),
            });
        }
    }
    (wants, seen)
}

/// The folder a draft is laid out in to look at.
const LOOK: &str = "look";

/// Lays `definition` out as an editable Library of its own in the draft's folder, for
/// whatever shows a Library's files, and returns that folder.
pub fn lay_out(
    draft: &Draft,
    definition: &Definition,
    bench: &Bench,
) -> Result<PathBuf, CommandError> {
    let library = bench.library.as_ref().map(|(root, _)| root.as_path());
    let unreadable = |why: String| CommandError::rejected(why);
    let base = library.map(Snapshot::index).transpose();
    let base = base.map_err(unreadable)?.flatten();
    let shelf = shelf(library, base.as_ref(), definition).map_err(unreadable)?;
    let own = definition.iter().map(|(table, id, value)| Laid {
        table,
        id,
        value,
        found: shelf.records.get(&id),
    });
    let mut laid: Vec<Laid<'_>> = own.collect();
    let families: BTreeSet<Uuid> = (definition.parts())
        .filter_map(|(_, value)| family_of(value))
        .filter(|id| definition.get(*id).is_none())
        .collect();
    laid.extend(families.iter().filter_map(|id| {
        let found = shelf.records.get(id)?;
        Some(Laid {
            table: found.table,
            id: *id,
            value: &found.value,
            found: Some(found),
        })
    }));
    let mut resources = shelf.resources.clone();
    resources.extend(definition.resources.clone());
    let content = |digest: &str| {
        let have = shelf.content.get(digest).cloned();
        have.or_else(|| draft.content(digest))
    };
    let files = folder::lay_out(library, &laid, &resources, &content);
    let mut files = files.map_err(CommandError::rejected)?;
    let info = match &bench.library {
        Some((_, info)) => info.clone(),
        None => LibraryInfo {
            uuid: draft.head.id,
            name: "Draft".into(),
            description: String::new(),
        },
    };
    let header = crate::format::library::write_library_info(&info);
    let header = header.map_err(|e| internal("the header", e))?;
    files.insert(format!("Draft.{}", reda_library::LIBRARY_EXTENSION), header);
    let folder = draft.folder.join(LOOK);
    if folder.exists() {
        std::fs::remove_dir_all(&folder).map_err(|e| internal("clearing the last one", e))?;
    }
    write_files(&folder, &files)?;
    Ok(folder)
}

fn write_files(folder: &Path, files: &BTreeMap<String, Vec<u8>>) -> Result<(), CommandError> {
    for (file, bytes) in files {
        let path = crate::resolve::files::below(folder, file).map_err(CommandError::rejected)?;
        let done = path.parent().map_or(Ok(()), std::fs::create_dir_all);
        (done.and_then(|()| std::fs::write(&path, bytes)))
            .map_err(|e| internal(&path.display().to_string(), e))?;
    }
    Ok(())
}

/// A folder the records are laid out in for one check. It goes with it.
struct Stage {
    folder: PathBuf,
}

impl Stage {
    fn new(draft: &Draft) -> Result<Stage, CommandError> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("stage-{}-{n}", crate::fs::process_id());
        let folder = draft.folder.join(name);
        if folder.exists() {
            std::fs::remove_dir_all(&folder).map_err(|e| internal("clearing the stage", e))?;
        }
        std::fs::create_dir_all(&folder).map_err(|e| internal("making the stage", e))?;
        Ok(Stage { folder })
    }

    fn write(&self, files: &BTreeMap<String, Vec<u8>>) -> Result<(), CommandError> {
        write_files(&self.folder, files)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn remembered(draft: &Draft) -> Memory {
    let bytes = std::fs::read(draft.folder.join(MEMORY)).unwrap_or_default();
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// What a Library has accepted, to look up a Part's order code or a document in.
#[derive(Default)]
pub struct OrderCodes {
    codes: BTreeMap<OrderCode, Uuid>,
    documents: BTreeSet<Uuid>,
}

impl OrderCodes {
    /// Those of the Library at `library`; none when it was never resolved.
    pub fn of(library: Option<&Path>) -> OrderCodes {
        let base = library.and_then(|root| Snapshot::index(root).ok().flatten());
        let (Some(root), Some(base)) = (library, base) else {
            return OrderCodes::default();
        };
        let documents = (base.entries.values()).filter(|e| e.kind == RecordKind::Evidence);
        OrderCodes {
            documents: documents.map(|e| e.pin.id).collect(),
            codes: codes(root, &base),
        }
    }

    /// The Part with this Manufacturer and MPN.
    pub fn part(&self, maker: &str, mpn: &str) -> Option<Uuid> {
        self.codes.get(&OrderCode::new(maker, mpn)).copied()
    }

    pub fn has_document(&self, id: Uuid) -> bool {
        self.documents.contains(&id)
    }
}

/// Who has each order code among the accepted Parts. They are kept in a file, so that only
/// the Parts accepted since are read.
fn codes(root: &Path, base: &Snapshot) -> BTreeMap<OrderCode, Uuid> {
    let path = files::below(root, CODES).ok();
    let text = path
        .as_ref()
        .and_then(|path| std::fs::read_to_string(path).ok());
    let text = text.unwrap_or_default();
    let mut known: BTreeMap<(&str, &str), (&str, &str)> = BTreeMap::new();
    for line in text.lines() {
        if let [id, revision, maker, mpn] = line.split('\t').collect::<Vec<_>>()[..] {
            known.insert((id, revision), (maker, mpn));
        }
    }
    let mut out = BTreeMap::new();
    let mut lines = String::new();
    let mut new = false;
    let mut count = 0;
    for entry in base.entries.values() {
        if !matches!(entry.kind, RecordKind::Part | RecordKind::FamilyPart) {
            continue;
        }
        let id = entry.pin.id.to_string();
        let (maker, mpn) = match known.get(&(id.as_str(), &*entry.pin.revision)) {
            Some((maker, mpn)) => ((*maker).to_owned(), (*mpn).to_owned()),
            None => {
                new = true;
                code_of(base, entry)
            }
        };
        count += 1;
        lines += &format!("{id}\t{}\t{maker}\t{mpn}\n", entry.pin.revision);
        let code = OrderCode::new(&maker, &mpn);
        if code.is_whole() {
            out.insert(code, entry.pin.id);
        }
    }
    if let Some(path) = path
        && (new || count != known.len())
    {
        // Only saves time; the next check reads them again.
        let _ = path.parent().map_or(Ok(()), std::fs::create_dir_all);
        let _ = crate::fs::write_atomic(&path, lines.as_bytes());
    }
    out
}

fn code_of(base: &Snapshot, entry: &crate::resolve::Entry) -> (String, String) {
    let content = base.json(entry).unwrap_or_default();
    let fields = match entry.kind {
        RecordKind::FamilyPart => {
            let own = &content["part"]["properties"];
            (own["Manufacturer"].clone(), own["MPN"].clone())
        }
        _ => {
            let own = &content["part"]["fields"];
            (own["manufacturer"].clone(), own["mpn"].clone())
        }
    };
    let text = |value: Value| {
        let text = value.as_str().map(str::to_owned);
        let text = text.unwrap_or_else(|| match value {
            Value::Null => String::new(),
            value => value.to_string(),
        });
        text.replace(['\t', '\n', '\r'], " ")
    };
    (text(fields.0), text(fields.1))
}

/// What a level asks for that isn't checked on a draft.
fn incomplete(level: Level) -> Vec<Missing> {
    if level != Level::Release {
        return Vec::new();
    }
    [
        (
            "a clean build that is the same",
            "accept the draft, then run library.collection.build",
        ),
        (
            "the export that would be published",
            "run library.collection.verify on the built file",
        ),
        (
            "the rights to publish each source",
            "a person confirms them for the release",
        ),
    ]
    .map(|(what, remedy)| Missing {
        what: what.into(),
        remedy: remedy.into(),
    })
    .into()
}

/// The Parts that would be another revision than the one accepted, or that need something
/// that changes: `touched`.
fn affected(definition: &Definition, answer: &Answer, touched: &BTreeSet<Uuid>) -> Vec<Affected> {
    let parts = (answer.judged.iter())
        .filter(|j| matches!(j.kind, RecordKind::Part | RecordKind::FamilyPart));
    parts
        .filter_map(|part| {
            let accepted = answer.base.as_ref().and_then(|base| {
                let mut there = base.revisions(part.id);
                there.next().map(|e| e.pin.revision.to_string())
            });
            let proposed = part.pin.as_ref().map(|p| p.revision.to_string());
            let in_draft = definition.get(part.id).is_some();
            let differs = accepted != proposed || touched.contains(&part.id);
            // One the draft doesn't have is here because it needs something that changed.
            (!in_draft || differs).then(|| Affected {
                id: part.id,
                name: part.name.clone(),
                in_draft,
                accepted,
                proposed,
            })
        })
        .collect()
}

fn coverage(answer: &Answer, quick: bool) -> Coverage {
    let mut out = Coverage::default();
    for one in &answer.judged {
        let mut add = |check: &str, alternate, status, reason| {
            out.checks.push(CheckRun {
                record: one.id,
                check: check.to_owned(),
                alternate,
                status,
                reason,
            });
        };
        add(
            "record",
            None,
            if one.reused {
                Made::Reused
            } else {
                Made::Performed
            },
            None,
        );
        for ran in &one.ran {
            let (status, reason) = match &ran.how {
                RanHow::Done if one.reused => (Made::Reused, None),
                RanHow::Done => (Made::Performed, None),
                RanHow::Skipped(why) => (Made::Skipped, Some(why.to_string())),
                RanHow::Blocked(why) => (Made::Blocked, Some(why.clone())),
            };
            add(&ran.check, ran.alternate, status, reason);
        }
        if let Some(reason) = &one.because {
            out.invalidated.push(Invalidated {
                record: one.id,
                reason: reason.clone(),
            });
        }
    }
    for (shape, did) in &answer.shapes {
        let (status, reason) = match did {
            Did::Proved => (Made::Performed, None),
            Did::Reused => (Made::Reused, None),
            Did::Skipped => {
                let why = "a quick check leaves it out; validate at level full";
                (Made::Skipped, Some(why.to_owned()))
            }
        };
        out.checks.push(CheckRun {
            record: *shape,
            check: "geometry".into(),
            alternate: None,
            status,
            reason,
        });
    }
    if quick {
        // Quick looks for a second Part with the same order code in the draft alone.
        for part in (answer.judged.iter()).filter(|j| j.kind == RecordKind::FamilyPart) {
            out.checks.push(CheckRun {
                record: part.id,
                check: "order_code".into(),
                alternate: None,
                status: Made::Skipped,
                reason: Some("a quick check doesn't look through the Library".into()),
            });
        }
    }
    out.checks.sort();
    let count = |status| out.checks.iter().filter(|c| c.status == status).count();
    let counts = [Made::Performed, Made::Reused, Made::Skipped, Made::Blocked].map(count);
    [out.performed, out.reused, out.skipped, out.blocked] = counts;
    out
}

/// A diagnostic, with the identity it keeps from one check to the next.
pub fn diagnostic(
    (code, severity): (&str, Weight),
    message: String,
    affected: Vec<Uuid>,
    pointers: Vec<Pointer>,
) -> Diagnostic {
    let said = json!([code, affected, pointers, message]).to_string();
    Diagnostic {
        id: sha256_hex(said.as_bytes())[..16].to_owned(),
        code: code.to_owned(),
        severity,
        group: group(code),
        message,
        affected,
        pointers,
        expected: None,
        actual: None,
        file: None,
        cause: None,
        remedy: remedy(code).map(str::to_owned),
    }
}

/// What the corrections of a draft and the Library's `history` say beside the Parts
/// themselves: an accepted Part that gets another order code without one, and one that says
/// another value than its Part has.
fn corrected(definition: &Definition, shelf: &Shelf, history: &[Value]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let own = |part: Uuid, name: &str| {
        let (_, value) = definition.get(part)?;
        family::part_value(value, name, &|id| {
            let own = definition.get(id).map(|(_, family)| family);
            own.or_else(|| shelf.records.get(&id).map(|found| &found.value))
        })
    };
    for (part, value) in definition.parts() {
        let Some(found) = shelf.records.get(&part) else {
            continue; // It is new.
        };
        for name in family::IDENTITY {
            let library = |id: Uuid| shelf.records.get(&id).map(|found| &found.value);
            let old = family::part_value(&found.value, name, &library);
            let new = own(part, name);
            let told = |c: &Value| {
                c["target"] == part.to_string().as_str()
                    && c["property"] == name
                    && new.as_ref() == Some(&c["new"])
            };
            if old.is_none() || old == new || definition.corrections.iter().any(told) {
                continue;
            }
            let [from, to] = [&old, &new].map(|v| family::plain(v.as_ref()));
            let message = format!(
                "{} is in the Library with the {name} {from}, and the draft says {to} without a \
                 correction",
                name_of(Table::Parts, value)
            );
            let at = Pointer {
                record: part,
                path: match value.get("row") {
                    Some(_) => format!("/row/properties/{name}"),
                    None => format!("/fields/{}", name.to_lowercase()),
                },
            };
            let kind = ("identity.changed", Weight::Warning);
            let mut one = diagnostic(kind, message, vec![part], vec![at]);
            (one.expected, one.actual) = (old, new);
            out.push(one);
        }
    }
    // The last one of each property is what the Part has.
    let mut last: BTreeMap<(Uuid, &str), &Value> = BTreeMap::new();
    let pending = folder::pending(history, &definition.corrections);
    for one in &pending {
        let part = one["target"].as_str().and_then(|id| id.parse().ok());
        if let (Some(part), Some(name)) = (part, one["property"].as_str()) {
            last.insert((part, name), one);
        }
    }
    for ((part, name), one) in last {
        let has = own(part, name);
        if has.as_ref() == Some(&one["new"]) {
            continue;
        }
        let said = family::plain(Some(&one["new"]));
        let message = match &has {
            Some(has) => format!(
                "the {name} of {part} is corrected to {said}, but the draft has {}",
                family::plain(Some(has))
            ),
            None => format!("the {name} of {part} is corrected to {said}, which it doesn't have"),
        };
        let at = Pointer {
            record: part,
            path: String::new(),
        };
        let kind = ("identity.correction", Weight::Error);
        let mut diagnostic = diagnostic(kind, message, vec![part], vec![at]);
        (diagnostic.expected, diagnostic.actual) = (Some(one["new"].clone()), has);
        out.push(diagnostic);
    }
    out
}

fn unresolved() -> Diagnostic {
    diagnostic(
        ("dependency.unresolved_library", Weight::Error),
        "the Library has no accepted state to check the draft against".into(),
        Vec::new(),
        Vec::new(),
    )
}

fn group(code: &str) -> Group {
    match code.split('.').next().unwrap_or_default() {
        "geometry" | "resource" => Group::Geometry,
        "contact" => Group::Contacts,
        "mapping" => Group::Mapping,
        "material" => Group::Materials,
        "marking" | "font" => Group::Markings,
        "evidence" => Group::Evidence,
        "dependency" => Group::Dependencies,
        "identity" => Group::Identity,
        _ => Group::Properties,
    }
}

/// What to do about a diagnostic, in one line.
fn remedy(code: &str) -> Option<&'static str> {
    Some(match code {
        "record.invalid" => "correct the property the message names",
        "identity.duplicate" => "keep one, or give the other a new UUID",
        "identity.order_code" => "correct the MPN, or edit the Part that has it already",
        "identity.changed" => {
            "if it was read wrong, correct it with authoring.family.edit, which keeps the old one; \
             another product is another Part"
        }
        "identity.correction" => {
            "correct the property again, or take back what the draft does to the Part"
        }
        "identity.generic" => "a Generic Part has no Manufacturer or MPN; remove them",
        "dependency.missing" => {
            "add the record to the draft, or pin the Library that has it in dependencies.json"
        }
        "dependency.revision" => "put the current revision in the pin, or restore the old record",
        "dependency.fault" => "correct the record it needs first",
        "dependency.cycle" => "remove one of the references of the circle",
        "dependency.unresolved_library" => "run library.resolve on the Library once",
        "evidence.source_missing" => "say in which document and where in it this was read",
        "evidence.value_missing" => {
            "add the measurement to the document's `values`, or correct the name"
        }
        "evidence.mismatch" => "read the drawing again and correct the one that is wrong",
        "evidence.unreviewed" => "compare them with the document in the review, then confirm them",
        "evidence.rejected" => "correct the value, or attach the document that shows it",
        "evidence.stale_review" => "review them again: they changed since",
        "property.missing" => "fill it in, or list it in the draft's omissions with the reason",
        "property.silent_override" => "move it to `exceptions` with a reason and its evidence",
        "property.size" => "use the name of one of the family's sizes",
        "mapping.pinout" | "mapping.pads" | "mapping.pins" => {
            "correct the pinout, or the numbers of the Pads"
        }
        "contact.pads" => "link the contact to its Pads, or correct the Footprint",
        "material.role" => "use a role the Model's surfaces have",
        "marking.value" => "correct the property the rule prints, or the rule",
        "marking.fit" | "marking.place" => "correct the layout on the Model, or the rule's style",
        "geometry.package" => "make the Model's package again; model.package.check says more",
        "geometry.model_missing" | "resource.missing" => "submit the file with the draft",
        _ => return None,
    })
}

/// Where in the draft what `fault` is about can be corrected.
fn pointers(definition: &Definition, shelf: &Shelf, judged: &Judged, at: &str) -> Vec<Pointer> {
    let record = judged.id;
    let value = |id: Uuid| {
        let own = definition.get(id).map(|(_, value)| value);
        own.or_else(|| shelf.records.get(&id).map(|f| &f.value))
    };
    let own = |path: String| Pointer { record, path };
    match judged.kind {
        RecordKind::FamilyPart => {
            let row = value(record);
            let family = row.and_then(family_of);
            let whole = family.and_then(value);
            let mut out = Vec::new();
            // What the family gives is corrected there.
            if let (Some(family), Some(whole)) = (family, whole) {
                let mut there = |path: String| {
                    out.push(Pointer {
                        record: family,
                        path,
                    });
                };
                if let Some(name) = at.strip_prefix("/properties/") {
                    let name = name.replace("~1", "/").replace("~0", "~");
                    if whole["defaults"].get(&name).is_some() {
                        there(format!("/defaults{}", step(&name)));
                    }
                } else if let Some(footprint) = at.strip_prefix("/footprints/") {
                    let size = row.map(|row| &row["row"]["properties"]["size"]);
                    let sizes = whole["sizes"].as_array().into_iter().flatten().enumerate();
                    for (i, one) in sizes.filter(|(_, one)| Some(&one["name"]) == size) {
                        let prints = one["footprints"].as_array().into_iter().flatten();
                        let nth = prints.into_iter().position(|f| f["id"] == *footprint);
                        nth.into_iter()
                            .for_each(|j| there(format!("/sizes/{i}/footprints/{j}")));
                    }
                } else if at == "/pinout" {
                    there("/pinouts".into());
                }
            }
            if !at.starts_with("/footprints/") {
                out.insert(0, own(format!("/row{at}")));
            }
            out
        }
        RecordKind::Symbol => vec![own(format!("/symbol{at}"))],
        RecordKind::Footprint => vec![own(format!("/footprint{at}"))],
        RecordKind::Part => vec![own(format!("/part{at}"))],
        RecordKind::Shape => vec![own(format!("/source{at}"))],
        _ => vec![own(at.to_owned())],
    }
}

/// Everything the check found, as diagnostics.
fn said(definition: &Definition, shelf: &Shelf, answer: &Answer) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    // Many records can need the same faulty one. That is one thing to correct, there.
    let mut led: BTreeMap<Uuid, Vec<&Judged>> = BTreeMap::new();
    for judged in &answer.judged {
        for fault in &judged.faults {
            match fault.cause {
                Some(cause) if fault.code == "dependency.fault" => {
                    led.entry(cause).or_default().push(judged);
                }
                _ => out.push(of_fault(definition, shelf, judged, fault)),
            }
        }
    }
    for (cause, mut waiting) in led {
        waiting.sort_by_key(|judged| judged.id);
        waiting.dedup_by_key(|judged| judged.id);
        let faulty = answer.judged.iter().find(|j| j.id == cause);
        let what = faulty.map_or_else(
            || cause.to_string(),
            |j| format!("the {} {}", j.kind.name(), j.name),
        );
        let first: Vec<&str> = waiting.iter().take(3).map(|j| j.name.as_str()).collect();
        let more = match waiting.len() - first.len() {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        let message = format!(
            "{}{more} can't be checked until {what} is correct",
            first.join(", ")
        );
        let all = waiting.iter().map(|j| j.id).collect();
        let at = vec![Pointer {
            record: cause,
            path: String::new(),
        }];
        let mut one = diagnostic(("dependency.fault", Weight::Error), message, all, at);
        one.cause = Some(cause);
        out.push(one);
    }
    for pin in &definition.pins {
        let there: BTreeSet<String> = (answer.base.iter())
            .flat_map(|base| base.revisions(pin.id).map(|e| e.pin.revision.to_string()))
            .chain(
                (answer.elsewhere.iter())
                    .filter(|p| p.id == pin.id)
                    .map(|p| p.revision.to_string()),
            )
            .collect();
        if there.contains(&pin.revision) || definition.get(pin.id).is_some() {
            continue;
        }
        let (code, why) = match there.is_empty() {
            true => (
                "dependency.missing",
                "is neither in the Library nor in one it is pinned to",
            ),
            false => ("dependency.revision", "is there at another revision"),
        };
        let message = format!("the {} {} the draft pins {why}", pin.kind, pin.id);
        let mut one = diagnostic((code, Weight::Error), message, vec![pin.id], Vec::new());
        one.expected = Some(pin.revision.clone().into());
        one.actual = there.into_iter().next().map(Value::from);
        out.push(one);
    }
    for problem in &answer.problems {
        let mut one = diagnostic(
            ("dependency.unreadable", Weight::Error),
            format!("{}: {}", problem.path, problem.message),
            problem.id.into_iter().collect(),
            Vec::new(),
        );
        one.file = Some(problem.path.clone());
        out.push(one);
    }
    for note in &answer.notes {
        let mut one = diagnostic(
            ("geometry.unproved", Weight::Warning),
            note.message.clone(),
            note.id.into_iter().collect(),
            Vec::new(),
        );
        one.file = Some(note.path.clone());
        out.push(one);
    }
    out
}

fn of_fault(definition: &Definition, shelf: &Shelf, judged: &Judged, fault: &Fault) -> Diagnostic {
    let mut out = diagnostic(
        (&fault.code, Weight::Error),
        format!("{} {}: {}", judged.kind.name(), judged.name, fault.message),
        vec![judged.id],
        pointers(definition, shelf, judged, &fault.at),
    );
    (out.expected, out.actual) = fault.values.as_deref().cloned().unzip();
    out.file = Some(judged.source.clone());
    out.cause = fault.cause;
    out
}

/// The elements of a stage, with the Models they place.
struct Staged<'a> {
    index: &'a LibraryIndex,
    folder: &'a Path,
    proofs: &'a reda_3d::Proofs,
}

impl Elements for Staged<'_> {
    fn symbol(&self, uuid: Uuid) -> Option<&Symbol> {
        self.index.symbol(uuid)
    }

    fn footprint(&self, uuid: Uuid) -> Option<&Footprint> {
        self.index.footprint(uuid)
    }

    fn parts(&self) -> Vec<&Part> {
        self.index.parts().map(|(_, part)| part).collect()
    }

    fn model(&self, model: &ModelUse) -> Option<ModelInfo> {
        let find = |hash: &str| crate::models::read_file(self.folder, hash);
        crate::models::info_of(model, &find, self.proofs)
    }
}

/// What the Library check says about the Symbols, Footprints and Parts of the draft, at the
/// severities the user set.
fn element_checks(stage: &Path, definition: &Definition, bench: &Bench) -> Vec<Diagnostic> {
    let info = LibraryInfo {
        uuid: Uuid::NIL,
        name: "draft".into(),
        description: String::new(),
    };
    let header = crate::format::library::write_library_info(&info);
    let there =
        header.is_ok_and(|bytes| std::fs::write(stage.join("draft.redalib"), bytes).is_ok());
    if !there {
        return Vec::new();
    }
    let index = scan(
        &[LibraryRoot::new(stage, Origin::User)],
        &mut DiskLibraryFiles,
    );
    let elements = Staged {
        index: &index,
        folder: stage,
        proofs: &bench.tools.proofs,
    };
    let mut out = Vec::new();
    for (table, id, value) in definition.iter() {
        if !matches!(table, Table::Symbols | Table::Footprints | Table::Parts)
            || family_of(value).is_some()
        {
            continue;
        }
        let Some(element) = index.element(id) else {
            continue;
        };
        if matches!(&element, LibraryElement::Part(p) if p.symbol.is_some_and(|s| {
            index.symbol(s).is_none()
        })) {
            continue; // What it needs is missing, which is said already.
        }
        let found = reda_library::check(&elements, &element, &bench.severities);
        for violation in found.iter().filter(|v| !covered(v)) {
            out.push(of_violation(violation, (table, id), &name_of(table, value)));
        }
    }
    out
}

/// Whether the check of the records says this already, and better.
fn covered(violation: &Violation) -> bool {
    matches!(
        violation.check.as_str(),
        "broken_reference" | "pin_without_pad" | "duplicate_mpn" | "duplicate_part_name"
    )
}

fn of_violation(violation: &Violation, (table, id): (Table, Uuid), name: &str) -> Diagnostic {
    let severity = match violation.severity {
        Severity::Error => Weight::Error,
        _ => Weight::Warning,
    };
    let args: Vec<String> = (violation.args.iter())
        .map(|(name, value)| {
            let value = serde_json::to_value(value).unwrap_or_default();
            let value = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            format!("{} {value}", name.replace('_', " "))
        })
        .collect();
    let args = match args.is_empty() {
        true => String::new(),
        false => format!(" ({})", args.join(", ")),
    };
    let message = format!("{name}: {}{args}", violation.check.replace('_', " "));
    let code = match table {
        Table::Footprints => "geometry",
        Table::Symbols => "mapping",
        _ => "property",
    };
    let code = format!("{code}.{}", violation.check);
    let pointers = vec![Pointer {
        record: id,
        path: String::new(),
    }];
    let mut out = diagnostic((&code, severity), message, vec![id], pointers);
    (out.affected).extend(violation.objects.iter().copied().filter(|o| *o != id));
    out
}
