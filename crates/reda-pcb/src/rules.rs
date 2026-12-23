//! The one rule resolver: which design rule value applies to copper on a Net. Commands,
//! DRC, Zone fill and the Track Tool all ask here.
//!
//! - For one Net, value by value, the highest-ranked Net Class on the Net with an enabled
//!   record that sets the value wins; otherwise the board-wide record applies. Copper on
//!   no Net uses the board-wide record.
//! - A disabled board-wide limit is absent, so it is not checked, but its preferred values
//!   still supply routing defaults.
//! - Between two objects, each one's value is resolved and the larger applies.
//! - A `diff_pair` value resolves through the Net's Differential Pair ([`pair`]), and the
//!   pair's `width` and `gap.min` stand in for `track_width` and `clearance`.
//! - Where copper is inside Rule Areas (the `*_in` functions take them, highest rank
//!   first), the records naming each area come first, highest-ranked area first, then
//!   the order outside. The functions
//!   without `areas` resolve outside every area, so a board with no area record resolves
//!   as before. Where copper is: [`place`].

pub mod explain;
pub mod pair;
pub mod place;
pub mod presets;
pub mod return_path;
pub mod transfer;
pub mod validation;

use reda_model::geom::{Millideg, Nm};
use reda_model::{
    ConnectionStyle, ConnectionTarget, ConnectionValue, DesignRule, Limit, PasteExpansion,
    PcbDocument, RuleField, RuleKind, RuleValue, RuleValues, Uuid, ZoneConnection,
};
use schemars::JsonSchema;
use serde::Serialize;

use place::Place;

/// A resolved value and the rule record it came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sourced<T> {
    pub value: T,
    pub rule: Uuid,
}

/// The Net Classes of `net`, highest rank first; none for no Net or an unknown one.
pub fn ranked_classes(pcb: &PcbDocument, net: Option<Uuid>) -> Vec<Uuid> {
    net.and_then(|id| pcb.net(id))
        .map(|net| rank_classes(pcb, &net.classes))
        .unwrap_or_default()
}

pub(crate) fn rank_classes(pcb: &PcbDocument, members: &[Uuid]) -> Vec<Uuid> {
    let mut classes: Vec<(u32, Uuid)> = members
        .iter()
        .filter_map(|c| pcb.net_class(*c).map(|class| (class.rank, class.uuid)))
        .collect();
    classes.sort();
    classes.into_iter().map(|(_, c)| c).collect()
}

/// The value of `kind`'s `field` for copper on `net`, and the record that sets it; `None`
/// where the value is absent (a disabled board-wide limit, or an optional value no record
/// sets).
pub fn resolve(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    kind: RuleKind,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    resolve_on(pcb, net, None, kind, field)
}

/// The records for these classes on the measured Layer, in inheritance order, outside
/// every Rule Area. Records scoped to one Differential Pair are left out
/// ([`pair::pair_candidates_in`]).
pub fn candidates<'a>(
    pcb: &'a PcbDocument,
    classes: &[Uuid],
    layer: Option<Uuid>,
    kind: RuleKind,
) -> Vec<&'a DesignRule> {
    ranked(pcb, &[], None, classes, layer, kind)
}

/// [`candidates`] at a place inside `areas` (highest rank first): each area's records
/// come first, highest-ranked area first.
pub fn candidates_in<'a>(
    pcb: &'a PcbDocument,
    areas: &[Uuid],
    classes: &[Uuid],
    layer: Option<Uuid>,
    kind: RuleKind,
) -> Vec<&'a DesignRule> {
    ranked(pcb, areas, None, classes, layer, kind)
}

/// The records of `kind` for `pair` (when given) and these classes on the measured Layer,
/// at a place inside `areas` (highest rank first), in inheritance order: for each area in
/// turn its records, then the records that name no area. Within each, the pair's, then
/// each class's, then the ones naming no owner, with a Layer record ahead at each step.
pub(crate) fn ranked<'a>(
    pcb: &'a PcbDocument,
    areas: &[Uuid],
    pair: Option<Uuid>,
    classes: &[Uuid],
    layer: Option<Uuid>,
    kind: RuleKind,
) -> Vec<&'a DesignRule> {
    let layer = layer.and_then(|id| pcb.layers().layer(id));
    let mut matches: Vec<_> = pcb
        .rules()
        .filter(|r| r.kind == kind && r.scope.net_class_pair.is_none())
        .filter_map(|r| {
            let area = match r.scope.area {
                Some(a) => areas.iter().position(|id| *id == a)?,
                None => areas.len(),
            };
            let owner = match (r.scope.diff_pair, r.scope.net_class) {
                (Some(p), _) => (Some(p) == pair).then_some(0)?,
                (None, Some(c)) => 1 + classes.iter().position(|id| *id == c)?,
                (None, None) => 1 + classes.len(),
            };
            let specificity = match &r.scope.layers {
                Some(layers) => layers.priority(layer?)?,
                None => 0,
            };
            Some(((area, owner, std::cmp::Reverse(specificity)), r))
        })
        .collect();
    matches.sort_by_key(|(rank, _)| *rank);
    matches.into_iter().map(|(_, r)| r).collect()
}

/// Resolves a single field on the copper Layer where it is measured, outside every Rule
/// Area. A `diff_pair` value resolves for the Net's pair, and copper on a Net in no pair
/// has none.
pub fn resolve_on(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    kind: RuleKind,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    resolve_in(pcb, net, layer, &[], kind, field)
}

/// [`resolve_on`] at a place inside `areas`, highest rank first.
pub fn resolve_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
    kind: RuleKind,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    if kind == RuleKind::DiffPair {
        return pair::pair_value_in(pcb, pair::pair_of(pcb, net)?, layer, areas, field);
    }
    if kind == RuleKind::ReturnPath {
        return return_path::value_in(pcb, net, layer, areas, field);
    }
    first_set(
        pcb,
        candidates_in(pcb, areas, &ranked_classes(pcb, net), layer, kind),
        layer,
        field,
    )
}

/// The first record of `records` that counts and sets `field` on `layer`, with its value
/// there ([`record_value`]). A disabled board-wide record still supplies its preferred
/// values.
pub(crate) fn first_set(
    pcb: &PcbDocument,
    records: Vec<&DesignRule>,
    layer: Option<Uuid>,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    records
        .into_iter()
        .filter(|r| r.enabled || (field.is_preferred() && r.scope.is_board_wide()))
        .find_map(|r| {
            record_value(pcb, r, layer, field).map(|value| Sourced {
                value,
                rule: r.uuid,
            })
        })
}

/// [`first_set`] reading typed values only, never what a named Impedance Profile
/// supplies: what a profile row's own untyped dimensions default from, so a record
/// naming a profile cannot feed its rows.
pub(crate) fn first_typed(
    records: Vec<&DesignRule>,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    records
        .into_iter()
        .filter(|r| r.enabled || (field.is_preferred() && r.scope.is_board_wide()))
        .find_map(|r| {
            r.values.get(field).map(|value| Sourced {
                value,
                rule: r.uuid,
            })
        })
}

/// The value `record` sets for `field` on the measured `layer`.
/// Where it names an Impedance Profile, the profile's
/// width (and gap) stand in for its typed preferred values, and on a Layer the profile does
/// not cover it sets none, so the next record supplies them; only the board-wide record,
/// with none after it, keeps its typed ones there. The widths at the tolerance's ends are
/// its `min` and `max` where it types none. Without a profile, its typed value.
pub fn record_value(
    pcb: &PcbDocument,
    record: &DesignRule,
    layer: Option<Uuid>,
    field: RuleField,
) -> Option<RuleValue> {
    let typed = record.values.get(field);
    if record.values.profile.is_none() {
        return typed;
    }
    let supplied =
        || crate::impedance::rules::supplied(pcb, record, layer, field).map(RuleValue::Length);
    if field.is_preferred() {
        supplied().or_else(|| typed.filter(|_| record.scope.is_board_wide()))
    } else {
        typed.or_else(supplied)
    }
}

/// The records of `kind` that apply to copper on `net` on `layer` at a place inside
/// `areas` (highest rank first), in inheritance order: for `diff_pair`, those of the Net's
/// pair.
pub fn candidates_for_net_in<'a>(
    pcb: &'a PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
    kind: RuleKind,
) -> Vec<&'a DesignRule> {
    if kind == RuleKind::DiffPair {
        return pair::pair_of(pcb, net)
            .map(|p| pair::pair_candidates_in(pcb, p, layer, areas))
            .unwrap_or_default();
    }
    if kind == RuleKind::ReturnPath {
        return return_path::candidates_in(pcb, net, layer, areas);
    }
    candidates_in(pcb, areas, &ranked_classes(pcb, net), layer, kind)
}

pub fn resolve_for_classes(
    pcb: &PcbDocument,
    classes: &[Uuid],
    layer: Option<Uuid>,
    kind: RuleKind,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    first_set(pcb, candidates(pcb, classes, layer, kind), layer, field)
}

/// The length limit of `kind`'s `field` for copper on `net`; `None` where it is absent.
pub fn limit(pcb: &PcbDocument, net: Option<Uuid>, kind: RuleKind, field: RuleField) -> Option<Nm> {
    resolve(pcb, net, kind, field).and_then(|s| s.value.length())
}

/// The paste expansion for SMD copper on `net`. `expansion` and `percent` are one
/// exclusive pair, so they resolve together rather than value by value: the
/// highest-ranked Net Class with an enabled record that sets either wins, otherwise the
/// board-wide record; a disabled board-wide record means no expansion.
pub fn paste_expansion(pcb: &PcbDocument, net: Option<Uuid>) -> PasteExpansion {
    let sets = |r: &&DesignRule| r.values.expansion.is_some() || r.values.percent.is_some();
    let record = ranked_classes(pcb, net)
        .into_iter()
        .find_map(|c| {
            pcb.class_rule(RuleKind::PasteExpansion, c)
                .filter(|r| r.enabled)
                .filter(sets)
        })
        .or_else(|| Some(pcb.board_rule(RuleKind::PasteExpansion)).filter(|r| r.enabled));
    match record.map(|r| (r.values.expansion, r.values.percent)) {
        Some((_, Some(percent))) => PasteExpansion::Percent { percent },
        Some((expansion, None)) => PasteExpansion::Expansion {
            expansion: expansion.unwrap_or(Nm::ZERO),
        },
        None => PasteExpansion::Expansion {
            expansion: Nm::ZERO,
        },
    }
}

/// A size range: limits that may be absent, and the preferred size Tools start with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizeRange {
    pub min: Option<Nm>,
    pub preferred: Nm,
    pub max: Option<Nm>,
}

impl SizeRange {
    /// `size` brought inside the limits. Where the limits cross (two classes that combine
    /// into an invalid range), the minimum wins.
    pub fn clip(&self, size: Nm) -> Nm {
        let size = self.max.map_or(size, |max| size.min(max));
        self.min.map_or(size, |min| size.max(min))
    }

    /// Which limit `size` breaks, and that limit's value: the minimum before the maximum.
    pub fn breach(&self, size: Nm) -> Option<(Limit, Nm)> {
        breach(self.min, self.max, size)
    }

    /// The size a Tool or Command starts with: the preferred size, clipped into the range.
    pub fn default_size(&self) -> Nm {
        self.clip(self.preferred)
    }
}

/// Which of the limits `min` and `max` the size breaks, and that limit's value: below the
/// minimum before above the maximum.
pub fn breach(min: Option<Nm>, max: Option<Nm>, size: Nm) -> Option<(Limit, Nm)> {
    if let Some(min) = min.filter(|min| size < *min) {
        return Some((Limit::Min, min));
    }
    max.filter(|max| size > *max).map(|max| (Limit::Max, max))
}

/// The `track_width` range for copper on `net` on `layer` inside `areas` (highest rank
/// first): [`net_rules_in`]'s `track_width` alone, for the router's every segment.
pub fn track_width_range_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
) -> SizeRange {
    use RuleField::*;
    range(
        pcb,
        At { net, layer, areas },
        RuleKind::TrackWidth,
        [Min, Preferred, Max],
        None,
    )
}

/// Where a size range is measured: copper on a Net, on a Layer, inside some Rule Areas.
struct At<'a> {
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &'a [Uuid],
}

fn range(
    pcb: &PcbDocument,
    at: At<'_>,
    kind: RuleKind,
    [min, preferred, max]: [RuleField; 3],
    fallback: Option<Nm>,
) -> SizeRange {
    let At { net, layer, areas } = at;
    let get = |field| {
        if kind == RuleKind::TrackWidth {
            pair::track_width_in(pcb, net, layer, areas, field)
        } else {
            resolve_in(pcb, net, layer, areas, kind, field)
        }
        .and_then(|s| s.value.length())
    };
    SizeRange {
        min: get(min),
        preferred: get(preferred)
            .or(fallback)
            .expect("Track rules and Via types supply a starting size"),
        max: get(max),
    }
}

/// Resolves the seven independent attributes of one Teardrop on the Track's Layer.
pub fn teardrop(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Uuid,
    kind: reda_model::TeardropKind,
) -> reda_model::TeardropTarget {
    let mut shape = reda_model::TeardropTarget::default();
    for record in candidates(
        pcb,
        &ranked_classes(pcb, net),
        Some(layer),
        RuleKind::Teardrop,
    )
    .into_iter()
    .rev()
    .filter(|r| r.enabled)
    {
        if let Some(values) = record.values.teardrop_values(kind) {
            values.apply(&mut shape);
        }
    }
    shape
}

/// The first enabled Via Span permission list in Net Class rank order applies.
pub fn via_type_allowed(pcb: &PcbDocument, net: Option<Uuid>, id: Uuid) -> bool {
    via_span_permission(pcb, net).is_none_or(|(_, list)| list.is_empty() || list.contains(&id))
}

/// The rule and list used for both routing permission and DRC attribution.
pub(crate) fn via_span_permission(pcb: &PcbDocument, net: Option<Uuid>) -> Option<(Uuid, &[Uuid])> {
    ranked_classes(pcb, net).into_iter().find_map(|class| {
        let rule = pcb
            .class_rule(RuleKind::ViaSpan, class)
            .filter(|r| r.enabled)?;
        Some((rule.uuid, rule.values.allowed.as_deref()?))
    })
}

pub fn via_ranges(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    via_type: &reda_model::ViaType,
) -> (SizeRange, SizeRange) {
    via_ranges_in(pcb, net, via_type, &[])
}

/// [`via_ranges`] for a Via whose centre is inside `areas`, highest rank first.
pub fn via_ranges_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    via_type: &reda_model::ViaType,
    areas: &[Uuid],
) -> (SizeRange, SizeRange) {
    use RuleField::*;
    let kind = if via_type.micro {
        RuleKind::MicroviaSize
    } else {
        RuleKind::ViaSize
    };
    let at = || At {
        net,
        layer: None,
        areas,
    };
    (
        range(
            pcb,
            at(),
            kind,
            [DiameterMin, DiameterPreferred, DiameterMax],
            Some(via_type.diameter.start),
        ),
        range(
            pcb,
            at(),
            kind,
            [HoleMin, HolePreferred, HoleMax],
            Some(via_type.hole),
        ),
    )
}

/// The starting size of a new Via, as given: the highest-ranked Net Class preference for
/// the drilling method, else the type's sizes. Commands use it unclipped, so DRC flags a
/// size outside the limits.
pub fn via_preferred_size(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    via_type: &reda_model::ViaType,
) -> (reda_model::ViaDiameter, Nm) {
    via_preferred_size_in(pcb, net, via_type, &[])
}

/// [`via_preferred_size`] for a Via whose centre is inside `areas`, highest rank first.
pub fn via_preferred_size_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    via_type: &reda_model::ViaType,
    areas: &[Uuid],
) -> (reda_model::ViaDiameter, Nm) {
    let (pads, hole) = via_ranges_in(pcb, net, via_type, areas);
    let mut diameter = via_type.diameter;
    diameter.start = pads.preferred;
    (diameter, hole.preferred)
}

/// The starting size the routing and stitching Tools use: [`via_preferred_size`] with
/// every pad and the hole clipped to the effective limits for the drilling method.
pub fn via_starting_size(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    via_type: &reda_model::ViaType,
) -> (reda_model::ViaDiameter, Nm) {
    via_starting_size_in(pcb, net, via_type, &[])
}

/// [`via_starting_size`] for a Via whose centre is inside `areas`, highest rank first.
pub fn via_starting_size_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    via_type: &reda_model::ViaType,
    areas: &[Uuid],
) -> (reda_model::ViaDiameter, Nm) {
    let (pads, hole) = via_ranges_in(pcb, net, via_type, areas);
    let mut diameter = via_type.diameter;
    diameter.start = pads.default_size();
    diameter.middle = diameter.middle.map(|d| pads.clip(d));
    diameter.end = diameter.end.map(|d| pads.clip(d));
    (diameter, hole.default_size())
}

/// Every rule value that applies to copper on one Net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetRules {
    /// Clearance to copper of other Nets.
    pub clearance: Option<Nm>,
    /// Whether Pads within one Footprint need no clearance from each other.
    pub ignore_pad_to_pad: bool,
    pub track_width: SizeRange,
    pub via_diameter: SizeRange,
    pub via_hole: SizeRange,
    /// Pad, Free Pad and non-plated hole limits.
    pub hole_min: Option<Nm>,
    pub hole_max: Option<Nm>,
    pub annular_ring: Option<Nm>,
    pub hole_to_hole: Option<Nm>,
    pub edge_clearance: Option<Nm>,
}

/// The rules for copper on `net` (or on no Net, which takes the board-wide records).
pub fn net_rules(pcb: &PcbDocument, net: Option<Uuid>) -> NetRules {
    net_rules_on(pcb, net, None)
}

pub fn net_rules_on(pcb: &PcbDocument, net: Option<Uuid>, layer: Option<Uuid>) -> NetRules {
    net_rules_in(pcb, net, layer, &[])
}

/// [`net_rules_on`] at a place inside `areas`, highest rank first.
pub fn net_rules_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
) -> NetRules {
    use RuleField::*;
    let (via_diameter, via_hole) = via_ranges_in(pcb, net, pcb.stackup().through_type(), areas);
    NetRules {
        clearance: resolve_in(pcb, net, layer, areas, RuleKind::Clearance, Value)
            .and_then(|s| s.value.length()),
        ignore_pad_to_pad: resolve(pcb, net, RuleKind::Clearance, IgnorePadToPad)
            .and_then(|s| s.value.flag())
            .unwrap_or(false),
        track_width: range(
            pcb,
            At { net, layer, areas },
            RuleKind::TrackWidth,
            [Min, Preferred, Max],
            None,
        ),
        via_diameter,
        via_hole,
        hole_min: limit(pcb, net, RuleKind::HoleSize, Min),
        hole_max: limit(pcb, net, RuleKind::HoleSize, Max),
        annular_ring: resolve_in(pcb, net, layer, areas, RuleKind::AnnularRing, Min)
            .and_then(|s| s.value.length()),
        hole_to_hole: limit(pcb, net, RuleKind::HoleToHole, Min),
        edge_clearance: limit(pcb, net, RuleKind::EdgeClearance, Value),
    }
}

/// A Zone connection with every value resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    pub style: ConnectionStyle,
    /// 2 or 4.
    pub spokes: u8,
    pub spoke_width: Nm,
    /// The clear ring around a relieved or unconnected object.
    pub gap: Nm,
    /// 0, 45 or 90 degrees in the object's frame.
    pub angle: Millideg,
}

/// How a fill of `net` joins a `target` object, value by value: the object's own value
/// (`own`, a Pad's `zone_connection`), then the highest-ranked Net Class record that sets
/// it, then the board-wide record. The record only shapes the fill, so a disabled
/// board-wide record still supplies its values.
pub fn zone_connection(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    target: ConnectionTarget,
    own: Option<&ZoneConnection>,
) -> Connection {
    zone_connection_on(pcb, net, None, target, own)
}

pub fn zone_connection_on(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    target: ConnectionTarget,
    own: Option<&ZoneConnection>,
) -> Connection {
    let value = |which: ConnectionValue| {
        let field = RuleField::connection_field(target, which);
        resolve_on(pcb, net, layer, RuleKind::ZoneConnection, field)
            .map(|s| s.value)
            .or_else(|| pcb.board_rule(RuleKind::ZoneConnection).values.get(field))
    };
    let seed = match target {
        ConnectionTarget::Via => crate::VIA_CONNECTION_SEED,
        _ => crate::PAD_CONNECTION_SEED,
    };
    let own = own.copied().unwrap_or_default();
    Connection {
        style: own
            .style
            .or_else(|| match value(ConnectionValue::Style) {
                Some(RuleValue::Style(s)) => Some(s),
                _ => None,
            })
            .or(seed.style)
            .expect("seeded"),
        spokes: own
            .spokes
            .or_else(|| match value(ConnectionValue::Spokes) {
                Some(RuleValue::Count(n)) => Some(n),
                _ => None,
            })
            .or(seed.spokes)
            .expect("seeded"),
        spoke_width: own
            .spoke_width
            .or_else(|| value(ConnectionValue::SpokeWidth).and_then(RuleValue::length))
            .or(seed.spoke_width)
            .expect("seeded"),
        gap: own
            .gap
            .or_else(|| value(ConnectionValue::Gap).and_then(RuleValue::length))
            .or(seed.gap)
            .expect("seeded"),
        angle: own
            .angle
            .or_else(|| match value(ConnectionValue::Angle) {
                Some(RuleValue::Angle(a)) => Some(a),
                _ => None,
            })
            .or(seed.angle)
            .expect("seeded"),
    }
}

/// The larger of two values that may be absent.
fn larger(a: Option<Nm>, b: Option<Nm>) -> Option<Nm> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// The clearance required between copper on Nets `a` and `b`: the larger of their
/// values; `None` where neither has one.
pub fn clearance_between(pcb: &PcbDocument, a: Option<Uuid>, b: Option<Uuid>) -> Option<Nm> {
    clearance_between_on(pcb, a, b, None)
}

pub fn clearance_between_on(
    pcb: &PcbDocument,
    a: Option<Uuid>,
    b: Option<Uuid>,
    layer: Option<Uuid>,
) -> Option<Nm> {
    clearance_between_in(pcb, a, b, layer, &[])
}

/// [`clearance_between_on`] where both facing bits of copper are inside `areas`, highest
/// rank first.
pub fn clearance_between_in(
    pcb: &PcbDocument,
    a: Option<Uuid>,
    b: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
) -> Option<Nm> {
    resolve_pair_in(
        pcb,
        a,
        b,
        layer,
        areas,
        RuleKind::Clearance,
        RuleField::Value,
    )
    .and_then(|s| s.value.length())
}

/// [`clearance_between_in`] at `place`; 0 where neither Net has one. What lays copper asks
/// this, so that no caller can leave the Rule Areas out.
pub fn clearance_at(pcb: &PcbDocument, a: Option<Uuid>, b: Option<Uuid>, place: Place<'_>) -> Nm {
    clearance_between_in(pcb, a, b, Some(place.layer), place.areas).unwrap_or(Nm::ZERO)
}

/// The clearance copper on `net` keeps from a hole on `bored` at `place`, by the hole's
/// `field` (`HoleVia` or `HolePad`).
pub fn bore_clearance(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    bored: Option<Uuid>,
    place: Place<'_>,
    field: RuleField,
) -> Nm {
    let (layer, kind) = (Some(place.layer), RuleKind::Clearance);
    resolve_pair_in(pcb, net, bored, layer, place.areas, kind, field)
        .and_then(|s| s.value.length())
        .unwrap_or(Nm::ZERO)
}

/// The hole-to-hole spacing required between holes on Nets `a` and `b`: the larger.
pub fn hole_to_hole_between(pcb: &PcbDocument, a: Option<Uuid>, b: Option<Uuid>) -> Option<Nm> {
    larger(
        net_rules(pcb, a).hole_to_hole,
        net_rules(pcb, b).hole_to_hole,
    )
}

/// The largest value any enabled record sets for `kind`'s `field`, 0 for none: how far a
/// search for neighbours must reach.
pub fn largest(pcb: &PcbDocument, kind: RuleKind, field: RuleField) -> Nm {
    // A pair's `gap.min` stands in for the clearance between its two Nets.
    let gap = (kind, field) == (RuleKind::Clearance, RuleField::Value);
    pcb.rules()
        .filter(|r| r.kind == kind && r.enabled)
        .filter_map(|r| r.values.length(field))
        .chain(
            pcb.rules()
                .filter(|r| gap && r.kind == RuleKind::DiffPair && r.enabled)
                .filter_map(|r| r.values.length(RuleField::GapMin)),
        )
        .max()
        .unwrap_or(Nm::ZERO)
}

/// The values of `record` as they apply: its own, and for a Net Class record those of
/// `board` (the board-wide record of its kind) where it sets none.
pub fn effective_values(board: &DesignRule, record: &DesignRule) -> RuleValues {
    let mut values = record.values.clone();
    if !record.scope.is_board_wide() {
        for &field in record.kind.fields() {
            if record.kind == RuleKind::PasteExpansion && !record.values.is_empty() {
                continue;
            }
            if values.get(field).is_none() {
                values
                    .set(field, board.values.get(field))
                    .expect("the same field takes the same type");
            }
        }
    }
    values
}

/// What makes a rule record's values unusable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    /// A negative length.
    Negative,
    /// A length that must be above zero, such as a `component_height` maximum, is zero
    /// or negative.
    NotPositive,
    /// `min` above `max`.
    MinAboveMax,
    /// `preferred` outside the range.
    PreferredOutside,
}

/// One blocking problem of a rule record: which value, and what is wrong with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockingProblem {
    pub field: RuleField,
    pub problem: ProblemKind,
}

impl BlockingProblem {
    /// The problem in words, such as "`min` is above `max`".
    pub fn message(&self) -> String {
        let path = self.field.path();
        match self.problem {
            ProblemKind::Negative => format!("`{path}` cannot be negative"),
            ProblemKind::NotPositive => format!("`{path}` must be positive"),
            ProblemKind::MinAboveMax => {
                let max = path.replace("min", "max");
                format!("`{path}` is above `{max}`")
            }
            ProblemKind::PreferredOutside => format!("`{path}` is outside the range"),
        }
    }
}

/// The `[min, preferred, max]` triples of a kind; `hole_size` has no preferred value.
pub(crate) fn triples(kind: RuleKind) -> &'static [[Option<RuleField>; 3]] {
    use RuleField::*;
    match kind {
        RuleKind::TrackWidth => &[[Some(Min), Some(Preferred), Some(Max)]],
        RuleKind::HoleSize => &[[Some(Min), None, Some(Max)]],
        RuleKind::ViaSize | RuleKind::MicroviaSize => &[
            [
                Some(DiameterMin),
                Some(DiameterPreferred),
                Some(DiameterMax),
            ],
            [Some(HoleMin), Some(HolePreferred), Some(HoleMax)],
        ],
        RuleKind::DiffPair => &[
            [Some(WidthMin), Some(WidthPreferred), Some(WidthMax)],
            [Some(GapMin), Some(GapPreferred), Some(GapMax)],
        ],
        _ => &[],
    }
}

/// The problems of the range `lo..=hi` holding `mid`, each named by its field.
pub(crate) fn range_problems(
    [min, preferred, max]: [Option<RuleField>; 3],
    get: impl Fn(RuleField) -> Option<Nm>,
) -> Vec<BlockingProblem> {
    let mut problems = Vec::new();
    let (lo, hi) = (min.and_then(&get), max.and_then(&get));
    if let (Some(field), Some(lo), Some(hi)) = (min, lo, hi)
        && lo > hi
    {
        problems.push(BlockingProblem {
            field,
            problem: ProblemKind::MinAboveMax,
        });
    }
    if let Some(field) = preferred
        && let Some(mid) = get(field)
        && (lo.is_some_and(|lo| mid < lo) || hi.is_some_and(|hi| mid > hi))
    {
        problems.push(BlockingProblem {
            field,
            problem: ProblemKind::PreferredOutside,
        });
    }
    problems
}

/// The blocking problems of `record`, judged on its effective values: a negative value,
/// `min` above `max`, or `preferred` outside the range, with `board` the board-wide
/// record of its kind. Negative values come first, then each range's.
pub fn blocking_problems(board: &DesignRule, record: &DesignRule) -> Vec<BlockingProblem> {
    let values = effective_values(board, record);
    let mut problems = Vec::new();
    for &field in record.kind.fields() {
        if record.kind == RuleKind::ComponentHeight
            && let Some(n) = values.length(field)
            && n <= Nm::ZERO
        {
            problems.push(BlockingProblem {
                field,
                problem: ProblemKind::NotPositive,
            });
            continue;
        }
        if !matches!(
            record.kind,
            RuleKind::MaskExpansion | RuleKind::PasteExpansion
        ) && let Some(n) = values.length(field)
            && n < Nm::ZERO
        {
            problems.push(BlockingProblem {
                field,
                problem: ProblemKind::Negative,
            });
        }
    }
    if values
        .get(RuleField::SkewMax)
        .and_then(RuleValue::measure)
        .is_some_and(|m| m.is_negative())
    {
        problems.push(BlockingProblem {
            field: RuleField::SkewMax,
            problem: ProblemKind::Negative,
        });
    }
    for &triple in triples(record.kind) {
        problems.extend(range_problems(triple, |f| values.length(f)));
    }
    problems
}

/// The larger limit between two Nets. Equal values name the first Net's record.
pub fn resolve_pair(
    pcb: &PcbDocument,
    a: Option<Uuid>,
    b: Option<Uuid>,
    kind: RuleKind,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    resolve_pair_on(pcb, a, b, None, kind, field)
}

pub fn resolve_pair_on(
    pcb: &PcbDocument,
    a: Option<Uuid>,
    b: Option<Uuid>,
    layer: Option<Uuid>,
    kind: RuleKind,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    resolve_pair_in(pcb, a, b, layer, &[], kind, field)
}

/// [`resolve_pair_on`] where both facing bits of copper are inside `areas`, highest rank
/// first. A record naming an area and a
/// matching class pair, the highest-ranked area's first; then the larger of the two Nets'
/// own values, each from the highest-ranked area whose records set one for it; only where
/// no area record sets the value, the order outside.
pub fn resolve_pair_in(
    pcb: &PcbDocument,
    a: Option<Uuid>,
    b: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
    kind: RuleKind,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    if (kind, field) == (RuleKind::Clearance, RuleField::Value)
        && let Some(gap) = pair::gap_between_in(pcb, a, b, layer, areas)
    {
        return Some(gap);
    }
    let classes = [a, b].map(|id| {
        id.and_then(|id| pcb.net(id))
            .map(|net| rank_classes(pcb, &net.classes))
    });
    let classes = [classes[0].as_deref(), classes[1].as_deref()];
    (areas.iter())
        .find_map(|area| class_pair_record(pcb, classes, layer, Some(*area), kind, field, None))
        .or_else(|| {
            if areas.is_empty() {
                return None;
            }
            larger_of(pcb, classes, layer, areas, kind, field)
        })
        .or_else(|| resolve_class_pair(pcb, classes, layer, None, kind, field, None))
}

/// [`resolve_pair_on`] for one Net `a` against many others on one Layer, worked out once
/// per Net Class membership: outside any area the records see the other Net only through
/// its Net Classes, and through its Differential Pair, which is checked for each Net. A
/// board of thousands of Nets in a few classes costs a few resolutions, not thousands.
pub struct PairMemo<'a> {
    pcb: &'a PcbDocument,
    a: Option<Uuid>,
    layer: Option<Uuid>,
    kind: RuleKind,
    field: RuleField,
    /// By the other Net's own class list; `None` for no Net or an unknown one.
    by_classes: std::collections::HashMap<Option<Vec<Uuid>>, Option<Sourced<RuleValue>>>,
}

impl<'a> PairMemo<'a> {
    pub fn new(
        pcb: &'a PcbDocument,
        a: Option<Uuid>,
        layer: Option<Uuid>,
        kind: RuleKind,
        field: RuleField,
    ) -> PairMemo<'a> {
        PairMemo {
            pcb,
            a,
            layer,
            kind,
            field,
            by_classes: Default::default(),
        }
    }

    /// [`resolve_pair_on`]`(pcb, a, b, layer, kind, field)`.
    pub fn get(&mut self, b: Option<Uuid>) -> Option<Sourced<RuleValue>> {
        let (pcb, a, layer) = (self.pcb, self.a, self.layer);
        if (self.kind, self.field) == (RuleKind::Clearance, RuleField::Value)
            && let Some(gap) = pair::gap_between_in(pcb, a, b, layer, &[])
        {
            return Some(gap);
        }
        let key = b.and_then(|id| pcb.net(id)).map(|net| net.classes.clone());
        let (kind, field) = (self.kind, self.field);
        *self
            .by_classes
            .entry(key)
            .or_insert_with(|| resolve_pair_on(pcb, a, b, layer, kind, field))
    }
}

/// Resolve between two class memberships among the records naming `area` (or, with
/// `None`, no area). Excluding a pair record shows the value it inherits.
fn resolve_class_pair(
    pcb: &PcbDocument,
    classes: [Option<&[Uuid]>; 2],
    layer: Option<Uuid>,
    area: Option<Uuid>,
    kind: RuleKind,
    field: RuleField,
    except: Option<Uuid>,
) -> Option<Sourced<RuleValue>> {
    class_pair_record(pcb, classes, layer, area, kind, field, except)
        .or_else(|| larger_of(pcb, classes, layer, area.as_slice(), kind, field))
}

/// The value the best record of a class pair matching both sides sets, among those naming
/// `area` (or, with `None`, no area) but `except`.
fn class_pair_record(
    pcb: &PcbDocument,
    classes: [Option<&[Uuid]>; 2],
    layer: Option<Uuid>,
    area: Option<Uuid>,
    kind: RuleKind,
    field: RuleField,
    except: Option<Uuid>,
) -> Option<Sourced<RuleValue>> {
    if kind == RuleKind::Clearance
        && let [Some(a), Some(b)] = classes
    {
        let has = |classes: &[Uuid], id| id == Uuid::NIL || classes.contains(&id);
        let rank = |id| pcb.net_class(id).map_or(u32::MAX, |c| c.rank);
        let layer = layer.and_then(|id| pcb.layers().layer(id));
        return pcb
            .rules()
            .filter(|r| {
                r.kind == kind && r.enabled && Some(r.uuid) != except && r.scope.area == area
            })
            .filter_map(|r| {
                let [x, y] = r.scope.net_class_pair?;
                if !(has(a, x) && has(b, y) || has(b, x) && has(a, y)) {
                    return None;
                }
                let value = r.values.get(field)?;
                let specificity = match &r.scope.layers {
                    Some(layers) => layers.priority(layer?)?,
                    None => 0,
                };
                let mut ranks = [rank(x), rank(y)];
                ranks.sort();
                Some((
                    (ranks, std::cmp::Reverse(specificity)),
                    Sourced {
                        value,
                        rule: r.uuid,
                    },
                ))
            })
            .min_by_key(|(priority, _)| *priority)
            .map(|(_, source)| source);
    }
    None
}

/// The larger of the two sides' own values. Inside `areas`, each side's comes from the
/// records naming one of them alone, the highest-ranked area that sets it first: the order
/// outside comes only after every area. With no areas it is the order outside.
fn larger_of(
    pcb: &PcbDocument,
    classes: [Option<&[Uuid]>; 2],
    layer: Option<Uuid>,
    areas: &[Uuid],
    kind: RuleKind,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    let one = |classes: Option<&[Uuid]>| {
        let records = candidates_in(pcb, areas, classes.unwrap_or_default(), layer, kind);
        first_set(
            pcb,
            records
                .into_iter()
                .filter(|r| r.scope.area.is_some() != areas.is_empty())
                .collect(),
            layer,
            field,
        )
    };
    match (one(classes[0]), one(classes[1])) {
        (Some(a), Some(b)) => Some(if a.value.length() >= b.value.length() {
            a
        } else {
            b
        }),
        (a, b) => a.or(b),
    }
}
