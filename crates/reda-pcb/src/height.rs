//! Component height: the limits that apply to a
//! placed Component and the height they are checked against. DRC
//! ([`crate::drc`]'s `height` checks), `pcb.rules.applicable` and `pcb.rules.affected`
//! all read these, so they agree.
//!
//! A Component's height is its Footprint copy's `height`, measured outward from the board
//! surface on its side. There is no stand-in value: the Stand-in Body's 1 mm is a display
//! fallback and never a height. Not Fitted Components are not checked.

use reda_model::geom::Nm;
use reda_model::{FootprintInstance, Keepout, PcbDocument, RuleField, RuleKind, Side, Uuid};
use schemars::JsonSchema;
use serde::Serialize;

use crate::drc::placement::courtyards_or_box;
use crate::rules::resolve;
use crate::zone::poly;

/// One height limit that applies to a Component.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Limit {
    /// The board-wide `component_height` record, for the maximum of the Component's side.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<Uuid>,
    /// The Height Area (a Keepout with `max_height`) the Component's Courtyard overlaps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keepout: Option<Uuid>,
    /// The tallest height allowed.
    pub max: Nm,
}

impl Limit {
    /// Whether `height` breaks it; an unknown height breaks nothing (it is
    /// `height_unknown` instead).
    pub fn broken_by(&self, height: Option<Nm>) -> bool {
        height.is_some_and(|h| h > self.max)
    }
}

/// The `component_height` value field of a board side.
pub fn side_field(side: Side) -> RuleField {
    match side {
        Side::Top => RuleField::TopMax,
        Side::Bottom => RuleField::BottomMax,
    }
}

/// `top` or `bottom`, for Violation arguments.
pub fn side_name(side: Side) -> &'static str {
    match side {
        Side::Top => "top",
        Side::Bottom => "bottom",
    }
}

/// The board-wide maximum for `side`, and its record; `None` when it is empty or the
/// record is disabled.
pub fn board_limit(pcb: &PcbDocument, side: Side) -> Option<Limit> {
    let sourced = resolve(pcb, None, RuleKind::ComponentHeight, side_field(side))?;
    Some(Limit {
        rule: Some(sourced.rule),
        keepout: None,
        max: sourced.value.length()?,
    })
}

/// Whether the height checks look at `instance`: only fitted Components are.
pub fn is_checked(instance: &FootprintInstance) -> bool {
    !instance.not_fitted
}

/// The Component's height: its Footprint copy's `height`, if it has one.
pub fn height(pcb: &PcbDocument, instance: &FootprintInstance) -> Option<Nm> {
    pcb.footprint_copy(instance.footprint)
        .and_then(|copy| copy.footprint.height)
}

/// Every height limit that applies to `instance`, in order: the board-wide maximum for
/// its side, if set, then each Height Area it overlaps ([`area_limits`]). Not Fitted
/// Components still list theirs; the checks skip them.
pub fn limits(pcb: &PcbDocument, instance: &FootprintInstance) -> Vec<Limit> {
    let mut out: Vec<Limit> = board_limit(pcb, instance.side).into_iter().collect();
    out.extend(area_limits(pcb, instance));
    out
}

/// The Height Areas (Keepouts with `max_height`) that `instance` overlaps, in file order:
/// those on its side whose area its Courtyard on that side, or else its fallback box,
/// overlaps, with no clearance (touching passes), like the footprints restriction.
pub fn area_limits(pcb: &PcbDocument, instance: &FootprintInstance) -> Vec<Limit> {
    let areas: Vec<(&Keepout, Nm)> = pcb
        .keepouts()
        .filter_map(|k| Some((k, k.height_area()?)))
        .filter(|(k, _)| pcb.keepout_sides(k).contains(&instance.side))
        .collect();
    if areas.is_empty() {
        return Vec::new();
    }
    let yards = courtyards_or_box(pcb, instance);
    let Some(yard) = yards.get(&instance.side) else {
        return Vec::new();
    };
    areas
        .into_iter()
        .filter(|(k, _)| {
            poly::gap(&crate::keepout::area(k), yard).is_some_and(|(_, _, overlaps)| overlaps)
        })
        .map(|(k, max)| Limit {
            rule: None,
            keepout: Some(k.uuid),
            max,
        })
        .collect()
}

/// A fitted Component over a Height Area it is too tall for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AreaBreak {
    pub footprint: Uuid,
    pub keepout: Uuid,
}

/// The Height Areas the Footprints `footprints` are too tall for where they stand in
/// `pcb`: what a move shows live as `component_height`. The board-wide maximum is left
/// out, since moving doesn't change it, and so is an unknown height.
pub fn area_breaks(pcb: &PcbDocument, footprints: &[Uuid]) -> Vec<AreaBreak> {
    let mut out = Vec::new();
    for instance in footprints.iter().filter_map(|u| pcb.footprint(*u)) {
        if !is_checked(instance) {
            continue;
        }
        let measured = height(pcb, instance);
        for limit in area_limits(pcb, instance) {
            if let Some(keepout) = limit.keepout
                && limit.broken_by(measured)
            {
                out.push(AreaBreak {
                    footprint: instance.uuid,
                    keepout,
                });
            }
        }
    }
    out
}

/// A Component's height and the limits on it, as `pcb.rules.applicable` explains them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Explained {
    pub side: Side,
    /// The Footprint's `height`; left out when it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<Nm>,
    /// Every limit that applies, each marked with whether the height breaks it.
    pub limits: Vec<ExplainedLimit>,
}

/// One limit on a Component and whether its height breaks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ExplainedLimit {
    #[serde(flatten)]
    pub limit: Limit,
    pub breaks: bool,
}

/// `instance`'s height and its limits.
pub fn explain(pcb: &PcbDocument, instance: &FootprintInstance) -> Explained {
    let height = height(pcb, instance);
    Explained {
        side: instance.side,
        height,
        limits: limits(pcb, instance)
            .into_iter()
            .map(|limit| ExplainedLimit {
                breaks: is_checked(instance) && limit.broken_by(height),
                limit,
            })
            .collect(),
    }
}

/// The Layers a Violation about the whole Component names, so its overlay colours all of
/// it: every Layer on its side, and every copper Layer for its through-hole Pads.
pub fn component_layers(pcb: &PcbDocument, instance: &FootprintInstance) -> Vec<Uuid> {
    pcb.layers()
        .layers
        .iter()
        .filter(|l| l.side == Some(instance.side) || l.kind == reda_model::LayerKind::Copper)
        .map(|l| l.uuid)
        .collect()
}
