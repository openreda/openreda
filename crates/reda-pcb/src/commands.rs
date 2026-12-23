//! The PCB Commands. Each one edits the Project's PCB Document and is unavailable while
//! the Project has none.

mod board_grid;
mod board_info;
mod bundle_route;
mod clipboard;
mod copper;
mod diff_pair;
mod diff_pair_route;
mod dimension;
mod drc;
mod edge_connector;
mod fanout;
mod find;
mod free_pad;
pub mod from_graphics;
mod graphic;
mod guide;
pub(crate) mod layer;
mod layer_count;
mod length;
pub mod local_grid;
pub mod matched_group;
mod measure;
mod mechanical;
mod net;
mod net_class;
mod outline;
pub(crate) mod placement;
mod plated_edge;
mod polygon;
mod retrace;
mod route;
mod rule_area;
mod rules;
pub mod several_route;
mod signal_path;
mod stackup;
mod text;
mod text_geometry;
mod track;
mod track_corners;
mod track_edit;
mod track_route;
mod track_smooth;
mod tuning;
mod via;
mod via_type;
mod zone;
pub use zone::{LayerZones, ZoneListing, ZoneRow, zone_listing};
mod zone_fill;

pub use board_info::{BoardInfoResult, board_info};
pub use dimension::new_dimension;
pub use drc::{AreaParam, DrcRunParams, DrcRunResult, SyncCheck, SyncState, run as drc_run};
pub use graphic::DEFAULT_GRAPHIC_WIDTH;
pub use mechanical::{MechanicalSet, MechanicalSetParams, mechanical_designator};
pub use net_class::glob_match;
pub use outline::rect_outline;
pub use placement::{
    Op as PlacementOp, Placed, anchor as placement_anchor, preview as placement_preview,
    preview_including_locked as placement_preview_including_locked,
};
pub use text::{DEFAULT_TEXT_HEIGHT, DEFAULT_TEXT_THICKNESS};

use reda_command::{
    AvailabilityContext, CommandError, Context, Length, NO_PROJECT, Registry, Unavailable,
};
use reda_model::geom::Nm;
use reda_model::{PcbDocument, Uuid};
use schemars::JsonSchema;
use serde::Serialize;

/// Adds every PCB Command. `sync` tells DRC whether the board is out of sync with the
/// schematic, which only the engine can work out.
pub fn register_all(registry: &mut Registry, sync: SyncCheck) {
    register_all_with_user(registry, sync, reda_command::os_user_name);
}

/// Adds the Commands with the source for the Preference-backed Waiver author.
pub fn register_all_with_user(
    registry: &mut Registry,
    sync: SyncCheck,
    user_name: reda_command::UserNameLookup,
) {
    outline::register_all(registry);
    plated_edge::register_all(registry);
    rules::register_all(registry);
    stackup::register_all(registry);
    registry.add(edge_connector::EdgeConnectorSet);
    registry.add(layer::LayerSetCommand);
    registry.add(layer_count::Add);
    registry.add(layer_count::Remove);
    registry.add(layer_count::Move);
    net_class::register_all(registry);
    diff_pair::register_all(registry);
    signal_path::register_all(registry);
    matched_group::register_all(registry);
    registry.add(length::Report);
    net::register_all(registry);
    text::register_all(registry);
    registry.add(text_geometry::TextGeometry);
    graphic::register_all(registry);
    dimension::register_all(registry);
    guide::register_all(registry);
    board_grid::register_all(registry);
    local_grid::register_all(registry);
    track::register_all(registry);
    track_edit::register_all(registry);
    track_route::register_all(registry);
    bundle_route::register_all(registry);
    diff_pair_route::register_all(registry);
    track_corners::register_all(registry);
    track_smooth::register_all(registry);
    retrace::register_all(registry);
    via::register_all(registry);
    registry.add(via_type::Add);
    registry.add(via_type::Set);
    registry.add(via_type::Remove);
    registry.add(via_type::Reorder);
    copper::register_all(registry);
    board_info::register_all(registry);
    clipboard::register_all(registry);
    drc::register_all(registry, sync, user_name);
    zone::register_all(registry);
    rule_area::register_all(registry);
    tuning::register_all(registry);
    zone_fill::register_all(registry);
    placement::register_all(registry);
    polygon::register_all(registry);
    route::register_all(registry);
    mechanical::register_all(registry);
    measure::register_all(registry);
    free_pad::register_all(registry);
    fanout::register_all(registry);
    registry.add(find::PcbFind);
}

/// Adds the PCB Commands that may run on a copy of the Project on another thread
/// (`reda_engine::Engine::detach`): queries that read the board and nothing else.
pub fn register_detachable(registry: &mut Registry) {
    registry.add(fanout::FanoutPreview);
}

/// Why a PCB Command cannot run in a Project without a PCB Document.
const NO_PCB: &str = "the Project has no PCB Document; add one with `document.add {kind: pcb}`";

/// The availability of every PCB Command: an open Project with a PCB Document.
fn needs_pcb(cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
    let reason = match cx.project {
        None => NO_PROJECT,
        Some(project) if project.pcb().is_none() => NO_PCB,
        Some(_) => return Ok(()),
    };
    Err(Unavailable {
        reason: reason.into(),
    })
}

/// The Project's PCB Document, as the edit has left it so far.
fn pcb<'c>(cx: &'c Context<'_>) -> Result<&'c PcbDocument, CommandError> {
    cx.project()?
        .pcb()
        .ok_or_else(|| CommandError::unavailable(NO_PCB))
}

/// The board's copper index, with the Zone fills the Project holds for it (stale ones
/// too: they stay copper until the next fill), kept in the Project between edits.
fn board_copper(cx: &Context<'_>) -> Result<std::sync::Arc<crate::Copper>, CommandError> {
    pcb(cx)?;
    crate::Copper::of_with_fonts(cx.project()?, cx.fonts())
        .ok_or_else(|| CommandError::unavailable(NO_PCB))
}

/// What a Command that creates one object returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Created {
    /// The new object's UUID.
    pub uuid: Uuid,
}

/// Reads a field that may be given as `null`: missing is `None`, `null` is `Some(None)`.
fn nullable<'de, D: serde::Deserializer<'de>, T: serde::Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    <Option<T> as serde::Deserialize>::deserialize(d).map(Some)
}

/// A length param that must not be negative; `pointer` names it in the error.
fn non_negative(pointer: &str, length: Length) -> Result<Nm, CommandError> {
    let nm = length.nm();
    if nm < Nm::ZERO {
        return Err(CommandError::invalid_params(
            pointer,
            format!("{} cannot be negative", &pointer[1..].replace('_', " ")),
        ));
    }
    Ok(nm)
}

/// A length param that must be positive; `pointer` names it in the error.
fn positive(pointer: &str, length: Length) -> Result<Nm, CommandError> {
    let nm = length.nm();
    if nm <= Nm::ZERO {
        return Err(CommandError::invalid_params(
            pointer,
            format!("the {} must be positive", &pointer[1..].replace('_', " ")),
        ));
    }
    Ok(nm)
}
