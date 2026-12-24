//! STEP files in and out of the Footprint editor:
//!
//! - Add Model Body… and Replace Model… call `library.footprint.body.add_model` and
//!   `.replace_model` without a `path`, so their dialog here opens the file picker and runs
//!   the Command with the file picked; Save Model As… does the same for `.save_model`
//!   with a save picker. Closing the picker runs nothing.
//! - A `.step`, `.stp` or `.stpz` file, or the folder of one of REDA's own Models, dropped
//!   on the canvas or on the Bodies list gives one `add_model` ([`dropped`]).
//! - The picker takes a folder of one of REDA's own Models by the `package.json` in it.
//! - What the attach checks warn about (a Model that draws nothing, one over 20 MB) goes
//!   to the Messages panel and the status bar, and the new Body is selected, so Seat on
//!   board and Centre on pads are one click away ([`attached`]).

use std::any::Any;
use std::path::{Path, PathBuf};

use egui::{Rect, Ui};
use reda_engine::command::CommandError;
use reda_engine::model::{Body, LibraryElement, Severity, Uuid};
use serde_json::{Value, json};

use crate::command_dialog::{Dialogs, Outcome, ParamsDialog};
use crate::dialogs::{FileDialogs, Pick};
use crate::element_editor::Invocation;
use crate::messages::Note;
use crate::shell::Shell;
use crate::tr;

/// Attaches a STEP file as a new Model Body.
pub const ADD: &str = "library.footprint.body.add_model";
/// Swaps a Model Body's file.
pub const REPLACE: &str = "library.footprint.body.replace_model";
/// Writes a Model Body's Model out.
pub const SAVE: &str = "library.footprint.body.save_model";

/// The `source` of the attach checks' notes in the Messages panel.
pub const MODEL_ATTACH: &str = "model_attach";

/// Gives the three Commands their file pickers.
pub fn register(dialogs: &mut Dialogs) {
    for id in [ADD, REPLACE, SAVE] {
        dialogs.register(id, move |shell, params| {
            Box::new(ModelFileDialog::new(shell, id, params))
        });
    }
}

/// A file picker standing in for a Command's `path`: it opens at once, and the Command
/// runs with the file picked.
pub struct ModelFileDialog {
    command: &'static str,
    given: Value,
    /// The name the save picker suggests: the Model Body's file name.
    file_name: String,
    files: FileDialogs,
    started: bool,
    /// The Command failed: the error is in the status bar, and the picker is gone.
    failed: bool,
}

impl ModelFileDialog {
    /// The picker for `command`, called with `given` (the Footprint, and the Body for
    /// Replace and Save).
    pub fn new(shell: &Shell, command: &'static str, given: Value) -> ModelFileDialog {
        let uuid = |key: &str| given[key].as_str().and_then(|s| s.parse::<Uuid>().ok());
        let file_name = match (uuid("footprint"), uuid("body")) {
            (Some(fp), Some(body)) => match shell.engine().element(fp) {
                Some(LibraryElement::Footprint(f)) => match f.body(body) {
                    // One of REDA's own Models is named for its folder.
                    Some(Body::Model(m)) if m.native.is_some() => format!("{}.step", m.file_name),
                    Some(Body::Model(m)) => m.file_name.clone(),
                    _ => String::new(),
                },
                _ => String::new(),
            },
            _ => String::new(),
        };
        ModelFileDialog {
            command,
            given,
            file_name,
            files: FileDialogs::default(),
            started: false,
            failed: false,
        }
    }

    /// Which picker it opens.
    pub fn pick(&self) -> Pick {
        if self.command == SAVE {
            Pick::SaveModel
        } else {
            Pick::AttachModel
        }
    }

    /// The params the Command runs with, writing or reading `path`.
    pub fn params(&self, path: &Path) -> Value {
        let mut params = self.given.clone();
        params["path"] = json!(path);
        params
    }
}

impl ParamsDialog for ModelFileDialog {
    fn command(&self) -> &str {
        self.command
    }

    fn show(&mut self, ctx: &egui::Context, _shell: &mut Shell) -> Outcome {
        if self.failed {
            return Outcome::Cancel;
        }
        if !self.started {
            self.started = true;
            (self.files).start_save(ctx, self.pick(), self.file_name.clone());
        }
        match self.files.poll() {
            Some((_, path)) => Outcome::Run(self.params(&path)),
            None if self.files.busy() => Outcome::Open,
            // Closed with no file.
            None => Outcome::Cancel,
        }
    }

    fn failed(&mut self, _error: &CommandError) {
        self.failed = true;
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Whether `path` names a STEP file: `.step`, `.stp` or `.stpz`, in any case.
pub fn is_step(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str());
    extension.is_some_and(|e| ["step", "stp", "stpz"].contains(&e.to_ascii_lowercase().as_str()))
}

/// Whether `path` is the folder of one of REDA's own Models, or the `package.json` in it.
fn is_package(path: &Path) -> bool {
    reda_engine::models::package_folder(path).is_some_and(|f| f.join("package.json").is_file())
}

/// One `add_model` on `footprint` for each STEP file or package folder dropped this frame with the pointer
/// over `rect`. `unplaced` takes the drop too when the window does not know where the
/// pointer is, as during a drag from another application on some systems.
pub(crate) fn dropped(ui: &Ui, footprint: Uuid, rect: Rect, unplaced: bool) -> Vec<Invocation> {
    let (files, pointer) = ui.input(|i| (i.raw.dropped_files.clone(), i.pointer.latest_pos()));
    let over = pointer.map_or(unplaced, |p| rect.contains(p));
    if !over {
        return Vec::new();
    }
    files
        .into_iter()
        .map(|f| f.path().to_path_buf())
        .filter(|p| is_step(p) || is_package(p))
        .map(|path: PathBuf| {
            (
                ADD.to_owned(),
                json!({"footprint": footprint, "path": path}),
            )
        })
        .collect()
}

/// After `add_model` or `replace_model` ran with `params` and gave `out`: what the
/// attach checks warn about goes to Messages (replacing the last attach's notes) and the
/// status bar, and a new Body is selected while its Footprint is the active tab.
pub(crate) fn attached(shell: &mut Shell, id: &str, params: &Value, out: &Value) {
    let uuid = |v: &Value| v.as_str().and_then(|s| s.parse::<Uuid>().ok());
    let (Some(fp), Some(body)) = (uuid(&params["footprint"]), uuid(&out["body"])) else {
        return;
    };
    let file = match shell.engine().element(fp) {
        Some(LibraryElement::Footprint(f)) => match f.body(body) {
            Some(Body::Model(m)) => m.file_name.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    };
    let notes: Vec<Note> = (out["warnings"].as_array().into_iter().flatten())
        .map(|w| Note {
            group: None,
            pad: None,
            source: MODEL_ATTACH.to_owned(),
            document: Some(fp),
            severity: Severity::Warning,
            text: match w["code"].as_str() {
                Some("model_unreadable") => tr!("model-attach-unreadable", file = file.as_str()),
                Some("large_model") => tr!("model-attach-large", file = file.as_str()),
                _ => w["message"].as_str().unwrap_or_default().to_owned(),
            },
        })
        .collect();
    if let Some(first) = notes.first() {
        shell.set_note(first.text.clone());
    }
    shell.set_notes(MODEL_ATTACH, notes);
    if id == ADD && shell.layout().active_document() == Some(fp) {
        let _ = shell.run("selection.set", json!({ "objects": [body] }));
    }
}
