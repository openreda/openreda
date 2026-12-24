//! Resolve Library: checks everything a Library holds and accepts what holds together
//! (`library.resolve`). The window stays open on the result: each Part's status, and
//! every fault with the file to mend.

use std::any::Any;

use egui::{Id, ScrollArea, Ui};
use reda_engine::model::Uuid;
use serde_json::{Value, json};

use crate::background::{Background, waker};
use crate::command_dialog::{Outcome, ParamsDialog};
use crate::settings::layout;
use crate::shell::Shell;
use crate::tr;
use crate::widgets;

pub(super) const COMMAND: &str = "library.resolve";

/// The most faults and Parts listed; the rest are counted.
const LISTED: usize = 100;

/// The Resolve Library dialog's state.
pub struct ResolveDialog {
    pub library: Option<Uuid>,
    /// What the last run returned, or why it failed.
    pub result: Option<Result<Value, String>>,
    /// The run under way.
    running: Option<Background>,
}

impl ResolveDialog {
    pub fn new(shell: &Shell, given: &Value) -> ResolveDialog {
        let libraries = shell.library_index();
        let own = |l: &&reda_engine::library::Library| l.origin.read_only().is_none();
        let given = given["library"].as_str().and_then(|id| id.parse().ok());
        let given = given.filter(|id| {
            libraries
                .libraries()
                .filter(own)
                .any(|l| l.info.uuid == *id)
        });
        let first = libraries.libraries().find(own).map(|l| l.info.uuid);
        ResolveDialog {
            library: given.or(first),
            result: None,
            running: None,
        }
    }

    /// Whether the Library is being resolved.
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Takes the outcome of the run, once it is done.
    fn poll(&mut self, shell: &mut Shell) {
        let Some(run) = self.running.take_if(|run| run.is_finished()) else {
            return;
        };
        let out = run.wait(shell);
        if let Ok(out) = &out {
            shell.after_run(COMMAND, out);
        }
        self.result = Some(out.map_err(|why| match why.is_cancelled() {
            true => tr!("resolve-stopped"),
            false => why.message,
        }));
    }

    fn show_result(&self, ui: &mut Ui) {
        let result = match &self.result {
            None => return,
            Some(Err(why)) => {
                layout::error(ui, why);
                return;
            }
            Some(Ok(result)) => result,
        };
        let list = |key: &str| result[key].as_array().map_or(&[][..], Vec::as_slice);
        let parts = list("parts");
        let count = |status: &str| parts.iter().filter(|p| p["status"] == status).count();
        let (ready, kept, gone) = (count("ready"), count("kept"), count("unavailable"));
        layout::text(
            ui,
            tr!(
                "resolve-parts",
                ready = ready,
                kept = kept,
                unavailable = gone
            ),
        );
        ScrollArea::vertical()
            .id_salt("resolve-result")
            .max_height(320.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_owned();
                let broken = parts.iter().filter(|p| p["status"] != "ready");
                for part in broken.take(LISTED) {
                    let name = text(part, "name");
                    let line = match part["status"] == "kept" {
                        true => tr!("resolve-part-kept", name = name),
                        false => tr!("resolve-part-unavailable", name = name),
                    };
                    layout::warning(ui, line);
                }
                for problem in list("problems").iter().take(LISTED) {
                    let (path, why) = (text(problem, "path"), text(problem, "message"));
                    layout::error(ui, tr!("resolve-problem", path = path, why = why));
                }
                for note in list("notes").iter().take(LISTED) {
                    let (path, why) = (text(note, "path"), text(note, "message"));
                    layout::muted(ui, tr!("resolve-problem", path = path, why = why));
                }
                let more = [kept + gone, list("problems").len(), list("notes").len()];
                let more: usize = more.iter().map(|n| n.saturating_sub(LISTED)).sum();
                if more > 0 {
                    layout::muted(ui, tr!("resolve-more", count = more));
                }
            });
        layout::caption(ui, 0.0, tr!("resolve-revision", revision = text_of(result)));
    }
}

fn text_of(result: &Value) -> String {
    result["revision"].as_str().unwrap_or_default().to_owned()
}

impl ParamsDialog for ResolveDialog {
    fn command(&self) -> &str {
        COMMAND
    }

    fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> Outcome {
        let mut outcome = Outcome::Open;
        self.poll(shell);
        let modal =
            crate::modal::Dialog::new(Id::NULL.with("resolve-library"), tr!("resolve-title"))
                .width(560.0)
                .show(ctx, |ui| {
                    layout::text(ui, tr!("resolve-intro"));
                    if let Some(run) = &self.running {
                        run.show_progress(ui, &tr!("resolve-title"));
                        crate::modal::buttons(ui, |ui| {
                            if run.cancel_button(ui) {
                                run.cancel();
                            }
                        });
                        return;
                    }
                    let before = self.library;
                    widgets::form("resolve-fields").show(ui, |ui| {
                        let id = Id::NULL.with("resolve-library-pick");
                        super::library_picker(ui, shell, id, &mut self.library);
                        ui.end_row();
                    });
                    if self.library != before {
                        self.result = None;
                    }
                    self.show_result(ui);
                    crate::modal::buttons(ui, |ui| {
                        let run = widgets::button(tr!("resolve-run")).primary();
                        let run = ui.add_enabled(self.library.is_some(), run);
                        if let Some(library) = self.library
                            && run.clicked()
                        {
                            // Run here and not by the window, which would close the dialog.
                            let params = json!({ "library": library });
                            match Background::start(shell, COMMAND, params, Some(waker(ctx))) {
                                Ok(run) => self.running = Some(run),
                                Err(e) => self.result = Some(Err(e.message)),
                            }
                        }
                        if ui.add(widgets::button(tr!("resolve-close"))).clicked() {
                            outcome = Outcome::Cancel;
                        }
                    });
                });
        // It may be writing, so its outcome is waited for.
        if modal.should_close() && self.running.is_none() {
            outcome = Outcome::Cancel;
        }
        outcome
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
