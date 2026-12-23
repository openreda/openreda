//! The `return_path` rule as it applies to copper on one Net.
//!
//! The records come in the normal order: inside Rule Areas each area's first, highest
//! rank first; then a record naming the Net's Differential Pair, each of the Net's Net
//! Classes by rank, and the board-wide record, with a Layer record ahead at each step.
//! Unlike the other kinds, the first enabled record supplies **all** its values: one
//! that leaves a value out takes the kind's default (`margin` 0, `ignore_length`
//! 0.5 mm, no `max_stitch_distance`), never a later record's. With no record, nothing is
//! checked.

use reda_model::geom::Nm;
use reda_model::{
    DesignRule, PcbDocument, RETURN_PATH_IGNORE_LENGTH, RuleField, RuleKind, RuleValue, Uuid,
};

use super::{pair, ranked, ranked_classes};

/// The values of the `return_path` record that covers some copper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReturnPath {
    /// The record that supplies them.
    pub rule: Uuid,
    pub margin: Nm,
    pub ignore_length: Nm,
    pub max_stitch_distance: Option<Nm>,
}

/// The `return_path` records for copper on `net` on `layer`, at a place inside `areas`
/// (highest rank first), in the order they apply: the pair's among them.
pub fn candidates_in<'a>(
    pcb: &'a PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
) -> Vec<&'a DesignRule> {
    let pair = pair::pair_of(pcb, net).map(|p| p.uuid);
    ranked(
        pcb,
        areas,
        pair,
        &ranked_classes(pcb, net),
        layer,
        RuleKind::ReturnPath,
    )
}

/// The record that covers copper on `net` on `layer` at a place inside `areas`, with
/// its values; `None` where no enabled record does, or for copper on no Net.
pub fn return_path_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
) -> Option<ReturnPath> {
    net?;
    let record = candidates_in(pcb, net, layer, areas)
        .into_iter()
        .find(|r| r.enabled)?;
    let values = &record.values;
    Some(ReturnPath {
        rule: record.uuid,
        margin: values.margin.unwrap_or(Nm::ZERO),
        ignore_length: values.ignore_length.unwrap_or(RETURN_PATH_IGNORE_LENGTH),
        max_stitch_distance: values.max_stitch_distance,
    })
}

/// One value of the covering record, its default where the record leaves it out (none
/// for `max_stitch_distance`).
pub fn value_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
    field: RuleField,
) -> Option<super::Sourced<RuleValue>> {
    let found = return_path_in(pcb, net, layer, areas)?;
    let value = match field {
        RuleField::Margin => Some(found.margin),
        RuleField::IgnoreLength => Some(found.ignore_length),
        RuleField::MaxStitchDistance => found.max_stitch_distance,
        _ => None,
    }?;
    Some(super::Sourced {
        value: RuleValue::Length(value),
        rule: found.rule,
    })
}
