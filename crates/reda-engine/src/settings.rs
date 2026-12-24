//! Bringing the settings of an earlier REDA forward: `preferences.toml`, `keymap.toml` and
//! the Saved Layouts in the config folder.
//!
//! `state.json` says which REDA's settings those are ([`FORMAT`]). Before the first write to
//! older ones, or as the app starts, all of them are copied to a backup like that of an
//! upgrade, read back, and only then `preferences.toml` loses the keys this REDA can't use.
//! Without the copy nothing is written: the values that can't be read are at their defaults
//! for the session, and the files stay as they are.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use reda_command::{CommandError, Timestamp, UserDirs};
use reda_model::Uuid;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use crate::preferences::{self, KeyChange, KeyFate};
use crate::state;
use crate::store::transaction;
use crate::upgrade::Backup;
use crate::upgrade::backup::{self, Originals, Owner, OwnerKind, Reason};

/// The settings this REDA writes. Those of v0.4 and earlier, which `state.json` says nothing
/// about, are 1.
pub const FORMAT: u32 = 2;

/// The owner of the settings' backups.
const OWNER: Uuid = Uuid::from_u128(0x5e77_1465_0000_4000_8000_0000_0000_0001);

/// What bringing the settings forward does, or did.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct SettingsUpgrade {
    /// The format of the settings before; the same as `to_format` when there is nothing to
    /// do.
    pub from_format: u32,
    pub to_format: u32,
    /// The files there are, which are copied first.
    pub files: Vec<String>,
    /// Every key of `preferences.toml` that doesn't stay as it was, with its value.
    pub keys: Vec<KeyChange>,
    /// Why `preferences.toml` can't be read at all. It stays as it is, and every Preference
    /// is at its default until it is mended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreadable: Option<String>,
    /// The copy of the files as they were. Left out by a preview and when there were none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<Backup>,
}

impl SettingsUpgrade {
    /// Whether a value of the user's has no effect any more.
    pub fn loses(&self) -> bool {
        let lost = |k: &KeyChange| matches!(k.now, KeyFate::Dropped | KeyFate::Reset);
        self.unreadable.is_some() || self.keys.iter().any(lost)
    }
}

/// The files of the settings in `config`, relative to it.
pub(crate) fn files(config: &Path) -> std::io::Result<BTreeSet<String>> {
    let mut files: BTreeSet<String> = ["preferences.toml", "keymap.toml"]
        .into_iter()
        .filter(|name| config.join(name).is_file())
        .map(str::to_owned)
        .collect();
    match std::fs::read_dir(config.join("layouts")) {
        Ok(entries) => {
            for entry in entries {
                let path = entry?.path();
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !name.starts_with('.') && name.ends_with(".json") && path.is_file() {
                    files.insert(format!("layouts/{name}"));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(files)
}

/// What bringing the settings in `dirs` forward does. Writes nothing.
pub fn preview(dirs: &UserDirs) -> Result<SettingsUpgrade, CommandError> {
    let from_format = state::read(dirs).settings_format.unwrap_or(1);
    let mut upgrade = SettingsUpgrade {
        from_format,
        to_format: FORMAT.max(from_format),
        files: Vec::new(),
        keys: Vec::new(),
        unreadable: None,
        backup: None,
    };
    if from_format < FORMAT {
        let found = files(&dirs.config).map_err(|e| not_kept(&at(&dirs.config, &e)))?;
        upgrade.files = found.into_iter().collect();
        if let Some(text) = text(dirs)? {
            match preferences::brought_forward(&text) {
                Ok((_, keys)) => upgrade.keys = keys,
                Err(why) => upgrade.unreadable = Some(why),
            }
        }
    }
    Ok(upgrade)
}

/// The text of `preferences.toml`, if there is one.
fn text(dirs: &UserDirs) -> Result<Option<String>, CommandError> {
    let path = dirs.preferences_file();
    match crate::fs::read_to_string(&dirs.files, &path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(not_kept(&at(&path, &e))),
    }
}

fn at(path: &Path, e: &std::io::Error) -> String {
    format!("{}: {e}", path.display())
}

fn not_kept(why: &str) -> CommandError {
    let mut error = CommandError::rejected(format!(
        "the settings are an earlier REDA's and could not be copied first, so they stay as \
         they are: {why}"
    ));
    error.details = Some(json!({"reason": "migration.settings_not_kept"}));
    error
}

/// Copies the settings of an earlier REDA to a backup and brings `preferences.toml`
/// forward. Does nothing to those of this REDA or a later one. An error means that the
/// settings are as they were.
pub fn bring_forward(dirs: &UserDirs, now: Timestamp) -> Result<SettingsUpgrade, CommandError> {
    let mut upgrade = preview(dirs)?;
    if upgrade.from_format >= FORMAT {
        return Ok(upgrade);
    }
    if !upgrade.files.is_empty() {
        if transaction::is_interrupted(&dirs.config) {
            return Err(not_kept(&format!(
                "a restore in {} was interrupted; settle that first with migration.recover",
                dirs.config.display()
            )));
        }
        upgrade.backup = Some(keep(dirs, &upgrade, now)?);
        if let Some(text) = text(dirs)?
            && let Ok((new, _)) = preferences::brought_forward(&text)
            && new != text
        {
            let path = dirs.preferences_file();
            crate::fs::write(&dirs.files, &path, new.into_bytes())
                .map_err(|e| CommandError::internal(format!("writing {}", at(&path, &e))))?;
        }
    }
    record(dirs, FORMAT)
        .map_err(|e| CommandError::internal(format!("writing {}", at(&dirs.state_file(), &e))))?;
    Ok(upgrade)
}

/// Notes that the settings are now of `format`.
pub(crate) fn record(dirs: &UserDirs, format: u32) -> std::io::Result<()> {
    state::update(dirs, |state| state.settings_format = Some(format)).map(drop)
}

fn keep(
    dirs: &UserDirs,
    upgrade: &SettingsUpgrade,
    now: Timestamp,
) -> Result<Backup, CommandError> {
    let originals = Originals {
        owner: Owner {
            kind: OwnerKind::Settings,
            uuid: OWNER,
            name: "REDA settings".into(),
            path: dirs.config.clone(),
        },
        folder: &dirs.config,
        files: upgrade.files.iter().cloned().collect(),
        planned: BTreeMap::new(),
        opens: upgrade.files[0].clone(),
        partial: false,
        reason: Reason::Upgrade,
        from_formats: BTreeSet::from([upgrade.from_format]),
        to_format: FORMAT,
        plan: Value::Null,
    };
    let root = crate::upgrade::own_backup_root(dirs);
    // Whatever they hold is kept as it is, so there is nothing to open.
    backup::make(&root, &originals, &|_| Ok(()), now, &mut || Ok(()))
}

/// Called before anything writes to the settings: [`bring_forward`], at the time it is now.
pub fn before_write(dirs: &UserDirs) -> Result<(), CommandError> {
    match state::read(dirs).settings_format {
        Some(format) if format >= FORMAT => Ok(()),
        _ => bring_forward(dirs, system_time()).map(drop),
    }
}

/// The time where there is no Context to ask: it only names the backup.
pub fn system_time() -> Timestamp {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use reda_command::Clock as _;
        reda_command::SystemClock.now()
    }
    #[cfg(target_arch = "wasm32")]
    {
        Timestamp(0)
    }
}
