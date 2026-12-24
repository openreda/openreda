//! Changing several files of a Project folder as one.
//!
//! A save replaces, adds and removes files. Whatever stops it, a full disk or a lost power
//! supply, the folder holds all of the old files or all of the new ones, at the latest once
//! [`settle`] has run, which opening, saving and reverting do first.
//!
//! [`commit`] works in this order, each step on disk before the next begins:
//!
//! 1. [`MANIFEST`] in [`FOLDER`] names every file with the hash it has and will have.
//! 2. Each file to be replaced or removed is copied to `old/`, and each new one is written
//!    under a temp name beside its place, so on the same file system.
//! 3. The new set is read back as a whole, and `ready` is written. Nothing has changed
//!    until here.
//! 4. Removed files go and new ones are renamed into place, each only while its place still
//!    holds what the manifest says.
//! 5. Every file is read once more, and [`MARKER`] is written: the change is made.
//! 6. Files for the trash go there, and [`FOLDER`] is cleared.
//!
//! [`settle`] puts the old files back when there is no marker, and does step 6 when there
//! is one. It judges by what the files hold, not by how far the save says it came, so it can
//! itself be stopped and run again. A file someone else changed in between is never
//! overwritten: `settle` then changes nothing and reports [`Unsettled`], and the user
//! chooses with [`resolve`].

use std::fmt;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use reda_command::{CommandError, Trash};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::fs::{lock, sync_folder};
use crate::recovery::hash;
use crate::resolve::files;

/// The folder of a change under way, in the Project's `.reda/`.
pub const FOLDER: &str = "save";
/// What the change does, in [`FOLDER`].
pub const MANIFEST: &str = "transaction.json";
/// Present once both sets are on disk: until then no file has been replaced.
const READY: &str = "ready";
/// Present once every new file is in its place. It holds the manifest's hash.
pub const MARKER: &str = "committed";
/// The file that is locked while a Project folder is read or changed, in `.reda/`.
const LOCK: &str = "save.lock";
/// The copies of the files as they were, in [`FOLDER`].
const OLD: &str = "old";

/// One file to change. Paths are relative to the Project folder, `/`-separated.
#[derive(Clone, Debug)]
pub struct Change {
    pub path: String,
    /// What it will hold; `None` removes it.
    pub new: Option<Vec<u8>>,
}

/// What a file holds; `None` when it is not there.
type Content = Option<Vec<u8>>;

/// Says why the folder as it will be is no good, given a reader of it.
pub(crate) type Check<'a> =
    &'a dyn Fn(&dyn Fn(&str) -> std::io::Result<Vec<u8>>) -> Result<(), String>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    files: Vec<File>,
    /// Files that go to the trash once the change is made.
    trash: Vec<Doomed>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    path: String,
    /// The hash of what it held; `None` when it was not there.
    old: Option<String>,
    /// The hash of what it will hold; `None` when it goes.
    new: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Doomed {
    path: String,
    hash: String,
}

/// What [`settle`] did about a save that was stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// It had not replaced every file: the Project is as before that save.
    RolledBack,
    /// It had replaced every file: the Project is as that save left it.
    Finished,
    /// The user chose which files stay ([`resolve`]).
    Chosen,
}

/// A save that was stopped and has been settled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Recovered {
    pub outcome: Outcome,
    /// The files that save was changing, relative to the Project folder.
    pub files: Vec<String>,
    /// Copies made of files changed outside REDA before they were replaced as chosen.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<String>,
}

/// Which files [`resolve`] keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    /// Every file as it was before the save that was stopped.
    Before,
    /// Every file as that save was to leave it. One edited since stays as edited.
    After,
    /// The files as they are on disk now, whatever mixture that is.
    AsOnDisk,
}

/// Why a stopped save can't be settled without the user. Nothing was changed.
#[derive(Clone, Debug)]
pub enum Unsettled {
    /// These files are neither as before nor as after the save: changed outside REDA.
    Changed(PathBuf, Vec<String>),
    /// The record of the save, or a copy it made, is damaged.
    Damaged(PathBuf, String),
    /// Another REDA is reading or saving the Project.
    Busy(PathBuf),
    /// Reading or writing failed.
    Io(String),
}

impl fmt::Display for Unsettled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const CHOOSE: &str = "Choose what to keep with `project.recover`; nothing was changed";
        match self {
            Unsettled::Changed(folder, files) => write!(
                f,
                "a save of {} was interrupted, and {} changed outside REDA since. {CHOOSE}",
                folder.display(),
                files.join(", ")
            ),
            Unsettled::Damaged(folder, why) => write!(
                f,
                "a save of {} was interrupted and can't be undone: {why}. {CHOOSE}",
                folder.display()
            ),
            Unsettled::Busy(folder) => write!(
                f,
                "another REDA is saving {}; try again in a moment",
                folder.display()
            ),
            Unsettled::Io(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Unsettled {}

impl From<Unsettled> for CommandError {
    fn from(e: Unsettled) -> CommandError {
        let text = e.to_string();
        let (mut error, reason) = match &e {
            Unsettled::Changed(..) => (CommandError::conflict(text), "save_interrupted"),
            Unsettled::Damaged(..) => (CommandError::conflict(text), "save_interrupted"),
            Unsettled::Busy(_) => (CommandError::conflict(text), "project_busy"),
            Unsettled::Io(..) => return CommandError::internal(text),
        };
        let mut details = json!({ "reason": reason });
        if let Unsettled::Changed(_, files) = &e {
            details["files"] = json!(files);
        }
        error.details = Some(details);
        error
    }
}

fn failed(what: &str, path: &Path, e: &std::io::Error) -> Unsettled {
    Unsettled::Io(format!("{what} {}: {e}", path.display()))
}

/// What a test does to a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fate {
    Go,
}

/// The disk as a change writes it: every step goes through [`Disk::step`], so a test can
/// stop before and after each one.
#[derive(Default)]
pub(crate) struct Disk<'p> {
    pub probe: Option<&'p mut dyn FnMut(&str) -> Fate>,
    /// The program is gone, as far as the test goes.
    pub dead: bool,
}

impl Disk<'_> {
    fn ask(&mut self, step: &str) -> std::io::Result<()> {
        let stopped = || std::io::Error::other(format!("stopped at {step}"));
        if self.dead {
            return Err(stopped());
        }
        match self.probe.as_mut().map_or(Fate::Go, |probe| probe(step)) {
            Fate::Go => Ok(()),
        }
    }

    fn step<T>(
        &mut self,
        name: &str,
        path: &Path,
        op: impl FnOnce() -> std::io::Result<T>,
    ) -> Result<T, Unsettled> {
        let io = |e: std::io::Error| failed(name, path, &e);
        self.ask(name).map_err(io)?;
        let done = op().map_err(io)?;
        self.ask(name).map_err(io)?;
        Ok(done)
    }
}

/// Holds the Project folder: no other REDA reads or changes its files meanwhile.
pub(crate) struct Lock(#[allow(dead_code)] Option<std::fs::File>);

impl Lock {
    /// The lock of `folder`, once no one else has it. Reading makes no file: where there is
    /// none to lock, no save has begun.
    pub fn to_read(folder: &Path) -> Result<Lock, Unsettled> {
        let path = files::below(folder, &format!(".reda/{LOCK}")).ok();
        match path.and_then(|path| lock::open(&path, false).ok()) {
            Some(file) => Lock::wait(folder, file),
            None => Ok(Lock(None)),
        }
    }

    /// The lock of `folder`, to change its files under it.
    pub fn to_write(folder: &Path) -> Result<Lock, Unsettled> {
        let path = files::below(folder, &format!(".reda/{LOCK}"))
            .map_err(|why| Unsettled::Io(format!("locking {}: {why}", folder.display())))?;
        let file = lock::open(&path, true).map_err(|e| failed("writing", &path, &e))?;
        Lock::wait(folder, file)
    }

    fn wait(folder: &Path, file: std::fs::File) -> Result<Lock, Unsettled> {
        // Where the file system has no locks, the steps below still hold.
        let held = lock::wait(file);
        held.map(Lock)
            .map_err(|lock::Busy| Unsettled::Busy(folder.to_owned()))
    }
}

/// Makes `changes` in `folder` as one, then sends the files `doomed` names to `trash`. The
/// files it can't trash stay where they are and are returned. `check` is given a reader of
/// the folder as it will be, before anything in it changes.
///
/// On an error nothing has changed, unless the folder became unwritable in the middle; then
/// the next [`settle`] puts it right.
pub(crate) fn commit(
    folder: &Path,
    changes: Vec<Change>,
    doomed: &[String],
    trash: Option<&dyn Trash>,
    check: Check<'_>,
    disk: &mut Disk<'_>,
) -> Result<Vec<String>, CommandError> {
    // Settling follows no link, so what it could not settle isn't begun.
    let names = (changes.iter().map(|c| &c.path)).chain(doomed);
    for path in names {
        files::place(folder, path).map_err(|why| {
            CommandError::rejected(format!(
                "{why}, so nothing in {} was changed",
                folder.display()
            ))
        })?;
    }
    let state = folder.join(".reda");
    // Git is to see nothing of what follows.
    disk.step("creating", &state, || crate::fs::state_folder(folder))?;
    let _lock = Lock::to_write(folder)?;
    settle_locked(folder, trash, disk)?;
    if self::state(folder).join(MANIFEST).exists() {
        return Err(CommandError::internal(format!(
            "an earlier save of {} is finished but can't be cleared up; nothing was saved",
            folder.display()
        )));
    }

    let read = |rel: &str| {
        let path = folder.join(rel);
        read_if_there(&path).map_err(|e| failed("reading", &path, &e))
    };
    let mut files = Vec::new();
    let mut contents = Vec::new();
    for change in changes {
        let old = read(&change.path)?;
        let file = File {
            old: old.as_deref().map(hash),
            new: change.new.as_deref().map(hash),
            path: change.path,
        };
        files.push(file);
        contents.push((old, change.new));
    }
    let mut manifest = Manifest {
        version: 1,
        files,
        trash: Vec::new(),
    };
    for path in doomed {
        if let Some(bytes) = read(path)? {
            let hash = hash(&bytes);
            // A new file with the very same content in its place is not the old one.
            if !manifest.holds(path, &hash) {
                manifest.trash.push(Doomed {
                    path: path.clone(),
                    hash,
                });
            }
        }
    }
    // Where only the case of a name changes, the removal of the old one may take this one.
    let needed: Vec<bool> = (manifest.files.iter())
        .map(|f| f.old != f.new || (f.new.is_some() && manifest.removes_twin(f)))
        .collect();
    let mut keep = needed.iter().copied();
    contents.retain(|_| keep.next().expect("one for each"));
    let mut keep = needed.iter().copied();
    (manifest.files).retain(|_| keep.next().expect("one for each"));
    if manifest.files.is_empty() && manifest.trash.is_empty() {
        return Ok(Vec::new());
    }

    if let Err(mut error) = make(folder, &manifest, contents, check, disk) {
        if disk.dead {
            return Err(error);
        }
        // Whatever is in the way of this may be in the way of undoing it too, and the first
        // error is the one to tell.
        match settle_locked(folder, trash, disk) {
            // Only the very last flush failed.
            Ok(Some(done)) if done.outcome == Outcome::Finished => return Ok(Vec::new()),
            Ok(_) => {}
            Err(undo) => {
                error.message = format!(
                    "{}. The files could not all be put back yet ({undo}); opening the \
                     Project again does it",
                    error.message
                );
            }
        }
        return Err(error);
    }
    // The change is made. What is left to do can be done by the next `settle` as well.
    let Ok(left) = finish(folder, &manifest, trash, disk) else {
        return Ok(Vec::new());
    };
    let _ = clear(folder, &manifest, disk);
    Ok(left)
}

/// Steps 1 to 5.
fn make(
    folder: &Path,
    manifest: &Manifest,
    contents: Vec<(Content, Content)>,
    check: Check<'_>,
    disk: &mut Disk<'_>,
) -> Result<(), CommandError> {
    let state = state(folder);
    // Without a manifest, whatever is here is left over from a change that is settled.
    if state.exists() {
        disk.step("clearing", &state, || std::fs::remove_dir_all(&state))?;
    }
    let old = state.join(OLD);
    disk.step("creating", &old, || std::fs::create_dir_all(&old))?;
    let text = manifest.text();
    let path = state.join(MANIFEST);
    disk.step("writing the manifest", &path, || {
        crate::fs::write_atomic(&path, &text)?;
        sync_folder(&state)?;
        sync_folder(&folder.join(".reda"))
    })?;

    let mut written = Vec::new();
    for (i, (file, (old, new))) in manifest.files.iter().zip(&contents).enumerate() {
        if let Some(bytes) = old {
            let path = kept(folder, i);
            disk.step("keeping the old file", &path, || {
                std::fs::write(&path, bytes)
            })?;
            written.push(path);
        }
        if let Some(bytes) = new {
            let path = staged(folder, &file.path);
            disk.step("writing", &folder.join(&file.path), || {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                create(&path)?.write_all(bytes)
            })?;
            written.push(path);
        }
    }
    let folders = manifest.folders(folder);
    disk.step("flushing", &old, || {
        crate::fs::flush(&written)?;
        sync_folder(&old)?;
        folders.iter().try_for_each(|f| sync_folder(f))
    })?;

    let candidate = |rel: &str| match manifest.files.iter().find(|f| f.path == rel) {
        Some(File { new: Some(_), .. }) => std::fs::read(staged(folder, rel)),
        Some(_) => Err(ErrorKind::NotFound.into()),
        None => std::fs::read(folder.join(rel)),
    };
    for file in manifest.files.iter().filter(|f| f.new.is_some()) {
        let read = candidate(&file.path).ok().as_deref().map(hash);
        if read != file.new {
            return Err(CommandError::internal(format!(
                "{} did not read back as it was written; nothing was changed",
                file.path
            )));
        }
    }
    check(&candidate).map_err(|why| {
        CommandError::internal(format!(
            "the saved Project would not open again, so nothing was changed: {why}"
        ))
    })?;

    let ready = state.join(READY);
    disk.step("writing the ready mark", &ready, || {
        write_new(&ready, b"")?;
        sync_folder(&state)
    })?;

    // Removals first: where names differ in case only, the old one is the new one's place.
    let (gone, new): (Vec<&File>, Vec<&File>) =
        manifest.files.iter().partition(|f| f.new.is_none());
    for file in gone.into_iter().chain(new) {
        let path = folder.join(&file.path);
        let now = hash_of(&path)?;
        if now != file.old && !(now.is_none() && manifest.removes_twin(file)) {
            let mut error = CommandError::conflict(format!(
                "{} changed outside REDA during the save, so nothing was saved",
                file.path
            ));
            error.details = Some(json!({ "reason": "changed_outside", "files": [file.path] }));
            return Err(error);
        }
        if file.new.is_none() {
            disk.step("removing", &path, || match std::fs::remove_file(&path) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            })?;
        } else {
            let from = staged(folder, &file.path);
            disk.step("replacing", &path, || std::fs::rename(&from, &path))?;
        }
    }
    disk.step("flushing", folder, || {
        folders.iter().try_for_each(|f| sync_folder(f))
    })?;
    for file in &manifest.files {
        let now = hash_of(&folder.join(&file.path))?;
        if now != file.new && !now.is_some_and(|h| manifest.holds(&file.path, &h)) {
            return Err(CommandError::conflict(format!(
                "{} changed outside REDA during the save, so nothing was saved",
                file.path
            )));
        }
    }
    let marker = state.join(MARKER);
    disk.step("writing the commit marker", &marker, || {
        crate::fs::write_atomic(&marker, hash(&text).as_bytes())?;
        sync_folder(&state)
    })?;
    Ok(())
}

/// Whether a save of the files in `folder` was interrupted and waits to be settled. Only
/// looks.
pub(crate) fn is_interrupted(folder: &Path) -> bool {
    state(folder).join(MANIFEST).exists()
}

/// Settles a save of the Project in `folder` that was stopped, if there is one. The files
/// it was to send to the trash go to `trash`, or stay without one.
pub fn settle(folder: &Path, trash: Option<&dyn Trash>) -> Result<Option<Recovered>, Unsettled> {
    let lock = Lock::to_read(folder)?;
    settle_with(folder, trash, &lock)
}

/// [`settle`] for a caller that has the lock and goes on to read the files under it.
pub(crate) fn settle_with(
    folder: &Path,
    trash: Option<&dyn Trash>,
    _: &Lock,
) -> Result<Option<Recovered>, Unsettled> {
    settle_locked(folder, trash, &mut Disk::default())
}

fn settle_locked(
    folder: &Path,
    trash: Option<&dyn Trash>,
    disk: &mut Disk<'_>,
) -> Result<Option<Recovered>, Unsettled> {
    let Some((manifest, stage)) = Manifest::read(folder)? else {
        return Ok(None);
    };
    let outcome = match stage {
        Stage::Committed => {
            // The Project is whole either way; only the deleted files are still to go.
            if finish(folder, &manifest, trash, disk).is_err() {
                return Ok(Some(manifest.recovered(Outcome::Finished)));
            }
            Outcome::Finished
        }
        Stage::Replacing => {
            roll_back(folder, &manifest, disk)?;
            Outcome::RolledBack
        }
        Stage::Preparing => Outcome::RolledBack,
    };
    // Left where it is, it is found settled the next time.
    let _ = clear(folder, &manifest, disk);
    Ok(Some(manifest.recovered(outcome)))
}

/// Puts every file back as it was, or changes nothing.
fn roll_back(folder: &Path, manifest: &Manifest, disk: &mut Disk<'_>) -> Result<(), Unsettled> {
    let mut now = Vec::new();
    let mut changed = Vec::new();
    for file in &manifest.files {
        let mut hash = hash_of(&folder.join(&file.path))?;
        if (hash.as_ref()).is_some_and(|h| !manifest.knows(&file.path, h)) {
            // Changed outside REDA. While the new file still waits beside it, it was never
            // replaced, so the change is one to the old file and stays.
            if file.new.is_some() && hash_of(&staged(folder, &file.path))? == file.new {
                hash = file.old.clone();
            } else {
                changed.push(file.path.clone());
            }
        }
        now.push(hash);
    }
    if !changed.is_empty() {
        return Err(Unsettled::Changed(folder.to_owned(), changed));
    }
    restore(folder, manifest, &now, disk)
}

/// Puts back every file of which `now` is not the old content.
fn restore(
    folder: &Path,
    manifest: &Manifest,
    now: &[Option<String>],
    disk: &mut Disk<'_>,
) -> Result<(), Unsettled> {
    let mut back = Vec::new();
    for (i, (file, now)) in manifest.files.iter().zip(now).enumerate() {
        let Some(old) = &file.old else { continue };
        if now.as_ref() == Some(old) {
            continue;
        }
        let copy = kept(folder, i);
        let bytes = read_if_there(&copy).map_err(|e| failed("reading", &copy, &e))?;
        match bytes {
            Some(bytes) if hash(&bytes) == *old => back.push((file, bytes)),
            _ => {
                return Err(Unsettled::Damaged(
                    folder.to_owned(),
                    format!("the copy of {} is missing or damaged", file.path),
                ));
            }
        }
    }
    for (file, now) in manifest.files.iter().zip(now) {
        if file.old.is_none() && now.is_some() {
            let path = folder.join(&file.path);
            disk.step("removing", &path, || match std::fs::remove_file(&path) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            })?;
        }
    }
    for (file, bytes) in &back {
        let path = folder.join(&file.path);
        let temp = staged(folder, &file.path);
        disk.step("putting back", &path, || {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            write_new(&temp, bytes)?;
            std::fs::rename(&temp, &path)
        })?;
    }
    disk.step("flushing", folder, || {
        (manifest.folders(folder).iter()).try_for_each(|f| sync_folder(f))
    })?;
    for (file, _) in &back {
        if hash_of(&folder.join(&file.path))? != file.old {
            return Err(Unsettled::Changed(
                folder.to_owned(),
                vec![file.path.clone()],
            ));
        }
    }
    Ok(())
}

/// Step 6 but for clearing up: sends what the manifest dooms to `trash`, and returns what
/// stays in the folder because it could not.
fn finish(
    folder: &Path,
    manifest: &Manifest,
    trash: Option<&dyn Trash>,
    disk: &mut Disk<'_>,
) -> Result<Vec<String>, Unsettled> {
    let mut left = Vec::new();
    for doomed in &manifest.trash {
        let mut name = doomed.path.clone();
        if hash_of(&folder.join(&name))?.as_ref() != Some(&doomed.hash) {
            // A new file took its place. The old one goes to the trash under a name of its
            // own, so taking it out again overwrites nothing.
            let Some(i) = manifest.twin(&doomed.path, &doomed.hash) else {
                continue;
            };
            let copy = kept(folder, i);
            let bytes = std::fs::read(&copy).map_err(|e| failed("reading", &copy, &e))?;
            name = beside(folder, &doomed.path, "deleted", &doomed.hash)?;
            let path = folder.join(&name);
            disk.step("keeping the deleted file", &path, || {
                write_new(&path, &bytes)
            })?;
        }
        let path = folder.join(&name);
        let gone = match trash {
            Some(trash) => (disk.step("trashing", &path, || trash.trash(&path))).is_ok(),
            None => false,
        };
        if disk.dead {
            return Err(Unsettled::Io("stopped".into()));
        }
        // A trash may move the file and still report a failure.
        if !gone && path.symlink_metadata().is_ok() {
            left.push(name);
        }
    }
    Ok(left)
}

/// Clears [`FOLDER`] and the temp files, the manifest before the copies it is about: without
/// one, nothing here is wanted any more.
fn clear(folder: &Path, manifest: &Manifest, disk: &mut Disk<'_>) -> Result<(), Unsettled> {
    let remove = |path: &Path| match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    for file in &manifest.files {
        let path = staged(folder, &file.path);
        disk.step("removing", &path, || remove(&path))?;
    }
    let state = state(folder);
    let path = state.join(MANIFEST);
    disk.step("removing", &path, || {
        remove(&path)?;
        sync_folder(&state)
    })?;
    disk.step("removing", &state, || std::fs::remove_dir_all(&state))
}

/// Settles a stopped save as the user chose. A file changed outside REDA that `choice`
/// replaces is first copied beside itself, so no choice loses one.
pub fn resolve(
    folder: &Path,
    choice: Choice,
    trash: Option<&dyn Trash>,
) -> Result<Option<Recovered>, Unsettled> {
    let _lock = Lock::to_write(folder)?;
    let disk = &mut Disk::default();
    if choice == Choice::AsOnDisk {
        let state = state(folder);
        let manifest = match Manifest::read(folder) {
            Ok(None) => return Ok(None),
            Ok(Some((manifest, _))) => Some(manifest),
            Err(Unsettled::Damaged(..)) => None,
            Err(e) => return Err(e),
        };
        let files: Vec<String> = (manifest.iter().flat_map(|m| &m.files))
            .map(|f| f.path.clone())
            .collect();
        // The copies stay, out of the way of the next save.
        let aside = (1..)
            .map(|n| folder.join(".reda").join(format!("{FOLDER}-set-aside-{n}")))
            .find(|p| !p.exists())
            .expect("there is always another number");
        disk.step("setting aside", &aside, || std::fs::rename(&state, &aside))?;
        for (i, path) in files.iter().enumerate() {
            let _ = std::fs::rename(staged(folder, path), aside.join(format!("new-{i}")));
        }
        return Ok(Some(Recovered {
            outcome: Outcome::Chosen,
            files,
            kept: Vec::new(),
        }));
    }
    let Some((manifest, stage)) = Manifest::read(folder)? else {
        return Ok(None);
    };
    // A save that replaced nothing or everything leaves no choice.
    if stage != Stage::Replacing {
        return settle_locked(folder, trash, disk);
    }
    let now: Vec<Option<String>> = (manifest.files.iter())
        .map(|f| hash_of(&folder.join(&f.path)))
        .collect::<Result<_, _>>()?;
    let wanted = |f: &File| match choice {
        Choice::After => f.new.clone(),
        _ => f.old.clone(),
    };
    // Everything needed must be there before anything is touched.
    let mut contents = Vec::new();
    for (i, (file, now)) in manifest.files.iter().zip(&now).enumerate() {
        let want = wanted(file);
        if *now == want {
            continue;
        }
        let from = match choice {
            Choice::After => staged(folder, &file.path),
            _ => kept(folder, i),
        };
        let bytes = match &want {
            None => None,
            Some(want) => {
                let bytes = read_if_there(&from)
                    .map_err(|e| failed("reading", &from, &e))?
                    .filter(|b| hash(b) == *want);
                if bytes.is_none() {
                    // The new file was in place when it was edited: the edit is to that
                    // one, and stays.
                    let edited = now.as_ref().is_some_and(|h| !manifest.knows(&file.path, h));
                    if choice == Choice::After && edited {
                        continue;
                    }
                    return Err(Unsettled::Damaged(
                        folder.to_owned(),
                        format!("the copy of {} to put there is missing", file.path),
                    ));
                }
                bytes
            }
        };
        contents.push((file, now, bytes));
    }
    let mut copies = Vec::new();
    for (file, now, _) in &contents {
        let Some(edited) = now.as_ref().filter(|h| !manifest.knows(&file.path, h)) else {
            continue;
        };
        let name = beside(folder, &file.path, "edited", edited)?;
        let (from, to) = (folder.join(&file.path), folder.join(&name));
        disk.step("copying", &to, || write_new(&to, &std::fs::read(&from)?))?;
        copies.push(name);
    }
    for (file, _, bytes) in contents {
        let path = folder.join(&file.path);
        match bytes {
            None => disk.step("removing", &path, || std::fs::remove_file(&path))?,
            Some(bytes) => disk.step("replacing", &path, || {
                crate::fs::write_in_folder(&path, &bytes)
            })?,
        }
    }
    if choice == Choice::After {
        let _ = finish(folder, &manifest, trash, disk);
    }
    clear(folder, &manifest, disk)?;
    Ok(Some(Recovered {
        kept: copies,
        ..manifest.recovered(Outcome::Chosen)
    }))
}

/// How far a change came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// No file has been replaced yet.
    Preparing,
    /// Some may have been.
    Replacing,
    /// All have been.
    Committed,
}

impl Manifest {
    /// The manifest in `folder` and how far its change came; `None` when none is under way.
    ///
    /// The folder may have come from anyone. So neither what the manifest names nor what
    /// REDA keeps beside it leads out of the folder: a name that climbs out, or goes through
    /// a link, is damage.
    fn read(folder: &Path) -> Result<Option<(Manifest, Stage)>, Unsettled> {
        if !is_interrupted(folder) {
            return Ok(None);
        }
        let state = state(folder);
        if files::is_link(&folder.join(".reda")) {
            return Err(Unsettled::Io(format!(
                "a save of {} was interrupted, and its .reda is a link, which isn't followed. \
                 Put a folder there instead, or remove the link; nothing was changed",
                folder.display()
            )));
        }
        let damaged = |why: String| Unsettled::Damaged(folder.to_owned(), why);
        for name in [MANIFEST, READY, MARKER, OLD] {
            files::below(folder, &format!(".reda/{FOLDER}/{name}")).map_err(damaged)?;
        }
        let path = state.join(MANIFEST);
        let text = match read_if_there(&path) {
            Ok(Some(text)) => text,
            Ok(None) => return Ok(None),
            Err(e) => return Err(failed("reading", &path, &e)),
        };
        let mut manifest: Manifest =
            serde_json::from_slice(&text).map_err(|e| damaged(format!("its record: {e}")))?;
        if manifest.version != 1 {
            return Err(damaged("a newer REDA made it, which can settle it".into()));
        }
        let path = state.join(MARKER);
        let marker = read_if_there(&path).map_err(|e| failed("reading", &path, &e))?;
        let stage = if marker.is_some_and(|m| m == hash(&text).as_bytes()) {
            Stage::Committed
        } else if state.join(READY).exists() {
            Stage::Replacing
        } else {
            Stage::Preparing
        };
        manifest.stay_in(folder, stage).map_err(damaged)?;
        // The trash would get what a link is to, or the link. It stays where it is.
        (manifest.trash).retain(|doomed| !files::is_link(&folder.join(&doomed.path)));
        Ok(Some((manifest, stage)))
    }

    /// Says which name leads out of `folder`, if one does.
    fn stay_in(&self, folder: &Path, stage: Stage) -> Result<(), String> {
        for (i, file) in self.files.iter().enumerate() {
            let path = files::place(folder, &file.path)?;
            let mut read = vec![kept(folder, i)];
            // Only while the files are being replaced is any of them read or written.
            if stage == Stage::Replacing {
                read.extend([path, staged(folder, &file.path)]);
            }
            for path in read {
                if files::is_link(&path) {
                    return Err(format!(
                        "{} is a link, which isn't followed",
                        path.display()
                    ));
                }
            }
        }
        (self.trash.iter()).try_for_each(|d| files::place(folder, &d.path).map(drop))
    }

    fn text(&self) -> Vec<u8> {
        let mut text = serde_json::to_vec_pretty(self).expect("a manifest is plain data");
        text.push(b'\n');
        text
    }

    /// The files whose name is `path` but for case, which may be the same file on disk.
    fn twins(&self, path: &str) -> impl Iterator<Item = (usize, &File)> {
        let path = path.to_lowercase();
        (self.files.iter().enumerate()).filter(move |(_, f)| f.path.to_lowercase() == path)
    }

    /// Whether the content `hash` at `path` is from before or after the change.
    fn knows(&self, path: &str, hash: &str) -> bool {
        (self.twins(path)).any(|(_, f)| [&f.old, &f.new].into_iter().flatten().any(|h| h == hash))
    }

    /// Whether the change puts the content `hash` at `path`.
    fn holds(&self, path: &str, hash: &str) -> bool {
        (self.twins(path)).any(|(_, f)| f.new.as_deref() == Some(hash))
    }

    /// The file at `path` that held `hash`, by its place in the list.
    fn twin(&self, path: &str, hash: &str) -> Option<usize> {
        (self.twins(path))
            .find(|(_, f)| f.old.as_deref() == Some(hash))
            .map(|(i, _)| i)
    }

    /// Whether the change removes another spelling of `file`'s name.
    fn removes_twin(&self, file: &File) -> bool {
        (self.twins(&file.path)).any(|(_, f)| f.path != file.path && f.new.is_none())
    }

    /// Every folder that has a file changed.
    fn folders(&self, folder: &Path) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = (self.files.iter())
            .filter_map(|f| folder.join(&f.path).parent().map(Path::to_owned))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    fn recovered(&self, outcome: Outcome) -> Recovered {
        Recovered {
            outcome,
            // What REDA keeps for itself is no file of the Project.
            files: (self.files.iter().map(|f| f.path.clone()))
                .filter(|path| !path.starts_with(".reda/"))
                .collect(),
            kept: Vec::new(),
        }
    }
}

fn state(folder: &Path) -> PathBuf {
    folder.join(".reda").join(FOLDER)
}

/// Where file `i` of the manifest is kept as it was.
fn kept(folder: &Path, i: usize) -> PathBuf {
    state(folder).join(OLD).join(i.to_string())
}

/// The temp name of the new `path`, beside it.
fn staged(folder: &Path, path: &str) -> PathBuf {
    let path = folder.join(path);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.reda-save"))
}

/// A free name beside `path`, as `Main (deleted).redasch`, or one that holds `content`
/// already: a step done again.
fn beside(folder: &Path, path: &str, what: &str, content: &str) -> Result<String, Unsettled> {
    let (stem, extension) = path.rsplit_once('.').unwrap_or((path, ""));
    for n in 1.. {
        let number = if n == 1 {
            String::new()
        } else {
            format!(" {n}")
        };
        let name = format!("{stem} ({what}{number}).{extension}");
        if files::is_link(&folder.join(&name)) {
            continue;
        }
        match hash_of(&folder.join(&name))? {
            Some(other) if other != content => {}
            _ => return Ok(name),
        }
    }
    unreachable!("there is always another number")
}

fn read_if_there(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn hash_of(path: &Path) -> Result<Option<String>, Unsettled> {
    match read_if_there(path) {
        Ok(bytes) => Ok(bytes.as_deref().map(hash)),
        Err(e) => Err(failed("reading", path, &e)),
    }
}

/// A new, empty file at `path`, in place of what is there: writing over that would follow a
/// link.
fn create(path: &Path) -> std::io::Result<std::fs::File> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    (std::fs::OpenOptions::new().write(true).create_new(true)).open(path)
}

/// Writes a file no one reads yet, and flushes it.
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}
