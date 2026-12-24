//! `migration.backup.*` and `migration.recover`: the copies an upgrade made of the original
//! files, and getting them back.

use std::path::{Path, PathBuf};

use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Permission, Registry};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::project_recover::{ProjectRecoverResult, recover};
use crate::format::FileKind;
use crate::store::transaction::Choice;
use crate::upgrade::remember_backup_root;
use crate::upgrade::restore::{
    self, BackupInfo, BackupList, BackupState, DeletePlan, Restored, Unreadable, Unwanted,
};
use crate::{settings, store};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(BackupListCommand);
    registry.add(BackupGet);
    registry.add(BackupLocate);
    registry.add(BackupExport);
    registry.add(BackupRestore);
    registry.add(BackupDelete);
    registry.add(MigrationRecover);
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned())
}

/// Reports how far it is, and stops it when the caller asked for that.
fn tick(cx: &Context<'_>, done: usize, of: usize, file: &str) -> Result<(), CommandError> {
    cx.progress(done as f64, Some(of as f64), file);
    cx.check_cancelled()
}

fn left_out(params: &Value, name: &str) -> bool {
    params.get(name).is_none_or(Value::is_null)
}

pub struct BackupListCommand;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BackupListParams {
    /// Only the backups of what is or was here: a Project's folder or `.reda` file, a
    /// Library's folder, a file, or REDA's config folder.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// The folder to look in. Left out, the one used last and `upgrade-backups` in REDA's
    /// data folder.
    #[serde(default)]
    pub backup_root: Option<PathBuf>,
}

impl Command for BackupListCommand {
    const META: Meta = Meta {
        id: "migration.backup.list",
        title: "List Upgrade Backups",
        description: "Lists the copies of original files that were made before an upgrade or \
                      a restore replaced them, the newest first: what each is of, its \
                      formats, when it was made and how large it is. `protects` names the \
                      formats it is the newest backup for. The files themselves are only \
                      checked by migration.backup.get and before each use.",
        category: "project",
        icon: "project_open",
        kind: Kind::File,
    };
    type Params = BackupListParams;
    type Output = BackupList;

    fn paths(&self) -> &'static [&'static str] {
        &["path", "backup_root"]
    }

    /// It needs the session to know the folder, but only reads.
    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = Need::reads(params, &["path", "backup_root"]);
        if left_out(params, "backup_root") {
            needs.push(Need::own(Permission::Read));
        }
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: BackupListParams) -> Result<BackupList, CommandError> {
        let roots = restore::roots(cx.session()?, p.backup_root.as_deref());
        restore::list(&roots, p.path.as_deref())
    }
}

pub struct BackupGet;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BackupParams {
    /// The backup's folder, its `path` in migration.backup.list.
    pub backup: PathBuf,
}

impl Command for BackupGet {
    const META: Meta = Meta {
        id: "migration.backup.get",
        title: "Check Upgrade Backup",
        description: "Reads all of a backup and holds it against its manifest: whether it is \
                      whole, and for each file whether the original place still holds the \
                      same, something else or nothing. Writes nothing.",
        category: "project",
        icon: "find",
        kind: Kind::File,
    };
    type Params = BackupParams;
    type Output = BackupState;

    fn paths(&self) -> &'static [&'static str] {
        &["backup"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        Need::reads(params, &["backup"])
    }

    fn run(&self, cx: &mut Context<'_>, p: BackupParams) -> Result<BackupState, CommandError> {
        restore::state(&absolute(&p.backup), &mut |i, n, file| tick(cx, i, n, file))
    }
}

pub struct BackupLocate;

/// Where a backup and its original are.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Located {
    /// The backup's folder.
    pub folder: PathBuf,
    /// The file in it that opens the design as it was. Restore it before working on it.
    pub opens: PathBuf,
    /// Where the files were.
    pub original: PathBuf,
    /// Whether something is still there.
    pub original_exists: bool,
}

impl Command for BackupLocate {
    const META: Meta = Meta {
        id: "migration.backup.locate",
        title: "Locate Upgrade Backup",
        description: "Says where a backup's files are, and where the original files were.",
        category: "project",
        icon: "project_open",
        kind: Kind::File,
    };
    type Params = BackupParams;
    type Output = Located;

    fn paths(&self) -> &'static [&'static str] {
        &["backup"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        Need::reads(params, &["backup"])
    }

    fn run(&self, _: &mut Context<'_>, p: BackupParams) -> Result<Located, CommandError> {
        let backup: BackupInfo = restore::one(&absolute(&p.backup))?;
        Ok(Located {
            original_exists: backup.original.exists(),
            folder: backup.path,
            opens: backup.opens,
            original: backup.original,
        })
    }
}

pub struct BackupExport;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BackupExportParams {
    /// The backup's folder.
    pub backup: PathBuf,
    /// A new or an empty folder for the copy.
    pub destination: PathBuf,
}

impl Command for BackupExport {
    const META: Meta = Meta {
        id: "migration.backup.export",
        title: "Export Upgrade Backup",
        description: "Copies a whole backup, with its manifest, to a new folder, for another \
                      disk or person. The copy is read back, and migration.backup.restore \
                      takes it as it takes the original backup. A damaged backup is refused.",
        category: "project",
        icon: "save_all",
        kind: Kind::File,
    };
    type Params = BackupExportParams;
    type Output = Restored;

    fn paths(&self) -> &'static [&'static str] {
        &["backup", "destination"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = Need::reads(params, &["backup"]);
        needs.extend(Need::writes(params, &["destination"]));
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: BackupExportParams) -> Result<Restored, CommandError> {
        let backup = absolute(&p.backup);
        restore::export(&backup, &p.destination, &mut |i, n, file| {
            tick(cx, i, n, file)
        })
    }
}

pub struct BackupRestore;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BackupRestoreParams {
    /// The backup's folder.
    pub backup: PathBuf,
    /// A new or an empty folder to restore to. Left out, `<name>-restored` beside the
    /// original folder.
    #[serde(default)]
    pub destination: Option<PathBuf>,
    /// Puts the files back over the original ones instead.
    #[serde(default)]
    pub replace: bool,
    /// With `replace`: whoever owns the files agreed to the plan.
    #[serde(default)]
    pub approval: bool,
    /// With `replace`: the `preview_hash` of the plan that was agreed to.
    #[serde(default)]
    pub preview_hash: Option<String>,
    /// With `replace`: the folder for the copy of what is there now. Left out, the one used
    /// last, or `upgrade-backups` in REDA's data folder.
    #[serde(default)]
    pub backup_root: Option<PathBuf>,
}

impl Command for BackupRestore {
    const META: Meta = Meta {
        id: "migration.backup.restore",
        title: "Restore Upgrade Backup",
        description: "Writes a backup's files, byte for byte, to a new folder, by default \
                      beside the original, and leaves the original as it is. The backup is \
                      checked first and the files are read back. With `replace` they go over \
                      the original files instead. Without `approval` and the plan's \
                      `preview_hash` that is refused with the plan: what is replaced, added \
                      and left. What is there is then first copied to a backup of its own, \
                      and all files change or none. No file is removed. Refused while the \
                      Project is open.",
        category: "project",
        icon: "project_open",
        kind: Kind::File,
    };
    type Params = BackupRestoreParams;
    type Output = Restored;

    fn paths(&self) -> &'static [&'static str] {
        &["backup", "destination", "backup_root"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = Need::reads(params, &["backup"]);
        needs.extend(Need::writes(params, &["destination", "backup_root"]));
        if left_out(params, "destination") {
            // Where the original is follows from the backup. One that can't be read is
            // refused before anything is written.
            let original = (params.get("backup").and_then(Value::as_str)).and_then(|backup| {
                restore::writes_to(&absolute(Path::new(backup)), params["replace"] == true)
            });
            if let Some(path) = original {
                needs.extend(Need::writes(&json!({ "path": path }), &["path"]));
            }
            if params["replace"] == true && left_out(params, "backup_root") {
                needs.push(Need::own(Permission::FileWrite));
            }
        }
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: BackupRestoreParams) -> Result<Restored, CommandError> {
        let backup = absolute(&p.backup);
        if !p.replace {
            return restore::restore(&backup, p.destination.as_deref(), &mut |i, n, file| {
                tick(cx, i, n, file)
            });
        }
        if p.destination.is_some() {
            return Err(CommandError::invalid_params(
                "/destination",
                "give either a `destination` or `replace`",
            ));
        }
        let now = cx.now();
        let root = restore::root(cx.session()?, p.backup_root.as_deref());
        let approved = p.preview_hash.as_deref().filter(|_| p.approval);
        let location = cx.session()?.location.clone();
        let done = restore::replace_original(
            location.as_deref(),
            &backup,
            root.as_deref(),
            approved,
            now,
            &mut |i, n, file| tick(cx, i, n, file),
        )?;
        remember_backup_root(cx.session()?, p.backup_root.as_deref());
        if let (Some(format), Some(dirs)) = (done.settings_format, &cx.session()?.user_dirs)
            && done.folder == dirs.config
        {
            // An earlier REDA's are brought forward again, with a copy, before they change.
            settings::record(dirs, format)
                .map_err(|e| CommandError::internal(format!("writing state.json: {e}")))?;
        }
        Ok(done)
    }
}

pub struct BackupDelete;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BackupDeleteParams {
    /// These backups, by their folders.
    #[serde(default)]
    pub backups: Vec<PathBuf>,
    /// Those made more than this many days ago.
    #[serde(default)]
    pub older_than_days: Option<u32>,
    /// All but the newest this many of each Project, Library or file.
    #[serde(default)]
    pub keep: Option<u32>,
    /// The oldest, until the rest takes no more than this many bytes.
    #[serde(default)]
    pub max_bytes: Option<u64>,
    /// Deletes those in `backups` even when one is the newest of its format. The limits
    /// never take such a one.
    #[serde(default)]
    pub protected: bool,
    /// The folder the limits are about. Left out, the one used last and `upgrade-backups` in
    /// REDA's data folder.
    #[serde(default)]
    pub backup_root: Option<PathBuf>,
    /// The user agreed to the plan. Without it nothing is deleted and the plan is returned.
    #[serde(default)]
    pub approval: bool,
    /// With `approval`: the plan's `preview_hash`.
    #[serde(default)]
    pub preview_hash: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct BackupDeleteResult {
    pub plan: DeletePlan,
    /// The folders that are gone. Empty without `approval`.
    pub deleted: Vec<PathBuf>,
    /// The same as in the plan: asked for and still there.
    pub refused: Vec<Unreadable>,
}

impl Command for BackupDelete {
    const META: Meta = Meta {
        id: "migration.backup.delete",
        title: "Delete Upgrade Backups",
        description: "Deletes backups for good: the ones named, and those beyond the limits \
                      given. Without `approval` it only returns the plan. The newest backup \
                      of each format of a Project, Library or file is protected, as is every \
                      one of a part of a Library: only naming it with `protected` deletes \
                      it. One that an interrupted change may need stays. Nothing is ever \
                      deleted without this Command.",
        category: "project",
        icon: "delete",
        kind: Kind::File,
    };
    type Params = BackupDeleteParams;
    type Output = BackupDeleteResult;

    fn paths(&self) -> &'static [&'static str] {
        &["backups", "backup_root"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        let list = params["backups"].as_array().map_or(&[][..], Vec::as_slice);
        if params["approval"] != true {
            let mut needs = Need::reads_each(params, "backups");
            needs.extend(Need::reads(params, &["backup_root"]));
            needs.push(Need::own(Permission::Read));
            return needs;
        }
        let mut needs: Vec<Need> = (list.iter())
            .flat_map(|path| Need::writes(&json!({ "path": path }), &["path"]))
            .collect();
        needs.extend(Need::writes(params, &["backup_root"]));
        let limits = ["older_than_days", "keep", "max_bytes"];
        if needs.is_empty()
            || left_out(params, "backup_root") && limits.iter().any(|l| !left_out(params, l))
        {
            needs.push(Need::own(Permission::FileWrite));
        }
        needs
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: BackupDeleteParams,
    ) -> Result<BackupDeleteResult, CommandError> {
        let unwanted = Unwanted {
            backups: p.backups.iter().map(|b| absolute(b)).collect(),
            older_than_days: p.older_than_days,
            keep: p.keep,
            max_bytes: p.max_bytes,
        };
        let now = cx.now();
        let roots = restore::roots(cx.session()?, p.backup_root.as_deref());
        let plan = restore::delete_plan(&roots, &unwanted, p.protected, now)?;
        let deleted = match p.approval {
            false => Vec::new(),
            true if p.preview_hash.as_deref() == Some(plan.preview_hash.as_str()) => {
                restore::delete(&plan)?
            }
            true => {
                let changed = p.preview_hash.is_some();
                let what = "nothing was deleted";
                return Err(restore::not_approved(what, json!(plan), changed));
            }
        };
        Ok(BackupDeleteResult {
            refused: plan.refused.clone(),
            deleted,
            plan,
        })
    }
}

pub struct MigrationRecover;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MigrationRecoverParams {
    /// A Project's folder or `.reda` file, a Library's folder or a file in it, or a file by
    /// itself.
    pub path: PathBuf,
    /// Which files stay: `before` the interrupted change, `after` it, or `as_on_disk`. Left
    /// out, only what needs no choice is done.
    #[serde(default)]
    pub keep: Option<Choice>,
}

impl Command for MigrationRecover {
    const META: Meta = Meta {
        id: "migration.recover",
        title: "Recover Interrupted Upgrade",
        description: "Settles an upgrade or a restore that was interrupted, of a Project, a \
                      Library or a file by itself: the files are as before it or as after \
                      it. Like project.recover, which is for Projects alone.",
        category: "project",
        icon: "project_open",
        kind: Kind::File,
    };
    type Params = MigrationRecoverParams;
    type Output = ProjectRecoverResult;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: MigrationRecoverParams,
    ) -> Result<ProjectRecoverResult, CommandError> {
        let path = absolute(&p.path);
        let parent = || path.parent().map(Path::to_owned);
        let folder = match FileKind::of(&path) {
            _ if path.is_dir() => Some(path.clone()),
            // An element is in a folder of its kind in the Library.
            Some(FileKind::Symbol | FileKind::Footprint | FileKind::Part) => {
                let library = parent().and_then(|f| f.parent().map(Path::to_owned));
                library
                    .filter(|f| store::transaction::is_interrupted(f))
                    .or_else(parent)
            }
            _ => parent(),
        };
        match folder.filter(|f| f.is_dir()) {
            Some(folder) => recover(cx, &folder, p.keep),
            None => Err(CommandError::not_found(format!(
                "{} does not exist",
                p.path.display()
            ))),
        }
    }
}
