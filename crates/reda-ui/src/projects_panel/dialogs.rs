//! The Projects panel's dialogs: Add PCB Document, the question before a Document is
//! deleted, and Package Project.

use std::any::Any;

use egui::Id;
use reda_engine::command::CommandError;
use reda_engine::model::{DocumentKind, Project, Uuid};
use serde_json::{Value, json};

use super::Panel;
use crate::command_dialog::{Dialogs, Outcome, ParamForm, ParamsDialog};
use crate::shell::Shell;
use crate::{tr, widgets};

/// The Command [`DeleteDocument`] asks for.
const DELETE: &str = "document.delete";

/// Registers the panel's dialogs that belong to a Command: whatever calls it from the
/// window gets the same dialog.
pub fn register(dialogs: &mut Dialogs) {
    register_package_dialog(dialogs);
    dialogs.register_always(DELETE, |shell, params| {
        Box::new(DeleteDocument {
            opened: shell.project_changes(),
            document: document_in(&params),
            form: ParamForm::new(shell.engine().registry(), DELETE, &params),
        })
    });
}

impl Panel<'_> {
    /// Add PCB Document: the Board Template picker, for one `document.add`.
    pub(super) fn new_pcb(&mut self, ctx: &egui::Context) {
        let Some((project, form)) = &mut self.state.new_pcb else {
            return;
        };
        if *project != self.project.uuid() || self.project.pcb().is_some() {
            self.state.new_pcb = None;
            return;
        }
        let mut close = false;
        let palette = (self.shell.palette()).palette(crate::theme::canvas_theme(ctx.theme()));
        let modal =
            crate::modal::Dialog::new(Id::NULL.with("new-pcb"), tr!("projects-new-pcb-title"))
                .width(crate::new_project::NewPcbForm::WIDTH)
                .show(ctx, |ui| {
                    form.show(ui, &palette);
                    crate::modal::buttons(ui, |ui| {
                        let params = form.params();
                        if ui
                            .add_enabled(
                                params.is_some(),
                                widgets::button(tr!("stackup-add-pcb")).primary(),
                            )
                            .clicked()
                            && let Some(params) = params
                        {
                            self.commands.push(("document.add", params));
                            close = true;
                        }
                        if ui.add(widgets::button(tr!("dialog-cancel"))).clicked() {
                            close = true;
                        }
                    });
                });
        if close || modal.should_close() {
            self.state.new_pcb = None;
        }
    }
}

/// The question before `document.delete`: a PCB Document always asks, and a Sheet does
/// when it holds Components. An empty Sheet and a missing Document, whose file stays, go
/// at once. Every call from the window comes here, from the panel, the Palette, a key or a
/// button of the user's own; one that names no Document gets the generated form first.
struct DeleteDocument {
    /// Which opening of a Project it is about ([`Shell::project_changes`]).
    opened: u64,
    document: Option<Uuid>,
    form: ParamForm,
}

fn document_in(params: &Value) -> Option<Uuid> {
    params["document"].as_str()?.parse().ok()
}

/// What to ask before `document` goes, and what the button that deletes it reads.
fn question(project: &Project, document: Uuid) -> Option<(String, String)> {
    let entry = project.document(document)?;
    let name = entry.title.as_str();
    match entry.kind {
        DocumentKind::Pcb => {
            let pcb = project.pcb()?;
            let text = tr!(
                "projects-confirm-delete-pcb",
                name = name,
                footprints = pcb.footprints().count(),
                tracks = pcb.tracks().count(),
                vias = pcb.vias().count(),
                zones = pcb.zones().count()
            );
            Some((text, tr!("projects-delete-pcb")))
        }
        DocumentKind::Schematic => {
            let count = project.schematic_sheet(document)?.units().count();
            let text = || tr!("projects-confirm-delete", name = name, count = count);
            (count > 0).then(|| (text(), tr!("projects-delete-sheet")))
        }
    }
}

impl ParamsDialog for DeleteDocument {
    fn command(&self) -> &str {
        DELETE
    }

    fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> Outcome {
        if self.opened != shell.project_changes() {
            return Outcome::Cancel;
        }
        let Some(document) = self.document else {
            return match self.form.show(ctx, shell) {
                Outcome::Run(params) => {
                    self.document = document_in(&params);
                    ctx.request_repaint();
                    match self.document {
                        Some(_) => Outcome::Open,
                        // The Command says what is wrong with it.
                        None => Outcome::Run(params),
                    }
                }
                outcome => outcome,
            };
        };
        let run = Outcome::Run(json!({"document": document}));
        let project = shell.engine().project();
        let Some((text, delete)) = project.and_then(|p| question(p, document)) else {
            return run;
        };
        let mut outcome = Outcome::Open;
        let modal = crate::modal::Dialog::new(
            Id::NULL.with("projects-confirm-delete"),
            tr!("projects-confirm-delete-title"),
        )
        .width(360.0)
        .show(ctx, |ui| {
            ui.label(text);
            crate::modal::buttons(ui, |ui| {
                if ui.add(widgets::button(delete).danger()).clicked() {
                    outcome = run;
                }
                let cancel = ui.add(widgets::button(tr!("dialog-cancel")));
                crate::modal::focus_on_open(&cancel);
                if cancel.clicked() {
                    outcome = Outcome::Cancel;
                }
            });
        });
        if outcome == Outcome::Open && modal.should_close() {
            outcome = Outcome::Cancel;
        }
        outcome
    }

    fn failed(&mut self, error: &CommandError) {
        self.document = None;
        self.form.failed(error);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Registers the Package Project dialog: the generated form of `project.package`, with the
/// zip beside the Project folder filled in and a warning for each Project Library outside
/// the folder (and for unsaved changes, which the package leaves out).
fn register_package_dialog(dialogs: &mut Dialogs) {
    dialogs.register("project.package", |shell, mut params| {
        let engine = shell.engine();
        if let (Some(project), Some(folder), Some(given)) =
            (engine.project(), engine.location(), params.as_object_mut())
            && !given.contains_key("path")
        {
            let zip = folder.with_file_name(format!("{}.zip", project.props().name));
            given.insert("path".into(), json!(reda_engine::fs::display_path(&zip)));
        }
        let outside = (engine.project()).map(reda_engine::commands::package::outside_libraries);
        let mut notes: Vec<String> = (outside.into_iter().flatten())
            .map(|l| tr!("package-outside-library", path = l.as_str()))
            .collect();
        if engine.is_dirty() {
            notes.push(tr!("package-unsaved"));
        }
        let form = ParamForm::new(engine.registry(), "project.package", &params);
        Box::new(form.with_notes(notes))
    });
}
