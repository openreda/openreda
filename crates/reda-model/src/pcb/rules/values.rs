//! The values a rule record sets, and how they are written: [`RuleValues`] holds them by
//! field, and a `length` record's `min` and `max`, which are lengths or times as typed, sit
//! beside the other kinds' `min` and `max` lengths. The file and the Rules File write both
//! as `min` and `max`: a length as integer nanometres, a length or a time as text with its
//! unit. An `acute_angle` record's `min` (an angle) and a `via_count` record's `max` (a
//! count) are written as integers there too, and only the record's kind tells them from a
//! length: [`RuleValues::settle`] moves them to their own fields once the kind is known.

use reda_geom::{LengthOrTime, Millideg, Nm};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    AspectRatioLimit, Bounds, HoleRuleValues, LengthMax, MeasureMax, SilkMaskMode, TeardropValues,
    ViaRuleValues,
};
use crate::Uuid;
use crate::pad::ZoneConnection;

/// A `length` record's limits, each a length or a time with its unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeasureBounds {
    pub min: Option<LengthOrTime>,
    pub max: Option<LengthOrTime>,
}

impl MeasureBounds {
    pub fn is_empty(&self) -> bool {
        *self == MeasureBounds::default()
    }
}

/// The values a rule record sets. Which ones a record may hold depends on its kind
/// ([`RuleKind::fields`](super::RuleKind::fields)); every one left out is inherited.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(from = "RawValues<T>", into = "RawValues<T>")]
#[serde(bound(
    serialize = "T: Serialize + Clone",
    deserialize = "T: Deserialize<'de>"
))]
#[schemars(bound = "T: JsonSchema")]
pub struct RuleValues<T = Uuid> {
    /// The ordered permissions of a Via Span Net Class record. An explicit empty list allows all types.
    pub allowed: Option<Vec<T>>,
    pub value: Option<Nm>,
    /// Clearance only: Pads within one Footprint need no clearance from each other.
    pub ignore_pad_to_pad: Option<bool>,
    /// Clearance only, board-wide only: every Keepout edge is exact, with no clearance.
    pub zero_keepout_clearance: Option<bool>,
    pub min: Option<Nm>,
    pub preferred: Option<Nm>,
    pub max: Option<Nm>,
    /// `length` only: the limits, each a length or a time as typed. Written as `min` and
    /// `max`.
    pub limits: Option<Box<MeasureBounds>>,
    /// Via size only: the Via's copper diameter.
    pub diameter: Option<Bounds>,
    /// Via size limits or clearance to a plated hole.
    pub hole: Option<Box<HoleRuleValues>>,
    pub aspect_ratio: Option<AspectRatioLimit>,
    /// Maximum number of micro Vias meeting end to end in one Via Stack.
    pub max_stack: Option<u8>,
    pub top: Option<Nm>,
    pub bottom: Option<Nm>,
    pub from_hole_edge: Option<bool>,
    pub tent_vias_top: Option<bool>,
    pub tent_vias_bottom: Option<bool>,
    pub expansion: Option<Nm>,
    /// Signed change in area in percent, strictly above -100.
    pub percent: Option<i32>,
    /// `silk_to_mask` only: what silkscreen keeps its distance from.
    pub mode: Option<SilkMaskMode>,
    /// `dangling` only: stubs up to this long pass.
    pub tolerance: Option<Nm>,
    /// `micro_segment` only: Tracks up to this long are micro-segments.
    pub max_length: Option<Nm>,
    /// `dead_copper` only: pieces of fill up to this area, in square nanometres, pass.
    pub min_area: Option<i64>,
    /// `zone_connection` only: how fills join through-hole Pads.
    pub through_hole: Option<ZoneConnection>,
    /// `zone_connection` only: how fills join SMD Pads.
    pub smd: Option<ZoneConnection>,
    /// `zone_connection` only: how fills join Vias.
    pub via: Option<Box<ViaRuleValues>>,
    pub through_hole_pad: Option<TeardropValues>,
    pub smd_pad: Option<TeardropValues>,
    pub width_change: Option<TeardropValues>,
    /// `component_height` only: the tallest Footprint `height` allowed on the top side.
    pub top_max: Option<Nm>,
    /// `component_height` only: the tallest Footprint `height` allowed on the bottom side.
    pub bottom_max: Option<Nm>,
    // Boxed, as `gap` is, so a record stays small for the kinds that never set them.
    /// `diff_pair` only: the Track width of the pair's Nets.
    pub width: Option<Box<Bounds>>,
    /// `diff_pair` only: the edge-to-edge distance between the pair's two Tracks.
    pub gap: Option<Box<Bounds>>,
    /// `diff_pair` only: the longest total uncoupled length allowed.
    pub uncoupled_length: Option<LengthMax>,
    /// `diff_pair` only: the largest length or delay difference between the two Nets.
    pub skew: Option<MeasureMax>,
    /// `track_width` and `diff_pair` only: the Impedance Profile, by name, whose row on each
    /// Layer supplies the preferred width (and gap) and the width limits the record leaves
    /// unset. Kept when no profile has the name.
    pub profile: Option<String>,
    /// `return_path` only: how far the reference copper must reach past each edge of a
    /// Track.
    pub margin: Option<Nm>,
    /// `return_path` only: a break shorter than this, along the Track, is not reported.
    pub ignore_length: Option<Nm>,
    /// `return_path` only: the furthest a Return Via may be from a signal Via that
    /// changes Reference Layer.
    pub max_stitch_distance: Option<Nm>,
    /// `acute_angle` only: the sharpest angle allowed. Written as `min`.
    pub angle_min: Option<Millideg>,
    /// `via_count` only: the most Vias allowed. Written as `max`.
    pub count_max: Option<u8>,
}

/// A limit as written: a length in nanometres, or a length or a time with its unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
enum RawLimit {
    Length(Nm),
    Measure(LengthOrTime),
}

/// [`RuleValues`] as the file writes them.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(bound(serialize = "T: Serialize", deserialize = "T: Deserialize<'de>"))]
#[schemars(rename = "RuleValues", bound = "T: JsonSchema")]
struct RawValues<T> {
    /// The ordered permissions of a Via Span Net Class record. An explicit empty list allows all types.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allowed: Option<Vec<T>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<Nm>,
    /// Clearance only: Pads within one Footprint need no clearance from each other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ignore_pad_to_pad: Option<bool>,
    /// Clearance only, board-wide only: every Keepout edge is exact, with no clearance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    zero_keepout_clearance: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// A lower limit: a length in nm, for `length` a length or a time with its unit, for
    /// `acute_angle` an angle in millidegrees.
    min: Option<RawLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preferred: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// An upper limit: a length in nm, for `length` a length or a time with its unit, for
    /// `via_count` a number of Vias.
    max: Option<RawLimit>,
    /// Via size only: the Via's copper diameter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    diameter: Option<Bounds>,
    /// Via size limits or clearance to a plated hole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hole: Option<HoleRuleValues>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    aspect_ratio: Option<AspectRatioLimit>,
    /// Maximum number of micro Vias meeting end to end in one Via Stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_stack: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    top: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bottom: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from_hole_edge: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tent_vias_top: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tent_vias_bottom: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expansion: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Signed change in area in percent, strictly above -100.
    percent: Option<i32>,
    /// `silk_to_mask` only: what silkscreen keeps its distance from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<SilkMaskMode>,
    /// `dangling` only: stubs up to this long pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tolerance: Option<Nm>,
    /// `micro_segment` only: Tracks up to this long are micro-segments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_length: Option<Nm>,
    /// `dead_copper` only: pieces of fill up to this area, in square nanometres, pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    min_area: Option<i64>,
    /// `zone_connection` only: how fills join through-hole Pads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    through_hole: Option<ZoneConnection>,
    /// `zone_connection` only: how fills join SMD Pads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    smd: Option<ZoneConnection>,
    /// `zone_connection` only: how fills join Vias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    via: Option<ViaRuleValues>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    through_hole_pad: Option<TeardropValues>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    smd_pad: Option<TeardropValues>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    width_change: Option<TeardropValues>,
    /// `component_height` only: the tallest Footprint `height` allowed on the top side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    top_max: Option<Nm>,
    /// `component_height` only: the tallest Footprint `height` allowed on the bottom side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bottom_max: Option<Nm>,
    // Boxed, as `gap` is, so a record stays small for the kinds that never set them.
    /// `diff_pair` only: the Track width of the pair's Nets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    width: Option<Box<Bounds>>,
    /// `diff_pair` only: the edge-to-edge distance between the pair's two Tracks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gap: Option<Box<Bounds>>,
    /// `diff_pair` only: the longest total uncoupled length allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    uncoupled_length: Option<LengthMax>,
    /// `diff_pair` only: the largest length or delay difference between the two Nets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skew: Option<MeasureMax>,
    /// `track_width` and `diff_pair` only: the Impedance Profile, by name, whose row on each
    /// Layer supplies the preferred width (and gap) and the width limits the record leaves
    /// unset. Kept when no profile has the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    /// `return_path` only: how far the reference copper must reach past each edge of a
    /// Track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    margin: Option<Nm>,
    /// `return_path` only: a break shorter than this, along the Track, is not reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ignore_length: Option<Nm>,
    /// `return_path` only: the furthest a Return Via may be from a signal Via that
    /// changes Reference Layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_stitch_distance: Option<Nm>,
}

impl<T> From<RawValues<T>> for RuleValues<T> {
    fn from(raw: RawValues<T>) -> RuleValues<T> {
        let length = |l: Option<RawLimit>| match l {
            Some(RawLimit::Length(n)) => Some(n),
            _ => None,
        };
        let measure = |l: Option<RawLimit>| match l {
            Some(RawLimit::Measure(m)) => Some(m),
            _ => None,
        };
        let limits = MeasureBounds {
            min: measure(raw.min),
            max: measure(raw.max),
        };
        RuleValues {
            allowed: raw.allowed,
            value: raw.value,
            ignore_pad_to_pad: raw.ignore_pad_to_pad,
            zero_keepout_clearance: raw.zero_keepout_clearance,
            min: length(raw.min),
            preferred: raw.preferred,
            max: length(raw.max),
            diameter: raw.diameter,
            hole: raw.hole.map(Box::new),
            aspect_ratio: raw.aspect_ratio,
            max_stack: raw.max_stack,
            top: raw.top,
            bottom: raw.bottom,
            from_hole_edge: raw.from_hole_edge,
            tent_vias_top: raw.tent_vias_top,
            tent_vias_bottom: raw.tent_vias_bottom,
            expansion: raw.expansion,
            percent: raw.percent,
            mode: raw.mode,
            tolerance: raw.tolerance,
            max_length: raw.max_length,
            min_area: raw.min_area,
            through_hole: raw.through_hole,
            smd: raw.smd,
            via: raw.via.map(Box::new),
            through_hole_pad: raw.through_hole_pad,
            smd_pad: raw.smd_pad,
            width_change: raw.width_change,
            top_max: raw.top_max,
            bottom_max: raw.bottom_max,
            width: raw.width,
            gap: raw.gap,
            uncoupled_length: raw.uncoupled_length,
            skew: raw.skew,
            profile: raw.profile,
            margin: raw.margin,
            ignore_length: raw.ignore_length,
            max_stitch_distance: raw.max_stitch_distance,
            limits: (!limits.is_empty()).then(|| Box::new(limits)),
            angle_min: None,
            count_max: None,
        }
    }
}

impl<T> From<RuleValues<T>> for RawValues<T> {
    fn from(v: RuleValues<T>) -> RawValues<T> {
        let limits = v.bounds();
        RawValues {
            allowed: v.allowed,
            value: v.value,
            ignore_pad_to_pad: v.ignore_pad_to_pad,
            zero_keepout_clearance: v.zero_keepout_clearance,
            min: v
                .min
                .or(v.angle_min.map(|a| Nm(a.0)))
                .map(RawLimit::Length)
                .or(limits.min.map(RawLimit::Measure)),
            preferred: v.preferred,
            max: v
                .max
                .or(v.count_max.map(|n| Nm(i64::from(n))))
                .map(RawLimit::Length)
                .or(limits.max.map(RawLimit::Measure)),
            diameter: v.diameter,
            hole: v.hole.map(|h| *h),
            aspect_ratio: v.aspect_ratio,
            max_stack: v.max_stack,
            top: v.top,
            bottom: v.bottom,
            from_hole_edge: v.from_hole_edge,
            tent_vias_top: v.tent_vias_top,
            tent_vias_bottom: v.tent_vias_bottom,
            expansion: v.expansion,
            percent: v.percent,
            mode: v.mode,
            tolerance: v.tolerance,
            max_length: v.max_length,
            min_area: v.min_area,
            through_hole: v.through_hole,
            smd: v.smd,
            via: v.via.map(|via| *via),
            through_hole_pad: v.through_hole_pad,
            smd_pad: v.smd_pad,
            width_change: v.width_change,
            top_max: v.top_max,
            bottom_max: v.bottom_max,
            width: v.width,
            gap: v.gap,
            uncoupled_length: v.uncoupled_length,
            skew: v.skew,
            profile: v.profile,
            margin: v.margin,
            ignore_length: v.ignore_length,
            max_stitch_distance: v.max_stitch_distance,
        }
    }
}

impl<T> RuleValues<T> {
    /// A `length` record's limits, empty where none is set.
    pub fn bounds(&self) -> MeasureBounds {
        self.limits.as_deref().copied().unwrap_or_default()
    }

    /// Retain every scalar setting while translating Via type permissions between
    /// board-local identities and the physical spans in a Rules File.
    pub fn with_allowed<U>(self, allowed: Option<Vec<U>>) -> RuleValues<U> {
        RuleValues {
            allowed,
            value: self.value,
            ignore_pad_to_pad: self.ignore_pad_to_pad,
            zero_keepout_clearance: self.zero_keepout_clearance,
            min: self.min,
            preferred: self.preferred,
            max: self.max,
            limits: self.limits,
            diameter: self.diameter,
            hole: self.hole,
            aspect_ratio: self.aspect_ratio,
            max_stack: self.max_stack,
            top: self.top,
            bottom: self.bottom,
            from_hole_edge: self.from_hole_edge,
            tent_vias_top: self.tent_vias_top,
            tent_vias_bottom: self.tent_vias_bottom,
            expansion: self.expansion,
            percent: self.percent,
            mode: self.mode,
            tolerance: self.tolerance,
            max_length: self.max_length,
            min_area: self.min_area,
            through_hole: self.through_hole,
            smd: self.smd,
            via: self.via,
            through_hole_pad: self.through_hole_pad,
            smd_pad: self.smd_pad,
            width_change: self.width_change,
            top_max: self.top_max,
            bottom_max: self.bottom_max,
            width: self.width,
            gap: self.gap,
            uncoupled_length: self.uncoupled_length,
            skew: self.skew,
            profile: self.profile,
            margin: self.margin,
            ignore_length: self.ignore_length,
            max_stitch_distance: self.max_stitch_distance,
            angle_min: self.angle_min,
            count_max: self.count_max,
        }
    }

    /// Moves an integer `min` or `max` read from a file to the field the record's `kind`
    /// gives it: an `acute_angle` `min` is an angle, a `via_count` `max` a count. A `max`
    /// out of the count's range stays a length, which the record's kind then refuses.
    pub fn settle(&mut self, kind: super::RuleKind) {
        match kind {
            super::RuleKind::AcuteAngle => {
                if let Some(min) = self.min.take() {
                    self.angle_min = Some(Millideg(min.0));
                }
            }
            super::RuleKind::ViaCount => {
                if let Some(n) = self.max.and_then(|max| u8::try_from(max.0).ok()) {
                    self.max = None;
                    self.count_max = Some(n);
                }
            }
            _ => {}
        }
    }
}
