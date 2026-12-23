//! Design rules as scoped records: one table of [`DesignRule`]s, each with a
//! [`RuleKind`], a [`RuleScope`] and the [`RuleValues`] it sets.
//!
//! The board-wide record of a kind holds every value the kind requires; a Net Class record
//! holds only the values it overrides. Which value applies to a Net is resolved in
//! `reda-pcb`, not here.

use reda_geom::{LengthOrTime, Millideg, Nm};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod teardrop;
mod values;
pub use teardrop::{TeardropField, TeardropKind, TeardropValues};
pub use values::{MeasureBounds, RuleValues};

use crate::Uuid;
use crate::pad::{ConnectionStyle, ZoneConnection};

/// What a rule record limits.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    /// Clearance between copper of different Nets: `value`, `ignore_pad_to_pad`,
    /// `zero_keepout_clearance` (board-wide only).
    Clearance,
    /// Track width: `min`, `preferred`, `max?`.
    TrackWidth,
    /// Via size: `diameter` and `hole`, each `{min, preferred, max?}`.
    ViaSize,
    /// Pad, Free Pad and non-plated hole size: `min`, `max`.
    HoleSize,
    /// Annular ring: `min`.
    AnnularRing,
    /// Spacing between hole edges: `min`.
    HoleToHole,
    /// Copper to the Board Outline, Board Cutouts and non-plated hole edges: `value`.
    EdgeClearance,
    /// Silkscreen to the Board Outline and Board Cutouts: `value`.
    SilkToEdge,
    /// Silkscreen to exposed copper or mask openings: `value`, `mode`.
    SilkToMask,
    /// Spacing between courtyards: `value`.
    CourtyardClearance,
    /// Dangling stubs up to `tolerance` long pass.
    Dangling,
    /// Tracks up to `max_length` long are micro-segments.
    MicroSegment,
    /// Kept pieces of fill touching no copper of their Net, above `min_area`, are flagged.
    DeadCopper,
    /// How a Zone fill joins Pads and Vias of its Net: `through_hole`, `smd` and `via`,
    /// each `{style, spokes, spoke_width, gap, angle}`; no DRC severity.
    ZoneConnection,
    /// Per-side solder-mask expansion, hole-edge reference and Via tenting; no DRC severity.
    MaskExpansion,
    /// Solder-paste expansion per edge or signed percent change in area; no DRC severity.
    PasteExpansion,
    ViaSpan,
    MicroviaSize,
    Teardrop,
    SilkWidth,
    SilkTextHeight,
    /// A Footprint `height` limit per board side: `top_max?`, `bottom_max?`. Board-wide
    /// only.
    ComponentHeight,
    /// A Differential Pair's Track width and gap, each `{min?, preferred?, max?}`, its
    /// `uncoupled_length {max?}` and its `skew {max?}`. The board-wide record starts empty.
    DiffPair,
    /// Unbroken copper on a Track's Reference Layers: `margin` (0 when unset),
    /// `ignore_length` (0.5 mm when unset) and `max_stitch_distance?`. A new board has no
    /// record of this kind, and with none nothing is checked.
    ReturnPath,
    /// The sharpest angle two Track segments of one Net may meet at: `min`, an angle,
    /// 45° on a new board. One board-wide record and no scope.
    AcuteAngle,
    /// A member's Signal Length or delay: `min?` and `max?`, each a length or a time with
    /// its unit. No board-wide record; scoped to a Signal Path, a Differential Pair, a
    /// Matched Group or a Net Class.
    Length,
    /// The most Vias a Net or Signal Path may have: `max`, a count. Scoped as `length` is,
    /// with no board-wide record.
    ViaCount,
}

/// The `min` a new board's `acute_angle` record holds: 45°.
pub const ACUTE_ANGLE_MIN: Millideg = Millideg(45_000);

/// The `ignore_length` a `return_path` record that sets none uses: 0.5 mm.
pub const RETURN_PATH_IGNORE_LENGTH: Nm = Nm(500_000);

impl RuleKind {
    /// Silkscreen artwork has no Net, so its fabrication minimums are board-wide.
    pub fn accepts_net_class(self) -> bool {
        !matches!(
            self,
            Self::SilkWidth | Self::SilkTextHeight | Self::ComponentHeight | Self::AcuteAngle
        )
    }

    pub fn accepts_layers(self) -> bool {
        matches!(
            self,
            Self::Clearance
                | Self::TrackWidth
                | Self::AnnularRing
                | Self::ZoneConnection
                | Self::Teardrop
                | Self::DiffPair
                | Self::ReturnPath
        )
    }

    /// Whether a record may name one Differential Pair.
    pub fn accepts_diff_pair(self) -> bool {
        matches!(
            self,
            Self::DiffPair | Self::Length | Self::ReturnPath | Self::ViaCount
        )
    }

    /// Whether a record may name one Signal Path or one Matched Group.
    pub fn accepts_member_scope(self) -> bool {
        self.needs_owner()
    }

    /// Whether every record names exactly one owner (a Signal Path, a pair, a Matched
    /// Group or a Net Class), with no Layers and no area: `length` and `via_count`, which
    /// judge a whole Net or path.
    pub fn needs_owner(self) -> bool {
        matches!(self, Self::Length | Self::ViaCount)
    }

    /// Whether every board holds a board-wide record of this kind. `return_path` has none
    /// on a new board, and a board-wide record of it left with no values is deleted.
    /// `length` and `via_count` never have one: they limit nothing until a record names
    /// its owner.
    pub fn has_board_record(self) -> bool {
        !matches!(self, Self::ReturnPath | Self::Length | Self::ViaCount)
    }

    /// Whether a record may name an Impedance Profile in place of its typed preferred
    /// values.
    pub fn accepts_profile(self) -> bool {
        matches!(self, Self::TrackWidth | Self::DiffPair)
    }

    /// Whether a record may name one Rule Area.
    pub fn accepts_area(self) -> bool {
        matches!(
            self,
            Self::TrackWidth
                | Self::Clearance
                | Self::DiffPair
                | Self::ViaSize
                | Self::MicroviaSize
                | Self::AnnularRing
                | Self::ReturnPath
        )
    }

    /// Whether an area record of this kind may set `field`: `clearance` only its `value`
    /// and `hole` values, `diff_pair` only `width` and `gap`, and no Via aspect ratio, a
    /// fab limit that does not change by place.
    pub fn area_field(self, field: RuleField) -> bool {
        use RuleField::*;
        self.accepts_area()
            && match self {
                Self::Clearance => matches!(field, Value | HoleVia | HolePad),
                Self::DiffPair => matches!(
                    field,
                    WidthMin | WidthPreferred | WidthMax | GapMin | GapPreferred | GapMax
                ),
                Self::ViaSize | Self::MicroviaSize => field != AspectRatioMax,
                _ => true,
            }
    }

    /// Every kind but `length` and `via_count`, in file order. They take no board-wide
    /// record, so they are listed last, in [`RuleKind::EVERY`] only.
    pub const ALL: [RuleKind; 25] = [
        RuleKind::Clearance,
        RuleKind::TrackWidth,
        RuleKind::ViaSize,
        RuleKind::HoleSize,
        RuleKind::AnnularRing,
        RuleKind::HoleToHole,
        RuleKind::EdgeClearance,
        RuleKind::SilkToEdge,
        RuleKind::SilkToMask,
        RuleKind::CourtyardClearance,
        RuleKind::Dangling,
        RuleKind::MicroSegment,
        RuleKind::DeadCopper,
        RuleKind::ZoneConnection,
        RuleKind::MaskExpansion,
        RuleKind::PasteExpansion,
        RuleKind::ViaSpan,
        RuleKind::MicroviaSize,
        RuleKind::Teardrop,
        RuleKind::SilkWidth,
        RuleKind::SilkTextHeight,
        RuleKind::ComponentHeight,
        RuleKind::DiffPair,
        RuleKind::ReturnPath,
        RuleKind::AcuteAngle,
    ];

    /// Every kind, in file order: [`RuleKind::ALL`], then `length` and `via_count`.
    pub const EVERY: [RuleKind; 27] = {
        let mut every = [RuleKind::ViaCount; 27];
        every[25] = RuleKind::Length;
        let mut i = 0;
        while i < 25 {
            every[i] = RuleKind::ALL[i];
            i += 1;
        }
        every
    };

    /// Its name, as the file and Commands spell it.
    pub fn id(self) -> &'static str {
        match self {
            RuleKind::Clearance => "clearance",
            RuleKind::TrackWidth => "track_width",
            RuleKind::ViaSize => "via_size",
            RuleKind::HoleSize => "hole_size",
            RuleKind::AnnularRing => "annular_ring",
            RuleKind::HoleToHole => "hole_to_hole",
            RuleKind::EdgeClearance => "edge_clearance",
            RuleKind::SilkToEdge => "silk_to_edge",
            RuleKind::SilkToMask => "silk_to_mask",
            RuleKind::CourtyardClearance => "courtyard_clearance",
            RuleKind::Dangling => "dangling",
            RuleKind::MicroSegment => "micro_segment",
            RuleKind::DeadCopper => "dead_copper",
            RuleKind::ZoneConnection => "zone_connection",
            RuleKind::MaskExpansion => "mask_expansion",
            RuleKind::PasteExpansion => "paste_expansion",
            RuleKind::ViaSpan => "via_span",
            RuleKind::MicroviaSize => "microvia_size",
            RuleKind::Teardrop => "teardrop",
            RuleKind::SilkWidth => "silk_width",
            RuleKind::SilkTextHeight => "silk_text_height",
            RuleKind::ComponentHeight => "component_height",
            RuleKind::DiffPair => "diff_pair",
            RuleKind::ReturnPath => "return_path",
            RuleKind::AcuteAngle => "acute_angle",
            RuleKind::Length => "length",
            RuleKind::ViaCount => "via_count",
        }
    }

    /// The values a record of this kind may hold.
    pub fn fields(self) -> &'static [RuleField] {
        use RuleField::*;
        match self {
            RuleKind::Clearance => &[
                Value,
                HoleVia,
                HolePad,
                IgnorePadToPad,
                ZeroKeepoutClearance,
            ],
            RuleKind::TrackWidth => &[Min, Preferred, Max],
            RuleKind::ViaSize => &[
                DiameterMin,
                DiameterPreferred,
                DiameterMax,
                HoleMin,
                HolePreferred,
                HoleMax,
                AspectRatioMax,
            ],
            RuleKind::MicroviaSize => &[
                DiameterMin,
                DiameterPreferred,
                DiameterMax,
                HoleMin,
                HolePreferred,
                HoleMax,
                AspectRatioMax,
                MaxStack,
            ],
            RuleKind::HoleSize => &[Min, Max],
            RuleKind::AnnularRing | RuleKind::HoleToHole => &[Min],
            RuleKind::EdgeClearance | RuleKind::SilkToEdge | RuleKind::CourtyardClearance => {
                &[Value]
            }
            RuleKind::SilkToMask => &[Value, Mode],
            RuleKind::Dangling => &[Tolerance],
            RuleKind::MicroSegment => &[MaxLength],
            RuleKind::DeadCopper => &[MinArea],
            RuleKind::ZoneConnection => &RuleField::CONNECTION,
            RuleKind::MaskExpansion => &[Top, Bottom, FromHoleEdge, TentViasTop, TentViasBottom],
            RuleKind::PasteExpansion => &[Expansion, Percent],
            RuleKind::ViaSpan => &[],
            RuleKind::Teardrop => &teardrop::FIELDS,
            RuleKind::SilkWidth | RuleKind::SilkTextHeight => &[Min],
            RuleKind::ComponentHeight => &[TopMax, BottomMax],
            RuleKind::DiffPair => &RuleField::DIFF_PAIR,
            RuleKind::ReturnPath => &RuleField::RETURN_PATH,
            RuleKind::AcuteAngle => &[AngleMin],
            RuleKind::Length => &[RuleField::LengthMin, RuleField::LengthMax],
            RuleKind::ViaCount => &[CountMax],
        }
    }

    /// The values the board-wide record of this kind must hold.
    pub fn required(self) -> &'static [RuleField] {
        use RuleField::*;
        match self {
            RuleKind::Clearance
            | RuleKind::EdgeClearance
            | RuleKind::SilkToEdge
            | RuleKind::CourtyardClearance
            // `mode` defaults to `exposed_copper`.
            | RuleKind::SilkToMask => &[Value],
            RuleKind::Dangling => &[Tolerance],
            RuleKind::MicroSegment => &[MaxLength],
            RuleKind::DeadCopper => &[MinArea],
            RuleKind::ZoneConnection => &RuleField::CONNECTION,
            RuleKind::TrackWidth => &[Min, Preferred],
            RuleKind::ViaSize => &[DiameterMin, HoleMin],
            RuleKind::HoleSize => &[Min, Max],
            RuleKind::AnnularRing | RuleKind::HoleToHole => &[Min],
            RuleKind::MaskExpansion => &[Top, Bottom, FromHoleEdge, TentViasTop, TentViasBottom],
            RuleKind::PasteExpansion
            | RuleKind::ViaSpan
            | RuleKind::MicroviaSize
            | RuleKind::ComponentHeight
            | RuleKind::DiffPair
            | RuleKind::ReturnPath
            | RuleKind::Length
            | RuleKind::ViaCount => &[],
            RuleKind::AcuteAngle => &[AngleMin],
            RuleKind::Teardrop => &teardrop::FIELDS,
            RuleKind::SilkWidth | RuleKind::SilkTextHeight => &[Min],
        }
    }
}

/// One value of a rule record, by where it sits in `values`.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum RuleField {
    Teardrop(TeardropKind, TeardropField),
    Value,
    HoleVia,
    HolePad,
    IgnorePadToPad,
    ZeroKeepoutClearance,
    Min,
    Preferred,
    Max,
    DiameterMin,
    DiameterPreferred,
    DiameterMax,
    HoleMin,
    HolePreferred,
    HoleMax,
    AspectRatioMax,
    MaxStack,
    Top,
    Bottom,
    FromHoleEdge,
    TentViasTop,
    TentViasBottom,
    Expansion,
    Percent,
    Mode,
    Tolerance,
    MaxLength,
    MinArea,
    TopMax,
    BottomMax,
    ThroughHoleStyle,
    ThroughHoleSpokes,
    ThroughHoleSpokeWidth,
    ThroughHoleGap,
    ThroughHoleAngle,
    SmdStyle,
    SmdSpokes,
    SmdSpokeWidth,
    SmdGap,
    SmdAngle,
    ViaStyle,
    ViaSpokes,
    ViaSpokeWidth,
    ViaGap,
    ViaAngle,
    WidthMin,
    WidthPreferred,
    WidthMax,
    GapMin,
    GapPreferred,
    GapMax,
    UncoupledLengthMax,
    SkewMax,
    Margin,
    IgnoreLength,
    MaxStitchDistance,
    /// `length` only: the lower limit, a length or a time; written `min`.
    LengthMin,
    /// `length` only: the upper limit, a length or a time; written `max`.
    LengthMax,
    /// `acute_angle` only: the sharpest angle allowed; written `min`.
    AngleMin,
    /// `via_count` only: the most Vias allowed; written `max`.
    CountMax,
}

/// What a `zone_connection` value applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConnectionTarget {
    ThroughHole,
    Smd,
    Via,
}

/// One value of a Zone connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConnectionValue {
    Style,
    Spokes,
    SpokeWidth,
    Gap,
    Angle,
}

impl ConnectionTarget {
    pub const ALL: [ConnectionTarget; 3] = [
        ConnectionTarget::ThroughHole,
        ConnectionTarget::Smd,
        ConnectionTarget::Via,
    ];
}

impl ConnectionValue {
    pub const ALL: [ConnectionValue; 5] = [
        ConnectionValue::Style,
        ConnectionValue::Spokes,
        ConnectionValue::SpokeWidth,
        ConnectionValue::Gap,
        ConnectionValue::Angle,
    ];
}

impl RuleField {
    /// Its path in `values`, such as `diameter.min`.
    pub fn path(self) -> &'static str {
        match self {
            RuleField::Value => "value",
            RuleField::HoleVia => "hole.via",
            RuleField::HolePad => "hole.pad",
            RuleField::IgnorePadToPad => "ignore_pad_to_pad",
            RuleField::ZeroKeepoutClearance => "zero_keepout_clearance",
            RuleField::Min => "min",
            RuleField::Preferred => "preferred",
            RuleField::Max => "max",
            RuleField::DiameterMin => "diameter.min",
            RuleField::DiameterPreferred => "diameter.preferred",
            RuleField::DiameterMax => "diameter.max",
            RuleField::HoleMin => "hole.min",
            RuleField::HolePreferred => "hole.preferred",
            RuleField::HoleMax => "hole.max",
            RuleField::AspectRatioMax => "aspect_ratio.max",
            RuleField::MaxStack => "max_stack",
            RuleField::Top => "top",
            RuleField::Bottom => "bottom",
            RuleField::FromHoleEdge => "from_hole_edge",
            RuleField::TentViasTop => "tent_vias_top",
            RuleField::TentViasBottom => "tent_vias_bottom",
            RuleField::Expansion => "expansion",
            RuleField::Percent => "percent",
            RuleField::Mode => "mode",
            RuleField::Tolerance => "tolerance",
            RuleField::MaxLength => "max_length",
            RuleField::MinArea => "min_area",
            RuleField::TopMax => "top_max",
            RuleField::BottomMax => "bottom_max",
            RuleField::ThroughHoleStyle => "through_hole.style",
            RuleField::ThroughHoleSpokes => "through_hole.spokes",
            RuleField::ThroughHoleSpokeWidth => "through_hole.spoke_width",
            RuleField::ThroughHoleGap => "through_hole.gap",
            RuleField::ThroughHoleAngle => "through_hole.angle",
            RuleField::SmdStyle => "smd.style",
            RuleField::SmdSpokes => "smd.spokes",
            RuleField::SmdSpokeWidth => "smd.spoke_width",
            RuleField::SmdGap => "smd.gap",
            RuleField::SmdAngle => "smd.angle",
            RuleField::ViaStyle => "via.style",
            RuleField::ViaSpokes => "via.spokes",
            RuleField::ViaSpokeWidth => "via.spoke_width",
            RuleField::ViaGap => "via.gap",
            RuleField::ViaAngle => "via.angle",
            RuleField::WidthMin => "width.min",
            RuleField::WidthPreferred => "width.preferred",
            RuleField::WidthMax => "width.max",
            RuleField::GapMin => "gap.min",
            RuleField::GapPreferred => "gap.preferred",
            RuleField::GapMax => "gap.max",
            RuleField::UncoupledLengthMax => "uncoupled_length.max",
            RuleField::SkewMax => "skew.max",
            RuleField::Margin => "margin",
            RuleField::IgnoreLength => "ignore_length",
            RuleField::MaxStitchDistance => "max_stitch_distance",
            RuleField::LengthMin => "min",
            RuleField::LengthMax => "max",
            RuleField::AngleMin => "min",
            RuleField::CountMax => "max",
            RuleField::Teardrop(kind, field) => field.path(kind),
        }
    }

    /// Every `zone_connection` value, by target then value.
    pub const CONNECTION: [RuleField; 15] = [
        RuleField::ThroughHoleStyle,
        RuleField::ThroughHoleSpokes,
        RuleField::ThroughHoleSpokeWidth,
        RuleField::ThroughHoleGap,
        RuleField::ThroughHoleAngle,
        RuleField::SmdStyle,
        RuleField::SmdSpokes,
        RuleField::SmdSpokeWidth,
        RuleField::SmdGap,
        RuleField::SmdAngle,
        RuleField::ViaStyle,
        RuleField::ViaSpokes,
        RuleField::ViaSpokeWidth,
        RuleField::ViaGap,
        RuleField::ViaAngle,
    ];

    /// Every `diff_pair` value, in file order.
    pub const DIFF_PAIR: [RuleField; 8] = [
        RuleField::WidthMin,
        RuleField::WidthPreferred,
        RuleField::WidthMax,
        RuleField::GapMin,
        RuleField::GapPreferred,
        RuleField::GapMax,
        RuleField::UncoupledLengthMax,
        RuleField::SkewMax,
    ];

    /// Every `return_path` value, in file order.
    pub const RETURN_PATH: [RuleField; 3] = [
        RuleField::Margin,
        RuleField::IgnoreLength,
        RuleField::MaxStitchDistance,
    ];

    /// The `zone_connection` field for one target's value.
    pub fn connection_field(target: ConnectionTarget, value: ConnectionValue) -> RuleField {
        let t = ConnectionTarget::ALL
            .iter()
            .position(|t| *t == target)
            .unwrap();
        let v = ConnectionValue::ALL
            .iter()
            .position(|v| *v == value)
            .unwrap();
        RuleField::CONNECTION[t * 5 + v]
    }

    /// Which target and value a `zone_connection` field is; `None` for other fields.
    pub fn connection(self) -> Option<(ConnectionTarget, ConnectionValue)> {
        let i = RuleField::CONNECTION.iter().position(|f| *f == self)?;
        Some((ConnectionTarget::ALL[i / 5], ConnectionValue::ALL[i % 5]))
    }

    /// Whether it is a preferred value, which supplies routing defaults rather than a
    /// limit.
    pub fn is_preferred(self) -> bool {
        matches!(
            self,
            RuleField::Preferred
                | RuleField::DiameterPreferred
                | RuleField::HolePreferred
                | RuleField::WidthPreferred
                | RuleField::GapPreferred
        )
    }
}

/// One resolved value of a known rule field, serialized for previews. The field supplies
/// its unit; persisted input is deserialized through the typed [`RuleValues`] fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum RuleValue {
    Length(Nm),
    Flag(bool),
    Percent(i32),
    /// A nonnegative percentage of a Teardrop target size.
    UnsignedPercent(u32),
    Mode(SilkMaskMode),
    /// An area in square nanometres.
    Area(i64),
    Style(ConnectionStyle),
    /// A spoke count.
    Count(u8),
    /// Depth-to-diameter ratio in thousandths (8000 is 8:1).
    MilliRatio(u32),
    Angle(Millideg),
    /// A length or a time, as typed: a `diff_pair` record's `skew.max` and a `length`
    /// record's limits.
    Measure(LengthOrTime),
}

/// What `silk_to_mask` measures silkscreen against.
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
pub enum SilkMaskMode {
    /// The exposed copper: the copper inside each resolved mask opening.
    #[default]
    ExposedCopper,
    /// The resolved mask openings themselves.
    MaskOpening,
}

impl RuleValue {
    pub fn length(self) -> Option<Nm> {
        match self {
            RuleValue::Length(n) => Some(n),
            _ => None,
        }
    }

    pub fn flag(self) -> Option<bool> {
        match self {
            RuleValue::Flag(b) => Some(b),
            _ => None,
        }
    }

    pub fn area(self) -> Option<i64> {
        match self {
            RuleValue::Area(a) => Some(a),
            _ => None,
        }
    }

    pub fn measure(self) -> Option<LengthOrTime> {
        match self {
            RuleValue::Measure(m) => Some(m),
            _ => None,
        }
    }

    pub fn mode(self) -> Option<SilkMaskMode> {
        match self {
            RuleValue::Mode(m) => Some(m),
            _ => None,
        }
    }
}

/// A range of sizes: `min` and `max` are limits, `preferred` is what Tools start with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<Nm>,
}

impl Bounds {
    fn is_empty(&self) -> bool {
        *self == Bounds::default()
    }
}

/// Optional depth-to-hole ratio, in thousandths, for one drilling method.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AspectRatioLimit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
}

/// A maximum length, such as a pair's `uncoupled_length`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LengthMax {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<Nm>,
}

/// A maximum that is a length or a time, as typed: a pair's `skew`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MeasureMax {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<LengthOrTime>,
}

/// A drilled size range (Via size rules) or per-object edge clearances (clearance rules).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HoleRuleValues {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pad: Option<Nm>,
}

/// The shape and enable switch for one Teardrop target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TeardropTarget {
    pub enabled: bool,
    pub length: u32,
    pub max_length: Nm,
    pub width: u32,
    pub max_width: Nm,
    pub curved: bool,
    pub skip_ratio: u32,
}

impl Default for TeardropTarget {
    fn default() -> Self {
        Self {
            enabled: false,
            length: 50,
            max_length: Nm(1_000_000),
            width: 100,
            max_width: Nm(2_000_000),
            curved: false,
            skip_ratio: 90,
        }
    }
}

/// The two rule kinds with a nested `via` value use distinct typed shapes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ViaRuleValues {
    Connection(ZoneConnection),
    Teardrop(TeardropValues),
}

impl RuleValues {
    /// The value at `field`, if this record sets it.
    pub fn get(&self, field: RuleField) -> Option<RuleValue> {
        if let RuleField::Teardrop(kind, which) = field {
            return self.teardrop_values(kind)?.get(which);
        }
        if let Some((target, value)) = field.connection() {
            let c = self.connection(target)?;
            return match value {
                ConnectionValue::Style => c.style.map(RuleValue::Style),
                ConnectionValue::Spokes => c.spokes.map(RuleValue::Count),
                ConnectionValue::SpokeWidth => c.spoke_width.map(RuleValue::Length),
                ConnectionValue::Gap => c.gap.map(RuleValue::Length),
                ConnectionValue::Angle => c.angle.map(RuleValue::Angle),
            };
        }
        let length = |n: Option<Nm>| n.map(RuleValue::Length);
        let diameter = self.diameter.unwrap_or_default();
        let hole = self.hole.as_deref().copied().unwrap_or_default();
        let width = self.width.as_deref().copied().unwrap_or_default();
        let gap = self.gap.as_deref().copied().unwrap_or_default();
        match field {
            RuleField::WidthMin => length(width.min),
            RuleField::WidthPreferred => length(width.preferred),
            RuleField::WidthMax => length(width.max),
            RuleField::GapMin => length(gap.min),
            RuleField::GapPreferred => length(gap.preferred),
            RuleField::GapMax => length(gap.max),
            RuleField::UncoupledLengthMax => length(self.uncoupled_length?.max),
            RuleField::SkewMax => self.skew?.max.map(RuleValue::Measure),
            RuleField::Margin => length(self.margin),
            RuleField::IgnoreLength => length(self.ignore_length),
            RuleField::MaxStitchDistance => length(self.max_stitch_distance),
            RuleField::LengthMin => self.bounds().min.map(RuleValue::Measure),
            RuleField::LengthMax => self.bounds().max.map(RuleValue::Measure),
            RuleField::AngleMin => self.angle_min.map(RuleValue::Angle),
            RuleField::CountMax => self.count_max.map(RuleValue::Count),
            RuleField::Value => length(self.value),
            RuleField::IgnorePadToPad => self.ignore_pad_to_pad.map(RuleValue::Flag),
            RuleField::ZeroKeepoutClearance => self.zero_keepout_clearance.map(RuleValue::Flag),
            RuleField::Min => length(self.min),
            RuleField::Preferred => length(self.preferred),
            RuleField::Max => length(self.max),
            RuleField::DiameterMin => length(diameter.min),
            RuleField::DiameterPreferred => length(diameter.preferred),
            RuleField::DiameterMax => length(diameter.max),
            RuleField::HoleVia => length(hole.via),
            RuleField::HolePad => length(hole.pad),
            RuleField::HoleMin => length(hole.min),
            RuleField::HolePreferred => length(hole.preferred),
            RuleField::HoleMax => length(hole.max),
            RuleField::AspectRatioMax => self.aspect_ratio?.max.map(RuleValue::MilliRatio),
            RuleField::MaxStack => self.max_stack.map(RuleValue::Count),
            RuleField::Top => length(self.top),
            RuleField::Bottom => length(self.bottom),
            RuleField::FromHoleEdge => self.from_hole_edge.map(RuleValue::Flag),
            RuleField::TentViasTop => self.tent_vias_top.map(RuleValue::Flag),
            RuleField::TentViasBottom => self.tent_vias_bottom.map(RuleValue::Flag),
            RuleField::Expansion => length(self.expansion),
            RuleField::Percent => self.percent.map(RuleValue::Percent),
            RuleField::Mode => self.mode.map(RuleValue::Mode),
            RuleField::Tolerance => length(self.tolerance),
            RuleField::MaxLength => length(self.max_length),
            RuleField::MinArea => self.min_area.map(RuleValue::Area),
            RuleField::TopMax => length(self.top_max),
            RuleField::BottomMax => length(self.bottom_max),
            _ => unreachable!("Zone connection values are handled above"),
        }
    }

    /// The Zone connection this record sets for `target`, if any.
    pub fn connection(&self, target: ConnectionTarget) -> Option<&ZoneConnection> {
        match target {
            ConnectionTarget::ThroughHole => self.through_hole.as_ref(),
            ConnectionTarget::Smd => self.smd.as_ref(),
            ConnectionTarget::Via => match self.via.as_deref() {
                Some(ViaRuleValues::Connection(c)) => Some(c),
                _ => None,
            },
        }
        .filter(|c| **c != ZoneConnection::default())
    }

    fn set_connection(&mut self, target: ConnectionTarget, c: Option<ZoneConnection>) {
        match target {
            ConnectionTarget::ThroughHole => self.through_hole = c,
            ConnectionTarget::Smd => self.smd = c,
            ConnectionTarget::Via => self.via = c.map(|c| Box::new(ViaRuleValues::Connection(c))),
        }
    }

    /// The length at `field`, if this record sets one there.
    pub fn length(&self, field: RuleField) -> Option<Nm> {
        self.get(field).and_then(RuleValue::length)
    }

    /// Sets or (with `None`) clears the value at `field`. A value of the wrong type for
    /// the field is refused.
    pub fn set(&mut self, field: RuleField, value: Option<RuleValue>) -> Result<(), String> {
        if let RuleField::Teardrop(kind, which) = field {
            return self.set_teardrop(kind, which, value);
        }
        let wrong = || format!("`{}` takes a {}", field.path(), type_name(field));
        if let Some((target, which)) = field.connection() {
            let mut c = self.connection(target).copied().unwrap_or_default();
            match (which, value) {
                (ConnectionValue::Style, None) => c.style = None,
                (ConnectionValue::Style, Some(RuleValue::Style(s))) => c.style = Some(s),
                (ConnectionValue::Spokes, None) => c.spokes = None,
                (ConnectionValue::Spokes, Some(RuleValue::Count(n))) => c.spokes = Some(n),
                (ConnectionValue::SpokeWidth, None) => c.spoke_width = None,
                (ConnectionValue::SpokeWidth, Some(RuleValue::Length(n))) => {
                    c.spoke_width = Some(n)
                }
                (ConnectionValue::Gap, None) => c.gap = None,
                (ConnectionValue::Gap, Some(RuleValue::Length(n))) => c.gap = Some(n),
                (ConnectionValue::Angle, None) => c.angle = None,
                (ConnectionValue::Angle, Some(RuleValue::Angle(a))) => c.angle = Some(a),
                _ => return Err(wrong()),
            }
            self.set_connection(target, (c != ZoneConnection::default()).then_some(c));
            return Ok(());
        }
        if field == RuleField::MinArea {
            self.min_area = match value {
                None => None,
                Some(RuleValue::Area(a)) => Some(a),
                Some(_) => return Err(wrong()),
            };
            return Ok(());
        }
        if matches!(
            field,
            RuleField::IgnorePadToPad
                | RuleField::ZeroKeepoutClearance
                | RuleField::FromHoleEdge
                | RuleField::TentViasTop
                | RuleField::TentViasBottom
        ) {
            let flag = match value {
                None => None,
                Some(RuleValue::Flag(b)) => Some(b),
                Some(_) => return Err(wrong()),
            };
            match field {
                RuleField::IgnorePadToPad => self.ignore_pad_to_pad = flag,
                RuleField::ZeroKeepoutClearance => self.zero_keepout_clearance = flag,
                RuleField::FromHoleEdge => self.from_hole_edge = flag,
                RuleField::TentViasTop => self.tent_vias_top = flag,
                RuleField::TentViasBottom => self.tent_vias_bottom = flag,
                _ => unreachable!(),
            }
            return Ok(());
        }
        if field == RuleField::AspectRatioMax {
            self.aspect_ratio = match value {
                Some(RuleValue::MilliRatio(max)) => Some(AspectRatioLimit { max: Some(max) }),
                None => None,
                _ => return Err(wrong()),
            };
            return Ok(());
        }
        if field == RuleField::AngleMin {
            self.angle_min = match value {
                Some(RuleValue::Angle(angle)) => Some(angle),
                None => None,
                _ => return Err(wrong()),
            };
            return Ok(());
        }
        if field == RuleField::CountMax {
            self.count_max = match value {
                Some(RuleValue::Count(count)) => Some(count),
                None => None,
                _ => return Err(wrong()),
            };
            return Ok(());
        }
        if field == RuleField::MaxStack {
            self.max_stack = match value {
                Some(RuleValue::Count(count)) => Some(count),
                None => None,
                _ => return Err(wrong()),
            };
            return Ok(());
        }
        if field == RuleField::Mode {
            self.mode = match value {
                None => None,
                Some(RuleValue::Mode(m)) => Some(m),
                Some(_) => return Err(wrong()),
            };
            return Ok(());
        }
        if field == RuleField::SkewMax {
            self.skew = match value {
                None => None,
                Some(RuleValue::Measure(m)) => Some(MeasureMax { max: Some(m) }),
                Some(_) => return Err(wrong()),
            };
            return Ok(());
        }
        if matches!(field, RuleField::LengthMin | RuleField::LengthMax) {
            let m = match value {
                None => None,
                Some(RuleValue::Measure(m)) => Some(m),
                Some(_) => return Err(wrong()),
            };
            let mut limits = self.bounds();
            match field {
                RuleField::LengthMin => limits.min = m,
                _ => limits.max = m,
            }
            self.limits = (!limits.is_empty()).then(|| Box::new(limits));
            return Ok(());
        }
        if field == RuleField::Percent {
            self.percent = match value {
                None => None,
                Some(RuleValue::Percent(p)) => Some(p),
                Some(_) => return Err(wrong()),
            };
            return Ok(());
        }
        let n = match value {
            None => None,
            Some(RuleValue::Length(n)) => Some(n),
            Some(_) => return Err(wrong()),
        };
        let in_bounds = |bounds: &mut Option<Bounds>, pick: fn(&mut Bounds) -> &mut Option<Nm>| {
            let mut b = bounds.unwrap_or_default();
            *pick(&mut b) = n;
            *bounds = (!b.is_empty()).then_some(b);
        };
        let in_boxed = |bounds: &mut Option<Box<Bounds>>,
                        pick: fn(&mut Bounds) -> &mut Option<Nm>| {
            let mut b = bounds.as_deref().copied().unwrap_or_default();
            *pick(&mut b) = n;
            *bounds = (!b.is_empty()).then(|| Box::new(b));
        };
        let mut in_hole = |pick: fn(&mut HoleRuleValues) -> &mut Option<Nm>| {
            let mut h = self.hole.as_deref().copied().unwrap_or_default();
            *pick(&mut h) = n;
            self.hole = (h != HoleRuleValues::default()).then(|| Box::new(h));
        };
        match field {
            RuleField::HoleVia => in_hole(|h| &mut h.via),
            RuleField::HolePad => in_hole(|h| &mut h.pad),
            RuleField::Value => self.value = n,
            RuleField::Min => self.min = n,
            RuleField::Preferred => self.preferred = n,
            RuleField::Max => self.max = n,
            RuleField::DiameterMin => in_bounds(&mut self.diameter, |b| &mut b.min),
            RuleField::DiameterPreferred => in_bounds(&mut self.diameter, |b| &mut b.preferred),
            RuleField::DiameterMax => in_bounds(&mut self.diameter, |b| &mut b.max),
            RuleField::HoleMin => in_hole(|b| &mut b.min),
            RuleField::HolePreferred => in_hole(|b| &mut b.preferred),
            RuleField::HoleMax => in_hole(|b| &mut b.max),
            RuleField::Top => self.top = n,
            RuleField::Bottom => self.bottom = n,
            RuleField::Expansion => self.expansion = n,
            RuleField::Tolerance => self.tolerance = n,
            RuleField::MaxLength => self.max_length = n,
            RuleField::TopMax => self.top_max = n,
            RuleField::BottomMax => self.bottom_max = n,
            RuleField::WidthMin => in_boxed(&mut self.width, |b| &mut b.min),
            RuleField::WidthPreferred => in_boxed(&mut self.width, |b| &mut b.preferred),
            RuleField::WidthMax => in_boxed(&mut self.width, |b| &mut b.max),
            RuleField::GapMin => in_boxed(&mut self.gap, |b| &mut b.min),
            RuleField::GapPreferred => in_boxed(&mut self.gap, |b| &mut b.preferred),
            RuleField::GapMax => in_boxed(&mut self.gap, |b| &mut b.max),
            RuleField::UncoupledLengthMax => {
                self.uncoupled_length = n.map(|max| LengthMax { max: Some(max) })
            }
            RuleField::Margin => self.margin = n,
            RuleField::IgnoreLength => self.ignore_length = n,
            RuleField::MaxStitchDistance => self.max_stitch_distance = n,
            _ => unreachable!("handled above"),
        }
        Ok(())
    }

    /// The fields this record sets.
    pub fn set_fields(&self) -> Vec<RuleField> {
        ALL_FIELDS
            .iter()
            .chain(teardrop::FIELDS.iter())
            .copied()
            .filter(|f| self.get(*f).is_some())
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        *self == RuleValues::default()
    }
}

fn type_name(field: RuleField) -> &'static str {
    match field {
        RuleField::IgnorePadToPad
        | RuleField::ZeroKeepoutClearance
        | RuleField::FromHoleEdge
        | RuleField::TentViasTop
        | RuleField::TentViasBottom => "boolean",
        RuleField::Percent => "percentage",
        RuleField::Mode => "mode (`exposed_copper` or `mask_opening`)",
        RuleField::MinArea => "area",
        RuleField::AspectRatioMax => "ratio in thousandths",
        RuleField::MaxStack | RuleField::CountMax => "count",
        RuleField::AngleMin => "angle",
        RuleField::SkewMax | RuleField::LengthMin | RuleField::LengthMax => {
            "length or time with its unit, such as `5mm` or `50ps`"
        }
        f => match f.connection() {
            Some((_, ConnectionValue::Style)) => "style (`relief`, `solid` or `none`)",
            Some((_, ConnectionValue::Spokes)) => "spoke count",
            Some((_, ConnectionValue::Angle)) => "angle",
            _ => "length",
        },
    }
}

const ALL_FIELDS: [RuleField; 59] = [
    RuleField::HoleVia,
    RuleField::HolePad,
    RuleField::Value,
    RuleField::IgnorePadToPad,
    RuleField::ZeroKeepoutClearance,
    RuleField::Min,
    RuleField::Preferred,
    RuleField::Max,
    RuleField::DiameterMin,
    RuleField::DiameterPreferred,
    RuleField::DiameterMax,
    RuleField::HoleMin,
    RuleField::HolePreferred,
    RuleField::HoleMax,
    RuleField::AspectRatioMax,
    RuleField::MaxStack,
    RuleField::Top,
    RuleField::Bottom,
    RuleField::FromHoleEdge,
    RuleField::TentViasTop,
    RuleField::TentViasBottom,
    RuleField::Expansion,
    RuleField::Percent,
    RuleField::Mode,
    RuleField::Tolerance,
    RuleField::MaxLength,
    RuleField::MinArea,
    RuleField::TopMax,
    RuleField::BottomMax,
    RuleField::ThroughHoleStyle,
    RuleField::ThroughHoleSpokes,
    RuleField::ThroughHoleSpokeWidth,
    RuleField::ThroughHoleGap,
    RuleField::ThroughHoleAngle,
    RuleField::SmdStyle,
    RuleField::SmdSpokes,
    RuleField::SmdSpokeWidth,
    RuleField::SmdGap,
    RuleField::SmdAngle,
    RuleField::ViaStyle,
    RuleField::ViaSpokes,
    RuleField::ViaSpokeWidth,
    RuleField::ViaGap,
    RuleField::ViaAngle,
    RuleField::WidthMin,
    RuleField::WidthPreferred,
    RuleField::WidthMax,
    RuleField::GapMin,
    RuleField::GapPreferred,
    RuleField::GapMax,
    RuleField::UncoupledLengthMax,
    RuleField::SkewMax,
    RuleField::Margin,
    RuleField::IgnoreLength,
    RuleField::MaxStitchDistance,
    RuleField::LengthMin,
    RuleField::LengthMax,
    RuleField::AngleMin,
    RuleField::CountMax,
];

/// Copper Layers selected by a design rule.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(untagged)]
pub enum RuleLayers {
    Group(LayerGroup),
    Named(
        #[serde(deserialize_with = "named_layers")]
        #[schemars(with = "Vec<Uuid>")]
        Vec<Uuid>,
    ),
}

fn named_layers<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<Uuid>, D::Error> {
    let mut ids = Vec::<Uuid>::deserialize(de)?;
    ids.sort();
    Ok(ids)
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LayerGroup {
    Outer,
    Inner,
    Plane,
}

impl RuleLayers {
    /// Specificity on the measured Layer, highest for an explicit Layer UUID.
    pub fn priority(&self, layer: &super::Layer) -> Option<u8> {
        if layer.kind != super::LayerKind::Copper {
            return None;
        }
        match self {
            Self::Named(ids) if ids.contains(&layer.uuid) => Some(3),
            Self::Group(LayerGroup::Plane) if layer.role == super::CopperRole::Plane => Some(2),
            Self::Group(LayerGroup::Inner) if layer.side.is_none() => Some(1),
            Self::Group(LayerGroup::Outer) if layer.side.is_some() => Some(1),
            _ => None,
        }
    }
}

/// All the filters of one design rule. An empty scope is the board-wide fallback.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct RuleScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_class: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<RuleLayers>,
    /// Two sorted class UUIDs. The nil UUID denotes the implicit Default class.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_class_pair: Option<[Uuid; 2]>,
    /// One Differential Pair; `diff_pair`, `length`, `via_count` and `return_path` records
    /// only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_pair: Option<Uuid>,
    /// One Rule Area: the record applies only to copper inside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<Uuid>,
    /// One Signal Path; `length` and `via_count` records only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_path: Option<Uuid>,
    /// One Matched Group, covering every member; `length` and `via_count` records only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_group: Option<Uuid>,
}

impl RuleScope {
    pub const INNER: RuleScope = RuleScope {
        layers: Some(RuleLayers::Group(LayerGroup::Inner)),
        ..Self::BOARD
    };

    pub const BOARD: RuleScope = RuleScope {
        net_class: None,
        layers: None,
        net_class_pair: None,
        diff_pair: None,
        area: None,
        signal_path: None,
        matched_group: None,
    };

    pub fn class(class: Uuid) -> RuleScope {
        RuleScope {
            net_class: Some(class),
            ..Self::BOARD
        }
    }

    /// The scope of a record for one Differential Pair.
    pub fn pair(pair: Uuid) -> RuleScope {
        RuleScope {
            diff_pair: Some(pair),
            ..Self::BOARD
        }
    }

    /// The scope of a record for one Signal Path.
    pub fn path(path: Uuid) -> RuleScope {
        RuleScope {
            signal_path: Some(path),
            ..Self::BOARD
        }
    }

    /// The scope of a record for one Matched Group.
    pub fn group(group: Uuid) -> RuleScope {
        RuleScope {
            matched_group: Some(group),
            ..Self::BOARD
        }
    }

    /// How many owners it names among a Net Class, a class pair, a pair, a Signal Path
    /// and a Matched Group.
    pub fn owners(&self) -> usize {
        [
            self.net_class.is_some(),
            self.net_class_pair.is_some(),
            self.diff_pair.is_some(),
            self.signal_path.is_some(),
            self.matched_group.is_some(),
        ]
        .into_iter()
        .filter(|b| *b)
        .count()
    }

    /// This scope narrowed to Rule Area `area`.
    pub fn in_area(self, area: Uuid) -> RuleScope {
        RuleScope {
            area: Some(area),
            ..self
        }
    }

    pub fn is_board_wide(&self) -> bool {
        *self == Self::BOARD
    }
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

/// One design rule record: the values it sets for one kind, within one scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, from = "RawRule")]
pub struct DesignRule {
    pub uuid: Uuid,
    pub kind: RuleKind,
    pub scope: RuleScope,
    pub values: RuleValues,
    /// Whether the record counts; left out when it does. A disabled board-wide limit is
    /// absent, but its preferred values still supply routing defaults.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// A note for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// [`DesignRule`] as read, before its values are [settled](RuleValues::settle) by kind.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "DesignRule")]
struct RawRule {
    uuid: Uuid,
    kind: RuleKind,
    scope: RuleScope,
    values: RuleValues,
    /// Whether the record counts; left out when it does. A disabled board-wide limit is
    /// absent, but its preferred values still supply routing defaults.
    #[serde(default = "yes")]
    enabled: bool,
    /// A note for the user.
    #[serde(default)]
    comment: Option<String>,
}

impl From<RawRule> for DesignRule {
    fn from(raw: RawRule) -> DesignRule {
        let mut values = raw.values;
        values.settle(raw.kind);
        DesignRule {
            uuid: raw.uuid,
            kind: raw.kind,
            scope: raw.scope,
            values,
            enabled: raw.enabled,
            comment: raw.comment,
        }
    }
}

impl DesignRule {
    /// What is structurally wrong with this record, if anything: values its kind does not
    /// hold, or a board-wide record missing a value its kind requires.
    pub fn problem(&self) -> Option<String> {
        let kind = self.kind.id();
        if !self.kind.accepts_net_class() && !self.scope.is_board_wide() {
            return Some(format!("a {kind} rule is board-wide"));
        }
        if self.scope.layers.is_some() && !self.kind.accepts_layers() {
            return Some(format!("a {kind} rule has no Layer scope"));
        }
        if self.scope.layers.is_some() && self.values.ignore_pad_to_pad.is_some() {
            return Some("ignore_pad_to_pad does not take a Layer scope".into());
        }
        if let Some(pair) = self.scope.net_class_pair {
            if self.scope.net_class.is_some() || self.kind != RuleKind::Clearance {
                return Some("a class pair scopes only clearance, without a single class".into());
            }
            if pair[0] > pair[1] {
                return Some("class pair UUIDs must be sorted".into());
            }
            if self.values.ignore_pad_to_pad.is_some() {
                return Some("ignore_pad_to_pad is not a class pair value".into());
            }
        }
        if self.scope.diff_pair.is_some() {
            if !self.kind.accepts_diff_pair() {
                return Some(format!("a {kind} rule has no Differential Pair scope"));
            }
            if self.scope.net_class.is_some() || self.scope.net_class_pair.is_some() {
                return Some("a pair scope does not combine with a Net Class".into());
            }
        }
        if self.kind.needs_owner() {
            if let Some(why) = self.owner_problem() {
                return Some(why);
            }
        } else if self.scope.signal_path.is_some() || self.scope.matched_group.is_some() {
            return Some(format!(
                "a {kind} rule has no Signal Path or Matched Group scope"
            ));
        }
        if self.scope.area.is_some() {
            if !self.kind.accepts_area() {
                return Some(format!("`{kind}` rules have no area scope"));
            }
            if let Some(field) = self
                .values
                .set_fields()
                .into_iter()
                .find(|f| !self.kind.area_field(*f))
            {
                return Some(format!(
                    "`{}` of a {kind} rule does not change by area",
                    field.path()
                ));
            }
        }
        if let Some(name) = &self.values.profile {
            if !self.kind.accepts_profile() {
                return Some(format!("a {kind} rule names no Impedance Profile"));
            }
            if name.trim().is_empty() {
                return Some("an Impedance Profile name cannot be empty".into());
            }
        }
        if self
            .values
            .skew
            .and_then(|s| s.max)
            .is_some_and(LengthOrTime::is_negative)
        {
            return Some("`skew.max` cannot be negative".into());
        }
        if self.values.allowed.is_some()
            && (self.kind != RuleKind::ViaSpan || self.scope.net_class.is_none())
        {
            return Some("allowed Via types belong only to a Via Span Net Class record".into());
        }
        let targets = [
            self.values.through_hole_pad,
            self.values.smd_pad,
            self.values.width_change,
            match self.values.via.as_deref() {
                Some(ViaRuleValues::Teardrop(target)) => Some(*target),
                _ => None,
            },
        ];
        if self.kind == RuleKind::Teardrop
            && self.scope.is_board_wide()
            && targets.iter().any(Option::is_none)
        {
            return Some("a board-wide teardrop rule needs all four targets".into());
        }
        if self.kind != RuleKind::Teardrop && targets.iter().any(Option::is_some) {
            return Some(format!("a {kind} rule has no Teardrop targets"));
        }
        if matches!(self.kind, RuleKind::ViaSize | RuleKind::MicroviaSize)
            && self.scope.is_board_wide()
            && (self.values.diameter.is_some_and(|b| b.preferred.is_some())
                || self
                    .values
                    .hole
                    .as_ref()
                    .is_some_and(|b| b.preferred.is_some()))
        {
            return Some("a board-wide Via preference belongs to the through Via type".into());
        }
        if self.kind == RuleKind::PasteExpansion {
            if self.values.percent.is_some_and(|p| p <= -100) {
                return Some("paste percent must be above -100".into());
            }
            if self.values.expansion.is_some() && self.values.percent.is_some() {
                return Some("paste takes expansion or percent, not both".into());
            }
            if self.scope.is_board_wide()
                && self.values.expansion.is_none()
                && self.values.percent.is_none()
            {
                return Some("board-wide paste needs expansion or percent".into());
            }
        }
        for target in ConnectionTarget::ALL {
            if let Some((_, why)) = self.values.connection(target).and_then(|c| c.problem()) {
                return Some(why.replace("a Pad has", "a Zone connection has"));
            }
        }
        if self
            .values
            .angle_min
            .is_some_and(|a| a < Millideg::ZERO || a > Millideg(180_000))
        {
            return Some("`min` of an acute_angle rule is an angle from 0° to 180°".into());
        }
        if self.values.min_area.is_some_and(|a| a < 0) {
            return Some("`min_area` cannot be negative".into());
        }
        if let Some(field) = self
            .values
            .set_fields()
            .into_iter()
            .find(|f| !self.kind.fields().contains(f))
        {
            return Some(format!("a `{kind}` rule has no value `{}`", field.path()));
        }
        if !self.scope.is_board_wide() && self.values.zero_keepout_clearance.is_some() {
            return Some("`zero_keepout_clearance` is set on the board-wide record only".into());
        }
        if !self.scope.is_board_wide() && self.values.is_empty() {
            return Some(format!("a Net Class `{kind}` rule sets no value"));
        }
        if self.scope.is_board_wide()
            && let Some(field) = self
                .kind
                .required()
                .iter()
                .find(|f| self.values.get(**f).is_none())
        {
            return Some(format!(
                "the board-wide `{kind}` rule needs a value `{}`",
                field.path()
            ));
        }
        None
    }
}

impl RuleKind {
    /// Why a record of a kind that [needs an owner](RuleKind::needs_owner) takes no
    /// Layers and no area: "a length belongs to the whole path".
    pub fn whole_owner(self) -> &'static str {
        match self {
            RuleKind::ViaCount => "a Via count belongs to the whole Net or path",
            _ => "a length belongs to the whole path",
        }
    }
}

impl DesignRule {
    /// What is wrong with the scope of a record that [needs an owner](RuleKind::needs_owner)
    /// (`length`, `via_count`), or with a `length` record's values: it names exactly one
    /// owner (a Signal Path, a pair, a group or a Net Class), no Layers and no area, and a
    /// `length` record's limits are of one unit kind, nonnegative, with `min` at most
    /// `max`.
    fn owner_problem(&self) -> Option<String> {
        let scope = &self.scope;
        let kind = self.kind.id();
        if scope.layers.is_some() || scope.area.is_some() {
            return Some(format!(
                "a {kind} rule takes no Layers and no area: {}",
                self.kind.whole_owner()
            ));
        }
        if scope.net_class_pair.is_some() {
            return Some(format!("a {kind} rule has no class pair scope"));
        }
        match scope.owners() {
            0 => {
                return Some(format!(
                    "a {kind} rule names a Signal Path, a Differential Pair, a Matched Group \
                     or a Net Class: there is no board-wide record"
                ));
            }
            1 => {}
            _ => return Some(format!("a {kind} rule names one owner")),
        }
        if self.kind != RuleKind::Length {
            return None;
        }
        let limits = self.values.bounds();
        let set: Vec<LengthOrTime> = [limits.min, limits.max].into_iter().flatten().collect();
        if set.iter().any(|m| m.is_negative()) {
            return Some("a length limit cannot be negative".into());
        }
        if let [min, max] = set[..] {
            if min.is_time() != max.is_time() {
                return Some(
                    "a length rule mixes length and time: give `min` and `max` in one unit kind"
                        .into(),
                );
            }
            let amount = |m: LengthOrTime| m.length().map_or(m.time_fs().unwrap_or(0), |n| n.0);
            if amount(min) > amount(max) {
                return Some("a length rule's `min` is above its `max`".into());
            }
        }
        None
    }
}

/// A Net Class as a [`RuleSet`] names it: by name only, since its Nets differ per board.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PortableClass {
    pub name: String,
}

/// An explicit Layer filter in a Rules File counts copper positions from the top.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PortableLayers {
    Group(LayerGroup),
    Positions(Vec<u8>),
}

/// A Via permission in a Rules File, identified by physical span and drilling process.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct PortableSpan {
    pub from: u8,
    pub to: u8,
    pub micro: bool,
}

/// A Matched Group as a [`RuleSet`] holds it: its name, tolerance and whether it is
/// checked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PortableGroup {
    pub name: String,
    pub tolerance: LengthOrTime,
    /// Whether the group is checked; left out when it is.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

/// A rule record as a [`RuleSet`] holds it: its Net Class by name, and no UUID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, from = "RawPortableRule")]
pub struct PortableRule {
    pub kind: RuleKind,
    /// The Net Class it applies to, by name; left out for a board-wide record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_class_pair: Option<[String; 2]>,
    /// The Differential Pair it applies to, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_pair: Option<String>,
    /// The Rule Area it applies inside, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    /// The Matched Group it covers, by name: `length` and `via_count` records only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<PortableLayers>,
    pub values: RuleValues<PortableSpan>,
    /// Whether the record counts; left out when it does.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// [`PortableRule`] as read, before its values are [settled](RuleValues::settle) by kind.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "PortableRule")]
struct RawPortableRule {
    kind: RuleKind,
    /// The Net Class it applies to, by name; left out for a board-wide record.
    #[serde(default)]
    net_class: Option<String>,
    #[serde(default)]
    net_class_pair: Option<[String; 2]>,
    /// The Differential Pair it applies to, by name.
    #[serde(default)]
    diff_pair: Option<String>,
    /// The Rule Area it applies inside, by name.
    #[serde(default)]
    area: Option<String>,
    /// The Matched Group it covers, by name: `length` and `via_count` records only.
    #[serde(default)]
    matched_group: Option<String>,
    #[serde(default)]
    layers: Option<PortableLayers>,
    values: RuleValues<PortableSpan>,
    /// Whether the record counts; left out when it does.
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default)]
    comment: Option<String>,
}

impl From<RawPortableRule> for PortableRule {
    fn from(raw: RawPortableRule) -> PortableRule {
        let mut values = raw.values;
        values.settle(raw.kind);
        PortableRule {
            kind: raw.kind,
            net_class: raw.net_class,
            net_class_pair: raw.net_class_pair,
            diff_pair: raw.diff_pair,
            area: raw.area,
            matched_group: raw.matched_group,
            layers: raw.layers,
            values,
            enabled: raw.enabled,
            comment: raw.comment,
        }
    }
}

impl PortableRule {
    /// Whether importing this record depends on the source board's copper positions.
    pub fn uses_copper_positions(&self) -> bool {
        matches!(self.layers, Some(PortableLayers::Positions(_))) || self.values.allowed.is_some()
    }
}

/// A board's rules made portable between boards (a `.redarules` file): the rule records,
/// the Net Class names they need, in rank order, and the DRC severities. It holds no Net
/// membership, because Net names differ per board.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleSet {
    pub copper_layers: u8,
    pub net_classes: Vec<PortableClass>,
    /// The Matched Groups, by name, with their tolerance and `enabled`: no members, target
    /// or offsets, which name objects of one board.
    pub matched_groups: Vec<PortableGroup>,
    pub rules: Vec<PortableRule>,
    pub severities: crate::DrcSeverities,
}
