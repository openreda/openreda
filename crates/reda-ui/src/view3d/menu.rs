//! The 3D view chip and its menu: in 3D the chip
//! takes the place the active Layer's chip has in 2D, at the canvas's top right, and opens
//! a menu that stays open while its switches and sliders are used. Top to bottom:
//!
//! - **Show:** a switch and an opacity for Bodies, Silkscreen, Copper and Board, then a
//!   Solder mask switch and a Height Areas switch, off by default (`view.3d.show`).
//! - **Projection:** Orthographic or Perspective (`view.3d.projection`).
//! - **View:** Fit and the face views, each with its key (`view.3d.fit`, `view.3d.look`).
//! - **Save image…** (`view.3d.save_image`, which opens its dialog).
//! - **Measure** (`view.3d.measure`) and **Measure Clearance**
//!   (`view.3d.measure_clearance`).
//! - **Back to 2D** (`view.2d`).
//!
//! Drawing only: each change is a Command returned for the window to run.

use egui::{Align2, Id, LayerId, Order, Rect, Role, Ui, WidgetInfo, vec2};
use reda_3d::{Show, ShowKind};
use reda_engine::model::{Uuid, opacity_percent};
use serde_json::{Value, json};

use super::{FaceView, Projection};
use crate::bars::Binding;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::{tr, widgets};

/// A Command for the window to run.
pub type Invocation = (String, Value);

/// How far the chip sits from the canvas's right edge, as the Layer chip does.
const INSET: f32 = 8.0;
/// The menu's width.
const MENU_WIDTH: f32 = 260.0;
/// The opacity sliders' rail.
const SLIDER_WIDTH: f32 = 96.0;

fn area(id: Id) -> Id {
    id.with("view3d-chip")
}

/// Where the chip showed last frame, so the gizmo sits under it.
pub(crate) fn last_rect(ui: &Ui, id: Id) -> Option<Rect> {
    ui.memory(|m| {
        let layer = LayerId::new(Order::Middle, area(id));
        m.areas()
            .visible_last_frame(&layer)
            .then(|| m.area_rect(area(id)))
            .flatten()
    })
}

/// The name of a kind of the Show set.
pub(crate) fn kind_name(kind: ShowKind) -> String {
    match kind {
        ShowKind::Bodies => tr!("view3d-show-bodies"),
        ShowKind::Silkscreen => tr!("view3d-show-silkscreen"),
        ShowKind::Copper => tr!("view3d-show-copper"),
        ShowKind::Board => tr!("view3d-show-board"),
        ShowKind::SolderMask => tr!("view3d-show-solder-mask"),
        ShowKind::HeightAreas => tr!("view3d-show-height-areas"),
        ShowKind::MissingModels => tr!("view3d-show-missing-models"),
    }
}

/// The name of a face view.
pub fn face_title(face: FaceView) -> String {
    match face {
        FaceView::Top => tr!("view3d-face-top"),
        FaceView::Bottom => tr!("view3d-face-bottom"),
        FaceView::Front => tr!("view3d-face-front"),
        FaceView::Back => tr!("view3d-face-back"),
        FaceView::Left => tr!("view3d-face-left"),
        FaceView::Right => tr!("view3d-face-right"),
        FaceView::ThreeQuarter => tr!("view3d-face-three-quarter"),
    }
}

/// The Command a face view runs.
pub(crate) fn look(document: Uuid, face: FaceView) -> Invocation {
    (
        "view.3d.look".into(),
        json!({"document": document, "face": face.name()}),
    )
}

/// The key bound to `command` with `params` in what is active now, labelled for this OS.
fn key(ui: &Ui, shell: &Shell, command: &str, params: Value) -> Option<String> {
    let binding = if params.as_object().is_some_and(|p| p.is_empty()) {
        Binding::Command(command.to_owned())
    } else {
        Binding::Raw {
            command: command.to_owned(),
            params,
        }
    };
    let mac = ui.ctx().os().is_mac();
    let active = crate::keymap::active(shell);
    let chord = shell.keymap().shortcut(&binding, &active)?;
    Some(chord.label(mac))
}

/// The chip over board `document`'s canvas `canvas` (id `id`) in 3D, drawn with the view's
/// `projection`; returns the Commands its menu runs.
pub(crate) fn show(
    ui: &Ui,
    shell: &Shell,
    document: Uuid,
    id: Id,
    canvas: Rect,
    projection: Projection,
) -> Vec<Invocation> {
    let mut out = Vec::new();
    let t = ui.tokens();
    egui::Area::new(area(id))
        .order(Order::Middle)
        .fixed_pos(canvas.right_top() + vec2(-INSET, crate::bars::draw::ACTIVE_BAR_TOP))
        .pivot(Align2::RIGHT_TOP)
        .show(ui.ctx(), |ui| {
            widgets::floating_frame(&t).show(ui, |ui| {
                let face = ui.add(
                    widgets::chip(tr!("view3d-chip"))
                        .chevron()
                        .name(tr!("view3d-chip-name")),
                );
                widgets::menu(&face)
                    .stay_open()
                    .width(MENU_WIDTH)
                    .named(tr!("view3d-chip-name"))
                    .show(|ui| items(ui, shell, document, projection, &mut out));
            });
        });
    out
}

fn heading(ui: &mut Ui, text: String) {
    let t = ui.tokens();
    ui.label(t.ty.small.rich(text).color(t.color.text.muted));
}

fn items(
    ui: &mut Ui,
    shell: &Shell,
    document: Uuid,
    projection: Projection,
    out: &mut Vec<Invocation>,
) {
    let set = shell.show_3d(document);
    heading(ui, tr!("view3d-show"));
    show_rows(ui, &set, document, out);

    widgets::menu_separator(ui);
    heading(ui, tr!("view3d-projection"));
    let mut picked = projection;
    let options = [
        (
            Projection::Orthographic,
            tr!("view3d-projection-orthographic"),
        ),
        (
            Projection::Perspective,
            tr!("view3d-projection-perspective"),
        ),
    ];
    let switch = ui.add(widgets::segmented(&mut picked, &options));
    switch.widget_info(|| WidgetInfo::labeled(Role::RadioGroup, true, tr!("view3d-projection")));
    if picked != projection {
        let name = match picked {
            Projection::Orthographic => "orthographic",
            Projection::Perspective => "perspective",
        };
        out.push((
            "view.3d.projection".into(),
            json!({"document": document, "projection": name}),
        ));
    }

    widgets::menu_separator(ui);
    heading(ui, tr!("view3d-view"));
    let mut fit = widgets::menu_item(tr!("view3d-fit"));
    if let Some(k) = key(ui, shell, "view.3d.fit", json!({})) {
        fit = fit.shortcut(k);
    }
    if ui.add(fit).clicked() {
        out.push(("view.3d.fit".into(), json!({"document": document})));
    }
    for face in FaceView::ALL {
        let mut item = widgets::menu_item(face_title(face));
        if let Some(k) = key(ui, shell, "view.3d.look", json!({"face": face.name()})) {
            item = item.shortcut(k);
        }
        if ui.add(item).clicked() {
            out.push(look(document, face));
        }
    }

    // A Footprint's 3D view saves no image (board-image.md#not-in-v03).
    if shell.engine().element(document).is_none() {
        widgets::menu_separator(ui);
        if ui
            .add(widgets::menu_item(tr!("view3d-save-image")))
            .clicked()
        {
            out.push((
                super::save_image::COMMAND.into(),
                json!({"document": document}),
            ));
            ui.close();
        }
    }

    widgets::menu_separator(ui);
    let mut measure = widgets::menu_item(tr!("view3d-measure"));
    if let Some(k) = key(ui, shell, "view.3d.measure", json!({})) {
        measure = measure.shortcut(k);
    }
    if ui.add(measure).clicked() {
        out.push(("view.3d.measure".into(), json!({"document": document})));
        ui.close();
    }
    let mut clearance = widgets::menu_item(tr!("view3d-measure-clearance"));
    if let Some(k) = key(ui, shell, "view.3d.measure_clearance", json!({})) {
        clearance = clearance.shortcut(k);
    }
    if ui.add(clearance).clicked() {
        out.push((
            "view.3d.measure_clearance".into(),
            json!({"document": document}),
        ));
        ui.close();
    }

    widgets::menu_separator(ui);
    let mut back = widgets::menu_item(tr!("view3d-back-to-2d"));
    if let Some(k) = crate::keymap::shortcut_of(shell, "view.2d") {
        back = back.shortcut(k);
    }
    if ui.add(back).clicked() {
        out.push(("view.2d".into(), json!({"document": document})));
        ui.close();
    }
}

/// The Show set's rows: a switch and an opacity slider for each kind that fades, a
/// switch each for the solder mask, Height Areas and Missing Models.
fn show_rows(ui: &mut Ui, set: &Show, document: Uuid, out: &mut Vec<Invocation>) {
    widgets::form(ui.scope_id().with("view3d-show")).show(ui, |ui| {
        for kind in ShowKind::ALL {
            let row = set.row(kind);
            let name = kind_name(kind);
            let mut on = row.on;
            ui.add(widgets::switch(&mut on, name.as_str()));
            if on != row.on {
                out.push((
                    "view.3d.show".into(),
                    json!({"document": document, "kind": kind.name(), "on": on}),
                ));
            }
            if kind.fades() {
                let mut opacity = f64::from(row.opacity);
                let label = tr!("view3d-opacity", kind = name.as_str());
                let slider = ui.add(
                    widgets::slider(&mut opacity, 0.0..=1.0)
                        .step(0.05)
                        .width(SLIDER_WIDTH)
                        .formatter(|v| format!("{:.0} %", v * 100.0))
                        .forced(if row.on {
                            widgets::State::Live
                        } else {
                            widgets::State::Disabled
                        }),
                );
                slider.widget_info(|| WidgetInfo::slider(row.on, opacity, label.as_str()));
                // `view.3d.show` takes the opacity in whole percent.
                let percent = opacity_percent(opacity as f32);
                if slider.changed() && percent != opacity_percent(row.opacity) {
                    out.push((
                        "view.3d.show".into(),
                        json!({"document": document, "kind": kind.name(),
                                   "opacity": percent}),
                    ));
                }
            }
            ui.end_row();
        }
    });
}
