//! A save of the Project that was interrupted.
//! Opening the Project undoes or finishes it, and a note in the status bar says so. When
//! its files changed outside REDA since, the open is refused, and this dialog asks which
//! files to keep.

use std::path::PathBuf;

use egui::Id;
use reda_engine::command::CommandError;
use reda_engine::store::transaction::{Outcome, Recovered};
use serde_json::{Value, json};

use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::{modal, tr, widgets};

/// The Project that waits for the choice.
#[derive(Clone, Debug, PartialEq)]
pub struct InterruptedSave {
    /// What was to be opened.
    pub path: PathBuf,
    /// Its files that changed outside REDA; none when the save's own record is damaged.
    pub files: Vec<String>,
}

impl InterruptedSave {
    /// The question `error`, from opening `path`, raises, if it is this one.
    pub(crate) fn from_error(path: PathBuf, error: &CommandError) -> Option<InterruptedSave> {
        let details = error.details.as_ref()?;
        (details["reason"] == "save_interrupted").then(|| InterruptedSave {
            path,
            files: serde_json::from_value(details["files"].clone()).unwrap_or_default(),
        })
    }
}

/// The status bar note about what `project.open`'s result `out` recovered.
pub(crate) fn note(out: &Value) -> Option<String> {
    // `project.open` is no edit, so its result comes without the `{changes, result}` envelope.
    let result = out.get("result").unwrap_or(out);
    let recovered: Recovered = serde_json::from_value(result["recovered_save"].clone()).ok()?;
    Some(match recovered.outcome {
        Outcome::Finished => tr!("interrupted-save-finished"),
        Outcome::RolledBack | Outcome::Chosen => tr!("interrupted-save-undone"),
    })
}

/// Draws the dialog while a Project waits for the choice.
pub(crate) fn show(ctx: &egui::Context, shell: &mut Shell) {
    let Some(save) = shell.interrupted_save().cloned() else {
        return;
    };
    let mut keep = None;
    let mut cancel = false;
    let dialog = modal::Dialog::new(
        Id::NULL.with("interrupted-save"),
        tr!("interrupted-save-title"),
    )
    .width(560.0)
    .show(ctx, |ui| {
        let t = ui.tokens();
        if save.files.is_empty() {
            ui.label(tr!("interrupted-save-damaged"));
        } else {
            ui.label(tr!("interrupted-save-intro"));
            ui.add_space(t.space.stack);
            for file in &save.files {
                ui.label(file);
            }
        }
        ui.add_space(t.space.stack);
        ui.label(tr!("interrupted-save-choices"));
        modal::buttons(ui, |ui| {
            for (label, choice) in [
                (tr!("interrupted-save-before"), "before"),
                (tr!("interrupted-save-after"), "after"),
                (tr!("interrupted-save-as-on-disk"), "as_on_disk"),
            ] {
                if ui.add(widgets::button(label)).clicked() {
                    keep = Some(choice);
                }
            }
            let button = ui.add(widgets::button(tr!("interrupted-save-cancel")));
            modal::focus_on_open(&button);
            cancel = button.clicked();
        });
    });
    if let Some(keep) = keep {
        // A choice that can't be made is told in the status bar, and the dialog stays.
        let _ = shell.recover_interrupted_save(keep);
    } else if cancel || dialog.should_close() {
        shell.dismiss_interrupted_save();
    }
}

impl Shell {
    /// The Project whose interrupted save waits for the user's choice.
    pub fn interrupted_save(&self) -> Option<&InterruptedSave> {
        self.interrupted_save.as_ref()
    }

    pub fn dismiss_interrupted_save(&mut self) {
        self.interrupted_save = None;
    }

    /// Settles it by keeping `keep` (`project.recover`), and opens the Project.
    pub fn recover_interrupted_save(&mut self, keep: &str) -> Result<(), CommandError> {
        let Some(save) = self.interrupted_save.clone() else {
            return Ok(());
        };
        let folder = match save.path.is_dir() {
            true => save.path.clone(),
            false => reda_engine::store::resolve_project_file(&save.path),
        };
        self.run_reporting("project.recover", json!({ "path": folder, "keep": keep }))?;
        self.interrupted_save = None;
        self.open_project(&save.path)
    }
}
