//! `project.recover`: settles an interrupted save that REDA can't settle by itself, because
//! files of the Project changed outside REDA after it.

use std::path::{Path, PathBuf};

use reda_command::{Command, CommandError, Context, Kind, Meta};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::store;
use crate::store::transaction::{Choice, Recovered, resolve, settle};

pub struct ProjectRecover;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectRecoverParams {
    /// The `.reda` file, or the Project folder that holds `<folder name>.reda`.
    pub path: PathBuf,
    /// Which files stay: `before` the interrupted save, `after` it, or `as_on_disk`. Left
    /// out, only what needs no choice is done.
    #[serde(default)]
    pub keep: Option<Choice>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectRecoverResult {
    /// What was settled; left out when no save was interrupted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovered: Option<Recovered>,
}

impl Command for ProjectRecover {
    const META: Meta = Meta {
        id: "project.recover",
        title: "Recover Interrupted Save",
        description: "Settles a save of the Project at `path` that was interrupted. Opening \
                      a Project does this by itself, except when its files changed outside \
                      REDA in between: then `keep` says which files stay, all as they were \
                      `before` the save, all as they were to be `after` it, or \
                      `as_on_disk`. A file changed outside REDA that is replaced is first \
                      copied beside itself, listed in `kept`; with `as_on_disk` the copies \
                      the save made are set aside in the Project's `.reda` folder. Nothing \
                      is changed on an error. Refused while the Project is open.",
        category: "project",
        icon: "project_open",
        kind: Kind::File,
    };
    type Params = ProjectRecoverParams;
    type Output = ProjectRecoverResult;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ProjectRecoverParams,
    ) -> Result<ProjectRecoverResult, CommandError> {
        let file = store::resolve_project_file(&p.path);
        match file.parent() {
            Some(folder) if folder.is_dir() => recover(cx, folder, p.keep),
            _ => Err(CommandError::not_found(format!(
                "{} does not exist",
                p.path.display()
            ))),
        }
    }
}

/// Settles an interrupted save or upgrade of the files in `folder`.
pub(super) fn recover(
    cx: &mut Context<'_>,
    folder: &Path,
    keep: Option<Choice>,
) -> Result<ProjectRecoverResult, CommandError> {
    let session = cx.session()?;
    if session.location.as_deref() == Some(folder) {
        return Err(CommandError::rejected(
            "this Project is open; close it, recover it and open it again",
        ));
    }
    let trash = session.trash.clone();
    let recovered = match keep {
        Some(choice) => resolve(folder, choice, trash.as_deref())?,
        None => settle(folder, trash.as_deref())?,
    };
    Ok(ProjectRecoverResult { recovered })
}
