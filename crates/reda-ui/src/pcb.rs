//! The PCB editor: the board's view state and its Commands (Layers, units, snap grid),
//! electrical snap, and the select-and-place Tool that drives the canvas.
//!
//! - [`view`]: [`BoardView`], the Layer state kept in `view.json`, units and grid.
//! - `commands`: the view Commands the Layers panel and the view keys run;
//!   [`view_commands`] adds Layer sets, pinned Layers, per-kind display, Net colours on
//!   copper and the Net label toggles.
//! - Snapping is the shared [`crate::snap`] model.
//! - [`canvas`]: the board canvas in the window: pointer and keys, overlays, the
//!   "No Board Outline" hint.
//! - [`tool`]: the select-and-place [`Tool`]: click, rubber band, drag to move, Space and
//!   L, with the move drawn from a preview until release; [`copper_drag`] holds its
//!   copper drag gestures (slide, Track end and corner, break, Via and Free Pad).
//! - [`placing`]: Footprint moves' modes, the Reposition Selected queue, Choose
//!   Component and the locked-move question; [`placement_bar`] shows and switches them.
//! - [`route`]: the routing and Via Tools ([`Router`]); `route_commands` holds their keys.
//! - `select_commands`: the PCB selection Commands, select connected (`U`) and the copper
//!   selection cycle (`Tab`).
//! - [`draw`]: the drawing Tools (outline, cutouts, Zones, Keepouts, text and graphics,
//!   Free Pads, origins, Mechanical Parts, measure), previewed until one Command commits.

pub mod board_shapes;
pub mod canvas;
mod commands;
pub mod copper_drag;
pub mod corners;
pub mod delete;
pub mod dimension_edit;
pub mod draw;
pub mod dxf_export;
pub mod dxf_import;
pub mod fanout;
pub mod gauge;
pub mod layer_control;
pub(crate) mod layer_hover;
pub mod live_hover;
pub mod local_grid_edit;
pub mod marks;
pub mod measure;
pub mod pair_names;
pub mod path_ends;
pub mod paths_between;
pub mod pattern_edit;
pub mod placement_bar;
pub mod placing;
pub(crate) mod plane;
pub mod polygon_edit;
pub mod route;
pub mod route_commands;
pub mod routing_bar;
mod select_commands;
pub mod signal_path_add;
pub mod silkscreen;
pub mod step_export;
pub mod tool;
pub mod tuning;
pub mod tuning_commands;
pub mod update_dialog;
pub mod view;
pub mod view_commands;

pub use route::Router;
pub use select_commands::CopperCycle;
pub use tool::SelectTool;
pub use tuning::Tuner;

/// Adds the PCB view Commands, the routing Tool's and the drawing Tools' Commands to
/// `registry`. The Shell does this for its engine.
pub fn register_all(registry: &mut reda_engine::command::Registry) {
    commands::register_all(registry);
    view_commands::register_all(registry);
    route_commands::register_all(registry);
    tuning_commands::register_all(registry);
    placing::register_all(registry);
    select_commands::register_all(registry);
    copper_drag::register_all(registry);
    delete::register_all(registry);
    pair_names::register_all(registry);
    paths_between::register_all(registry);
    fanout::register_all(registry);
}
pub use view::BoardView;

pub(crate) mod unused_layers;

/// The table name shown throughout the app, with generated names in the current language.
pub(crate) fn via_type_name(
    pcb: &reda_engine::model::PcbDocument,
    kind: &reda_engine::model::ViaType,
) -> String {
    use reda_engine::model::ViaTypeName::*;
    match kind.table_name(pcb) {
        Named(name) => name.into(),
        Through => crate::tr!("via-name-through"),
        Blind(from, to) => crate::tr!("via-name-blind", from = from, to = to),
        Buried(from, to) => crate::tr!("via-name-buried", from = from, to = to),
        Micro(from, to) => crate::tr!("via-name-micro", from = from, to = to),
    }
}
