//! `authoring.draft.*`: making a draft, finding it again after closing, editing it and
//! going back.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Registry};
use reda_model::Uuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Edited, Source, author, bench, desks, edits, find, library_desk, read_only, reads, revision_of,
    takes_source,
};
use crate::authoring::accept::origins;
use crate::authoring::definition::{Content, Definition, Table, name_of};
use crate::authoring::folder;
use crate::authoring::patch::{Change, Operation, apply, diff};
use crate::authoring::review::{Photo, Review};
use crate::authoring::store::{Checkpoint, Draft, DraftKind, Origin, Owner, Status, Step, list};
use crate::authoring::validate::{Bench, closure, lay_out};
use crate::library::scan_registered;
use crate::resolve::Snapshot;

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(Create);
    registry.add(List);
    registry.add(Get);
    registry.add(Open);
    registry.add(Save);
    registry.add(Patch);
    registry.add(LayOut);
    registry.add(MakeCheckpoint);
    registry.add(Restore);
    registry.add(Compare);
    registry.add(Rebase);
    registry.add(Discard);
}

const fn meta(id: &'static str, title: &'static str, description: &'static str) -> Meta {
    Meta {
        id,
        title,
        description,
        category: "library",
        icon: "part_edit",
        kind: Kind::File,
    }
}

/// A draft, and where it stands.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DraftState {
    pub draft: Uuid,
    pub owner: Owner,
    /// Its folder.
    pub location: PathBuf,
    pub kind: DraftKind,
    /// What its root record is called, or else its first Part.
    pub name: String,
    pub status: Status,
    /// The Part, family, Model or Material it is about.
    pub root: Option<Uuid>,
    pub revision: String,
    /// The revision somebody last saved.
    pub saved: Option<String>,
    /// Whether it was edited since. Those edits are kept, also when REDA stopped before
    /// they were saved: go on from them, or restore `saved`.
    pub unsaved: bool,
    /// Who made the current revision.
    pub author: String,
    /// The records it has that its Library had too: the digest each had there.
    pub base: BTreeMap<Uuid, String>,
    pub parts: Vec<Named>,
    pub checkpoints: Vec<Checkpoint>,
}

/// A record by its name.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Named {
    pub id: Uuid,
    pub name: String,
}

pub(super) fn state(draft: &Draft) -> Result<DraftState, CommandError> {
    let head = &draft.head;
    let definition = draft.definition(None)?;
    let named = |(table, value): (Table, &Value)| name_of(table, value);
    let only = || definition.parts().next().map(|(id, _)| id);
    let root = (definition.root.or_else(only)).and_then(|root| definition.get(root));
    let author = (head.history.iter().rev()).find(|s| s.revision == head.revision);
    Ok(DraftState {
        draft: head.id,
        owner: head.owner,
        location: draft.folder.clone(),
        kind: head.kind,
        name: root.map(named).unwrap_or_default(),
        status: head.status,
        root: definition.root,
        revision: head.revision.clone(),
        saved: head.saved.clone(),
        unsaved: head.unsaved(),
        author: author.map(|s| s.by.clone()).unwrap_or_default(),
        base: (head.against.iter())
            .map(|(id, origin)| (*id, origin.digest.clone()))
            .collect(),
        parts: (definition.parts())
            .map(|(id, value)| Named {
                id,
                name: name_of(Table::Parts, value),
            })
            .collect(),
        checkpoints: head.checkpoints.clone(),
    })
}

/// How the records of `definition` are in the Library of `bench`, for a draft to be held
/// against when it is accepted.
pub(super) fn taken_up(
    bench: &Bench,
    definition: &Definition,
) -> Result<BTreeMap<Uuid, Origin>, CommandError> {
    match &bench.library {
        Some((root, _)) => origins(root, definition).map_err(CommandError::rejected),
        None => Ok(BTreeMap::new()),
    }
}

/// Refuses a pin that says another revision than the Library has.
pub(super) fn pins_fit(bench: &Bench, definition: &Definition) -> Result<(), CommandError> {
    let Some((root, _)) = &bench.library else {
        return Ok(());
    };
    if definition.pins.is_empty() {
        return Ok(());
    }
    let base = Snapshot::index(root).map_err(CommandError::rejected)?;
    let Some(base) = base else {
        return Ok(()); // The check says that the Library was never resolved.
    };
    for pin in &definition.pins {
        let there: Vec<String> = (base.revisions(pin.id))
            .map(|e| e.pin.revision.to_string())
            .collect();
        if there.is_empty() || there.contains(&pin.revision) {
            continue;
        }
        let mut error = CommandError::conflict(format!(
            "the definition pins the {} {} at {}, but the Library has it at {}. Look at what \
             changed, then pin that. The draft is as it was",
            pin.kind,
            pin.id,
            pin.revision,
            there.join(", ")
        ));
        error.details = Some(json!({
            "diagnostic": "content.pin_mismatch", "record": pin.id,
            "expected": pin.revision, "actual": there,
        }));
        return Err(error);
    }
    Ok(())
}

struct Create;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct CreateParams {
    /// The registered Library that would accept it. Give this or `path`; with neither, and
    /// no `project`, the draft is your own and belongs to no Library.
    library: Option<Uuid>,
    /// The folder of a Library, registered or not.
    path: Option<PathBuf>,
    /// Keep it with the open Project.
    project: bool,
    /// What it is about. Defaults to a Part.
    kind: Option<DraftKind>,
    /// The draft's own UUID; a new one when left out.
    id: Option<Uuid>,
    /// The proposed definition, complete or not.
    source: Option<Source>,
    /// An accepted record to correct: the draft starts with it and all it needs.
    base: Option<Uuid>,
}

impl Command for Create {
    const META: Meta = meta(
        "authoring.draft.create",
        "New Part Draft",
        "Makes a draft: a Part definition that is kept apart from the Library until somebody \
         accepts it. It starts from the definition in `source`, which may be incomplete, from \
         the accepted record `base` with everything that needs, or empty. The Library is not \
         changed. Returns the draft's UUID and its revision, which every edit has to name.",
    );
    type Params = CreateParams;
    type Output = Edited;

    fn paths(&self) -> &'static [&'static str] {
        &["path", "source/path", "source/folder"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        takes_source(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: CreateParams) -> Result<Edited, CommandError> {
        let author = author(cx)?;
        let id = p.id.unwrap_or_else(|| cx.new_id());
        let session = cx.session()?;
        let desk = match (p.library, &p.path, p.project) {
            (None, Some(path), false) => library_desk(path)?,
            (Some(library), None, false) => {
                let index = scan_registered(session);
                let found = index.library(library).ok_or_else(|| {
                    CommandError::not_found(format!("no registered Library has UUID {library}"))
                })?;
                library_desk(&found.root)?
            }
            (None, None, project) => {
                let wanted = |owner: Owner| match project {
                    true => matches!(owner, Owner::Project(_)),
                    false => owner == Owner::Standalone,
                };
                let found = desks(session, None)?.into_iter().find(|d| wanted(d.owner));
                found.ok_or_else(|| {
                    CommandError::unavailable(match project {
                        true => "no Project with a folder is open",
                        false => "this session has no folder for your own drafts",
                    })
                })?
            }
            _ => {
                return Err(CommandError::invalid_params(
                    "",
                    "give one of `library`, `path` and `project`",
                ));
            }
        };
        if let Some(why) = desk.library.as_deref().and_then(|r| read_only(session, r)) {
            return Err(CommandError::rejected(format!(
                "{why}; choose your own Library"
            )));
        }
        let there = Draft::open(&desk.drafts, id)?;
        if there.is_some() {
            return Err(CommandError::rejected(format!(
                "there is a draft {id} already; submit to it instead"
            )));
        }
        let bench = bench(cx, &desk, Vec::new())?;
        let (definition, content) = match (p.source, p.base) {
            (Some(source), None) => source.read(&|_| None)?,
            (None, Some(base)) => correction(&bench, base)?,
            (None, None) => (Definition::default(), Content::new()),
            _ => {
                return Err(CommandError::invalid_params(
                    "",
                    "give the `source` of a new definition or the `base` to correct, not both",
                ));
            }
        };
        pins_fit(&bench, &definition)?;
        let against = taken_up(&bench, &definition)?;
        let kind = p.kind.unwrap_or(DraftKind::Part);
        let made = (id, desk.owner, kind);
        let draft = Draft::create(&desk.drafts, made, &definition, &content, against, &author)?;
        let changed = diff(&Definition::default(), &definition);
        Edited::of(&draft, &bench, changed)
    }
}

/// The accepted record `id` and all it needs, as the Library's files have them.
fn correction(bench: &Bench, id: Uuid) -> Result<(Definition, Content), CommandError> {
    let Some((root, _)) = &bench.library else {
        return Err(CommandError::invalid_params(
            "/base",
            "an accepted record is in a Library; give its `library` or `path`",
        ));
    };
    let base = Snapshot::index(root).map_err(CommandError::rejected)?;
    let base = base.ok_or_else(|| {
        CommandError::rejected("the Library was never resolved; run library.resolve first")
    })?;
    let (wants, pins) = closure(&base, &BTreeSet::from([id]));
    if wants.is_empty() {
        return Err(CommandError::not_found(format!(
            "the Library has accepted no record {id}"
        )));
    }
    let shelf = folder::read(root, &wants).map_err(CommandError::rejected)?;
    let mut definition = folder::definition(id, &shelf);
    // What another Library brings in is only named.
    for pin in pins {
        let entry = &base.entries[&pin];
        if Table::of(entry.kind).is_some() && definition.get(pin.id).is_none() {
            definition
                .pins
                .insert(crate::authoring::definition::Pinned {
                    kind: entry.kind.name().to_owned(),
                    id: pin.id,
                    revision: pin.revision.to_string(),
                });
        }
    }
    Ok((definition, shelf.content))
}

struct List;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct ListParams {
    /// Only the drafts of the Library in this folder, registered or not.
    path: Option<PathBuf>,
    /// Also those that were accepted or discarded.
    all: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct ListResult {
    drafts: Vec<DraftState>,
    /// The drafts that can't be read, and why. Their files are left as they are.
    problems: Vec<Unread>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Unread {
    path: PathBuf,
    message: String,
}

impl Command for List {
    const META: Meta = meta(
        "authoring.draft.list",
        "List Part Drafts",
        "Lists the open drafts of the registered Libraries, the open Project and your own, \
         with where each stands. One with `unsaved` edits was left before it was saved; \
         nothing of it is lost.",
    );
    type Params = ListParams;
    type Output = ListResult;

    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: ListParams) -> Result<ListResult, CommandError> {
        let session = cx.session()?;
        let mut out = ListResult {
            drafts: Vec::new(),
            problems: Vec::new(),
        };
        for desk in desks(session, p.path.as_deref())? {
            let (found, lost) = list(&desk.drafts);
            let lost = lost.into_iter();
            out.problems
                .extend(lost.map(|(path, message)| Unread { path, message }));
            for draft in found {
                if !p.all && draft.head.status != Status::Open {
                    continue;
                }
                match state(&draft) {
                    Ok(state) => out.drafts.push(state),
                    Err(why) => out.problems.push(Unread {
                        path: draft.folder.clone(),
                        message: why.message,
                    }),
                }
            }
        }
        Ok(out)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DraftParams {
    draft: Uuid,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

struct Get;

#[derive(Debug, Serialize, JsonSchema)]
struct GetResult {
    #[serde(flatten)]
    state: DraftState,
    history: Vec<Step>,
    /// The photos of its review. They are private and stay in the draft.
    photos: Vec<Photo>,
}

impl Command for Get {
    const META: Meta = meta(
        "authoring.draft.get",
        "Get Part Draft",
        "Returns a draft's identity, its current and its last saved revision, who made it, \
         what it was made from, its checkpoints and its history. \
         `authoring.definition.get` returns the definition itself.",
    );
    type Params = DraftParams;
    type Output = GetResult;

    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: DraftParams) -> Result<GetResult, CommandError> {
        let (draft, _) = find(cx, p.draft, p.path.as_deref())?;
        Ok(GetResult {
            state: state(&draft)?,
            history: draft.head.history.clone(),
            photos: Review::of(&draft)?.photos,
        })
    }
}

struct Open;

impl Command for Open {
    const META: Meta = meta(
        "authoring.draft.open",
        "Resume Part Draft",
        "Takes up a draft again and says where it stands: `unsaved` when edits were made \
         after it was last saved, also by a REDA that stopped. Go on from the current \
         revision, or run `authoring.draft.restore` with `to: \"saved\"`. A discarded draft \
         is open again.",
    );
    type Params = DraftParams;
    type Output = DraftState;

    fn needs(&self, params: &Value) -> Vec<Need> {
        edits(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: DraftParams) -> Result<DraftState, CommandError> {
        let author = author(cx)?;
        let (mut draft, _) = find(cx, p.draft, p.path.as_deref())?;
        let held = draft.hold()?;
        if draft.head.status == Status::Discarded {
            draft.note(&held, ("open", &author), |head, _| {
                head.status = Status::Open;
            })?;
        }
        state(&draft)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GuardedParams {
    draft: Uuid,
    /// The revision this is about. Refused with `conflict` when the draft has another now.
    expected_revision: String,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

struct Save;

impl Command for Save {
    const META: Meta = meta(
        "authoring.draft.save",
        "Save Part Draft",
        "Marks the current revision as saved: the one to go back to when later edits come to \
         nothing. Every edit is on disk already, saved or not. Changes nothing in the \
         Library.",
    );
    type Params = GuardedParams;
    type Output = DraftState;

    fn needs(&self, params: &Value) -> Vec<Need> {
        edits(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: GuardedParams) -> Result<DraftState, CommandError> {
        let author = author(cx)?;
        let (mut draft, _) = find(cx, p.draft, p.path.as_deref())?;
        let held = draft.hold()?;
        draft.expect(&p.expected_revision)?;
        if draft.head.unsaved() {
            draft.note(&held, ("save", &author), |head, _| {
                head.saved = Some(head.revision.clone());
            })?;
        }
        state(&draft)
    }
}

struct Patch;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PatchParams {
    draft: Uuid,
    /// The revision the edit was made from. Refused with `conflict` when the draft has
    /// another now, with what changed since.
    expected_revision: String,
    operations: Vec<Operation>,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for Patch {
    const META: Meta = meta(
        "authoring.draft.patch",
        "Edit Part Draft",
        "Changes single properties of a draft: `add`, `remove`, `replace`, `move` and \
         `set_parameter`, each at a JSON Pointer in the record `target`. `set_parameter` takes \
         a length or an angle with its unit. All of them are made, or none; a refusal names \
         the operation and the place.",
    );
    type Params = PatchParams;
    type Output = Edited;

    fn needs(&self, params: &Value) -> Vec<Need> {
        edits(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: PatchParams) -> Result<Edited, CommandError> {
        let author = author(cx)?;
        let (mut draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let held = draft.hold()?;
        draft.expect(&p.expected_revision)?;
        let before = draft.definition(None)?;
        let after = apply(&before, &p.operations)?;
        let changed = diff(&before, &after);
        if after != before {
            // Only a record it takes up now is held against the Library as it is now.
            let mut against = taken_up(&bench, &after)?;
            against.retain(|id, _| before.get(*id).is_none());
            draft.advance(&held, &after, &Content::new(), against, ("patch", &author))?;
        }
        drop(held);
        Edited::of(&draft, &bench, changed)
    }
}

struct MakeCheckpoint;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CheckpointParams {
    draft: Uuid,
    expected_revision: String,
    /// What to call it. A name can be given once.
    name: String,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for MakeCheckpoint {
    const META: Meta = meta(
        "authoring.draft.checkpoint",
        "Checkpoint Part Draft",
        "Gives the current revision a name, to compare with and go back to.",
    );
    type Params = CheckpointParams;
    type Output = DraftState;

    fn needs(&self, params: &Value) -> Vec<Need> {
        edits(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: CheckpointParams) -> Result<DraftState, CommandError> {
        let author = author(cx)?;
        let (mut draft, _) = find(cx, p.draft, p.path.as_deref())?;
        let held = draft.hold()?;
        draft.expect(&p.expected_revision)?;
        let name = p.name.trim().to_owned();
        let taken = |c: &Checkpoint| c.name == name;
        let reserved = matches!(name.as_str(), "" | "current" | "saved" | "library");
        if reserved || draft.head.checkpoints.iter().any(taken) {
            let why = format!("{name:?} is taken or can't be a checkpoint's name; give another");
            return Err(CommandError::invalid_params("/name", why));
        }
        draft.note(&held, ("checkpoint", &author), |head, _| {
            head.checkpoints.push(Checkpoint {
                name,
                revision: head.revision.clone(),
                at: author.at.clone(),
            });
        })?;
        state(&draft)
    }
}

struct Restore;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RestoreParams {
    draft: Uuid,
    expected_revision: String,
    /// A checkpoint's name, `saved`, or a revision from the draft's history.
    to: String,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for Restore {
    const META: Meta = meta(
        "authoring.draft.restore",
        "Restore Part Draft",
        "Makes an earlier definition the current one: a checkpoint, what was last `saved`, or \
         any revision of the draft's history. What came between stays in the history.",
    );
    type Params = RestoreParams;
    type Output = Edited;

    fn needs(&self, params: &Value) -> Vec<Need> {
        edits(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: RestoreParams) -> Result<Edited, CommandError> {
        let author = author(cx)?;
        let (mut draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let held = draft.hold()?;
        draft.expect(&p.expected_revision)?;
        let to = revision_of(&draft, Some(&p.to))?;
        // The current one may be the one that is damaged.
        let after = draft.definition(Some(&to))?;
        let before = draft.definition(None).unwrap_or_default();
        let changed = diff(&before, &after);
        if to != draft.head.revision {
            let none = (Content::new(), BTreeMap::new());
            draft.advance(&held, &after, &none.0, none.1, ("restore", &author))?;
        }
        drop(held);
        Edited::of(&draft, &bench, changed)
    }
}

struct LayOut;

#[derive(Debug, Serialize, JsonSchema)]
struct LaidOut {
    draft: Uuid,
    revision: String,
    /// The folder, an editable Library with the records of the draft alone.
    folder: PathBuf,
    /// Its Models, each with the folder of its package. One of a family that REDA makes has
    /// none.
    models: Vec<LaidModel>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct LaidModel {
    id: Uuid,
    name: String,
    path: Option<PathBuf>,
}

impl Command for LayOut {
    const META: Meta = meta(
        "authoring.draft.lay_out",
        "Lay Out Part Draft",
        "Writes the draft as a small editable Library in its own folder, to look at with \
         whatever shows a Library's files, such as `library.model.preview_package`. It \
         replaces the last one, and nothing reads it back: edit the draft, not these files.",
    );
    type Params = DraftParams;
    type Output = LaidOut;

    fn needs(&self, params: &Value) -> Vec<Need> {
        edits(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: DraftParams) -> Result<LaidOut, CommandError> {
        let (mut draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let _held = draft.hold()?;
        let definition = draft.definition(None)?;
        let at = lay_out(&draft, &definition, &bench)?;
        let models = definition.records.get(&Table::Models).into_iter().flatten();
        Ok(LaidOut {
            draft: p.draft,
            revision: draft.head.revision.clone(),
            models: models
                .map(|(id, value)| {
                    let package = folder::package_folder(*id, &value["source"]);
                    let path = at.join(package);
                    LaidModel {
                        id: *id,
                        name: name_of(Table::Models, value),
                        path: path.join("package.json").is_file().then_some(path),
                    }
                })
                .collect(),
            folder: at.clone(),
        })
    }
}

struct Compare;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CompareParams {
    draft: Uuid,
    /// `library` for the Library's own files, `saved`, a checkpoint's name or a revision.
    /// Defaults to `library`.
    #[serde(default)]
    from: Option<String>,
    /// The same, but not `library`. Defaults to the current revision.
    #[serde(default)]
    to: Option<String>,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Compared {
    draft: Uuid,
    /// The revision compared with; `null` for the Library's files.
    from: Option<String>,
    to: String,
    /// Each record that differs, with which of its geometry, appearance, mapping, evidence
    /// and properties do.
    changes: Vec<Change>,
}

impl Command for Compare {
    const META: Meta = meta(
        "authoring.draft.compare",
        "Compare Part Draft",
        "Returns how a draft differs from its Library, from what was last saved, or from a \
         checkpoint or an earlier revision: record by record and place by place, told apart \
         by what it is about.",
    );
    type Params = CompareParams;
    type Output = Compared;

    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: CompareParams) -> Result<Compared, CommandError> {
        let (draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let to = revision_of(&draft, p.to.as_deref())?;
        let after = draft.definition(Some(&to))?;
        let from = p.from.filter(|from| from != "library");
        let from = from.map(|from| revision_of(&draft, Some(&from)));
        let from = from.transpose()?;
        let before = match (&from, &bench.library) {
            (Some(from), _) => draft.definition(Some(from))?,
            (None, Some((root, _))) => {
                let wants = (after.iter())
                    .map(|(table, id, value)| folder::Want::of(table, id, value))
                    .collect();
                let shelf = folder::read(root, &wants).map_err(CommandError::rejected)?;
                folder::definition(p.draft, &shelf)
            }
            (None, None) => Definition::default(),
        };
        Ok(Compared {
            draft: p.draft,
            from,
            to,
            changes: diff(&before, &after),
        })
    }
}

struct Rebase;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RebaseParams {
    draft: Uuid,
    expected_revision: String,
    /// The records that both changed, of which the draft's are to be kept.
    #[serde(default)]
    keep_draft: Vec<Uuid>,
    /// And of which the Library's are to be taken.
    #[serde(default)]
    take_library: Vec<Uuid>,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for Rebase {
    const META: Meta = meta(
        "authoring.draft.rebase",
        "Bring Part Draft Up to Date",
        "Takes over what changed in the Library since the draft was made. A record that only \
         the Library changed is taken from there. One that both changed is refused with \
         `conflict`, until `keep_draft` or `take_library` says which to have.",
    );
    type Params = RebaseParams;
    type Output = Edited;

    fn needs(&self, params: &Value) -> Vec<Need> {
        edits(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: RebaseParams) -> Result<Edited, CommandError> {
        let author = author(cx)?;
        let (mut draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let held = draft.hold()?;
        draft.expect(&p.expected_revision)?;
        let Some((root, _)) = &bench.library else {
            return Err(CommandError::rejected("the draft belongs to no Library"));
        };
        let before = draft.definition(None)?;
        let wants = (before.iter())
            .map(|(table, id, value)| folder::Want::of(table, id, value))
            .collect();
        let shelf = folder::read(root, &wants).map_err(CommandError::rejected)?;
        let mut after = before.clone();
        let mut both = Vec::new();
        for (table, id, value) in before.iter() {
            let now = shelf.records.get(&id);
            let then = draft.head.against.get(&id).map(|o| &o.digest);
            let own = folder::digest(value);
            let digest = now.map(|f| folder::digest(&f.value));
            if digest.as_ref() == then || digest.as_ref() == Some(&own) {
                continue;
            }
            let untouched = then == Some(&own) || p.take_library.contains(&id);
            match now {
                Some(now) if untouched => after.put(table, id, now.value.clone()),
                // It is gone from the Library, and the draft would bring it back.
                _ if p.keep_draft.contains(&id) => {}
                None if untouched => {
                    (after.records.get_mut(&table).into_iter()).for_each(|r| drop(r.remove(&id)));
                }
                _ => both.push(json!({"id": id, "name": name_of(table, value)})),
            }
        }
        if !both.is_empty() {
            let mut error = CommandError::conflict(format!(
                "{} records changed both in the Library and in the draft. Say in `keep_draft` \
                 or `take_library` which to have. The draft is as it was",
                both.len()
            ));
            error.details = Some(json!({"diagnostic": "draft.both_changed", "changed": both}));
            return Err(error);
        }
        after.resources.extend(shelf.resources);
        after.resources = folder::named(&after, &|digest| {
            let have = shelf.content.get(digest).cloned();
            have.or_else(|| draft.content(digest))
        });
        let against = taken_up(&bench, &after)?;
        let changed = diff(&before, &after);
        // It is held against the Library as it is now, and against nothing it had before.
        draft.head.against.clear();
        draft.advance(&held, &after, &shelf.content, against, ("rebase", &author))?;
        drop(held);
        Edited::of(&draft, &bench, changed)
    }
}

struct Discard;

impl Command for Discard {
    const META: Meta = meta(
        "authoring.draft.discard",
        "Discard Part Draft",
        "Puts a draft aside. Nothing of it is deleted, and `authoring.draft.open` brings it \
         back. The Library is not changed.",
    );
    type Params = GuardedParams;
    type Output = DraftState;

    fn needs(&self, params: &Value) -> Vec<Need> {
        edits(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: GuardedParams) -> Result<DraftState, CommandError> {
        let author = author(cx)?;
        let (mut draft, _) = find(cx, p.draft, p.path.as_deref())?;
        let held = draft.hold()?;
        draft.expect(&p.expected_revision)?;
        draft.note(&held, ("discard", &author), |head, _| {
            head.status = Status::Discarded;
        })?;
        state(&draft)
    }
}
