//! `migration.inspect` and `migration.compatibility`: what a design holds and which REDA
//! releases open it, without opening it.

use std::path::PathBuf;

use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Permission, Registry};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use crate::store;
use crate::upgrade::inspect::{Compatibility, Inventory, compatibility, inspect};
use crate::upgrade::opened;

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(MigrationInspect);
    registry.add(MigrationCompatibility);
}

/// Lists what is at `path`, or the open Project as it is on disk.
fn look(cx: &mut Context<'_>, path: Option<PathBuf>) -> Result<Inventory, CommandError> {
    let path = match path {
        Some(path) => path,
        None => {
            let (project, folder) = opened(cx.session()?)?;
            store::project_file_path(folder, &project.props().name)
        }
    };
    inspect(&path, &mut |done, of, file| {
        cx.progress(done as f64, Some(of as f64), file);
        cx.check_cancelled()
    })
}

/// Reading `path`, or the files of the open Project.
fn reads(params: &Value) -> Vec<Need> {
    let mut needs = Need::reads(params, &["path"]);
    if needs.is_empty() {
        needs.push(Need::project(Permission::Read));
    }
    needs
}

pub struct MigrationInspect;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MigrationInspectParams {
    /// A Project's folder or `.reda` file, a Library's folder, or one REDA file. Left out,
    /// the open Project as it is on disk, without unsaved edits.
    #[serde(default)]
    pub path: Option<PathBuf>,
}

impl Command for MigrationInspect {
    const META: Meta = Meta {
        id: "migration.inspect",
        title: "Inspect Files",
        description: "Lists the files of a Project or a Library without opening it: each \
                      one's format, size and SHA-256, what a reader must know for it, and \
                      for a file this REDA can't read which field is in the way. Works on \
                      designs of a newer REDA and on damaged ones, of which it reads no more \
                      than that. Also lists the images saved with a Project, which may be \
                      older than the design. Writes nothing.",
        category: "project",
        icon: "find",
        kind: Kind::File,
    };
    type Params = MigrationInspectParams;
    type Output = Inventory;

    /// It needs the session to find the open Project, but only reads.
    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: MigrationInspectParams,
    ) -> Result<Inventory, CommandError> {
        look(cx, p.path)
    }
}

pub struct MigrationCompatibility;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MigrationCompatibilityParams {
    /// As in `migration.inspect`.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// The REDA release to open it with, such as `0.4.0`.
    pub target_release: String,
}

impl Command for MigrationCompatibility {
    const META: Meta = Meta {
        id: "migration.compatibility",
        title: "Check Compatibility",
        description: "Says whether an older or newer REDA release opens a Project, a Library \
                      or a file as it is on disk, and if not, which files are in the way \
                      with what they need. For a board it names the exports that can be \
                      handed over instead and what each loses. A release this \
                      REDA doesn't know gives `unknown`. Nothing is converted, and \
                      nothing is written.",
        category: "project",
        icon: "find",
        kind: Kind::File,
    };
    type Params = MigrationCompatibilityParams;
    type Output = Compatibility;

    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: MigrationCompatibilityParams,
    ) -> Result<Compatibility, CommandError> {
        if p.target_release.trim().is_empty() {
            return Err(CommandError::invalid_params(
                "/target_release",
                "name a REDA release, such as 0.4.0",
            ));
        }
        Ok(compatibility(look(cx, p.path)?, &p.target_release))
    }
}
