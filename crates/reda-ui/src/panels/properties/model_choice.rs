//! The State and Finish rows of a selected Component, for each of REDA's own Models on its
//! Footprint that has more than one.
//! They are property rows with a list each, as the Panels page of the
//! `prototype/component-recipes` gallery decides them.

use std::sync::Arc;

use egui::{Id, Role, Ui, WidgetInfo};
use reda_engine::command::{ModelChoice, ModelChoices};
use reda_engine::commands::appearance::{BodyChoices, choices, in_use};
use reda_engine::model::{FinishChoice, ModelBody, Project, Uuid};

use super::unlocked_value_width;
use crate::properties::{ComponentProperties, Edit, MIXED, Shared};
use crate::settings::layout;
use crate::shell::Shell;
use crate::tr;
use crate::widgets::{self, Tooltip as _};

/// One Body that every selected Component has, and what they chose for it.
struct Row {
    body: BodyChoices,
    configuration: Shared<Option<Uuid>>,
    finish: Shared<Option<FinishChoice>>,
}

/// What the Model of `body` offers, read once for each revision of it.
fn offered(ui: &Ui, shell: &Shell, body: &ModelBody) -> Option<Result<ModelChoices, String>> {
    let variants = body.native.as_ref().map(|n| &n.variants);
    let id = Id::unique(("properties-model-choices", &body.model, variants));
    if let Some(kept) = ui.data(|d| d.get_temp::<Arc<ModelChoices>>(id)) {
        return Some(Ok((*kept).clone()));
    }
    let found = shell.engine().model_choices(body);
    if let Some(Ok(found)) = &found {
        ui.data_mut(|d| d.insert_temp(id, Arc::new(found.clone())));
    }
    found
}

/// The Bodies the selected Components share; none when their Footprints differ.
fn rows(ui: &Ui, shell: &Shell, project: &Project, component: &ComponentProperties) -> Vec<Row> {
    // From the board it is what the board shows.
    let targets = match component.footprints.is_empty() {
        true => &component.components,
        false => &component.footprints,
    };
    let all: Option<Vec<Vec<BodyChoices>>> = (targets.iter())
        .map(|target| {
            let (footprint, appearance) = in_use(project, *target)?;
            let find = |body: &ModelBody| offered(ui, shell, body);
            Some(choices(footprint, appearance, &find))
        })
        .collect();
    let all = all.unwrap_or_default();
    let Some(first) = all.first() else {
        return Vec::new();
    };
    let own = |b: &BodyChoices| {
        let configurations: Vec<Uuid> = b.configurations.iter().map(|s| s.id).collect();
        (b.body, b.default_configuration, configurations)
    };
    let alike = |other: &Vec<BodyChoices>| {
        other.len() == first.len() && other.iter().zip(first).all(|(a, b)| own(a) == own(b))
    };
    if !all.iter().all(alike) {
        return Vec::new();
    }
    (first.iter().enumerate())
        .filter_map(|(i, body)| {
            Some(Row {
                body: body.clone(),
                configuration: Shared::of(all.iter().map(|b| b[i].configuration))?,
                finish: Shared::of(all.iter().map(|b| b[i].finish))?,
            })
        })
        .collect()
}

fn name(of: &[ModelChoice], id: Uuid) -> Option<&str> {
    of.iter().find(|c| c.id == id).map(|c| c.name.as_str())
}

/// The rows, in the form of the Component's properties.
pub(super) fn show(
    ui: &mut Ui,
    shell: &Shell,
    component: &ComponentProperties,
    edits: &mut Vec<Edit>,
) {
    let Some(project) = shell.engine().project() else {
        return;
    };
    let rows = rows(ui, shell, project, component);
    let several = rows.len() > 1;
    for row in &rows {
        let b = &row.body;
        let label = |plain: String, of: fn(&str) -> String| match several {
            true => of(&b.name),
            false => plain,
        };
        let default = |known: Option<&str>| match known {
            Some(name) => tr!("properties-model-default-is", name = name),
            None => tr!("properties-model-default"),
        };
        if b.configurations.len() > 1 || row.configuration != Shared::Same(None) {
            let label = label(tr!("properties-model-configuration"), |name| {
                tr!("properties-model-configuration-of", model = name)
            });
            let mut list = vec![(
                None,
                default(name(&b.configurations, b.default_configuration)),
            )];
            list.extend(
                b.configurations
                    .iter()
                    .map(|s| (Some(s.id), s.name.clone())),
            );
            if let Some(to) = dropdown(
                ui,
                ("configuration", b.body),
                label,
                &row.configuration,
                &list,
            ) {
                edits.push(Edit::State(b.body, to));
            }
        }
        if !b.finishes.is_empty() || row.finish != Shared::Same(None) {
            let label = label(tr!("properties-model-finish"), |name| {
                tr!("properties-model-finish-of", model = name)
            });
            let own = b.default_finish.and_then(|f| name(&b.finishes, f));
            let mut list = vec![
                (None, default(own)),
                (Some(FinishChoice::Base), tr!("model-package-base-finish")),
            ];
            let finishes = b.finishes.iter();
            list.extend(finishes.map(|f| (Some(FinishChoice::Variant(f.id)), f.name.clone())));
            if let Some(to) = dropdown(ui, ("finish", b.body), label, &row.finish, &list) {
                edits.push(Edit::Finish(b.body, to));
            }
        }
    }
}

/// What is wrong with a choice, under the form.
pub(super) fn problems(ui: &mut Ui, shell: &Shell, component: &ComponentProperties) {
    let Some(project) = shell.engine().project() else {
        return;
    };
    for row in rows(ui, shell, project, component) {
        if let Some(why) = &row.body.problem {
            layout::warning(ui, tr!("properties-model-unread", why = why.as_str()));
        }
        if row.body.configuration_gone {
            layout::warning(ui, tr!("properties-model-configuration-gone"));
        }
        if row.body.finish_gone {
            layout::warning(ui, tr!("properties-model-finish-gone"));
        }
    }
}

/// A row with a list of `choices`; the one picked, unless it is there already.
fn dropdown<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: (&str, Uuid),
    label: String,
    value: &Shared<Option<T>>,
    choices: &[(Option<T>, String)],
) -> Option<Option<T>> {
    let mut picked = None;
    let shown = match value {
        Shared::Mixed => MIXED.to_owned(),
        Shared::Same(value) => (choices.iter())
            .find(|(choice, _)| choice == value)
            .map_or_else(|| tr!("properties-model-gone"), |(_, name)| name.clone()),
    };
    ui.add(widgets::form_name(label.as_str())).tooltip(&label);
    let width = unlocked_value_width(ui);
    let response = widgets::dropdown(id, shown)
        .width(width)
        .max_width(width)
        .show(ui, |ui| {
            for (choice, name) in choices {
                let current = value.same() == Some(choice);
                if ui.add(widgets::choice(current, name.as_str())).clicked() && !current {
                    picked = Some(*choice);
                }
            }
        })
        .response;
    response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label.as_str()));
    ui.end_row();
    picked
}
