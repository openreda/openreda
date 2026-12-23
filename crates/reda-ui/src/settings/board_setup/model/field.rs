//! The rule values Board Setup edits: which value of which rule kind each one is, what
//! type it holds, its name for the user, and how its text is read and written. Every
//! value is drafted as text: lengths in mm, flags as `true`/`false`, a connection style
//! as `relief`/`solid`/`none`, spokes and angles (in degrees) and percentages as numbers.

use std::collections::BTreeMap;

use reda_engine::model::geom::{LengthOrTime, Nm};
use reda_engine::model::{
    self as m, ConnectionTarget, ConnectionValue, FabRules, PcbDocument, RuleKind, RuleValue,
    RuleValues, Uuid,
};
use serde_json::{Map, Value, json};

use super::super::length::{mm, optional, signed};
use crate::tr;

/// One rule value the dialog edits: a value of one rule kind's records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleField {
    Teardrop(m::TeardropKind, m::TeardropField),
    Clearance,
    ViaHoleClearance,
    PadHoleClearance,
    TrackWidth,
    TrackPreferred,
    TrackMax,
    ViaDiameter,
    ViaDiameterPreferred,
    ViaDiameterMax,
    ViaHole,
    ViaHolePreferred,
    ViaHoleMax,
    /// The drilled Vias' maximum depth-to-hole ratio.
    ViaAspectRatio,
    MicroDiameter,
    MicroDiameterPreferred,
    MicroDiameterMax,
    MicroHole,
    MicroHolePreferred,
    MicroHoleMax,
    /// The micro Vias' maximum depth-to-hole ratio.
    MicroAspectRatio,
    /// How many micro Vias may meet end to end in one Via Stack.
    MicroMaxStack,
    HoleMin,
    HoleMax,
    AnnularRing,
    HoleToHole,
    EdgeClearance,
    SilkWidth,
    SilkTextHeight,
    SilkToEdge,
    SilkToMask,
    CourtyardClearance,
    DanglingTolerance,
    MicroSegmentLength,
    MaskTop,
    MaskBottom,
    MaskFromHoleEdge,
    TentViasTop,
    TentViasBottom,
    /// The paste opening grown (or shrunk) by a length.
    PasteExpansion,
    /// The paste opening's area changed by a percentage.
    PastePercent,
    /// One value of the `zone_connection` rule.
    Connection(ConnectionTarget, ConnectionValue),
    /// The tallest Footprint `height` allowed on the top side; empty for no limit.
    HeightTopMax,
    /// The tallest Footprint `height` allowed on the bottom side; empty for no limit.
    HeightBottomMax,
    /// A Differential Pair's Track width: minimum, preferred and maximum.
    PairWidth,
    PairWidthPreferred,
    PairWidthMax,
    /// The gap between a pair's two Tracks: minimum, preferred and maximum.
    PairGap,
    PairGapPreferred,
    PairGapMax,
    /// The longest total uncoupled length a pair may have.
    PairUncoupledMax,
    /// The largest length or delay difference between a pair's two Nets.
    PairSkewMax,
    /// How far the reference copper must reach past each edge of a Track.
    ReturnMargin,
    /// The shortest break in the reference copper that is reported.
    ReturnIgnoreLength,
    /// The furthest a Return Via may be from a signal Via that changes Reference Layer.
    ReturnStitchMax,
    /// The sharpest angle two Track segments of one Net may meet at.
    AcuteAngleMin,
}

/// What a value holds, which picks its widget and how its text is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    /// A nonnegative percentage of target size.
    SizePercent,
    /// A length, never negative.
    Length,
    /// A length that may be negative (a mask or paste expansion).
    Signed,
    Flag,
    /// A signed change in area, above -100 %.
    Percent,
    /// `relief`, `solid` or `none`.
    Style,
    /// 2 or 4.
    Spokes,
    /// 0, 45 or 90 degrees.
    Angle,
    /// Any angle from 0 to 180 degrees, typed in degrees, such as `45` or `22.5`.
    Degrees,
    /// A ratio above 0 such as `0.9`, stored in thousandths.
    Ratio,
    /// A whole number from 1 to 255.
    Count,
    /// A length or a time typed with its unit, such as `0.1mm` or `5ps`.
    Measure,
}

/// The values the Net Classes grid has a column for: clearance, Track width, Via size and
/// micro Via size. Copy and paste take them in this order.
pub const GRID_FIELDS: [RuleField; 18] = [
    RuleField::Clearance,
    RuleField::TrackWidth,
    RuleField::TrackPreferred,
    RuleField::TrackMax,
    RuleField::ViaDiameter,
    RuleField::ViaDiameterPreferred,
    RuleField::ViaDiameterMax,
    RuleField::ViaHole,
    RuleField::ViaHolePreferred,
    RuleField::ViaHoleMax,
    RuleField::ViaHoleClearance,
    RuleField::PadHoleClearance,
    RuleField::MicroDiameter,
    RuleField::MicroDiameterPreferred,
    RuleField::MicroDiameterMax,
    RuleField::MicroHole,
    RuleField::MicroHolePreferred,
    RuleField::MicroHoleMax,
];

/// The rule kinds of the grid's columns, each with its own `enabled` and comment.
pub const GRID_KINDS: [RuleKind; 4] = [
    RuleKind::Clearance,
    RuleKind::TrackWidth,
    RuleKind::ViaSize,
    RuleKind::MicroviaSize,
];

/// The connection styles, as drafted.
pub const STYLES: [&str; 3] = ["relief", "solid", "none"];
/// The spoke counts, as drafted.
pub const SPOKES: [&str; 2] = ["2", "4"];
/// The spoke angles in degrees, as drafted.
pub const ANGLES: [&str; 3] = ["0", "45", "90"];

/// A rule kind's name for the user, such as "Via size".
pub fn kind_name(kind: RuleKind) -> String {
    match kind {
        RuleKind::Clearance => tr!("board-setup-clearance"),
        RuleKind::TrackWidth => tr!("board-setup-track-width"),
        RuleKind::ViaSize => tr!("board-setup-via-size"),
        RuleKind::MicroviaSize => tr!("board-setup-microvia-size"),
        RuleKind::MaskExpansion => tr!("board-setup-mask-expansion"),
        RuleKind::PasteExpansion => tr!("board-setup-paste-expansion"),
        RuleKind::ZoneConnection => tr!("board-setup-zone-connection"),
        RuleKind::Teardrop => tr!("board-setup-page-teardrops"),
        RuleKind::DiffPair => tr!("board-setup-diff-pair"),
        RuleKind::ReturnPath => tr!("board-setup-return-path"),
        RuleKind::AnnularRing => tr!("board-setup-annular-ring"),
        other => other.id().to_owned(),
    }
}

pub fn tear_field_name(field: m::TeardropField) -> String {
    match field {
        m::TeardropField::Enabled => tr!("board-setup-teardrop-enabled"),
        m::TeardropField::Length => tr!("board-setup-teardrop-length"),
        m::TeardropField::MaxLength => tr!("board-setup-teardrop-max-length"),
        m::TeardropField::Width => tr!("board-setup-teardrop-width"),
        m::TeardropField::MaxWidth => tr!("board-setup-teardrop-max-width"),
        m::TeardropField::Curved => tr!("board-setup-teardrop-curved"),
        m::TeardropField::SkipRatio => tr!("board-setup-teardrop-skip-ratio"),
    }
}

pub fn tear_target_name(kind: m::TeardropKind) -> String {
    match kind {
        m::TeardropKind::ThroughHolePad => tr!("board-setup-target-through-hole"),
        m::TeardropKind::SmdPad => tr!("board-setup-target-smd"),
        m::TeardropKind::Via => tr!("board-setup-target-via"),
        m::TeardropKind::WidthChange => tr!("board-setup-teardrop-width-change"),
    }
}

/// A connection target's name, such as "SMD Pads".
pub fn target_name(target: ConnectionTarget) -> String {
    match target {
        ConnectionTarget::ThroughHole => tr!("board-setup-target-through-hole"),
        ConnectionTarget::Smd => tr!("board-setup-target-smd"),
        ConnectionTarget::Via => tr!("board-setup-target-via"),
    }
}

/// A connection value's name, such as "Spokes".
pub fn connection_value_name(value: ConnectionValue) -> String {
    match value {
        ConnectionValue::Style => tr!("board-setup-connection-style"),
        ConnectionValue::Spokes => tr!("board-setup-connection-spokes"),
        ConnectionValue::SpokeWidth => tr!("board-setup-connection-spoke-width"),
        ConnectionValue::Gap => tr!("board-setup-connection-gap"),
        ConnectionValue::Angle => tr!("board-setup-connection-angle"),
    }
}

/// A drafted connection style's name, such as "Relief".
pub fn style_name(style: &str) -> String {
    match style {
        "relief" => tr!("board-setup-style-relief"),
        "solid" => tr!("board-setup-style-solid"),
        "none" => tr!("board-setup-style-none"),
        other => other.to_owned(),
    }
}

impl RuleField {
    pub const ALL: [RuleField; 97] = {
        use ConnectionTarget as T;
        use ConnectionValue as V;
        use RuleField as R;
        [
            R::Clearance,
            R::ViaHoleClearance,
            R::PadHoleClearance,
            R::TrackWidth,
            R::TrackPreferred,
            R::TrackMax,
            R::ViaDiameter,
            R::ViaDiameterPreferred,
            R::ViaDiameterMax,
            R::ViaHole,
            R::ViaHolePreferred,
            R::ViaHoleMax,
            R::ViaAspectRatio,
            R::MicroDiameter,
            R::MicroDiameterPreferred,
            R::MicroDiameterMax,
            R::MicroHole,
            R::MicroHolePreferred,
            R::MicroHoleMax,
            R::MicroAspectRatio,
            R::MicroMaxStack,
            R::HoleMin,
            R::HoleMax,
            R::AnnularRing,
            R::HoleToHole,
            R::EdgeClearance,
            R::SilkWidth,
            R::SilkTextHeight,
            R::SilkToEdge,
            R::SilkToMask,
            R::CourtyardClearance,
            R::DanglingTolerance,
            R::MicroSegmentLength,
            R::MaskTop,
            R::MaskBottom,
            R::MaskFromHoleEdge,
            R::TentViasTop,
            R::TentViasBottom,
            R::PasteExpansion,
            R::PastePercent,
            R::Connection(T::ThroughHole, V::Style),
            R::Connection(T::ThroughHole, V::Spokes),
            R::Connection(T::ThroughHole, V::SpokeWidth),
            R::Connection(T::ThroughHole, V::Gap),
            R::Connection(T::ThroughHole, V::Angle),
            R::Connection(T::Smd, V::Style),
            R::Connection(T::Smd, V::Spokes),
            R::Connection(T::Smd, V::SpokeWidth),
            R::Connection(T::Smd, V::Gap),
            R::Connection(T::Smd, V::Angle),
            R::Connection(T::Via, V::Style),
            R::Connection(T::Via, V::Spokes),
            R::Connection(T::Via, V::SpokeWidth),
            R::Connection(T::Via, V::Gap),
            R::Connection(T::Via, V::Angle),
            R::Teardrop(m::TeardropKind::ThroughHolePad, m::TeardropField::Enabled),
            R::Teardrop(m::TeardropKind::ThroughHolePad, m::TeardropField::Length),
            R::Teardrop(m::TeardropKind::ThroughHolePad, m::TeardropField::MaxLength),
            R::Teardrop(m::TeardropKind::ThroughHolePad, m::TeardropField::Width),
            R::Teardrop(m::TeardropKind::ThroughHolePad, m::TeardropField::MaxWidth),
            R::Teardrop(m::TeardropKind::ThroughHolePad, m::TeardropField::Curved),
            R::Teardrop(m::TeardropKind::ThroughHolePad, m::TeardropField::SkipRatio),
            R::Teardrop(m::TeardropKind::SmdPad, m::TeardropField::Enabled),
            R::Teardrop(m::TeardropKind::SmdPad, m::TeardropField::Length),
            R::Teardrop(m::TeardropKind::SmdPad, m::TeardropField::MaxLength),
            R::Teardrop(m::TeardropKind::SmdPad, m::TeardropField::Width),
            R::Teardrop(m::TeardropKind::SmdPad, m::TeardropField::MaxWidth),
            R::Teardrop(m::TeardropKind::SmdPad, m::TeardropField::Curved),
            R::Teardrop(m::TeardropKind::SmdPad, m::TeardropField::SkipRatio),
            R::Teardrop(m::TeardropKind::Via, m::TeardropField::Enabled),
            R::Teardrop(m::TeardropKind::Via, m::TeardropField::Length),
            R::Teardrop(m::TeardropKind::Via, m::TeardropField::MaxLength),
            R::Teardrop(m::TeardropKind::Via, m::TeardropField::Width),
            R::Teardrop(m::TeardropKind::Via, m::TeardropField::MaxWidth),
            R::Teardrop(m::TeardropKind::Via, m::TeardropField::Curved),
            R::Teardrop(m::TeardropKind::Via, m::TeardropField::SkipRatio),
            R::Teardrop(m::TeardropKind::WidthChange, m::TeardropField::Enabled),
            R::Teardrop(m::TeardropKind::WidthChange, m::TeardropField::Length),
            R::Teardrop(m::TeardropKind::WidthChange, m::TeardropField::MaxLength),
            R::Teardrop(m::TeardropKind::WidthChange, m::TeardropField::Width),
            R::Teardrop(m::TeardropKind::WidthChange, m::TeardropField::MaxWidth),
            R::Teardrop(m::TeardropKind::WidthChange, m::TeardropField::Curved),
            R::Teardrop(m::TeardropKind::WidthChange, m::TeardropField::SkipRatio),
            R::HeightTopMax,
            R::HeightBottomMax,
            R::PairWidth,
            R::PairWidthPreferred,
            R::PairWidthMax,
            R::PairGap,
            R::PairGapPreferred,
            R::PairGapMax,
            R::PairUncoupledMax,
            R::PairSkewMax,
            R::ReturnMargin,
            R::ReturnIgnoreLength,
            R::ReturnStitchMax,
            R::AcuteAngleMin,
        ]
    };

    /// The `diff_pair` values, in page order.
    pub const PAIR: [RuleField; 8] = [
        RuleField::PairWidth,
        RuleField::PairWidthPreferred,
        RuleField::PairWidthMax,
        RuleField::PairGap,
        RuleField::PairGapPreferred,
        RuleField::PairGapMax,
        RuleField::PairUncoupledMax,
        RuleField::PairSkewMax,
    ];

    /// The `return_path` values, in page order.
    pub const RETURN: [RuleField; 3] = [
        RuleField::ReturnMargin,
        RuleField::ReturnIgnoreLength,
        RuleField::ReturnStitchMax,
    ];

    /// One target's `zone_connection` values, in order.
    pub fn connection(target: ConnectionTarget) -> [RuleField; 5] {
        ConnectionValue::ALL.map(|v| RuleField::Connection(target, v))
    }

    /// The min, preferred and max values typed together (one range of a grid kind), or
    /// nothing.
    pub fn range(self) -> &'static [RuleField] {
        use RuleField as R;
        match self {
            R::TrackWidth | R::TrackPreferred | R::TrackMax => {
                &[R::TrackWidth, R::TrackPreferred, R::TrackMax]
            }
            R::ViaDiameter | R::ViaDiameterPreferred | R::ViaDiameterMax => {
                &[R::ViaDiameter, R::ViaDiameterPreferred, R::ViaDiameterMax]
            }
            R::ViaHole | R::ViaHolePreferred | R::ViaHoleMax => {
                &[R::ViaHole, R::ViaHolePreferred, R::ViaHoleMax]
            }
            R::MicroDiameter | R::MicroDiameterPreferred | R::MicroDiameterMax => &[
                R::MicroDiameter,
                R::MicroDiameterPreferred,
                R::MicroDiameterMax,
            ],
            R::MicroHole | R::MicroHolePreferred | R::MicroHoleMax => {
                &[R::MicroHole, R::MicroHolePreferred, R::MicroHoleMax]
            }
            _ => &[],
        }
    }

    /// Whether it is a maximum.
    pub fn is_max(self) -> bool {
        is_max(self.rule().1)
    }

    /// What it holds.
    pub fn kind(self) -> ValueKind {
        use RuleField as R;
        match self {
            R::MaskTop | R::MaskBottom | R::PasteExpansion => ValueKind::Signed,
            R::MaskFromHoleEdge | R::TentViasTop | R::TentViasBottom => ValueKind::Flag,
            R::PastePercent => ValueKind::Percent,
            R::ViaAspectRatio | R::MicroAspectRatio => ValueKind::Ratio,
            R::MicroMaxStack => ValueKind::Count,
            R::Teardrop(_, m::TeardropField::Enabled | m::TeardropField::Curved) => ValueKind::Flag,
            R::Teardrop(
                _,
                m::TeardropField::Length | m::TeardropField::Width | m::TeardropField::SkipRatio,
            ) => ValueKind::SizePercent,
            R::Connection(_, ConnectionValue::Style) => ValueKind::Style,
            R::Connection(_, ConnectionValue::Spokes) => ValueKind::Spokes,
            R::Connection(_, ConnectionValue::Angle) => ValueKind::Angle,
            R::PairSkewMax => ValueKind::Measure,
            R::AcuteAngleMin => ValueKind::Degrees,
            _ => ValueKind::Length,
        }
    }

    /// The rule kind and the value of its records.
    pub fn rule(self) -> (RuleKind, m::RuleField) {
        use m::RuleField as F;
        match self {
            RuleField::Teardrop(kind, field) => (RuleKind::Teardrop, F::Teardrop(kind, field)),
            RuleField::Clearance => (RuleKind::Clearance, F::Value),
            RuleField::ViaHoleClearance => (RuleKind::Clearance, F::HoleVia),
            RuleField::PadHoleClearance => (RuleKind::Clearance, F::HolePad),
            RuleField::TrackWidth => (RuleKind::TrackWidth, F::Min),
            RuleField::TrackPreferred => (RuleKind::TrackWidth, F::Preferred),
            RuleField::TrackMax => (RuleKind::TrackWidth, F::Max),
            RuleField::ViaDiameter => (RuleKind::ViaSize, F::DiameterMin),
            RuleField::ViaDiameterPreferred => (RuleKind::ViaSize, F::DiameterPreferred),
            RuleField::ViaDiameterMax => (RuleKind::ViaSize, F::DiameterMax),
            RuleField::ViaHole => (RuleKind::ViaSize, F::HoleMin),
            RuleField::ViaHolePreferred => (RuleKind::ViaSize, F::HolePreferred),
            RuleField::ViaHoleMax => (RuleKind::ViaSize, F::HoleMax),
            RuleField::ViaAspectRatio => (RuleKind::ViaSize, F::AspectRatioMax),
            RuleField::MicroDiameter => (RuleKind::MicroviaSize, F::DiameterMin),
            RuleField::MicroDiameterPreferred => (RuleKind::MicroviaSize, F::DiameterPreferred),
            RuleField::MicroDiameterMax => (RuleKind::MicroviaSize, F::DiameterMax),
            RuleField::MicroHole => (RuleKind::MicroviaSize, F::HoleMin),
            RuleField::MicroHolePreferred => (RuleKind::MicroviaSize, F::HolePreferred),
            RuleField::MicroHoleMax => (RuleKind::MicroviaSize, F::HoleMax),
            RuleField::MicroAspectRatio => (RuleKind::MicroviaSize, F::AspectRatioMax),
            RuleField::MicroMaxStack => (RuleKind::MicroviaSize, F::MaxStack),
            RuleField::HoleMin => (RuleKind::HoleSize, F::Min),
            RuleField::HoleMax => (RuleKind::HoleSize, F::Max),
            RuleField::AnnularRing => (RuleKind::AnnularRing, F::Min),
            RuleField::HoleToHole => (RuleKind::HoleToHole, F::Min),
            RuleField::EdgeClearance => (RuleKind::EdgeClearance, F::Value),
            RuleField::SilkWidth => (RuleKind::SilkWidth, F::Min),
            RuleField::SilkTextHeight => (RuleKind::SilkTextHeight, F::Min),
            RuleField::SilkToEdge => (RuleKind::SilkToEdge, F::Value),
            RuleField::SilkToMask => (RuleKind::SilkToMask, F::Value),
            RuleField::CourtyardClearance => (RuleKind::CourtyardClearance, F::Value),
            RuleField::DanglingTolerance => (RuleKind::Dangling, F::Tolerance),
            RuleField::MicroSegmentLength => (RuleKind::MicroSegment, F::MaxLength),
            RuleField::MaskTop => (RuleKind::MaskExpansion, F::Top),
            RuleField::MaskBottom => (RuleKind::MaskExpansion, F::Bottom),
            RuleField::MaskFromHoleEdge => (RuleKind::MaskExpansion, F::FromHoleEdge),
            RuleField::TentViasTop => (RuleKind::MaskExpansion, F::TentViasTop),
            RuleField::TentViasBottom => (RuleKind::MaskExpansion, F::TentViasBottom),
            RuleField::PasteExpansion => (RuleKind::PasteExpansion, F::Expansion),
            RuleField::PastePercent => (RuleKind::PasteExpansion, F::Percent),
            RuleField::Connection(t, v) => (RuleKind::ZoneConnection, F::connection_field(t, v)),
            RuleField::HeightTopMax => (RuleKind::ComponentHeight, F::TopMax),
            RuleField::HeightBottomMax => (RuleKind::ComponentHeight, F::BottomMax),
            RuleField::PairWidth => (RuleKind::DiffPair, F::WidthMin),
            RuleField::PairWidthPreferred => (RuleKind::DiffPair, F::WidthPreferred),
            RuleField::PairWidthMax => (RuleKind::DiffPair, F::WidthMax),
            RuleField::PairGap => (RuleKind::DiffPair, F::GapMin),
            RuleField::PairGapPreferred => (RuleKind::DiffPair, F::GapPreferred),
            RuleField::PairGapMax => (RuleKind::DiffPair, F::GapMax),
            RuleField::PairUncoupledMax => (RuleKind::DiffPair, F::UncoupledLengthMax),
            RuleField::PairSkewMax => (RuleKind::DiffPair, F::SkewMax),
            RuleField::ReturnMargin => (RuleKind::ReturnPath, F::Margin),
            RuleField::ReturnIgnoreLength => (RuleKind::ReturnPath, F::IgnoreLength),
            RuleField::ReturnStitchMax => (RuleKind::ReturnPath, F::MaxStitchDistance),
            RuleField::AcuteAngleMin => (RuleKind::AcuteAngle, F::AngleMin),
        }
    }

    /// Its name in problem fields, such as `track_width.preferred`.
    pub fn id(self) -> String {
        let (kind, field) = self.rule();
        format!("{}.{}", kind.id(), field.path())
    }

    /// Its length on `pcb`'s board-wide record; `None` too where the board has no
    /// board-wide record of its kind (`return_path`).
    pub fn get(self, pcb: &PcbDocument) -> Option<Nm> {
        let (kind, field) = self.rule();
        pcb.board_rule_of(kind)?.values.length(field)
    }

    /// Its value in `values` as drafted text; empty when they leave it out.
    pub fn text_in(self, values: &RuleValues) -> String {
        values
            .get(self.rule().1)
            .map_or_else(String::new, value_text)
    }

    /// Its value on `pcb`'s board-wide record, as text; empty where the board has none.
    pub fn board_text(self, pcb: &PcbDocument) -> String {
        pcb.board_rule_of(self.rule().0)
            .map_or_else(String::new, |r| self.text_in(&r.values))
    }

    /// Its value on `class`'s record, as text; empty with no record.
    pub fn class_text(self, pcb: &PcbDocument, class: Uuid) -> String {
        pcb.class_rule(self.rule().0, class)
            .map_or_else(String::new, |r| self.text_in(&r.values))
    }

    /// The length a Fab Preset seeds it with.
    pub fn seed(self, rules: &FabRules) -> Option<Nm> {
        self.seed_values(rules)?.length(self.rule().1)
    }

    /// The value a Fab Preset seeds it with, as text.
    pub fn seed_text(self, rules: &FabRules) -> Option<String> {
        let text = self.text_in(&self.seed_values(rules)?);
        (!text.is_empty()).then_some(text)
    }

    fn seed_values(self, rules: &FabRules) -> Option<RuleValues> {
        let kind = self.rule().0;
        reda_engine::pcb::seed_rules(rules)
            .into_iter()
            .chain(reda_engine::pcb::silk_rules(rules))
            .find(|(k, _)| *k == kind)
            .map(|(_, v)| v)
    }

    /// Reads typed `text` as the param value `pcb.rules.set` takes; `Ok(None)` when it
    /// is empty.
    pub fn parse(self, text: &str) -> Result<Option<Value>, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let one_of = |options: &[&str], message: String| {
            options.contains(&text).then_some(()).ok_or(message)
        };
        Ok(Some(match self.kind() {
            // A height maximum of zero would refuse every part: empty means no limit.
            ValueKind::Length if self.rule().0 == RuleKind::ComponentHeight => {
                match optional(text)? {
                    Some(n) if n.0 > 0 => json!(n.0),
                    _ => return Err(tr!("board-setup-not-positive")),
                }
            }
            ValueKind::Length => json!(optional(text)?.map_or(0, |n| n.0)),
            ValueKind::Signed => json!(signed(text)?.map_or(0, |n| n.0)),
            ValueKind::Flag => match text {
                "true" => json!(true),
                "false" => json!(false),
                _ => return Err(tr!("board-setup-not-a-flag")),
            },
            ValueKind::SizePercent => json!(
                text.trim_end_matches('%')
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| tr!("board-setup-not-a-size-percent"))?
            ),
            ValueKind::Percent => {
                let number = text.trim_end_matches('%').trim().parse::<i32>();
                match number {
                    Ok(p) if p > -100 => json!(p),
                    _ => return Err(tr!("board-setup-not-a-percent")),
                }
            }
            ValueKind::Style => {
                one_of(&STYLES, tr!("board-setup-not-a-style"))?;
                json!(text)
            }
            ValueKind::Spokes => {
                one_of(&SPOKES, tr!("board-setup-not-spokes"))?;
                json!(text.parse::<u8>().expect("a listed count"))
            }
            ValueKind::Angle => {
                one_of(&ANGLES, tr!("board-setup-not-an-angle"))?;
                json!(text.parse::<i64>().expect("a listed angle") * 1000)
            }
            ValueKind::Degrees => {
                let degrees = text.trim_end_matches('°').trim();
                match reda_engine::model::geom::Millideg::parse(&format!("{degrees}deg")) {
                    Ok(a) if (0..=180_000).contains(&a.0) => json!(a.0),
                    _ => return Err(tr!("board-setup-not-degrees")),
                }
            }
            ValueKind::Ratio => {
                json!(milli_ratio(text).ok_or_else(|| tr!("board-setup-not-a-ratio"))?)
            }
            ValueKind::Count => match text.parse::<u8>() {
                Ok(n) if n > 0 => json!(n),
                _ => return Err(tr!("board-setup-not-a-count")),
            },
            ValueKind::Measure => match LengthOrTime::parse(text) {
                Ok(m) if !m.is_negative() => json!(m.to_string()),
                _ => return Err(tr!("board-setup-not-a-measure")),
            },
        }))
    }

    /// Typed `text` as the value a record holds; `Ok(None)` when it is empty.
    pub fn value(self, text: &str) -> Result<Option<RuleValue>, String> {
        let Some(param) = self.parse(text)? else {
            return Ok(None);
        };
        let int = param.as_i64().unwrap_or_default();
        let narrow = |n: i64| u32::try_from(n).unwrap_or_default();
        Ok(Some(match self.kind() {
            ValueKind::Length | ValueKind::Signed => RuleValue::Length(Nm(int)),
            ValueKind::Flag => RuleValue::Flag(param.as_bool().unwrap_or_default()),
            ValueKind::SizePercent => RuleValue::UnsignedPercent(narrow(int)),
            ValueKind::Percent => RuleValue::Percent(i32::try_from(int).unwrap_or_default()),
            ValueKind::Style => {
                RuleValue::Style(serde_json::from_value(param).map_err(|e| e.to_string())?)
            }
            ValueKind::Spokes | ValueKind::Count => {
                RuleValue::Count(u8::try_from(int).unwrap_or_default())
            }
            ValueKind::Angle | ValueKind::Degrees => {
                RuleValue::Angle(reda_engine::model::geom::Millideg(int))
            }
            ValueKind::Ratio => RuleValue::MilliRatio(narrow(int)),
            ValueKind::Measure => RuleValue::Measure(
                param
                    .as_str()
                    .and_then(|t| LengthOrTime::parse(t).ok())
                    .ok_or_else(|| tr!("board-setup-not-a-measure"))?,
            ),
        }))
    }

    /// Why typed `text` is not a valid value, if it is not; `required` refuses an empty
    /// one.
    pub fn check(self, text: &str, required: bool) -> Result<(), String> {
        match self.parse(text)? {
            None if required => Err(match self.kind() {
                ValueKind::Length | ValueKind::Signed => tr!("board-setup-required"),
                _ => tr!("board-setup-required-value"),
            }),
            _ => Ok(()),
        }
    }

    /// Whether a board-wide record can hold this field. A Via type supplies its
    /// starting size unless a Net Class overrides it, for drilled and micro Vias alike.
    pub fn applies_board_wide(self) -> bool {
        !matches!(
            self,
            Self::ViaDiameterPreferred
                | Self::ViaHolePreferred
                | Self::MicroDiameterPreferred
                | Self::MicroHolePreferred
        )
    }

    /// Whether the board-wide record must hold it.
    pub fn required(self) -> bool {
        let (kind, field) = self.rule();
        kind.required().contains(&field)
    }

    /// The name of what it limits, such as "Track width", for the min, preferred and max
    /// values alike.
    fn base_name(self) -> String {
        match self {
            RuleField::Clearance => tr!("board-setup-clearance"),
            RuleField::ViaHoleClearance => tr!("rule-via-hole-clearance"),
            RuleField::PadHoleClearance => tr!("rule-pad-hole-clearance"),
            RuleField::TrackWidth | RuleField::TrackPreferred | RuleField::TrackMax => {
                tr!("board-setup-track-width")
            }
            RuleField::ViaDiameter
            | RuleField::ViaDiameterPreferred
            | RuleField::ViaDiameterMax => {
                tr!("board-setup-via-diameter")
            }
            RuleField::ViaHole | RuleField::ViaHolePreferred | RuleField::ViaHoleMax => {
                tr!("board-setup-via-hole")
            }
            RuleField::ViaAspectRatio => tr!("board-setup-via-aspect-ratio"),
            RuleField::MicroDiameter
            | RuleField::MicroDiameterPreferred
            | RuleField::MicroDiameterMax => tr!("board-setup-microvia-diameter"),
            RuleField::MicroHole | RuleField::MicroHolePreferred | RuleField::MicroHoleMax => {
                tr!("board-setup-microvia-hole")
            }
            RuleField::MicroAspectRatio => tr!("board-setup-microvia-aspect-ratio"),
            RuleField::MicroMaxStack => tr!("board-setup-microvia-max-stack"),
            RuleField::HoleMin | RuleField::HoleMax => tr!("board-setup-pad-hole"),
            RuleField::AnnularRing => tr!("board-setup-annular-ring"),
            RuleField::HoleToHole => tr!("board-setup-hole-to-hole"),
            RuleField::EdgeClearance => tr!("board-setup-edge-clearance"),
            RuleField::SilkWidth => tr!("board-setup-silk-width"),
            RuleField::SilkTextHeight => tr!("board-setup-silk-text-height"),
            RuleField::SilkToEdge => tr!("board-setup-silk-to-edge"),
            RuleField::SilkToMask => tr!("board-setup-silk-to-mask"),
            RuleField::CourtyardClearance => tr!("board-setup-courtyard-clearance"),
            RuleField::DanglingTolerance => tr!("board-setup-dangling-tolerance"),
            RuleField::MicroSegmentLength => tr!("board-setup-micro-segment-length"),
            RuleField::AcuteAngleMin => tr!("board-setup-acute-angle-min"),
            RuleField::MaskTop => tr!("board-setup-mask-top"),
            RuleField::MaskBottom => tr!("board-setup-mask-bottom"),
            RuleField::MaskFromHoleEdge => tr!("board-setup-mask-from-hole-edge"),
            RuleField::TentViasTop => tr!("board-setup-tent-top"),
            RuleField::TentViasBottom => tr!("board-setup-tent-bottom"),
            RuleField::PasteExpansion => tr!("board-setup-paste-expansion"),
            RuleField::PastePercent => tr!("board-setup-paste-percent"),
            RuleField::Teardrop(_, field) => tear_field_name(field),
            RuleField::HeightTopMax => tr!("board-setup-height-top-max"),
            RuleField::HeightBottomMax => tr!("board-setup-height-bottom-max"),
            RuleField::PairWidth | RuleField::PairWidthPreferred | RuleField::PairWidthMax => {
                tr!("board-setup-pair-width")
            }
            RuleField::PairGap | RuleField::PairGapPreferred | RuleField::PairGapMax => {
                tr!("board-setup-pair-gap")
            }
            RuleField::PairUncoupledMax => tr!("board-setup-pair-uncoupled"),
            RuleField::PairSkewMax => tr!("board-setup-pair-skew"),
            RuleField::ReturnMargin => tr!("board-setup-return-margin"),
            RuleField::ReturnIgnoreLength => tr!("board-setup-return-ignore-length"),
            RuleField::ReturnStitchMax => tr!("board-setup-return-stitch-max"),
            RuleField::Connection(t, v) => tr!(
                "board-setup-connection",
                target = target_name(t),
                value = connection_value_name(v)
            ),
        }
    }

    /// Whether it is one of the values outside the min/preferred/max families, which
    /// are named plainly: so are a Via aspect ratio and the micro Via stack, whose names
    /// already say they are maximums.
    fn plain(self) -> bool {
        matches!(
            self.kind(),
            ValueKind::Ratio | ValueKind::Count | ValueKind::Measure
        ) || self == RuleField::PairUncoupledMax
            || matches!(
                self.rule().0,
                RuleKind::SilkWidth
                    | RuleKind::SilkTextHeight
                    | RuleKind::CourtyardClearance
                    | RuleKind::Dangling
                    | RuleKind::MicroSegment
                    | RuleKind::MaskExpansion
                    | RuleKind::PasteExpansion
                    | RuleKind::ZoneConnection
                    | RuleKind::Teardrop
                    | RuleKind::ComponentHeight
                    | RuleKind::ReturnPath
                    | RuleKind::AcuteAngle
            )
    }

    /// Its name for the user: "Track width" for a minimum, "Preferred Track width".
    pub fn name(self) -> String {
        let base = self.base_name();
        if self.plain() {
            return base;
        }
        match self.rule().1 {
            f if f.is_preferred() => tr!("board-setup-preferred", rule = base),
            f if is_max(f) => tr!("board-setup-maximum", rule = base),
            _ => base,
        }
    }

    /// The label of its board-wide field, such as "Board-wide minimum Clearance (mm)".
    pub fn board_wide_label(self) -> String {
        let rule = self.base_name();
        if self.plain() {
            return match self.kind() {
                ValueKind::Length | ValueKind::Signed => tr!("board-setup-value", rule = rule),
                ValueKind::Percent | ValueKind::SizePercent => {
                    tr!("board-setup-value-percent", rule = rule)
                }
                ValueKind::Angle | ValueKind::Degrees => {
                    tr!("board-setup-value-degrees", rule = rule)
                }
                _ => rule,
            };
        }
        match self.rule().1 {
            f if f.is_preferred() => tr!("board-setup-board-wide-preferred", rule = rule),
            f if is_max(f) => tr!("board-setup-board-wide-maximum", rule = rule),
            _ => tr!("board-setup-board-wide", rule = rule),
        }
    }

    /// The problem field of the board-wide value.
    pub fn problem_field(self) -> String {
        format!("rule/{}", self.id())
    }

    /// Whether `draft` holds a valid value other than the Project's: the param value
    /// (`null` to clear it).
    pub fn changed(self, value: &str, base: &str) -> Option<Value> {
        let now = self.parse(value).ok()?;
        let was = self.parse(base).ok().flatten();
        (now != was).then(|| now.unwrap_or(Value::Null))
    }
}

/// A record's value as drafted text; empty for one the dialog does not draft.
pub fn value_text(value: RuleValue) -> String {
    match value {
        RuleValue::Length(n) => mm(n),
        RuleValue::Flag(b) => b.to_string(),
        RuleValue::Percent(p) => p.to_string(),
        RuleValue::UnsignedPercent(p) => p.to_string(),
        RuleValue::MilliRatio(n) => reda_engine::model::geom::exact_decimal(i64::from(n), 1000),
        RuleValue::Count(n) => n.to_string(),
        RuleValue::Angle(a) => mm(Nm(a.0 * 1000)),
        RuleValue::Style(s) => serde_json::to_value(s)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
        RuleValue::Measure(m) => m.to_string(),
        RuleValue::Mode(_) | RuleValue::Area(_) => String::new(),
    }
}

/// Whether a record value is a maximum.
fn is_max(field: m::RuleField) -> bool {
    use m::RuleField as F;
    matches!(
        field,
        F::Max
            | F::DiameterMax
            | F::HoleMax
            | F::WidthMax
            | F::GapMax
            | F::UncoupledLengthMax
            | F::SkewMax
    )
}

/// A ratio typed as a decimal, such as `0.9` or `5.333` (a trailing `:1` is allowed), in
/// thousandths; `None` unless it is above 0 with at most three decimals.
fn milli_ratio(text: &str) -> Option<u32> {
    let text = text.strip_suffix(":1").unwrap_or(text).trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty())
        || !digits(whole)
        || !digits(fraction)
        || fraction.len() > 3
    {
        return None;
    }
    let whole: u32 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let fraction: u32 = format!("{fraction:0<3}").parse().ok()?;
    let value = whole.checked_mul(1000)?.checked_add(fraction)?;
    (value > 0).then_some(value)
}

/// `values` as `pcb.rules.set` takes them: `{"min": 1}` or `{"diameter": {"min": 1}}`.
pub(super) fn values_param(values: &[(m::RuleField, Value)]) -> Value {
    let mut out = Map::new();
    for (field, value) in values {
        match field.path().split_once('.') {
            Some((outer, inner)) => {
                let entry = out
                    .entry(outer.to_owned())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Value::Object(map) = entry {
                    map.insert(inner.to_owned(), value.clone());
                }
            }
            None => {
                out.insert(field.path().to_owned(), value.clone());
            }
        }
    }
    Value::Object(out)
}

/// Changed values grouped by rule kind, in kind order.
pub(super) fn by_kind(
    changes: impl Iterator<Item = (RuleField, Value)>,
) -> BTreeMap<RuleKind, Vec<(m::RuleField, Value)>> {
    let mut out: BTreeMap<RuleKind, Vec<_>> = BTreeMap::new();
    for (rule, value) in changes {
        let (kind, field) = rule.rule();
        out.entry(kind).or_default().push((field, value));
    }
    out
}
