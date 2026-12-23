//! The PCB tab's 3D view: the same canvas shows the board in
//! 2D or in 3D, switched by `view.3d` and `view.2d` (the 2D | 3D switch at the canvas's
//! top left, and `3` and `2`). The Footprint editor's canvas has the same 3D view, of the
//! Footprint on a piece of board ([`footprint`]).
//!
//! - [`camera`]: the turntable camera, [`Orbit`].
//! - Entering tilts the 2D picture: the view starts straight down at exactly what 2D
//!   showed and tilts to [`THREE_QUARTER`]; leaving tilts back to straight down and hands
//!   2D the centre and zoom ([`View3d::enter`], [`View3d::leave`], [`View3d::step`]). With
//!   the canvas animation Preference off, or reduced motion, the mode changes at once.
//! - The board's 3D Scene is built by `reda-3d` on a [`Worker`](reda_3d::Worker) of each
//!   Document, from a [`scene_job`] the Shell hands it after each edit; the canvas keeps
//!   drawing the last Scene until the next arrives. The embedded Models its Model Bodies
//!   place are meshed there too, once each per session ([`models`]).
//! - [`gpu`] feeds the Scene to `reda-render`'s 3D pass; [`canvas`] is the frame: input,
//!   the tilt, the paint and a click that selects.
//! - [`menu`] is the 3D view chip at the top right and its menu (the Show set, the
//!   projection, Fit and the face views, Save image…, Measure, Back to 2D); [`gizmo`]
//!   the orientation gizmo under it. [`save_image`] is Save image…'s Command and
//!   dialog.
//! - [`measure`] is Measure: two snapped points and the span between them, with the
//!   height above board by the pointer. [`clearance`] is Measure Clearance: two objects
//!   and the shortest span between them.
//! - [`pick`] places a Model Body by picking its geometry, in the Footprint editor's
//!   3D view only: FaceView on board and Point to point.
//! - Each board's Show set, which every view of it shares, is in the engine's view state
//!   ([`View3dState`]) so `view.3d.show` reaches it from any front end.

pub mod camera;
pub(crate) mod canvas;
pub mod clearance;
mod commands;
pub mod footprint;
pub(crate) mod gizmo;
pub mod gpu;
pub mod measure;
pub(crate) mod menu;
pub mod models;
pub mod pick;
pub mod save_image;
pub(crate) mod switch;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use reda_3d::Bounds3;
use reda_engine::command::Fonts;
use reda_engine::model::{Project, Uuid};

pub use camera::{FaceView, Orbit, Projection, THREE_QUARTER, Turn};
pub use commands::register_all;
pub use menu::face_title;

use crate::canvas::Camera;

/// How many earlier cameras a canvas in 3D keeps for Alt+←, as in 2D.
const VIEW_HISTORY: usize = 50;

/// Keeps `orbit` so Alt+← (`view.previous`) can come back to it, before the view moves.
pub(crate) fn remember(history: &mut Vec<Orbit>, orbit: Orbit) {
    if history.last() != Some(&orbit) {
        history.push(orbit);
        if history.len() > VIEW_HISTORY {
            history.remove(0);
        }
    }
}

/// The box (min, max, board mm) around what `scene` draws of `objects`, grown in X and Y
/// to at least `min` mm across about its middle, as 2D frames them; `None` when it draws
/// none of them.
pub fn frame(scene: &reda_3d::Scene, objects: &[Uuid], min: f64) -> Option<Bounds3> {
    let mut b = (scene.meshes.iter())
        .filter(|m| m.object.is_some_and(|o| objects.contains(&o)))
        .filter_map(|m| m.bounds())
        .reduce(|a, b| a.union(b))?;
    for i in 0..2 {
        let short = (min - (b.max[i] - b.min[i])).max(0.0);
        b.min[i] -= short / 2.0;
        b.max[i] += short / 2.0;
    }
    Some(b)
}

/// The Show set `show` as `document.render` and `.reda/view.json` write it: each kind
/// left out at its default; `None` when all are.
pub fn saved_show(show: &reda_3d::Show) -> Option<reda_engine::render::RenderShow> {
    use reda_3d::ShowKind;
    use reda_engine::render::{RenderShow, ShowRow};
    let default = reda_3d::Show::default();
    let row = |kind: ShowKind| {
        let (row, was) = (show.row(kind), default.row(kind));
        (row != was).then(|| ShowRow {
            on: (row.on != was.on).then_some(row.on),
            opacity: (row.opacity != was.opacity)
                .then(|| reda_engine::model::opacity_percent(row.opacity)),
        })
    };
    let switch = |kind: ShowKind| {
        let (on, was) = (show.row(kind).on, default.row(kind).on);
        (on != was).then_some(on)
    };
    let saved = RenderShow {
        bodies: row(ShowKind::Bodies),
        silkscreen: row(ShowKind::Silkscreen),
        copper: row(ShowKind::Copper),
        board: row(ShowKind::Board),
        solder_mask: switch(ShowKind::SolderMask),
        height_areas: switch(ShowKind::HeightAreas),
    };
    (saved != RenderShow::default()).then_some(saved)
}

/// How long the tilt in or out takes, in seconds.
pub const TILT_SECONDS: f64 = 0.35;

/// The mode a canvas shows its board in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
    #[default]
    TwoD,
    ThreeD,
}

impl ViewMode {
    /// The Command that switches a canvas to this mode.
    pub fn command(self) -> &'static str {
        match self {
            ViewMode::TwoD => "view.2d",
            ViewMode::ThreeD => "view.3d",
        }
    }
}

/// A canvas's 3D view while it shows: its camera, the tilt in flight, and the Measure,
/// Measure Clearance or pick under way (one at a time).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View3d {
    pub orbit: Orbit,
    pub tilt: Option<Tilt>,
    pub measure: Option<measure::Measure>,
    pub clearance: Option<clearance::Clearance>,
    pub pick: Option<pick::Pick>,
}

/// What the 3D view keeps in the engine's view state: each board's Show set, shared by
/// every view of it, the boards whose canvas is in 3D, which the camera Commands need,
/// those of them measuring (Measure or Measure Clearance) and the Footprints picking,
/// which Esc ends, and what each of those canvases last drew, which Save image… draws
/// again.
#[derive(Clone, Debug, Default)]
pub struct View3dState {
    pub show: BTreeMap<Uuid, reda_3d::Show>,
    /// Boards and Footprints whose view in use is in 3D.
    pub in_3d: BTreeSet<Uuid>,
    /// Those with a view in 3D that is not the one in use.
    pub other_in_3d: BTreeSet<Uuid>,
    pub measuring: BTreeSet<Uuid>,
    pub picking: BTreeSet<Uuid>,
    pub on_screen: BTreeMap<Uuid, save_image::OnScreen>,
    /// The open Project's folder, which Save image… takes a relative path from.
    pub folder: Option<std::path::PathBuf>,
}

/// What a Command asks of a canvas in 3D, carried out as it next draws: a camera move,
/// starting Measure or a pick, or ending either.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    Projection(Projection),
    /// Fit the board, Bodies included, turned as the view is.
    Fit,
    Look(FaceView),
    /// Turn the board over left to right (`*`).
    TurnOver,
    /// Frame the box from `.0` to `.1` (board mm), turned as the view is: zoom to the
    /// selection (Shift+Home) or to objects.
    Frame(Bounds3),
    /// Go back to the camera before the last move (Alt+←).
    Previous,
    Measure,
    MeasureClearance,
    /// Start placing Model Body `.0` by a pick.
    Pick(Uuid, pick::PickKind),
    /// End Measure, Measure Clearance or the pick under way.
    End,
}

/// The camera moving between two views, in or out of 3D.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tilt {
    pub from: Orbit,
    pub to: Orbit,
    /// When it started, on the input's clock (seconds).
    pub start: f64,
    /// It tilts back to 2D: when it ends the 2D canvas takes over.
    pub leaving: bool,
}

impl View3d {
    /// Enters 3D from what the 2D `camera` shows (from below when `mirrored`): straight
    /// down at the same centre and zoom, tilting to the three-quarter view in `projection`
    /// (Projection on arrival), or there at once without `animate`. The board is
    /// `thickness` mm thick.
    pub fn enter(
        camera: &Camera,
        mirrored: bool,
        thickness: f64,
        projection: Projection,
        animate: bool,
        now: f64,
    ) -> View3d {
        let flat = Orbit::from_2d(camera, mirrored, thickness);
        let mut view = View3d {
            orbit: flat,
            tilt: None,
            measure: None,
            clearance: None,
            pick: None,
        };
        view.aim(arrival(&flat, mirrored, projection), false, animate, now);
        view
    }

    /// Enters again while leaving: tilts from where the view is back to the three-quarter
    /// view in `projection`.
    pub fn reenter(&mut self, projection: Projection, animate: bool, now: f64) {
        let to = arrival(&self.orbit, self.orbit.from_below(), projection);
        self.aim(to, false, animate, now);
    }

    /// Starts back to 2D: straight down (from below when the 2D canvas is `mirrored`),
    /// keeping the centre and zoom. Returns the 2D camera when it is done at once, without
    /// `animate`.
    pub fn leave(&mut self, mirrored: bool, animate: bool, now: f64) -> Option<Camera> {
        self.measure = None;
        self.clearance = None;
        self.pick = None;
        let to = Orbit {
            turn: Turn::flat(mirrored),
            ..self.orbit
        };
        self.aim(to, true, animate, now);
        self.tilt.is_none().then(|| self.orbit.to_2d())
    }

    /// Moves to `to` (a face view, a fit), tilting there like entering unless not
    /// `animate`.
    pub fn go_to(&mut self, to: Orbit, animate: bool, now: f64) {
        self.aim(to, false, animate, now);
    }

    /// Where the view is going: the end of the tilt in flight, or where it is.
    pub fn aimed(&self) -> Orbit {
        self.tilt.map_or(self.orbit, |t| t.to)
    }

    fn aim(&mut self, to: Orbit, leaving: bool, animate: bool, now: f64) {
        if animate {
            self.tilt = Some(Tilt {
                from: self.orbit,
                to,
                start: now,
                leaving,
            });
        } else {
            self.orbit = to;
            self.tilt = None;
        }
    }

    /// Moves the tilt in flight to `now`. Returns the 2D camera when a tilt back to 2D
    /// has just ended.
    pub fn step(&mut self, now: f64) -> Option<Camera> {
        let tilt = self.tilt?;
        let x = (now - tilt.start) / TILT_SECONDS;
        // A nanosecond short of the end on the clock is the end.
        if x < 1.0 - 1e-9 {
            // Smooth at both ends.
            let x = x.max(0.0);
            self.orbit = tilt.from.lerp(&tilt.to, x * x * (3.0 - 2.0 * x));
            return None;
        }
        self.orbit = tilt.to;
        self.tilt = None;
        tilt.leaving.then(|| self.orbit.to_2d())
    }

    /// Whether it is tilting back to 2D.
    pub fn leaving(&self) -> bool {
        self.tilt.is_some_and(|t| t.leaving)
    }
}

/// Where entering arrives: the three-quarter view, from below for a board seen from
/// below, in `projection`. The tilt there keeps the projection it starts in until it
/// ends, so it starts from exactly what 2D showed.
fn arrival(from: &Orbit, below: bool, projection: Projection) -> Orbit {
    let turn = if below {
        Turn {
            yaw: std::f64::consts::PI + THREE_QUARTER.yaw,
            tilt: std::f64::consts::PI - THREE_QUARTER.tilt,
        }
    } else {
        THREE_QUARTER
    };
    Orbit {
        turn,
        projection,
        ..*from
    }
}

/// The projection the Projection on arrival Preference (`pcb.view3d.projection`) gives.
pub fn arrival_projection(preferences: &reda_engine::preferences::Preferences) -> Projection {
    match preferences.pcb.view3d.projection {
        reda_engine::preferences::ArrivalProjection::Orthographic => Projection::Orthographic,
        reda_engine::preferences::ArrivalProjection::Perspective => Projection::Perspective,
    }
}

/// A board's 3D Scene as its canvases draw it. `generation` changes whenever the Scene
/// does, so the GPU knows when to upload it again; `None` until the first build is done.
#[derive(Clone, Debug, Default)]
pub struct Scene3dHandle {
    pub generation: u64,
    pub scene: Option<Arc<reda_3d::Scene>>,
}

impl PartialEq for Scene3dHandle {
    fn eq(&self, other: &Scene3dHandle) -> bool {
        self.generation == other.generation
    }
}

/// The job that makes PCB Document `document`'s 3D input from `project` on the worker's
/// thread: its plain 2D Scene (text in `fonts`, the fabricated mask openings), what the
/// 3D Scene reads of the Document, and the Models its Model Bodies place, meshed there
/// from `models` ([`models::ModelCache::prepare`]).
pub fn scene_job(
    project: Project,
    document: Uuid,
    fonts: Fonts,
    options: reda_3d::Options,
    models: models::ModelLoad,
) -> impl FnOnce() -> Option<reda_3d::Input> + Send + 'static {
    move || {
        let style = reda_3d::flat_style();
        let flat = reda_engine::board_scene(&project, document, &fonts, &style).ok()?;
        let input = reda_3d::Input::new(&project, document, Arc::new(flat), options)?;
        let models = models.load(&input.wanted_models());
        Some(input.with_models(models))
    }
}
