//! The link from rule records to Impedance Profiles.
//!
//! - A `track_width` record may name a single-ended profile and a `diff_pair` record a
//!   differential one, by name. A name no profile of a fitting kind has sets nothing.
//! - On a Layer the profile covers (its row included and solved), the row's width (and
//!   gap) is the record's preferred value there, ahead of any typed one, and the widths
//!   at the tolerance's ends are its `min` and `max` where it types none.
//! - On a Layer the profile does not cover, the record supplies none of these, so the
//!   next record in the normal order does; its typed values still count.
//! - What the profile row says is read from the row's stored record, which the settle
//!   step after every edit writes from a fresh solve.
//!
//! [`control`] says which profile, if any, a Net's width follows on a Layer: what the
//! Routing Bar marks, `impedance_uncovered` checks, and the side gap, delay and Reference
//! Layers read.

use reda_impedance::stackup::Row;
use reda_model::geom::Nm;
use reda_model::{
    DesignRule, ImpedanceProfile, PcbDocument, ProfileRow, RowFigures, RuleField, RuleKind, Uuid,
};

use crate::rules::{self, pair};

/// The board's Impedance Profile called `name`, ignoring case and surrounding space.
pub fn named<'a>(pcb: &'a PcbDocument, name: &str) -> Option<&'a ImpedanceProfile> {
    let name = name.trim();
    pcb.stackup()
        .impedance_profiles
        .iter()
        .find(|p| p.name.trim().eq_ignore_ascii_case(name))
}

/// The profile `record` names, where the board has one of that name and of a kind the
/// record takes.
pub fn profile_of<'a>(pcb: &'a PcbDocument, record: &DesignRule) -> Option<&'a ImpedanceProfile> {
    let profile = named(pcb, record.values.profile.as_deref()?)?;
    profile.kind.fits(record.kind).then_some(profile)
}

/// `profile`'s row on `layer` and its figures, where the profile covers that Layer: the
/// row is included and has a solution.
pub fn covered(profile: &ImpedanceProfile, layer: Uuid) -> Option<(&ProfileRow, &RowFigures)> {
    let row = profile.rows.iter().find(|r| r.layer == layer)?;
    if !row.included {
        return None;
    }
    Some((row, row.solved.as_ref()?.figures()?))
}

/// The value the profile `record` names supplies for `field` on `layer`: the row's width
/// as the preferred width, the widths at the tolerance's ends as `min` and `max`, and for
/// a pair the row's gap as the preferred gap. `None` where the record names no profile
/// that covers the Layer, and for any other field.
pub fn supplied(
    pcb: &PcbDocument,
    record: &DesignRule,
    layer: Option<Uuid>,
    field: RuleField,
) -> Option<Nm> {
    record.values.profile.as_ref()?;
    let (_, figures) = covered(profile_of(pcb, record)?, layer?)?;
    use RuleField::*;
    match (record.kind, field) {
        (RuleKind::TrackWidth, Preferred) | (RuleKind::DiffPair, WidthPreferred) => figures.width,
        (RuleKind::TrackWidth, Min) | (RuleKind::DiffPair, WidthMin) => Some(figures.width_min),
        (RuleKind::TrackWidth, Max) | (RuleKind::DiffPair, WidthMax) => Some(figures.width_max),
        (RuleKind::DiffPair, GapPreferred) => figures.gap,
        _ => None,
    }
}

/// The profile a Net's width follows on one Layer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Control<'a> {
    /// The record `rule` names `profile`, which covers the Layer with `row`.
    Covered {
        rule: Uuid,
        profile: &'a ImpedanceProfile,
        row: &'a ProfileRow,
        figures: &'a RowFigures,
    },
    /// The record `rule` names `profile`, which leaves the Layer out or has no solution
    /// there: the width is not impedance-controlled.
    Uncovered {
        rule: Uuid,
        profile: &'a ImpedanceProfile,
    },
}

impl<'a> Control<'a> {
    pub fn profile(&self) -> &'a ImpedanceProfile {
        match self {
            Control::Covered { profile, .. } | Control::Uncovered { profile, .. } => profile,
        }
    }

    /// The record that names the profile.
    pub fn rule(&self) -> Uuid {
        match self {
            Control::Covered { rule, .. } | Control::Uncovered { rule, .. } => *rule,
        }
    }

    /// The covered row's figures; `None` on a Layer the profile does not cover.
    pub fn figures(&self) -> Option<&'a RowFigures> {
        match self {
            Control::Covered { figures, .. } => Some(figures),
            Control::Uncovered { .. } => None,
        }
    }
}

/// The profile the width of copper on `net` follows on `layer`, at a place inside
/// `areas` (highest rank first): that of the first record, in the order the preferred
/// width resolves in, that names a profile or types a preferred width, where it names
/// one. For a Net of a Differential Pair the pair's `diff_pair` records come first, as
/// for the width. Copper on no Net follows none.
pub fn control<'a>(
    pcb: &'a PcbDocument,
    net: Option<Uuid>,
    layer: Uuid,
    areas: &[Uuid],
) -> Option<Control<'a>> {
    net?;
    if let Some(pair) = pair::pair_of(pcb, net)
        && let Some(found) = walk(
            pcb,
            pair::pair_candidates_in(pcb, pair, Some(layer), areas),
            layer,
            RuleField::WidthPreferred,
        )
    {
        return found;
    }
    let classes = rules::ranked_classes(pcb, net);
    let records = rules::candidates_in(pcb, areas, &classes, Some(layer), RuleKind::TrackWidth);
    walk(pcb, records, layer, RuleField::Preferred).flatten()
}

/// The first of `records` that names a profile (`Some(Some(..))`) or types `preferred`
/// (`Some(None)`); `None` where none does. A disabled record counts only board-wide, as
/// for the preferred value itself.
fn walk<'a>(
    pcb: &'a PcbDocument,
    records: Vec<&'a DesignRule>,
    layer: Uuid,
    preferred: RuleField,
) -> Option<Option<Control<'a>>> {
    for record in records
        .into_iter()
        .filter(|r| r.enabled || r.scope.is_board_wide())
    {
        if let Some(profile) = profile_of(pcb, record) {
            let rule = record.uuid;
            return Some(Some(match covered(profile, layer) {
                Some((row, figures)) => Control::Covered {
                    rule,
                    profile,
                    row,
                    figures,
                },
                None => Control::Uncovered { rule, profile },
            }));
        }
        if record.values.get(preferred).is_some() {
            return Some(None);
        }
    }
    None
}

/// The coplanar side gap that replaces `clearance` between Tracks of `net` on `layer`
/// and Zone fill there: the row's,
/// where the Net follows a coplanar profile that covers the Layer.
pub fn side_gap(pcb: &PcbDocument, net: Option<Uuid>, layer: Uuid, areas: &[Uuid]) -> Option<Nm> {
    match control(pcb, net, layer, areas)? {
        Control::Covered {
            profile, figures, ..
        } if profile.kind.is_coplanar() => figures.side_gap,
        _ => None,
    }
}

/// The delay per length of a Track on `net` on `layer`, in fs per mm:
/// the covering profile row's figure,
/// else the Layer's default, solved for the board-wide preferred Track width against
/// the nearest plane Layer each way. `None` where the Layer's default cannot be solved.
pub fn track_delay(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Uuid,
    areas: &[Uuid],
) -> Option<u64> {
    if let Some(figures) = control(pcb, net, layer, areas).and_then(|c| c.figures()) {
        return Some(figures.delay);
    }
    let info = pcb.stackup().info();
    super::layers(pcb, &info)
        .into_iter()
        .find(|l| l.layer == layer)?
        .z0
        .map(|z| z.delay)
}

/// The Reference Layers, above and below, of a Track on `net` on `layer`:
/// the covering profile row's, else the row defaults,
/// the nearest plane or mixed Layer each way.
pub fn references(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Uuid,
    areas: &[Uuid],
) -> (Option<Uuid>, Option<Uuid>) {
    match control(pcb, net, layer, areas) {
        Some(Control::Covered { row, .. }) => (row.top_reference, row.bottom_reference),
        _ => {
            let row = Row::defaults(pcb, layer);
            (row.top_reference, row.bottom_reference)
        }
    }
}
