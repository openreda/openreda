//! Setting design rule records and applying a Fab Preset's rules. The DRC severities are
//! set with `drc.set_severity` ([`super::drc`]).

use reda_command::{
    Angle, AreaValue, AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta,
    Registry, Unavailable,
};
use reda_model::geom::{LengthOrTime, Millideg, Nm};
use reda_model::{
    ConnectionTarget, ConnectionValue, DesignRule, FabRules, InDocument, Object, PcbDocument,
    Project, RuleField, RuleKind, RuleScope, RuleValue, Uuid,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{needs_pcb, nullable, pcb};
use crate::board::seed_rules;

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(RulesSet);
    registry.add(RulesValidate);
    registry.add(RulesApplicable);
    registry.add(RulesAffected);
    registry.add(RulesSaveAsPreset);
    registry.add(FabPresetDiff);
    registry.add(FabPresetApply);
}

/// A range's values to change; `null` clears one.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BoundsParam {
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub min: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub preferred: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub max: Option<Option<Length>>,
}

/// A maximum length; `null` clears it.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LengthMaxParam {
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub max: Option<Option<Length>>,
}

/// A `min` or `max`: a length as integer nanometres or text with its unit (`"1.27mm"`);
/// for a `length` record a length or a time with its unit (`"40mm"`, `"250ps"`); for an
/// `acute_angle` record's `min` an angle as integer millidegrees or text (`"45deg"`); for
/// a `via_count` record's `max` a whole number of Vias, 0 to 255.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum LimitParam {
    Nanometres(i64),
    Text(String),
}

impl LimitParam {
    /// The value for a record of `kind` at `pointer`: a length or a time as typed for
    /// `length`, an angle for `acute_angle`, a count for `via_count`, a length for every
    /// other kind.
    fn value(&self, kind: RuleKind, pointer: &str) -> Result<RuleValue, CommandError> {
        let refuse = |why: String| CommandError::invalid_params(pointer, why);
        if kind == RuleKind::AcuteAngle {
            return match self {
                LimitParam::Nanometres(n) => Ok(RuleValue::Angle(Millideg(*n))),
                LimitParam::Text(t) => Millideg::parse(t)
                    .map(RuleValue::Angle)
                    .map_err(|e| refuse(e.to_string())),
            };
        }
        if kind == RuleKind::ViaCount {
            return match self {
                LimitParam::Nanometres(n) => u8::try_from(*n)
                    .map(RuleValue::Count)
                    .map_err(|_| refuse("a Via count is a whole number from 0 to 255".into())),
                LimitParam::Text(_) => {
                    Err(refuse("a Via count is a whole number from 0 to 255".into()))
                }
            };
        }
        if kind == RuleKind::Length {
            let text = match self {
                LimitParam::Nanometres(n) => format!("{n}nm"),
                LimitParam::Text(t) => t.clone(),
            };
            return LengthOrTime::parse(&text)
                .map(RuleValue::Measure)
                .map_err(|e| refuse(e.to_string()));
        }
        match self {
            LimitParam::Nanometres(n) => Ok(RuleValue::Length(Nm(*n))),
            LimitParam::Text(t) => Nm::parse(t)
                .map(RuleValue::Length)
                .map_err(|e| refuse(e.to_string())),
        }
    }
}

/// A maximum that is a length or a time, as text with its unit (`"0.1mm"` or `"5ps"`);
/// `null` clears it.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MeasureMaxParam {
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<LengthOrTime>")]
    pub max: Option<Option<LengthOrTime>>,
}

/// Depth-to-hole maximum in thousandths (8000 is 8:1); null clears the maximum.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AspectRatioParam {
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<u32>")]
    pub max: Option<Option<u32>>,
}

/// Either the Via size range or plated hole clearance values, according to rule kind.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HoleParam {
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub min: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub preferred: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub max: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub via: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub pad: Option<Option<Length>>,
}

/// A Zone connection's values to change; `null` clears one.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConnectionParam {
    /// `relief`, `solid` or `none`.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<reda_model::ConnectionStyle>")]
    pub style: Option<Option<reda_model::ConnectionStyle>>,
    /// 2 or 4.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<u8>")]
    pub spokes: Option<Option<u8>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub spoke_width: Option<Option<Length>>,
    /// The clear ring around a relieved or unconnected object.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub gap: Option<Option<Length>>,
    /// 0, 45 or 90 degrees in the object's own frame.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Angle>")]
    pub angle: Option<Option<Angle>>,
}

/// The shape properties edited independently on one Teardrop target. Null clears a scoped override.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TeardropParam {
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<bool>")]
    pub enabled: Option<Option<bool>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<u32>")]
    pub length: Option<Option<u32>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub max_length: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<u32>")]
    pub width: Option<Option<u32>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub max_width: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<bool>")]
    pub curved: Option<Option<bool>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<u32>")]
    pub skip_ratio: Option<Option<u32>>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ViaParam {
    Connection(ConnectionParam),
    Teardrop(TeardropParam),
}

/// The values to change; those left out keep theirs, and `null` clears one. Which a kind
/// holds: `clearance` `value`, `hole {via, pad}`, `ignore_pad_to_pad` and (board-wide only)
/// `zero_keepout_clearance`; `track_width` `min`, `preferred`
/// and `max`; `via_size` `diameter` and `hole`, each `{min, preferred, max}`;
/// `hole_size` `min` and `max`; `annular_ring` and `hole_to_hole` `min`;
/// `edge_clearance`, `silk_to_edge` and `courtyard_clearance` `value`; `silk_to_mask`
/// `value` and `mode` (`exposed_copper` or `mask_opening`); `dangling` `tolerance`;
/// `micro_segment` `max_length`; `dead_copper` `min_area`; `zone_connection`
/// `through_hole`, `smd` and `via`, each `{style, spokes, spoke_width, gap, angle}`; `mask_expansion` top/bottom lengths and hole-edge/Via-tenting
/// flags; `paste_expansion` either `expansion` or signed area `percent`; `diff_pair`
/// `width` and `gap`, each `{min, preferred, max}`, `uncoupled_length {max}` and `skew
/// {max}`, a length or a time with its unit; `return_path` `margin`, `ignore_length` and
/// `max_stitch_distance`; `acute_angle` (board-wide only) `min`, an angle; `length` `min`
/// and `max`, each a length or a time; `via_count` `max`, a number of Vias.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ValuesParam {
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Vec<Uuid>>")]
    pub allowed: Option<Option<Vec<Uuid>>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub value: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<bool>")]
    pub ignore_pad_to_pad: Option<Option<bool>>,
    /// `clearance`, board-wide only: Keepout edges are exact, with no clearance.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<bool>")]
    pub zero_keepout_clearance: Option<Option<bool>>,
    /// A lower limit: a length, or for `length` a length or a time with its unit.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<LimitParam>")]
    pub min: Option<Option<LimitParam>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub preferred: Option<Option<Length>>,
    /// An upper limit: a length, or for `length` a length or a time with its unit.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<LimitParam>")]
    pub max: Option<Option<LimitParam>>,
    #[serde(default)]
    pub diameter: Option<BoundsParam>,
    #[serde(default)]
    pub hole: Option<HoleParam>,
    #[serde(default)]
    pub aspect_ratio: Option<AspectRatioParam>,
    /// Maximum number of micro Vias meeting end to end in one Via Stack.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<u8>")]
    pub max_stack: Option<Option<u8>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub top: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub bottom: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<bool>")]
    pub from_hole_edge: Option<Option<bool>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<bool>")]
    pub tent_vias_top: Option<Option<bool>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<bool>")]
    pub tent_vias_bottom: Option<Option<bool>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub expansion: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<i32>")]
    pub percent: Option<Option<i32>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<reda_model::SilkMaskMode>")]
    pub mode: Option<Option<reda_model::SilkMaskMode>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub tolerance: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub max_length: Option<Option<Length>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<AreaValue>")]
    pub min_area: Option<Option<AreaValue>>,
    #[serde(default)]
    pub through_hole: Option<ConnectionParam>,
    #[serde(default)]
    pub smd: Option<ConnectionParam>,
    #[serde(default)]
    pub via: Option<ViaParam>,
    #[serde(default)]
    pub through_hole_pad: Option<TeardropParam>,
    #[serde(default)]
    pub smd_pad: Option<TeardropParam>,
    #[serde(default)]
    pub width_change: Option<TeardropParam>,
    /// `component_height` only: the tallest Footprint `height` allowed on the top side;
    /// positive, `null` for no limit.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub top_max: Option<Option<Length>>,
    /// `component_height` only: the tallest Footprint `height` allowed on the bottom
    /// side; positive, `null` for no limit.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub bottom_max: Option<Option<Length>>,
    /// `diff_pair` only: the Track width of the pair's Nets.
    #[serde(default)]
    pub width: Option<BoundsParam>,
    /// `diff_pair` only: the edge-to-edge distance between the pair's two Tracks.
    #[serde(default)]
    pub gap: Option<BoundsParam>,
    /// `diff_pair` only: the longest total uncoupled length allowed.
    #[serde(default)]
    pub uncoupled_length: Option<LengthMaxParam>,
    /// `diff_pair` only: the largest difference between the two Nets, as a length or a
    /// time with its unit, such as `"0.1mm"` or `"5ps"`.
    #[serde(default)]
    pub skew: Option<MeasureMaxParam>,
    /// `track_width` and `diff_pair` only: an Impedance Profile's name, whose row on each
    /// Layer supplies the preferred width (and gap) and the width limits left unset;
    /// `null` clears it. The profile must exist and be of a kind the rule takes.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub profile: Option<Option<String>>,
    /// `return_path` only: how far the reference copper must reach past each edge of the
    /// Track; 0 or more.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub margin: Option<Option<Length>>,
    /// `return_path` only: the shortest break reported.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub ignore_length: Option<Option<Length>>,
    /// `return_path` only: the furthest a Return Via may be from a signal Via that
    /// changes Reference Layer.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub max_stitch_distance: Option<Option<Length>>,
}

impl ValuesParam {
    /// Every value given for a record of `kind`, by field, `None` for a `null`. A `min`
    /// or `max` that does not parse is refused.
    fn changes(&self, kind: RuleKind) -> Result<Vec<(RuleField, Option<RuleValue>)>, CommandError> {
        let mut out = Vec::new();
        let (min_field, max_field) = match kind {
            RuleKind::Length => (RuleField::LengthMin, RuleField::LengthMax),
            RuleKind::AcuteAngle => (RuleField::AngleMin, RuleField::Max),
            RuleKind::ViaCount => (RuleField::Min, RuleField::CountMax),
            _ => (RuleField::Min, RuleField::Max),
        };
        for (field, given, pointer) in [
            (min_field, &self.min, "/values/min"),
            (max_field, &self.max, "/values/max"),
        ] {
            match given {
                None => {}
                Some(None) => out.push((field, None)),
                Some(Some(limit)) => out.push((field, Some(limit.value(kind, pointer)?))),
            }
        }
        let mut put = |field, v: Option<Option<Length>>| {
            if let Some(v) = v {
                out.push((field, v.map(|l| RuleValue::Length(l.nm()))));
            }
        };
        put(RuleField::Value, self.value);
        put(RuleField::Preferred, self.preferred);
        let d = self.diameter.clone().unwrap_or_default();
        put(RuleField::DiameterMin, d.min);
        put(RuleField::DiameterPreferred, d.preferred);
        put(RuleField::DiameterMax, d.max);
        let h = self.hole.clone().unwrap_or_default();
        put(RuleField::HoleMin, h.min);
        put(RuleField::HoleVia, h.via);
        put(RuleField::HolePad, h.pad);
        put(RuleField::HolePreferred, h.preferred);
        put(RuleField::HoleMax, h.max);
        put(RuleField::Top, self.top);
        put(RuleField::Bottom, self.bottom);
        put(RuleField::Expansion, self.expansion);
        put(RuleField::Tolerance, self.tolerance);
        put(RuleField::MaxLength, self.max_length);
        put(RuleField::TopMax, self.top_max);
        put(RuleField::BottomMax, self.bottom_max);
        put(RuleField::Margin, self.margin);
        put(RuleField::IgnoreLength, self.ignore_length);
        put(RuleField::MaxStitchDistance, self.max_stitch_distance);
        let w = self.width.clone().unwrap_or_default();
        put(RuleField::WidthMin, w.min);
        put(RuleField::WidthPreferred, w.preferred);
        put(RuleField::WidthMax, w.max);
        let g = self.gap.clone().unwrap_or_default();
        put(RuleField::GapMin, g.min);
        put(RuleField::GapPreferred, g.preferred);
        put(RuleField::GapMax, g.max);
        put(
            RuleField::UncoupledLengthMax,
            self.uncoupled_length.as_ref().and_then(|u| u.max),
        );
        if let Some(max) = self.skew.as_ref().and_then(|s| s.max) {
            out.push((RuleField::SkewMax, max.map(RuleValue::Measure)));
        }
        if let Some(max) = self.aspect_ratio.as_ref().and_then(|a| a.max) {
            out.push((RuleField::AspectRatioMax, max.map(RuleValue::MilliRatio)));
        }
        if let Some(max) = self.max_stack {
            out.push((RuleField::MaxStack, max.map(RuleValue::Count)));
        }
        if let Some(mode) = self.mode {
            out.push((RuleField::Mode, mode.map(RuleValue::Mode)));
        }
        if let Some(percent) = self.percent {
            out.push((RuleField::Percent, percent.map(RuleValue::Percent)));
        }
        if let Some(flag) = self.from_hole_edge {
            out.push((RuleField::FromHoleEdge, flag.map(RuleValue::Flag)));
        }
        if let Some(flag) = self.tent_vias_top {
            out.push((RuleField::TentViasTop, flag.map(RuleValue::Flag)));
        }
        if let Some(flag) = self.tent_vias_bottom {
            out.push((RuleField::TentViasBottom, flag.map(RuleValue::Flag)));
        }
        if let Some(flag) = self.ignore_pad_to_pad {
            out.push((RuleField::IgnorePadToPad, flag.map(RuleValue::Flag)));
        }
        if let Some(flag) = self.zero_keepout_clearance {
            out.push((RuleField::ZeroKeepoutClearance, flag.map(RuleValue::Flag)));
        }
        if let Some(area) = self.min_area {
            out.push((RuleField::MinArea, area.map(|a| RuleValue::Area(a.0))));
        }
        let (via_zone, via_tear) = match &self.via {
            Some(ViaParam::Connection(z)) => (Some(z), None),
            Some(ViaParam::Teardrop(t)) => (None, Some(t)),
            None => (None, None),
        };
        for (target, param) in [
            (ConnectionTarget::ThroughHole, self.through_hole.as_ref()),
            (ConnectionTarget::Smd, self.smd.as_ref()),
            (ConnectionTarget::Via, via_zone),
        ] {
            let Some(c) = param else { continue };
            let field = |v| RuleField::connection_field(target, v);
            if let Some(v) = c.style {
                out.push((field(ConnectionValue::Style), v.map(RuleValue::Style)));
            }
            if let Some(v) = c.spokes {
                out.push((field(ConnectionValue::Spokes), v.map(RuleValue::Count)));
            }
            if let Some(v) = c.spoke_width {
                out.push((
                    field(ConnectionValue::SpokeWidth),
                    v.map(|l| RuleValue::Length(l.nm())),
                ));
            }
            if let Some(v) = c.gap {
                out.push((
                    field(ConnectionValue::Gap),
                    v.map(|l| RuleValue::Length(l.nm())),
                ));
            }
            if let Some(v) = c.angle {
                out.push((
                    field(ConnectionValue::Angle),
                    v.map(|a| RuleValue::Angle(a.millideg())),
                ));
            }
        }
        use reda_model::{TeardropField, TeardropKind};
        for (kind, param) in [
            (TeardropKind::ThroughHolePad, self.through_hole_pad.as_ref()),
            (TeardropKind::SmdPad, self.smd_pad.as_ref()),
            (TeardropKind::Via, via_tear),
            (TeardropKind::WidthChange, self.width_change.as_ref()),
        ] {
            let Some(t) = param else {
                continue;
            };
            let field = |f| RuleField::Teardrop(kind, f);
            if let Some(v) = t.enabled {
                out.push((field(TeardropField::Enabled), v.map(RuleValue::Flag)));
            }
            if let Some(v) = t.length {
                out.push((
                    field(TeardropField::Length),
                    v.map(RuleValue::UnsignedPercent),
                ));
            }
            if let Some(v) = t.max_length {
                out.push((
                    field(TeardropField::MaxLength),
                    v.map(|l| RuleValue::Length(l.nm())),
                ));
            }
            if let Some(v) = t.width {
                out.push((
                    field(TeardropField::Width),
                    v.map(RuleValue::UnsignedPercent),
                ));
            }
            if let Some(v) = t.max_width {
                out.push((
                    field(TeardropField::MaxWidth),
                    v.map(|l| RuleValue::Length(l.nm())),
                ));
            }
            if let Some(v) = t.curved {
                out.push((field(TeardropField::Curved), v.map(RuleValue::Flag)));
            }
            if let Some(v) = t.skip_ratio {
                out.push((
                    field(TeardropField::SkipRatio),
                    v.map(RuleValue::UnsignedPercent),
                ));
            }
        }
        Ok(out)
    }
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScopeParam {
    #[serde(default)]
    net_class: Option<Uuid>,
    #[serde(default)]
    layers: Option<reda_model::RuleLayers>,
    /// Two class names. Default matches every Net.
    #[serde(default)]
    net_class_pair: Option<[String; 2]>,
    /// One Differential Pair, by UUID: `diff_pair` and `return_path` records only.
    #[serde(default)]
    diff_pair: Option<Uuid>,
    /// One Rule Area, by UUID: the record applies only to copper inside it.
    #[serde(default)]
    area: Option<Uuid>,
    /// One Signal Path, by UUID: `length` records only.
    #[serde(default)]
    signal_path: Option<Uuid>,
    /// One Matched Group, by UUID, covering every member: `length` records only.
    #[serde(default)]
    matched_group: Option<Uuid>,
}

impl ScopeParam {
    fn resolve(self, pcb: &PcbDocument) -> Result<RuleScope, CommandError> {
        let class = |name: &str| {
            if name.eq_ignore_ascii_case(crate::DEFAULT_NET_CLASS) {
                return Ok(Uuid::NIL);
            }
            pcb.net_class_named(name).map(|c| c.uuid).ok_or_else(|| {
                CommandError::invalid_params(
                    "/scope/net_class_pair",
                    format!("unknown Net Class {name:?}"),
                )
            })
        };
        let pair = match self.net_class_pair {
            Some([a, b]) => {
                let mut pair = [class(&a)?, class(&b)?];
                pair.sort();
                Some(pair)
            }
            None => None,
        };
        let mut layers = self.layers;
        if let Some(reda_model::RuleLayers::Named(ids)) = &mut layers {
            ids.sort();
        }
        Ok(RuleScope {
            net_class: self.net_class,
            net_class_pair: pair,
            layers,
            diff_pair: self.diff_pair,
            area: self.area,
            signal_path: self.signal_path,
            matched_group: self.matched_group,
        })
    }
}

pub struct RulesSet;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RulesSetParams {
    pub kind: RuleKind,
    /// Filter the record by Net Class UUID, class-name pair or Differential Pair UUID, and
    /// by copper Layers.
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default)]
    pub values: ValuesParam,
    /// Whether the record counts.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// A note for the user; `null` clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub comment: Option<Option<String>>,
}

/// One rule record as a Command result: the record, or `null` once deleted.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RuleResult {
    pub rule: Option<DesignRule>,
}

/// What [`set_record`] changes.
pub(super) struct RecordEdit<'a> {
    pub kind: RuleKind,
    pub scope: RuleScope,
    pub values: &'a ValuesParam,
    pub enabled: Option<bool>,
    pub comment: Option<Option<String>>,
}

/// `rule` (the record of the edit's kind and scope, or a new empty one) once the edit is
/// made; `None` for a class record left with no values. Refuses values the kind does not
/// hold, negative values, clearing a value the board-wide record requires, and a blocking
/// result.
pub(super) fn set_record(
    pcb: &PcbDocument,
    mut rule: DesignRule,
    edit: RecordEdit<'_>,
) -> Result<Option<DesignRule>, CommandError> {
    let RecordEdit {
        kind,
        scope,
        values,
        enabled,
        comment,
    } = edit;
    if let Some(allowed) = &values.allowed {
        if kind != RuleKind::ViaSpan || scope.net_class.is_none() {
            return Err(CommandError::invalid_params(
                "/values/allowed",
                "only a Net Class Via Span record takes an allowed list",
            ));
        }
        if let Some(list) = allowed {
            let mut unique = std::collections::BTreeSet::new();
            for (i, id) in list.iter().enumerate() {
                if !pcb.stackup().via_types.iter().any(|v| v.uuid == *id) || !unique.insert(id) {
                    return Err(CommandError::invalid_params(
                        &format!("/values/allowed/{i}"),
                        "expected a distinct Via type on this board",
                    ));
                }
            }
        }
        rule.values.allowed.clone_from(allowed);
    }
    if let Some(profile) = &values.profile {
        rule.values.profile = match profile {
            None => None,
            Some(name) => Some(profile_name(pcb, kind, name)?),
        };
    }
    for (field, value) in values.changes(kind)? {
        let pointer = format!("/values/{}", field.path().replace('.', "/"));
        if matches!(kind, RuleKind::ViaSize | RuleKind::MicroviaSize)
            && scope.is_board_wide()
            && matches!(
                field,
                RuleField::DiameterPreferred | RuleField::HolePreferred
            )
        {
            return Err(CommandError::invalid_params(
                &pointer,
                "preferred Via sizes belong to a Via type or Net Class",
            ));
        }
        if !kind.fields().contains(&field) {
            return Err(CommandError::invalid_params(
                &pointer,
                format!("a `{}` rule has no value `{}`", kind.id(), field.path()),
            ));
        }
        if scope.area.is_some() && !kind.area_field(field) {
            return Err(CommandError::invalid_params(
                &pointer,
                format!(
                    "`{}` of a `{}` rule does not change by area",
                    field.path(),
                    kind.id()
                ),
            ));
        }
        if kind == RuleKind::ComponentHeight
            && value
                .and_then(RuleValue::length)
                .is_some_and(|n| n <= Nm::ZERO)
        {
            return Err(CommandError::invalid_params(
                &pointer,
                format!("`{}` must be positive", field.path()),
            ));
        }
        if !matches!(kind, RuleKind::MaskExpansion | RuleKind::PasteExpansion)
            && value
                .and_then(RuleValue::length)
                .is_some_and(|n| n < Nm::ZERO)
        {
            return Err(CommandError::invalid_params(
                &pointer,
                format!("`{}` cannot be negative", field.path()),
            ));
        }
        if value
            .and_then(RuleValue::measure)
            .is_some_and(LengthOrTime::is_negative)
        {
            return Err(CommandError::invalid_params(
                &pointer,
                format!("`{}` cannot be negative", field.path()),
            ));
        }
        if field == RuleField::ZeroKeepoutClearance && !scope.is_board_wide() {
            return Err(CommandError::invalid_params(
                &pointer,
                "`zero_keepout_clearance` is set on the board-wide record only",
            ));
        }
        if value.is_none() && scope.is_board_wide() && kind.required().contains(&field) {
            return Err(CommandError::invalid_params(
                &pointer,
                format!(
                    "the board-wide `{}` rule needs a value `{}`",
                    kind.id(),
                    field.path()
                ),
            ));
        }
        rule.values
            .set(field, value)
            .map_err(|why| CommandError::invalid_params(&pointer, why))?;
    }
    if let Some(enabled) = enabled {
        rule.enabled = enabled;
    }
    if let Some(comment) = comment {
        rule.comment = comment.filter(|c| !c.trim().is_empty());
    }
    // A record left with no values is deleted, but for the board-wide record of a kind
    // every board holds.
    if (!scope.is_board_wide() || !kind.has_board_record()) && rule.values.is_empty() {
        refuse_blocking(pcb, &rule, true)?;
        return Ok(None);
    }
    if let Some(problem) = rule.problem() {
        return Err(CommandError::invalid_params("/values", problem));
    }
    refuse_blocking(pcb, &rule, false)?;
    Ok(Some(rule))
}

/// The name of the board's Impedance Profile called `name` (ignoring case), refused
/// unless a `kind` record may take its values from it.
fn profile_name(pcb: &PcbDocument, kind: RuleKind, name: &str) -> Result<String, CommandError> {
    let refuse = |why: String| CommandError::invalid_params("/values/profile", why);
    if !kind.accepts_profile() {
        return Err(refuse(format!(
            "a `{}` rule names no Impedance Profile",
            kind.id()
        )));
    }
    let profile = crate::impedance::rules::named(pcb, name)
        .ok_or_else(|| refuse(format!("the Stackup has no Impedance Profile {name:?}")))?;
    if !profile.kind.fits(kind) {
        let takes = match kind {
            RuleKind::DiffPair => "a differential",
            _ => "a single-ended",
        };
        return Err(refuse(format!(
            "a `{}` rule takes {takes} profile; {:?} is not one",
            kind.id(),
            profile.name
        )));
    }
    Ok(profile.name.clone())
}

/// Refuses `rule` if it has a blocking problem, or (for a board-wide record) if judging
/// a class record over it brings that record a problem it did not have. A class record a
/// merge left broken does not stop other edits, so the user can fix it.
fn refuse_blocking(pcb: &PcbDocument, rule: &DesignRule, remove: bool) -> Result<(), CommandError> {
    let mut records: Vec<_> = pcb.rules().filter(|r| r.kind == rule.kind).collect();
    let before = crate::rules::validation::problems_for(pcb, &records);
    records.retain(|r| r.uuid != rule.uuid);
    if !remove {
        records.push(rule);
    }
    for problem in crate::rules::validation::problems_for(pcb, &records) {
        if problem.rule != rule.uuid && before.contains(&problem) {
            continue;
        }
        let pair = problem.diff_pair.and_then(|id| pcb.diff_pair(id));
        let whose = match (pair, problem.net_class.and_then(|id| pcb.net_class(id))) {
            (Some(pair), _) => format!("Differential Pair {:?}", pair.name),
            (None, Some(class)) => format!("Net Class {:?}", class.name),
            (None, None) => "the board".to_owned(),
        };
        let whose = match problem.area.and_then(|id| pcb.rule_area(id)) {
            Some(area) => format!("{whose} in Rule Area {:?}", area.name),
            None => whose,
        };
        return Err(CommandError::invalid_params(
            &format!("/values/{}", problem.value.replace('.', "/")),
            format!("{} for {whose}", problem.message),
        ));
    }
    Ok(())
}

impl Command for RulesSet {
    const META: Meta = Meta {
        id: "pcb.rules.set",
        title: "Set Design Rule",
        description: "Edits a rule record identified by kind and scope. The scope may name a \
                      Net Class by UUID, an unordered clearance pair by class names, or one \
                      Differential Pair by UUID (`diff_pair`, `return_path` and `length` \
                      records only), copper Layers by group or UUID list, and a Rule Area by \
                      UUID (`area`: track_width, clearance, diff_pair, via_size, \
                      microvia_size, annular_ring and return_path). A board has no \
                      `return_path` record until one is set; a new one starts at margin 0 \
                      and ignore_length 0.5mm, and clearing all its values removes it. A \
                      `length` record (`min`, `max`: each a length or a time with its unit, \
                      `\"40mm\"` or `\"250ps\"`, both of one kind) names one Signal Path, \
                      Differential Pair, Matched Group (`matched_group`) or Net Class, and \
                      no Layers or area. A \
                      `track_width` or `diff_pair` record may name an Impedance Profile \
                      (`values.profile`), whose row on each Layer supplies the preferred \
                      width and gap and the width limits left unset. Omitted fields retain their values. \
                      A null clears an override and an empty scoped record is deleted. \
                      Invalid effective ranges are refused. Returns the record or null.",
        category: "pcb",
        icon: "rules",
        kind: Kind::Edit,
    };
    type Params = RulesSetParams;
    type Output = RuleResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: RulesSetParams) -> Result<RuleResult, CommandError> {
        let pcb = pcb(cx)?;
        let document = pcb.uuid;
        let scope = p.scope.resolve(pcb)?;
        if let Some(class) = scope.net_class
            && pcb.net_class(class).is_none()
        {
            return Err(CommandError::not_found(format!(
                "no Net Class has UUID {class} (`scope.net_class`)"
            )));
        }
        if let Some(pair) = scope.diff_pair
            && pcb.diff_pair(pair).is_none()
        {
            return Err(CommandError::not_found(format!(
                "no Differential Pair has UUID {pair} (`scope.diff_pair`)"
            )));
        }
        if let Some(area) = scope.area
            && pcb.rule_area(area).is_none()
        {
            return Err(CommandError::not_found(format!(
                "no Rule Area has UUID {area} (`scope.area`)"
            )));
        }
        if let Some(path) = scope.signal_path
            && pcb.signal_path(path).is_none()
        {
            return Err(CommandError::not_found(format!(
                "no Signal Path has UUID {path} (`scope.signal_path`)"
            )));
        }
        if let Some(group) = scope.matched_group
            && pcb.matched_group(group).is_none()
        {
            return Err(CommandError::not_found(format!(
                "no Matched Group has UUID {group} (`scope.matched_group`)"
            )));
        }
        let existing = pcb.scoped_rule(p.kind, &scope).cloned();
        if let Some((field, why)) =
            pcb.rule_scope_problem(p.kind, &scope, existing.as_ref().map(|r| r.uuid))
        {
            return Err(CommandError::invalid_params(
                &format!("/scope/{field}"),
                why,
            ));
        }
        let found = existing.is_some();
        let base = match existing {
            Some(rule) => rule,
            None => DesignRule {
                uuid: cx.new_id(),
                kind: p.kind,
                scope: scope.clone(),
                values: crate::board::new_record_values(p.kind),
                enabled: true,
                comment: None,
            },
        };
        let uuid = base.uuid;
        let edit = RecordEdit {
            kind: p.kind,
            scope,
            values: &p.values,
            enabled: p.enabled,
            comment: p.comment,
        };
        let rule = set_record(super::pcb(cx)?, base, edit)?;
        let tx = cx.tx()?;
        match (&rule, found) {
            (Some(rule), true) => {
                tx.replace(Object::DesignRule(InDocument::new(document, rule.clone())))?;
            }
            (Some(rule), false) => {
                tx.insert(Object::DesignRule(InDocument::new(document, rule.clone())))?;
            }
            (None, true) => {
                tx.remove(uuid)?;
            }
            (None, false) => {}
        }
        Ok(RuleResult { rule })
    }
}

/// Names one of the Project's Fab Preset copies.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetRef {
    /// The Project copy's UUID.
    pub preset: Uuid,
}

/// One board-wide value the preset would change.
#[derive(Debug, PartialEq, Serialize, JsonSchema)]
pub struct RuleChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layers: Option<reda_model::LayerGroup>,
    pub kind: RuleKind,
    pub field: RuleField,
    /// The board's value now.
    pub board: Option<RuleValue>,
    /// The preset's value.
    pub preset: Option<RuleValue>,
    /// Whether it is a limit the preset sets, rather than a preferred size or an output
    /// seed.
    pub limit: bool,
    /// Whether the row starts ticked: limits and output seeds do; a preferred size only
    /// if the board's would fall outside the range the ticked limits make.
    pub ticked: bool,
}

/// A Net Class record that applying the rows would leave with a blocking problem. Class
/// records never change; they are only flagged.
#[derive(Debug, PartialEq, Serialize, JsonSchema)]
pub struct ClassProblem {
    pub rule: Uuid,
    pub net_class: Uuid,
    pub kind: RuleKind,
    /// Which value, such as `min`.
    pub value: String,
    pub message: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RuleChanges {
    /// Every value that differs, in kind order; empty when they all match. Applying
    /// returns the rows it applied.
    pub changes: Vec<RuleChange>,
    /// The Net Class records the ticked (or applied) rows would break.
    pub class_problems: Vec<ClassProblem>,
    /// New inner-Layer records by kind, for later edits and Journal replay.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub created_rules: std::collections::BTreeMap<RuleKind, Uuid>,
}

/// The board-wide values that `preset` seeds differently from the board, each with
/// whether its row starts ticked.
fn rule_changes(pcb: &PcbDocument, preset: &FabRules) -> Vec<RuleChange> {
    let limits = crate::rules::presets::preset_limits(preset);
    let mut out = Vec::new();
    for (kind, seeds) in seed_rules(preset)
        .into_iter()
        .chain(crate::silk_rules(preset))
    {
        let board = &pcb.board_rule(kind).values;
        for field in seeds.set_fields() {
            if field == RuleField::AspectRatioMax {
                continue;
            }
            let Some(to) = seeds.get(field) else {
                continue;
            };
            let now = board.get(field);
            if now != Some(to) {
                out.push(RuleChange {
                    kind,
                    field,
                    board: now,
                    preset: Some(to),
                    layers: None,
                    limit: limits.iter().any(|l| l.0 == kind && l.1 == field),
                    ticked: !field.is_preferred(),
                });
            }
        }
    }
    // Optional drilling limits also appear when applying a preset would clear them.
    let laser = crate::board::microvia_seeds(preset);
    let mechanical = reda_model::RuleValues {
        aspect_ratio: preset.via_aspect_ratio,
        ..Default::default()
    };
    for (kind, seeds, fields) in [
        (
            RuleKind::ViaSize,
            mechanical,
            &[RuleField::AspectRatioMax][..],
        ),
        (
            RuleKind::MicroviaSize,
            laser,
            &[
                RuleField::DiameterMin,
                RuleField::DiameterMax,
                RuleField::HoleMin,
                RuleField::HoleMax,
                RuleField::AspectRatioMax,
                RuleField::MaxStack,
            ][..],
        ),
    ] {
        for &field in fields {
            let board = pcb.board_rule(kind).values.get(field);
            let to = seeds.get(field);
            if board != to {
                out.push(RuleChange {
                    kind,
                    field,
                    board,
                    preset: to,
                    layers: None,
                    limit: true,
                    ticked: true,
                });
            }
        }
    }
    for (kind, field, to) in preset.inner.unwrap_or_default().limits() {
        let board = pcb
            .scoped_rule(kind, &RuleScope::INNER)
            .and_then(|r| r.values.get(field));
        let to = to.map(RuleValue::Length);
        if board != to {
            out.push(RuleChange {
                kind,
                field,
                layers: Some(reda_model::LayerGroup::Inner),
                board,
                preset: to,
                limit: true,
                ticked: true,
            });
        }
    }
    // A preferred row is ticked when the board's value falls outside the new range.
    let ticked: Vec<(RuleKind, RuleField, Option<reda_model::LayerGroup>)> = out
        .iter()
        .filter(|c| c.ticked)
        .map(|c| (c.kind, c.field, c.layers))
        .collect();
    let applied = reseeded(pcb, &out, &ticked);
    let blockers = preset_problems(pcb, &applied);
    for change in out.iter_mut().filter(|c| c.field.is_preferred()) {
        change.ticked = blockers.iter().any(|p| {
            p.kind == change.kind
                && p.net_class.is_none()
                && p.value == change.field.path()
                && p.problem == crate::rules::ProblemKind::PreferredOutside
                && applied
                    .iter()
                    .find(|r| r.uuid == p.rule)
                    .or_else(|| pcb.rule(p.rule))
                    .is_some_and(|r| {
                        r.scope.is_board_wide() || r.values.get(change.field).is_none()
                    })
        });
    }
    out
}

/// The board-wide records once `rows` of `changes` are applied: only those that change.
fn reseeded(
    pcb: &PcbDocument,
    changes: &[RuleChange],
    rows: &[(RuleKind, RuleField, Option<reda_model::LayerGroup>)],
) -> Vec<DesignRule> {
    let mut changed: Vec<DesignRule> = Vec::new();
    let mut placeholders = (0..)
        .map(Uuid::from_u128)
        .filter(|id| pcb.rule(*id).is_none());
    for change in changes
        .iter()
        .filter(|c| rows.contains(&(c.kind, c.field, c.layers)))
    {
        let scope = RuleScope {
            layers: change.layers.map(reda_model::RuleLayers::Group),
            ..RuleScope::BOARD
        };
        let rule = match changed
            .iter()
            .position(|r| r.kind == change.kind && r.scope == scope)
        {
            Some(i) => &mut changed[i],
            None => {
                changed.push(
                    pcb.scoped_rule(change.kind, &scope)
                        .cloned()
                        .unwrap_or_else(|| DesignRule {
                            uuid: placeholders.next().expect("unbounded preview identities"),
                            kind: change.kind,
                            scope,
                            values: Default::default(),
                            enabled: true,
                            comment: None,
                        }),
                );
                changed.last_mut().expect("just pushed")
            }
        };
        if change.kind == RuleKind::PasteExpansion {
            rule.values.expansion = None;
            rule.values.percent = None;
        }
        rule.values
            .set(change.field, change.preset)
            .expect("a seeded field holds the correct type");
    }
    changed
}

/// The class records that judging over `boards` (new board-wide records) breaks.
fn class_problems(pcb: &PcbDocument, boards: &[DesignRule]) -> Vec<ClassProblem> {
    let mut seen = std::collections::BTreeSet::new();
    preset_problems(pcb, boards)
        .into_iter()
        .filter(|p| seen.insert(p.rule))
        .filter_map(|p| {
            Some(ClassProblem {
                rule: p.rule,
                net_class: p.net_class?,
                kind: p.kind,
                value: p.value,
                message: p.message,
            })
        })
        .collect()
}

fn preset_problems(
    pcb: &PcbDocument,
    boards: &[DesignRule],
) -> Vec<crate::rules::validation::Problem> {
    let old: Vec<_> = pcb.rules().collect();
    let before = crate::rules::validation::problems_for(pcb, &old);
    let records: Vec<_> = old
        .into_iter()
        .filter(|r| !boards.iter().any(|b| b.uuid == r.uuid))
        .chain(
            boards
                .iter()
                .filter(|r| r.scope.is_board_wide() || !r.values.is_empty()),
        )
        .collect();
    crate::rules::validation::problems_for(pcb, &records)
        .into_iter()
        .filter(|p| !before.contains(p))
        .collect()
}

fn preset_rules(project: &Project, uuid: Uuid) -> Result<FabRules, CommandError> {
    project
        .fab_preset(uuid)
        .map(|p| p.rules)
        .ok_or_else(|| CommandError::not_found(format!("the Project has no Fab Preset {uuid}")))
}

pub struct FabPresetDiff;

impl Command for FabPresetDiff {
    const META: Meta = Meta {
        id: "pcb.rules.fab_preset_diff",
        title: "Preview Fab Preset Rules",
        description: "Lists the board-wide design rule values that applying one of the \
                      Project's Fab Preset copies would change, with the board's and the \
                      preset's values, one row each. Limit rows start `ticked`; a preferred \
                      row only if the board's value would fall outside the new range. \
                      `class_problems` lists the Net Class records the ticked rows would \
                      break; class records never change. `pcb.rules.apply_fab_preset` \
                      applies the chosen rows.",
        category: "pcb",
        icon: "rules",
        kind: Kind::Query,
    };
    type Params = PresetRef;
    type Output = RuleChanges;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: PresetRef) -> Result<RuleChanges, CommandError> {
        let preset = preset_rules(cx.project()?, p.preset)?;
        let pcb = pcb(cx)?;
        let changes = rule_changes(pcb, &preset);
        let ticked: Vec<_> = changes
            .iter()
            .filter(|c| c.ticked)
            .map(|c| (c.kind, c.field, c.layers))
            .collect();
        let class_problems = class_problems(pcb, &reseeded(pcb, &changes, &ticked));
        Ok(RuleChanges {
            changes,
            class_problems,
            created_rules: Default::default(),
        })
    }
}

/// One row of the preview to apply.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RowRef {
    #[serde(default)]
    pub layers: Option<reda_model::LayerGroup>,
    pub kind: RuleKind,
    pub field: RuleField,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyPresetParams {
    /// The Project copy's UUID.
    pub preset: Uuid,
    /// The rows of `pcb.rules.fab_preset_diff` to apply; left out, the rows it ticks.
    #[serde(default)]
    pub rows: Option<Vec<RowRef>>,
}

pub struct FabPresetApply;

impl Command for FabPresetApply {
    const META: Meta = Meta {
        id: "pcb.rules.apply_fab_preset",
        title: "Apply Fab Preset Rules",
        description: "Re-seeds board-wide design rule values from one of the Project's Fab \
                      Preset copies: the chosen `rows` of `pcb.rules.fab_preset_diff`, or \
                      the rows it ticks. A row that no longer differs is skipped, and a \
                      blocking result for the board is refused. Net Class records and DRC \
                      severities are kept; class records the result breaks are returned in \
                      `class_problems`. Returns the rows applied.",
        category: "pcb",
        icon: "rules",
        kind: Kind::Edit,
    };
    type Params = ApplyPresetParams;
    type Output = RuleChanges;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: ApplyPresetParams) -> Result<RuleChanges, CommandError> {
        let preset = preset_rules(cx.project()?, p.preset)?;
        let pcb = pcb(cx)?;
        let document = pcb.uuid;
        let all = rule_changes(pcb, &preset);
        let rows: Vec<(RuleKind, RuleField, Option<reda_model::LayerGroup>)> = match &p.rows {
            Some(rows) => rows.iter().map(|r| (r.kind, r.field, r.layers)).collect(),
            None => all
                .iter()
                .filter(|c| c.ticked)
                .map(|c| (c.kind, c.field, c.layers))
                .collect(),
        };
        let changed = reseeded(pcb, &all, &rows);
        if let Some(problem) = preset_problems(pcb, &changed)
            .into_iter()
            .find(|p| p.net_class.is_none())
        {
            return Err(CommandError::invalid_params(
                "/rows",
                format!(
                    "{} for the board's {} rule",
                    problem.message,
                    problem.kind.id()
                ),
            ));
        }
        let existing: std::collections::BTreeSet<_> = changed
            .iter()
            .filter(|r| pcb.rule(r.uuid).is_some())
            .map(|r| r.uuid)
            .collect();
        let class_problems = class_problems(pcb, &changed);
        let changes = all
            .into_iter()
            .filter(|c| rows.contains(&(c.kind, c.field, c.layers)))
            .collect();
        let (project, ids) = cx.project_and_ids()?;
        let mut changed = changed;
        let mut created_rules = std::collections::BTreeMap::new();
        for rule in &mut changed {
            if !existing.contains(&rule.uuid) {
                rule.uuid = std::iter::from_fn(|| Some(ids.next_id()))
                    .find(|id| !project.identity_in_use(*id))
                    .unwrap();
                created_rules.insert(rule.kind, rule.uuid);
            }
        }
        let tx = cx.tx()?;
        for rule in changed {
            let id = rule.uuid;
            let empty = !rule.scope.is_board_wide() && rule.values.is_empty();
            let object = Object::DesignRule(InDocument::new(document, rule));
            if empty {
                tx.remove(id)?;
            } else if existing.contains(&id) {
                tx.replace(object)?;
            } else {
                tx.insert(object)?;
            }
        }
        Ok(RuleChanges {
            changes,
            class_problems,
            created_rules,
        })
    }
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ValidateParams {
    #[serde(default)]
    kind: Option<RuleKind>,
    #[serde(default)]
    scope: Option<ScopeParam>,
}

pub struct RulesValidate;

impl Command for RulesValidate {
    const META: Meta = Meta {
        id: "pcb.rules.validate",
        title: "Validate Design Rules",
        description: "Checks every design rule record. `problems` are blocking: a negative \
                      value, `min` above `max` or `preferred` outside the range, judged on a \
                      record's effective values; `pcb.rules.set` refuses them, but a file \
                      can hold them after a merge, and DRC reports them as `rule_invalid`. \
                      `notes` never block: a value outside the limit of a Fab Preset an \
                      Output Job of this PCB uses, a class weaker than the board, a class \
                      with no Nets, an override equal to what it inherits, a disabled \
                      board-wide mask or paste record, and a Net whose classes combine into \
                      an invalid range.",
        category: "pcb",
        icon: "rules",
        kind: Kind::Query,
    };
    type Params = ValidateParams;
    type Output = crate::rules::validation::Validation;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ValidateParams,
    ) -> Result<crate::rules::validation::Validation, CommandError> {
        let pcb = pcb(cx)?;
        let presets = crate::rules::presets::job_presets(cx.project()?, pcb);
        let mut result = crate::rules::validation::validate(pcb, &presets);
        if p.kind.is_some() || p.scope.is_some() {
            let scope = p.scope.map(|s| s.resolve(pcb)).transpose()?;
            let matches = |id| {
                pcb.rule(id).is_some_and(|r| {
                    p.kind.is_none_or(|k| k == r.kind)
                        && scope.as_ref().is_none_or(|s| s == &r.scope)
                })
            };
            result.problems.retain(|p| matches(p.rule));
            result.notes.retain(|n| n.rule.is_some_and(matches));
        }
        Ok(result)
    }
}

/// An object to explain: a Track, Via, Free Pad or Zone (or a Net) by UUID, or a Pad of a
/// Footprint instance as `{footprint, pad}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum RuleObject {
    Object(Uuid),
    Pad(reda_model::PadRef),
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplicableParams {
    /// One or two objects: copper objects or Nets, or Components (Footprint instances),
    /// not both.
    pub objects: Vec<RuleObject>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ApplicableResult {
    /// Each object's Net, in the order given; `null` for none.
    pub nets: Vec<Option<Uuid>>,
    /// Each object's parts between Rule Areas' edges, object by object and in order along
    /// it: `object`, the `areas` it lies in (none outside) and a Track part's `length`.
    /// Present only when copper crosses an edge; a kind whose values differ between the
    /// parts is then listed once per part, naming its `parts`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<crate::rules::explain::ObjectPart>,
    /// For copper, every rule kind but `component_height`, in file order; for
    /// Components, `component_height` alone.
    pub kinds: Vec<crate::rules::explain::KindRules>,
}

pub struct RulesApplicable;

impl Command for RulesApplicable {
    const META: Meta = Meta {
        id: "pcb.rules.applicable",
        title: "Applicable Rules",
        description: "Explains each field on one or two Tracks, Vias, Free Pads, Zones, \
                      placed Pads or Nets. Distinct Layer results list their copper Layer UUIDs. \
                      Each kind names its winners, overridden and disabled records, and severity. \
                      For two objects, between names the winning clearance pair or object. \
                      Copper is explained where it is: a Track crossing a Rule Area's edge \
                      lists its parts, and a kind whose values differ between them once per \
                      part, else once. \
                      For one or two Components, it explains `component_height`: the \
                      board-wide maximum for each one's side, and its height with every \
                      limit on it, marking the one it breaks.",
        category: "pcb",
        icon: "rules",
        kind: Kind::Query,
    };
    type Params = ApplicableParams;
    type Output = ApplicableResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ApplicableParams,
    ) -> Result<ApplicableResult, CommandError> {
        if !(1..=2).contains(&p.objects.len()) {
            return Err(CommandError::invalid_params(
                "/objects",
                "give one or two objects",
            ));
        }
        let pcb = pcb(cx)?;
        use crate::rules::explain::{Measured, applicable_components, applicable_objects};
        let components: Vec<_> = p
            .objects
            .iter()
            .filter_map(|o| match o {
                RuleObject::Object(id) => pcb.footprint(*id),
                RuleObject::Pad(_) => None,
            })
            .collect();
        if components.len() == p.objects.len() {
            return Ok(ApplicableResult {
                nets: vec![None; components.len()],
                parts: Vec::new(),
                kinds: applicable_components(pcb, &components),
            });
        }
        if !components.is_empty() {
            return Err(CommandError::invalid_params(
                "/objects",
                "give copper objects or Components, not both",
            ));
        }
        let objects = p
            .objects
            .iter()
            .enumerate()
            .map(|(i, o)| {
                match o {
                    RuleObject::Object(id) => Measured::object(pcb, *id),
                    RuleObject::Pad(pad) => Measured::placed(pcb, *pad),
                }
                .ok_or_else(|| {
                    CommandError::invalid_params(
                        &format!("/objects/{i}"),
                        "unknown copper object or Net",
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let applicable = applicable_objects(pcb, &objects);
        Ok(ApplicableResult {
            nets: objects.iter().map(|o| o.net).collect(),
            parts: applicable.parts,
            kinds: applicable.kinds,
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AffectedParams {
    #[serde(default)]
    pub kind: Option<RuleKind>,
    #[serde(default)]
    pub scope: Option<ScopeParam>,
    /// A rule record.
    #[serde(default)]
    pub rule: Option<Uuid>,
    /// A Net Class: what its records affect.
    #[serde(default)]
    pub net_class: Option<Uuid>,
}

pub struct RulesAffected;

impl Command for RulesAffected {
    const META: Meta = Meta {
        id: "pcb.rules.affected",
        title: "Objects a Rule Affects",
        description: "Lists the Nets, objects and placed Pads a rule supplies values to on \
                      their copper Layers, or the artwork a silkscreen minimum applies to. \
                      For an `area` scope copper is measured where it is. Select a record by \
                      rule UUID or by kind and scope, \
                      or select all records of a Net Class by net_class UUID.",
        category: "pcb",
        icon: "rules",
        kind: Kind::Query,
    };
    type Params = AffectedParams;
    type Output = crate::rules::explain::Affected;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: AffectedParams,
    ) -> Result<crate::rules::explain::Affected, CommandError> {
        let pcb = pcb(cx)?;
        let records: Vec<&DesignRule> = match (p.rule, p.net_class, p.kind, p.scope) {
            (None, None, Some(kind), scope) => {
                let scope = scope.unwrap_or_default().resolve(pcb)?;
                pcb.scoped_rule(kind, &scope).into_iter().collect()
            }
            (Some(rule), None, None, None) => vec![pcb.rule(rule).ok_or_else(|| {
                CommandError::not_found(format!("no rule record has UUID {rule} (`rule`)"))
            })?],
            (None, Some(class), None, None) => {
                if pcb.net_class(class).is_none() {
                    return Err(CommandError::not_found(format!(
                        "no Net Class has UUID {class} (`net_class`)"
                    )));
                }
                pcb.rules()
                    .filter(|r| {
                        r.scope.net_class == Some(class)
                            || r.scope.net_class_pair.is_some_and(|p| p.contains(&class))
                    })
                    .collect()
            }
            _ => {
                return Err(CommandError::invalid_params(
                    "",
                    "give exactly one of `rule` and `net_class`",
                ));
            }
        };
        Ok(crate::rules::explain::affected_with_fonts(
            pcb,
            &records,
            cx.fonts(),
        ))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveAsPresetParams {
    /// The new Fab Preset's name.
    pub name: String,
    /// The Project copy whose other settings (Gerber, drill, BOM, CPL, Stackup) it takes;
    /// left out, the preset of the first Output Job for this PCB, else the Project's first
    /// copy.
    #[serde(default)]
    pub from: Option<Uuid>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SavedPreset {
    /// The new Project copy's UUID.
    pub uuid: Uuid,
}

pub struct RulesSaveAsPreset;

impl Command for RulesSaveAsPreset {
    const META: Meta = Meta {
        id: "pcb.rules.save_as_preset",
        title: "Save Rules as Fab Preset",
        description: "Adds a Fab Preset copy to the Project whose rules are the board-wide \
                      design rule values: limits, preferred sizes and mask and paste seeds. \
                      The Inner limits are included. Other Layer and class records are omitted, as \
                      are Track and Via maximums. Its other settings come from `from`. \
                      `fab_preset.save_user` then keeps it for new Projects.",
        category: "pcb",
        icon: "save",
        kind: Kind::Edit,
    };
    type Params = SaveAsPresetParams;
    type Output = SavedPreset;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: SaveAsPresetParams,
    ) -> Result<SavedPreset, CommandError> {
        let name = p.name.trim();
        if name.is_empty() {
            return Err(CommandError::invalid_params("/name", "the name is empty"));
        }
        let project = cx.project()?;
        let pcb = pcb(cx)?;
        let from = match p.from {
            Some(uuid) => uuid,
            None => project
                .output_jobs()
                .find(|j| j.pcb == pcb.uuid)
                .map(|j| j.fab_preset)
                .or_else(|| project.fab_presets().next().map(|p| p.uuid))
                .ok_or_else(|| {
                    CommandError::invalid_params(
                        "/from",
                        "the Project has no Fab Preset to start from",
                    )
                })?,
        };
        let mut preset = project
            .fab_preset(from)
            .ok_or_else(|| {
                CommandError::not_found(format!("the Project has no Fab Preset {from}"))
            })?
            .preset();
        preset.name = name.to_owned();
        preset.rules = crate::board::board_fab_rules(pcb);
        let uuid = cx.new_id();
        cx.tx()?
            .insert(Object::FabPreset(reda_model::ProjectFabPreset::new(
                uuid, preset,
            )))?;
        Ok(SavedPreset { uuid })
    }
}
