//! The Upgrade Backups window: the
//! copies of original files that were made before an upgrade or a restore replaced them, and
//! getting one back. A copy is restored to a new folder unless the user asks for the
//! original to be replaced, which shows first what that does, as deleting a backup does.
//!
//! Every step is a `migration.backup` Command; this only shows them.

use std::path::{Path, PathBuf};

use egui::{Context, Id, Ui};
use reda_engine::command::{
    Command, CommandError, Context as CommandContext, Kind, Meta, NoParams, Registry,
};
use reda_engine::fs::display_path;
use reda_engine::upgrade::restore::{BackupInfo, BackupList, DeletePlan, RestorePlan};
use reda_engine::upgrade::{OwnerKind, Reason};
use serde_json::{Value, json};

use crate::bars::commands::{Done, Request, request};
use crate::dialogs::{FileDialogs, Pick};
use crate::settings::layout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::widgets::{self, Column, RowLook, Selection};
use crate::{modal, os, recovery, tr};

/// Opens the window.
pub const COMMAND: &str = "app.upgrade_backups.open";

/// The width of the window, in points, and the most its list takes before it scrolls.
const WIDTH: f32 = 860.0;
const HEIGHT: f32 = 320.0;
/// The width of a question, in points.
const QUESTION: f32 = 560.0;
/// The most files listed of what a restore does.
const FILES: usize = 100;

/// What a backup is of.
fn name(backup: &BackupInfo) -> String {
    match backup.kind {
        OwnerKind::Settings => tr!("backups-settings"),
        _ => backup.name.clone(),
    }
}

pub(crate) fn register(registry: &mut Registry) {
    registry.add(OpenBackups);
}

struct OpenBackups;

impl Command for OpenBackups {
    const META: Meta = Meta {
        id: COMMAND,
        title: "Upgrade Backups…",
        description: "Opens the window with the copies of original files that upgrades made, \
                      to restore, export or delete them. migration.backup.list returns them \
                      without a window.",
        category: "app",
        icon: "project_open",
        kind: Kind::View,
    };
    type Params = NoParams;
    type Output = Done;

    fn run(&self, cx: &mut CommandContext<'_>, _: NoParams) -> Result<Done, CommandError> {
        request(cx, Request::UpgradeBackups)?;
        Ok(Done {})
    }
}

/// What the window asks before it does it.
enum Asked {
    Replace(RestorePlan),
    Delete(DeletePlan),
}

/// The window, while it is open.
pub struct UpgradeBackups {
    list: BackupList,
    /// The folder of the backup that is selected.
    selected: Option<PathBuf>,
    asked: Option<Asked>,
    /// What was done last, or why it couldn't be.
    said: Option<Result<String, String>>,
    /// The Project that was restored last.
    restored: Option<PathBuf>,
}

impl UpgradeBackups {
    pub fn backups(&self) -> &[BackupInfo] {
        &self.list.backups
    }

    fn selected(&self) -> Option<&BackupInfo> {
        let path = self.selected.as_ref()?;
        self.list.backups.iter().find(|b| b.path == *path)
    }
}

/// What the user clicked.
enum Clicked {
    RestoreCopy,
    RestoreTo,
    Replace,
    Export,
    Locate,
    Delete,
    Open(PathBuf),
    Yes,
    Back,
    Close,
}

impl Shell {
    /// The Upgrade Backups window, while it is open.
    pub fn upgrade_backups(&self) -> Option<&UpgradeBackups> {
        self.upgrade_backups.as_ref()
    }

    pub fn open_upgrade_backups(&mut self) {
        let (list, said) = match self.list_backups() {
            Ok(list) => (list, None),
            Err(why) => {
                let list = BackupList {
                    backup_root: None,
                    backups: Vec::new(),
                    unreadable: Vec::new(),
                };
                (list, Some(Err(why)))
            }
        };
        self.upgrade_backups = Some(UpgradeBackups {
            selected: list.backups.first().map(|b| b.path.clone()),
            list,
            asked: None,
            said,
            restored: None,
        });
    }

    fn list_backups(&mut self) -> Result<BackupList, String> {
        let out = self
            .backup_command("migration.backup.list", json!({}))
            .map_err(|e| e.message)?;
        serde_json::from_value(out).map_err(|e| e.to_string())
    }

    fn backup_command(&mut self, id: &str, params: Value) -> Result<Value, CommandError> {
        self.engine_mut().run(id, params)
    }
}

/// Draws the window while it is open. Returns the restored Project the user wants to open.
pub(crate) fn show(ctx: &Context, shell: &mut Shell, files: &mut FileDialogs) -> Option<PathBuf> {
    let mut open = shell.upgrade_backups.take()?;
    let mut clicked = None;
    // A question is a dialog of its own: were it the same one, the click that opened it would
    // count as one outside it when it turns out smaller.
    let (id, title) = match &open.asked {
        None => ("upgrade-backups", tr!("backups-title")),
        Some(Asked::Replace(_)) => ("upgrade-backups-replace", tr!("backups-replace-title")),
        Some(Asked::Delete(_)) => ("upgrade-backups-delete", tr!("backups-delete-title")),
    };
    let dialog = modal::Dialog::new(Id::NULL.with(id), title)
        .width(match open.asked {
            None => WIDTH,
            Some(_) => QUESTION,
        })
        .show(ctx, |ui| {
            clicked = match &open.asked {
                Some(Asked::Replace(plan)) => replace(ui, plan, &open.said),
                Some(Asked::Delete(plan)) => delete(ui, plan, &open.said),
                None => content(ui, &mut open),
            };
        });
    if clicked.is_none() && dialog.should_close() && !files.busy() {
        clicked = Some(match open.asked {
            Some(_) => Clicked::Back,
            None => Clicked::Close,
        });
    }
    if let Some(clicked) = clicked {
        ctx.request_repaint();
        match clicked {
            Clicked::Close => return None,
            Clicked::Open(path) => return Some(path),
            clicked => carry_out(ctx, shell, files, &mut open, clicked),
        }
    }
    shell.upgrade_backups = Some(open);
    None
}

/// Takes the folder picked for a restore or an export.
pub(crate) fn picked(shell: &mut Shell, pick: Pick, folder: &Path) {
    let Some(mut open) = shell.upgrade_backups.take() else {
        return;
    };
    if let Some(backup) = open.selected.clone() {
        let id = match pick {
            Pick::BackupExport => "migration.backup.export",
            _ => "migration.backup.restore",
        };
        let params = json!({"backup": backup, "destination": folder});
        done(shell, &mut open, id, params);
    }
    shell.upgrade_backups = Some(open);
}

/// Runs a restore, an export or a deletion, says how it went and lists the backups again.
fn done(shell: &mut Shell, open: &mut UpgradeBackups, id: &str, params: Value) {
    open.restored = None;
    let is_project = open
        .selected()
        .is_some_and(|b| b.kind == OwnerKind::Project);
    open.said = Some(match shell.backup_command(id, params) {
        Err(e) => Err(e.message),
        Ok(out) if id == "migration.backup.delete" => {
            let count = out["deleted"].as_array().map_or(0, Vec::len);
            Ok(tr!("backups-deleted", count = count))
        }
        Ok(out) => {
            let folder = display_path(Path::new(out["folder"].as_str().unwrap_or_default()));
            if id == "migration.backup.restore" && is_project {
                open.restored = out["path"].as_str().map(PathBuf::from);
            }
            let mut said = match id {
                "migration.backup.export" => tr!("backups-exported", folder = folder),
                _ => tr!("backups-restored", folder = folder),
            };
            let warnings = out["warnings"].as_array().map_or(&[][..], Vec::as_slice);
            for warning in warnings.iter().filter_map(Value::as_str) {
                said.push('\n');
                said.push_str(warning);
            }
            Ok(said)
        }
    });
    if let Ok(list) = shell.list_backups() {
        open.list = list;
        if open.selected().is_none() {
            open.selected = open.list.backups.first().map(|b| b.path.clone());
        }
    }
}

/// Does what was clicked in a window that stays open.
fn carry_out(
    ctx: &Context,
    shell: &mut Shell,
    files: &mut FileDialogs,
    open: &mut UpgradeBackups,
    clicked: Clicked,
) {
    let selected = open.selected().cloned();
    match (clicked, selected) {
        (Clicked::Close | Clicked::Open(_), _) => {}
        (Clicked::Back, _) => {
            open.asked = None;
            open.said = None;
        }
        (Clicked::Yes, _) => match open.asked.take() {
            Some(Asked::Replace(plan)) => done(
                shell,
                open,
                "migration.backup.restore",
                json!({
                    "backup": plan.backup, "replace": true,
                    "approval": true, "preview_hash": plan.preview_hash,
                }),
            ),
            Some(Asked::Delete(plan)) => done(
                shell,
                open,
                "migration.backup.delete",
                json!({
                    "backups": paths(&plan), "protected": true,
                    "approval": true, "preview_hash": plan.preview_hash,
                }),
            ),
            None => {}
        },
        (Clicked::RestoreCopy, Some(backup)) => done(
            shell,
            open,
            "migration.backup.restore",
            json!({"backup": backup.path}),
        ),
        (Clicked::RestoreTo, Some(_)) => files.start(ctx, Pick::BackupRestore),
        (Clicked::Export, Some(_)) => files.start(ctx, Pick::BackupExport),
        (Clicked::Locate, Some(backup)) => {
            if let Err(e) = os::show_in_folder(&backup.path) {
                open.said = Some(Err(tr!("error-show-in-folder", error = e.to_string())));
            }
        }
        (Clicked::Replace, Some(backup)) => {
            open.restored = None;
            match replace_plan(shell, &backup) {
                Ok(plan) => {
                    open.said = None;
                    open.asked = Some(Asked::Replace(plan));
                }
                Err(why) => open.said = Some(Err(why)),
            }
        }
        (Clicked::Delete, Some(backup)) => {
            open.restored = None;
            let params = json!({"backups": [backup.path], "protected": true});
            let plan = (shell.backup_command("migration.backup.delete", params))
                .map_err(|e| e.message)
                .and_then(|out| {
                    serde_json::from_value::<DeletePlan>(out["plan"].clone())
                        .map_err(|e| e.to_string())
                });
            match plan {
                Ok(plan) => match plan.refused.first() {
                    Some(refused) => open.said = Some(Err(refused.why.clone())),
                    None => {
                        open.said = None;
                        open.asked = Some(Asked::Delete(plan));
                    }
                },
                Err(why) => open.said = Some(Err(why)),
            }
        }
        (_, None) => {}
    }
}

fn paths(plan: &DeletePlan) -> Vec<&Path> {
    plan.deletes.iter().map(|b| b.path.as_path()).collect()
}

/// What putting `backup` back over the original would do. It is asked by a restore that
/// lacks the yes.
fn replace_plan(shell: &mut Shell, backup: &BackupInfo) -> Result<RestorePlan, String> {
    let original = &backup.original;
    if backup.kind == OwnerKind::Project {
        let folder = original.parent();
        if folder.is_some() && shell.engine().location() == folder {
            return Err(tr!("backups-open"));
        }
        let held =
            (shell.engine().user_dirs()).and_then(|dirs| recovery::live_instance(dirs, original));
        if let Some(pid) = held {
            return Err(tr!(
                "error-project-held",
                project = backup.name.as_str(),
                pid = pid.to_string()
            ));
        }
    }
    let params = json!({"backup": backup.path, "replace": true});
    match shell.backup_command("migration.backup.restore", params) {
        Ok(_) => Err(tr!("backups-no-plan")),
        Err(e) => match &e.details {
            Some(details) if details["plan"].is_object() => {
                serde_json::from_value(details["plan"].clone()).map_err(|e| e.to_string())
            }
            _ => Err(e.message),
        },
    }
}

/// A size for people.
fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.0} kB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

fn numbers(formats: impl IntoIterator<Item = u32>) -> String {
    let formats: Vec<String> = formats.into_iter().map(|f| f.to_string()).collect();
    formats.join(", ")
}

fn say(ui: &mut Ui, said: &Option<Result<String, String>>) {
    match said {
        Some(Ok(text)) => {
            ui.add_space(ui.tokens().space.stack);
            layout::text(ui, text);
        }
        Some(Err(why)) => {
            ui.add_space(ui.tokens().space.stack);
            layout::error(ui, why);
        }
        None => {}
    }
}

fn content(ui: &mut Ui, open: &mut UpgradeBackups) -> Option<Clicked> {
    let t = ui.tokens();
    let mut clicked = None;
    layout::muted(ui, tr!("backups-intro"));
    ui.add_space(t.space.stack);
    if open.list.backups.is_empty() {
        layout::text(ui, tr!("backups-none"));
    }
    if !open.list.backups.is_empty() || !open.list.unreadable.is_empty() {
        let mut picked = None;
        egui::ScrollArea::vertical()
            .max_height(t.size.of(HEIGHT))
            .show(ui, |ui| {
                widgets::table("upgrade-backups")
                    .columns([
                        Column::fill(),
                        Column::fixed(t.size.of(170.0)),
                        Column::fixed(t.size.of(70.0)),
                        Column::fixed(t.size.of(150.0)),
                        Column::fixed(t.size.of(80.0)).number(),
                    ])
                    .show(ui, |table| {
                        table.header(|h| {
                            h.text(tr!("backups-of"));
                            h.text(tr!("backups-made"));
                            h.text(tr!("backups-format"));
                            h.text(tr!("backups-before"));
                            h.text(tr!("backups-size"));
                        });
                        for backup in &open.list.backups {
                            let look = match open.selected.as_ref() == Some(&backup.path) {
                                true => RowLook::selected(Selection::Live),
                                false => RowLook::default(),
                            };
                            let row = table.row_with(look, |row| {
                                row.text(name(backup));
                                row.text(&backup.made);
                                row.text(numbers(backup.formats.iter().copied()));
                                row.text(match (backup.reason, backup.partial) {
                                    (Reason::Restore, _) => tr!("backups-reason-restore"),
                                    (Reason::Upgrade, true) => tr!("backups-reason-part"),
                                    (Reason::Upgrade, false) => tr!("backups-reason-upgrade"),
                                });
                                row.text(size(backup.bytes));
                            });
                            if row.clicked() {
                                picked = Some(backup.path.clone());
                            }
                        }
                    });
                for folder in &open.list.unreadable {
                    layout::warning(
                        ui,
                        tr!(
                            "backups-unreadable",
                            folder = display_path(&folder.path),
                            why = folder.why.as_str()
                        ),
                    );
                }
            });
        if let Some(path) = picked {
            open.selected = Some(path);
            open.said = None;
            open.restored = None;
        }
    }
    if let Some(backup) = open.selected() {
        ui.add_space(t.space.section);
        let original = display_path(&backup.original);
        layout::text(ui, tr!("backups-original", path = original));
        layout::muted(ui, display_path(&backup.path));
        if !backup.protects.is_empty() {
            let formats = numbers(backup.protects.iter().copied());
            layout::muted(ui, tr!("backups-protects", formats = formats));
        }
        ui.add_space(t.space.stack);
        ui.horizontal_wrapped(|ui| {
            for (label, is) in [
                (tr!("backups-restore-copy"), Clicked::RestoreCopy),
                (tr!("backups-restore-to"), Clicked::RestoreTo),
                (tr!("backups-replace"), Clicked::Replace),
                (tr!("backups-export"), Clicked::Export),
                (tr!("backups-locate"), Clicked::Locate),
                (tr!("backups-delete"), Clicked::Delete),
            ] {
                if ui.add(widgets::button(label)).clicked() {
                    clicked = Some(is);
                }
            }
        });
    }
    say(ui, &open.said);
    modal::buttons(ui, |ui| {
        let close = ui.add(widgets::button(tr!("backups-close")));
        modal::focus_on_open(&close);
        if close.clicked() {
            clicked = Some(Clicked::Close);
        }
        if let Some(path) = &open.restored
            && ui.add(widgets::button(tr!("backups-open-it"))).clicked()
        {
            clicked = Some(Clicked::Open(path.clone()));
        }
    });
    clicked
}

/// What putting the files back over the original does.
fn replace(
    ui: &mut Ui,
    plan: &RestorePlan,
    said: &Option<Result<String, String>>,
) -> Option<Clicked> {
    let t = ui.tokens();
    let folder = display_path(&plan.folder);
    layout::text(ui, tr!("backups-replace-intro", folder = folder));
    egui::ScrollArea::vertical()
        .max_height(t.size.of(HEIGHT))
        .show(ui, |ui| {
            for (heading, files) in [
                (tr!("backups-replaces"), &plan.replaces),
                (tr!("backups-adds"), &plan.adds),
                (tr!("backups-stays"), &plan.stays),
            ] {
                if files.is_empty() {
                    continue;
                }
                ui.add_space(t.space.stack);
                layout::group(ui, &heading);
                for file in files.iter().take(FILES) {
                    layout::text(ui, file);
                }
                if files.len() > FILES {
                    layout::muted(ui, tr!("inspection-more", count = files.len() - FILES));
                }
            }
        });
    ui.add_space(t.space.stack);
    layout::muted(ui, tr!("backups-replace-note"));
    say(ui, said);
    let ready = !(plan.replaces.is_empty() && plan.adds.is_empty());
    if !ready {
        layout::text(ui, tr!("backups-replace-same"));
    }
    confirm(ui, tr!("backups-replace-yes"), ready)
}

fn delete(
    ui: &mut Ui,
    plan: &DeletePlan,
    said: &Option<Result<String, String>>,
) -> Option<Clicked> {
    for backup in &plan.deletes {
        layout::text(
            ui,
            tr!(
                "backups-delete-one",
                name = name(backup),
                made = backup.made.as_str(),
                size = size(backup.bytes)
            ),
        );
        if !backup.protects.is_empty() {
            let formats = numbers(backup.protects.iter().copied());
            layout::warning(ui, tr!("backups-delete-protected", formats = formats));
        }
    }
    say(ui, said);
    confirm(ui, tr!("backups-delete-yes"), true)
}

/// The buttons under a question: the one that does it, and Cancel, which has the keyboard.
fn confirm(ui: &mut Ui, yes: String, ready: bool) -> Option<Clicked> {
    let mut clicked = None;
    modal::buttons(ui, |ui| {
        if (ui.add_enabled(ready, widgets::button(yes).danger())).clicked() {
            clicked = Some(Clicked::Yes);
        }
        let back = ui.add(widgets::button(tr!("backups-cancel")));
        modal::focus_on_open(&back);
        if back.clicked() {
            clicked = Some(Clicked::Back);
        }
    });
    clicked
}
