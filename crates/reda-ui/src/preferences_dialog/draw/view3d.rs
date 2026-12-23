//! The 3D View page under PCB: Projection on
//! arrival and Background as segmented controls, Turn speed as a slider, Show Not Fitted
//! Components as a checkbox, and the four material colours as colour buttons, each writing
//! its `pcb.view3d.*` key.
//!
//! A setting shown here is drawn by [`PreferencesDialog::setting_row`] like any other:
//! the row asks [`PreferencesDialog::view3d_control`] for the control, so the search
//! results show the same segmented control or slider as the page does. The colours are
//! the schema's own colour editor.

use egui::{Ui, WidgetInfo};
use reda_engine::preferences::View3dPreferences;
use serde_json::{Value, json};

use super::{Cx, label_width};
use crate::preferences_dialog::{Kind, PageId, PreferencesDialog, Setting};
use crate::settings::layout;
use crate::tr;
use crate::widgets;

const PROJECTION: &str = "pcb.view3d.projection";
const BACKGROUND: &str = "pcb.view3d.background";
const TURN_SPEED: &str = "pcb.view3d.turn_speed";
const SHOW_NOT_FITTED: &str = "pcb.view3d.show_not_fitted";

/// The page's groups, in order: the catalogue id of each heading and the keys under it.
const GROUPS: &[(&str, &[&str])] = &[
    (
        "pref-view3d-group-view",
        &[PROJECTION, BACKGROUND, TURN_SPEED, SHOW_NOT_FITTED],
    ),
    (
        "pref-view3d-group-colours",
        &[
            "pcb.view3d.colour.mask",
            "pcb.view3d.colour.silk",
            "pcb.view3d.colour.finish",
            "pcb.view3d.colour.core",
        ],
    ),
];

impl PreferencesDialog {
    /// The page: each group's heading over its settings, the labels in one column, the
    /// colours with a line on when they apply.
    pub(super) fn view3d_page(&mut self, ui: &mut Ui, cx: &mut Cx<'_>) {
        let rows = self.rows(cx.shell, PageId::VIEW_3D);
        if rows.is_empty() {
            layout::muted(ui, tr!("pref-none-modified"));
            return;
        }
        let width = label_width(ui, rows.iter().map(|s| s.label.as_str()));
        for (heading, keys) in GROUPS {
            let mut shown = keys
                .iter()
                .filter_map(|key| rows.iter().find(|s| s.key == *key))
                .peekable();
            if shown.peek().is_none() {
                continue;
            }
            layout::group(ui, &crate::i18n::translate(heading, &[]));
            if *heading == "pref-view3d-group-colours" {
                layout::muted(ui, tr!("pref-view3d-colours-apply"));
            }
            for setting in shown {
                self.setting_row(ui, cx, setting, width);
            }
        }
    }

    /// Draws the control of a 3D view setting that has one of its own, and says whether
    /// it did.
    pub(super) fn view3d_control(
        &mut self,
        ui: &mut Ui,
        cx: &mut Cx<'_>,
        setting: &Setting,
    ) -> bool {
        match setting.key.as_str() {
            PROJECTION | BACKGROUND => self.view3d_segments(ui, cx, setting),
            TURN_SPEED => self.turn_speed(ui, cx, setting),
            _ => return false,
        }
        true
    }

    /// A segmented control over the setting's choices, in the schema's order: it applies
    /// when clicked.
    fn view3d_segments(&mut self, ui: &mut Ui, cx: &mut Cx<'_>, setting: &Setting) {
        let Kind::Choice(choices) = &setting.kind else {
            return;
        };
        let key = setting.key.as_str();
        let options: Vec<(Value, &str)> = choices
            .iter()
            .map(|c| (c.value.clone(), c.label.as_str()))
            .collect();
        let mut value = self.value(cx.shell, key);
        if ui.add(widgets::segmented(&mut value, &options)).changed() {
            let _ = self.set(cx.shell, key, value);
        }
    }

    /// Turn speed: a slider from a quarter of the standard speed to four times it, the
    /// standard in the middle. A drag along the rail is written when it ends.
    fn turn_speed(&mut self, ui: &mut Ui, cx: &mut Cx<'_>, setting: &Setting) {
        let key = setting.key.as_str();
        let pending = egui::Id::NULL.with(("pref-pending", key));
        let stored = self.value(cx.shell, key).as_f64().unwrap_or(1.0);
        let mut speed: f64 = ui.data(|d| d.get_temp(pending)).unwrap_or(stored);
        let range = View3dPreferences::TURN_SPEEDS;
        let slider = widgets::slider(&mut speed, range)
            .logarithmic(true)
            .formatter(|v| tr!("pref-view3d-turn-speed-value", speed = format!("{v:.2}")));
        let response = ui.add(slider);
        let label = setting.label.clone();
        response.widget_info(|| WidgetInfo::slider(true, speed, label.as_str()));
        if response.changed() {
            ui.data_mut(|d| d.insert_temp(pending, speed));
        }
        let held: Option<f64> = ui.data(|d| d.get_temp(pending));
        let settled = !ui.input(|i| i.pointer.any_down());
        if let Some(speed) = held
            && settled
        {
            ui.data_mut(|d| d.remove::<f64>(pending));
            if speed != stored {
                let _ = self.set(cx.shell, key, json!(speed));
            }
        }
    }
}
