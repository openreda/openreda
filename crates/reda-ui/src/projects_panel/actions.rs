//! What can be done from the Projects panel. Every way to start an action, a menu, an
//! inline button, the keyboard or a drag, asks the same [`Panel::refusal`] and goes
//! through the same [`Panel::act`].

use egui::Ui;
use reda_engine::model::{DocumentKind, Uuid};
use serde_json::json;

use super::{Panel, ProjectsAction, Renaming, item_id};
use crate::layout::{PanelId, TabKey};
use crate::widgets;
use crate::{new_project, settings, tr};

/// What a menu was opened on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    /// The header, or the blank area.
    Project,
    Design,
    Jobs,
    Libraries,
    Sheet(Uuid),
    Pcb(Uuid),
    Missing(Uuid),
    Job(Uuid),
    /// A Project Library folder, by its path in the Project.
    Folder(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Action {
    AddSheet,
    AddPcb,
    NewJob,
    AddFolder,
    ProjectSettings,
    SaveAll,
    Package,
    ShowProject,
    Open(Uuid),
    Rename(Uuid),
    BoardSetup,
    MoveUp(Uuid),
    MoveDown(Uuid),
    /// Puts the first Sheet in the second's place, as a drag onto it does.
    MoveOnto(Uuid, Uuid),
    Delete(Uuid),
    Relink(Uuid),
    RemoveMissing(Uuid),
    RunAll,
    RunJob(Uuid),
    EditJob(Uuid),
    DuplicateJob(Uuid),
    DeleteJob(Uuid),
    ShowFolder(String),
    RemoveFolder(String),
}

impl Target {
    /// The menu, in display order; the groups are set off by separators.
    fn menu(&self) -> Vec<Vec<Action>> {
        use Action::*;
        match self {
            Target::Project => vec![
                vec![AddSheet, AddPcb, NewJob, AddFolder],
                vec![ProjectSettings, SaveAll, Package, ShowProject],
            ],
            Target::Design => vec![vec![AddSheet, AddPcb]],
            Target::Jobs => vec![vec![NewJob, RunAll]],
            Target::Libraries => vec![vec![AddFolder]],
            Target::Sheet(d) => vec![
                vec![Open(*d), Rename(*d)],
                vec![AddSheet, MoveUp(*d), MoveDown(*d)],
                vec![Delete(*d)],
            ],
            Target::Pcb(d) => vec![vec![Open(*d), Rename(*d), BoardSetup], vec![Delete(*d)]],
            Target::Missing(d) => vec![vec![Relink(*d), RemoveMissing(*d)]],
            Target::Job(j) => vec![
                vec![RunJob(*j), EditJob(*j), DuplicateJob(*j)],
                vec![NewJob, DeleteJob(*j)],
            ],
            Target::Folder(path) => vec![
                vec![ShowFolder(path.clone()), AddFolder],
                vec![RemoveFolder(path.clone())],
            ],
        }
    }
}

impl Action {
    fn label(&self) -> String {
        match self {
            Action::AddSheet => tr!("projects-add-sheet"),
            Action::AddPcb => tr!("projects-add-pcb"),
            Action::NewJob => tr!("projects-new-job"),
            Action::AddFolder => tr!("projects-add-library-folder"),
            Action::ProjectSettings => tr!("projects-settings"),
            Action::SaveAll => tr!("projects-save-all"),
            Action::Package => tr!("projects-package"),
            Action::ShowProject | Action::ShowFolder(_) => tr!("projects-show-in-folder"),
            Action::Open(_) => tr!("projects-open"),
            Action::Rename(_) => tr!("projects-rename"),
            Action::BoardSetup => tr!("projects-board-setup"),
            Action::MoveUp(_) => tr!("projects-move-up"),
            Action::MoveDown(_) => tr!("projects-move-down"),
            // Only a drag does it.
            Action::MoveOnto(..) => String::new(),
            Action::Delete(_) | Action::DeleteJob(_) => tr!("projects-delete"),
            Action::Relink(_) => tr!("projects-relink"),
            Action::RemoveMissing(_) => tr!("projects-remove-from-project"),
            Action::RunAll => tr!("projects-run-all"),
            Action::RunJob(_) => tr!("projects-run-job"),
            Action::EditJob(_) => tr!("projects-edit-job"),
            Action::DuplicateJob(_) => tr!("projects-duplicate"),
            Action::RemoveFolder(_) => tr!("projects-remove-folder"),
        }
    }
}

impl Panel<'_> {
    /// The items of `target`'s menu; the one chosen comes back. A refused one is greyed
    /// and says why.
    pub(super) fn menu_items(&self, ui: &mut Ui, target: &Target) -> Option<Action> {
        let mut chosen = None;
        for (i, group) in target.menu().into_iter().enumerate() {
            if i > 0 {
                widgets::menu_separator(ui);
            }
            for action in group {
                let item = widgets::menu_item(action.label()).refused(self.refusal(&action));
                if ui.add(item).clicked() {
                    ui.close();
                    chosen = Some(action);
                }
            }
        }
        chosen
    }

    /// Why `action` cannot be done now.
    pub(super) fn refusal(&self, action: &Action) -> Option<String> {
        match action {
            Action::AddPcb => {
                let listed = self.project.document_list();
                let pcb = listed.iter().find(|d| d.entry.kind == DocumentKind::Pcb)?;
                Some(match pcb.missing {
                    true => tr!("projects-pcb-missing"),
                    false => tr!("projects-pcb-exists"),
                })
            }
            Action::NewJob => {
                if self.project.fab_presets().next().is_none() {
                    return Some(tr!("projects-no-fab-preset"));
                }
                let listed = self.project.document_list();
                match listed.iter().find(|d| d.entry.kind == DocumentKind::Pcb) {
                    Some(pcb) => pcb.missing.then(|| tr!("projects-pcb-missing")),
                    None => Some(tr!("projects-no-pcb-for-job")),
                }
            }
            Action::RunAll => {
                (self.project.output_jobs().next().is_none()).then(|| tr!("projects-no-jobs"))
            }
            Action::RunJob(job) => {
                settings::output_job::broken(self.project, *job).then(|| tr!("output-job-broken"))
            }
            Action::MoveUp(sheet) => {
                (self.neighbour(*sheet, -1).is_none()).then(|| tr!("projects-first-sheet"))
            }
            Action::MoveDown(sheet) => {
                (self.neighbour(*sheet, 1).is_none()).then(|| tr!("projects-last-sheet"))
            }
            _ => None,
        }
    }

    /// Does `action`, unless it is refused.
    pub(super) fn act(&mut self, ui: &Ui, action: Action) {
        if self.refusal(&action).is_some() {
            return;
        }
        // Working in the panel makes it the one Mod+Z undoes in, as a press in it does:
        // the keyboard may have come here without a press.
        let projects = TabKey::Panel(PanelId::Projects);
        if !matches!(action, Action::Open(_))
            && self.shell.layout().focus.as_ref() != Some(&projects)
        {
            self.run("layout.tab.activate", json!({"tab": projects.to_string()}));
        }
        match action {
            Action::AddSheet => self.run("document.add", json!({"kind": "schematic"})),
            Action::AddPcb => {
                let form = new_project::NewPcbForm::new(
                    self.project,
                    self.shell.engine().user_dirs(),
                    std::sync::Arc::new(self.shell.engine().libraries()),
                );
                self.state.new_pcb = Some((self.project.uuid(), form));
            }
            Action::NewJob => {
                if let Some(preset) = self.project.fab_presets().next().map(|p| p.uuid) {
                    self.run("output.job.add", json!({"fab_preset": preset}));
                }
            }
            Action::AddFolder => self.action = Some(ProjectsAction::AddLibraryFolder),
            Action::ProjectSettings => self.action = Some(ProjectsAction::ProjectSettings),
            Action::SaveAll => self.run("project.save", json!({})),
            Action::Package => self.action = Some(ProjectsAction::Package),
            Action::ShowProject => self.action = self.folder().map(ProjectsAction::ShowInFolder),
            Action::ShowFolder(path) => {
                self.action = (self.folder()).map(|f| ProjectsAction::ShowInFolder(f.join(path)));
            }
            Action::Open(document) => {
                self.run("document.open", json!({"document": document}));
                // The canvas gets the keys now, not the row.
                ui.memory_mut(|m| {
                    if let Some(focused) = m.focused() {
                        m.surrender_focus(focused);
                    }
                });
            }
            Action::Rename(document) => {
                if let Some(entry) = self.project.document(document) {
                    self.state.renaming = Some(Renaming {
                        document,
                        text: entry.title.clone(),
                        fresh: true,
                        grace: 2,
                    });
                    self.state.scroll_to = Some(item_id(document));
                }
            }
            Action::BoardSetup => self.action = Some(ProjectsAction::BoardSetup),
            Action::MoveUp(sheet) => self.move_to(sheet, self.neighbour(sheet, -1)),
            Action::MoveDown(sheet) => self.move_to(sheet, self.neighbour(sheet, 1)),
            Action::MoveOnto(sheet, onto) if sheet != onto => self.move_to(sheet, Some(onto)),
            Action::MoveOnto(..) => {}
            Action::Relink(document) => self.action = Some(ProjectsAction::Relink(document)),
            // Its dialog asks first where something would go with the Document.
            Action::Delete(document) | Action::RemoveMissing(document) => {
                self.run("document.delete", json!({"document": document}));
            }
            Action::RunAll => self.action = Some(ProjectsAction::RunAllJobs),
            Action::RunJob(job) => self.action = Some(ProjectsAction::RunJob(job)),
            Action::EditJob(job) => self.action = Some(ProjectsAction::EditJob(job)),
            Action::DuplicateJob(job) => self.run("output.job.duplicate", json!({"job": job})),
            Action::DeleteJob(job) => self.run("output.job.delete", json!({"job": job})),
            Action::RemoveFolder(path) => {
                self.run("project.library.remove", json!({"path": path}));
            }
        }
    }

    /// The Sheet `step` places after `sheet` among all the Project's Sheets, shown or
    /// not, missing ones included.
    fn neighbour(&self, sheet: Uuid, step: isize) -> Option<Uuid> {
        let sheets: Vec<Uuid> = (self.project.document_list().iter())
            .filter(|d| d.entry.kind == DocumentKind::Schematic)
            .map(|d| d.entry.uuid)
            .collect();
        let at = sheets.iter().position(|s| *s == sheet)?;
        sheets.get(at.checked_add_signed(step)?).copied()
    }

    /// Puts `sheet` where `other` is in the Project's Document list.
    fn move_to(&mut self, sheet: Uuid, other: Option<Uuid>) {
        if let Some(other) = other {
            let index = self.index(other);
            self.run(
                "document.reorder",
                json!({"document": sheet, "index": index}),
            );
        }
    }
}
