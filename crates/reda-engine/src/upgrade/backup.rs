//! The copy of the original files that is made before an upgrade replaces them.
//!
//! `<root>/<owner UUID>/v<formats>-<UTC time>[-n]/` holds [`MANIFEST`] and the files as they
//! were under [`FILES`]. A Project's are the Project file, its Documents, all of `models/`
//! and the Project Libraries in its folder; what `.reda/` holds is left out. A backup has its
//! name only once every file in it was read back and what it is of opened from it.
//!
//! While it is made its folder is `.<name>.<process>`, with the file [`UNFINISHED`] in it,
//! locked by the REDA that makes it. A folder like that whose lock is free was left by a
//! REDA that was stopped, and the next backup of the same owner clears it away.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use reda_command::{CommandError, Timestamp};
use reda_model::{Project, Uuid};
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Plan;
use crate::resolve::{GENERATED, RESOLVED, files};
use crate::{models, store};

/// What a backup holds, in its folder.
pub(crate) const MANIFEST: &str = "manifest.json";
/// The folder in a backup with the files as they were.
pub(crate) const FILES: &str = "files";
/// Present while a backup is made: the owner's UUID.
pub(crate) const UNFINISHED: &str = "unfinished";

/// What a backup is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OwnerKind {
    Project,
    Library,
    /// A file by itself, such as a Fab Preset.
    File,
    /// The user's settings: `preferences.toml`, `keymap.toml` and the Saved Layouts.
    Settings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub kind: OwnerKind,
    /// The Project's or the Library's; for a file by itself one that follows from its path.
    pub uuid: Uuid,
    pub name: String,
    /// The Project file, the Library's folder, the file or the config folder, where it was.
    pub path: PathBuf,
}

/// What a backup was made before.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// An upgrade to a newer format.
    #[default]
    Upgrade,
    /// Another backup's files were put in their place.
    Restore,
}

/// The manifest of a backup.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub owner: Owner,
    /// Which of `files` opens it.
    pub opens: String,
    /// Only a part of the Library: what an upgrade of some of its elements replaced, and
    /// what those need.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    #[serde(default)]
    pub reason: Reason,
    /// When it was made, in UTC.
    pub made: String,
    pub from_formats: BTreeSet<u32>,
    pub to_format: u32,
    pub files: Vec<File>,
}

/// One file of a backup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct File {
    /// Relative to the folder the files were in, `/`-separated.
    pub path: String,
    /// The permission bits it had; null where there are none.
    pub mode: Option<u32>,
    pub bytes: u64,
    pub sha256: String,
}

/// A copy of the original files, read back and opened after it was made.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Backup {
    /// Its folder.
    pub path: PathBuf,
    /// The Project file, the Library file or the file in it, which opens as it is.
    pub opens: PathBuf,
    pub files: usize,
    pub bytes: u64,
}

/// What [`make`] copies.
pub(crate) struct Originals<'a> {
    pub owner: Owner,
    /// Where the files are.
    pub folder: &'a Path,
    /// Every file, relative to `folder`.
    pub files: BTreeSet<String>,
    /// What those of the plan held when it was made.
    pub planned: BTreeMap<&'a str, &'a str>,
    /// Which of `files` opens it.
    pub opens: String,
    pub partial: bool,
    pub reason: Reason,
    pub from_formats: BTreeSet<u32>,
    pub to_format: u32,
    /// The plan, for the details of a refusal.
    pub plan: Value,
}

/// Opens what a backup is of from the folder with its files, or says why it can't be.
pub(crate) type Open<'a> = &'a dyn Fn(&Path) -> Result<(), String>;

/// Copies the originals into a new folder under `root`. On an error there is no backup and
/// nothing else has changed. `tick` hears of each file before it is copied, and can stop it.
pub(crate) fn make(
    root: &Path,
    of: &Originals<'_>,
    open: Open<'_>,
    now: Timestamp,
    tick: &mut dyn FnMut() -> Result<(), CommandError>,
) -> Result<Backup, CommandError> {
    let failed = |why: String| {
        let what = match of.owner.kind {
            OwnerKind::Settings => "the settings of an earlier REDA",
            _ => "the original files",
        };
        let mut error = CommandError::rejected(format!(
            "{what} could not be copied to {}, so nothing was changed: {why}{}",
            root.display(),
            match of.owner.kind {
                OwnerKind::Project =>
                    ". Choose another folder for the backup, or save the upgraded Project \
                     somewhere else and leave the original as it is",
                OwnerKind::Library | OwnerKind::File => ". Choose another folder for the backup",
                OwnerKind::Settings => "",
            }
        ));
        error.details = Some(json!({
            "reason": "migration.backup_failed", "backup_root": root, "plan": of.plan,
        }));
        error
    };
    // Where the config and data folders are one, the settings' backups are among them.
    if of.owner.kind != OwnerKind::Settings
        && (std::path::absolute(root).ok()).is_some_and(|root| root.starts_with(of.folder))
    {
        let whose = match of.owner.kind {
            OwnerKind::Project => "the Project's own folder",
            OwnerKind::Library => "the Library's own folder",
            OwnerKind::File | OwnerKind::Settings => "the file's own folder",
        };
        return Err(failed(format!("it is in {whose}")));
    }
    let owner = root.join(of.owner.uuid.to_string());
    clear_unfinished(&owner, of.owner.uuid);

    let formats: Vec<String> = of.from_formats.iter().map(u32::to_string).collect();
    // `2026-01-01 12:30:00 UTC` as `20260101T123000Z`.
    let time: String = (now.utc().trim_end_matches(" UTC").chars())
        .filter_map(|c| match c {
            '-' | ':' => None,
            ' ' => Some('T'),
            c => Some(c),
        })
        .collect();
    let name = format!("v{}-{time}Z", formats.join("+"));
    let made = owner.join(format!(".{name}.{}", crate::fs::process_id()));
    let mut mark = match mark_unfinished(&made, of.owner.uuid) {
        Ok(mark) => Some(mark),
        Err(why) => {
            let _ = std::fs::remove_file(made.join(UNFINISHED));
            let _ = std::fs::remove_dir(&made);
            return Err(failed(why));
        }
    };
    let mut stopped = None;
    let result = (|| {
        let manifest = copy(&made, of, now, &mut || {
            tick().map_err(|e| {
                let why = e.message.clone();
                stopped = Some(e);
                why
            })
        })?;
        verify(&made, &manifest)?;
        open(&made.join(FILES))?;
        let mut path = owner.join(&name);
        let mut n = 1;
        while path.exists() {
            n += 1;
            path = owner.join(format!("{name}-{n}"));
        }
        if cfg!(windows) {
            // A folder with an open file in it can't be renamed there.
            mark = None;
        }
        std::fs::rename(&made, &path).map_err(|e| at(&path, &e))?;
        Ok((path, manifest))
    })();
    drop(mark);
    let (path, manifest) = result.map_err(|why: String| {
        let _ = std::fs::remove_dir_all(&made);
        stopped.unwrap_or_else(|| failed(why))
    })?;
    let _ = std::fs::remove_file(path.join(UNFINISHED));
    Ok(Backup {
        opens: path.join(FILES).join(&of.opens),
        path,
        files: manifest.files.len(),
        bytes: manifest.files.iter().map(|f| f.bytes).sum(),
    })
}

fn at(path: &Path, e: &std::io::Error) -> String {
    format!("{}: {e}", path.display())
}

/// Makes the folder `made` with the mark that it is being made, held as long as the file
/// that is returned.
fn mark_unfinished(made: &Path, owner: Uuid) -> Result<std::fs::File, String> {
    let path = made.join(UNFINISHED);
    let io = |e: std::io::Error| at(&path, &e);
    std::fs::create_dir_all(made).map_err(io)?;
    let mut mark = std::fs::File::create(&path).map_err(io)?;
    // Without locks on this disk the mark is only cleared once it is old.
    let _ = mark.try_lock();
    mark.write_all(owner.to_string().as_bytes()).map_err(io)?;
    mark.sync_all().map_err(io)?;
    Ok(mark)
}

fn is_number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// What follows `v<formats>-<time>Z` in `name`, when it starts with that.
fn after_time(name: &str) -> Option<&str> {
    let (formats, rest) = name.strip_prefix('v')?.split_once('-')?;
    let (time, rest) = rest.split_once('Z')?;
    let (day, time) = time.split_once('T')?;
    let is_time = day.len() == 8 && is_number(day) && time.len() == 6 && is_number(time);
    (is_time && formats.split('+').all(is_number)).then_some(rest)
}

/// Whether `name` is the name of a backup of ours while it is made or deleted:
/// `.v<formats>-<time>Z.<process>`.
fn is_unfinished_name(name: &str) -> bool {
    (name.strip_prefix('.').and_then(after_time))
        .and_then(|rest| rest.strip_prefix('.'))
        .is_some_and(is_number)
}

/// Whether `name` is the name of a finished backup: `v<formats>-<time>Z[-n]`.
pub(crate) fn is_finished_name(name: &str) -> bool {
    after_time(name).is_some_and(|rest| match rest.strip_prefix('-') {
        Some(n) => is_number(n),
        None => rest.is_empty(),
    })
}

/// Clears away what a REDA that was stopped left of the backups it was making for `owner`,
/// in `folder`: a folder that has the name and the mark of one and that no REDA holds. A
/// finished backup has neither, and is never touched. Best effort: what can't be removed
/// stays.
fn clear_unfinished(folder: &Path, owner: Uuid) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let path = entry.path();
        if !entry.file_type().is_ok_and(|t| t.is_dir())
            || !name.to_str().is_some_and(is_unfinished_name)
            || !(is_barely_begun(&path) || is_abandoned(&path.join(UNFINISHED), owner))
        {
            continue;
        }
        let _ = clear(&path);
    }
}

/// Removes the folder `path` with what a backup holds, the mark last. Anything else in it
/// keeps the folder.
fn clear(path: &Path) -> std::io::Result<()> {
    let gone = |result: std::io::Result<()>| match result {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    gone(std::fs::remove_dir_all(path.join(FILES)))?;
    gone(std::fs::remove_file(path.join(MANIFEST)))?;
    let mut left = std::fs::read_dir(path)?.flatten();
    if left.all(|e| e.file_name() == UNFINISHED) {
        gone(std::fs::remove_file(path.join(UNFINISHED)))?;
        std::fs::remove_dir(path)?;
    }
    Ok(())
}

/// Deletes the finished backup of `owner` in the folder `path`. It first gets the name and
/// the mark of an unfinished one: when this is stopped, the next backup clears the rest.
pub(crate) fn remove(path: &Path, owner: Uuid) -> Result<(), String> {
    let known = [MANIFEST, FILES, UNFINISHED];
    let mut entries = std::fs::read_dir(path).map_err(|e| at(path, &e))?.flatten();
    if let Some(other) = entries.find(|e| !known.iter().any(|k| e.file_name() == *k)) {
        let other = other.file_name();
        return Err(format!(
            "it also holds {}, which isn't REDA's",
            other.to_string_lossy()
        ));
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (Some((time, _)), Some(folder)) = (name.split_once('Z'), path.parent()) else {
        return Err("it has not the name of a backup".into());
    };
    let doomed = folder.join(format!(".{time}Z.{}", crate::fs::process_id()));
    if doomed.exists() {
        return Err(format!("{} is in the way", doomed.display()));
    }
    let mark = mark_unfinished(path, owner)?;
    // A folder with an open file in it can't be renamed on Windows.
    drop(mark);
    std::fs::rename(path, &doomed).map_err(|e| {
        let _ = std::fs::remove_file(path.join(UNFINISHED));
        at(path, &e)
    })?;
    clear(&doomed).map_err(|e| at(&doomed, &e))
}

/// Gives a restored file the permission bits it had. Failing to loses nothing of it.
#[cfg(unix)]
pub(crate) fn set_mode(path: &Path, mode: Option<u32>) {
    use std::os::unix::fs::PermissionsExt as _;
    if let Some(mode) = mode {
        // Never one its owner can't read or write: what restored it goes on using it.
        let mode = std::fs::Permissions::from_mode(mode & 0o777 | 0o600);
        let _ = std::fs::set_permissions(path, mode);
    }
}

#[cfg(not(unix))]
pub(crate) fn set_mode(_: &Path, _: Option<u32>) {}

/// Whether the folder `path` holds nothing but a mark that was never written, if that: REDA
/// was stopped, or the disk was full, right as it began.
fn is_barely_begun(path: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    entries.flatten().all(|e| {
        let free = || std::fs::File::open(e.path()).is_ok_and(|f| f.try_lock().is_ok());
        e.file_name() == UNFINISHED && e.metadata().is_ok_and(|m| m.len() == 0) && free()
    })
}

/// Whether the mark at `path` is `owner`'s and no running REDA holds it.
fn is_abandoned(path: &Path, owner: Uuid) -> bool {
    const OLD: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
    let ours = std::fs::read_to_string(path).is_ok_and(|text| text == owner.to_string());
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    ours && match file.try_lock() {
        Ok(()) => true,
        Err(std::fs::TryLockError::WouldBlock) => false,
        // No locks here: a backup never takes a day.
        Err(std::fs::TryLockError::Error(_)) => (file.metadata().and_then(|m| m.modified()))
            .is_ok_and(|time| time.elapsed().is_ok_and(|age| age > OLD)),
    }
}

/// What a backup of the open Project copies, for `plan`.
pub(crate) fn of_project<'a>(
    project: &Project,
    folder: &'a Path,
    plan: &'a Plan,
) -> Result<Originals<'a>, CommandError> {
    let mut files: BTreeSet<String> = plan.files.iter().map(|f| f.path.clone()).collect();
    if folder.join(models::FOLDER).is_dir() {
        let prefix = format!("{}/", models::FOLDER);
        list(&folder.join(models::FOLDER), &prefix, &mut files)?;
    }
    for library in &project.props().libraries {
        files.extend(library_files(folder, library)?);
    }
    let opens = store::project_file_path(Path::new(""), &project.props().name);
    Ok(Originals {
        owner: Owner {
            kind: OwnerKind::Project,
            uuid: project.uuid(),
            name: project.props().name.clone(),
            path: plan.path.clone(),
        },
        folder,
        files,
        planned: (plan.files.iter())
            .map(|f| (f.path.as_str(), f.sha256.as_str()))
            .collect(),
        opens: opens.to_string_lossy().into_owned(),
        partial: false,
        reason: Reason::Upgrade,
        from_formats: plan.files.iter().map(|f| f.from_format).collect(),
        to_format: plan.to_format,
        plan: json!(plan),
    })
}

/// Opens the Project of a backup, on its own.
pub(crate) fn open_project(files: &Path, opens: &str) -> Result<(), String> {
    store::open(&files.join(opens))
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Every file under `dir`, named from `prefix`. Hidden ones are left out, and symbolic links
/// are not followed.
pub(crate) fn list(
    dir: &Path,
    prefix: &str,
    out: &mut BTreeSet<String>,
) -> Result<(), CommandError> {
    let io = |e: std::io::Error| CommandError::internal(format!("reading {}", at(dir, &e)));
    for entry in std::fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type().map_err(io)?;
        if name.starts_with('.') {
            continue;
        }
        if kind.is_dir() {
            list(&entry.path(), &format!("{prefix}{name}/"), out)?;
        } else if kind.is_file() {
            out.insert(format!("{prefix}{name}"));
        }
    }
    Ok(())
}

/// Every file of the Library in `dir`, named from `prefix`: those [`list`] finds, and of what
/// REDA keeps in `.reda/` the last accepted state, which its families' Parts are read from,
/// and the shapes a script made, which resolving it again needs.
pub(crate) fn list_library(
    dir: &Path,
    prefix: &str,
    out: &mut BTreeSet<String>,
) -> Result<(), CommandError> {
    list(dir, prefix, out)?;
    for kept in [RESOLVED, GENERATED] {
        if let Ok(folder) = files::below(dir, kept)
            && folder.is_dir()
        {
            list(&folder, &format!("{prefix}{kept}/"), out)?;
        }
    }
    Ok(())
}

/// The files of the Project Library at `library`, by their paths in the Project folder.
/// None for one outside that folder or that isn't there.
pub(crate) fn library_files(
    folder: &Path,
    library: &str,
) -> Result<BTreeSet<String>, CommandError> {
    let library = library.trim_end_matches('/');
    let inside = !library.is_empty()
        && !library.starts_with('/')
        && !library.contains(['\\', ':'])
        && !library.split('/').any(|part| part == ".." || part == ".");
    let mut files = BTreeSet::new();
    if inside && folder.join(library).is_dir() {
        list_library(&folder.join(library), &format!("{library}/"), &mut files)?;
    }
    Ok(files)
}

fn copy(
    to: &Path,
    of: &Originals<'_>,
    now: Timestamp,
    tick: &mut dyn FnMut() -> Result<(), String>,
) -> Result<Manifest, String> {
    let (mut files, mut written) = (Vec::new(), Vec::new());
    for rel in &of.files {
        tick()?;
        let from = of.folder.join(rel);
        let bytes = std::fs::read(&from).map_err(|e| at(&from, &e))?;
        let sha256 = sha256_hex(&bytes);
        if (of.planned.get(rel.as_str())).is_some_and(|planned| *planned != sha256) {
            return Err(format!("{rel} changed since the preview"));
        }
        let path = to.join(FILES).join(rel);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| at(folder, &e))?;
        }
        std::fs::write(&path, &bytes).map_err(|e| at(&path, &e))?;
        written.push(path);
        files.push(File {
            path: rel.clone(),
            mode: mode(&from),
            bytes: bytes.len() as u64,
            sha256,
        });
    }
    crate::fs::flush(&written).map_err(|e| at(to, &e))?;
    let manifest = Manifest {
        version: 1,
        owner: of.owner.clone(),
        opens: of.opens.clone(),
        partial: of.partial,
        reason: of.reason,
        made: now.utc(),
        from_formats: of.from_formats.clone(),
        to_format: of.to_format,
        files,
    };
    let path = to.join(MANIFEST);
    let mut text = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    text.push(b'\n');
    // Straight to its name: the folder is an unfinished one, and a temp file beside it would
    // look like something that isn't REDA's.
    (std::fs::write(&path, &text))
        .and_then(|()| crate::fs::flush(std::slice::from_ref(&path)))
        .map_err(|e| at(&path, &e))?;
    Ok(manifest)
}

/// The permission bits of the original, for a restore; `None` where there are none.
#[cfg(unix)]
fn mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(path).ok()?.permissions().mode();
    Some(mode & 0o7777)
}

#[cfg(not(unix))]
fn mode(_: &Path) -> Option<u32> {
    None
}

/// Reads every file of the backup in `folder` and holds it against its manifest.
pub(crate) fn verify(folder: &Path, manifest: &Manifest) -> Result<(), String> {
    for file in &manifest.files {
        // The backup may have come from anyone, and holds its files itself.
        let path = files::below(folder, &format!("{FILES}/{}", file.path))?;
        let read = std::fs::read(&path).map_err(|e| at(&path, &e))?;
        if sha256_hex(&read) != file.sha256 {
            return Err(format!("{} is not as it was copied", path.display()));
        }
    }
    Ok(())
}
