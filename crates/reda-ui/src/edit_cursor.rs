//! The Edit Cursor: the snapped
//! point where a Tool acts, on the PCB, Footprint, Schematic and Symbol canvases. It
//! follows the mouse pointer, and the arrow keys step it.
//!
//! - `view.cursor.step {dx, dy}` (the arrows) moves it by whole grid steps and
//!   `view.cursor.click` (Enter where the Tool has not bound it, Shift+Enter everywhere)
//!   clicks at it. Both are view Commands on [`EditCursors`] in the engine's view state, so
//!   their results say where the Edit Cursor is.
//! - [`canvas`] carries them out on the canvas's next frame: while the keys hold the Edit
//!   Cursor the Tools get it in place of the pointer, a key click is a click there, the
//!   view follows it under Auto-pan and the system pointer is moved to it where the
//!   `canvas.arrows_move_pointer` Preference asks and the desktop lets REDA
//!   ([`moves_pointer`]). The mouse takes it back once it moves more than [`DETACH`]
//!   points.
//! - While the keys hold it, snapping ignores Hotspots, Guides and Alignment Guides
//!   ([`keyed`], read by [`crate::snap::rules_on`]): the keys are for an exact count of
//!   steps.

use std::collections::BTreeMap;

use egui::{Modifiers, Pos2, Ui};
use reda_engine::command::{Command, CommandError, Context, Kind, Meta, Registry};
use reda_engine::model::geom::{Millideg, Nm, Point};
use reda_engine::model::{CartesianGrid, LocalGridShape, PolarGrid, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::bars::DocumentType;
use crate::canvas::CanvasInputs;
use crate::canvas::auto_pan;
use crate::canvas::interact::Pointer;
use crate::grid::Grids;
use crate::shell::Shell;
use crate::tools::{ActiveTool, Tool};

/// How far (points) the mouse moves before the Edit Cursor follows it again.
pub const DETACH: f32 = 4.0;

/// One axis of the grid an arrow steps on: its lines run through `origin` every `pitch`
/// nm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridAxis {
    pub origin: i64,
    pub pitch: i64,
}

impl GridAxis {
    /// The line nearest `at`.
    pub fn nearest(self, at: i64) -> i64 {
        let pitch = self.pitch.max(1);
        let off = (at - self.origin).rem_euclid(pitch);
        if 2 * off >= pitch {
            at - off + pitch
        } else {
            at - off
        }
    }
}

/// `at` moved `steps` grid steps along `axis`. From a point off the grid the first step
/// lands on the next line in that direction, and the rest step from there.
pub fn step_axis(at: i64, axis: GridAxis, steps: i64) -> i64 {
    let pitch = axis.pitch.max(1);
    let off = (at - axis.origin).rem_euclid(pitch);
    match steps.signum() {
        0 => at,
        _ if off == 0 => at + steps * pitch,
        1 => at - off + steps * pitch,
        _ => at - off + (steps + 1) * pitch,
    }
}

/// The grid an arrow steps on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepGrid {
    /// Per axis (X ≠ Y and Cartesian Local Grids give each its own).
    Axes {
        x: GridAxis,
        y: GridAxis,
        /// A turned grid (a Local Grid's): `x` and `y` are along its own axes from this
        /// point, `x` along the axis at this angle (the one nearest the board's +x) and
        /// `y` a quarter turn on from it.
        turned: Option<(Point, Millideg)>,
    },
    /// A polar Local Grid's rings and spokes: `dx` steps out (or in) along the radius
    /// and `dy` counter-clockwise (or clockwise) round the angle.
    Polar(PolarGrid),
}

/// How near (nm) a point must be to a grid line, in the grid's own frame, to count as on
/// it: rounding to the nm leaves less.
const ON_LINE: f64 = 2.0;

impl StepGrid {
    /// The Cartesian Local Grid's own grid: the right arrow steps along whichever of its
    /// axes points most nearly along the board's +x, and up a quarter turn from that.
    pub fn local(grid: &CartesianGrid) -> StepGrid {
        let rotation = grid.rotation.normalized().0;
        // The quarter turns back to the axis nearest +x.
        let quarters = ((rotation + 45_000) / 90_000) % 4;
        let turn = Millideg(rotation - quarters * 90_000);
        let (along, across) = match quarters % 2 {
            0 => (grid.step_x.nm().0, grid.step_y.nm().0),
            _ => (grid.step_y.nm().0, grid.step_x.nm().0),
        };
        StepGrid::Axes {
            x: GridAxis {
                origin: 0,
                pitch: along,
            },
            y: GridAxis {
                origin: 0,
                pitch: across,
            },
            turned: Some((grid.origin, turn)),
        }
    }

    /// A grid of `step` (Step X across, Step Y down) through `origin`.
    pub fn of(step: crate::grid::Step, origin: Point) -> StepGrid {
        StepGrid::Axes {
            x: GridAxis {
                origin: origin.x.0,
                pitch: step.x.0,
            },
            y: GridAxis {
                origin: origin.y.0,
                pitch: step.y.0,
            },
            turned: None,
        }
    }

    /// The grid steps the arrows `dx` (right) and `dy` (up) as the canvas shows them
    /// make, `mirrored` on a board seen from below. Screen right is Document left there;
    /// on a polar grid Right still steps outward, and Up still turns counter-clockwise as
    /// seen, which is clockwise on the board.
    pub fn keys(self, dx: i64, dy: i64, mirrored: bool) -> (i64, i64) {
        match (self, mirrored) {
            (_, false) => (dx, dy),
            (StepGrid::Axes { .. }, true) => (-dx, dy),
            (StepGrid::Polar(_), true) => (dx, -dy),
        }
    }

    /// `at` moved `dx` and `dy` steps. An axis that does not move is put on its nearest
    /// line when `snapping` (the grid level is in force), as the Tool would snap it.
    pub fn step(self, at: Point, dx: i64, dy: i64, snapping: bool) -> Point {
        let (x, y, turned) = match self {
            StepGrid::Axes { x, y, turned } => (x, y, turned),
            StepGrid::Polar(grid) => return polar_step(&grid, at, dx, dy, snapping),
        };
        let axis = |at: i64, axis: GridAxis, steps: i64| match steps {
            0 if snapping => axis.nearest(at),
            steps => step_axis(at, axis, steps),
        };
        let Some((origin, turn)) = turned else {
            return Point::new(Nm(axis(at.x.0, x, dx)), Nm(axis(at.y.0, y, dy)));
        };
        // In the grid's own frame, a point within rounding of a line is on it.
        let (sin, cos) = (turn.0 as f64 / 1000.0).to_radians().sin_cos();
        let d = ((at.x.0 - origin.x.0) as f64, (at.y.0 - origin.y.0) as f64);
        let on = |v: f64, axis: GridAxis| {
            let line = axis.nearest(v.round() as i64);
            if (v - line as f64).abs() <= ON_LINE {
                line
            } else {
                v.round() as i64
            }
        };
        let s = on(d.0 * cos + d.1 * sin, x);
        let t = on(-d.0 * sin + d.1 * cos, y);
        let (s, t) = (axis(s, x, dx) as f64, axis(t, y, dy) as f64);
        Point::new(
            Nm(origin.x.0 + (s * cos - t * sin).round() as i64),
            Nm(origin.y.0 + (s * sin + t * cos).round() as i64),
        )
    }
}

/// The line `steps` on from a point at `index` (in line spacings; whole on a line): from
/// off the lines the first step lands on the next one that way.
fn step_index(index: f64, steps: i64) -> i64 {
    let below = index.floor() as i64;
    match steps.signum() {
        0 => index.round() as i64,
        _ if index == below as f64 => below + steps,
        1 => below + steps,
        _ => below + 1 + steps,
    }
}

/// `at` moved `dr` rings out and `da` spokes counter-clockwise on a polar grid. From off a
/// ring or spoke the first step lands on the next one; round a whole circle the spokes
/// wrap. A ring inside the centre is the centre. An axis that does not move is put where
/// the grid's nearest point has it when `snapping`.
fn polar_step(grid: &PolarGrid, at: Point, dr: i64, da: i64, snapping: bool) -> Point {
    let (r, a) = grid.polar((at.x.0 as f64, at.y.0 as f64));
    let radial = grid.radial_step.nm().0.max(1) as f64;
    let angular = grid.angle_step.0.max(1) as f64;
    // The ring index, whole when on a ring.
    let mut ring = (r - grid.min_radius.0 as f64) / radial;
    if (ring - ring.round()).abs() * radial <= ON_LINE {
        ring = ring.round();
    }
    // The spoke index, whole when on a spoke (by the distance along the arc).
    let spoke = grid.nearest_spoke(a);
    let off = (a - grid.spoke(spoke) + 180_000.0).rem_euclid(360_000.0) - 180_000.0;
    let mut index = a / angular;
    if r * (off / 1000.0).to_radians().abs() <= ON_LINE || r <= ON_LINE {
        index = spoke as f64;
    }
    // Snapped where the pointer would snap: the nearest grid point's ring and spoke.
    let nearest = grid.polar(f(grid.nearest(f(at))));
    let radius = match dr {
        0 if snapping => {
            grid.ring(((nearest.0 - grid.min_radius.0 as f64) / radial).round() as i64)
        }
        0 => r,
        dr => grid.ring(step_index(ring, dr)).max(0.0),
    };
    let angle = match da {
        0 if snapping => grid.spoke(grid.nearest_spoke(nearest.1)),
        0 => a,
        da => {
            let j = step_index(index, da);
            let j = match grid.full() {
                true => j.rem_euclid(grid.spokes()),
                false => j,
            };
            grid.spoke(j)
        }
    };
    grid.point(radius, angle)
}

fn f(p: Point) -> (f64, f64) {
    (p.x.0 as f64, p.y.0 as f64)
}

/// One canvas's Edit Cursor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditCursor {
    /// The pointer's last Document point (nm) over the canvas.
    pub pointer: Option<(f64, f64)>,
    /// The canvas's centre last frame: where the keys start before the pointer has been
    /// over it.
    pub centre: Option<(f64, f64)>,
    /// The part of the Document in view last frame, as its lower and upper corners (nm):
    /// only Hotspots inside it make Alignment Guides.
    pub view: Option<(Point, Point)>,
    /// Where the keys put the Edit Cursor, while it leaves the pointer behind.
    pub keyed: Option<Point>,
    /// Key clicks waiting for the canvas's next frame.
    clicks: u32,
    /// Counts the steps, so the canvas sees a new one.
    steps: u64,
    /// The last step the canvas carried out.
    seen: u64,
    /// Where the mouse pointer was (or was moved to) on screen when the keys took the
    /// Edit Cursor: moving it more than [`DETACH`] from here gives the Edit Cursor back.
    anchor: Option<Pos2>,
    /// Where the pointer was before REDA moved it, until it is seen where it was moved
    /// to: the desktop moves it a frame or more later, so staying here is no mouse move.
    warp_from: Option<Pos2>,
    /// Where the system pointer was last moved to, on screen.
    pub warped: Option<Pos2>,
}

impl EditCursor {
    /// Where the Edit Cursor is on the canvas: where the keys put it, else the pointer's
    /// last point over it.
    pub fn shown(&self) -> Option<(f64, f64)> {
        self.keyed
            .map(|p| (p.x.0 as f64, p.y.0 as f64))
            .or(self.pointer)
    }

    /// Where the Edit Cursor is: where the keys put it, else the pointer, else the
    /// canvas's centre.
    pub fn at(&self) -> Option<(f64, f64)> {
        self.keyed
            .map(|p| (p.x.0 as f64, p.y.0 as f64))
            .or(self.pointer)
            .or(self.centre)
    }
}

/// Every canvas's Edit Cursor, in the engine's view state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditCursors(pub BTreeMap<Uuid, EditCursor>);

/// The Edit Cursor of `document`'s canvas, if it has one yet.
pub fn of(shell: &Shell, document: Uuid) -> Option<&EditCursor> {
    shell.engine().view().get::<EditCursors>()?.0.get(&document)
}

/// Whether the keys hold `document`'s Edit Cursor, so snapping leaves out Hotspots,
/// Guides and Alignment Guides.
pub fn keyed(shell: &Shell, document: Uuid) -> bool {
    of(shell, document).is_some_and(|c| c.keyed.is_some())
}

/// Adds the Commands to `registry`.
pub fn register_all(registry: &mut Registry) {
    registry.add(Step);
    registry.add(Click);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepParams {
    /// The Document, or open Library element, whose Edit Cursor to move; the active one
    /// when left out.
    #[serde(default)]
    document: Option<Uuid>,
    /// Grid steps to the right as the canvas shows it; negative goes left. On a board
    /// seen from below, right is towards smaller X.
    #[schemars(range(min = -1000, max = 1000))]
    dx: i64,
    /// Grid steps up; negative goes down.
    #[schemars(range(min = -1000, max = 1000))]
    dy: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClickParams {
    /// The Document, or open Library element, to click on; the active one when left out.
    #[serde(default)]
    document: Option<Uuid>,
}

/// Where the Edit Cursor is.
#[derive(Serialize, JsonSchema)]
pub struct CursorAt {
    document: Uuid,
    /// The Document point (nm) it is at.
    at: Point,
}

/// `view.cursor.step` (the arrow keys).
struct Step;

impl Command for Step {
    const META: Meta = Meta {
        id: "view.cursor.step",
        title: "Step Edit Cursor",
        description: "Moves the Edit Cursor of a canvas, the active one by default, by whole \
                      grid steps: `dx` to the right as the canvas shows it and `dy` up. From \
                      a point off the grid the first step lands on the next grid line. \
                      Inside a board's Local Grid it steps on that grid, along whichever \
                      of its axes is nearest right and up; inside a polar one `dx` steps \
                      out along the radius and `dy` counter-clockwise round the angle as \
                      the canvas shows it. Hotspots and Guides are left out, and the \
                      Tool's object in flight moves with it.",
        category: "view",
        icon: "move",
        kind: Kind::View,
    };
    type Params = StepParams;
    type Output = CursorAt;

    fn run(&self, cx: &mut Context<'_>, p: StepParams) -> Result<CursorAt, CommandError> {
        let document = crate::navigation::canvas_of(cx, p.document)?;
        let cursor = cx.view::<EditCursors>()?.0.entry(document).or_default();
        let (keyed, pointer) = (cursor.keyed, cursor.at());
        let pointer = pointer.map(|(x, y)| Point::new(Nm(x.round() as i64), Nm(y.round() as i64)));
        // Before the canvas is shown the keys start at the grid's origin.
        let origin = crate::grid::origin(cx.project().ok(), document);
        // The grid of where the Edit Cursor is: inside a Local Grid, its own.
        let from = keyed.or(pointer).unwrap_or(origin);
        let (grid, snapping, mirrored) = step_grid(cx, document, Some(from), false)?;
        let start = match keyed {
            Some(keyed) => keyed,
            // The Edit Cursor follows the pointer on the grid level.
            None if snapping => grid.step(from, 0, 0, true),
            None => from,
        };
        let (dx, dy) = grid.keys(p.dx, p.dy, mirrored);
        let at = grid.step(start, dx, dy, snapping);
        let cursor = cx.view::<EditCursors>()?.0.entry(document).or_default();
        cursor.keyed = Some(at);
        cursor.steps += 1;
        Ok(CursorAt { document, at })
    }
}

/// `view.cursor.click` (Enter, Shift+Enter).
struct Click;

impl Command for Click {
    const META: Meta = Meta {
        id: "view.cursor.click",
        title: "Click at Edit Cursor",
        description: "Acts as a left click at the Edit Cursor of a canvas, the active one by \
                      default: the Tool in use places, picks or adds a corner there.",
        category: "view",
        icon: "select",
        kind: Kind::View,
    };
    type Params = ClickParams;
    type Output = CursorAt;

    fn run(&self, cx: &mut Context<'_>, p: ClickParams) -> Result<CursorAt, CommandError> {
        let document = crate::navigation::canvas_of(cx, p.document)?;
        step_grid(cx, document, None, false)?;
        let cursors = cx.view::<EditCursors>()?;
        let cursor = cursors.0.entry(document).or_default();
        let Some((x, y)) = cursor.at() else {
            return Err(CommandError::unavailable(
                "the canvas has not been shown yet",
            ));
        };
        cursor.clicks += 1;
        let at = Point::new(Nm(x.round() as i64), Nm(y.round() as i64));
        Ok(CursorAt { document, at })
    }
}

/// The grid `document`'s arrows step on from `at`, whether its grid level is in force, and
/// whether it is a board seen from below (screen right is Document left). From inside a
/// board's Local Grid that applies (to a Component when `component`), they step on its
/// grid.
pub(crate) fn step_grid(
    cx: &mut Context<'_>,
    document: Uuid,
    at: Option<Point>,
    component: bool,
) -> Result<(StepGrid, bool, bool), CommandError> {
    let project = cx.project()?;
    let ty = crate::grid::document_type(project, document)
        .ok_or_else(|| CommandError::not_found(format!("no canvas {document} with a grid")))?;
    let origin = crate::grid::origin(Some(project), document);
    let grids = cx.view::<Grids>()?.clone();
    let pitch = grids.of(cx.project().ok(), document);
    let pin = ty == DocumentType::Symbol && cx.view::<ActiveTool>().is_ok_and(|t| t.0 == Tool::Pin);
    let pitch = if pin {
        crate::grid::Step::square(crate::symbol_editor::PIN_GRID)
    } else {
        pitch
    };
    let options = (cx.view::<crate::working_state::WorkingState>())
        .map(|w| w.snap(document, ty))
        .ok();
    let gridless = options.as_ref().is_some_and(|o| o.gridless);
    let local = options.as_ref().is_some_and(|o| o.local_grids && !gridless);
    let mirrored = ty == DocumentType::Pcb
        && cx
            .view::<crate::pcb::BoardView>()
            .is_ok_and(|v| v.layers.from_bottom);
    let inside = (cx.project().ok())
        .and_then(|p| p.pcb_document(document))
        .zip(at.filter(|_| local))
        .and_then(|(pcb, at)| {
            let at = (at.x.0 as f64, at.y.0 as f64);
            pcb.local_grids()
                .find(|g| g.enabled && g.applies_to.applies(component) && g.contains(at))
                .map(|g| match &g.shape {
                    LocalGridShape::Cartesian(c) => StepGrid::local(c),
                    LocalGridShape::Polar(p) => StepGrid::Polar(*p),
                })
        });
    let grid = inside.unwrap_or_else(|| StepGrid::of(pitch, origin));
    Ok((grid, !gridless, mirrored))
}

/// Whether the desktop lets REDA move the system pointer, as kept on `ctx` by
/// [`remember_moves_pointer`]; yes until something says otherwise.
pub fn moves_pointer(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(moves_pointer_id()))
        .unwrap_or(true)
}

/// Keeps on `ctx` whether the desktop lets REDA move the system pointer.
pub fn remember_moves_pointer(ctx: &egui::Context, allowed: bool) {
    ctx.data_mut(|d| d.insert_temp(moves_pointer_id(), allowed));
}

fn moves_pointer_id() -> egui::Id {
    egui::Id::NULL.with("reda-edit-cursor-moves-pointer")
}

/// Whether this desktop lets an application move the system pointer: Wayland does not
/// (winit refuses there); Windows, macOS and X11 do.
pub fn desktop_moves_pointer() -> bool {
    #[cfg(all(
        unix,
        not(any(target_os = "macos", target_os = "ios", target_os = "android"))
    ))]
    {
        use crate::title_bar::wayland;
        if let wayland::Session::Wayland(_) = wayland::session(wayland::env) {
            return false;
        }
    }
    true
}

/// The Document box `input`'s canvas shows, lower and upper corners.
fn view_box(input: &CanvasInputs) -> (Point, Point) {
    let (a, b) = (
        input.document_point(input.rect.min),
        input.document_point(input.rect.max),
    );
    let nm = |v: f64| Nm(v.round() as i64);
    (
        Point::new(nm(a.0.min(b.0)), nm(a.1.min(b.1))),
        Point::new(nm(a.0.max(b.0)), nm(a.1.max(b.1))),
    )
}

/// Carries out `document`'s Edit Cursor on its canvas this frame, before the editor gets
/// `input`'s events: records the pointer, gives the Edit Cursor back to a mouse that
/// moved, follows a new step with the view and the system pointer, puts the Edit Cursor
/// in the pointer's place while the keys hold it, and adds the key clicks.
pub fn canvas(ui: &Ui, shell: &mut Shell, document: Uuid, input: &mut CanvasInputs) {
    let prefs = shell.preferences();
    let warp = prefs.canvas.arrows_move_pointer && moves_pointer(ui.ctx());
    let auto_pan = prefs.editing.auto_pan.clone();
    let latest = ui.input(|i| i.pointer.latest_pos());
    let Some(cursors) = shell.engine.view_mut().get_mut::<EditCursors>() else {
        return;
    };
    let cursor = cursors.0.entry(document).or_default();
    cursor.centre = Some(input.camera.center);
    cursor.view = Some(view_box(input));
    if let Some(at) = input.events.last().map(|e| match *e {
        Pointer::Hover(at) | Pointer::Drag(at) | Pointer::DragEnd(at) => at,
        Pointer::Click { at, .. } | Pointer::DragStart { at, .. } => at,
    }) {
        cursor.pointer = Some(at);
    }
    // The mouse takes the Edit Cursor back once it moves a few points.
    if cursor.keyed.is_some() && cursor.seen == cursor.steps {
        let near = |a: Option<Pos2>, p: Pos2| a.is_some_and(|a| (p - a).length() <= DETACH);
        match (cursor.anchor, latest) {
            (Some(_), Some(p)) if near(cursor.anchor, p) => cursor.warp_from = None,
            // Still where it was before it was moved: the desktop has not moved it yet.
            (Some(_), Some(p)) if near(cursor.warp_from, p) => {}
            (Some(_), Some(_)) => {
                cursor.keyed = None;
                cursor.anchor = None;
                cursor.warp_from = None;
            }
            (None, Some(p)) => cursor.anchor = Some(p),
            _ => {}
        }
    }
    let mut camera = None;
    if let Some(keyed) = cursor.keyed
        && cursor.seen != cursor.steps
    {
        cursor.seen = cursor.steps;
        let at = (keyed.x.0 as f64, keyed.y.0 as f64);
        // Leaving the view: it follows under the Auto-pan Preference.
        let shown = input.camera.screen_point(input.rect, at);
        let mut moved = input.camera;
        match auto_pan::follow(&auto_pan, input.rect, shown) {
            auto_pan::Pan::By(v) => moved.pan(-v),
            auto_pan::Pan::Center(_) => moved.center = at,
            auto_pan::Pan::Still => {}
        }
        if moved != input.camera {
            input.camera = moved;
            camera = Some(moved);
        }
        let screen = input.screen_point(at);
        if warp && input.rect.contains(screen) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CursorPosition(screen));
            if cursor.warp_from.is_none() {
                cursor.warp_from = latest;
            }
            cursor.anchor = Some(screen);
            cursor.warped = Some(screen);
        } else if cursor.anchor.is_none() {
            cursor.anchor = latest;
        }
    }
    if let Some(keyed) = cursor.keyed {
        let at = (keyed.x.0 as f64, keyed.y.0 as f64);
        let mut hovered = false;
        for event in &mut input.events {
            match event {
                Pointer::Hover(p) => {
                    *p = at;
                    hovered = true;
                }
                Pointer::Click { at: p, .. } => *p = at,
                _ => {}
            }
        }
        if !hovered {
            input.events.insert(0, Pointer::Hover(at));
        }
    }
    let clicks = std::mem::take(&mut cursor.clicks);
    if let Some(at) = cursor.at() {
        for _ in 0..clicks {
            input.events.push(Pointer::Click {
                at,
                modifiers: Modifiers::NONE,
            });
        }
    }
    if clicks > 0 {
        ui.ctx().request_repaint();
    }
    if let Some(camera) = camera
        && let Some(tab) = shell.document_tab_mut(document)
    {
        tab.camera = Some(camera);
    }
}
