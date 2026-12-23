//! What the routing Commands of several Tracks at once share: `pcb.diff_pair.route` and
//! `pcb.track.route_bundle`, each with its preview.

use reda_command::CommandError;
use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Uuid};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;

use super::track_route::{LegGeometry, PushedGeometry, Short, ViaGeometry, refused, via_members};
use crate::copper::{Copper, Item};
use crate::route::pair::OWN;
use crate::route::{LaidPiece, Obstacles, Pushed, RouteVia};

/// A proposed Track of one of the route's Nets.
#[derive(Debug, Serialize, JsonSchema)]
pub struct NetLegGeometry {
    pub net: Uuid,
    #[serde(flatten)]
    pub leg: LegGeometry,
}

/// A proposed Via of one of the route's Nets.
#[derive(Debug, Serialize, JsonSchema)]
pub struct NetViaGeometry {
    pub net: Uuid,
    #[serde(flatten)]
    pub via: ViaGeometry,
}

/// The Tracks and Vias of `pieces` as a preview gives them, in the order the edit adds
/// them.
pub(super) fn geometry(pieces: &[LaidPiece]) -> (Vec<NetLegGeometry>, Vec<NetViaGeometry>) {
    let mut tracks = Vec::new();
    let mut vias = Vec::new();
    for piece in pieces {
        match piece {
            LaidPiece::Track {
                net, layer, width, ..
            }
            | LaidPiece::Join {
                net, layer, width, ..
            } => tracks.push(NetLegGeometry {
                net: *net,
                leg: LegGeometry::of_pieces(*layer, *width, &piece.geometry()),
            }),
            LaidPiece::Via { net, at, via } => vias.push(NetViaGeometry {
                net: *net,
                via: ViaGeometry {
                    at: *at,
                    from: via.span.from,
                    to: via.span.to,
                    diameter: via.diameter,
                    hole: via.hole,
                },
            }),
        }
    }
    (tracks, vias)
}

/// The Routed Length `pieces` place on `net`: the plain sum of its Tracks, an arc's along
/// its curve.
pub(super) fn length_of(pieces: &[LaidPiece], net: Uuid) -> Nm {
    let total: f64 = (pieces.iter())
        .filter(|piece| piece.net() == net)
        .flat_map(LaidPiece::geometry)
        .map(|g| g.length())
        .sum();
    Nm(total.round() as i64)
}

/// Every Track of each pushed line, line by line, and every pushed Via.
pub(super) fn pushed_tracks(pushed: &[Pushed]) -> Vec<Uuid> {
    pushed.iter().flat_map(|p| p.objects()).collect()
}

/// Each pushed line as the segments and arcs it becomes, each pushed Via at its place.
pub(super) fn pushed_geometry(pushed: &[Pushed]) -> Vec<PushedGeometry> {
    pushed.iter().map(PushedGeometry::of).collect()
}

/// Click `click` unreached: where the route got and what blocked it, the route's own
/// copper left out.
pub(super) fn short_at(click: usize, at: Point, obstacles: &Obstacles) -> Short {
    let mut blocked_by: Vec<Uuid> = obstacles
        .copper
        .iter()
        .map(|h| h.item.object())
        .chain(obstacles.keepouts.iter().copied())
        .chain(obstacles.edges.iter().copied())
        .filter(|u| *u != OWN)
        .collect();
    blocked_by.sort();
    blocked_by.dedup();
    Short {
        click,
        at,
        blocked_by,
    }
}

/// The refusal of a route that stops `short` without `partial`.
pub(super) fn unreached_error(short: &Short) -> CommandError {
    CommandError {
        details: Some(json!({
            "click": short.click,
            "at": {"x": short.at.x.0, "y": short.at.y.0},
            "blocked_by": short.blocked_by,
        })),
        ..CommandError::rejected(format!(
            "click {} can't be reached; nothing was routed (`partial: true` commits the part \
             reached)",
            short.click
        ))
    }
}

/// The copper of Nets outside the route's (`nets`), Zone fills aside (they make way), on
/// `layer` under `at`, sorted.
fn foreign(copper: &Copper, layer: Uuid, at: Point, nets: &[Uuid]) -> Vec<Uuid> {
    let mut found: Vec<Uuid> = copper
        .items_at(layer, at)
        .into_iter()
        .filter(|&i| {
            !matches!(i, Item::Zone { .. }) && !copper.net(i).is_some_and(|n| nets.contains(&n))
        })
        .map(|i| i.object())
        .collect();
    found.sort();
    found.dedup();
    found
}

/// Refuses click `index` (`what` is `click` or `end`) on the copper of a Net outside the
/// route's `nets`.
pub(super) fn refuse_foreign(
    copper: &Copper,
    (layer, at): (Uuid, Point),
    nets: &[Uuid],
    index: usize,
    what: &str,
) -> Result<(), CommandError> {
    let found = foreign(copper, layer, at, nets);
    if found.is_empty() {
        return Ok(());
    }
    Err(refused(
        index,
        format!("the {what} is on another Net's copper"),
        &found,
    ))
}

/// The single Via or stack every Track gets from `from` to `to`, of `via_type` when
/// given: one type, allowed for every Net, and one size, the largest of the Nets' sizes.
pub(super) fn shared_members(
    pcb: &PcbDocument,
    nets: &[Uuid],
    (from, to): (Uuid, Uuid),
    at: Point,
    via_type: Option<Uuid>,
    pointer: &str,
) -> Result<Vec<RouteVia>, CommandError> {
    let (first, beside) = match nets.split_first() {
        Some((first, beside)) => (Some(*first), beside),
        None => (None, &[][..]),
    };
    // Neither a pair nor a Bundle reads a Net's remembered Via size.
    let chosen = via_members(
        pcb,
        first,
        beside,
        (from, to),
        at,
        via_type,
        (pointer, false),
    )?;
    let areas = crate::route::areas::via_areas(pcb).at(at);
    let mut members = Vec::with_capacity(chosen.len());
    for via in chosen {
        let kind = pcb.stackup().type_for_span(via.span).ok_or_else(|| {
            CommandError::rejected("no Via Type the Nets may use joins the two Layers")
        })?;
        let mut member = via;
        for &net in beside {
            if !crate::rules::via_type_allowed(pcb, Some(net), kind.uuid) {
                return Err(CommandError::rejected(
                    "the Nets' rules don't allow one Via Type for every Track",
                ));
            }
            let (diameter, hole) =
                crate::route::memory::via_start_in(pcb, Some(net), kind, false, &areas);
            if diameter.start > member.diameter.start {
                member.diameter = diameter;
            }
            member.hole = member.hole.max(hole);
        }
        members.push(member);
    }
    Ok(members)
}
