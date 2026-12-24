//! The upgrade backups there are, and getting the files back from one.
//!
//! Every use of a backup's files first holds them against its manifest. A restore makes a
//! new folder beside the original. Only when it is told to replace the original does it
//! write there: after a yes to the [`RestorePlan`], a verified copy of what is there now, and
//! as one change ([`transaction`](crate::store::transaction)). It removes no file: what
//! came since stays, and the plan names it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use reda_command::{CommandError, Session, Timestamp};
use reda_model::Uuid;
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::backup::{self, Backup, FILES, MANIFEST, Manifest, Originals, OwnerKind, Reason};
use super::{format_of, read_if_there};
use crate::format::{FORMAT, FileKind};
use crate::store::transaction::{self, Change, Disk};
use crate::{models, settings, store};

/// The `reason` of the refusal of a restore or a deletion that needs a yes to its plan.
pub const RESTORE_APPROVAL: &str = "migration.restore_approval_required";

/// Hears how many files are done, of how many, and which is next; can stop it.
type Tick<'a> = &'a mut dyn FnMut(usize, usize, &str) -> Result<(), CommandError>;

/// A backup, as its manifest says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BackupInfo {
    /// Its folder, which the other `migration.backup` Commands take as `backup`.
    pub path: PathBuf,
    pub kind: OwnerKind,
    /// The UUID of the Project or Library.
    pub owner: Uuid,
    pub name: String,
    /// Where the files were: the Project file, the Library's folder or the file.
    pub original: PathBuf,
    /// The file in the backup that opens it. The backup itself must stay as it is.
    pub opens: PathBuf,
    pub reason: Reason,
    /// It holds only some of the Library's files.
    pub partial: bool,
    /// When it was made, in UTC.
    pub made: String,
    pub formats: BTreeSet<u32>,
    pub files: usize,
    pub bytes: u64,
    /// The formats it is the newest backup for. While there are any, it is only deleted
    /// when that is asked for by name.
    pub protects: BTreeSet<u32>,
}

/// The backups under a folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BackupList {
    /// The folder new backups go to; left out when none is known. Unless it was asked for,
    /// the one in REDA's data folder was looked in too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_root: Option<PathBuf>,
    /// The newest first.
    pub backups: Vec<BackupInfo>,
    /// Folders among them that can't be read as a backup, with why. REDA leaves them alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreadable: Vec<Unreadable>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Unreadable {
    pub path: PathBuf,
    pub why: String,
}

/// How a backup stands against its manifest and against the original.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BackupState {
    pub backup: BackupInfo,
    /// Every file is there and as it was copied.
    pub whole: bool,
    /// What is wrong with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// Each file with what stands in its place now.
    pub files: Vec<BackedUp>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BackedUp {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub original: Now,
}

/// What is in a file's original place now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Now {
    /// The same file.
    Same,
    /// Another content.
    Changed,
    Missing,
}

/// What putting a backup's files over the original does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RestorePlan {
    pub backup: PathBuf,
    /// The folder whose files are replaced.
    pub folder: PathBuf,
    /// Files with another content, which is first copied to a new backup.
    pub replaces: Vec<String>,
    /// Files that aren't there now.
    pub adds: Vec<String>,
    /// Files that came since and stay where they are. The restored Project doesn't list its
    /// Documents among them.
    pub stays: Vec<String>,
    /// Names this plan: the restore takes it back.
    pub preview_hash: String,
}

/// What a restore or an export did.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Restored {
    /// The Project file, the Library's folder or the file, to open.
    pub path: PathBuf,
    pub folder: PathBuf,
    /// How many files were written.
    pub files: usize,
    /// Every one was read back and is byte for byte as in the backup.
    pub verified: bool,
    /// What was in the original place before, as a backup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<Backup>,
    /// The settings' format, where it was settings that went back.
    #[serde(skip)]
    pub(crate) settings_format: Option<u32>,
    /// What to look at.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn at(path: &Path, e: &std::io::Error) -> String {
    format!("{}: {e}", path.display())
}

/// The manifest of the backup in the folder `path`.
fn manifest(path: &Path) -> Result<Manifest, String> {
    let file = path.join(MANIFEST);
    let text = std::fs::read(&file).map_err(|e| at(&file, &e))?;
    let manifest: Manifest = serde_json::from_slice(&text).map_err(|e| at(&file, &e.into()))?;
    if manifest.version != 1 {
        return Err("a newer REDA made it".into());
    }
    // The names come from a file: they must stay in the folder.
    let inside = |p: &str| {
        let mut parts = Path::new(p).components().peekable();
        parts.peek().is_some() && parts.all(|c| matches!(c, Component::Normal(_)))
    };
    let names = manifest.files.iter().map(|f| &f.path);
    if let Some(path) = names.chain([&manifest.opens]).find(|p| !inside(p)) {
        return Err(format!("its manifest names {path:?}"));
    }
    Ok(manifest)
}

/// [`manifest`] of the backup a Command names.
fn given(path: &Path) -> Result<Manifest, CommandError> {
    if !path.join(MANIFEST).is_file() {
        return Err(CommandError::not_found(format!(
            "{} is not an upgrade backup: it has no {MANIFEST}",
            path.display()
        )));
    }
    manifest(path).map_err(|why| {
        CommandError::rejected(format!(
            "the backup {} can't be used: {why}",
            path.display()
        ))
    })
}

fn info(path: &Path, manifest: &Manifest) -> BackupInfo {
    BackupInfo {
        path: path.to_owned(),
        kind: manifest.owner.kind,
        owner: manifest.owner.uuid,
        name: manifest.owner.name.clone(),
        original: manifest.owner.path.clone(),
        opens: path.join(FILES).join(&manifest.opens),
        reason: manifest.reason,
        partial: manifest.partial,
        made: manifest.made.clone(),
        formats: manifest.from_formats.clone(),
        files: manifest.files.len(),
        bytes: manifest.files.iter().map(|f| f.bytes).sum(),
        protects: BTreeSet::new(),
    }
}

/// The folder a backup's files were in.
fn original_folder(kind: OwnerKind, path: &Path) -> PathBuf {
    match kind {
        OwnerKind::Library | OwnerKind::Settings => path.to_owned(),
        OwnerKind::Project | OwnerKind::File => path.parent().unwrap_or(Path::new("")).to_owned(),
    }
}

/// The folders backups are listed from: `asked`, or the one used last and REDA's own.
pub(crate) fn roots(session: &Session, asked: Option<&Path>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = root(session, asked).into_iter().collect();
    if asked.is_none()
        && let Some(own) = session.user_dirs.as_ref().map(super::own_backup_root)
        && !roots.contains(&own)
    {
        roots.push(own);
    }
    roots
}

/// The folder backups are looked for in: `asked`, or the one used last.
pub(crate) fn root(session: &Session, asked: Option<&Path>) -> Option<PathBuf> {
    super::backup_root(session, asked)
}

/// The backups under `roots`, or those of what is at `of` alone.
pub(crate) fn list(roots: &[PathBuf], of: Option<&Path>) -> Result<BackupList, CommandError> {
    let mut found = BackupList {
        backup_root: roots.first().cloned(),
        backups: Vec::new(),
        unreadable: Vec::new(),
    };
    let folders = |dir: &Path| -> Result<Vec<PathBuf>, CommandError> {
        let read = std::fs::read_dir(dir)
            .map_err(|e| CommandError::internal(format!("reading {}", at(dir, &e))))?;
        Ok((read.flatten())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect())
    };
    let mut owners = Vec::new();
    for root in roots.iter().filter(|r| r.is_dir()) {
        owners.extend(folders(root)?);
    }
    for owner in owners {
        let name = owner.file_name().unwrap_or_default().to_string_lossy();
        if name.parse::<Uuid>().is_err() {
            continue;
        }
        for path in folders(&owner)? {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if !backup::is_finished_name(&name) {
                continue;
            }
            match manifest(&path) {
                Ok(manifest) => found.backups.push(info(&path, &manifest)),
                Err(why) => found.unreadable.push(Unreadable { path, why }),
            }
        }
    }
    found.unreadable.sort_by(|a, b| a.path.cmp(&b.path));
    // The time sorts as text; of one second, the one made later has the higher number.
    let number = |b: &BackupInfo| {
        let name = b.path.file_name().unwrap_or_default().to_string_lossy();
        (name.rsplit_once("Z-")).map_or(1, |(_, n)| n.parse().unwrap_or(1_u32))
    };
    (found.backups)
        .sort_by(|a, b| (&b.made, number(b), &b.path).cmp(&(&a.made, number(a), &a.path)));
    protect(&mut found.backups);
    if let Some(of) = of {
        let of = std::path::absolute(of).unwrap_or_else(|_| of.to_owned());
        let is_it = |b: &BackupInfo| of == b.original || of == original_folder(b.kind, &b.original);
        found.backups.retain(is_it);
    }
    Ok(found)
}

/// The backup in the folder `path`, by its manifest alone.
pub(crate) fn one(path: &Path) -> Result<BackupInfo, CommandError> {
    Ok(info(path, &given(path)?))
}

/// Where restoring the backup at `path` without a destination writes: over the original, or
/// beside its folder. `None` for a restore that is refused.
pub(crate) fn writes_to(path: &Path, replace: bool) -> Option<PathBuf> {
    let manifest = manifest(path).ok()?;
    match replace {
        true => Some(original_folder(manifest.owner.kind, &manifest.owner.path)),
        false => beside_original(&manifest).ok(),
    }
}

/// Marks the newest whole backup of each owner for each format. `backups` are the newest
/// first. The ones made before a restore don't stand in for those of an upgrade, which hold
/// the files as they were before REDA first changed their format. One of a part of a Library
/// protects nothing but itself: another part may be in no other.
fn protect(backups: &mut [BackupInfo]) {
    let mut seen: BTreeSet<(Uuid, Reason, u32)> = BTreeSet::new();
    for backup in backups {
        backup.protects = (backup.formats.iter().copied())
            .filter(|format| match backup.partial {
                true => true,
                false => seen.insert((backup.owner, backup.reason, *format)),
            })
            .collect();
    }
}

/// Reads all of the backup at `path` and holds it against its manifest and the original.
pub(crate) fn state(path: &Path, tick: Tick<'_>) -> Result<BackupState, CommandError> {
    let manifest = given(path)?;
    let folder = original_folder(manifest.owner.kind, &manifest.owner.path);
    let mut files = Vec::new();
    for (i, file) in manifest.files.iter().enumerate() {
        tick(i, manifest.files.len(), &file.path)?;
        files.push(BackedUp {
            original: match read(&folder.join(&file.path))? {
                Some(bytes) if sha256_hex(&bytes) == file.sha256 => Now::Same,
                Some(_) => Now::Changed,
                None => Now::Missing,
            },
            path: file.path.clone(),
            bytes: file.bytes,
            sha256: file.sha256.clone(),
        });
    }
    let problem = backup::verify(path, &manifest).err();
    let mut info = info(path, &manifest);
    // Which formats it protects depends on the others of its owner.
    if let Some(root) = path.parent().and_then(Path::parent)
        && let Ok(all) = list(&[root.to_owned()], None)
        && let Some(listed) = all.backups.into_iter().find(|b| b.path == path)
    {
        info = listed;
    }
    Ok(BackupState {
        backup: info,
        whole: problem.is_none(),
        problem,
        files,
    })
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, CommandError> {
    read_if_there(path)
}

/// Refuses a backup that isn't as it was made. Nothing has been written.
fn checked(path: &Path) -> Result<Manifest, CommandError> {
    let manifest = given(path)?;
    backup::verify(path, &manifest).map_err(|why| {
        let mut error = CommandError::rejected(format!(
            "the backup is damaged, so nothing was written: {why}"
        ));
        error.details = Some(json!({"reason": "migration.backup_damaged", "backup": path}));
        error
    })?;
    Ok(manifest)
}

/// Makes the new folder `to` with `files`, each a path in it, where it is read from, its
/// hash and mode. It appears only when every file in it was read back.
fn new_folder(
    to: &Path,
    files: &[(String, PathBuf, String, Option<u32>)],
    tick: Tick<'_>,
) -> Result<(), CommandError> {
    let invalid = |why: String| CommandError::invalid_params("/destination", why);
    let empty = std::fs::read_dir(to).is_ok_and(|mut d| d.next().is_none());
    if to.exists() && !empty {
        return Err(invalid(format!(
            "{} is there already; name a new or an empty folder",
            to.display()
        )));
    }
    let (Some(name), Some(parent)) = (to.file_name(), to.parent()) else {
        return Err(invalid(format!("{} names no folder", to.display())));
    };
    let staging = parent.join(format!(".{}.reda-new", name.to_string_lossy()));
    let failed = |why: String| {
        CommandError::internal(format!(
            "{why}. Nothing was restored, and the backup is as it was"
        ))
    };
    let result = (|| {
        if staging.exists() {
            std::fs::remove_dir_all(&staging).map_err(|e| failed(at(&staging, &e)))?;
        }
        std::fs::create_dir_all(&staging).map_err(|e| failed(at(&staging, &e)))?;
        let mut written = Vec::new();
        for (i, (rel, from, _, _)) in files.iter().enumerate() {
            tick(i, files.len(), rel)?;
            let path = staging.join(rel);
            let copy = || {
                std::fs::create_dir_all(path.parent().unwrap_or(&staging))?;
                std::fs::write(&path, std::fs::read(from)?)
            };
            copy().map_err(|e| failed(at(&path, &e)))?;
            written.push(path);
        }
        crate::fs::flush(&written).map_err(|e| failed(at(&staging, &e)))?;
        for (path, (_, _, sha256, mode)) in written.iter().zip(files) {
            let bytes = std::fs::read(path).map_err(|e| failed(at(path, &e)))?;
            if sha256_hex(&bytes) != *sha256 {
                return Err(failed(format!("{} didn't read back", path.display())));
            }
            backup::set_mode(path, *mode);
        }
        if to.exists() {
            std::fs::remove_dir(to).map_err(|e| failed(at(to, &e)))?;
        }
        std::fs::rename(&staging, to).map_err(|e| failed(at(to, &e)))
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

/// The files of the backup at `path`, under `prefix` in a new folder.
fn sources(
    path: &Path,
    manifest: &Manifest,
    prefix: &str,
) -> Vec<(String, PathBuf, String, Option<u32>)> {
    (manifest.files.iter())
        .map(|f| {
            let from = path.join(FILES).join(&f.path);
            (
                format!("{prefix}{}", f.path),
                from,
                f.sha256.clone(),
                f.mode,
            )
        })
        .collect()
}

/// Copies the whole backup at `path` to the new folder `to`, from where it can be restored
/// too.
pub(crate) fn export(path: &Path, to: &Path, tick: Tick<'_>) -> Result<Restored, CommandError> {
    let manifest = checked(path)?;
    let to = std::path::absolute(to).unwrap_or_else(|_| to.to_owned());
    not_in_backup(path, &to)?;
    let mut files = sources(path, &manifest, &format!("{FILES}/"));
    let own = path.join(MANIFEST);
    let text = std::fs::read(&own).map_err(|e| CommandError::internal(at(&own, &e)))?;
    files.push((MANIFEST.into(), own, sha256_hex(&text), None));
    new_folder(&to, &files, tick)?;
    Ok(Restored {
        path: to.join(FILES).join(&manifest.opens),
        folder: to,
        files: files.len(),
        verified: true,
        previous: None,
        settings_format: None,
        warnings: Vec::new(),
    })
}

fn not_in_backup(backup: &Path, to: &Path) -> Result<(), CommandError> {
    match to.starts_with(backup) {
        true => Err(CommandError::invalid_params(
            "/destination",
            "it is in the backup itself",
        )),
        false => Ok(()),
    }
}

/// The new folder a restore makes unless another is named: beside the original.
fn beside_original(manifest: &Manifest) -> Result<PathBuf, CommandError> {
    let folder = original_folder(manifest.owner.kind, &manifest.owner.path);
    let name = folder.file_name().map(|n| n.to_string_lossy().into_owned());
    match (name, folder.parent().filter(|p| p.is_dir())) {
        (Some(name), Some(parent)) => Ok((1..)
            .map(|n| match n {
                1 => parent.join(format!("{name}-restored")),
                n => parent.join(format!("{name}-restored-{n}")),
            })
            .find(|p| !p.exists())
            .expect("there is always another number")),
        _ => Err(CommandError::invalid_params(
            "/destination",
            format!(
                "the folder the files were in, {}, is gone; name a new one to restore them to",
                folder.display()
            ),
        )),
    }
}

/// Restores the backup at `path` to the new folder `to`, or beside the original.
pub(crate) fn restore(
    path: &Path,
    to: Option<&Path>,
    tick: Tick<'_>,
) -> Result<Restored, CommandError> {
    let manifest = checked(path)?;
    let to = match to {
        Some(to) => std::path::absolute(to).unwrap_or_else(|_| to.to_owned()),
        None => beside_original(&manifest)?,
    };
    not_in_backup(path, &to)?;
    let files = sources(path, &manifest, "");
    new_folder(&to, &files, tick)?;
    Ok(Restored {
        warnings: warnings(&manifest, &to),
        path: opened_at(&manifest, &to),
        folder: to,
        files: files.len(),
        verified: true,
        previous: None,
        settings_format: None,
    })
}

/// What to open of the files restored to `folder`.
fn opened_at(manifest: &Manifest, folder: &Path) -> PathBuf {
    match manifest.owner.kind {
        OwnerKind::Library | OwnerKind::Settings => folder.to_owned(),
        _ => folder.join(&manifest.opens),
    }
}

/// What the files don't find from `folder`: Project Libraries outside the Project's folder
/// are no part of its backup.
fn warnings(manifest: &Manifest, folder: &Path) -> Vec<String> {
    let mut warnings = Vec::new();
    if manifest.partial {
        warnings.push("the backup holds only some of the Library's files".into());
    }
    if manifest.owner.kind == OwnerKind::Project {
        match store::open(&folder.join(&manifest.opens)) {
            Ok(opened) => {
                let missing = (opened.project.props().libraries.iter())
                    .filter(|library| !folder.join(library).is_dir());
                warnings.extend(missing.map(|library| {
                    format!("the Project Library {library} isn't found from there")
                }));
            }
            Err(e) => warnings.push(format!("it doesn't open: {e}")),
        }
    }
    warnings
}

/// Every file of what is in `folder` now, that a backup of it would hold: what is in the
/// backup, every other REDA file beside it, and the Models.
fn present(manifest: &Manifest, folder: &Path) -> Result<BTreeSet<String>, CommandError> {
    let mut files: BTreeSet<String> = (manifest.files.iter())
        .map(|f| f.path.clone())
        .filter(|f| folder.join(f).is_file())
        .collect();
    match manifest.owner.kind {
        OwnerKind::File => {}
        OwnerKind::Settings => {
            let found = settings::files(folder)
                .map_err(|e| CommandError::internal(format!("reading {}", at(folder, &e))))?;
            files.extend(found);
        }
        OwnerKind::Library => {
            if !manifest.partial && folder.is_dir() {
                backup::list_library(folder, "", &mut files)?;
            }
        }
        OwnerKind::Project => {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let ours = matches!(
                    FileKind::of(Path::new(&name)),
                    Some(FileKind::Project | FileKind::Sheet | FileKind::Pcb)
                );
                if ours && !name.starts_with('.') && entry.path().is_file() {
                    files.insert(name);
                }
            }
            let models = folder.join(models::FOLDER);
            if models.is_dir() {
                backup::list(&models, &format!("{}/", models::FOLDER), &mut files)?;
            }
            // The Project Libraries of the backup, as they are now.
            for library in (store::open(&folder.join(&manifest.opens)).into_iter())
                .flat_map(|o| o.project.props().libraries.clone())
            {
                files.extend(backup::library_files(folder, &library)?);
            }
        }
    }
    Ok(files)
}

/// What stands in the way of replacing the original, now and as it was planned.
struct Replacement {
    manifest: Manifest,
    plan: RestorePlan,
    /// Every file there now with its hash.
    now: BTreeMap<String, String>,
}

fn replacement(path: &Path) -> Result<Replacement, CommandError> {
    let manifest = checked(path)?;
    let folder = original_folder(manifest.owner.kind, &manifest.owner.path);
    if transaction::is_interrupted(&folder) {
        return Err(CommandError::rejected(format!(
            "a save in {} was interrupted; settle that first with migration.recover",
            folder.display()
        )));
    }
    let mut now = BTreeMap::new();
    for rel in present(&manifest, &folder)? {
        if let Some(bytes) = read(&folder.join(&rel))? {
            now.insert(rel, sha256_hex(&bytes));
        }
    }
    let (mut replaces, mut adds) = (Vec::new(), Vec::new());
    for file in &manifest.files {
        match now.get(&file.path) {
            None => adds.push(file.path.clone()),
            Some(hash) if *hash != file.sha256 => replaces.push(file.path.clone()),
            Some(_) => {}
        }
    }
    let ours: BTreeSet<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    let stays = (now.keys())
        .filter(|rel| !ours.contains(rel.as_str()))
        .cloned()
        .collect();
    let hashed = json!({"manifest": manifest, "folder": folder, "now": now});
    let plan = RestorePlan {
        backup: path.to_owned(),
        folder,
        replaces,
        adds,
        stays,
        preview_hash: sha256_hex(hashed.to_string().as_bytes()),
    };
    Ok(Replacement {
        manifest,
        plan,
        now,
    })
}

/// Refuses for want of a yes to `plan`, or because it is no longer the one agreed to.
pub(crate) fn not_approved(what: &str, plan: serde_json::Value, changed: bool) -> CommandError {
    let mut error = match changed {
        true => CommandError::conflict(format!(
            "something changed since the preview, so {what}. Look at the new plan"
        )),
        false => CommandError::rejected(format!(
            "{what}: that needs `approval` and the plan's `preview_hash`"
        )),
    };
    let reason = match changed {
        true => "migration.plan_changed",
        false => RESTORE_APPROVAL,
    };
    error.details = Some(json!({"reason": reason, "plan": plan}));
    error
}

/// Puts the files of the backup at `path` back over the original, after a yes to the plan
/// that `approved` names, unless its folder is the one `open`. What is there is first copied
/// to a backup under `root`.
pub(crate) fn replace_original(
    open: Option<&Path>,
    path: &Path,
    root: Option<&Path>,
    approved: Option<&str>,
    now: Timestamp,
    tick: Tick<'_>,
) -> Result<Restored, CommandError> {
    let Replacement {
        manifest,
        plan,
        now: there,
    } = replacement(path)?;
    if approved != Some(plan.preview_hash.as_str()) {
        let what = "nothing was restored over the original files";
        return Err(not_approved(what, json!(plan), approved.is_some()));
    }
    let folder = plan.folder.clone();
    if open == Some(&*folder) {
        return Err(CommandError::rejected(
            "this Project is open; close it, or restore the backup to a new folder",
        ));
    }
    if plan.replaces.is_empty() && plan.adds.is_empty() {
        return Err(CommandError::rejected(
            "the original files are the same as those of the backup already",
        ));
    }
    let previous = match there.is_empty() {
        true => None,
        false => {
            let root = root.ok_or_else(|| {
                super::backup_root_required("name one in `backup_root`, or a `destination`")
            })?;
            Some(keep_present(&manifest, &plan, &there, root, now, tick)?)
        }
    };
    let mut changes = Vec::new();
    for file in &manifest.files {
        let from = path.join(FILES).join(&file.path);
        let bytes = std::fs::read(&from).map_err(|e| CommandError::internal(at(&from, &e)))?;
        if sha256_hex(&bytes) != file.sha256 {
            return Err(CommandError::internal(format!(
                "{} changed while it was read; nothing was restored",
                from.display()
            )));
        }
        changes.push(Change {
            path: file.path.clone(),
            new: Some(bytes),
        });
    }
    std::fs::create_dir_all(&folder).map_err(|e| CommandError::internal(at(&folder, &e)))?;
    // Under the lock: nothing may have been saved there since it was copied.
    let unchanged = |_: &dyn Fn(&str) -> std::io::Result<Vec<u8>>| {
        for file in &manifest.files {
            let hash = std::fs::read(folder.join(&file.path)).ok();
            if hash.map(|b| sha256_hex(&b)).as_ref() != there.get(&file.path) {
                return Err(format!("{} changed in the meantime", file.path));
            }
        }
        Ok(())
    };
    transaction::commit(
        &folder,
        changes,
        &[],
        None,
        &unchanged,
        &mut Disk::default(),
    )?;
    for file in &manifest.files {
        let path = folder.join(&file.path);
        let is_back = std::fs::read(&path).is_ok_and(|b| sha256_hex(&b) == file.sha256);
        if !is_back {
            return Err(CommandError::internal(format!(
                "{} didn't read back as it is in the backup; both backups are still there",
                path.display()
            )));
        }
        backup::set_mode(&path, file.mode);
    }
    Ok(Restored {
        path: opened_at(&manifest, &folder),
        files: plan.replaces.len() + plan.adds.len(),
        verified: true,
        previous,
        settings_format: (manifest.owner.kind == OwnerKind::Settings)
            .then(|| manifest.from_formats.first().copied().unwrap_or(1)),
        warnings: warnings(&manifest, &folder),
        folder,
    })
}

/// Copies what is in the original place now to a backup of its own.
fn keep_present(
    manifest: &Manifest,
    plan: &RestorePlan,
    there: &BTreeMap<String, String>,
    root: &Path,
    now: Timestamp,
    tick: Tick<'_>,
) -> Result<Backup, CommandError> {
    let mut formats = BTreeSet::new();
    for rel in there.keys() {
        // A Project's own files, without its Libraries, as for the backup of an upgrade.
        let counts = manifest.owner.kind != OwnerKind::Project || !rel.contains('/');
        if counts
            && FileKind::of(Path::new(rel)).is_some()
            && let Some(bytes) = read(&plan.folder.join(rel))?
        {
            formats.extend(format_of(&bytes));
        }
    }
    if formats.is_empty() {
        formats.insert(match manifest.owner.kind {
            OwnerKind::Settings => settings::FORMAT,
            _ => FORMAT,
        });
    }
    let opens = match there.contains_key(&manifest.opens) {
        true => manifest.opens.clone(),
        // The Project was renamed since.
        false => (there.keys())
            .find(|rel| FileKind::of(Path::new(rel)) == FileKind::of(Path::new(&manifest.opens)))
            .or_else(|| there.keys().next())
            .cloned()
            .unwrap_or_default(),
    };
    let originals = Originals {
        owner: manifest.owner.clone(),
        folder: &plan.folder,
        files: there.keys().cloned().collect(),
        planned: (there.iter())
            .map(|(rel, hash)| (rel.as_str(), hash.as_str()))
            .collect(),
        opens,
        partial: manifest.partial,
        reason: Reason::Restore,
        from_formats: formats,
        to_format: manifest.from_formats.last().copied().unwrap_or(FORMAT),
        plan: json!(plan),
    };
    let (mut i, of) = (0, there.len());
    // What is replaced may be what doesn't open: it is kept as it is.
    backup::make(root, &originals, &|_| Ok(()), now, &mut || {
        i += 1;
        tick(i - 1, of, "copying what is there now")
    })
}

/// Which backups to delete.
#[derive(Clone, Debug, Default)]
pub(crate) struct Unwanted {
    /// These, by their folders.
    pub backups: Vec<PathBuf>,
    /// Those older than this many days.
    pub older_than_days: Option<u32>,
    /// All but this many of the newest of each owner.
    pub keep: Option<u32>,
    /// The oldest, until what is left takes no more than this.
    pub max_bytes: Option<u64>,
}

/// What deleting backups does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeletePlan {
    pub deletes: Vec<BackupInfo>,
    pub bytes: u64,
    /// Asked for by name and not deleted: each with why.
    pub refused: Vec<Unreadable>,
    /// Names this plan: the deletion takes it back.
    pub preview_hash: String,
}

/// What deleting `unwanted` under `roots` does. With `protected` the ones asked for by name
/// go even when they are the newest for their format.
pub(crate) fn delete_plan(
    roots: &[PathBuf],
    unwanted: &Unwanted,
    protected: bool,
    now: Timestamp,
) -> Result<DeletePlan, CommandError> {
    let mut all = list(roots, None)?.backups;
    for path in &unwanted.backups {
        // One under another folder.
        if !all.iter().any(|b| b.path == *path)
            && let Some(root) = path.parent().and_then(Path::parent)
        {
            let there = list(&[root.to_owned()], None)?.backups;
            all.extend(there.into_iter().filter(|b| b.path == *path));
        }
    }
    // Settling an interrupted change may need it.
    let needed =
        |b: &BackupInfo| transaction::is_interrupted(&original_folder(b.kind, &b.original));
    let mut refused = Vec::new();
    let mut paths = BTreeSet::new();
    for path in &unwanted.backups {
        let why = match all.iter().find(|b| b.path == *path) {
            None => "it is no finished backup in a folder of backups",
            Some(b) if needed(b) => "a change to the original files was interrupted",
            Some(b) if !b.protects.is_empty() && !protected => {
                "it is the newest backup of files of its format; say so to delete it too"
            }
            Some(b) => {
                paths.insert(b.path.clone());
                continue;
            }
        };
        refused.push(Unreadable {
            path: path.clone(),
            why: why.into(),
        });
    }
    // The limits only ever take what nothing protects.
    let loose: Vec<&BackupInfo> = (all.iter())
        .filter(|b| b.protects.is_empty() && !needed(b))
        .collect();
    if let Some(days) = unwanted.older_than_days {
        let limit = Timestamp(now.0 - i64::from(days) * 86_400_000).utc();
        paths.extend((loose.iter().filter(|b| b.made < limit)).map(|b| b.path.clone()));
    }
    if let Some(keep) = unwanted.keep {
        let mut seen: BTreeMap<Uuid, u32> = BTreeMap::new();
        for backup in &all {
            let n = seen.entry(backup.owner).or_default();
            *n += 1;
            if *n > keep && loose.iter().any(|b| b.path == backup.path) {
                paths.insert(backup.path.clone());
            }
        }
    }
    if let Some(most) = unwanted.max_bytes {
        let mut left: u64 = (all.iter().filter(|b| !paths.contains(&b.path)))
            .map(|b| b.bytes)
            .sum();
        for backup in loose.iter().rev() {
            if left <= most {
                break;
            }
            if paths.insert(backup.path.clone()) {
                left -= backup.bytes;
            }
        }
    }
    let deletes: Vec<BackupInfo> = (all.into_iter())
        .filter(|b| paths.contains(&b.path))
        .collect();
    Ok(DeletePlan {
        bytes: deletes.iter().map(|b| b.bytes).sum(),
        preview_hash: sha256_hex(json!([deletes, refused]).to_string().as_bytes()),
        deletes,
        refused,
    })
}

/// Deletes the backups of `plan`, for good, and returns their folders.
pub(crate) fn delete(plan: &DeletePlan) -> Result<Vec<PathBuf>, CommandError> {
    let mut gone = Vec::new();
    for backup in &plan.deletes {
        backup::remove(&backup.path, backup.owner).map_err(|why| {
            CommandError::internal(format!(
                "{} could not be deleted: {why}. {} of {} are gone",
                backup.path.display(),
                gone.len(),
                plan.deletes.len()
            ))
        })?;
        gone.push(backup.path.clone());
    }
    Ok(gone)
}
