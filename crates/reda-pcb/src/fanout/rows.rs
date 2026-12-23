//! Where the `rows` style puts each Pad's Via: out of the Pad or in under the body,
//! relative to the Footprint's body, at the distance asked for, staggered where the Vias
//! on one side of a row would not fit side by side.
//!
//! - **The body** is the box round the Footprint's Pad anchors in its own frame
//!   ([`Body`]). A Pad's side is the edge of that box it is closest to (a corner Pad goes
//!   with its row); out is away from the centre across that edge. A Pad at the centre has
//!   no side and no way to go.
//! - **A row** is the surface-mount Pads on one side, ordered along it.
//! - **The distance** runs from the end of the Pad (its furthest copper that way) to the
//!   Via's centre. `minimum` keeps the Via's land the Net's clearance from the Pad.
//! - **The way** a Pad goes follows its place in the whole row, so it does not hang on
//!   which other Pads the run fans out.
//! - **`stagger`** sends every second Via of the run on one side of a row further, by one
//!   land and one clearance, so it clears its neighbour's Via. It turns on by itself for
//!   one side of a row when two neighbouring Vias there would come closer than their lands
//!   and the clearance, or their holes closer than the hole-to-hole spacing.

use std::collections::BTreeMap;

use reda_model::geom::{Nm, Point};
use reda_model::{PadRef, PcbDocument, Uuid};

use super::layout::{Body, Layout, Side};
use super::{Direction, Distance, Settings, Target, targets, via_kind};
use crate::copper::{Copper, Item};
use crate::placed::placed_pads;
use crate::rules::place::{Areas, common};
use crate::rules::{clearance_between_in, hole_to_hole_between, net_rules_in};

/// The Via centre for each of `tried`, in order: `None` where the Pad has no way to go.
/// Each Pad goes the way its direction gives; one Footprint's Pads share a direction.
pub(super) fn ways(
    pcb: &PcbDocument,
    copper: &Copper,
    areas: &Areas,
    tried: &[(&Target, Direction)],
    settings: &Settings,
    layouts: &BTreeMap<Uuid, Layout>,
) -> Vec<Option<Point>> {
    let mut out = vec![None; tried.len()];
    let mut footprints: Vec<Uuid> = tried.iter().map(|(t, _)| t.pad.footprint).collect();
    footprints.sort();
    footprints.dedup();
    for footprint in footprints {
        let (Some(instance), Some(layout)) = (pcb.footprint(footprint), layouts.get(&footprint))
        else {
            continue;
        };
        let refs: Vec<PadRef> = placed_pads(pcb, instance)
            .iter()
            .map(|p| PadRef {
                footprint,
                pad: p.pad,
            })
            .collect();
        let smd = targets(pcb, copper, &refs);
        let body: &Body = &layout.body;
        // Each row's Pads, ordered along it.
        let mut rows: BTreeMap<Side, Vec<(i64, usize)>> = BTreeMap::new();
        for (i, target) in smd.iter().enumerate() {
            if let Some((side, along)) = body.side(target.placed.at) {
                rows.entry(side).or_default().push((along, i));
            }
        }
        let fanning: BTreeMap<Uuid, Direction> = (tried.iter())
            .filter(|(t, _)| t.pad.footprint == footprint)
            .map(|(t, direction)| (t.pad.pad, *direction))
            .collect();
        let mut via_at: BTreeMap<Uuid, Point> = BTreeMap::new();
        for (side, mut row) in rows {
            row.sort();
            let len = row.len();
            // The Pads of this run going each way, in row order. The way follows the
            // Pad's place in the whole row, so it does not hang on what else is fanned out.
            let mut ways: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
            for (index, (_, i)) in row.iter().enumerate() {
                if let Some(direction) = fanning.get(&smd[*i].pad.pad) {
                    ways.entry(sign(*direction, index, len))
                        .or_default()
                        .push(*i);
                }
            }
            for (way, group) in ways {
                let lands: Vec<Option<Land>> = group
                    .iter()
                    .map(|&i| Land::of(pcb, areas, &smd[i], settings))
                    .collect();
                let stagger =
                    settings.rows.stagger || !side_by_side(pcb, areas, &smd, &group, &lands);
                let outward = body.outward(side, way);
                for (nth, (&i, land)) in group.iter().zip(&lands).enumerate() {
                    let Some(land) = land else {
                        continue;
                    };
                    let target = &smd[i];
                    let mut distance = match settings.rows.distance {
                        Distance::Minimum => land.diameter.0 / 2 + land.clearance.0,
                        Distance::Typed(d) => d.0,
                    };
                    if stagger && nth % 2 == 1 {
                        distance += land.diameter.0 + land.clearance.0;
                    }
                    let end = reach(copper, target, outward);
                    let at = target.placed.at;
                    let t = end + distance as f64;
                    via_at.insert(
                        target.pad.pad,
                        Point::new(
                            Nm(at.x.0 + (outward.0 * t).round() as i64),
                            Nm(at.y.0 + (outward.1 * t).round() as i64),
                        ),
                    );
                }
            }
        }
        for (slot, (target, _)) in out.iter_mut().zip(tried) {
            if target.pad.footprint == footprint {
                *slot = via_at.get(&target.pad.pad).copied();
            }
        }
    }
    out
}

/// +1 for a Pad going out, -1 in: Pad `index` of a row of `len`.
fn sign(direction: Direction, index: usize, len: usize) -> i64 {
    let first_half = index < len.div_ceil(2);
    let out = match direction {
        Direction::Out => true,
        Direction::In => false,
        Direction::OutThenIn => first_half,
        Direction::InThenOut => !first_half,
        Direction::Alternating => index.is_multiple_of(2),
    };
    if out { 1 } else { -1 }
}

/// How far the Pad's copper reaches from its anchor in `direction`.
fn reach(copper: &Copper, target: &Target, direction: (f64, f64)) -> f64 {
    let item = Item::Pad {
        footprint: target.pad.footprint,
        pad: target.pad.pad,
    };
    let at = target.placed.at;
    copper
        .item_pieces(item)
        .into_iter()
        .filter(|(layer, _)| *layer == target.layer)
        .flat_map(|(_, shape)| shape.prims.iter())
        .map(|prim| {
            let furthest = prim
                .core
                .chords(1.0)
                .into_iter()
                .map(|p| {
                    (p[0] - at.x.0) as f64 * direction.0 + (p[1] - at.y.0) as f64 * direction.1
                })
                .fold(f64::MIN, f64::max);
            furthest + prim.radius as f64
        })
        .fold(0.0, f64::max)
        .ceil()
}

/// A Pad's Via as the rules size it: its land on the Pad's Layer, its hole, and the
/// clearance its Net keeps there.
#[derive(Clone, Copy)]
struct Land {
    diameter: Nm,
    hole: Nm,
    clearance: Nm,
}

impl Land {
    fn of(pcb: &PcbDocument, areas: &Areas, target: &Target, settings: &Settings) -> Option<Land> {
        let kind = via_kind(pcb, target, settings.via_type)?;
        let net = target.placed.net;
        let inside = areas.at(target.placed.at);
        let (diameter, hole) = crate::route::memory::via_start_in(pcb, net, kind, false, &inside);
        Some(Land {
            diameter: diameter.on(kind.span(), target.layer),
            hole,
            clearance: net_rules_in(pcb, net, Some(target.layer), &inside)
                .clearance
                .unwrap_or(Nm::ZERO),
        })
    }
}

/// Whether the Vias of `group` (one side of a row, in order) fit side by side: each pair
/// of neighbours as far apart as their lands and the clearance between their Nets there, and
/// their holes the hole-to-hole spacing.
fn side_by_side(
    pcb: &PcbDocument,
    areas: &Areas,
    smd: &[Target],
    group: &[usize],
    lands: &[Option<Land>],
) -> bool {
    group.windows(2).zip(lands.windows(2)).all(|(pair, land)| {
        let (Some(a), Some(b)) = (land[0], land[1]) else {
            return true;
        };
        let (p, q) = (&smd[pair[0]], &smd[pair[1]]);
        let apart = {
            let (x, y) = (
                (p.placed.at.x.0 - q.placed.at.x.0) as f64,
                (p.placed.at.y.0 - q.placed.at.y.0) as f64,
            );
            x.hypot(y)
        };
        let (n, m) = (p.placed.net, q.placed.net);
        let inside = common(&areas.at(p.placed.at), &areas.at(q.placed.at));
        let clearance = clearance_between_in(pcb, n, m, Some(p.layer), &inside).unwrap_or(Nm::ZERO);
        let spacing = hole_to_hole_between(pcb, n, m).unwrap_or(Nm::ZERO);
        apart >= ((a.diameter.0 + b.diameter.0) / 2 + clearance.0) as f64
            && apart >= ((a.hole.0 + b.hole.0) / 2 + spacing.0) as f64
    })
}
