//! REDA's user interface: the window shell, the Start page, the schematic canvas, the
//! theme and the UI string catalogue.
//!
//! The UI reads `&Project` directly to draw and changes it only by running Commands on
//! the [`Engine`](reda_engine::Engine), through [`Shell::run`](shell::Shell::run).
//! `reda-app` builds the engine (with the OS trash and the machine's fonts) and hands it to
//! [`run`].

pub mod a11y;
mod agents;
mod app;
pub mod background;
pub mod bars;
pub mod bridge;
pub mod canvas;
pub mod closing;
mod closing_dialog;
pub mod command_dialog;
pub mod context_menu;
pub mod crash;
pub mod cross_probe;
pub mod delta;
pub mod dialogs;
mod docking;
pub mod edit_cursor;
pub mod element_editor;
pub mod footprint_editor;
pub mod format_upgrade;
pub mod grid;
pub mod help;
pub mod highlight;
pub mod i18n;
pub mod icons;
mod impedance_moved;
pub mod inspection;
pub mod interrupted_save;
pub mod job_run;
mod journal_panel;
pub mod keymap;
pub mod keys_card;
pub mod layout;
pub mod library_dialogs;
pub mod library_file;
pub mod messages;
pub mod modal;
pub mod model_preview;
pub mod navigation;
pub mod new_project;
pub mod nudge;
pub mod object_defaults;
mod os;
pub mod pad_form;
pub mod palette;
mod panels;
pub mod part_editor;
pub mod pcb;
pub mod permissions;
pub mod placement;
pub mod port_partner;
pub mod preferences_dialog;
mod projects_panel;
pub mod properties;
pub mod recovery;
mod recovery_dialog;
pub mod reveal;
pub mod schematic_dialogs;
pub mod schematic_editor;
pub mod selection;
pub mod settings;
pub mod shared_element;
pub mod shell;
pub mod show_on_board;
pub mod similar;
pub mod snap;
mod stackup_editor;
pub use stackup_editor::profile_card;
pub mod drafts;
mod start_page;
pub mod status_bar;
pub mod symbol_editor;
mod tab_switcher;
pub mod theme;
pub mod title_bar;
mod tool_preview;
pub mod tools;
pub mod upgrade_backups;
mod user_preferences;
pub mod view3d;
pub mod view_state;
pub mod wheel;
pub mod widgets;
pub mod working_state;
pub mod writer;
pub mod zone_refill;

pub use app::{App, draw_views_whole, install_canvas, run};
pub use docking::windows;
pub use panels::{find, pins};
/// The control port, re-exported for tests that act as agents.
pub use reda_control as control;
/// The engine, re-exported so the app depends only on the UI.
pub use reda_engine as engine;
