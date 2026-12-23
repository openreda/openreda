//! The headless entry point: Project open/save, cross-Document Commands, registry assembly.
//!
//! Front ends (the CLI, MCP, the GUI) build an [`Engine`] and drive it only through
//! [`Engine::run`]. Tests build one with `reda_testkit::test_engine()`.

pub mod annotate;
mod board_geometry;
pub mod board_image;
mod builders;
pub mod canonical;
pub mod commands;
mod detached;
mod engine;
pub mod fab_presets;
pub mod footprint_scene;
pub mod format;
pub mod fs;
pub mod journal;
pub mod library;
pub mod models;
pub mod output_preview;
pub mod preferences;
pub mod recovery;
pub mod schematic_pdf;
pub mod schematic_style;
pub mod starter;
pub mod state;
pub mod store;
pub mod sync;
pub mod user_dirs;

pub use detached::{Detached, Finished};
pub use engine::{
    Engine, EngineBuilder, board_omitted_lands, board_scene, board_scene_and_geometry,
    board_scene_part, document_scene, registry, zone_fill_states,
};
pub use footprint_scene::{FootprintBoard, FootprintScene, footprint_board, footprint_scene};
pub use journal::{JournalEntry, Source};

/// The Command system, re-exported so front ends depend only on the engine.
pub use reda_command as command;
/// DXF import (the reader and the preview sketch), re-exported for the UI's import dialog.
pub use reda_import_dxf as import_dxf;
/// The design-data model, re-exported so front ends depend only on the engine.
pub use reda_model as model;
/// Output Jobs and their writers, re-exported for the UI's Output Job dialog.
pub use reda_output as output;
/// The PCB domain (text geometry, missing fonts), re-exported for the UI.
pub use reda_pcb as pcb;
/// Scenes and the canvas renderer, re-exported so the app draws with the engine's copy.
pub use reda_render as render;
/// The schematic domain (connectivity, Pin positions), re-exported for the UI.
pub use reda_schematic as schematic;
