//! STEP export from the window: File ▸
//! Export ▸ STEP… calls `pcb.export_step` with no file, so this dialog opens with the six
//! options: Via holes, Skip holes under, Include Not Fitted, Selection only (enabled while
//! something is selected), Export stand-ins and Name prefix. Export… asks where to save,
//! starting with `<project>.step` (a `.stpz` name writes gzip), and runs one
//! `pcb.export_step`. What it leaves out goes to the Messages panel ([`after_run`]).

use std::any::Any;
use std::path::{Path, PathBuf};

use egui::{Id, Role, WidgetInfo};
use reda_engine::command::CommandError;
use reda_engine::model::{Severity, Uuid};
use reda_engine::preferences::TypedLength;
use serde_json::{Value, json};

use crate::command_dialog::{Dialogs, Outcome, ParamsDialog};
use crate::dialogs::{FileDialogs, Pick};
use crate::messages::Note;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets;

/// The Command the dialog collects params for.
pub const COMMAND: &str = "pcb.export_step";

/// The Messages source of the export's problems; each export replaces the last one's.
const SOURCE: &str = "step-export";

/// Gives `pcb.export_step` its dialog.
pub fn register(dialogs: &mut Dialogs) {
    dialogs.register(COMMAND, |shell, params| {
        Box::new(StepExportDialog::new(shell, &params))
    });
}

/// The STEP export dialog's state.
pub struct StepExportDialog {
    files: FileDialogs,
    pub via_holes: bool,
    /// Skip holes under, as typed; empty cuts every hole.
    pub skip_holes_under: String,
    pub include_not_fitted: bool,
    pub selection_only: bool,
    /// Whether anything is selected, so Selection only can be ticked.
    pub has_selection: bool,
    pub stand_ins: bool,
    pub name_prefix: String,
    /// The file name the save picker suggests.
    file_name: String,
    /// Where to save, once picked (or given, for tests): Export runs at once.
    save_to: Option<PathBuf>,
    /// Waiting for the save picker.
    picking: bool,
    error: Option<String>,
}

impl StepExportDialog {
    /// The dialog for a call with `given` params: each option starts as given, otherwise
    /// at its default (only Export stand-ins on).
    pub fn new(shell: &Shell, given: &Value) -> StepExportDialog {
        let flag = |key: &str, default: bool| given[key].as_bool().unwrap_or(default);
        let project = shell
            .engine()
            .project()
            .map_or_else(|| "board".to_owned(), |p| p.props().name.clone());
        let has_selection = !shell.engine().view().selected().is_empty();
        StepExportDialog {
            files: FileDialogs::default(),
            via_holes: flag("via_holes", false),
            skip_holes_under: given["skip_holes_under"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            include_not_fitted: flag("include_not_fitted", false),
            selection_only: has_selection && flag("selection_only", false),
            has_selection,
            stand_ins: flag("stand_ins", true),
            name_prefix: given["name_prefix"].as_str().unwrap_or_default().to_owned(),
            file_name: format!("{project}.step"),
            save_to: None,
            picking: false,
            error: None,
        }
    }

    /// The dialog with where to save already chosen, so Export runs at once: what the
    /// save picker leads to, and the seam tests use.
    pub fn saving_to(shell: &Shell, path: &Path) -> StepExportDialog {
        let mut dialog = StepExportDialog::new(shell, &json!({}));
        dialog.save_to = Some(path.to_path_buf());
        dialog
    }

    /// The params Export runs `pcb.export_step` with, writing to `path`, or why Skip holes
    /// under holds no diameter.
    pub fn params(&self, shell: &Shell, path: &Path) -> Result<Value, String> {
        let mut params = json!({
            "path": path,
            "via_holes": self.via_holes,
            "include_not_fitted": self.include_not_fitted,
            "selection_only": self.selection_only && self.has_selection,
            "stand_ins": self.stand_ins,
        });
        let skip = self.skip_holes_under.trim();
        if !skip.is_empty() {
            let units = shell.board_view().units;
            let value = crate::object_defaults::typed_value(skip, units, false);
            let positive = value
                .as_str()
                .and_then(|v| TypedLength::parse(v).ok())
                .is_some_and(|l| l.nm().0 > 0);
            if !positive {
                return Err(tr!("step-export-bad-skip"));
            }
            params["skip_holes_under"] = value;
        }
        if !self.name_prefix.is_empty() {
            params["name_prefix"] = json!(self.name_prefix);
        }
        Ok(params)
    }

    fn run(&mut self, shell: &Shell, path: &Path) -> Outcome {
        match self.params(shell, path) {
            Ok(params) => Outcome::Run(params),
            Err(why) => {
                self.error = Some(why);
                Outcome::Open
            }
        }
    }
}

impl ParamsDialog for StepExportDialog {
    fn command(&self) -> &str {
        COMMAND
    }

    fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> Outcome {
        if self.picking {
            match self.files.poll() {
                Some((Pick::ExportStep, path)) => {
                    self.picking = false;
                    return self.run(shell, &path);
                }
                _ if self.files.busy() => return Outcome::Open,
                // The picker closed with no file: back to the dialog.
                _ => self.picking = false,
            }
        }
        let mut outcome = Outcome::Open;
        let modal = crate::modal::Dialog::new(
            Id::NULL.with("step-export"),
            tr!("step-export-title"),
        )
        .show(ctx, |ui| {
            ui.add(widgets::checkbox(
                &mut self.via_holes,
                tr!("step-export-via-holes"),
            ));
            ui.horizontal(|ui| {
                let label = tr!("step-export-skip-under");
                ui.add(widgets::form_name(&label));
                let field = widgets::text_field(&mut self.skip_holes_under).width(80.0);
                ui.add(field)
                    .widget_info(|| WidgetInfo::labeled(Role::TextInput, true, label.clone()));
            });
            ui.add(widgets::checkbox(
                &mut self.include_not_fitted,
                tr!("step-export-not-fitted"),
            ));
            ui.add_enabled(
                self.has_selection,
                widgets::checkbox(&mut self.selection_only, tr!("step-export-selection")),
            );
            ui.add(widgets::checkbox(
                &mut self.stand_ins,
                tr!("step-export-stand-ins"),
            ));
            ui.horizontal(|ui| {
                let label = tr!("step-export-prefix");
                ui.add(widgets::form_name(&label));
                let field = widgets::text_field(&mut self.name_prefix).width(160.0);
                ui.add(field)
                    .widget_info(|| WidgetInfo::labeled(Role::TextInput, true, label.clone()));
            });
            ui.add_space(ui.tokens().space.stack);
            if let Some(error) = &self.error {
                crate::settings::layout::error(ui, error);
            }
            crate::modal::buttons(ui, |ui| {
                let export = ui.add(widgets::button(tr!("step-export-run")).primary());
                if export.clicked() {
                    match self.save_to.clone() {
                        Some(path) => outcome = self.run(shell, &path),
                        None => {
                            self.files
                                .start_save(ctx, Pick::ExportStep, self.file_name.clone());
                            self.picking = true;
                        }
                    }
                }
                if ui.add(widgets::button(tr!("dialog-cancel"))).clicked() {
                    outcome = Outcome::Cancel;
                }
            });
        });
        if modal.should_close() && outcome == Outcome::Open && !self.picking {
            outcome = Outcome::Cancel;
        }
        outcome
    }

    fn failed(&mut self, error: &CommandError) {
        self.error = Some(error.message.clone());
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// After `pcb.export_step` ran: one Messages entry per Body it left out or swapped for a
/// Stand-in Body, naming the Designator and the Model's file. A clean export clears the
/// last one's.
pub fn after_run(shell: &mut Shell, id: &str, out: &Value) {
    if id != COMMAND {
        return;
    }
    let document: Option<Uuid> = shell
        .engine()
        .project()
        .and_then(|p| p.pcb())
        .map(|p| p.uuid);
    let notes = out["problems"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| Note {
            group: None,
            pad: None,
            source: SOURCE.to_owned(),
            document,
            severity: Severity::Warning,
            text: tr!(
                "message-step-problem",
                designator = p["designator"].as_str().unwrap_or_default(),
                text = p["message"].as_str().unwrap_or_default()
            ),
        })
        .collect();
    shell.set_notes(SOURCE, notes);
}
