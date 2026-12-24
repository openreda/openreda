//! One frame of a board canvas in 3D: the tilt in or out, the mouse, the paint, the
//! 2D | 3D switch, the 3D view chip and the orientation gizmo.
//!
//! | To | Do |
//! |---|---|
//! | Zoom | the wheel mapping, about the point under the pointer |
//! | Pan | drag with the right or middle button, or Shift and the left |
//! | Turn | drag with the left button, or drag the gizmo |
//! | Select | click: the object under the pointer, or nothing to clear |
//! | Measure | while measuring ([`super::measure`]), a click takes a snapped point |
//! | Measure Clearance | while measuring it ([`super::clearance`]), a click takes a Body or the board |
//! | Pick | while placing a Model Body by picking ([`super::pick`]), a click takes what the pointer snaps to |
//!
//! While the GPU can't draw the board as it is ([`super::gpu_notice`]), a click and the
//! measuring pointer do nothing.
//!
//! Nothing here runs a Tool: a left drag only turns the view, and a click only selects,
//! measures, or ends a pick in its one edit Command.

use std::collections::BTreeSet;
use std::sync::Arc;

use egui::{Modifiers, PointerButton, Role, Sense, Ui, Vec2, WidgetInfo};
use reda_3d::Bounds3;
use reda_engine::model::Uuid;
use reda_engine::model::geom::{Nm, Point};
use reda_engine::preferences::View3dBackground;
use reda_engine::render::{Rgba, Theme};
use serde_json::{Value, json};

use super::gpu_notice::Pressed;
use super::{Ask, View3d, ViewMode};
use crate::canvas::interact::{Combine, click_selection};
use crate::canvas::{BoardFrame, BoardView, Camera, canvas_id, paint_board, pixel_size};
use crate::selection::picking;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;

/// Whether a board canvas shows 3D this frame: it is in 3D or still tilting back.
pub(crate) fn shows(shell: &Shell, document: Uuid) -> bool {
    shell
        .document_tab(document)
        .is_some_and(|t| t.mode == ViewMode::ThreeD || t.view3d.is_some())
}

/// Whether the canvas's tilt animates: the canvas animation Preference, unless the
/// chrome's motion is reduced (`general.animate`, or the OS setting it follows).
pub(crate) fn animates(ui: &Ui, shell: &Shell) -> bool {
    shell.preferences().editing.canvas_animation && ui.tokens().motion.animate
}

/// Shows board `document`'s canvas in 3D, filling the space left in `ui`. Returns the
/// Commands its switch, chip, gizmo and clicks run.
pub(crate) fn show(
    ui: &mut Ui,
    shell: &mut Shell,
    document: Uuid,
    theme: Theme,
) -> Vec<(String, Value)> {
    let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let now = ui.input(|i| i.time);
    let animate = animates(ui, shell);
    let arrive_in = super::arrival_projection(shell.preferences());
    let turn_speed = shell.preferences().pcb.view3d.turn_speed as f32;
    let backdrop = shell.preferences().pcb.view3d.background;
    // A Footprint sits on the blank board of its editor, of the default thickness.
    let thickness = (shell.engine().project())
        .and_then(|p| p.pcb_document(document))
        .map_or(reda_engine::model::DEFAULT_BOARD_THICKNESS, |pcb| {
            pcb.stackup().thickness
        });
    let thickness = thickness.0 as f64 / 1e6;
    let wheel = shell.preferences().canvas.wheel.clone();
    let units = shell.board_view().units;
    // A pick places a Model Body of the Footprint shown; Point to point's targets are on
    // the Footprint.
    let footprint = match shell.engine().element(document) {
        Some(reda_engine::model::LibraryElement::Footprint(f)) => Some(f),
        _ => None,
    };
    let targets = footprint.map_or_else(Vec::new, |f| super::pick::targets(f, thickness));
    let picked_body = (shell.document_tab(document))
        .and_then(|t| t.view3d.as_ref())
        .and_then(|v| v.pick)
        .map(|p| p.body);
    let pick_gone = picked_body
        .is_some_and(|body| !super::pick::still_placeable(shell.engine(), document, body));
    if pick_gone {
        shell.end_pick_3d(document);
    }
    let scene = shell.scene_3d(document);
    let limits = shell.preferences().pcb.view3d.memory_limits();
    let quality = shell.preferences().pcb.view3d.quality();
    let moving_quality = shell.preferences().pcb.view3d.moving_quality();
    let show_set = shell.show_3d(document);
    let bounds = scene.scene.as_ref().and_then(|s| s.bounds());
    let pending = scene.scene.as_ref().map_or(0, |s| s.pending);
    let Some(tab) = shell.document_tab_mut(document) else {
        return Vec::new();
    };
    let title = tab.title.clone();
    response.widget_info(|| {
        WidgetInfo::labeled(
            Role::Canvas,
            true,
            tr!("canvas-name-pcb-3d", document = title.as_str()),
        )
    });
    let mirrored = tab.mirrored();
    match (tab.mode, &mut tab.view3d) {
        (ViewMode::ThreeD, None) => {
            let camera = *tab.camera.get_or_insert_with(|| {
                let (lo, hi) = tab.scene.scene.bounds().unwrap_or((
                    Point::new(Nm(0), Nm(0)),
                    Point::new(Nm::from_mm(100), Nm::from_mm(100)),
                ));
                Camera::fit(lo, hi, rect.size())
            });
            tab.view3d = Some(View3d::enter(
                &camera, mirrored, thickness, arrive_in, animate, now,
            ));
            tab.history_3d.clear();
        }
        (ViewMode::ThreeD, Some(view)) if view.leaving() => {
            view.reenter(arrive_in, animate, now);
        }
        (ViewMode::TwoD, Some(view)) if !view.leaving() => {
            if let Some(camera) = view.leave(mirrored, animate, now) {
                tab.camera = Some(camera);
            }
        }
        _ => {}
    }
    let asks = std::mem::take(&mut tab.asks_3d);
    // What a click or the pointer finds is the Scene's, so it waits for the picture of it.
    let status = tab.status_3d.clone();
    let gpu_view = status.view();
    let current = gpu_view == BoardView::Ready;
    let selected: Arc<BTreeSet<Uuid>> = Arc::new(tab.selection.objects.iter().copied().collect());
    let Some(view) = tab.view3d.as_mut() else {
        return Vec::new();
    };
    if !view.leaving() {
        for ask in asks {
            carry_out(
                view,
                &mut tab.history_3d,
                ask,
                rect.size(),
                bounds,
                animate,
                now,
            );
        }
    }
    if let Some(camera) = view.step(now) {
        tab.camera = Some(camera);
    }
    // The view's projection outlasts its 3D view, for `.reda/view.json`.
    tab.projection = view.aimed().projection;
    let mut click = None;
    let mut hover = None;
    let mut clearance_hover = None;
    let mut pick_hover = None;
    let mut pointer = None;
    let mut picked = None;
    if view.tilt.is_some() {
        ui.ctx().request_repaint();
    } else if tab.mode == ViewMode::ThreeD {
        let gesture = super::gesture::read(ui, &response, &wheel, &mut tab.wheel);
        let modifiers = ui.input(|i| i.modifiers);
        // A drag (turn or pan) or a wheel zoom or pan starts: Alt+← comes back to the
        // view before it.
        if gesture.active && !tab.navigating {
            super::remember(&mut tab.history_3d, view.orbit);
        }
        tab.navigating = gesture.active;
        if gesture.turn != Vec2::ZERO {
            view.orbit.turn_by(gesture.turn * turn_speed);
        }
        view.orbit.apply(rect, &gesture.input);
        if current
            && response.clicked_by(PointerButton::Primary)
            && let Some(at) = response.interact_pointer_pos()
        {
            click = Some((at, modifiers));
        }
        if current && let Some(measure) = view.measure.as_mut() {
            // While measuring, the pointer snaps and a click takes the point.
            let pointer = click.map(|(at, _)| at).or(response.hover_pos());
            hover = (pointer.zip(scene.scene.as_deref())).and_then(|(pointer, scene)| {
                let ray = view.orbit.ray(rect, pointer);
                let snap = scene.snap(&ray, &show_set)?;
                Some(super::measure::Hover {
                    pointer,
                    point: snap.point,
                    estimate: snap.estimate,
                    height: scene.height_above_board(snap.point),
                    missing: super::missing::hidden_under(scene, &snap, &ray, &show_set),
                })
            });
            if click.take().is_some()
                && let Some(h) = hover
            {
                measure.click(h.point, h.estimate);
            }
        }
        if current && let Some(clearance) = view.clearance.as_mut() {
            // While measuring clearance, a click takes the object under the pointer.
            let pointer = click.map(|(at, _)| at).or(response.hover_pos());
            let scene = scene.scene.as_deref();
            clearance_hover = (pointer.zip(scene)).and_then(|(pointer, scene)| {
                let ray = view.orbit.ray(rect, pointer);
                let target = scene.target_at(&ray, &show_set)?;
                Some((pointer, super::clearance::Hover::of(target)))
            });
            if click.take().is_some()
                && let (Some((_, hover)), Some(scene)) = (clearance_hover, scene)
            {
                match hover {
                    super::clearance::Hover::Solid(solid) => clearance.click(scene, solid),
                    super::clearance::Hover::Missing(instance) => clearance.miss(instance),
                }
            }
        }
        if current && let Some(pick) = view.pick.as_mut() {
            // While picking, the pointer snaps to what the pick takes, and a click takes it.
            pointer = click.map(|(at, _)| at).or(response.hover_pos());
            pick_hover = (pointer.zip(scene.scene.as_deref())).and_then(|(at, scene)| {
                super::pick::hover(scene, &show_set, &view.orbit, rect, at, pick, &targets)
            });
            if click.take().is_some() {
                picked = super::pick::click(document, pick, pick_hover.as_ref());
            }
        }
    }
    let orbit = view.orbit;
    let measure = view.measure;
    let clearance = view.clearance;
    let pick = view.pick;
    let done = tab.mode == ViewMode::TwoD && tab.view3d.is_some_and(|v| v.tilt.is_none());
    if done {
        // The tilt back has ended: 2D takes over from the next frame.
        tab.view3d = None;
        ui.ctx().request_repaint();
    }
    let px = pixel_size(rect, ui.ctx().pixels_per_point());
    let id = canvas_id(tab);
    let palette = tab.palette.palette(theme);
    let background = palette.background();
    let mode = tab.mode;
    let behind = match backdrop {
        View3dBackground::Theme => background,
        View3dBackground::Gradient => {
            paint_gradient(ui.painter(), rect, palette.gradient());
            Rgba([0, 0, 0, 0])
        }
    };
    // The gizmo is shown after the board, so what holds it is known from the last frame.
    let on_gizmo = id.with("gizmo-held");
    let held = response.dragged()
        || tab.view3d.is_some_and(|v| v.tilt.is_some())
        || ui.data(|d| d.get_temp(on_gizmo)).unwrap_or(false);
    let frame = BoardFrame {
        canvas: id,
        scene: scene.clone(),
        orbit,
        points: rect.size(),
        pixels: px,
        background: behind,
        show: show_set,
        selected,
        quality,
        moving_quality,
        held,
        limits,
        status: status.clone(),
    };
    paint_board(ui.painter(), rect, frame);
    let component = |instance| super::missing::component(shell.engine(), document, instance);
    if let Some(scene) = scene.scene.as_deref()
        && show_set.missing_models
    {
        super::missing::show(ui, id, rect, &orbit, scene, &component);
    }
    if let Some(measure) = &measure {
        super::measure::show(ui, id, rect, &orbit, measure, hover, &component, units);
    }
    if let Some(clearance) = &clearance {
        let name = |solid| super::clearance::name(shell.engine(), document, solid);
        let texts = super::clearance::Texts {
            first: clearance.first.map(name),
            hover: clearance_hover.map(|(at, hover)| {
                let what = match hover {
                    super::clearance::Hover::Solid(solid) => Ok(name(solid)),
                    super::clearance::Hover::Missing(instance) => Err(component(instance)),
                };
                (at, what)
            }),
            missed: clearance.missed.map(component),
            unknown: clearance.unknown.map(|why| match why {
                reda_3d::Unknown::Nothing(solid) => {
                    tr!("view3d-clearance-nothing", what = name(solid))
                }
                reda_3d::Unknown::Unproven(solid) => {
                    tr!("view3d-clearance-unproven", what = name(solid))
                }
            }),
            incomplete: (scene.scene.as_deref())
                .map_or_else(Vec::new, |scene| clearance.incomplete(scene))
                .into_iter()
                .map(component)
                .collect(),
        };
        super::clearance::show(ui, id, rect, &orbit, clearance, texts, units);
    }
    if let Some(pick) = &pick
        && picked.is_none()
    {
        let hovered = pick_hover.as_ref();
        super::pick::show(ui, id, rect, &orbit, pick, &targets, (pointer, hovered));
    }
    if mode == ViewMode::ThreeD {
        shell.note_on_screen_3d(
            document,
            super::save_image::OnScreen {
                orbit,
                points: [f64::from(rect.width()), f64::from(rect.height())],
                scene: scene.scene.clone(),
                background,
            },
        );
    }
    let mut out: Vec<(String, Value)> = super::switch::show(ui, id, rect, mode)
        .map(|command| (command.to_owned(), json!({ "document": document })))
        .into_iter()
        .collect();
    if let Some(command) = picked {
        // The pick ends in its one Command.
        shell.end_pick_3d(document);
        out.push(command);
    }
    if mode == ViewMode::ThreeD {
        let chip = super::menu::last_rect(ui, id);
        out.extend(super::menu::show(
            ui,
            shell,
            document,
            id,
            rect,
            orbit.projection,
        ));
        let gizmo = super::gizmo::show(ui, id, super::gizmo::rect(rect, chip), &orbit);
        ui.data_mut(|d| d.insert_temp(on_gizmo, gizmo.held));
        if let Some(face) = gizmo.look {
            out.push(super::menu::look(document, face));
        }
        if let Some(tab) = shell.document_tab_mut(document)
            && let Some(view) = tab.view3d.as_mut()
            && view.tilt.is_none()
        {
            if gizmo.started {
                super::remember(&mut tab.history_3d, view.orbit);
            }
            if gizmo.turn != Vec2::ZERO {
                view.orbit.turn_by(gizmo.turn * turn_speed);
                ui.ctx().request_repaint();
            }
        }
    }
    super::gpu_notice::show_status(ui, id, rect, pending, &status.fallbacks());
    match super::gpu_notice::show(ui, id, rect, &gpu_view) {
        Some(Pressed::Retry) => {
            status.retry();
            ui.ctx().request_repaint();
        }
        Some(Pressed::Preferences) => {
            let params = json!({ "dialog": "view3d_preferences" });
            out.push(("app.dialog.open".to_owned(), params));
        }
        None => {}
    }
    if let (Some((at, modifiers)), Some(scene)) = (click, scene.scene.as_deref()) {
        let ray = orbit.ray(rect, at);
        out.extend(
            match crate::element_editor::is_element(shell.engine(), document) {
                true => select_in_footprint(shell, document, scene, ray, modifiers),
                false => select(shell, document, scene, ray, modifiers),
            },
        );
    }
    out
}

/// Paints the gradient background (`pcb.view3d.background`) over `rect`, `top` at its top
/// edge to `bottom` at its bottom, behind the board's frame.
fn paint_gradient(painter: &egui::Painter, rect: egui::Rect, [top, bottom]: [Rgba; 2]) {
    // The canvas palette's colours, opaque, as the 2D canvas's are.
    let colour = |c: Rgba| {
        let [r, g, b, _] = c.0;
        crate::widgets::data_color(r, g, b)
    };
    let (top, bottom) = (colour(top), colour(bottom));
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(mesh);
}

/// Carries out a camera move a Command asked for, on a view `size` points large showing
/// a scene within `bounds`. A move keeps the camera it leaves in `history` for Alt+←.
fn carry_out(
    view: &mut View3d,
    history: &mut Vec<super::Orbit>,
    ask: Ask,
    size: Vec2,
    bounds: Option<Bounds3>,
    animate: bool,
    now: f64,
) {
    let mut to = view.aimed();
    match ask {
        Ask::Projection(projection) => {
            view.orbit.projection = projection;
            if let Some(tilt) = view.tilt.as_mut() {
                tilt.to.projection = projection;
            }
            return;
        }
        Ask::Look(face) => to.turn = super::Turn::of(face),
        Ask::TurnOver => to.turn = super::camera::turned_over(to.turn),
        Ask::Fit => match bounds {
            Some(bounds) => to.fit(size, bounds),
            None => return,
        },
        Ask::Frame(bounds) => to.fit(size, bounds),
        Ask::Previous => {
            if let Some(previous) = history.pop() {
                view.go_to(previous, animate, now);
            }
            return;
        }
        Ask::Measure => {
            view.measure = Some(Default::default());
            view.clearance = None;
            view.pick = None;
            return;
        }
        Ask::MeasureClearance => {
            view.clearance = Some(Default::default());
            view.measure = None;
            view.pick = None;
            return;
        }
        Ask::Pick(body, kind) => {
            view.pick = Some(super::pick::Pick::new(body, kind));
            view.measure = None;
            view.clearance = None;
            return;
        }
        Ask::End => {
            view.measure = None;
            view.clearance = None;
            view.pick = None;
            return;
        }
    }
    super::remember(history, view.aimed());
    view.go_to(to, animate, now);
}

/// The selection Command a click at `ray` runs, as a click in 2D: the object under the
/// pointer replaces the selection (Shift toggles it; a click on the only selected object
/// deselects it), and a click on nothing clears it when the Preference says so.
fn select(
    shell: &Shell,
    document: Uuid,
    scene: &reda_3d::Scene,
    ray: reda_3d::Ray,
    modifiers: Modifiers,
) -> Option<(String, Value)> {
    let how = Combine::of(modifiers);
    let hit = scene.pick(&ray, &shell.show_3d(document));
    let Some(object) = hit.and_then(|h| h.object) else {
        let clears = shell.preferences().editing.click_clears_selection;
        return (how == Combine::Replace && clears)
            .then(|| ("selection.set".to_owned(), json!({})));
    };
    let before = shell.selection().clone();
    let ids = click_selection(&before.canvas_ids(), &[object], how);
    let mut selection = picking::selected(shell, document, &ids);
    selection.key = picking::key_after(&before, &selection, how, true);
    Some(picking::set_command(&selection))
}

/// [`select`] in the Footprint editor's view, where a Body selects itself and a Pad,
/// graphic or text itself too, as in 2D. The board selects nothing.
fn select_in_footprint(
    shell: &Shell,
    footprint: Uuid,
    scene: &reda_3d::Scene,
    ray: reda_3d::Ray,
    modifiers: Modifiers,
) -> Option<(String, Value)> {
    let how = Combine::of(modifiers);
    let hit = scene.pick(&ray, &shell.show_3d(footprint));
    let parts = crate::element_editor::parts(shell.engine(), footprint);
    let Some(object) = (hit.and_then(|h| h.object)).filter(|o| parts.contains(o)) else {
        let clears = shell.preferences().editing.click_clears_selection;
        return (how == Combine::Replace && clears)
            .then(|| ("selection.set".to_owned(), json!({})));
    };
    let before = shell.selection().objects.clone();
    let ids = click_selection(&before, &[object], how);
    Some(("selection.set".to_owned(), json!({ "objects": ids })))
}
