//! The `diff_pair` rule as it applies to one Differential Pair.
//!
//! - Value by value: a record scoped to the pair, then the highest-ranked Net Class on
//!   either of its two Nets with an enabled record that sets the value, then the
//!   board-wide record. A Layer record comes ahead at each step.
//! - Inside a Rule Area, the records naming it come first in that same order, the
//!   highest-ranked area first.
//! - Where a record sets `width`, it replaces `track_width` for the Tracks of the pair's
//!   Nets, value by value; between the two Nets, `gap.min` replaces `clearance`.

use reda_model::{DesignRule, DiffPair, PcbDocument, RuleField, RuleKind, RuleValue, Uuid};

use super::{Sourced, first_set, rank_classes, ranked};

/// The pair copper on `net` belongs to.
pub fn pair_of(pcb: &PcbDocument, net: Option<Uuid>) -> Option<&DiffPair> {
    pcb.diff_pair_of_net(net?)
}

/// The Net Classes of either of the pair's Nets, highest rank first.
pub fn pair_classes(pcb: &PcbDocument, pair: &DiffPair) -> Vec<Uuid> {
    let members: Vec<Uuid> = [pair.positive, pair.negative]
        .iter()
        .filter_map(|id| pcb.net(*id))
        .flat_map(|net| net.classes.iter().copied())
        .collect();
    let mut classes = rank_classes(pcb, &members);
    classes.dedup();
    classes
}

/// The `diff_pair` records for `pair` on the measured Layer at a place inside `areas`
/// (highest rank first), in inheritance order.
pub fn pair_candidates_in<'a>(
    pcb: &'a PcbDocument,
    pair: &DiffPair,
    layer: Option<Uuid>,
    areas: &[Uuid],
) -> Vec<&'a DesignRule> {
    ranked(
        pcb,
        areas,
        Some(pair.uuid),
        &pair_classes(pcb, pair),
        layer,
        RuleKind::DiffPair,
    )
}

/// The `diff_pair` value at `field` for `pair` on `layer`, and the record that sets it;
/// `None` where no record sets it, which is the default.
pub fn pair_value(
    pcb: &PcbDocument,
    pair: &DiffPair,
    layer: Option<Uuid>,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    pair_value_in(pcb, pair, layer, &[], field)
}

/// [`pair_value`] at a place inside `areas`, highest rank first.
pub fn pair_value_in(
    pcb: &PcbDocument,
    pair: &DiffPair,
    layer: Option<Uuid>,
    areas: &[Uuid],
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    first_set(
        pcb,
        pair_candidates_in(pcb, pair, layer, areas),
        layer,
        field,
    )
}

/// The `diff_pair` width value standing in for a `track_width` value.
fn width_field(field: RuleField) -> Option<RuleField> {
    match field {
        RuleField::Min => Some(RuleField::WidthMin),
        RuleField::Preferred => Some(RuleField::WidthPreferred),
        RuleField::Max => Some(RuleField::WidthMax),
        _ => None,
    }
}

/// The Track width value `field` (`min`, `preferred` or `max`) for copper on `net` on
/// `layer`, and the record it comes from: the pair's `diff_pair` `width` where a record
/// sets it, else `track_width`.
pub fn track_width(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    track_width_in(pcb, net, layer, &[], field)
}

/// [`track_width`] for copper inside `areas`, highest rank first.
pub fn track_width_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
    field: RuleField,
) -> Option<Sourced<RuleValue>> {
    if let Some(pair) = pair_of(pcb, net)
        && let Some(width) = width_field(field)
        && let Some(found) = pair_value_in(pcb, pair, layer, areas, width)
    {
        return Some(found);
    }
    super::resolve_in(pcb, net, layer, areas, RuleKind::TrackWidth, field)
}

/// Between the two Nets of one pair, the pair's `gap.min` on `layer` where a record sets
/// it: it replaces `clearance` there.
pub fn gap_between(
    pcb: &PcbDocument,
    a: Option<Uuid>,
    b: Option<Uuid>,
    layer: Option<Uuid>,
) -> Option<Sourced<RuleValue>> {
    gap_between_in(pcb, a, b, layer, &[])
}

/// [`gap_between`] where both Tracks are inside `areas`, highest rank first.
pub fn gap_between_in(
    pcb: &PcbDocument,
    a: Option<Uuid>,
    b: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
) -> Option<Sourced<RuleValue>> {
    let (a, b) = (a?, b?);
    let pair = pcb.diff_pair_of_net(a)?;
    if a == b || !pair.has_net(b) {
        return None;
    }
    pair_value_in(pcb, pair, layer, areas, RuleField::GapMin)
}
