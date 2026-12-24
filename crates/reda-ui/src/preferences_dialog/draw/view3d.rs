//! The 3D View page under PCB: Projection on
//! arrival and Background as segmented controls, Turn speed as a slider, Show Not Fitted
//! Components as a checkbox, the quality choices as lists,
//! the four material colours as colour
//! buttons, the two GPU memory limits and the
//! mesh cache's as numbers, each writing
//! its `pcb.view3d.*` key.
//!
//! A setting shown here is drawn by [`PreferencesDialog::setting_row`] like any other:
//! the row asks [`PreferencesDialog::view3d_control`] for the control, so the search
//! results show the same segmented control or slider as the page does. The colours are
//! the schema's own colour editor.

use std::time::{Duration, Instant};

use egui::{Ui, WidgetInfo};
use reda_3d::StoredMeshes;
use reda_engine::preferences::{View3dPreferences, window_support};
use reda_engine::render::{Antialiasing, Level, Shadows};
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
const LOGOS: &str = "pcb.view3d.logos";
const ANTIALIASING_MOVING: &str = "pcb.view3d.antialiasing_moving";
const ANTIALIASING_REST: &str = "pcb.view3d.antialiasing_rest";
const SHADOWS_MOVING: &str = "pcb.view3d.shadows_moving";
const SHADOWS_REST: &str = "pcb.view3d.shadows_rest";
const MEMORY_BUDGET: &str = "pcb.view3d.memory_budget";
const MAX_BUFFER: &str = "pcb.view3d.max_buffer";
const MESH_CACHE: &str = "pcb.view3d.mesh_cache";

/// How long the size of the mesh cache on screen stands before it is looked up again.
const CACHE_SEEN: Duration = Duration::from_secs(5);

/// The page's groups, in order: the catalogue id of each heading and the keys under it.
const GROUPS: &[(&str, &[&str])] = &[
    (
        "pref-view3d-group-view",
        &[PROJECTION, BACKGROUND, TURN_SPEED, SHOW_NOT_FITTED, LOGOS],
    ),
    (
        "pref-view3d-group-quality",
        &[
            ANTIALIASING_MOVING,
            ANTIALIASING_REST,
            SHADOWS_MOVING,
            SHADOWS_REST,
        ],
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
    ("pref-view3d-group-memory", &[MEMORY_BUDGET, MAX_BUFFER]),
    ("pref-view3d-group-disk", &[MESH_CACHE]),
];

/// The level `value` names in quality setting `key`; `None` for any other setting.
fn level(key: &str, value: &Value) -> Option<Level> {
    match key {
        ANTIALIASING_MOVING | ANTIALIASING_REST => (Antialiasing::ALL.into_iter())
            .find(|a| *value == a.name())
            .map(Level::Antialiasing),
        SHADOWS_MOVING | SHADOWS_REST => (Shadows::ALL.into_iter())
            .find(|s| *value == s.name())
            .map(Level::Shadows),
        _ => None,
    }
}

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
            ANTIALIASING_MOVING | ANTIALIASING_REST | SHADOWS_MOVING | SHADOWS_REST => {
                self.quality_choice(ui, cx, setting)
            }
            MESH_CACHE => {
                self.editor(ui, cx, setting);
                self.clear_cache(ui, cx);
            }
            _ => return false,
        }
        true
    }

    /// Clear Cache, beside the mesh cache's limit.
    fn clear_cache(&mut self, ui: &mut Ui, cx: &mut Cx<'_>) {
        let any = self.meshes_stored(cx).entries > 0;
        let button = widgets::button(tr!("pref-view3d-mesh-cache-clear"));
        if ui.add_enabled(any, button).clicked() {
            match cx.shell.run("app.mesh_cache.clear", json!({})) {
                Ok(_) => self.problems.remove(MESH_CACHE),
                Err(e) => self.problems.insert(MESH_CACHE.to_owned(), e.message),
            };
            self.meshes_seen = None;
        }
    }

    /// What the mesh cache has on disk, looked up now and then while it is on screen.
    fn meshes_stored(&mut self, cx: &Cx<'_>) -> StoredMeshes {
        match self.meshes_seen {
            Some((seen, stored)) if seen.elapsed() < CACHE_SEEN => stored,
            _ => {
                let stored = cx.shell.engine().mesh_cache().stored();
                self.meshes_seen = Some((Instant::now(), stored));
                stored
            }
        }
    }

    /// A quality setting's list: every level, those the window's GPU can't draw with the
    /// reason beside them.
    fn quality_choice(&mut self, ui: &mut Ui, cx: &mut Cx<'_>, setting: &Setting) {
        let support = window_support();
        let mut marked = setting.clone();
        if let Kind::Choice(choices) = &mut marked.kind {
            for choice in choices {
                if let Some(level) = level(&setting.key, &choice.value) {
                    choice.label = crate::view3d::gpu_notice::offered(level, &support);
                }
            }
        }
        self.editor(ui, cx, &marked);
    }

    /// What is drawn instead of a quality level the window's GPU can't do.
    pub(super) fn view3d_warning(&self, cx: &Cx<'_>, setting: &Setting) -> Option<String> {
        let view3d = &cx.shell.preferences().pcb.view3d;
        let (_, fallback) = view3d.effective_quality(&setting.key)?;
        fallback.map(|f| crate::view3d::gpu_notice::fallback(&f))
    }

    /// What a quality level is good for, and what a 3D memory limit comes to: its caption
    /// says the value in force and whether the GPU's own limit lowers it.
    pub(super) fn view3d_caption(&self, cx: &Cx<'_>, setting: &Setting) -> Option<String> {
        let view3d = &cx.shell.preferences().pcb.view3d;
        match setting.key.as_str() {
            ANTIALIASING_MOVING | ANTIALIASING_REST | SHADOWS_MOVING | SHADOWS_REST => {
                let level = level(&setting.key, &self.value(cx.shell, &setting.key))?;
                let about = format!("pref-view3d-about-{}-{}", level.setting(), level.name());
                Some(crate::i18n::translate(&about.replace('_', "-"), &[]))
            }
            MEMORY_BUDGET => Some(match view3d.memory_budget {
                Some(mib) => tr!("pref-view3d-memory-in-force", mib = mib.get()),
                None => tr!("pref-view3d-memory-auto"),
            }),
            MESH_CACHE => {
                let (_, stored) = self.meshes_seen?;
                Some(tr!(
                    "pref-view3d-mesh-cache-in-use",
                    mib = stored.bytes.div_ceil(1 << 20),
                    count = stored.entries
                ))
            }
            MAX_BUFFER => {
                let (mib, device) = view3d.effective_buffer_mib();
                let asked = view3d.max_buffer.map(|m| u64::from(m.get()));
                Some(
                    if asked.is_some_and(|asked| mib < asked) || device == Some(mib) {
                        tr!("pref-view3d-buffer-clamped", mib = mib)
                    } else {
                        tr!("pref-view3d-buffer-in-force", mib = mib)
                    },
                )
            }
            _ => None,
        }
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
