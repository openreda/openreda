//! `migration.settings`: brings the settings of an earlier REDA forward.

use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Permission, Registry};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::settings::{self, SettingsUpgrade};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(MigrationSettings);
}

pub struct MigrationSettings;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MigrationSettingsParams {
    /// Only says what would change.
    #[serde(default)]
    pub preview: bool,
}

impl Command for MigrationSettings {
    const META: Meta = Meta {
        id: "migration.settings",
        title: "Bring Settings Forward",
        description: "Brings the user's settings of an earlier REDA forward, once: copies \
                      preferences.toml, keymap.toml and the Saved Layouts to a backup that \
                      migration.backup.restore takes, then renames or removes the Preferences \
                      this REDA can't use and returns each with the value it had. All others \
                      stay, as do the Saved Layouts. If the copy can't be made nothing is \
                      changed. The app does this as it starts, and every Command that writes \
                      a Preference or a Saved Layout does it first.",
        category: "app",
        icon: "preferences",
        kind: Kind::File,
    };
    type Params = MigrationSettingsParams;
    type Output = SettingsUpgrade;

    fn needs(&self, params: &Value) -> Vec<Need> {
        vec![Need::own(match params["preview"] == true {
            true => Permission::Read,
            false => Permission::FileWrite,
        })]
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: MigrationSettingsParams,
    ) -> Result<SettingsUpgrade, CommandError> {
        let now = cx.now();
        let dirs = super::preferences::user_dirs(cx)?;
        match p.preview {
            true => settings::preview(&dirs),
            false => settings::bring_forward(&dirs, now),
        }
    }
}
