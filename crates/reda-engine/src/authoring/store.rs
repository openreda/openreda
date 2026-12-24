//! Where drafts are kept: a folder each in `.reda/drafts/`, which Git never sees.
//!
//! ```text
//! <draft>/draft.json          what it is, its history and its checkpoints
//!         revisions/<sha256>  each definition it had, in canonical JSON
//!         content/<sha256>    the files those definitions name
//!         review.json         what people said about its claims, and the photos
//!         private/<sha256>    the photos, which never leave this folder
//! ```
//!
//! Every edit is on disk before its Command returns, written before `draft.json` names it, so
//! a crash loses nothing and never leaves half an edit. The folders of accepted
//! definitions are never touched.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use reda_command::CommandError;
use reda_model::{Uuid, is_digest};
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::definition::{Content, Definition};
use crate::fs::{lock, write_atomic};
use crate::resolve::files::is_link;

/// Where drafts are, below the folder of their Library or Project.
pub const DRAFTS: &str = ".reda/drafts";
/// The folder of the drafts that belong to neither, in the user's data folder.
pub const STANDALONE: &str = "drafts";

const HEAD: &str = "draft.json";
const REVISIONS: &str = "revisions";
const CONTENT: &str = "content";
pub(super) const PRIVATE: &str = "private";
const LOCK: &str = "lock";

/// What a draft belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "kind", content = "id")]
pub enum Owner {
    /// An editable Library, which accepts it.
    Library(Uuid),
    Project(Uuid),
    /// Neither yet.
    Standalone,
}

/// What a draft is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftKind {
    Part,
    Family,
    Model,
    Material,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    /// Its Library has it. It can be edited further and accepted again.
    Accepted,
    Discarded,
}

/// A step of a draft's history.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// The revision it left the draft at.
    pub revision: String,
    /// What was done, such as `patch` or `accept`.
    pub what: String,
    /// Who did it: the agent's name, or `user` for the user at the app.
    pub by: String,
    pub at: String,
    /// The digest of the candidate that was accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<String>,
    /// The warnings that were acknowledged with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acknowledged: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub name: String,
    pub revision: String,
    pub at: String,
}

/// A record as its Library had it when the draft took it up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    /// The files it is in, below the Library's folder.
    pub files: Vec<String>,
    /// The digest of its content.
    pub digest: String,
}

/// `draft.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Head {
    pub format: u32,
    pub id: Uuid,
    pub owner: Owner,
    pub kind: DraftKind,
    pub status: Status,
    pub revision: String,
    /// The revision somebody last saved on purpose.
    pub saved: Option<String>,
    pub history: Vec<Step>,
    pub checkpoints: Vec<Checkpoint>,
    /// The records it has that its Library had, and how they were.
    pub against: BTreeMap<Uuid, Origin>,
}

impl Head {
    /// Whether it was edited since it was last saved.
    pub fn unsaved(&self) -> bool {
        self.saved.as_deref() != Some(&self.revision)
    }
}

/// Who changes a draft, and when.
#[derive(Clone, Debug)]
pub struct Author {
    pub name: String,
    pub at: String,
}

impl Author {
    fn step(&self, what: &str, revision: &str) -> Step {
        Step {
            revision: revision.to_owned(),
            what: what.to_owned(),
            by: self.name.clone(),
            at: self.at.clone(),
            candidate: None,
            acknowledged: Vec::new(),
        }
    }
}

/// A draft on disk.
#[derive(Clone, Debug)]
pub struct Draft {
    pub folder: PathBuf,
    pub head: Head,
}

/// Holds a draft: no other REDA changes it meanwhile.
pub struct Held(#[allow(dead_code)] Option<std::fs::File>);

fn io(what: &str, path: &Path, e: &std::io::Error) -> CommandError {
    CommandError::internal(format!("{what} {}: {e}", path.display()))
}

/// The drafts in the folder `drafts`, and why some of them can't be read.
pub fn list(drafts: &Path) -> (Vec<Draft>, Vec<(PathBuf, String)>) {
    let mut found = Vec::new();
    let mut lost = Vec::new();
    let entries = std::fs::read_dir(drafts).into_iter().flatten().flatten();
    for entry in entries {
        let named = entry.file_name().to_string_lossy().parse::<Uuid>();
        let Ok(id) = named else { continue };
        match Draft::open(drafts, id) {
            Ok(Some(draft)) => found.push(draft),
            Ok(None) => {}
            Err(why) => lost.push((entry.path(), why.message)),
        }
    }
    found.sort_by_key(|d| d.head.id);
    lost.sort();
    (found, lost)
}

/// The folder of the draft `id` in the folder `drafts`. The draft may have come with a
/// Project from anyone, so nothing REDA writes or clears in it leads elsewhere: one that
/// goes through a link is refused.
fn own(drafts: &Path, id: Uuid) -> Result<PathBuf, CommandError> {
    let folder = drafts.join(id.to_string());
    let state = drafts.parent().filter(|state| state.ends_with(".reda"));
    let inside = [HEAD, LOCK, REVISIONS, CONTENT, PRIVATE].map(|name| folder.join(name));
    let on_the_way = (state.into_iter()).chain([drafts, &folder]);
    let mut all = on_the_way.chain(inside.iter().map(PathBuf::as_path));
    let link = all.find(|path| is_link(path)).map(Path::to_owned);
    drop(all);
    match link {
        Some(link) => Err(CommandError::rejected(format!(
            "{} is a link, which isn't followed; put the folder or file itself there",
            link.display()
        ))),
        None => Ok(folder),
    }
}

impl Draft {
    /// The draft `id` in the folder `drafts`; `None` when it isn't there.
    pub fn open(drafts: &Path, id: Uuid) -> Result<Option<Draft>, CommandError> {
        let folder = own(drafts, id)?;
        let path = folder.join(HEAD);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            // One that was never finished being made has no head, and nothing to lose.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io("reading", &path, &e)),
        };
        let head: Head = serde_json::from_slice(&bytes).map_err(|e| {
            CommandError::rejected(format!(
                "{} can't be read: {e}. Its definitions are still in {REVISIONS}/ beside it; \
                 submit the newest to a new draft",
                path.display()
            ))
        })?;
        if head.format != 1 || head.id != id {
            return Err(CommandError::rejected(format!(
                "{} is of format {} and for draft {}; this version of REDA reads format 1",
                path.display(),
                head.format,
                head.id
            )));
        }
        Ok(Some(Draft { folder, head }))
    }

    /// Makes a draft of `definition` in the folder `drafts`.
    pub fn create(
        drafts: &Path,
        (id, owner, kind): (Uuid, Owner, DraftKind),
        definition: &Definition,
        content: &Content,
        against: BTreeMap<Uuid, Origin>,
        author: &Author,
    ) -> Result<Draft, CommandError> {
        let folder = own(drafts, id)?;
        // The folder `.reda`, or the user's own.
        let state = drafts.parent().unwrap_or(drafts);
        match (state.ends_with(".reda"), state.parent()) {
            (true, Some(root)) => crate::fs::state_folder(root).map(drop),
            _ => Ok(()),
        }
        .and_then(|()| std::fs::create_dir_all(&folder))
        .map_err(|e| io("creating", &folder, &e))?;
        let revision = definition.revision();
        let mut draft = Draft {
            folder,
            head: Head {
                format: 1,
                id,
                owner,
                kind,
                status: Status::Open,
                saved: Some(revision.clone()),
                history: vec![author.step("create", &revision)],
                revision,
                checkpoints: Vec::new(),
                against,
            },
        };
        let _held = draft.hold()?;
        draft.keep(definition, content)?;
        draft.write()?;
        Ok(draft)
    }

    /// Waits until nobody else changes it, and reads it again.
    pub fn hold(&mut self) -> Result<Held, CommandError> {
        let path = self.folder.join(LOCK);
        let file = lock::open(&path, true).map_err(|e| io("opening", &path, &e))?;
        // Where the file system has no locks, the guards still hold.
        let held = lock::wait(file).map_err(|lock::Busy| {
            CommandError::unavailable(format!(
                "another REDA is changing the draft {}; try again",
                self.head.id
            ))
        })?;
        let held = Held(held);
        if let Some(drafts) = self.folder.parent()
            && let Some(now) = Draft::open(drafts, self.head.id)?
        {
            self.head = now.head;
        }
        Ok(held)
    }

    /// Refuses an edit made from another revision than the current one.
    pub fn expect(&self, revision: &str) -> Result<(), CommandError> {
        if self.head.revision == revision {
            return Ok(());
        }
        let mut error = CommandError::conflict(format!(
            "the draft has changed: it is at revision {}, and this was made from {revision}. \
             Read it again and repeat the edit on what it is now",
            self.head.revision
        ));
        let since = (self.head.history.iter()).position(|s| s.revision == revision);
        let steps = since.map_or(&[][..], |at| &self.head.history[at + 1..]);
        // What the caller hasn't seen, as far as the old revision is still known.
        let changed = (since.is_some())
            .then(|| (self.definition(Some(revision)), self.definition(None)))
            .and_then(|(from, to)| Some(super::patch::diff(&from.ok()?, &to.ok()?)));
        error.details = Some(json!({
            "diagnostic": "draft.stale", "draft": self.head.id,
            "revision": self.head.revision, "expected_revision": revision,
            "changed": changed, "steps": steps,
        }));
        Err(error)
    }

    /// The definition at `revision`, or the current one.
    pub fn definition(&self, revision: Option<&str>) -> Result<Definition, CommandError> {
        let revision = revision.unwrap_or(&self.head.revision);
        let path = self.folder.join(REVISIONS).join(revision);
        let known = is_digest(revision) && path.is_file();
        if !known {
            return Err(CommandError::not_found(format!(
                "the draft {} has no revision {revision:.80}",
                self.head.id
            )));
        }
        let bytes = std::fs::read(&path).map_err(|e| io("reading", &path, &e))?;
        if sha256_hex(&bytes) != revision {
            return Err(CommandError::rejected(format!(
                "{} was changed outside REDA; restore a checkpoint or another revision",
                path.display()
            )));
        }
        Definition::stored(&bytes)
            .map_err(|why| CommandError::rejected(format!("{}: {why}", path.display())))
    }

    /// The bytes of a file the draft names, checked.
    pub fn content(&self, digest: &str) -> Option<Vec<u8>> {
        let bytes = std::fs::read(self.folder.join(CONTENT).join(digest)).ok()?;
        (is_digest(digest) && sha256_hex(&bytes) == digest).then_some(bytes)
    }

    /// Writes the definition and the files it brings along, which nothing names yet.
    fn keep(&self, definition: &Definition, content: &Content) -> Result<(), CommandError> {
        let write = |kind: &str, name: &str, bytes: &[u8]| {
            let folder = self.folder.join(kind);
            let path = folder.join(name);
            let there = std::fs::read(&path).is_ok_and(|b| b == bytes);
            let done = match there {
                true => Ok(()),
                false => std::fs::create_dir_all(&folder).and_then(|()| write_atomic(&path, bytes)),
            };
            done.map_err(|e| io("writing", &path, &e))
        };
        for digest in definition.digests() {
            match content.get(&digest) {
                Some(bytes) => write(CONTENT, &digest, bytes)?,
                None if self.content(&digest).is_some() => {}
                None => {
                    return Err(CommandError::rejected(format!(
                        "the file {digest} isn't in the draft; submit the definition with it"
                    )));
                }
            }
        }
        let text = definition.text();
        write(REVISIONS, &definition.revision(), text.as_bytes())
    }

    fn write(&self) -> Result<(), CommandError> {
        let path = self.folder.join(HEAD);
        let mut text = serde_json::to_vec(&self.head)
            .map_err(|e| CommandError::internal(format!("draft.json: {e}")))?;
        text.push(b'\n');
        write_atomic(&path, &text).map_err(|e| io("writing", &path, &e))
    }

    /// Makes `definition` the current one. The draft must be [held](Draft::hold).
    pub fn advance(
        &mut self,
        _held: &Held,
        definition: &Definition,
        content: &Content,
        against: BTreeMap<Uuid, Origin>,
        (what, author): (&str, &Author),
    ) -> Result<(), CommandError> {
        self.keep(definition, content)?;
        let before = self.head.clone();
        self.head.revision = definition.revision();
        self.head.status = Status::Open;
        self.head.against.extend(against);
        self.head
            .history
            .push(author.step(what, &self.head.revision));
        self.write().inspect_err(|_| self.head = before)
    }

    /// Changes what is said about the draft, and not its definition.
    pub fn note(
        &mut self,
        _held: &Held,
        (what, author): (&str, &Author),
        change: impl FnOnce(&mut Head, &mut Step),
    ) -> Result<(), CommandError> {
        let before = self.head.clone();
        let mut step = author.step(what, &self.head.revision);
        change(&mut self.head, &mut step);
        self.head.history.push(step);
        self.write().inspect_err(|_| self.head = before)
    }

    /// The digests of the photos kept for its review.
    pub fn private(&self) -> BTreeSet<String> {
        let entries = std::fs::read_dir(self.folder.join(PRIVATE));
        (entries.into_iter().flatten().flatten())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// Refuses a definition that brings a private photo along: photos are for comparing in
    /// the review, and never leave the draft.
    pub fn without_photos(&self, definition: &Definition) -> Result<(), CommandError> {
        let photos = self.private();
        let Some(photo) = definition
            .digests()
            .into_iter()
            .find(|d| photos.contains(d))
        else {
            return Ok(());
        };
        let place = (definition.resources.iter()).find(|(_, r)| r.sha256 == photo);
        let place = place.map_or("a Model package", |(file, _)| file.as_str());
        let mut error = CommandError::rejected(format!(
            "{place} is a private photo that was added to the draft's review. Remove it from \
             the definition: photos aren't exported or accepted"
        ));
        error.details = Some(json!({"diagnostic": "evidence.private_image", "sha256": photo}));
        Err(error)
    }
}
