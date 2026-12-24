//! Preferences: one user's settings, kept in `preferences.toml` in the config folder.
//!
//! The file holds only the values that differ from the defaults (and the few keys of
//! [`KEPT_AT_DEFAULT`] once the user has set them), and REDA edits it with
//! `toml_edit` so the user's comments survive. [`Preferences`] is the schema: its serde
//! shape gives the keys (`section.name`, such as `schematic.repeat_placement`) and its
//! `schemars` schema gives the types, defaults and descriptions. An unknown or invalid key
//! warns and falls back to its default; renamed keys go through [`ALIASES`] instead of a
//! format migration chain, and keys that are gone through [`RETIRED`].
//!
//! Every read and every write goes back to the file, so other instances' edits are seen
//! and kept. Front ends reach the values through the `app.preferences.get` and
//! `app.preferences.set` Commands, or in-process through [`load`].

mod checks;
mod defaults;
pub mod defaults_file;
mod file;
mod grid;
pub mod kicad;
pub mod pages;
mod typed;
mod view3d;
mod wheel;

use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::sync::OnceLock;

use reda_command::{Length, UserDirs};
use reda_model::{CrossReferenceStyles, LocationStyle, SheetStyle};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use checks::{CheckDisplay, CheckDisplays, OVERLAY_BY_DEFAULT, OverlayStyle, OverlayZoomedOut};
pub use defaults::{
    DefaultsEditor, DefaultsKind, DimensionDefaults, DrawingKind, FootprintDefaults,
    FootprintTextDefaults, FreePadDefaults, Justify, KINDS, KeepoutDefaults, ObjectDefaults,
    Outline, OutlineByKind, PadDefaults, PcbDefaults, PcbTextDefaults, PinDefaults, PortDefaults,
    RuleAreaDefaults, SchematicDefaults, SheetRectangleDefaults, SheetTextDefaults, Stroke,
    StrokeByKind, SymbolDefaults, TextLook, TuningPatternDefaults, ViaDefaults, ZoneDefaults,
    defaults_kind, kind_of_key,
};
pub use file::{
    KeyChange, KeyFate, Loaded, applied, brought_forward, load, parse, reset, set, value_of,
};
pub use grid::{DisplayPrecision, GridPreferences, GridRow, GridStyle, GridTables};
pub use typed::{LengthUnit, TypedArea, TypedLength};
pub use view3d::{
    ArrivalProjection, MaterialColours, View3dBackground, View3dPreferences, window_support,
};
pub use wheel::{
    Touchpad, Wheel, WheelAction, WheelBinding, WheelModifiers, WheelPreset, ZOOM_SPEEDS,
};

/// Renamed keys: `(old, new)`. A file that still uses an old key is read as the new one,
/// and the next write of that key replaces the old spelling. One that was split is listed
/// once for each key that took its place: each gets its value, and the first is meant where
/// a Command names it.
pub const ALIASES: &[(&str, &str)] = &[
    ("editing.hud.delta", "editing.delta"),
    ("pcb.place.alignment_guides", "snap.alignment_guides"),
    ("pcb.view3d.shadows", "pcb.view3d.shadows_rest"),
    ("pcb.view3d.shadows", "pcb.view3d.shadows_moving"),
];

/// Keys that are gone, by prefix, with where their kind of value lives now. The file has
/// no format number, so a load drops them with a warning (their values are not carried
/// over), and bringing an earlier REDA's settings forward takes them out of the file
/// ([`settings`](crate::settings)).
pub const RETIRED: &[(&str, &str)] = &[
    ("pcb.zone.tool.", "defaults.pcb.zone"),
    ("pcb.keepout.", "defaults.pcb.keepout"),
];

/// Every Preference with its default. The serde shape is the file's shape.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub general: General,
    /// Editing shared by every canvas: selection, grids, the delta and display precision.
    pub editing: SelectionEditing,
    /// Input on every editor's canvas: the arrow keys' Edit Cursor and the wheel mapping.
    pub canvas: Canvas,
    /// The snap levels a Document starts with switched on.
    pub snap: Snap,
    pub user: User,
    /// Editing in Schematic Sheets.
    pub schematic: SchematicEditing,
    /// Editing in the PCB Document.
    pub pcb: Editing,
    pub display: Display,
    /// Cross-select between the sheets and the board.
    pub cross_select: CrossSelect,
    /// ERC and DRC results on the canvas.
    pub checks: Checks,
    pub libraries: Libraries,
    /// Import part.
    pub import: Import,
    pub agents: Agents,
    pub keymap: Keymap,
    /// Object Defaults: the values each placing Tool starts from, per kind.
    pub defaults: ObjectDefaults,
}

/// The identity recorded when a user accepts a Violation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct User {
    /// The author of new Waivers; defaults to the OS user name.
    pub name: String,
}

impl Default for User {
    fn default() -> Self {
        Self {
            name: reda_command::os_user_name(None),
        }
    }
}

/// Resolves the author at the instant a Waiver is created.
pub(crate) fn waiver_author(dirs: Option<&UserDirs>) -> String {
    let name = current(dirs).user.name;
    if name.trim().is_empty() {
        reda_command::os_user_name(dirs)
    } else {
        name
    }
}

/// Editing preferences that apply equally to Documents and Library editors.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SelectionEditing {
    /// A click on empty canvas clears the selection.
    pub click_clears_selection: bool,
    /// A rectangle dragged right to left selects objects it touches.
    pub directional_rectangle: bool,
    /// Click and rectangle skip locked objects. Explicit picks can still select them.
    pub protect_locked_objects: bool,
    /// Protect Locked Primitives In Component: on, a placed Footprint's graphics can be
    /// edited on the board only once they are unlocked; off, the GUI edits them anyway.
    pub protect_locked_primitives: bool,
    /// Object's Electrical Hot Spot: a moved electrical object is held at its nearest
    /// connection point (a Pin end, a Wire end, a label's anchor). Overrides Center of
    /// Object for it.
    pub grab_hot_spot: bool,
    /// Center of Object: a moved object is held by its reference point or centre. With
    /// neither grab Preference, it is held where it was clicked.
    pub grab_center: bool,
    /// Grid presets per Document type and the visible grid.
    pub grid: GridPreferences,
    /// The status bar shows ΔX/ΔY from the last click (Shift+D toggles it for the
    /// session, Insert resets it).
    pub delta: bool,
    /// How many decimals coordinates and lengths show with.
    pub display_precision: DisplayPrecision,
    /// Auto-pan: how a canvas pans when the cursor reaches its edge during an operation.
    pub auto_pan: AutoPan,
    /// How a result is shown: Messages, Find, Select Similar, Show and Cross-probe.
    pub highlight: HighlightPreferences,
    /// Animate the canvas's view changes, such as the 3D view's tilt in and out. Off, or
    /// with the chrome's motion reduced, the view changes at once.
    pub canvas_animation: bool,
}

/// Input on every editor's canvas.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Canvas {
    /// Arrow keys move the mouse pointer: the system pointer follows the Edit Cursor the
    /// arrows step, where the desktop lets an application move it. Off, the Edit Cursor
    /// leaves the pointer behind until the mouse moves.
    pub arrows_move_pointer: bool,
    /// The wheel mapping: which modifiers make the wheel zoom, scroll or step the Layer,
    /// and how a touchpad scrolls.
    pub wheel: Wheel,
    /// How close the cursor must come to an Alignment Guide before it snaps.
    pub alignment_range: AlignmentRange,
}

/// The Alignment Range per editor family:
/// how close, on the line's axis, the cursor must come to an Alignment Guide to snap
/// across to it. Blank follows the family's own capture.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AlignmentRange {
    /// On boards and Footprints. Blank is the Snap Distance.
    pub board: Option<Length>,
    /// On sheets and Symbols. Blank is the grid's Electrical Range.
    pub sheet: Option<Length>,
}

/// The snap levels a Document starts with; the
/// snap palette switches them per Document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Snap {
    /// The cursor snaps to Guides, point Guides and where Guides cross.
    pub guides: bool,
    /// Inside a Local Grid, the cursor snaps to its grid.
    pub local_grids: bool,
    /// The cursor snaps across Alignment Guides: level with Hotspots in view.
    pub alignment_guides: bool,
}

impl Default for Snap {
    fn default() -> Snap {
        Snap {
            guides: true,
            local_grids: true,
            alignment_guides: true,
        }
    }
}

impl Default for Canvas {
    fn default() -> Canvas {
        Canvas {
            arrows_move_pointer: true,
            wheel: Wheel::default(),
            alignment_range: AlignmentRange::default(),
        }
    }
}

impl Default for SelectionEditing {
    fn default() -> Self {
        Self {
            click_clears_selection: true,
            directional_rectangle: true,
            protect_locked_objects: true,
            protect_locked_primitives: true,
            grab_hot_spot: true,
            grab_center: false,
            grid: GridPreferences::default(),
            delta: true,
            display_precision: DisplayPrecision::default(),
            auto_pan: AutoPan::default(),
            highlight: HighlightPreferences::default(),
            canvas_animation: true,
        }
    }
}

/// How a canvas pans when the cursor reaches its edge during an operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AutoPan {
    /// Auto-pan at the canvas edge: `off`, `ballistic` (faster the further past the
    /// edge), `fixed_size_jump` (a steady speed) or `re_center` (centres the view on the
    /// cursor).
    pub style: AutoPanStyle,
    /// The pan speed in pixels per second; Shift held pans faster.
    pub speed: f64,
}

impl Default for AutoPan {
    fn default() -> AutoPan {
        AutoPan {
            style: AutoPanStyle::Ballistic,
            speed: 1200.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutoPanStyle {
    Off,
    #[default]
    Ballistic,
    FixedSizeJump,
    ReCenter,
}

/// The shared highlight Preference: how
/// Messages, Find, Select Similar, Show from a row and Cross-probe show a result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct HighlightPreferences {
    /// Select the result.
    pub select: bool,
    /// Zoom to the result.
    pub zoom: bool,
    /// How close the zoom comes, from 0 (fit with room around) to 1 (tight).
    pub closeness: f64,
    /// Dim everything else.
    pub dim: bool,
    /// How strongly dimmed objects fade into the background, from 0 to 1. Cross-select
    /// uses it too.
    pub dim_strength: f64,
    /// How strongly masked objects fade into the background, from 0 to 1.
    pub mask_strength: f64,
}

impl Default for HighlightPreferences {
    fn default() -> HighlightPreferences {
        HighlightPreferences {
            select: true,
            zoom: true,
            closeness: 0.6,
            dim: true,
            dim_strength: 0.6,
            mask_strength: 0.75,
        }
    }
}

/// General settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct General {
    /// The colour theme.
    pub theme: Theme,
    /// Scales the whole user interface: one of the steps in [`UI_SCALES`].
    #[schemars(schema_with = "ui_scale_schema")]
    pub ui_scale: f64,
    /// How much room controls and rows get. Text and icons stay the same size.
    pub density: Density,
    /// The size of body text in whole pixels, 11 to 16. The rest of the type scale moves
    /// with it; icons stay the same size.
    #[schemars(range(min = 11, max = 16))]
    pub text_size: u8,
    /// The installed font family of the user interface. Unset means the bundled Inter.
    pub ui_font: Option<String>,
    /// The installed fixed-pitch font family of the Journal, file names and command
    /// text. Unset means the bundled JetBrains Mono.
    pub mono_font: Option<String>,
    /// Animate the chrome's transitions: menus, panels and dialogs. Unset means the OS
    /// reduced-motion setting, read each time REDA starts.
    pub animate: Option<bool>,
    /// Use the title bar the operating system draws instead of REDA's own window
    /// controls and dragging. Applied the next time REDA starts. On by default under
    /// Windows, off elsewhere ([`SYSTEM_TITLE_BAR_DEFAULT`]).
    pub system_title_bar: bool,
    /// Reopen the last Project when REDA starts.
    pub reopen_last_project: bool,
    /// The most undo steps kept per Document. Unset means unlimited.
    pub undo_depth: Option<NonZeroU32>,
    /// The Saved Layout new Projects start from. Unset means REDA's Default Layout.
    pub default_layout: Option<String>,
}

/// How much room the chrome gives its controls and rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    #[default]
    Comfortable,
    Compact,
}

/// Whether **Use the system title bar** is on while the user has not set it: on under
/// Windows, where REDA's own Title bar has been proven only by CI and not yet tried on a
/// Windows PC, and off everywhere else.
pub const SYSTEM_TITLE_BAR_DEFAULT: bool = cfg!(target_os = "windows");

/// The keys written to the file whenever the user sets them, even to the default: their
/// default is due to change, and a choice the user made must outlast that change. Only
/// `null` (a reset) removes them. Every other key is removed when set to its default.
pub const KEPT_AT_DEFAULT: &[&str] = &["general.system_title_bar"];

/// The body text sizes `general.text_size` takes, in pixels.
pub const TEXT_SIZES: std::ops::RangeInclusive<u8> = 11..=16;

/// The body text size when none is set.
pub const DEFAULT_TEXT_SIZE: u8 = 13;

/// The UI scale steps, 75 to 200 %: the only values `general.ui_scale` takes.
pub const UI_SCALES: [f64; 7] = [0.75, 0.85, 1.0, 1.15, 1.25, 1.5, 2.0];

/// The step of [`UI_SCALES`] nearest `scale`.
pub fn nearest_ui_scale(scale: f64) -> f64 {
    UI_SCALES
        .into_iter()
        .min_by(|a, b| (a - scale).abs().total_cmp(&(b - scale).abs()))
        .expect("there are steps")
}

/// The next UI scale step up (`up`) or down from `scale`, staying at the ends.
pub fn step_ui_scale(scale: f64, up: bool) -> f64 {
    let at = UI_SCALES
        .iter()
        .position(|s| *s == nearest_ui_scale(scale))
        .expect("a step");
    let next = if up {
        (at + 1).min(UI_SCALES.len() - 1)
    } else {
        at.saturating_sub(1)
    };
    UI_SCALES[next]
}

fn ui_scale_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "number",
        "enum": UI_SCALES,
        "description": "Scales the whole user interface: 75, 85, 100, 115, 125, 150 or 200 %.",
    })
}

impl Default for General {
    fn default() -> General {
        General {
            theme: Theme::FollowOs,
            ui_scale: 1.0,
            density: Density::Comfortable,
            text_size: DEFAULT_TEXT_SIZE,
            ui_font: None,
            mono_font: None,
            animate: None,
            system_title_bar: SYSTEM_TITLE_BAR_DEFAULT,
            reopen_last_project: true,
            undo_depth: None,
            default_layout: None,
        }
    }
}

/// A kind of point the cursor snaps to. Boards and Footprints offer the first eight,
/// sheets and Symbols the rest.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Hotspot {
    /// A Pad's centre (its anchor).
    PadCenter,
    /// A Via's centre.
    ViaCenter,
    /// Either end of a straight Track.
    TrackEnd,
    /// Either end of an arc, Track or graphic.
    ArcEnd,
    /// The centre of an arc, Track or graphic.
    ArcCenter,
    /// A vertex of the Board Outline, a Board Cutout or a drawn line or rectangle.
    OutlineVertex,
    /// A Footprint's origin.
    FootprintOrigin,
    /// A text's anchor.
    TextAnchor,
    /// A Pin's connecting end.
    PinEnd,
    /// Either end of a Wire.
    WireEnd,
    /// A corner inside a Wire.
    WireVertex,
    /// Anywhere along a Wire, on the grid where the Wire runs straight across it.
    Wire,
    /// A Port's or Power Port's anchor.
    PortAnchor,
    /// A Net Label's anchor.
    LabelAnchor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    FollowOs,
    Dark,
    Light,
}

/// Editing settings for one Document type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Editing {
    /// The units new values are shown and typed in.
    pub default_units: Units,
    /// Keep placing copies of an object until the placement is cancelled.
    pub repeat_placement: bool,
    /// The default object snap mode: on, new views snap to Hotspots on the active Layer
    /// (through-hole Pads and Vias count on every copper Layer); off, they start with
    /// object snap Off.
    pub electrical_snap: bool,
    /// Snap Distance: how close the cursor must come to a Hotspot, on both axes, before
    /// it snaps there. Also used in the Footprint editor.
    pub snap_distance: Length,
    /// The Hotspot kinds new views leave out of the checklist, such as `text_anchor`:
    /// `pad_center`, `via_center`, `track_end`, `arc_end`, `arc_center`,
    /// `outline_vertex`, `footprint_origin` and `text_anchor`.
    pub hotspots_off: BTreeSet<Hotspot>,
    /// The snap-grid preset new views start on, such as `50mil` or `0.5mm`; unset, or
    /// not one of the Document type's presets, is the type's own default.
    pub default_grid: Option<Length>,
    /// Zone settings.
    pub zone: ZonePreferences,
    /// The arc Tool.
    pub arc: ArcPreferences,
    /// The Net block of Track Properties.
    pub net_info: NetInfoPreferences,
    /// Interactive Routing: the Track Tool's values.
    pub route: RoutePreferences,
    /// Dragging Tracks.
    pub drag: DragPreferences,
    /// Placement: how Footprint moves behave.
    pub place: PlacePreferences,
    /// The Ratsnest.
    pub ratsnest: RatsnestPreferences,
    /// PCB Layer control and panel gestures.
    pub layer: LayerPreferences,
    /// The board view: Net colours on copper and saved Layer sets.
    pub view: BoardViewPreferences,
    /// The 3D view: projection on arrival, material colours, background and turn speed.
    pub view3d: View3dPreferences,
    /// Signal Paths.
    pub signal_path: SignalPathPreferences,
    /// The Tuning Tool.
    pub tuning: TuningPreferences,
    /// The Fanout window's last settings, which only the window reads.
    pub fanout: FanoutPreferences,
    /// The Properties panel while a PCB Tool runs.
    pub properties: PcbPropertiesPreferences,
}

/// The Properties panel while a PCB Tool runs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PcbPropertiesPreferences {
    /// How the Differential Pair, Multi-Track and Tuning Tools show in Properties:
    /// `summary` (a card of live figures and a drawing, then the settings) or `compact`
    /// (a status strip, then tabs that each fit without scrolling).
    pub tool_layout: ToolLayout,
}

/// How a routing Tool shows in Properties. Kept in `pcb.properties.tool_layout`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolLayout {
    /// A card with the live figures as bar meters and a drawing, then the settings as
    /// sections.
    #[default]
    Summary,
    /// A status strip with the live figures, then tabs of settings in two columns.
    Compact,
}

/// Where the pair Tool puts its two Vias at a Layer change (`5`), kept in
/// `pcb.route.pair_via_pattern`: the router's own type, which `pcb.diff_pair.route` takes
/// as `via_pattern`.
pub use reda_pcb::route::pair::PairViaPattern;

/// Where the Multi-Track Tool puts its Vias at a Layer change (`5`), kept in
/// `pcb.route.bundle_via_pattern`: the router's own type, which `pcb.track.route_bundle`
/// takes as `via_pattern`.
pub use reda_pcb::route::bundle::BundleViaPattern;

/// The Multi-Track Tool's spacing (`pcb.route.bundle_spacing`): its mode and the last
/// `user` value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BundleSpacing {
    /// `rule` (each gap the least its two Nets' clearance allows) or `user` (`value` for
    /// every gap, raised where two Nets need more clearance). `B` and `Shift+B` switch
    /// to `user`, `Mod+B` back to `rule`.
    pub mode: reda_pcb::route::bundle::sizing::SpacingMode,
    /// The last `user` spacing, edge to edge; unset until one is chosen.
    pub value: Option<Length>,
}

impl BundleSpacing {
    /// The one spacing for every gap: the `user` value, or `None` for `rule` (and for a
    /// `user` with no value yet).
    pub fn user(&self) -> Option<reda_model::geom::Nm> {
        match self.mode {
            reda_pcb::route::bundle::sizing::SpacingMode::Rule => None,
            reda_pcb::route::bundle::sizing::SpacingMode::User => self.value.map(|v| v.0),
        }
    }
}

/// The Fanout window's last settings:
/// the window opens on them and keeps them on Apply. `pcb.fanout.add` never reads them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FanoutPreferences {
    /// Which Nets: `all`, `power` or `signal`.
    pub nets: reda_pcb::fanout::NetsFilter,
    /// `auto`, `rows`, `bga` or `under_pad`.
    pub style: reda_pcb::fanout::Style,
    /// The `rows` settings.
    pub rows: FanoutRowsPreferences,
    /// The `bga` settings.
    pub bga: FanoutBgaPreferences,
    /// The Via Type named for every Pad; unset is the one the Track Tool would start with
    /// for each Net. One the board does not have is taken as unset.
    pub via_type: Option<reda_model::Uuid>,
}

/// The Fanout window's last `rows` settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FanoutRowsPreferences {
    /// `out`, `in`, `out_then_in`, `in_then_out` or `alternating`.
    pub direction: reda_pcb::fanout::Direction,
    /// The typed Pad-to-Via distance; unset is `minimum`, the closest the rules allow.
    pub distance: Option<Length>,
    /// Alternate a short and a long distance along each row.
    pub stagger: bool,
}

/// The Fanout window's last `bga` settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FanoutBgaPreferences {
    /// `away_from_center`, `toward_center`, `north_east`, `south_east`, `south_west` or
    /// `north_west`.
    pub direction: reda_pcb::fanout::BgaDirection,
    /// Leave the grid's outer two rows without a fanout.
    pub skip_outer_rows: bool,
}

impl Default for FanoutBgaPreferences {
    fn default() -> FanoutBgaPreferences {
        FanoutBgaPreferences {
            direction: reda_pcb::fanout::BgaDirection::default(),
            skip_outer_rows: true,
        }
    }
}

/// Signal Paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SignalPathPreferences {
    /// How many series parts Add Signal Path looks across between two ends.
    pub search_depth: u32,
}

impl Default for SignalPathPreferences {
    fn default() -> SignalPathPreferences {
        SignalPathPreferences {
            search_depth: reda_pcb::signal_path::DEFAULT_SEARCH_DEPTH,
        }
    }
}

/// The Tuning Tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TuningPreferences {
    /// Stop at the aim: once the aim is reached no fold is added, and the last is made
    /// shallower to land on it. Off, a pattern fills the stretch by hand, past the aim.
    pub clip_to_aim: bool,
}

impl Default for TuningPreferences {
    fn default() -> TuningPreferences {
        TuningPreferences { clip_to_aim: true }
    }
}

/// Layer inspection gestures.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LayerPreferences {
    /// Resting the pointer on a Layer chip solos it until the pointer leaves.
    pub hover_solo: bool,
}
impl Default for LayerPreferences {
    fn default() -> Self {
        Self { hover_solo: true }
    }
}

/// The Ratsnest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RatsnestPreferences {
    /// Smart Track Ends: a partly routed connection's line starts at the Track end, not
    /// at the nearest Pad. On by default; it can slow high-density boards.
    pub smart_track_ends: bool,
}

impl Default for RatsnestPreferences {
    fn default() -> RatsnestPreferences {
        RatsnestPreferences {
            smart_track_ends: true,
        }
    }
}

/// The board view's Preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BoardViewPreferences {
    /// How Net colours lie over copper under `F5`: `solid`, or `checker` (alternate
    /// cells, the Layer colour between).
    pub net_color_pattern: NetColorPattern,
    /// What copper shows when zoomed out under `F5`: the `net_color` stays, or the
    /// `layer_color` comes back.
    pub net_color_zoom_out: NetColorZoomOut,
    /// Layer sets the user saved, each a name and its Layers by kind and side (such as
    /// `copper_top`) and Mechanical Layers by name (`mechanical:Dimensions`), so a set
    /// applies to any board.
    pub layer_sets: Vec<SavedLayerSet>,
    /// How the Layer control shows on the canvas: a `swatch` at the top right (a chip
    /// of the active Layer, opening a list), or a `strip` of chips along the bottom.
    pub layer_control: LayerControl,
    /// Live hover: an outline around the Net under the cursor, `off`, `on`, or only
    /// while Shift is held (`shift_only`).
    pub live_hover: LiveHover,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LayerControl {
    #[default]
    Swatch,
    Strip,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LiveHover {
    Off,
    On,
    #[default]
    ShiftOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetColorPattern {
    #[default]
    Solid,
    Checker,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetColorZoomOut {
    #[default]
    NetColor,
    LayerColor,
}

/// A user-saved Layer set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SavedLayerSet {
    pub name: String,
    /// The Layers shown, by kind and side, such as `copper_top` or `board_outline`, and
    /// Mechanical Layers by name, such as `mechanical:Dimensions`.
    pub layers: Vec<String>,
}

impl Default for Editing {
    fn default() -> Editing {
        Editing {
            default_units: Units::Mm,
            repeat_placement: true,
            electrical_snap: true,
            snap_distance: Length(reda_model::geom::Nm(8 * 25_400)),
            hotspots_off: BTreeSet::new(),
            default_grid: None,
            zone: ZonePreferences::default(),
            arc: ArcPreferences::default(),
            net_info: NetInfoPreferences::default(),
            route: RoutePreferences::default(),
            drag: DragPreferences::default(),
            ratsnest: RatsnestPreferences::default(),
            view: BoardViewPreferences::default(),
            view3d: View3dPreferences::default(),
            layer: LayerPreferences::default(),
            place: PlacePreferences::default(),
            signal_path: SignalPathPreferences::default(),
            tuning: TuningPreferences::default(),
            fanout: FanoutPreferences::default(),
            properties: PcbPropertiesPreferences::default(),
        }
    }
}

/// Placement: how Footprint moves behave.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PlacePreferences {
    /// What a Footprint move does at other Footprints (`R`): `ignore` (goes anywhere,
    /// overlaps in the violation colour), `avoid` (stops at the last position that keeps
    /// `courtyard_clearance`) or `push` (slides other unlocked Footprints out of the way,
    /// else acts as `avoid`). The Commands never read it: they take `obstacle_mode`.
    pub obstacle_mode: reda_pcb::place::ObstacleMode,
    /// The Ratsnest during a Footprint move (`N`): `breaks`, `hidden` or `pad_to_pad`.
    pub ratsnest_mode: reda_pcb::place::RatsnestMode,
    /// The router reconnects the Tracks of a moved Footprint on release (`Shift+R`; on).
    /// The Commands never read it: they take `reconnect`.
    pub reconnect: bool,
    /// One moved Footprint takes its relevant routing along: its fanouts, Tracks that end
    /// free and Tracks between its own Pads (`Shift+Tab` in the move changes what goes
    /// along; on). The Commands never read it: they take `move_with_routing`.
    pub move_with_routing: bool,
    /// The most Pads a Footprint that takes its relevant routing along has (2).
    pub move_routing_max_pads: u32,
}

impl Default for PlacePreferences {
    fn default() -> PlacePreferences {
        PlacePreferences {
            obstacle_mode: reda_pcb::place::ObstacleMode::Ignore,
            ratsnest_mode: reda_pcb::place::RatsnestMode::Breaks,
            reconnect: true,
            move_with_routing: true,
            move_routing_max_pads: 2,
        }
    }
}

/// Dragging Tracks. The drag Commands take
/// these as explicit values; the Tool passes them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DragPreferences {
    /// Angle keeping (on): a slid segment's neighbours keep their lines and angles. Off,
    /// the segment moves freely and its neighbours' ends follow.
    pub preserve_angle: bool,
    /// Keep Coupled (on; `Z` during a drag): a slid segment of a pair takes the partner
    /// it runs coupled with along at the same gap, and a dragged Via of a pair its paired
    /// Via.
    pub keep_coupled: bool,
}

impl Default for DragPreferences {
    fn default() -> DragPreferences {
        DragPreferences {
            preserve_angle: true,
            keep_coupled: true,
        }
    }
}

/// Interactive Routing: the Track Tool's values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RoutePreferences {
    /// What a route does at copper in its way (`Shift+R`): `push` (goes where the cursor
    /// leads and moves unlocked other-Net Tracks aside, walking round only what can't
    /// move), `hug_push` (walks round first, and pushes only where that finds no path),
    /// `walkaround` (goes round it at the rule clearance, on the shorter side), `stop`
    /// (clipped at the last clear point), `ignore` (goes anywhere, drawn in the violation
    /// colour), `auto` (the shorter of the push and the walk-around), `auto_multilayer`
    /// (as `auto`, and it also tries a Layer change through a Via) or `highlight` (goes
    /// anywhere and highlights what it breaks the rules with).
    pub obstacle_mode: reda_pcb::route::ObstacleMode,
    /// The obstacle modes `Shift+R` cycles and Properties offers, all seven at first. The
    /// mode in use can't be left out, and one stays.
    pub obstacle_modes: Vec<reda_pcb::route::ObstacleMode>,
    /// A push moves unlocked Vias and T-junctions too, each with the Tracks on it. Off, they
    /// stay, and the route goes round them.
    pub push_vias: bool,
    /// Where a route won't fit a gap at its width, it narrows to the Net's `min` through
    /// the gap and returns to its width past it; not in `stop` or `ignore`, and not on a
    /// Net with no `min`.
    pub auto_shrink: bool,
    /// The Track Tool passes the router its last result as a hint (`previous`): a pushed
    /// Track that can go round either side keeps the side it was on, so it does not flip
    /// as the cursor moves.
    pub follow_previous: bool,
    /// How strongly the route is smoothed (`S`): `off` (only overlaps and zero-length
    /// pieces are cleaned up), `weak` (needless corners go from what this click placed or
    /// pushed) or `strong` (it also shortens the route's earlier segments and pulls pushed
    /// neighbours back when room opens up).
    pub smoothing: reda_pcb::route::Smoothing,
    /// How strongly the neighbours a route pushes are smoothed: `off` (only overlaps and
    /// zero-length pieces are cleaned up), `weak` (needless corners go from what each click
    /// pushed) or `strong` (they are also pulled back toward where they were when room
    /// opens up).
    pub smoothing_neighbours: reda_pcb::route::Smoothing,
    /// How firmly smoothing keeps a Track's centred entry into a Pad: 0 (off) to 10. An
    /// entry already off-centre is never re-centred.
    pub pad_entry_stability: u8,
    /// The largest centreline radius a corner arc gets: in the arc Corner modes, and for
    /// Round Corners (`pcb.track.set_corners`). Each arc shrinks to fit its corner, down
    /// to half the Track width.
    pub arc_radius: Length,
    /// How the neighbours a push moves corner, where it touches them, and how a slid Track
    /// does (`/` in a slide): `45` (straight segments), `mixed` (straight against straight
    /// obstacles, arcs against curved ones) or `rounded` (an arc at every corner).
    pub hugging_style: reda_pcb::route::HuggingStyle,
    /// In the `mixed` Hugging Style, an arc of a radius under this many Track widths
    /// becomes straight segments. Zero means always arcs.
    pub min_arc_ratio: f64,
    /// A route started on a Track takes that Track's width.
    pub pickup_width: bool,
    /// Which of the Net's widths a route takes (`3`) on a Net that remembers none: `min`,
    /// `preferred` or `max`. With `remember_per_net` off it may hold `user`, the last
    /// chosen value; while that is on a stored `user` is read as `preferred`.
    pub width_mode: reda_pcb::route::WidthMode,
    /// Each Net remembers the width and drilled Via size its copper was last placed at
    /// from a typed or chosen value, and its next route starts there. Off, nothing is
    /// written to a Net or read from one, and `user` is the board's last chosen width.
    pub remember_per_net: bool,
    /// Which of a Differential Pair's widths the pair Tool takes (`3`): `min`,
    /// `preferred`, `max` or `user`, the width last typed this session. Apart from
    /// `width_mode`, so `3` in the pair Tool never changes the Track Tool's.
    pub pair_width_mode: reda_pcb::route::WidthMode,
    /// Which of a Differential Pair's gaps the pair Tool takes (`Shift+6`), the same way.
    pub pair_gap_mode: reda_pcb::route::WidthMode,
    /// Widths the width chooser (`Shift+W`) lists after the Net's own.
    pub favourite_widths: Vec<Length>,
    /// A route that joins two points already joined deletes the old path (`Shift+L`).
    pub loop_removal: bool,
    /// Loop removal takes dangling stubs on the old path too, unless they end in a Via.
    pub remove_antennas: bool,
    /// Loop removal takes an old path through Vias, with its Vias.
    pub remove_loops_through_vias: bool,
    /// Reaching a same-Net Pad, Via or Track ends the route (`Shift+A`). Off, a re-route
    /// can run along an existing path.
    pub auto_terminate: bool,
    /// Other-Net copper grown by its clearance, shaded while routing (`C`): `off`,
    /// `near` (within 5 mm of the cursor) or `all`.
    pub clearance_display: ClearanceDisplay,
    /// The length gauge (`Shift+M`): docked at the right end of the Routing Bar with a tag
    /// at the cursor, while the routed or dragged member has a `length` record or a
    /// Matched Group. Off, the Routing Bar gives its figures as text.
    pub show_gauge: bool,
    /// How a Layer change that needs several Vias is set out (`Shift+5`): `off` (every
    /// Via at the click, a Via Stack), `auto` (a Via Stack, split into Staggered Vias only
    /// where it would hold more Micro Vias than the `microvia_size` rule's `max_stack`) or
    /// `always` (every Via at a centre of its own, in a line ahead of the arriving
    /// Track, joined by short Tracks). A single Via is never staggered.
    pub via_stagger: reda_pcb::route::ViaStagger,
    /// Where the pair Tool puts its two Vias at a Layer change (`5`): `side_by_side`
    /// (across the pair) or `staggered` (one ahead of the other).
    pub pair_via_pattern: PairViaPattern,
    /// Where the Multi-Track Tool puts its Vias at a Layer change (`5`), one per Track:
    /// `side_by_side` (a row across the Bundle), `staggered` (every other Via a row
    /// ahead), `diagonal_left` (a row leaning left going ahead) or `diagonal_right`.
    pub bundle_via_pattern: BundleViaPattern,
    /// The pair Tool may pass its two Tracks either side of an obstacle it can't push.
    pub pair_split: bool,
    /// The Multi-Track Tool's spacing between neighbouring Tracks, edge to edge (`B`,
    /// `Shift+B`, `Mod+B`): `mode` `rule` or `user`, and the last `user` `value`.
    pub bundle_spacing: BundleSpacing,
}

/// Which clearance halos the Track Tool shades. Kept in `pcb.route.clearance_display`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClearanceDisplay {
    Off,
    /// Copper within 5 mm of the cursor.
    #[default]
    Near,
    All,
}

impl ClearanceDisplay {
    /// The value `C` goes to next.
    pub fn next(self) -> ClearanceDisplay {
        match self {
            ClearanceDisplay::Off => ClearanceDisplay::Near,
            ClearanceDisplay::Near => ClearanceDisplay::All,
            ClearanceDisplay::All => ClearanceDisplay::Off,
        }
    }
}

impl Default for RoutePreferences {
    fn default() -> RoutePreferences {
        RoutePreferences {
            obstacle_mode: reda_pcb::route::ObstacleMode::Push,
            obstacle_modes: reda_pcb::route::ObstacleMode::CYCLE.to_vec(),
            push_vias: true,
            auto_shrink: false,
            follow_previous: false,
            smoothing: reda_pcb::route::Smoothing::Strong,
            smoothing_neighbours: reda_pcb::route::Smoothing::Weak,
            pad_entry_stability: 5,
            arc_radius: Length(reda_pcb::route::ARC_RADIUS),
            hugging_style: reda_pcb::route::HuggingStyle::Mixed,
            min_arc_ratio: 1.0,
            pickup_width: true,
            width_mode: reda_pcb::route::WidthMode::Preferred,
            remember_per_net: true,
            pair_width_mode: reda_pcb::route::WidthMode::Preferred,
            pair_gap_mode: reda_pcb::route::WidthMode::Preferred,
            favourite_widths: Vec::new(),
            loop_removal: true,
            remove_antennas: true,
            remove_loops_through_vias: true,
            auto_terminate: true,
            clearance_display: ClearanceDisplay::Near,
            show_gauge: true,
            via_stagger: reda_pcb::route::ViaStagger::Auto,
            pair_via_pattern: PairViaPattern::SideBySide,
            bundle_via_pattern: BundleViaPattern::SideBySide,
            pair_split: false,
            bundle_spacing: BundleSpacing::default(),
        }
    }
}

impl RoutePreferences {
    /// The enabled obstacle modes: at least one, of the seven `Shift+R` cycles, and the
    /// mode in use among them (`highlight`, which is not in the cycle, excepted).
    fn check(&self) -> Result<(), (&'static str, String)> {
        use reda_pcb::route::ObstacleMode;
        const KEY: &str = "pcb.route.obstacle_modes";
        if self.pad_entry_stability > reda_pcb::route::MAX_PAD_ENTRY_STABILITY {
            return Err((
                "pcb.route.pad_entry_stability",
                format!("{} is not between 0 and 10", self.pad_entry_stability),
            ));
        }
        if self.arc_radius.0.0 <= 0 {
            return Err((
                "pcb.route.arc_radius",
                "the arc radius must be positive".to_owned(),
            ));
        }
        if self.obstacle_modes.is_empty() {
            return Err((KEY, "at least one obstacle mode stays enabled".to_owned()));
        }
        if self.obstacle_modes.contains(&ObstacleMode::Highlight) {
            return Err((
                KEY,
                "`highlight` is not one of the modes Shift+R cycles".to_owned(),
            ));
        }
        if self.obstacle_mode != ObstacleMode::Highlight
            && !self.obstacle_modes.contains(&self.obstacle_mode)
        {
            return Err((
                KEY,
                format!(
                    "the obstacle mode in use ({}) can't be disabled; choose another first",
                    serde_json::to_value(self.obstacle_mode)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default()
                ),
            ));
        }
        Ok(())
    }

    /// The enabled obstacle modes in the order `Shift+R` cycles them.
    pub fn enabled_obstacle_modes(&self) -> Vec<reda_pcb::route::ObstacleMode> {
        reda_pcb::route::ObstacleMode::CYCLE
            .into_iter()
            .filter(|m| self.obstacle_modes.contains(m))
            .collect()
    }

    /// The obstacle mode `Shift+R` goes to next, among the enabled ones.
    pub fn next_obstacle_mode(&self) -> reda_pcb::route::ObstacleMode {
        self.obstacle_mode.next_in(&self.obstacle_modes)
    }

    /// The loop-removal switches as `propose` and `commit` take them.
    pub fn loops(&self) -> reda_pcb::route::LoopOptions {
        reda_pcb::route::LoopOptions {
            enabled: self.loop_removal,
            antennas: self.remove_antennas,
            through_vias: self.remove_loops_through_vias,
        }
    }

    /// Every setting the routers read, as the routing Tools and the copper drags take them.
    pub fn settings(&self) -> reda_pcb::route::RouteSettings {
        reda_pcb::route::RouteSettings {
            mode: self.obstacle_mode,
            arc_radius: self.arc_radius.0,
            auto_terminate: self.auto_terminate,
            loops: self.loops(),
            auto_shrink: self.auto_shrink,
            smoothing: self.smoothing(),
            via_stagger: self.via_stagger,
            pair_split: self.pair_split,
        }
    }

    /// The smoothing settings as `propose` takes them.
    pub fn smoothing(&self) -> reda_pcb::route::SmoothingOptions {
        reda_pcb::route::SmoothingOptions {
            route: self.smoothing,
            neighbours: self.smoothing_neighbours,
            pad_entry_stability: self.pad_entry_stability,
            push_vias: self.push_vias,
            hugging: reda_pcb::route::Hugging {
                style: self.hugging_style,
                min_arc_ratio: self.min_arc_ratio,
                arc_radius: self.arc_radius.0,
            },
        }
    }

    /// The width mode for a Net with nothing remembered: `pcb.route.width_mode`, with a
    /// stored `user` read as `preferred` while `remember_per_net` is on.
    pub fn width_mode(&self) -> reda_pcb::route::WidthMode {
        use reda_pcb::route::WidthMode;
        match self.width_mode {
            WidthMode::User if self.remember_per_net => WidthMode::Preferred,
            mode => mode,
        }
    }

    /// The favourite widths in nm.
    pub fn favourites(&self) -> Vec<reda_model::geom::Nm> {
        self.favourite_widths.iter().map(|l| l.0).collect()
    }
}

/// The Net block of Track Properties.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct NetInfoPreferences {
    /// The temperature rise in °C the estimated maximum current of a Track allows
    /// (IPC-2221). REDA's own default is 10 °C.
    pub delta_t: f64,
}

impl Default for NetInfoPreferences {
    fn default() -> NetInfoPreferences {
        NetInfoPreferences {
            delta_t: reda_pcb::net_info::DEFAULT_DELTA_T,
        }
    }
}

/// Zone settings of the PCB editor.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ZonePreferences {
    /// When Zones refill on their own: `after_edit` (after each committed edit, in the
    /// background, the edited Zones and those depending on them) or `off` (only on
    /// Refill). Outputs and DRC refill stale Zones first either way.
    pub auto_refill: AutoRefill,
}

/// The arc Tool's options, as last set in Properties.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ArcPreferences {
    /// How the arc Tool places: `edge` (both ends, then a point it passes through),
    /// `center` (the centre, the start, then the end's direction) or `circle` (the
    /// centre, then a point on it). All store arcs.
    pub mode: ArcToolMode,
}

/// How the arc Tool places.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ArcToolMode {
    /// Both ends, then a point the arc passes through.
    #[default]
    Edge,
    /// The centre, the start (which sets the radius), then the end's direction,
    /// counter-clockwise from the start.
    Center,
    /// The centre, then a point on the circle: a full circle, stored as two half arcs.
    Circle,
}

/// How the Keepout Tool draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeepoutToolShape {
    /// A click per corner; a click on the first, or Enter, closes it.
    #[default]
    Polygon,
    /// Two corners.
    Rectangle,
    /// The centre, then a point on the edge.
    Circle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AutoRefill {
    /// Refill stale Zones in the background after each committed edit.
    #[default]
    AfterEdit,
    /// Refill only when asked.
    Off,
}

/// Editing settings for Schematic Sheets: those of every Document type, and how names
/// are drawn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SchematicEditing {
    /// The units new values are shown and typed in.
    pub default_units: Units,
    /// Keep placing copies of an object until the placement is cancelled.
    pub repeat_placement: bool,
    /// The default object snap mode: on, new views snap to Hotspots (Pin ends, Wire
    /// ends and the like) within the grid preset's Electrical Range; off, they start
    /// with object snap Off.
    pub electrical_snap: bool,
    /// The Hotspot kinds new views leave out of the checklist: `pin_end`, `wire_end`,
    /// `wire_vertex`, `wire` (anywhere along a Wire), `port_anchor` and `label_anchor`.
    pub hotspots_off: BTreeSet<Hotspot>,
    /// The snap-grid preset new views start on, such as `50mil` or `0.5mm`; unset, or
    /// not one of the presets, is the schematic default.
    pub default_grid: Option<Length>,
    /// Single '\' Negation: a leading backslash draws an overbar over a whole Net Label,
    /// Port or Power Port name, as in `\RESET`. Off, a leading backslash has no effect and
    /// isn't drawn. Only how names are drawn changes, never the names.
    pub single_negation: bool,
    /// Display Cross-Overs: a Wire hops over each Wire it crosses without connecting, in
    /// a small bridge. Canvas only: it never reaches the PDF.
    pub display_cross_overs: bool,
    /// Port Cross References Sheet Style (`none`, `name` or `number`), used by Projects
    /// that follow the Preferences for cross-references.
    pub cross_reference_sheet_style: SheetStyle,
    /// Port Cross References Location Style (`none`, `zone` or `xy`), used by Projects
    /// that follow the Preferences for cross-references.
    pub cross_reference_location_style: LocationStyle,
    /// Optimize Wires: overlapping collinear Wires merge, and so do collinear Wires
    /// meeting end to end with nothing else at that point; collinear vertices inside a
    /// Wire are removed. Off, Wires stay as drawn.
    pub optimize_wires: bool,
    /// Components Cut Wires (needs Optimize Wires): a Component dropped with two or more
    /// Pins on one straight stretch of a Wire cuts out the pieces between them, so the
    /// part isn't shorted. Off, the Pins connect and the part may be shorted.
    pub components_cut_wires: bool,
    /// Break Wires At Autojunctions: a Wire splits at each Junction on its interior. Off,
    /// it stays one Wire through the Junction.
    pub break_wires_at_autojunctions: bool,
    /// Convert Cross-Junctions: a Wire that would make a 4-way is offset into two
    /// adjacent 3-ways, one snap grid apart. Off, the 4-way stays as drawn.
    pub convert_cross_junctions: bool,
    /// How a multi-Unit Component's Unit is written after its Designator, from the
    /// Unit's position in the Symbol: `alpha` (`U1A`) or `numeric` (`U1:1`). Only the
    /// drawing changes, never the Designator.
    pub unit_suffix: reda_model::UnitSuffix,
    /// How far repeat placement steps a trailing number in the next name.
    pub auto_increment: AutoIncrement,
    /// The Break Wire Tool's Cutting Length and Display Preferences. The Tool writes its
    /// changes straight back here.
    pub break_wire: BreakWirePreferences,
    /// Clipboard Reference: cut and copy ask for a click on the reference point a paste
    /// then holds. Off, it is the lower-left corner of what was copied.
    pub clipboard_reference: bool,
    /// In-Place Editing: F2 or a slow second click edits a name, Designator, value,
    /// visible field or free text on the canvas.
    pub in_place_editing: bool,
    /// Display When Dragging: a drag or move shows the Junctions it would make and a chip
    /// by the cursor saying whether Nets would change ("joins GND and VCC").
    pub display_when_dragging: bool,
}

/// The Break Wire Tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BreakWirePreferences {
    /// Cutting Length (Space cycles it in the Tool): `segment` (Snap To Segment, the
    /// whole segment), `grid_multiple` (Snap Grid Size Multiple) or `fixed` (Fixed
    /// Length). The cutter shrinks to fit a shorter segment.
    pub cutting_length: CuttingLength,
    /// How many snap grids long the cut is with `grid_multiple`: 2 to 10.
    pub grid_multiple: u32,
    /// How long the cut is with `fixed`: 10 default units of 10 mil (100 mil) at first.
    pub fixed_length: Length,
    /// Show Cutter Box: `never`, `always` or `on_wire` (only while over a Wire).
    pub show_cutter_box: BreakWireShow,
    /// Show Extremity Markers at the cut's two ends: `never`, `always` or `on_wire`.
    /// With both Never, the part to be cut is highlighted instead.
    pub show_extremity_markers: BreakWireShow,
}

impl Default for BreakWirePreferences {
    fn default() -> BreakWirePreferences {
        BreakWirePreferences {
            cutting_length: CuttingLength::Segment,
            grid_multiple: 2,
            fixed_length: Length(reda_model::geom::Nm(254_000 * 10)),
            show_cutter_box: BreakWireShow::Always,
            show_extremity_markers: BreakWireShow::Always,
        }
    }
}

impl BreakWirePreferences {
    /// The fewest and most snap grids a `grid_multiple` cut is long.
    pub const GRID_MULTIPLES: std::ops::RangeInclusive<u32> = 2..=10;

    /// How long a gap the Tool cuts on a sheet whose snap grid is `grid`: `None` for the
    /// whole segment.
    pub fn length(&self, grid: reda_model::geom::Nm) -> Option<reda_model::geom::Nm> {
        match self.cutting_length {
            CuttingLength::Segment => None,
            CuttingLength::GridMultiple => Some(grid * i64::from(self.grid_multiple)),
            CuttingLength::Fixed => Some(self.fixed_length.0),
        }
    }
}

/// The Break Wire Tool's Cutting Length.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CuttingLength {
    /// Snap To Segment: the whole segment.
    #[default]
    Segment,
    /// Snap Grid Size Multiple.
    GridMultiple,
    /// Fixed Length.
    Fixed,
}

impl CuttingLength {
    /// The next one, as Space cycles them in the Tool.
    pub fn next(self) -> CuttingLength {
        match self {
            CuttingLength::Segment => CuttingLength::GridMultiple,
            CuttingLength::GridMultiple => CuttingLength::Fixed,
            CuttingLength::Fixed => CuttingLength::Segment,
        }
    }
}

/// When the Break Wire Tool draws its cutter box or extremity markers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BreakWireShow {
    Never,
    #[default]
    Always,
    /// Only while the cursor is over a Wire.
    OnWire,
}

/// The steps of Auto-increment. Only a trailing number steps, keeping its padding; a
/// negative step counts down and stops at 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AutoIncrement {
    /// The step for Designators, Net Labels and Ports.
    pub primary: i64,
    /// The step for Pin names in the Symbol editor.
    pub secondary: i64,
}

impl Default for AutoIncrement {
    fn default() -> AutoIncrement {
        AutoIncrement {
            primary: 1,
            secondary: 1,
        }
    }
}

impl Default for SchematicEditing {
    fn default() -> SchematicEditing {
        let Editing {
            default_units,
            repeat_placement,
            electrical_snap,
            snap_distance: _,
            hotspots_off: _,
            default_grid,
            zone: _,
            arc: _,
            net_info: _,
            route: _,
            drag: _,
            ratsnest: _,
            view: _,
            view3d: _,
            layer: _,
            place: _,
            signal_path: _,
            tuning: _,
            fanout: _,
            properties: _,
        } = Editing::default();
        SchematicEditing {
            default_units,
            repeat_placement,
            electrical_snap,
            hotspots_off: BTreeSet::new(),
            default_grid,
            single_negation: false,
            display_cross_overs: false,
            cross_reference_sheet_style: CrossReferenceStyles::DEFAULT.sheet,
            cross_reference_location_style: CrossReferenceStyles::DEFAULT.location,
            optimize_wires: true,
            components_cut_wires: true,
            break_wires_at_autojunctions: true,
            convert_cross_junctions: true,
            unit_suffix: reda_model::UnitSuffix::Alpha,
            auto_increment: AutoIncrement::default(),
            break_wire: BreakWirePreferences::default(),
            clipboard_reference: false,
            in_place_editing: true,
            display_when_dragging: true,
        }
    }
}

impl SchematicEditing {
    /// The cross-reference styles a Project that follows the Preferences uses.
    pub fn cross_reference_styles(&self) -> CrossReferenceStyles {
        CrossReferenceStyles {
            sheet: self.cross_reference_sheet_style,
            location: self.cross_reference_location_style,
        }
    }

    /// The `wiring` parameter the app passes to schematic edit Commands: these four
    /// Preferences, with the sheet's snap grid `snap_grid`.
    pub fn wiring(&self, snap_grid: reda_model::geom::Nm) -> reda_schematic::Wiring {
        reda_schematic::Wiring {
            optimize_wires: self.optimize_wires,
            components_cut_wires: self.components_cut_wires,
            break_wires_at_autojunctions: self.break_wires_at_autojunctions,
            convert_cross_junctions: self.convert_cross_junctions,
            snap_grid: Length(snap_grid),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Units {
    Mm,
    Mil,
}

/// How check results show on the canvas.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Checks {
    /// The most Violation markers drawn on one canvas; the rest are counted as "not
    /// shown". Every Violation is still detected and listed.
    pub max_markers: u32,
    /// How an overlay colours an offending object.
    pub overlay_style: OverlayStyle,
    /// What an overlay does when the object is too small on screen for its pattern.
    pub overlay_zoomed_out: OverlayZoomedOut,
    /// Per check: whether its Violations get a detail marker and an overlay. It changes
    /// only what is drawn, never what is detected.
    pub display: CheckDisplays,
}

impl Default for Checks {
    fn default() -> Checks {
        Checks {
            max_markers: 500,
            overlay_style: OverlayStyle::default(),
            overlay_zoomed_out: OverlayZoomedOut::default(),
            display: CheckDisplays::default(),
        }
    }
}

/// Display settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Display {
    /// The cursor drawn on the canvas.
    pub cursor: Cursor,
    /// How Layers other than the active one are drawn in a new view.
    pub inactive_layer_mode: InactiveLayerMode,
    /// Board Layer colours that replace the shipped ones, per theme.
    pub layer_colors: ThemeLayerColors,
    /// Group Tools on the Active Bar: groups whose button shows the last-used Tool in
    /// each, instead of the flat most-used Tools. Off by default.
    pub group_active_bar_tools: bool,
}

/// Board Layer colour overrides for each theme.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeLayerColors {
    /// With the dark theme.
    pub dark: LayerColors,
    /// With the light theme.
    pub light: LayerColors,
}

macro_rules! layer_colors {
    ($($(#[$doc:meta])* $name:ident,)*) => {
        /// A colour per Layer kind and side, written `#rrggbb`; unset keeps the shipped
        /// colour.
        #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        #[serde(default, deny_unknown_fields)]
        pub struct LayerColors {
            $($(#[$doc])* pub $name: Option<String>,)*
        }

        impl LayerColors {
            /// Every override set, as (key, colour), such as `("copper_top", "#ff8800")`.
            pub fn overrides(&self) -> Vec<(&'static str, &str)> {
                let mut out = Vec::new();
                $(if let Some(c) = &self.$name {
                    out.push((stringify!($name), c.as_str()));
                })*
                out
            }
        }
    };
}

layer_colors! {
    /// Top Copper.
    copper_top,
    /// Bottom Copper.
    copper_bottom,
    // Inner copper overrides, one per physical position.
    /// Inner copper L2.
    inner_1,
    /// Inner copper L3.
    inner_2,
    /// Inner copper L4.
    inner_3,
    /// Inner copper L5.
    inner_4,
    /// Inner copper L6.
    inner_5,
    /// Inner copper L7.
    inner_6,
    /// Inner copper L8.
    inner_7,
    /// Inner copper L9.
    inner_8,
    /// Inner copper L10.
    inner_9,
    /// Inner copper L11.
    inner_10,
    /// Inner copper L12.
    inner_11,
    /// Inner copper L13.
    inner_12,
    /// Inner copper L14.
    inner_13,
    /// Inner copper L15.
    inner_14,
    /// Inner copper L16.
    inner_15,
    /// Inner copper L17.
    inner_16,
    /// Inner copper L18.
    inner_17,
    /// Inner copper L19.
    inner_18,
    /// Inner copper L20.
    inner_19,
    /// Inner copper L21.
    inner_20,
    /// Inner copper L22.
    inner_21,
    /// Inner copper L23.
    inner_22,
    /// Inner copper L24.
    inner_23,
    /// Inner copper L25.
    inner_24,
    /// Inner copper L26.
    inner_25,
    /// Inner copper L27.
    inner_26,
    /// Inner copper L28.
    inner_27,
    /// Inner copper L29.
    inner_28,
    /// Inner copper L30.
    inner_29,
    /// Inner copper L31.
    inner_30,
    /// Top Silkscreen.
    silkscreen_top,
    /// Bottom Silkscreen.
    silkscreen_bottom,
    /// Top Solder Mask.
    solder_mask_top,
    /// Bottom Solder Mask.
    solder_mask_bottom,
    /// Top Paste.
    paste_top,
    /// Bottom Paste.
    paste_bottom,
    /// Top Courtyard.
    courtyard_top,
    /// Bottom Courtyard.
    courtyard_bottom,
    /// Top Assembly.
    assembly_top,
    /// Bottom Assembly.
    assembly_bottom,
    /// The Board Outline.
    board_outline,
    /// Every Mechanical Layer.
    mechanical,
}

/// Whether `text` is a colour written `#rrggbb`.
pub fn is_hex_color(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].chars().all(|c| c.is_ascii_hexdigit())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Cursor {
    /// A small crosshair.
    #[default]
    Small,
    /// A crosshair across the whole canvas.
    FullScreen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InactiveLayerMode {
    #[default]
    Normal,
    Dimmed,
    Hidden,
}

/// The user's Libraries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Libraries {
    /// Folders of user Libraries.
    pub paths: Vec<String>,
    /// User Library folders, as listed in `paths`, whose Active checkbox is off: they are
    /// not scanned or searched, so Components placed from them read Source Missing.
    pub inactive: Vec<String>,
    /// Whether the Starter Library is active: scanned and searched.
    pub starter_active: bool,
    /// Whether the Library collection is active: the one that ships with REDA, or your own
    /// in its place (`library.collection.install`).
    pub collection_active: bool,
    /// How the Library check reports each of its checks: Error, Warning or Off. It never
    /// blocks a save.
    pub severities: reda_model::LibrarySeverities,
}

impl Default for Libraries {
    fn default() -> Libraries {
        Libraries {
            paths: vec![],
            inactive: vec![],
            starter_active: true,
            collection_active: true,
            severities: reda_model::LibrarySeverities::default(),
        }
    }
}

impl Libraries {
    /// The user Library folders whose Active checkbox is on, in the listed order.
    pub fn active_paths(&self) -> impl Iterator<Item = &String> {
        self.paths.iter().filter(|p| !self.inactive.contains(p))
    }
}

/// Import part.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Import {
    /// The folder of your KiCad 3D model library. Import part resolves a KiCad
    /// footprint's `${KICAD6_3DMODEL_DIR}` … `${KICAD10_3DMODEL_DIR}` and `${KISYS3DMOD}`
    /// to it; the Model is embedded, so the path is never stored. Found in KiCad's
    /// standard install folders by default; blank when none was found.
    pub kicad_3d_models_dir: String,
}

impl Default for Import {
    fn default() -> Import {
        Import {
            kicad_3d_models_dir: kicad::detect()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        }
    }
}

/// Cross-select: what
/// selecting on one side does on the other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CrossSelect {
    /// Dim everything else on the side the cross-selected objects are on.
    pub dim: bool,
    /// Zoom the other side's canvas to the cross-selected objects.
    pub zoom: bool,
    /// Focus the other Document when its canvas is visible.
    pub focus: bool,
    /// Reposition: picking a Unit attaches its Footprint to the PCB cursor when the PCB
    /// canvas is visible. Locked Footprints are skipped.
    pub reposition: bool,
}

impl Default for CrossSelect {
    fn default() -> CrossSelect {
        CrossSelect {
            dim: true,
            zoom: false,
            focus: true,
            reposition: false,
        }
    }
}

/// The agent bridge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Agents {
    /// Let agents connect to this instance through the control port.
    pub bridge: bool,
}

impl Default for Agents {
    fn default() -> Agents {
        Agents { bridge: true }
    }
}

/// Keyboard shortcuts. The bindings themselves live in `keymap.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Keymap {
    /// The Keymap the user's bindings are laid over.
    pub base: KeymapBase,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeymapBase {
    #[default]
    Reda,
}

impl Preferences {
    /// Range rules serde cannot express. Returns the offending key and why.
    fn check(&self) -> Result<(), (&'static str, String)> {
        let scale = self.general.ui_scale;
        if !UI_SCALES.iter().any(|s| (s - scale).abs() < 1e-9) {
            return Err((
                "general.ui_scale",
                format!("{scale} is not a UI scale step (0.75, 0.85, 1, 1.15, 1.25, 1.5 or 2)"),
            ));
        }
        let size = self.general.text_size;
        if !TEXT_SIZES.contains(&size) {
            return Err((
                "general.text_size",
                format!("{size} is not a text size from 11 to 16"),
            ));
        }
        for (key, font) in [
            ("general.ui_font", &self.general.ui_font),
            ("general.mono_font", &self.general.mono_font),
        ] {
            if font.as_ref().is_some_and(|f| f.trim().is_empty()) {
                return Err((
                    key,
                    "a font family needs a name; unset it for the bundled face".to_owned(),
                ));
            }
        }
        let multiple = self.schematic.break_wire.grid_multiple;
        if !BreakWirePreferences::GRID_MULTIPLES.contains(&multiple) {
            return Err((
                "schematic.break_wire.grid_multiple",
                format!("{multiple} is not between 2 and 10"),
            ));
        }
        if self.schematic.break_wire.fixed_length.0 <= reda_model::geom::Nm(0) {
            return Err((
                "schematic.break_wire.fixed_length",
                "the Fixed Length must be positive".to_owned(),
            ));
        }
        self.pcb.route.check()?;
        grid::check(&self.editing.grid, &self.editing.display_precision)?;
        self.canvas.wheel.check()?;
        self.pcb.view3d.check()?;
        self.defaults
            .check()
            .map_err(|(key, why)| ("defaults", format!("{key}: {why}")))?;
        let themes = &self.display.layer_colors;
        for (theme, colors) in [("dark", &themes.dark), ("light", &themes.light)] {
            for (_, color) in colors.overrides() {
                if !is_hex_color(color) {
                    return Err((
                        if theme == "dark" {
                            "display.layer_colors.dark"
                        } else {
                            "display.layer_colors.light"
                        },
                        format!("{color} is not a colour written #rrggbb"),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// The JSON schema (draft 2020-12) of [`Preferences`], for the Preferences dialog and
/// agents. It only changes with the build, so it is made once.
pub fn schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        serde_json::to_value(schemars::schema_for!(Preferences)).expect("schemas are JSON")
    })
}

/// Every Preference key, dotted (`schematic.repeat_placement`), in key order. Made once.
pub fn keys() -> Vec<String> {
    static KEYS: OnceLock<Vec<String>> = OnceLock::new();
    KEYS.get_or_init(leaf_keys).clone()
}

fn leaf_keys() -> Vec<String> {
    fn leaves(value: &Value, prefix: String, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (name, child) in map {
                    let key = if prefix.is_empty() {
                        name.clone()
                    } else {
                        format!("{prefix}.{name}")
                    };
                    leaves(child, key, out);
                }
            }
            _ => out.push(prefix),
        }
    }
    let defaults = serde_json::to_value(Preferences::default()).expect("Preferences serialise");
    let mut keys = Vec::new();
    leaves(&defaults, String::new(), &mut keys);
    keys
}

/// The schema's description of one dotted key, if it has one.
pub fn describe(key: &str) -> Option<String> {
    let schema = schema();
    let resolve = |node: &'static Value| -> &'static Value {
        match node["$ref"]
            .as_str()
            .and_then(|r| r.strip_prefix("#/$defs/"))
        {
            Some(name) => &schema["$defs"][name],
            None => node,
        }
    };
    let mut node = schema;
    for segment in key.split('.') {
        node = &resolve(node)["properties"][segment];
    }
    let own = node["description"].as_str().map(str::to_owned);
    own.or_else(|| resolve(node)["description"].as_str().map(str::to_owned))
}

/// The Library check severities of the session's user, reading the file now; the
/// defaults with no per-user folder.
pub fn library_severities(session: &reda_command::Session) -> reda_model::LibrarySeverities {
    current(session.user_dirs.as_ref()).libraries.severities
}

/// The Preferences for `dirs`, reading the file now. A front end with no per-user folder
/// uses the defaults.
pub fn current(dirs: Option<&UserDirs>) -> Preferences {
    dirs.map(|d| load(d).values).unwrap_or_default()
}
