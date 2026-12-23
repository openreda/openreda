//! PCB behaviour above the model: building a new board, text geometry, placed Footprint
//! geometry ([`placed`]), and the PCB Commands for its outline, cutouts, rules, DRC
//! severities, Net Classes, free text and graphics, and placement: moving, turning,
//! flipping, locking and arranging Footprints, their Designator text, Mechanical Parts,
//! Free Pads and the Output Origin.
//!
//! Dimensions (their Hotspots, values and layout) are in [`dimension`].
//! Copper connectivity and the Ratsnest are in [`copper`], the rule resolver in
//! [`rules`], Zone fill in [`zone`], the design rules check in [`drc`], and the packing
//! of new Footprints into clusters outside the board in [`cluster`].

pub mod arc_track;
mod board;
pub mod cluster;
mod commands;
pub mod construction;
pub mod copper;
pub mod diff_pair;
pub mod dimension;
pub mod drag;
pub mod drc;
mod drill;
pub mod fanout;
pub mod height;
pub mod impedance;
pub mod keepout;
pub mod length;
pub mod lock;
pub mod matched_group;
pub mod net_info;
pub mod place;
pub mod placed;
pub mod plated;
pub mod route;
pub mod rule_area;
pub mod rules;
pub mod select;
pub mod signal_path;
pub mod silkscreen;
pub mod teardrop;
mod text;
pub mod tuning;
pub mod unwind;
pub mod zone;

pub use board::{
    DEAD_COPPER_MIN_AREA, DEFAULT_NET_CLASS, NEW_BOARD_LAYERS, PAD_CONNECTION_SEED,
    VIA_CONNECTION_SEED, board_fab_rules, default_rules, height_rules, multilayer_rules, new_board,
    new_board_from_preset, new_board_with_layers, pair_rules, seed_rules, silk_rules,
};
pub use commands::layer::LayerRef;
pub use commands::placement::arrange::natural_cmp;
pub use commands::{
    AreaParam, BoardInfoResult, DEFAULT_GRAPHIC_WIDTH, DEFAULT_TEXT_HEIGHT, DEFAULT_TEXT_THICKNESS,
    DrcRunParams, DrcRunResult, LayerZones, MechanicalSet, MechanicalSetParams, Placed,
    PlacementOp, SyncCheck, SyncState, ZoneListing, ZoneRow, board_info, drc_run, glob_match,
    mechanical_designator, new_dimension, placement_anchor, placement_preview,
    placement_preview_including_locked, rect_outline, register_all, register_all_with_user,
    register_detachable, zone_listing,
};
pub use copper::{
    ClearanceHit, Connections, Copper, Halo, Item, Laid, Proposal, RatsnestEnds, RatsnestLine,
    RatsnestVisibility,
};
pub use text::{
    FOOTPRINT_TEXT_PEN, Fill, LINE_PITCH, PlacedText, Stroke, TextLine, board_layer, element_texts,
    font_is_missing, footprint_texts, missing_fonts, text_geometry, text_lines,
};

pub mod openings;
