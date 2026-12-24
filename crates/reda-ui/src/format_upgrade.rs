//! The first save of a Project whose files are of an older format.
//! It changes every file, so
//! `project.save` refuses it with the plan, and this dialog asks: Save, after the original
//! files are copied aside, Save As into a new folder, or Cancel, which writes nothing.
//!
//! The same dialog asks for a file of a Library or a user Fab Preset that is to be saved: then
//! only the files the plan lists change, and the Command that was refused runs again.

use std::path::{Path, PathBuf};

use egui::{Id, Ui};
use reda_engine::command::CommandError;
use reda_engine::fs::display_path;
use reda_engine::model::Uuid;
use reda_engine::upgrade::{APPROVAL_REQUIRED, SELECTION_INCOMPLETE};
use serde_json::{Value, json};

use crate::dialogs::{FileDialogs, Pick};
use crate::settings::layout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::widgets::{self, Column};
use crate::{modal, tr};

/// The width of the dialog, and of the folder fields in it, in points.
const WIDTH: f32 = 620.0;
const FOLDER_WIDTH: f32 = 420.0;
/// The most the lists take before they scroll, in points.
const LIST_HEIGHT: f32 = 260.0;

/// The upgrade that waits for an answer.
#[derive(Clone, Debug, PartialEq)]
pub struct FormatUpgrade {
    /// The save that was asked for: the `project.save` params.
    save: Value,
    /// Set when it is about files of a Library or a file by itself.
    library: Option<LibraryUpgrade>,
    /// More files that are saved along, because the one asked for can't do without them:
    /// the `needs` of the refusal.
    needs: Vec<Value>,
    /// What it would do, as `migration.preview` gives it.
    plan: Value,
    /// Where the original files are copied to, as typed.
    pub backup_root: String,
    /// The new folder of a Save As, as typed; `None` while that isn't asked.
    pub destination: Option<String>,
    /// Why the last answer could not be carried out.
    pub error: Option<String>,
}

/// The upgrade of files of a Library, or of a file by itself.
#[derive(Clone, Debug, PartialEq)]
struct LibraryUpgrade {
    /// The params of `migration.preview` that ask for just these files.
    ask: Value,
    /// The Command that waits for them, with its params.
    then: Option<(String, Value)>,
    /// The user wants all of the Library upgraded.
    whole: bool,
}

impl FormatUpgrade {
    /// The question `error`, from `command` with `params`, raises, if it is this one.
    pub(crate) fn from_error(
        command: &str,
        params: &Value,
        error: &CommandError,
    ) -> Option<FormatUpgrade> {
        let details = error.details.as_ref()?;
        if details["reason"] != APPROVAL_REQUIRED {
            return None;
        }
        let mut ask = FormatUpgrade::of(params, Vec::new(), details["plan"].clone());
        ask.library = details.get("ask").map(|of| LibraryUpgrade {
            ask: of.clone(),
            then: Some((command.to_owned(), params.clone())),
            whole: false,
        });
        Some(ask)
    }

    fn of(save: &Value, needs: Vec<Value>, plan: Value) -> FormatUpgrade {
        FormatUpgrade {
            save: save.clone(),
            library: None,
            needs,
            backup_root: plan["backup_root"].as_str().unwrap_or_default().to_owned(),
            plan,
            destination: None,
            error: None,
        }
    }

    pub fn plan(&self) -> &Value {
        &self.plan
    }

    /// The params of `migration.preview` for the answer as it stands.
    fn ask(&self) -> Value {
        if let Some(library) = &self.library {
            let mut ask = library.ask.clone();
            if library.whole {
                ask["elements"] = json!([]);
            }
            ask["backup_root"] = json!(self.backup_root.trim());
            return ask;
        }
        let mut ask = json!({});
        if let Some(document) = self.save.get("document").filter(|d| !d.is_null()) {
            ask["document"] = document.clone();
        }
        if !self.needs.is_empty() {
            ask["also"] = self.needs.iter().map(|n| n["document"].clone()).collect();
        }
        match &self.destination {
            Some(folder) => ask["destination"] = json!(folder.trim()),
            None => ask["backup_root"] = json!(self.backup_root.trim()),
        }
        ask
    }

    /// The key of the plan in what `migration.preview` returns.
    fn plan_key(&self) -> &'static str {
        match self.library {
            Some(_) => "library_plan",
            None => "plan",
        }
    }

    /// Whether the folder the answer needs is there to be used.
    fn is_ready(&self) -> bool {
        let folder = self.destination.as_ref().unwrap_or(&self.backup_root);
        !folder.trim().is_empty()
    }

    /// A folder beside the Project's to offer for Save As.
    fn suggested_destination(&self) -> String {
        let file = Path::new(self.plan["path"].as_str().unwrap_or_default());
        let folder = file.parent().unwrap_or(Path::new(""));
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        let format = &self.plan["to_format"];
        let mut to = folder.with_file_name(format!("{name}-format-{format}"));
        let mut n = 1;
        while to.exists() {
            n += 1;
            to = folder.with_file_name(format!("{name}-format-{format}-{n}"));
        }
        display_path(&to)
    }
}

/// What the user clicked.
enum Clicked {
    Save,
    SaveAs,
    Browse,
    /// All of the Library, or only what is needed.
    Whole(bool),
    Back,
    Cancel,
}

/// Draws the dialog while a save waits for the answer.
pub(crate) fn show(ctx: &egui::Context, shell: &mut Shell, files: &mut FileDialogs) {
    let Some(mut ask) = shell.format_upgrade.take() else {
        return;
    };
    let mut clicked = None;
    let dialog = modal::Dialog::new(Id::NULL.with("format-upgrade"), tr!("format-upgrade-title"))
        .width(WIDTH)
        .show(ctx, |ui| clicked = content(ui, &mut ask));
    if clicked.is_none() && dialog.should_close() && !files.busy() {
        clicked = Some(Clicked::Cancel);
    }
    if clicked.is_some() {
        // What the answer leads to is drawn before this dialog.
        ctx.request_repaint();
    }
    match clicked {
        Some(Clicked::Cancel) => {
            shell.format_upgrade_answered = Some(false);
            return;
        }
        Some(Clicked::Whole(whole)) => {
            if let Some(library) = &mut ask.library {
                library.whole = whole;
            }
            ask.error = None;
            match shell.preview_format_upgrade(&ask) {
                Ok(plan) => ask.plan = plan,
                Err(e) => {
                    ask.error = Some(e);
                    if let Some(library) = &mut ask.library {
                        library.whole = !whole;
                    }
                }
            }
        }
        Some(Clicked::Back) => {
            ask.destination = None;
            ask.error = None;
        }
        Some(Clicked::SaveAs) if ask.destination.is_none() => {
            ask.destination = Some(ask.suggested_destination());
            ask.error = None;
        }
        Some(Clicked::Browse) => {
            let pick = match ask.destination {
                Some(_) => Pick::UpgradeDestination,
                None => Pick::UpgradeBackups,
            };
            let at = ask.destination.as_ref().unwrap_or(&ask.backup_root);
            let at = PathBuf::from(at);
            files.start_in(ctx, pick, at.ancestors().find(|f| f.is_dir()));
        }
        Some(Clicked::Save | Clicked::SaveAs) => {
            shell.format_upgrade = Some(ask);
            shell.approve_format_upgrade();
            return;
        }
        None => {}
    }
    shell.format_upgrade = Some(ask);
}

fn content(ui: &mut Ui, ask: &mut FormatUpgrade) -> Option<Clicked> {
    let t = ui.tokens();
    let plan = ask.plan.clone();
    let list = |key: &str| plan[key].as_array().map_or(&[][..], Vec::as_slice);
    let to = plan["to_format"].to_string();
    let mut clicked = None;
    let release = plan["minimum_reda"].as_str().unwrap_or_default();
    let name = plan["name"].as_str().unwrap_or_default();
    layout::text(
        ui,
        match &ask.library {
            None => tr!(
                "format-upgrade-intro",
                format = to.as_str(),
                release = release
            ),
            Some(_) if plan["library"].is_string() => tr!(
                "format-upgrade-library-intro",
                name = name,
                format = to.as_str(),
                release = release
            ),
            Some(_) => tr!(
                "format-upgrade-file-intro",
                name = name,
                format = to.as_str(),
                release = release
            ),
        },
    );
    ui.add_space(t.space.stack);
    if let Some(library) = &ask.library
        && library.ask["elements"].is_array()
    {
        let left = plan["left"].as_u64().unwrap_or(0);
        let mut whole = library.whole;
        if left > 0 || whole {
            let label = tr!("format-upgrade-whole-library");
            if ui.add(widgets::checkbox(&mut whole, label)).changed() {
                clicked = Some(Clicked::Whole(whole));
            }
            if left > 0 {
                layout::muted(ui, tr!("format-upgrade-left", count = left));
            }
            ui.add_space(t.space.stack);
        }
    }
    egui::ScrollArea::vertical()
        .max_height(t.size.of(LIST_HEIGHT))
        .show(ui, |ui| {
            widgets::table("format-upgrade-files")
                .columns([Column::fill(), Column::fixed(t.size.of(120.0))])
                .show(ui, |table| {
                    table.header(|h| {
                        h.text(tr!("format-upgrade-file"));
                        h.text(tr!("format-upgrade-format"));
                    });
                    for file in list("files") {
                        table.row_with(widgets::RowLook::default(), |row| {
                            row.text(file["path"].as_str().unwrap_or_default());
                            row.text(tr!(
                                "format-upgrade-from-to",
                                from = file["from_format"].to_string(),
                                to = to.as_str()
                            ));
                        });
                    }
                });
            for need in &ask.needs {
                ui.add_space(t.space.stack);
                layout::text(
                    ui,
                    tr!(
                        "format-upgrade-needs",
                        file = need["path"].as_str().unwrap_or_default(),
                        why = need["why"].as_str().unwrap_or_default()
                    ),
                );
            }
            let left: Vec<&str> = list("edits_left")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            if !left.is_empty() {
                ui.add_space(t.space.stack);
                layout::text(
                    ui,
                    tr!("format-upgrade-edits-left", files = left.join(", ")),
                );
            }
            for retired in list("retired") {
                ui.add_space(t.space.stack);
                layout::text(
                    ui,
                    tr!(
                        "format-upgrade-stand-ins",
                        job = retired["output_job"].as_str().unwrap_or_default()
                    ),
                );
            }
            for warning in list("warnings").iter().filter_map(Value::as_str) {
                ui.add_space(t.space.stack);
                layout::warning(ui, warning);
            }
        });
    ui.add_space(t.space.section);
    let (label, note, folder) = match &mut ask.destination {
        Some(to) => (
            tr!("format-upgrade-destination"),
            tr!("format-upgrade-destination-note"),
            to,
        ),
        None => (
            tr!("format-upgrade-backup"),
            match ask.library {
                Some(_) => tr!("format-upgrade-backup-note-library"),
                None => tr!("format-upgrade-backup-note"),
            },
            &mut ask.backup_root,
        ),
    };
    let name = ui.add(widgets::form_name(&label));
    ui.horizontal(|ui| {
        ui.add(widgets::text_field(folder).width(t.size.of(FOLDER_WIDTH)))
            .labelled_by(name.id);
        if (ui.add(widgets::button(tr!("format-upgrade-browse")))).clicked() {
            clicked = Some(Clicked::Browse);
        }
    });
    layout::muted(ui, note);
    if let Some(error) = &ask.error {
        layout::error(ui, error);
    }
    let ready = ask.is_ready();
    let copying = ask.destination.is_some();
    modal::buttons(ui, |ui| {
        if copying {
            let save = widgets::button(tr!("format-upgrade-save-copy")).primary();
            if ui.add_enabled(ready, save).clicked() {
                clicked = Some(Clicked::SaveAs);
            }
            if ui
                .add(widgets::button(tr!("format-upgrade-back")))
                .clicked()
            {
                clicked = Some(Clicked::Back);
            }
        } else {
            let label = match &ask.library {
                Some(library) if library.then.is_none() => tr!("format-upgrade-upgrade"),
                _ => tr!("format-upgrade-save"),
            };
            let save = widgets::button(label).primary();
            if ui.add_enabled(ready, save).clicked() {
                clicked = Some(Clicked::Save);
            }
            if ask.library.is_none()
                && (ui.add(widgets::button(tr!("format-upgrade-save-as")))).clicked()
            {
                clicked = Some(Clicked::SaveAs);
            }
        }
        if (ui.add(widgets::button(tr!("format-upgrade-cancel")))).clicked() {
            clicked = Some(Clicked::Cancel);
        }
    });
    clicked
}

impl Shell {
    /// The upgrade a save waits for the user's yes to.
    pub fn format_upgrade(&self) -> Option<&FormatUpgrade> {
        self.format_upgrade.as_ref()
    }

    /// Asks about bringing all of the Library `library` up to the current format, or notes
    /// that it is.
    pub fn upgrade_library(&mut self, library: Uuid) {
        let mut ask = FormatUpgrade::of(&Value::Null, Vec::new(), Value::Null);
        let of = json!({ "library": library });
        ask.library = Some(LibraryUpgrade {
            ask: of.clone(),
            then: None,
            whole: true,
        });
        // A failure is told in the status bar.
        match self.run_reporting("migration.preview", of) {
            Ok(out) if out["library_plan"].is_null() => {
                self.set_note(tr!("format-upgrade-library-current"));
            }
            Ok(mut out) => {
                ask.plan = out["library_plan"].take();
                ask.backup_root = (ask.plan["backup_root"].as_str().unwrap_or_default()).to_owned();
                self.format_upgrade = Some(ask);
            }
            Err(_) => {}
        }
    }

    /// The plan for the answer as `ask` has it now.
    fn preview_format_upgrade(&mut self, ask: &FormatUpgrade) -> Result<Value, String> {
        let mut out = (self.engine.run("migration.preview", ask.ask())).map_err(|e| e.message)?;
        Ok(out[ask.plan_key()].take())
    }

    /// The question that `error`, from `command` with `params`, raises, if it raises
    /// one. When what was to be saved needs edits of other files too, it is about them all.
    pub(crate) fn ask_format_upgrade(
        &mut self,
        command: &str,
        params: &Value,
        error: &CommandError,
    ) -> Option<FormatUpgrade> {
        let details = error.details.as_ref()?;
        if details["reason"] != SELECTION_INCOMPLETE {
            return FormatUpgrade::from_error(command, params, error);
        }
        let needs = details["needs"].as_array()?.clone();
        let mut ask = FormatUpgrade::of(params, needs, Value::Null);
        let mut preview = ask.ask();
        preview.as_object_mut()?.remove("backup_root");
        let plan = self.engine.run("migration.preview", preview).ok()?["plan"].take();
        ask.backup_root = plan["backup_root"].as_str().unwrap_or_default().to_owned();
        ask.plan = plan;
        (!ask.plan.is_null()).then_some(ask)
    }

    pub(crate) fn format_upgrade_mut(&mut self) -> Option<&mut FormatUpgrade> {
        self.format_upgrade.as_mut()
    }

    /// Whether the question was just answered, and how: `true` once the files are saved.
    pub(crate) fn take_format_upgrade_answer(&mut self) -> Option<bool> {
        self.format_upgrade_answered.take()
    }

    /// Carries out the upgrade as the dialog has it. When it can't be, the dialog stays with
    /// the reason; when the files aren't as they were shown, with the new list.
    fn approve_format_upgrade(&mut self) {
        let Some(mut ask) = self.format_upgrade.take() else {
            return;
        };
        let params = ask.ask();
        let plan = match self.preview_format_upgrade(&ask) {
            Ok(plan) => plan,
            Err(e) => {
                ask.error = Some(e);
                self.format_upgrade = Some(ask);
                return;
            }
        };
        let same = ["files", "retired", "warnings"]
            .iter()
            .all(|k| plan[k] == ask.plan[k]);
        if !same && !plan.is_null() {
            ask.plan = plan;
            ask.error = Some(tr!("format-upgrade-changed"));
            self.format_upgrade = Some(ask);
            return;
        }
        let mut apply = params;
        apply["preview_hash"] = plan["preview_hash"].clone();
        apply["approval"] = json!(true);
        match self.run("migration.apply", apply) {
            Ok(out) => {
                let note = match out["backup"]["path"].as_str() {
                    Some(path) => tr!("format-upgrade-done", path = path),
                    None => tr!(
                        "format-upgrade-copied",
                        path = out["path"].as_str().unwrap_or_default()
                    ),
                };
                self.set_note(note);
                self.format_upgrade_answered = Some(true);
                if let Some((command, params)) = ask.library.and_then(|l| l.then) {
                    // It may ask again, for files of another Library.
                    let done = self.run_reporting(&command, params).is_ok();
                    self.format_upgrade_answered = (self.format_upgrade.is_none()).then_some(done);
                }
            }
            Err(e) => {
                ask.error = Some(e.message);
                self.format_upgrade = Some(ask);
            }
        }
    }
}
