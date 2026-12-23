//! The PCB Document: its Layers, Stackup ([`stackup`]), board setup (rules and DRC severities), Board Outline,
//! Board Cutouts, Net Classes, Nets, free text and graphics ([`graphics`]), and the
//! placed Footprints: a table of Footprint copies and the Footprint instances
//! ([`footprint`]) placed from them.
//!
//! Every type here is a row of the `.redapcb` file as well as an object kind; field order
//! is the on-disk key order. In the [`crate::Object`] enum they are wrapped in
//! [`InDocument`], which names the PCB Document they live in.

use std::collections::BTreeMap;

use reda_geom::{Nm, Vertex};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{BoardGrid, FootprintCopy, Guide, LocalGrid, Object, Severity, Uuid, Waiver};

mod copper;
mod diff_pair;
mod dimension;
mod footprint;
mod graphics;
mod matched_group;
mod placement;
pub mod plated;
mod rule_area;
mod rules;
mod signal_path;
mod stackup;
mod tuning_pattern;
mod zone;

pub use copper::{LayerSpan, Track, TrackGeometry, Via};
pub use diff_pair::{DiffPair, PairOrigin};
pub use dimension::{
    ArrowPosition, Dimension, DimensionEnd, DimensionFormat, DimensionTextPosition, DimensionUnits,
    Hotspot, HotspotRef,
};

pub use footprint::{
    FootprintInstance, FootprintTextRef, PadNet, PadRef, TextAutoposition, TextOverride,
};
pub use matched_group::{GroupMember, MatchedGroup, Member, MemberKind};
pub use placement::{FreePad, OutputOrigin};
pub use plated::{PlatedEdge, PlatedEdges};
pub use rule_area::{RuleArea, RuleAreaShape};
pub use rules::{
    ACUTE_ANGLE_MIN, AspectRatioLimit, Bounds, ConnectionTarget, ConnectionValue, DesignRule,
    HoleRuleValues, LayerGroup, LengthMax, MeasureBounds, MeasureMax, PortableClass, PortableGroup,
    PortableLayers, PortableRule, PortableSpan, RETURN_PATH_IGNORE_LENGTH, RuleField, RuleKind,
    RuleLayers, RuleScope, RuleSet, RuleValue, RuleValues, SilkMaskMode, TeardropField,
    TeardropKind, TeardropTarget, TeardropValues, ViaRuleValues,
};
pub use signal_path::{Hop, PadEnd, PathEnd, SignalPath, ViaEnd};
pub use stackup::{
    CopperEntry, DEFAULT_BOARD_THICKNESS, DEFAULT_COPPER, DEFAULT_FREQUENCY, DEFAULT_TOLERANCE,
    DielectricEntry, DielectricKind, ImpedanceProfile, NoSolution, ProfileKind, ProfileRow,
    ProfileSolve, Reachable, ResolvedEntry, RowFigures, RowSolved, SolderMask, SolderMasks,
    Stackup, StackupEntry, StackupInfo, StackupSeeds, StackupTotals, UnusedLayers, ViaDiameter,
    ViaType, ViaTypeName,
};
pub use tuning_pattern::{
    AccordionSettings, Amplitude, CornerStyle, PatternPartner, SawtoothSettings, TromboneSettings,
    TuningAim, TuningPattern, TuningSettings, TuningShape,
};

pub use graphics::{GraphicShape, HERSHEY_FONT, NOTO_SANS_FONT, PcbGraphic, PcbText};

pub use zone::{
    FillShape, Keepout, KeepoutRecord, KeepoutShape, KeepoutShapeKind, PourOver, Restriction,
    TeardropFill, TeardropLocation, Zone, ZoneCutout, ZoneFill, ZoneFills, ZoneNameScheme,
};

/// Which face of the board a sided Layer is on.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Top,
    Bottom,
}

/// What a Layer is for. Copper and the sided kinds come with a [`Side`].
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LayerKind {
    Copper,
    Silkscreen,
    SolderMask,
    Paste,
    Courtyard,
    Assembly,
    BoardOutline,
    // A user-owned Layer for drawings and notes that are not part of the manufactured
    // board, with a name and a Purpose. Not a doc comment, which would split the schema's
    // enum.
    Mechanical,
}

/// What a Mechanical Layer is for. It drives defaults and matching only, never a check,
/// an output or the 3D view. Free text belongs in the Layer's name.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// Anything; the default for a new Layer.
    #[default]
    General,
    /// Dimensions and their notes.
    Dimensions,
    /// Notes and drawings for the board maker.
    FabricationNotes,
    /// Notes and drawings for the assembler.
    AssemblyNotes,
    /// Things that are not this board: a host or mating board, an enclosure, a bracket.
    Reference,
}

impl Purpose {
    pub const ALL: [Purpose; 5] = [
        Purpose::General,
        Purpose::Dimensions,
        Purpose::FabricationNotes,
        Purpose::AssemblyNotes,
        Purpose::Reference,
    ];

    pub fn is_general(&self) -> bool {
        *self == Purpose::General
    }

    /// Its English name, which a new Layer with this Purpose takes as its own.
    pub fn title(self) -> &'static str {
        match self {
            Purpose::General => "General",
            Purpose::Dimensions => "Dimensions",
            Purpose::FabricationNotes => "Fabrication Notes",
            Purpose::AssemblyNotes => "Assembly Notes",
            Purpose::Reference => "Reference",
        }
    }
}

/// A Layer's `purpose` in the file: left out when general, so `general` is never read.
fn layer_purpose<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Purpose, D::Error> {
    match Purpose::deserialize(d)? {
        Purpose::General => Err(serde::de::Error::custom(
            "a general Layer leaves out `purpose` rather than writing general",
        )),
        purpose => Ok(purpose),
    }
}

fn layer_purpose_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "description": "A Mechanical Layer's Purpose; left out when general.",
        "type": "string",
        "enum": ["dimensions", "fabrication_notes", "assembly_notes", "reference"]
    })
}

/// How a copper Layer is used in the Stackup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CopperRole {
    #[default]
    Signal,
    Plane,
    Mixed,
}

impl CopperRole {
    fn is_signal(&self) -> bool {
        *self == Self::Signal
    }
}

/// One Layer. Objects name their Layer by UUID, never by position.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub uuid: Uuid,
    pub kind: LayerKind,
    /// The board face, for sided Layers; left out for the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    /// An inner copper Layer's user-supplied name, or a Mechanical Layer's name, which it
    /// must have and no other Mechanical Layer may share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A Mechanical Layer's Purpose; left out when general, and on every other kind.
    #[serde(
        default,
        skip_serializing_if = "Purpose::is_general",
        deserialize_with = "layer_purpose"
    )]
    #[schemars(schema_with = "layer_purpose_schema")]
    pub purpose: Purpose,
    /// The copper role. Signal is the implicit default.
    #[serde(default, skip_serializing_if = "CopperRole::is_signal")]
    pub role: CopperRole,
}

/// The PCB Document's Layers as one ordered list, top to bottom. A generic list, so more
/// copper Layers need no format change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayerSet {
    pub uuid: Uuid,
    pub layers: Vec<Layer>,
}

impl LayerSet {
    pub fn layer(&self, uuid: Uuid) -> Option<&Layer> {
        self.layers.iter().find(|l| l.uuid == uuid)
    }

    /// Copper position counted from the top, starting at one.
    pub fn copper_number(&self, id: Uuid) -> Option<usize> {
        self.layers
            .iter()
            .filter(|l| l.kind == LayerKind::Copper)
            .position(|l| l.uuid == id)
            .map(|i| i + 1)
    }

    /// The first Layer of this kind and side.
    pub fn find(&self, kind: LayerKind, side: Option<Side>) -> Option<&Layer> {
        self.layers
            .iter()
            .find(|l| l.kind == kind && l.side == side)
    }

    /// The first Mechanical Layer with `purpose` in Layer order: the one a default that
    /// needs a single Layer of that Purpose takes.
    pub fn first_with_purpose(&self, purpose: Purpose) -> Option<&Layer> {
        self.layers
            .iter()
            .find(|l| l.kind == LayerKind::Mechanical && l.purpose == purpose)
    }

    /// The name a new Mechanical Layer with `purpose` takes: the Purpose's own, numbered
    /// on a clash with another Mechanical Layer's ("Dimensions 2").
    pub fn new_mechanical_name(&self, purpose: Purpose) -> String {
        let taken = |name: &str| {
            self.layers
                .iter()
                .any(|l| l.kind == LayerKind::Mechanical && l.name.as_deref() == Some(name))
        };
        let title = purpose.title();
        if !taken(title) {
            return title.to_owned();
        }
        (2..)
            .map(|n| format!("{title} {n}"))
            .find(|name| !taken(name))
            .expect("an unbounded count of names")
    }

    /// Appends an unsided Mechanical Layer with `purpose`, named after it, as the last
    /// Mechanical Layer.
    pub fn push_mechanical(&mut self, uuid: Uuid, purpose: Purpose) {
        let name = self.new_mechanical_name(purpose);
        self.layers.push(Layer {
            uuid,
            kind: LayerKind::Mechanical,
            side: None,
            name: Some(name),
            purpose,
            role: CopperRole::Signal,
        });
    }
}

crate::check::severities! {
    /// One DRC check, named as in [`DrcSeverities`].
    enum DrcCheck;
    /// The severity of every DRC check, stored next to the rules. A check left out has its
    /// default.
    #[serde(default)]
    struct DrcSeverities;
    /// Clearance between copper of different Nets.
    clearance => Clearance = Error,
    /// Different Nets touching.
    short_circuit => ShortCircuit = Error,
    /// Pads with different numbers touching on a Part that isn't a Net Tie.
    shorted_copper => ShortedCopper = Error,
    /// A Net Tie's Footprint that isn't a valid tie.
    net_tie_not_joined => NetTieNotJoined = Error,
    /// A Track narrower than the minimum or wider than the maximum.
    track_width => TrackWidth = Error,
    /// A Differential Pair whose longer Net runs uncoupled further than the `diff_pair`
    /// `uncoupled_length` maximum.
    diff_pair_uncoupled => DiffPairUncoupled = Error,
    /// A Differential Pair whose two Nets' Signal Lengths (or delays) differ by more than
    /// the `diff_pair` `skew` maximum.
    diff_pair_skew => DiffPairSkew = Error,
    /// A Signal Path whose end Pad or hop Component is gone, whose end Via was deleted, or
    /// whose hop has both Pads on one Net. The path is kept for repair.
    broken_signal_path => BrokenSignalPath = Warning,
    /// A Signal Path, pair or Net whose Signal Length (or delay) is outside a `length`
    /// record's `min` or `max`.
    length => Length = Error,
    /// A member of a Matched Group outside the group's tolerance of its reference.
    matched_length => MatchedLength = Error,
    /// A Net with more than two Pads that a `length` record covers or a Matched Group
    /// lists: it has no Signal Length, so a Signal Path should be made over it.
    length_unmeasured => LengthUnmeasured = Warning,
    /// An end Pad with a `package_length` but no `package_delay` that a rule in time
    /// covers: its delay leaves the package out.
    package_delay_missing => PackageDelayMissing = Warning,
    /// A Track of a Net whose `track_width` or `diff_pair` record names an Impedance
    /// Profile, on a Layer where that profile's row is not included or has no solution.
    impedance_uncovered => ImpedanceUncovered = Warning,
    /// A Track covered by a `return_path` record whose outline, grown by `margin`, leaves
    /// the copper of a Reference Layer for at least `ignore_length` along the Track.
    return_path => ReturnPath = Error,
    /// A Via covered by a `return_path` record with `max_stitch_distance` whose Tracks on
    /// its two sides have different Reference Layers, with no Return Via on the reference
    /// copper's Net reaching both of them within that distance.
    return_via => ReturnVia = Warning,
    /// A Net or Signal Path covered by a `via_count` record with more Vias than its `max`.
    /// A Via Stack counts once.
    via_count => ViaCount = Error,
    /// Two Track segments of one Net meeting on one Layer at an angle below the
    /// `acute_angle` `min`, away from any Pad or Via of the Net.
    acute_angle => AcuteAngle = Warning,
    /// A Via diameter or hole outside the `via_size` range.
    via_size => ViaSize = Error,
    /// An unmatched Via span, a disallowed type, or a micro span longer than two copper intervals.
    via_span => ViaSpan = Error,
    /// A micro Via diameter or hole outside the configured size limits.
    microvia_size => MicroviaSize = Error,
    /// A Via whose depth divided by its drill diameter exceeds the limit.
    aspect_ratio => AspectRatio = Error,
    /// A Via Stack containing more micro Vias than the configured limit.
    max_stack => MaxStack = Error,
    /// A silkscreen stroke narrower than the minimum width.
    silk_width => SilkWidth = Warning,
    /// Silkscreen text shorter than the minimum height.
    silk_text_height => SilkTextHeight = Warning,
    /// A Pad, Free Pad or non-plated hole outside the `hole_size` range.
    hole_size => HoleSize = Error,
    /// An annular ring below the minimum.
    annular_ring => AnnularRing = Error,
    /// Holes closer than the minimum spacing.
    hole_to_hole => HoleToHole = Error,
    /// Copper too close to the Board Outline or a Board Cutout.
    edge_clearance => EdgeClearance = Error,
    /// A bevel or hard gold set in `edge_connector` on a board with no Edge Connector Pads.
    edge_connector_without_pads => EdgeConnectorWithoutPads = Warning,
    /// Plated Edges that meet at a vertex with different Nets: one piece of metal.
    plated_edge_nets_differ => PlatedEdgeNetsDiffer = Error,
    /// An Edge Connector Pad on a Plated Edge: the plating would short the fingers.
    edge_connector_on_plated_edge => EdgeConnectorOnPlatedEdge = Error,
    /// A Plated Edge with no Net: floating metal.
    plated_edge_without_net => PlatedEdgeWithoutNet = Warning,
    /// A Plated Edge that no copper of its Net touches on the outer Layers.
    plated_edge_unconnected => PlatedEdgeUnconnected = Warning,
    /// An object inside a Keepout that forbids it.
    keepout => Keepout = Error,
    /// A Footprint outside the Board Outline.
    footprint_outside_board => FootprintOutsideBoard = Error,
    /// A fitted Component taller than the `component_height` maximum for its side.
    component_height => ComponentHeight = Error,
    /// A fitted Component whose Footprint has no `height` while a height limit applies.
    height_unknown => HeightUnknown = Warning,
    /// Connections the Ratsnest still shows.
    unrouted => Unrouted = Error,
    /// Copper with no Net.
    copper_without_net => CopperWithoutNet = Warning,
    /// Tracks and Vias that end unconnected, ignoring stubs up to the `dangling`
    /// tolerance.
    dangling => Dangling = Warning,
    /// A Track end touching copper, with its centre outside that copper.
    poor_connection => PoorConnection = Warning,
    /// A Via inside an SMD Pad.
    via_under_smd => ViaUnderSmd = Warning,
    /// Courtyards closer than `courtyard_clearance`.
    courtyard_overlap => CourtyardOverlap = Warning,
    /// Silkscreen closer than `silk_to_mask` to exposed copper or a mask opening.
    silk_to_mask => SilkToMask = Warning,
    /// Silkscreen closer than `silk_to_edge` to the Board Outline or a Board Cutout.
    silk_to_edge => SilkToEdge = Warning,
    /// Health check: a Track whose ends coincide.
    zero_length_track => ZeroLengthTrack = Warning,
    /// Health check: a Track no longer than the `micro_segment` length.
    micro_segment => MicroSegment = Warning,
    /// Health check: Tracks or Vias that repeat one another exactly.
    duplicate_copper => DuplicateCopper = Warning,
    /// Health check: a Zone whose outline encloses no area.
    zero_area_zone => ZeroAreaZone = Warning,
    /// A kept piece of fill touching no copper of its Net, above the `dead_copper` area.
    dead_copper => DeadCopper = Warning,
    /// A Zone with a Net and nothing left to fill.
    empty_zone => EmptyZone = Warning,
    /// A shelved Zone, whose copper outputs leave out.
    shelved_zone => ShelvedZone = Warning,
    /// The PCB out of sync with the schematic.
    out_of_sync => OutOfSync = Warning,
    /// A negative mask or paste expansion leaves no opening.
    opening_collapsed => OpeningCollapsed = Warning,
    /// A rule record with a blocking problem, which only a hand edit or a merge can cause.
    rule_invalid => RuleInvalid = Error,
    /// A rule that allows less than a Fab Preset limit.
    rule_outside_preset => RuleOutsidePreset = Warning,
}

impl DrcCheck {
    /// The health checks: data that passes the other checks but harms outputs. Only they
    /// run when a board opens, and `drc.fix` removes what they find.
    pub const HEALTH: [DrcCheck; 4] = [
        DrcCheck::ZeroLengthTrack,
        DrcCheck::MicroSegment,
        DrcCheck::DuplicateCopper,
        DrcCheck::ZeroAreaZone,
    ];

    /// Whether it is one of the [health checks](Self::HEALTH).
    pub fn is_health(self) -> bool {
        DrcCheck::HEALTH.contains(&self)
    }
}

/// The board's own settings: its DRC severities, Zone naming and Fab Notes text. The design rules are records of their
/// own ([`DesignRule`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BoardSetup {
    pub uuid: Uuid,
    pub severities: DrcSeverities,
    /// How Zones with no typed name are named.
    #[serde(default, skip_serializing_if = "ZoneNameScheme::is_default")]
    pub zone_name_scheme: ZoneNameScheme,
    /// Free text for the fab, copied into the Fab Notes; left out when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fab_notes: Option<String>,
    /// What the fab does to the card edge; left out when unset. Whether the board has an
    /// edge connector is not stored: any Edge Connector Pad makes one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_connector: Option<EdgeConnector>,
}

/// The board's `edge_connector` property: the bevel ground on the card edge and selective
/// hard gold on the Edge Connector Pads. The board finish is unchanged by it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EdgeConnector {
    /// The bevel; left out for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bevel: Option<EdgeBevel>,
    /// Selective hard gold on the Edge Connector Pads only; left out when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hard_gold: bool,
}

/// The chamfer ground on the card edge so it enters its slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EdgeBevel {
    /// The bevel angle; between 0° and 90°, exclusive.
    pub angle: reda_geom::Millideg,
    /// How far the bevel reaches in from the edge; positive.
    pub depth: Nm,
}

impl EdgeBevel {
    /// What is wrong with it, as a field (`/angle` or `/depth`) and a reason.
    pub fn problem(&self) -> Option<(&'static str, &'static str)> {
        if self.angle.0 <= 0 || self.angle.0 >= 90_000 {
            return Some(("/angle", "the bevel angle must be between 0° and 90°"));
        }
        if self.depth <= Nm::ZERO {
            return Some(("/depth", "the bevel depth must be positive"));
        }
        None
    }
}

/// The closed shape of the board's physical edge. The file stores each vertex with the
/// mark of its Plated Edge, if any.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(from = "plated::ContourRow", into = "plated::ContourRow")]
pub struct BoardOutline {
    pub uuid: Uuid,
    /// Locked against geometry changes; left out when false.
    pub locked: bool,
    /// The contour, counter-clockwise or not; the last vertex joins the first.
    pub vertices: Vec<Vertex>,
    /// The Plated Edges, by the index of the vertex that starts each.
    pub plated: PlatedEdges,
}

/// A closed shape inside the Board Outline where board material is removed. The file
/// stores each vertex with the mark of its Plated Edge, if any.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(from = "plated::ContourRow", into = "plated::ContourRow")]
pub struct BoardCutout {
    pub uuid: Uuid,
    /// Locked against geometry changes; left out when false.
    pub locked: bool,
    /// The contour; the last vertex joins the first.
    pub vertices: Vec<Vertex>,
    /// The Plated Edges, by the index of the vertex that starts each.
    pub plated: PlatedEdges,
}

macro_rules! contour_rows {
    ($($kind:ident),*) => {$(
        impl From<plated::ContourRow> for $kind {
            fn from(row: plated::ContourRow) -> $kind {
                let (vertices, plated) = plated::split(&row.vertices);
                $kind {
                    uuid: row.uuid,
                    locked: row.locked,
                    vertices,
                    plated,
                }
            }
        }

        impl From<$kind> for plated::ContourRow {
            fn from(contour: $kind) -> plated::ContourRow {
                plated::ContourRow {
                    uuid: contour.uuid,
                    locked: contour.locked,
                    vertices: plated::join(&contour.vertices, &contour.plated),
                }
            }
        }

        impl $kind {
            /// A contour along `vertices` with no Plated Edges.
            pub fn new(uuid: Uuid, vertices: Vec<Vertex>) -> $kind {
                $kind {
                    uuid,
                    locked: false,
                    vertices,
                    plated: PlatedEdges::new(),
                }
            }
        }
    )*};
}

contour_rows!(BoardOutline, BoardCutout);

/// A named, ranked group of Nets that share design rules. Its values are the rule records
/// scoped to it. The Default Net Class is not stored: it is the board-wide records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetClass {
    pub uuid: Uuid,
    pub name: String,
    /// Its rank, unique on the board: 1 ranks highest. Where a Net's classes set the same
    /// value, the highest-ranked class wins; the Default Net Class ranks below them all.
    pub rank: u32,
}

/// A PCB Net: Pads, Tracks, Vias and Zones name it by UUID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Net {
    pub uuid: Uuid,
    pub name: String,
    /// The Net Classes it is in besides the Default Net Class, which every Net is in;
    /// left out when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub classes: Vec<Uuid>,
    /// Its colour as `#rrggbb`, for its Ratsnest lines (and its copper with Net colours
    /// on); left out when unset. No manufacturing output reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Whether a route that closes a loop on this Net removes the old path; left out when
    /// on. Off for power and ground Nets that need loops.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub loop_removal: bool,
    /// The Track width and drilled Via size the user last placed copper at on this Net,
    /// which its next route starts from; left out when empty. A routing default, never a
    /// rule: DRC does not read it.
    #[serde(default, skip_serializing_if = "NetRouting::is_empty")]
    pub routing: NetRouting,
}

impl Net {
    /// A Net with this name in no Net Class, with no colour, loop removal on and nothing
    /// remembered.
    pub fn new(uuid: Uuid, name: impl Into<String>) -> Net {
        Net {
            uuid,
            name: name.into(),
            classes: Vec::new(),
            color: None,
            loop_removal: true,
            routing: NetRouting::default(),
        }
    }
}

/// A Net's routing memory: one width for every
/// Layer and one size for drilled Vias. Each value is left out when empty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetRouting {
    /// The remembered Track width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<Nm>,
    /// The remembered size of a drilled (through, blind or buried) Via. A Micro Via always
    /// takes its Via Type's size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<RememberedVia>,
}

impl NetRouting {
    /// Whether nothing is remembered.
    pub fn is_empty(&self) -> bool {
        self.width.is_none() && self.via.is_none()
    }
}

/// A remembered drilled Via size: one copper diameter and the hole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RememberedVia {
    pub diameter: Nm,
    pub hole: Nm,
}

pub(crate) fn yes() -> bool {
    true
}

pub(crate) fn is_true(value: &bool) -> bool {
    *value
}

pub(crate) fn is_false(value: &bool) -> bool {
    !*value
}

/// An object stored in a Document, with the Document it lives in. The Document is not
/// serialised: object views and files say where an object is in their own way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct InDocument<T> {
    #[serde(skip)]
    pub document: Uuid,
    #[serde(flatten)]
    pub object: T,
}

impl<T> InDocument<T> {
    pub fn new(document: Uuid, object: T) -> InDocument<T> {
        InDocument { document, object }
    }
}

impl<T> std::ops::Deref for InDocument<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.object
    }
}

/// The body of a PCB Document: one UUID-keyed table per object kind.
///
/// A committed Project has exactly one [`LayerSet`], one [`Stackup`] and one [`BoardSetup`] here and at most
/// one [`BoardOutline`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcbDocument {
    pub uuid: Uuid,
    pub(crate) layer_sets: BTreeMap<Uuid, LayerSet>,
    pub(crate) setups: BTreeMap<Uuid, BoardSetup>,
    pub(crate) stackups: BTreeMap<Uuid, Stackup>,
    pub(crate) rules: BTreeMap<Uuid, DesignRule>,
    pub(crate) outlines: BTreeMap<Uuid, BoardOutline>,
    pub(crate) cutouts: BTreeMap<Uuid, BoardCutout>,
    pub(crate) net_classes: BTreeMap<Uuid, NetClass>,
    pub(crate) nets: BTreeMap<Uuid, Net>,
    pub(crate) diff_pairs: BTreeMap<Uuid, DiffPair>,
    pub(crate) signal_paths: BTreeMap<Uuid, SignalPath>,
    pub(crate) matched_groups: BTreeMap<Uuid, MatchedGroup>,
    pub(crate) texts: BTreeMap<Uuid, PcbText>,
    pub(crate) graphics: BTreeMap<Uuid, PcbGraphic>,
    pub(crate) dimensions: BTreeMap<Uuid, Dimension>,
    pub(crate) footprint_copies: BTreeMap<Uuid, FootprintCopy>,
    pub(crate) footprints: BTreeMap<Uuid, FootprintInstance>,
    pub(crate) tracks: BTreeMap<Uuid, Track>,
    pub(crate) vias: BTreeMap<Uuid, Via>,
    pub(crate) zones: BTreeMap<Uuid, Zone>,
    pub(crate) keepouts: BTreeMap<Uuid, Keepout>,
    pub(crate) rule_areas: BTreeMap<Uuid, RuleArea>,
    pub(crate) tuning_patterns: BTreeMap<Uuid, TuningPattern>,
    pub(crate) zone_cutouts: BTreeMap<Uuid, ZoneCutout>,
    pub(crate) free_pads: BTreeMap<Uuid, FreePad>,
    pub(crate) output_origins: BTreeMap<Uuid, OutputOrigin>,
    pub(crate) waivers: BTreeMap<Uuid, Waiver>,
    pub(crate) guides: BTreeMap<Uuid, Guide>,
    pub(crate) board_grids: BTreeMap<Uuid, BoardGrid>,
    pub(crate) local_grids: BTreeMap<Uuid, LocalGrid>,
}

impl PcbDocument {
    pub(crate) fn new(uuid: Uuid) -> PcbDocument {
        PcbDocument {
            uuid,
            layer_sets: BTreeMap::new(),
            setups: BTreeMap::new(),
            stackups: BTreeMap::new(),
            rules: BTreeMap::new(),
            outlines: BTreeMap::new(),
            cutouts: BTreeMap::new(),
            net_classes: BTreeMap::new(),
            nets: BTreeMap::new(),
            diff_pairs: BTreeMap::new(),
            signal_paths: BTreeMap::new(),
            matched_groups: BTreeMap::new(),
            texts: BTreeMap::new(),
            graphics: BTreeMap::new(),
            dimensions: BTreeMap::new(),
            footprint_copies: BTreeMap::new(),
            footprints: BTreeMap::new(),
            tracks: BTreeMap::new(),
            vias: BTreeMap::new(),
            zones: BTreeMap::new(),
            keepouts: BTreeMap::new(),
            rule_areas: BTreeMap::new(),
            tuning_patterns: BTreeMap::new(),
            zone_cutouts: BTreeMap::new(),
            free_pads: BTreeMap::new(),
            output_origins: BTreeMap::new(),
            waivers: BTreeMap::new(),
            guides: BTreeMap::new(),
            board_grids: BTreeMap::new(),
            local_grids: BTreeMap::new(),
        }
    }

    /// A copy that keeps only the Tracks, Vias, Free Pads, Footprint instances and Zones
    /// whose UUIDs `keep` takes, and every other object. For a check that needs only the
    /// copper round one place of a large board, such as fanout's DRC on its new copper.
    pub fn subset(&self, keep: impl Fn(Uuid) -> bool) -> PcbDocument {
        fn kept<T: Clone>(
            table: &BTreeMap<Uuid, T>,
            keep: &impl Fn(Uuid) -> bool,
        ) -> BTreeMap<Uuid, T> {
            (table.iter())
                .filter(|(uuid, _)| keep(**uuid))
                .map(|(uuid, o)| (*uuid, o.clone()))
                .collect()
        }
        PcbDocument {
            footprints: kept(&self.footprints, &keep),
            tracks: kept(&self.tracks, &keep),
            vias: kept(&self.vias, &keep),
            zones: kept(&self.zones, &keep),
            free_pads: kept(&self.free_pads, &keep),
            ..self.without_copper()
        }
    }

    /// Every object but the Tracks, Vias, Free Pads, Footprint instances and Zones.
    fn without_copper(&self) -> PcbDocument {
        PcbDocument {
            footprints: BTreeMap::new(),
            tracks: BTreeMap::new(),
            vias: BTreeMap::new(),
            zones: BTreeMap::new(),
            free_pads: BTreeMap::new(),
            uuid: self.uuid,
            layer_sets: self.layer_sets.clone(),
            setups: self.setups.clone(),
            stackups: self.stackups.clone(),
            rules: self.rules.clone(),
            outlines: self.outlines.clone(),
            cutouts: self.cutouts.clone(),
            net_classes: self.net_classes.clone(),
            nets: self.nets.clone(),
            diff_pairs: self.diff_pairs.clone(),
            signal_paths: self.signal_paths.clone(),
            matched_groups: self.matched_groups.clone(),
            texts: self.texts.clone(),
            graphics: self.graphics.clone(),
            dimensions: self.dimensions.clone(),
            footprint_copies: self.footprint_copies.clone(),
            keepouts: self.keepouts.clone(),
            rule_areas: self.rule_areas.clone(),
            tuning_patterns: self.tuning_patterns.clone(),
            zone_cutouts: self.zone_cutouts.clone(),
            output_origins: self.output_origins.clone(),
            waivers: self.waivers.clone(),
            guides: self.guides.clone(),
            board_grids: self.board_grids.clone(),
            local_grids: self.local_grids.clone(),
        }
    }

    /// A copy that keeps, of the Tracks, Vias and Free Pads, only `uuids`, with `tracks`,
    /// `vias` and `free_pads` put in, each in place of the object of its UUID, and no Zones:
    /// the board round one place as a drag would leave it. `uuids` are looked up, so it
    /// does not read the rest of a large board's copper.
    pub fn subset_with(
        &self,
        uuids: impl IntoIterator<Item = Uuid>,
        tracks: impl IntoIterator<Item = Track>,
        vias: impl IntoIterator<Item = Via>,
        free_pads: impl IntoIterator<Item = FreePad>,
    ) -> PcbDocument {
        let mut out = self.without_copper();
        out.footprints = self.footprints.clone();
        for uuid in uuids {
            if let Some(t) = self.tracks.get(&uuid) {
                out.tracks.insert(uuid, t.clone());
            } else if let Some(v) = self.vias.get(&uuid) {
                out.vias.insert(uuid, v.clone());
            } else if let Some(p) = self.free_pads.get(&uuid) {
                out.free_pads.insert(uuid, p.clone());
            }
        }
        out.tracks.extend(tracks.into_iter().map(|t| (t.uuid, t)));
        out.vias.extend(vias.into_iter().map(|v| (v.uuid, v)));
        (out.free_pads).extend(free_pads.into_iter().map(|p| (p.uuid, p)));
        out
    }

    /// The Layers. Every committed PCB Document has them.
    pub fn layers(&self) -> &LayerSet {
        self.layer_sets
            .values()
            .next()
            .expect("a PCB Document has its Layers")
    }

    /// The DRC severities. Every committed PCB Document has them.
    pub fn setup(&self) -> &BoardSetup {
        self.setups
            .values()
            .next()
            .expect("a PCB Document has its board setup")
    }

    /// The Stackups: one in v0.1.
    pub fn stackups(&self) -> impl Iterator<Item = &Stackup> {
        self.stackups.values()
    }

    /// The Stackup. Every committed PCB Document has one.
    pub fn stackup(&self) -> &Stackup {
        self.stackups
            .values()
            .next()
            .expect("a PCB Document has its Stackup")
    }

    /// The design rule records, sorted by UUID.
    pub fn rules(&self) -> impl Iterator<Item = &DesignRule> {
        self.rules.values()
    }

    pub fn rule(&self, uuid: Uuid) -> Option<&DesignRule> {
        self.rules.get(&uuid)
    }

    /// The board-wide record of `kind`, where the board has one: every committed PCB
    /// Document has one of each kind but `return_path` ([`RuleKind::has_board_record`]).
    pub fn board_rule_of(&self, kind: RuleKind) -> Option<&DesignRule> {
        self.rules
            .values()
            .find(|r| r.kind == kind && r.scope.is_board_wide())
    }

    /// The board-wide record of `kind`. Every committed PCB Document has one per kind
    /// that [has one](RuleKind::has_board_record); asking for another kind panics.
    pub fn board_rule(&self, kind: RuleKind) -> &DesignRule {
        self.rules
            .values()
            .find(|r| r.kind == kind && r.scope.is_board_wide())
            .expect("a PCB Document has a board-wide record of every rule kind")
    }

    /// Net Class `class`'s record of `kind`, if it has one.
    pub fn class_rule(&self, kind: RuleKind, class: Uuid) -> Option<&DesignRule> {
        self.rules
            .values()
            .find(|r| r.kind == kind && r.scope == RuleScope::class(class))
    }

    /// The record of `kind` in `scope`, if there is one.
    pub fn scoped_rule(&self, kind: RuleKind, scope: &RuleScope) -> Option<&DesignRule> {
        self.rules
            .values()
            .find(|r| r.kind == kind && &r.scope == scope)
    }

    pub fn outline(&self) -> Option<&BoardOutline> {
        self.outlines.values().next()
    }

    pub fn cutouts(&self) -> impl Iterator<Item = &BoardCutout> {
        self.cutouts.values()
    }

    pub fn cutout(&self, uuid: Uuid) -> Option<&BoardCutout> {
        self.cutouts.get(&uuid)
    }

    pub fn net_classes(&self) -> impl Iterator<Item = &NetClass> {
        self.net_classes.values()
    }

    pub fn net_class(&self, uuid: Uuid) -> Option<&NetClass> {
        self.net_classes.get(&uuid)
    }

    /// The Net Class with this name, compared case-insensitively.
    pub fn net_class_named(&self, name: &str) -> Option<&NetClass> {
        let name = name.to_lowercase();
        self.net_classes
            .values()
            .find(|c| c.name.to_lowercase() == name)
    }

    pub fn nets(&self) -> impl Iterator<Item = &Net> {
        self.nets.values()
    }

    pub fn net(&self, uuid: Uuid) -> Option<&Net> {
        self.nets.get(&uuid)
    }

    /// The Differential Pairs, sorted by UUID.
    pub fn diff_pairs(&self) -> impl Iterator<Item = &DiffPair> {
        self.diff_pairs.values()
    }

    pub fn diff_pair(&self, uuid: Uuid) -> Option<&DiffPair> {
        self.diff_pairs.get(&uuid)
    }

    /// The Differential Pair named `name`, if any: names are unique on the board.
    pub fn diff_pair_named(&self, name: &str) -> Option<&DiffPair> {
        self.diff_pairs.values().find(|p| p.name == name)
    }

    /// The Differential Pair `net` is in, if any: a Net is in at most one.
    pub fn diff_pair_of_net(&self, net: Uuid) -> Option<&DiffPair> {
        self.diff_pairs.values().find(|p| p.has_net(net))
    }

    /// The Signal Paths, sorted by UUID.
    pub fn signal_paths(&self) -> impl Iterator<Item = &SignalPath> {
        self.signal_paths.values()
    }

    pub fn signal_path(&self, uuid: Uuid) -> Option<&SignalPath> {
        self.signal_paths.get(&uuid)
    }

    /// The Signal Path named `name`, if any: names are unique on the board.
    pub fn signal_path_named(&self, name: &str) -> Option<&SignalPath> {
        self.signal_paths.values().find(|p| p.name == name)
    }

    /// The Matched Groups, sorted by UUID.
    pub fn matched_groups(&self) -> impl Iterator<Item = &MatchedGroup> {
        self.matched_groups.values()
    }

    pub fn matched_group(&self, uuid: Uuid) -> Option<&MatchedGroup> {
        self.matched_groups.get(&uuid)
    }

    /// The Matched Group named `name`, if any: names are unique on the board.
    pub fn matched_group_named(&self, name: &str) -> Option<&MatchedGroup> {
        self.matched_groups.values().find(|g| g.name == name)
    }

    /// The groups `member` is in, sorted by UUID.
    pub fn groups_of(&self, member: Member) -> impl Iterator<Item = &MatchedGroup> {
        self.matched_groups.values().filter(move |g| g.has(member))
    }

    pub fn texts(&self) -> impl Iterator<Item = &PcbText> {
        self.texts.values()
    }

    pub fn text(&self, uuid: Uuid) -> Option<&PcbText> {
        self.texts.get(&uuid)
    }

    pub fn graphics(&self) -> impl Iterator<Item = &PcbGraphic> {
        self.graphics.values()
    }

    pub fn graphic(&self, uuid: Uuid) -> Option<&PcbGraphic> {
        self.graphics.get(&uuid)
    }

    /// The Dimensions, sorted by UUID.
    pub fn dimensions(&self) -> impl Iterator<Item = &Dimension> {
        self.dimensions.values()
    }

    pub fn dimension(&self, uuid: Uuid) -> Option<&Dimension> {
        self.dimensions.get(&uuid)
    }

    /// The part table: the copies of the Footprints in use, sorted by UUID.
    pub fn footprint_copies(&self) -> impl Iterator<Item = &FootprintCopy> {
        self.footprint_copies.values()
    }

    pub fn footprint_copy(&self, uuid: Uuid) -> Option<&FootprintCopy> {
        self.footprint_copies.get(&uuid)
    }

    /// The unedited copy of Library Footprint `footprint` with content hash `hash`.
    pub fn footprint_copy_for(&self, footprint: Uuid, hash: &str) -> Option<&FootprintCopy> {
        self.footprint_copies
            .values()
            .find(|c| c.footprint.uuid == footprint && c.hash == hash && c.edited_from.is_none())
    }

    /// The placed Footprint instances, sorted by UUID.
    pub fn footprints(&self) -> impl Iterator<Item = &FootprintInstance> {
        self.footprints.values()
    }

    pub fn footprint(&self, uuid: Uuid) -> Option<&FootprintInstance> {
        self.footprints.get(&uuid)
    }

    /// The Pads of every placed Footprint, as their copies hold them.
    fn placed_pads(&self) -> impl Iterator<Item = &crate::Pad> {
        self.footprints()
            .filter_map(|i| self.footprint_copy(i.footprint))
            .flat_map(|c| &c.footprint.pads)
    }

    /// Whether any placed Pad is an Edge Connector Pad: the board has an edge connector.
    pub fn has_edge_connector_pads(&self) -> bool {
        self.placed_pads()
            .any(|p| p.role == Some(crate::PadRole::EdgeConnector))
    }

    /// Whether any placed Pad or Free Pad is a Castellated Pad.
    pub fn has_castellated_pads(&self) -> bool {
        self.placed_pads().any(|p| p.castellated) || self.free_pads().any(|p| p.castellated)
    }

    /// The stored Pad of one instance, including any local Footprint edits.
    pub fn footprint_pad(&self, reference: PadRef) -> Option<&crate::Pad> {
        let instance = self.footprint(reference.footprint)?;
        let copy = self.footprint_copy(instance.footprint)?;
        copy.footprint
            .pads
            .iter()
            .find(|pad| pad.uuid == reference.pad)
    }

    /// The Tracks, sorted by UUID.
    pub fn tracks(&self) -> impl Iterator<Item = &Track> {
        self.tracks.values()
    }

    pub fn track(&self, uuid: Uuid) -> Option<&Track> {
        self.tracks.get(&uuid)
    }

    /// The Vias, sorted by UUID.
    pub fn vias(&self) -> impl Iterator<Item = &Via> {
        self.vias.values()
    }

    pub fn via(&self, uuid: Uuid) -> Option<&Via> {
        self.vias.get(&uuid)
    }

    /// The Zones, sorted by UUID.
    pub fn zones(&self) -> impl Iterator<Item = &Zone> {
        self.zones.values()
    }

    pub fn zone(&self, uuid: Uuid) -> Option<&Zone> {
        self.zones.get(&uuid)
    }

    /// The Keepouts, sorted by UUID.
    pub fn keepouts(&self) -> impl Iterator<Item = &Keepout> {
        self.keepouts.values()
    }

    pub fn keepout(&self, uuid: Uuid) -> Option<&Keepout> {
        self.keepouts.get(&uuid)
    }

    /// The Rule Areas, highest-ranked (rank 1) first.
    pub fn rule_areas(&self) -> impl Iterator<Item = &RuleArea> {
        let mut areas: Vec<&RuleArea> = self.rule_areas.values().collect();
        areas.sort_by_key(|a| (a.rank, a.uuid));
        areas.into_iter()
    }

    pub fn rule_area(&self, uuid: Uuid) -> Option<&RuleArea> {
        self.rule_areas.get(&uuid)
    }

    /// The Tuning Patterns, sorted by UUID.
    pub fn tuning_patterns(&self) -> impl Iterator<Item = &TuningPattern> {
        self.tuning_patterns.values()
    }

    pub fn tuning_pattern(&self, uuid: Uuid) -> Option<&TuningPattern> {
        self.tuning_patterns.get(&uuid)
    }

    /// The Tuning Pattern that owns Track `track`, if one does.
    pub fn pattern_of_track(&self, track: Uuid) -> Option<&TuningPattern> {
        self.tuning_patterns
            .values()
            .find(|p| p.all_segments().any(|s| *s == track))
    }

    /// The Rule Area named `name`, if any: names are unique on the board.
    pub fn rule_area_named(&self, name: &str) -> Option<&RuleArea> {
        self.rule_areas.values().find(|a| a.name == name)
    }

    /// The copper Layers `keepout` applies to, top to bottom: its own, or every copper
    /// Layer.
    pub fn keepout_layers(&self, keepout: &Keepout) -> Vec<Uuid> {
        self.copper_layers()
            .map(|l| l.uuid)
            .filter(|l| keepout.on_layer(*l))
            .collect()
    }

    /// The board sides `keepout` applies on: its copper Layer's side, both for every copper
    /// Layer, and none for an inner Layer. A Height Area limits the Components on these
    /// sides and is drawn on them in 3D.
    pub fn keepout_sides(&self, keepout: &Keepout) -> Vec<Side> {
        match keepout.layer {
            None => vec![Side::Top, Side::Bottom],
            Some(layer) => self
                .layers()
                .layer(layer)
                .and_then(|l| l.side)
                .into_iter()
                .collect(),
        }
    }

    /// The Zone Cutouts, sorted by UUID.
    pub fn zone_cutouts(&self) -> impl Iterator<Item = &ZoneCutout> {
        self.zone_cutouts.values()
    }

    pub fn zone_cutout(&self, uuid: Uuid) -> Option<&ZoneCutout> {
        self.zone_cutouts.get(&uuid)
    }

    /// The Zones that take part in the design: every Zone but the shelved ones, sorted
    /// by UUID. Fill, DRC, connectivity, the canvas and outputs see only these.
    pub fn active_zones(&self) -> impl Iterator<Item = &Zone> {
        self.zones.values().filter(|z| !z.shelved)
    }

    /// The outline of `zone`: its own vertices, or the Board Outline's while it follows
    /// the outline (none while the board has no outline).
    pub fn zone_vertices<'a>(&'a self, zone: &'a Zone) -> &'a [Vertex] {
        if zone.follows_outline {
            self.outline().map_or(&[], |o| &o.vertices[..])
        } else {
            &zone.vertices
        }
    }

    /// The copper Layers, top to bottom.
    pub fn copper_layers(&self) -> impl Iterator<Item = &Layer> {
        self.layers()
            .layers
            .iter()
            .filter(|l| l.kind == LayerKind::Copper)
    }

    /// The copper number of Layer `layer`: 1 for the top copper, counting down. Copper
    /// numbers (`L1`, `L2`, …) come from position and are never stored. `None` for a
    /// Layer that is not copper.
    pub fn copper_number(&self, layer: Uuid) -> Option<usize> {
        self.layers().copper_number(layer)
    }

    /// Geometry owned by one Layer and deleted with it, as (Layer, kind, object).
    /// Spanning Vias have separate shortening and deletion rules.
    pub fn layer_objects(&self) -> impl Iterator<Item = (Uuid, &'static str, Uuid)> {
        self.tracks()
            .map(|o| (o.layer, "track", o.uuid))
            .chain(self.zones().map(|o| (o.layer, "zone", o.uuid)))
            .chain(
                self.zone_cutouts()
                    .map(|o| (o.layer, "zone_cutout", o.uuid)),
            )
            .chain(
                self.keepouts()
                    .filter_map(|o| Some((o.layer?, "keepout", o.uuid))),
            )
            .chain(self.texts().map(|o| (o.layer, "text", o.uuid)))
            .chain(self.graphics().map(|o| (o.layer, "graphic", o.uuid)))
            .chain(self.dimensions().map(|o| (o.layer, "dimension", o.uuid)))
    }

    /// An inner copper Layer's position and optional name, such as `L2 GND`.
    pub fn inner_layer_label(&self, layer: Uuid) -> Option<String> {
        let l = self.layers().layer(layer)?;
        if l.kind != LayerKind::Copper || l.side.is_some() {
            return None;
        }
        let n = self.copper_number(layer)?;
        Some(match &l.name {
            Some(name) => format!("L{n} {name}"),
            None => format!("L{n}"),
        })
    }

    /// A Layer's name in English-language files, such as a DXF layer: "Top Copper",
    /// "Bottom Silkscreen", "Board Outline", inner copper by position and name ("L2 GND"),
    /// a Mechanical Layer by its own name.
    pub fn layer_title(&self, layer: &Layer) -> String {
        if let Some(label) = self.inner_layer_label(layer.uuid) {
            return label;
        }
        if let (LayerKind::Mechanical, Some(name)) = (layer.kind, &layer.name) {
            return name.clone();
        }
        let kind = match layer.kind {
            LayerKind::Copper => "Copper",
            LayerKind::Silkscreen => "Silkscreen",
            LayerKind::SolderMask => "Solder Mask",
            LayerKind::Paste => "Paste",
            LayerKind::Courtyard => "Courtyard",
            LayerKind::Assembly => "Assembly",
            LayerKind::BoardOutline => "Board Outline",
            LayerKind::Mechanical => "Mechanical",
        };
        match layer.side {
            Some(Side::Top) => format!("Top {kind}"),
            Some(Side::Bottom) => format!("Bottom {kind}"),
            None => kind.to_owned(),
        }
    }

    /// The copper Layers a Via's span joins, top to bottom; empty when the span names a
    /// Layer that is not copper.
    pub fn span_layers(&self, span: LayerSpan) -> Vec<Uuid> {
        let copper: Vec<Uuid> = self.copper_layers().map(|l| l.uuid).collect();
        let (Some(a), Some(b)) = (
            copper.iter().position(|l| *l == span.from),
            copper.iter().position(|l| *l == span.to),
        ) else {
            return Vec::new();
        };
        copper[a.min(b)..=a.max(b)].to_vec()
    }

    /// The Free Pads, sorted by UUID.
    pub fn free_pads(&self) -> impl Iterator<Item = &FreePad> {
        self.free_pads.values()
    }

    pub fn free_pad(&self, uuid: Uuid) -> Option<&FreePad> {
        self.free_pads.get(&uuid)
    }

    /// The Output Origin, if the user has set one.
    pub fn output_origin(&self) -> Option<&OutputOrigin> {
        self.output_origins.values().next()
    }

    /// The Waivers of DRC Violations, sorted by UUID.
    pub fn waivers(&self) -> impl Iterator<Item = &Waiver> {
        self.waivers.values()
    }

    pub fn waiver(&self, uuid: Uuid) -> Option<&Waiver> {
        self.waivers.get(&uuid)
    }

    /// The Guides, sorted by UUID.
    pub fn guides(&self) -> impl Iterator<Item = &Guide> {
        self.guides.values()
    }

    pub fn guide(&self, uuid: Uuid) -> Option<&Guide> {
        self.guides.get(&uuid)
    }

    /// The Board Grids, sorted by UUID.
    pub fn board_grids(&self) -> impl Iterator<Item = &BoardGrid> {
        self.board_grids.values()
    }

    pub fn board_grid(&self, uuid: Uuid) -> Option<&BoardGrid> {
        self.board_grids.get(&uuid)
    }

    /// The Board Grid marked Default, which a board opened with no view state starts on.
    pub fn default_board_grid(&self) -> Option<&BoardGrid> {
        self.board_grids.values().find(|g| g.default)
    }

    /// The Local Grids in priority order: the first one a point is inside wins there.
    pub fn local_grids(&self) -> impl Iterator<Item = &LocalGrid> {
        let mut grids: Vec<&LocalGrid> = self.local_grids.values().collect();
        grids.sort_by_key(|g| (g.rank, g.uuid));
        grids.into_iter()
    }

    pub fn local_grid(&self, uuid: Uuid) -> Option<&LocalGrid> {
        self.local_grids.get(&uuid)
    }

    /// The Local Grid named `name`, if any: names are unique on the board.
    pub fn local_grid_named(&self, name: &str) -> Option<&LocalGrid> {
        self.local_grids.values().find(|g| g.name == name)
    }

    /// The object with this UUID, if this Document holds it.
    pub(crate) fn object(&self, uuid: Uuid) -> Option<Object> {
        let doc = self.uuid;
        macro_rules! find {
            ($($table:ident => $variant:ident),*) => {
                None$(.or_else(|| {
                    let row = self.$table.get(&uuid)?.clone();
                    Some(Object::$variant(InDocument::new(doc, row)))
                }))*
            };
        }
        find!(
            layer_sets => LayerSet,
            setups => BoardSetup,
            stackups => Stackup,
            rules => DesignRule,
            outlines => BoardOutline,
            cutouts => BoardCutout,
            net_classes => NetClass,
            nets => Net,
            diff_pairs => DiffPair,
            signal_paths => SignalPath,
            matched_groups => MatchedGroup,
            texts => PcbText,
            graphics => PcbGraphic,
            dimensions => Dimension,
            footprint_copies => FootprintCopy,
            footprints => FootprintInstance,
            tracks => Track,
            vias => Via,
            zones => Zone,
            keepouts => Keepout,
            rule_areas => RuleArea,
            tuning_patterns => TuningPattern,
            zone_cutouts => ZoneCutout,
            free_pads => FreePad,
            output_origins => OutputOrigin,
            waivers => Waiver,
            guides => Guide,
            board_grids => BoardGrid,
            local_grids => LocalGrid
        )
    }

    /// Every object this Document holds, cloned.
    pub fn objects(&self) -> Vec<Object> {
        let doc = self.uuid;
        let mut out = Vec::new();
        macro_rules! all {
            ($($table:ident => $variant:ident),*) => {
                $(out.extend(
                    self.$table
                        .values()
                        .map(|row| Object::$variant(InDocument::new(doc, row.clone()))),
                );)*
            };
        }
        all!(
            layer_sets => LayerSet,
            setups => BoardSetup,
            stackups => Stackup,
            rules => DesignRule,
            outlines => BoardOutline,
            cutouts => BoardCutout,
            net_classes => NetClass,
            nets => Net,
            diff_pairs => DiffPair,
            signal_paths => SignalPath,
            matched_groups => MatchedGroup,
            texts => PcbText,
            graphics => PcbGraphic,
            dimensions => Dimension,
            footprint_copies => FootprintCopy,
            footprints => FootprintInstance,
            tracks => Track,
            vias => Via,
            zones => Zone,
            keepouts => Keepout,
            rule_areas => RuleArea,
            tuning_patterns => TuningPattern,
            zone_cutouts => ZoneCutout,
            free_pads => FreePad,
            output_origins => OutputOrigin,
            waivers => Waiver,
            guides => Guide,
            board_grids => BoardGrid,
            local_grids => LocalGrid
        );
        out
    }

    /// Removes the object with this UUID from whichever table holds it.
    pub(crate) fn remove(&mut self, uuid: Uuid) {
        self.layer_sets.remove(&uuid);
        self.setups.remove(&uuid);
        self.stackups.remove(&uuid);
        self.rules.remove(&uuid);
        self.outlines.remove(&uuid);
        self.cutouts.remove(&uuid);
        self.net_classes.remove(&uuid);
        self.nets.remove(&uuid);
        self.diff_pairs.remove(&uuid);
        self.signal_paths.remove(&uuid);
        self.matched_groups.remove(&uuid);
        self.texts.remove(&uuid);
        self.graphics.remove(&uuid);
        self.dimensions.remove(&uuid);
        self.footprint_copies.remove(&uuid);
        self.footprints.remove(&uuid);
        self.tracks.remove(&uuid);
        self.vias.remove(&uuid);
        self.zones.remove(&uuid);
        self.keepouts.remove(&uuid);
        self.rule_areas.remove(&uuid);
        self.tuning_patterns.remove(&uuid);
        self.zone_cutouts.remove(&uuid);
        self.free_pads.remove(&uuid);
        self.output_origins.remove(&uuid);
        self.waivers.remove(&uuid);
        self.guides.remove(&uuid);
        self.board_grids.remove(&uuid);
        self.local_grids.remove(&uuid);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.layer_sets.is_empty()
            && self.setups.is_empty()
            && self.stackups.is_empty()
            && self.rules.is_empty()
            && self.outlines.is_empty()
            && self.cutouts.is_empty()
            && self.net_classes.is_empty()
            && self.nets.is_empty()
            && self.diff_pairs.is_empty()
            && self.signal_paths.is_empty()
            && self.matched_groups.is_empty()
            && self.texts.is_empty()
            && self.graphics.is_empty()
            && self.dimensions.is_empty()
            && self.footprint_copies.is_empty()
            && self.footprints.is_empty()
            && self.tracks.is_empty()
            && self.vias.is_empty()
            && self.zones.is_empty()
            && self.keepouts.is_empty()
            && self.rule_areas.is_empty()
            && self.tuning_patterns.is_empty()
            && self.zone_cutouts.is_empty()
            && self.free_pads.is_empty()
            && self.output_origins.is_empty()
            && self.waivers.is_empty()
            && self.guides.is_empty()
            && self.board_grids.is_empty()
            && self.local_grids.is_empty()
    }

    /// Checks the invariants a committed transaction must leave behind.
    pub(crate) fn check(&self) -> Result<(), String> {
        let doc = self.uuid;
        if self.layer_sets.len() != 1 {
            return Err(format!(
                "PCB Document {doc} must have exactly one Layer set"
            ));
        }
        if self.setups.len() != 1 {
            return Err(format!(
                "PCB Document {doc} must have exactly one board setup"
            ));
        }
        if self.outlines.len() > 1 {
            return Err(format!(
                "PCB Document {doc} has more than one Board Outline"
            ));
        }
        if self.output_origins.len() > 1 {
            return Err(format!(
                "PCB Document {doc} has more than one Output Origin"
            ));
        }
        if self.stackups.len() != 1 {
            return Err(format!("PCB Document {doc} must have exactly one Stackup"));
        }
        self.check_layers()?;
        if let Some((field, problem)) = self
            .setup()
            .edge_connector
            .and_then(|e| e.bevel)
            .and_then(|b| b.problem())
        {
            return Err(format!("edge_connector bevel{field}: {problem}"));
        }
        let copper: Vec<Uuid> = self.copper_layers().map(|l| l.uuid).collect();
        if let Some(problem) = self.stackup().problem(&copper) {
            return Err(problem);
        }
        let mut names = std::collections::BTreeSet::new();
        let mut ranks = std::collections::BTreeSet::new();
        for class in self.net_classes.values() {
            if class.name.trim().is_empty() {
                return Err(format!("Net Class {} has no name", class.uuid));
            }
            if !names.insert(class.name.to_lowercase()) {
                return Err(format!("two Net Classes are named {:?}", class.name));
            }
            if class.rank == 0 || !ranks.insert(class.rank) {
                return Err(format!(
                    "Net Class {:?} needs a rank of 1 or more that no other class has",
                    class.name
                ));
            }
        }
        for net in self.nets.values() {
            if let Some(class) = net
                .classes
                .iter()
                .find(|c| !self.net_classes.contains_key(c))
            {
                return Err(format!(
                    "Net {:?} names Net Class {class}, which does not exist",
                    net.name
                ));
            }
            let mut seen = std::collections::BTreeSet::new();
            if !net.classes.iter().all(|c| seen.insert(*c)) {
                return Err(format!("Net {:?} lists a Net Class twice", net.name));
            }
        }
        if let Some(problem) = diff_pair::problem(self.diff_pairs.values(), &self.nets) {
            return Err(problem);
        }
        if let Some(problem) = signal_path::problem(self.signal_paths.values()) {
            return Err(problem);
        }
        let objects = matched_group::Objects {
            nets: &self.nets,
            pairs: &self.diff_pairs,
            paths: &self.signal_paths,
        };
        if let Some(problem) = matched_group::problem(self.matched_groups.values(), &objects) {
            return Err(problem);
        }
        if let Some(problem) = rule_area::problem(self.rule_areas.values()) {
            return Err(problem);
        }
        if let Some(problem) = tuning_pattern::problem(self.tuning_patterns.values(), &self.tracks)
        {
            return Err(problem);
        }
        self.check_rules()?;
        let drawn = self
            .texts
            .values()
            .map(|t| (t.uuid, t.layer))
            .chain(self.graphics.values().map(|g| (g.uuid, g.layer)))
            .chain(self.dimensions.values().map(|d| (d.uuid, d.layer)));
        for (uuid, layer) in drawn {
            if self.layers().layer(layer).is_none() {
                return Err(format!(
                    "{uuid} is drawn on Layer {layer}, which does not exist"
                ));
            }
        }
        if let Some(problem) =
            grids_and_guides_problem(self.guides(), self.board_grids(), self.local_grids())
        {
            return Err(problem);
        }
        self.check_footprints()?;
        self.check_copper()?;
        self.check_free_pads()
    }

    /// Checks the Layer list: no Layer twice, and every side where it belongs. Copper runs
    /// from the top copper (`side: top`) to the bottom copper (`side: bottom`), and copper
    /// in between is inner copper, with no side. The other sided Layers lie outside the
    /// copper on their own face, and the rest have no side.
    fn check_layers(&self) -> Result<(), String> {
        let layers = &self.layers().layers;
        let mut seen = std::collections::BTreeSet::new();
        if let Some(dup) = layers.iter().find(|l| !seen.insert(l.uuid)) {
            return Err(format!("Layer {} appears twice", dup.uuid));
        }
        let copper: Vec<usize> = layers
            .iter()
            .enumerate()
            .filter(|(_, l)| l.kind == LayerKind::Copper)
            .map(|(i, _)| i)
            .collect();
        let (Some(&first), Some(&last)) = (copper.first(), copper.last()) else {
            return Err("the board has no copper Layers".into());
        };
        if copper.len() > 32 {
            return Err("the board accepts at most 32 copper Layers".into());
        }
        if first == last {
            return Err("the board needs a top and a bottom copper Layer".into());
        }
        self.check_mechanical_layers()?;
        for (i, layer) in layers.iter().enumerate() {
            let uuid = layer.uuid;
            if layer.kind == LayerKind::Mechanical {
                continue;
            }
            if layer.name.is_some() && (layer.kind != LayerKind::Copper || layer.side.is_some()) {
                return Err(format!(
                    "only inner copper and Mechanical Layers can be named: {uuid}"
                ));
            }
            if !layer.purpose.is_general() {
                return Err(format!("only Mechanical Layers have a purpose: {uuid}"));
            }
            if layer.role != CopperRole::Signal && layer.kind != LayerKind::Copper {
                return Err(format!("only copper Layers have a role: {uuid}"));
            }
            let expected = match layer.kind {
                LayerKind::Copper if i == first => Some(Some(Side::Top)),
                LayerKind::Copper if i == last => Some(Some(Side::Bottom)),
                LayerKind::Copper => Some(None),
                LayerKind::BoardOutline => Some(None),
                _ => match layer.side {
                    Some(Side::Top) if i < first => None,
                    Some(Side::Bottom) if i > last => None,
                    Some(side) => {
                        return Err(format!(
                            "Layer {uuid} is on the {side:?} side but lies on the other side \
                             of the copper"
                        ));
                    }
                    None => return Err(format!("Layer {uuid} needs a side")),
                },
            };
            if let Some(side) = expected
                && layer.side != side
            {
                let want = match side {
                    Some(Side::Top) => "the top copper must have side top",
                    Some(Side::Bottom) => "the bottom copper must have side bottom",
                    None if layer.kind == LayerKind::Copper => "inner copper has no side",
                    None => "this kind of Layer has no side",
                };
                return Err(format!("Layer {uuid}: {want}"));
            }
        }
        Ok(())
    }

    /// Checks the Mechanical Layers: they are the Layers after the Board Outline, in the
    /// user's order, each with a name no other Mechanical Layer has. There may be none.
    fn check_mechanical_layers(&self) -> Result<(), String> {
        let layers = &self.layers().layers;
        let after_outline = layers
            .iter()
            .position(|l| l.kind == LayerKind::BoardOutline)
            .map_or(0, |i| i + 1);
        let mut names = std::collections::BTreeSet::new();
        for (i, layer) in layers.iter().enumerate() {
            let uuid = layer.uuid;
            let mechanical = layer.kind == LayerKind::Mechanical;
            if mechanical != (i >= after_outline) {
                return Err(format!(
                    "Layer {uuid}: the Mechanical Layers, and only they, come after the \
                     Board Outline"
                ));
            }
            if !mechanical {
                continue;
            }
            if layer.role != CopperRole::Signal {
                return Err(format!("only copper Layers have a role: {uuid}"));
            }
            let Some(name) = layer.name.as_deref().filter(|n| !n.trim().is_empty()) else {
                return Err(format!("Mechanical Layer {uuid} needs a name"));
            };
            if !names.insert(name) {
                return Err(format!("two Mechanical Layers are named {name:?}"));
            }
        }
        Ok(())
    }

    /// Refuses scopes that could never identify a unique record on this board: the
    /// scope field at fault (`net_class_pair` or `layers`) and why.
    pub fn rule_scope_problem(
        &self,
        kind: RuleKind,
        scope: &RuleScope,
        except: Option<Uuid>,
    ) -> Option<(&'static str, String)> {
        if scope.net_class.is_some() && !kind.accepts_net_class() {
            return Some(("net_class", format!("a {} rule is board-wide", kind.id())));
        }
        if scope.net_class_pair.is_some()
            && (kind != RuleKind::Clearance || scope.net_class.is_some())
        {
            return Some((
                "net_class_pair",
                "a class pair scopes only clearance, without a single class".into(),
            ));
        }
        if let Some(pair) = scope.diff_pair {
            if !kind.accepts_diff_pair() {
                return Some((
                    "diff_pair",
                    format!("a {} rule has no Differential Pair scope", kind.id()),
                ));
            }
            if scope.net_class.is_some() {
                return Some((
                    "diff_pair",
                    "a pair scope does not combine with a Net Class".into(),
                ));
            }
            if !self.diff_pairs.contains_key(&pair) {
                return Some(("diff_pair", format!("no Differential Pair has UUID {pair}")));
            }
        }
        for (field, id, exists) in [
            (
                "signal_path",
                scope.signal_path,
                scope
                    .signal_path
                    .is_none_or(|p| self.signal_paths.contains_key(&p)),
            ),
            (
                "matched_group",
                scope.matched_group,
                scope
                    .matched_group
                    .is_none_or(|g| self.matched_groups.contains_key(&g)),
            ),
        ] {
            let Some(id) = id else { continue };
            if !kind.accepts_member_scope() {
                return Some((field, format!("a {} rule has no {field} scope", kind.id())));
            }
            if !exists {
                let what = match field {
                    "signal_path" => "Signal Path",
                    _ => "Matched Group",
                };
                return Some((field, format!("no {what} has UUID {id}")));
            }
        }
        if kind.needs_owner() {
            let id = kind.id();
            let whole = kind.whole_owner();
            if scope.layers.is_some() {
                return Some(("layers", format!("a {id} rule takes no Layers: {whole}")));
            }
            if scope.area.is_some() {
                return Some(("area", format!("a {id} rule takes no area: {whole}")));
            }
            if scope.owners() == 0 {
                return Some((
                    "net_class",
                    format!(
                        "a {id} rule names a Signal Path, a Differential Pair, a Matched Group \
                         or a Net Class: there is no board-wide record"
                    ),
                ));
            }
            if scope.owners() > 1 {
                return Some(("net_class", format!("a {id} rule names one owner")));
            }
        }
        if let Some(area) = scope.area {
            if !kind.accepts_area() {
                return Some(("area", format!("`{}` rules have no area scope", kind.id())));
            }
            if !self.rule_areas.contains_key(&area) {
                return Some(("area", format!("no Rule Area has UUID {area}")));
            }
        }
        self.rule_layer_problem(kind, scope, except)
            .map(|why| ("layers", why))
    }

    fn rule_layer_problem(
        &self,
        kind: RuleKind,
        scope: &RuleScope,
        except: Option<Uuid>,
    ) -> Option<String> {
        if scope.layers.is_some() && !kind.accepts_layers() {
            return Some(format!("{} does not accept a Layer scope", kind.id()));
        }
        let Some(RuleLayers::Named(ids)) = &scope.layers else {
            return None;
        };
        if ids.is_empty()
            || ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len()
        {
            return Some("select one or more distinct copper Layers".into());
        }
        if ids.iter().any(|id| self.copper_number(*id).is_none()) {
            return Some("a named Layer is not a copper Layer of this board".into());
        }
        self.rules()
            .filter(|r| {
                r.kind == kind
                    && Some(r.uuid) != except
                    && r.scope.net_class == scope.net_class
                    && r.scope.net_class_pair == scope.net_class_pair
                    && r.scope.diff_pair == scope.diff_pair
                    && r.scope.area == scope.area
                    && r.scope.signal_path == scope.signal_path
                    && r.scope.matched_group == scope.matched_group
            })
            .find_map(|r| match &r.scope.layers {
                Some(RuleLayers::Named(other)) if ids.iter().any(|id| other.contains(id)) => {
                    Some("a named Layer occurs in two rules for the same owner".into())
                }
                _ => None,
            })
    }

    fn check_rules(&self) -> Result<(), String> {
        let mut scopes = std::collections::BTreeSet::new();
        for rule in self.rules.values() {
            if let Some(class) = rule.scope.net_class
                && !self.net_classes.contains_key(&class)
            {
                return Err(format!(
                    "rule {} is scoped to Net Class {class}, which does not exist",
                    rule.uuid
                ));
            }
            if let Some(pair) = rule.scope.net_class_pair
                && pair
                    .iter()
                    .any(|c| *c != Uuid::NIL && !self.net_classes.contains_key(c))
            {
                return Err(format!("rule {} names a missing Net Class", rule.uuid));
            }
            if let Some((_, problem)) =
                self.rule_scope_problem(rule.kind, &rule.scope, Some(rule.uuid))
            {
                return Err(problem);
            }
            if let Some(allowed) = &rule.values.allowed {
                let mut seen = std::collections::BTreeSet::new();
                if allowed.iter().any(|id| {
                    !seen.insert(id) || !self.stackup().via_types.iter().any(|v| v.uuid == *id)
                }) {
                    return Err(format!(
                        "rule {} needs distinct Via types from this board",
                        rule.uuid
                    ));
                }
            }
            if !scopes.insert((rule.kind, rule.scope.clone())) {
                return Err(match rule.scope.net_class {
                    None => format!("two board-wide `{}` rules", rule.kind.id()),
                    Some(class) => {
                        format!("two `{}` rules for Net Class {class}", rule.kind.id())
                    }
                });
            }
            if let Some(problem) = rule.problem() {
                return Err(format!("rule {}: {problem}", rule.uuid));
            }
        }
        if let Some(kind) = RuleKind::ALL
            .iter()
            .filter(|k| k.has_board_record())
            .find(|k| !scopes.contains(&(**k, RuleScope::BOARD)))
        {
            return Err(format!("no board-wide `{}` rule", kind.id()));
        }
        Ok(())
    }

    /// [`PcbDocument::check`] after a transaction that changed only the Tracks `tracks`
    /// and Vias `vias` of a board that met every invariant before it: what those objects
    /// can break, which is their own fields and the Tuning Patterns built from Tracks.
    /// The whole board is not read again, so ending a route costs what the route does,
    /// not what the board does.
    pub(crate) fn check_edited_copper(&self, tracks: &[Uuid], vias: &[Uuid]) -> Result<(), String> {
        (tracks.iter().filter_map(|t| self.tracks.get(t))).try_for_each(|t| self.check_track(t))?;
        (vias.iter().filter_map(|v| self.vias.get(v))).try_for_each(|v| self.check_via(v))?;
        match tuning_pattern::problem(self.tuning_patterns.values(), &self.tracks) {
            Some(problem) => Err(problem),
            None => Ok(()),
        }
    }

    fn is_copper_layer(&self, layer: Uuid) -> bool {
        (self.layers().layer(layer)).is_some_and(|l| l.kind == LayerKind::Copper)
    }

    fn net_exists(&self, net: Option<Uuid>) -> bool {
        net.is_none_or(|n| self.nets.contains_key(&n))
    }

    fn check_track(&self, track: &Track) -> Result<(), String> {
        let uuid = track.uuid;
        if !self.is_copper_layer(track.layer) {
            return Err(format!("Track {uuid} is not on a copper Layer"));
        }
        if !self.net_exists(track.net) {
            return Err(format!("Track {uuid} is on a Net that does not exist"));
        }
        if track.width <= Nm::ZERO {
            return Err(format!("Track {uuid} has no width"));
        }
        // A Track with no length is allowed, so a file holding one opens: the
        // `zero_length_track` health check finds it and `drc.fix` removes it.
        Ok(())
    }

    fn check_via(&self, via: &Via) -> Result<(), String> {
        let uuid = via.uuid;
        if !self.is_copper_layer(via.span.from) || !self.is_copper_layer(via.span.to) {
            return Err(format!("Via {uuid} spans a Layer that is not copper"));
        }
        if via.span.from == via.span.to {
            return Err(format!("Via {uuid} must join two distinct copper Layers"));
        }
        if !self.net_exists(via.net) {
            return Err(format!("Via {uuid} is on a Net that does not exist"));
        }
        if self
            .stackup()
            .type_for_span(via.span)
            .is_some_and(|kind| kind.span() != via.span)
        {
            return Err(format!(
                "Via {uuid} must follow its Via type’s drilling direction"
            ));
        }
        if let Some((field, why)) = via.zone_connection.and_then(|c| c.problem()) {
            return Err(format!("Via {uuid} zone_connection{field}: {why}"));
        }
        if !via.diameter.fits_hole(via.hole) {
            return Err(format!(
                "Via {uuid} needs a hole and a diameter larger than it"
            ));
        }
        Ok(())
    }

    fn check_copper(&self) -> Result<(), String> {
        let is_copper = |layer: Uuid| {
            self.layers()
                .layer(layer)
                .is_some_and(|l| l.kind == LayerKind::Copper)
        };
        let net_exists = |net: Option<Uuid>| net.is_none_or(|n| self.nets.contains_key(&n));
        let contours = self
            .outlines
            .values()
            .map(|o| (o.uuid, o.vertices.len(), &o.plated))
            .chain(
                self.cutouts
                    .values()
                    .map(|c| (c.uuid, c.vertices.len(), &c.plated)),
            );
        for (uuid, len, plated) in contours {
            for (edge, mark) in plated {
                if *edge >= len {
                    return Err(format!("{uuid} marks edge {edge}, which it does not have"));
                }
                if !net_exists(mark.net) {
                    return Err(format!(
                        "Plated Edge {edge} of {uuid} is on a Net that does not exist"
                    ));
                }
            }
        }
        self.tracks.values().try_for_each(|t| self.check_track(t))?;
        self.vias.values().try_for_each(|v| self.check_via(v))?;
        for zone in self.zones.values() {
            let uuid = zone.uuid;
            if !is_copper(zone.layer) {
                return Err(format!("Zone {uuid} is not on a copper Layer"));
            }
            if !net_exists(zone.net) {
                return Err(format!("Zone {uuid} is on a Net that does not exist"));
            }
            if zone.follows_outline {
                if !zone.vertices.is_empty() {
                    return Err(format!(
                        "Zone {uuid} follows the Board Outline and has vertices too"
                    ));
                }
            } else {
                reda_geom::check_contour(&zone.vertices)
                    .map_err(|e| format!("Zone {uuid}: {e}"))?;
            }
            if zone.name.as_deref().is_some_and(|n| n.trim().is_empty()) {
                return Err(format!("Zone {uuid} has an empty name"));
            }
            if zone.min_width.is_some_and(|w| w <= Nm::ZERO) {
                return Err(format!("Zone {uuid} needs a positive minimum width"));
            }
            if zone.clearance.is_some_and(|c| c < Nm::ZERO) {
                return Err(format!("Zone {uuid} has a negative clearance"));
            }
            if zone.min_island_area < 0 {
                return Err(format!("Zone {uuid} has a negative minimum island area"));
            }
        }
        for keepout in self.keepouts.values() {
            let uuid = keepout.uuid;
            if keepout.layer.is_some_and(|l| !is_copper(l)) {
                return Err(format!("Keepout {uuid} is not on a copper Layer"));
            }
            if keepout.restrict.is_empty() {
                return Err(format!("Keepout {uuid} restricts nothing"));
            }
            match &keepout.shape {
                KeepoutShape::Polygon { vertices, cutouts } => {
                    for contour in std::iter::once(vertices).chain(cutouts) {
                        reda_geom::check_contour(contour)
                            .map_err(|e| format!("Keepout {uuid}: {e}"))?;
                    }
                }
                KeepoutShape::Line { vertices, width } => {
                    if vertices.len() < 2 {
                        return Err(format!("Keepout {uuid} needs two or more line vertices"));
                    }
                    if *width <= Nm::ZERO {
                        return Err(format!("Keepout {uuid} needs a positive line width"));
                    }
                }
            }
        }
        for cutout in self.zone_cutouts.values() {
            let uuid = cutout.uuid;
            if !is_copper(cutout.layer) {
                return Err(format!("Zone Cutout {uuid} is not on a copper Layer"));
            }
            reda_geom::check_contour(&cutout.vertices)
                .map_err(|e| format!("Zone Cutout {uuid}: {e}"))?;
        }
        Ok(())
    }

    fn check_free_pads(&self) -> Result<(), String> {
        for pad in self.free_pads.values() {
            if let Some((_, problem)) = pad.problem() {
                return Err(format!("Free Pad {}: {problem}", pad.uuid));
            }
            if let Some(net) = pad.net
                && !self.nets.contains_key(&net)
            {
                return Err(format!(
                    "Free Pad {} is on Net {net}, which does not exist",
                    pad.uuid
                ));
            }
        }
        Ok(())
    }

    fn check_footprints(&self) -> Result<(), String> {
        let mut keys = std::collections::BTreeSet::new();
        for copy in self.footprint_copies.values() {
            for pad in &copy.footprint.pads {
                if let Some((field, problem)) = pad.stored_problem() {
                    return Err(format!("Pad {}{field}: {problem}", pad.uuid));
                }
            }
            if let Some(from) = &copy.edited_from {
                let origin = self.footprint_copies.get(&from.uuid).filter(|o| {
                    o.edited_from.is_none()
                        && o.footprint.uuid == copy.footprint.uuid
                        && o.hash == from.hash
                });
                if origin.is_none() {
                    return Err(format!(
                        "Footprint copy {} is edited from copy {} with hash {}, which the PCB \
                         does not hold as an unedited copy of the same Footprint",
                        copy.uuid, from.uuid, from.hash
                    ));
                }
            }
            if !keys.insert((copy.footprint.uuid, copy.hash.as_str())) {
                return Err(format!(
                    "the PCB holds Footprint {} with hash {} twice",
                    copy.footprint.uuid, copy.hash
                ));
            }
        }
        let mut components = std::collections::BTreeSet::new();
        for instance in self.footprints.values() {
            let uuid = instance.uuid;
            if let Some(component) = &instance.component
                && !components.insert(component)
            {
                return Err(format!(
                    "two Footprint instances show Component {}",
                    component.uuid
                ));
            }
            let Some(copy) = self.footprint_copies.get(&instance.footprint) else {
                return Err(format!(
                    "Footprint instance {uuid} names Footprint copy {}, which the PCB does \
                     not hold",
                    instance.footprint
                ));
            };
            let mut pads: Vec<Uuid> = copy.footprint.pads.iter().map(|p| p.uuid).collect();
            pads.sort();
            if !instance.pads.iter().map(|p| p.pad).eq(pads) {
                return Err(format!(
                    "Footprint instance {uuid} must list each Pad of its Footprint once, \
                     sorted by UUID"
                ));
            }
            if let Some(net) = instance
                .pads
                .iter()
                .filter_map(|p| p.net)
                .find(|n| !self.nets.contains_key(n))
            {
                return Err(format!(
                    "Footprint instance {uuid} has a Pad on Net {net}, which does not exist"
                ));
            }
        }
        Ok(())
    }
}

/// Serialised as its objects in UUID order, for fingerprinting what a check reads.
impl serde::Serialize for PcbDocument {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.objects())
    }
}

/// Why a board's (or a Board Template's) Guides, Board Grids and Local Grids are not
/// valid, if they are not: each row is valid on its own, at most one Board Grid is the
/// Default, and no two Local Grids share a name.
pub fn grids_and_guides_problem<'a>(
    guides: impl IntoIterator<Item = &'a Guide>,
    board_grids: impl IntoIterator<Item = &'a BoardGrid>,
    local_grids: impl IntoIterator<Item = &'a LocalGrid>,
) -> Option<String> {
    if let Some(problem) = guides.into_iter().find_map(Guide::problem) {
        return Some(problem);
    }
    let board_grids: Vec<&BoardGrid> = board_grids.into_iter().collect();
    if let Some(problem) = board_grids.iter().find_map(|g| g.problem()) {
        return Some(problem);
    }
    let defaults: Vec<Uuid> = (board_grids.iter())
        .filter(|g| g.default)
        .map(|g| g.uuid)
        .collect();
    if let [first, second, ..] = defaults.as_slice() {
        return Some(format!(
            "Board Grids {first} and {second} are both marked Default; at most one may be"
        ));
    }
    let local_grids: Vec<&LocalGrid> = local_grids.into_iter().collect();
    if let Some(problem) = local_grids.iter().find_map(|g| g.problem()) {
        return Some(problem);
    }
    let mut names = std::collections::BTreeSet::new();
    if let Some(twice) = local_grids.iter().find(|g| !names.insert(g.name.as_str())) {
        return Some(format!(
            "two Local Grids are named \"{}\"; a Local Grid's name is unique on the board",
            twice.name
        ));
    }
    None
}
