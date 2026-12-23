//! The 3D Scene of a board.
//!
//! A [`Builder`] turns an [`Input`] (the PCB Document's outline, Stackup and placed
//! Footprints, plus its 2D [`reda_render::Scene`]) into a [`Scene`]: a list of placed,
//! coloured triangle meshes, each tagged with its [`Source`] and the object it selects.
//! The 2D Scene, built in [`flat_style`], supplies the outer copper, silkscreen, the
//! fabricated mask openings and holes, so 3D shows what 2D does and the mask the fab
//! makes. `reda-render` draws the Scene; the 3D view and Board
//! Images share it.
//!
//! What is drawn: the board with its outline, Board Cutouts and through holes, in the core
//! colour; copper on the outer Layers, Pads in the surface finish colour; the solder
//! mask, its resolved openings (as the Gerbers plot them) cut out; the silkscreen; and each
//! Footprint's Bodies: Extruded Bodies in their [Material](material_colour), Model Bodies
//! in their [`Model`]'s own colours or their Material, or a [Stand-in Body](stand_in) for
//! a Footprint with none, or whose Models draw nothing. Mask and silkscreen take the Stackup's colours when they name a
//! [known colour](known_colour), else [`Colours`]. A Layer hidden in the Layers panel
//! ([`Options::hidden`]) is left out, and Mechanical, Courtyard, Assembly and Paste
//! Layers are never drawn. Editor aids (Guides, Local Grids) are not in the 2D Scene and
//! so not here.
//!
//! Inner copper is built too, as slabs inside the board solid where the Stackup puts each
//! inner Layer; a view draws it only where the board is faded or off.
//!
//! A view draws a Scene through its [`Show`] set, with the selected objects in the
//! selection colour ([`Scene::styled`]), and a click picks what is under the pointer
//! ([`Scene::pick`]). Measuring snaps the pointer to a Hotspot of what is under it
//! ([`Scene::snap`]), the one snapping engine of every 3D view, and reads its
//! [height above the board](Scene::height_above_board). Measure Clearance takes two
//! [`Solid`]s ([`Scene::solid_at`]) and the shortest span between their meshes
//! ([`Scene::clearance`]).
//!
//! A build reuses every mesh of the last one whose inputs are unchanged, and runs on any
//! thread: [`Worker`] keeps one off the UI thread.

mod body;
mod build;
pub mod camera;
mod clearance;
mod colour;
mod face_pick;
mod flat;
mod input;
mod model;
mod pick;
mod scene;
mod show;
mod snap;
pub mod stand_in;
pub mod step;
pub mod vec3;
mod worker;

pub use build::{Builder, FINISH_LIFT, MASK_LIFT, Rebuilt, SILK_LIFT};
pub use clearance::Solid;
pub use colour::{
    COPPER, Colours, HEIGHT_AREA, MASK_ALPHA, STAND_IN, known_colour, material_colour,
};
pub use face_pick::{FacePick, FacePickKind, Outline};
pub use input::{
    Board, Films, HeightArea, InnerLayer, Input, Options, PartHole, Placed, flat_style,
};
pub use model::{MODEL_COLOUR, Model, Models};
pub use pick::{Hit, Ray};
pub use reda_step::{Circle, Hotspot, HotspotKind, Transform};
pub use scene::{Bounds3, FaceHotspots, Facing, Mesh, Scene, SceneMesh, ShowKind, Source};
pub use show::{Row, SELECTED_LIFT, Show, selected_colour};
pub use snap::{Snap, Span};
pub use worker::{Built, Worker};
