//! Rule Areas: the records that name one, a
//! free name for a new one, its rank, and the box a Footprint's area starts from.

use reda_model::geom::{Nm, Point};
use reda_model::{DesignRule, FootprintInstance, PcbDocument, Uuid};

use crate::zone::poly;

/// The rule records that name Rule Area `area` in their `area` scope, in file order.
/// Deleting the area deletes them too: the delete Command, Board Setup's Rule Areas page
/// and the Properties card read it.
pub fn naming_records(pcb: &PcbDocument, area: Uuid) -> Vec<&DesignRule> {
    pcb.rules().filter(|r| r.scope.area == Some(area)).collect()
}

/// `base` if no Rule Area has that name, otherwise `base 2`, `base 3`… the first free one.
pub fn free_name(pcb: &PcbDocument, base: &str) -> String {
    free_name_among(base, |name| pcb.rule_area_named(name).is_some())
}

/// `base`, or `base N` for the smallest N from 2 that `taken` refuses.
pub(crate) fn free_name_among(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_owned();
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|name| !taken(name))
        .expect("an unbounded search finds a free name")
}

/// The name a Rule Area gets when none is given: `Rule Area 1`, `Rule Area 2`…, the first
/// free one.
pub fn default_name(pcb: &PcbDocument) -> String {
    (1..)
        .map(|n| format!("Rule Area {n}"))
        .find(|name| pcb.rule_area_named(name).is_none())
        .expect("an unbounded search finds a free name")
}

/// The rank a new Rule Area takes: below every other one.
pub fn next_rank(pcb: &PcbDocument) -> u32 {
    pcb.rule_areas().map(|a| a.rank).max().unwrap_or(0) + 1
}

/// The box round a placed Footprint's Courtyard on every side (or its fallback box), as
/// (min, max); `None` when it has neither.
pub fn courtyard_box(pcb: &PcbDocument, instance: &FootprintInstance) -> Option<(Point, Point)> {
    crate::drc::placement::courtyards_or_box(pcb, instance)
        .values()
        .filter_map(poly::bounds)
        .map(|(a, b)| {
            (
                Point::new(Nm(a[0]), Nm(a[1])),
                Point::new(Nm(b[0]), Nm(b[1])),
            )
        })
        .reduce(|(a, b), (c, d)| {
            (
                Point::new(a.x.min(c.x), a.y.min(c.y)),
                Point::new(b.x.max(d.x), b.y.max(d.y)),
            )
        })
}
