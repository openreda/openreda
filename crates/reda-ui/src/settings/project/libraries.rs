//! The Libraries page: the Project Library paths, relative to the Project folder. Applied
//! with `project.library.remove` and `project.library.add`.

use std::path::Path;

use egui::Ui;
use reda_engine::library::normalise_library_path;
use reda_engine::model::Project;
use serde_json::json;

use crate::settings::{Draft, Page, PageCx, Problem, Step, field, layout};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets;

/// A Library path.
const PATH_WIDTH: f32 = 360.0;
/// The New Library name.
const NAME_WIDTH: f32 = 200.0;

/// The Library paths as typed, one row each.
#[derive(Clone, Debug, Default)]
pub struct LibrariesPage {
    rows: Draft<Vec<String>>,
    /// The New Library name being typed.
    pub new_name: String,
    /// What the last New Library did: the folder it made, or why it failed.
    created: Option<Result<String, String>>,
}

impl LibrariesPage {
    pub fn rows(&self) -> &[String] {
        self.rows.value()
    }

    /// Adds a row.
    pub fn add(&mut self, path: &str) {
        self.rows.value_mut().push(path.to_owned());
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.rows.value().len() {
            self.rows.value_mut().remove(index);
        }
    }

    /// Creates an empty Library named `name` in a folder of that name in the Project
    /// folder (`library.create`, at once, since it writes files) and adds its path as a
    /// row, which Apply registers with the Project.
    pub fn create(&mut self, shell: &mut Shell, name: &str) -> Result<String, String> {
        let params = json!({"path": name.trim(), "name": name.trim()});
        let out = shell
            .run("library.create", params)
            .map_err(|e| e.message.clone())?;
        let path = out["project_path"]
            .as_str()
            .unwrap_or(name.trim())
            .to_owned();
        self.add(&path);
        Ok(path)
    }

    /// Each row's stored form, or why it is invalid.
    fn checked(&self) -> Vec<Result<String, String>> {
        let mut seen: Vec<String> = Vec::new();
        self.rows
            .value()
            .iter()
            .map(|row| {
                if row.trim().is_empty() {
                    return Err(tr!("settings-library-blank"));
                }
                let path = normalise_library_path(row.trim())
                    .map_err(|why| tr!("settings-library-invalid", reason = why))?;
                if seen.contains(&path) {
                    return Err(tr!("settings-library-duplicate", path = path.as_str()));
                }
                seen.push(path.clone());
                Ok(path)
            })
            .collect()
    }
}

impl Page for LibrariesPage {
    fn title(&self) -> String {
        tr!("settings-page-libraries")
    }

    fn load(&mut self, project: &Project, reset: bool) {
        let fresh = project.props().libraries.clone();
        if reset || !self.rows.changed() {
            self.rows.load(fresh, reset);
            return;
        }
        // Keep the user's pending adds and removes, made on top of the Project's list
        // now: a change made elsewhere (an undo) stays as made.
        let (base, value) = (self.rows.base().clone(), self.rows.value().clone());
        let mut rows: Vec<String> = fresh
            .iter()
            .filter(|p| !base.contains(p) || value.contains(p))
            .cloned()
            .collect();
        for path in value.iter().filter(|p| !base.contains(p)) {
            if !rows.contains(path) {
                rows.push(path.clone());
            }
        }
        self.rows = Draft::new(fresh);
        *self.rows.value_mut() = rows;
    }

    fn steps(&self) -> Vec<Step> {
        let wanted: Vec<String> = self.checked().into_iter().flatten().collect();
        let base = self.rows.base();
        let removes = base
            .iter()
            .filter(|p| !wanted.contains(p))
            .map(|p| Step::new("project.library.remove", json!({ "path": p })));
        let adds = wanted
            .iter()
            .filter(|p| !base.contains(p))
            .map(|p| Step::new("project.library.add", json!({ "path": p })));
        removes.chain(adds).collect()
    }

    fn has_defaults(&self) -> bool {
        true
    }

    /// No Project Library paths.
    fn reset_to_defaults(&mut self, _shell: &mut crate::shell::Shell) {
        self.rows.set(Vec::new());
    }

    fn problems(&self) -> Vec<Problem> {
        self.checked()
            .into_iter()
            .enumerate()
            .filter_map(|(i, r)| r.err().map(|why| Problem::new(format!("path/{i}"), why)))
            .collect()
    }

    fn show(&mut self, ui: &mut Ui, cx: &mut PageCx<'_>) {
        let t = ui.tokens();
        layout::muted(ui, tr!("settings-libraries-note"));
        ui.add_space(t.space.stack);
        let mut remove = None;
        let count = self.rows.value().len();
        if count == 0 {
            layout::muted(ui, tr!("projects-no-libraries"));
        }
        for i in 0..count {
            let problem = cx.problem(&format!("path/{i}")).cloned();
            ui.horizontal_top(|ui| {
                let label = tr!("settings-library-path", number = i + 1);
                field(
                    ui,
                    &label,
                    &mut self.rows.value_mut()[i],
                    PATH_WIDTH,
                    problem.as_ref(),
                );
                let row = tr!("settings-library-remove", number = i + 1);
                let button = ui.add(widgets::button(tr!("projects-remove-folder")));
                button.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, row.clone())
                });
                if button.clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.remove(i);
        }
        ui.horizontal(|ui| {
            if ui
                .add(widgets::button(tr!("settings-library-add-path")))
                .clicked()
            {
                self.add("");
            }
            if ui
                .add(widgets::button(tr!("projects-add-library-folder")))
                .clicked()
            {
                cx.pick_folder();
            }
        });
        ui.horizontal(|ui| {
            let label = tr!("settings-library-new-name");
            let response = ui.add(
                widgets::text_field(&mut self.new_name)
                    .hint(label.clone())
                    .width(NAME_WIDTH),
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::TextInput, true, label.clone())
            });
            let create = ui.add_enabled(
                !self.new_name.trim().is_empty(),
                widgets::button(tr!("settings-library-new")),
            );
            if create.clicked() {
                let name = std::mem::take(&mut self.new_name);
                self.created = Some(self.create(cx.shell, &name));
            }
        });
        match &self.created {
            Some(Ok(path)) => {
                layout::muted(ui, tr!("settings-library-created", path = path.as_str()));
            }
            Some(Err(why)) => {
                layout::error(ui, why);
            }
            None => {}
        }
    }

    fn picked_folder(&mut self, path: &Path) {
        self.add(&path.to_string_lossy().replace('\\', "/"));
    }
}
