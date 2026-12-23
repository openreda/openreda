//! The `stop` obstacle mode for drags: how far a drag can go before its copper breaks a
//! clearance rule it did not already break: other-Net copper, Keepouts, and the Board
//! Outline, Board Cutouts and non-plated holes within `edge_clearance`, as the Track Tool
//! sees them.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::geom::grown::Shape;
use reda_model::geom::{Nm, Point};
use reda_model::{PadKind, PcbDocument, RuleField, RuleKind, TrackGeometry, Uuid};
use rstar::AABB;

use super::Plan;
use crate::copper::shape::BoardShape as _;
use crate::copper::{Copper, Item, Proposal};

/// One rule a drag's copper breaks, with what it breaks it against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Hit {
    /// Copper of another Net, too close.
    Copper(Item),
    /// A Keepout it enters.
    Keepout(Uuid),
    /// A Board Outline or Cutout, or a non-plated hole, closer than `edge_clearance`.
    Edge(Uuid),
    /// Two Tracks of the drag itself, of different Nets, too close to each other.
    Own(Uuid, Uuid),
}

/// The steps a drag is walked in before the first blocked one is narrowed down.
const MAX_STEPS: i64 = 256;
/// The finest walking step, in nm.
const MIN_STEP: f64 = 20_000.0;

/// What a walk reads of the board once, not at every step: its edges, whether it has
/// Keepouts, and each Net's `edge_clearance` as it is asked for.
pub struct Limits {
    edges: Vec<crate::drc::edge::Edge>,
    keepouts: bool,
    edge_clearance: BTreeMap<Option<Uuid>, Option<Nm>>,
}

impl Limits {
    pub fn of(pcb: &PcbDocument) -> Limits {
        Limits {
            edges: crate::drc::edge::Edge::all(pcb),
            keepouts: pcb.keepouts().next().is_some(),
            edge_clearance: BTreeMap::new(),
        }
    }

    fn edge_clearance(&mut self, pcb: &PcbDocument, net: Option<Uuid>) -> Option<Nm> {
        *self
            .edge_clearance
            .entry(net)
            .or_insert_with(|| crate::rules::net_rules(pcb, net).edge_clearance)
    }

    /// The edges and non-plated holes a Track of `width` along `geometry` comes closer
    /// to than its Net's `edge_clearance`, or crosses to the wrong side of, as the Track
    /// Tool measures them.
    fn edges_hit(
        &mut self,
        pcb: &PcbDocument,
        copper: &Copper,
        geometry: &TrackGeometry,
        width: Nm,
        net: Option<Uuid>,
    ) -> Vec<Uuid> {
        let Some(required) = self.edge_clearance(pcb, net) else {
            return Vec::new();
        };
        let shape = Shape::track(geometry, width);
        let mut out = self.edges_near(&shape, geometry.ends(), required);
        out.extend(bare_holes_near(copper, &shape, required, None));
        out
    }

    /// The edges `shape` comes closer to than `required`, or has one of `points` on the
    /// wrong side of.
    fn edges_near(&self, shape: &Shape, (a, b): (Point, Point), required: Nm) -> Vec<Uuid> {
        (self.edges.iter())
            .filter(|edge| {
                let wrong_side = [a, b]
                    .iter()
                    .any(|p| edge.contains([p.x.0, p.y.0]) != edge.keeps_inside);
                wrong_side || edge.gap(shape).0 < required.0 as f64
            })
            .map(|edge| edge.uuid)
            .collect()
    }
}

/// The non-plated holes `shape` comes closer to than `required`, but for `own`'s.
fn bare_holes_near(copper: &Copper, shape: &Shape, required: Nm, own: Option<Uuid>) -> Vec<Uuid> {
    let (lo, hi) = shape.bounds();
    copper
        .bare_holes()
        .filter(|hole| {
            let (p, q) = hole.shape.bounds();
            let apart = (p[0] - hi[0])
                .max(lo[0] - q[0])
                .max(p[1] - hi[1])
                .max(lo[1] - q[1]);
            apart < required.0 && shape.distance(&hole.shape) < required.0 as f64
        })
        .filter_map(|hole| hole.objects.first().copied())
        .filter(|uuid| Some(*uuid) != own)
        .collect()
}

/// What the Free Pad `pad`, moved by a drag, breaks: other-Net copper its copper or hole
/// comes too close to, Keepouts for Pads of its kind, and edges and non-plated holes
/// closer than `edge_clearance`. A non-plated one has no copper: copper of other objects
/// keeps their own `edge_clearance` from its hole.
pub(crate) fn pad_hits(
    pcb: &PcbDocument,
    copper: &Copper,
    pad: &reda_model::FreePad,
    ignore: &[Uuid],
) -> BTreeSet<Hit> {
    let proposal = copper.propose_pad(pcb, pad);
    let mut out: BTreeSet<Hit> = (crate::keepout::keepouts_hit(pcb, &proposal).into_iter())
        .map(Hit::Keepout)
        .collect();
    let (pieces, _) = proposal.pieces(pcb);
    if pad.kind == PadKind::NonPlated {
        let reach = crate::rules::largest(pcb, RuleKind::EdgeClearance, RuleField::Value).0;
        for (layer, hole) in &pieces {
            let (lo, hi) = hole.bounds();
            let near = AABB::from_corners(
                [lo[0] - reach, lo[1] - reach],
                [hi[0] + reach, hi[1] + reach],
            );
            for (item, shape) in copper.pieces_in(*layer, near) {
                if ignore.contains(&item.object()) || matches!(item, Item::Zone { .. }) {
                    continue;
                }
                let required = crate::rules::net_rules(pcb, copper.net(item)).edge_clearance;
                if required.is_some_and(|r| hole.distance(shape) < r.0 as f64) {
                    out.insert(Hit::Copper(item));
                }
            }
        }
        return out;
    }
    let near = copper.clearance(pcb, &proposal, ignore);
    out.extend(near.into_iter().map(|h| Hit::Copper(h.item)));
    let edges = crate::route::edges_hit(pcb, &proposal);
    out.extend(edges.into_iter().map(Hit::Edge));
    if let Some(required) = crate::rules::net_rules(pcb, pad.net).edge_clearance {
        for (_, shape) in pieces.iter().filter(|(l, _)| proposal.has_land(*l)) {
            let holes = bare_holes_near(copper, shape, required, Some(pad.uuid));
            out.extend(holes.into_iter().map(Hit::Edge));
        }
    }
    out
}

/// What the plan's Tracks, Vias and Free Pads break: other-Net copper they come too close to,
/// Keepouts they enter, and edges and non-plated holes closer than `edge_clearance`.
pub fn hits(pcb: &PcbDocument, copper: &Copper, plan: &Plan) -> BTreeSet<Hit> {
    hits_within(pcb, copper, plan, &mut Limits::of(pcb))
}

/// [`hits`], reading the board's edges and rules from `limits`.
pub fn hits_within(
    pcb: &PcbDocument,
    copper: &Copper,
    plan: &Plan,
    limits: &mut Limits,
) -> BTreeSet<Hit> {
    let ignore = plan.touched();
    let mut out = BTreeSet::new();
    for track in plan.modified.iter().chain(&plan.created) {
        let proposal = Proposal::Track {
            layer: track.layer,
            geometry: track.geometry,
            width: track.width,
            net: track.net,
        };
        out.extend(
            copper
                .clearance(pcb, &proposal, &ignore)
                .into_iter()
                .map(|h| Hit::Copper(h.item)),
        );
        if limits.keepouts {
            out.extend(
                crate::keepout::keepouts_hit(pcb, &proposal)
                    .into_iter()
                    .map(Hit::Keepout),
            );
        }
        out.extend(
            limits
                .edges_hit(pcb, copper, &track.geometry, track.width, track.net)
                .into_iter()
                .map(Hit::Edge),
        );
    }
    for via in &plan.vias {
        let proposal = Proposal::Via {
            omitted: Vec::new(),
            span: via.span,
            at: via.at,
            diameter: via.diameter,
            hole: via.hole,
            net: via.net,
        };
        out.extend(
            copper
                .clearance(pcb, &proposal, &ignore)
                .into_iter()
                .map(|h| Hit::Copper(h.item)),
        );
        if limits.keepouts {
            out.extend(
                crate::keepout::keepouts_hit(pcb, &proposal)
                    .into_iter()
                    .map(Hit::Keepout),
            );
        }
        out.extend(
            crate::route::edges_hit(pcb, &proposal)
                .into_iter()
                .map(Hit::Edge),
        );
    }
    for pad in &plan.free_pads {
        out.extend(pad_hits(pcb, copper, pad, &ignore));
    }
    out.extend(own_hits(pcb, plan.modified.iter().chain(&plan.created)));
    out
}

/// The Tracks of `tracks` that come too close to each other: what a drag of several Nets
/// can do to itself.
fn own_hits<'a>(
    pcb: &PcbDocument,
    tracks: impl Iterator<Item = &'a reda_model::Track>,
) -> BTreeSet<Hit> {
    let tracks: Vec<_> = tracks.collect();
    let mut out = BTreeSet::new();
    if tracks.iter().all(|t| t.net == tracks[0].net) {
        return out;
    }
    let shapes: Vec<Shape> = (tracks.iter())
        .map(|t| Shape::track(&t.geometry, t.width))
        .collect();
    for (i, a) in tracks.iter().enumerate() {
        for (j, b) in tracks.iter().enumerate().skip(i + 1) {
            if a.layer != b.layer || (a.net == b.net && a.net.is_some()) {
                continue;
            }
            let (one, other) = ((&shapes[i], a.net), (&shapes[j], b.net));
            let gap = shapes[i].distance(&shapes[j]);
            if crate::copper::breach_between(pcb, one, other, a.layer, gap).is_some() {
                out.insert(Hit::Own(a.uuid.min(b.uuid), a.uuid.max(b.uuid)));
            }
        }
    }
    out
}

/// Whether the plan brings Tracks of its own Nets too close to each other that the board
/// keeps apart.
pub(crate) fn crowds_itself(pcb: &PcbDocument, plan: &Plan) -> bool {
    let now = own_hits(pcb, plan.modified.iter().chain(&plan.created));
    if now.is_empty() {
        return false;
    }
    let touched = plan.touched();
    let before = own_hits(pcb, touched.iter().filter_map(|u| pcb.track(*u)));
    !now.is_subset(&before)
}

/// The furthest point along the straight drag from nothing to `want` that `plan_for`
/// keeps clear: its copper breaks no clearance rule it did not already break before the
/// drag (at `plan_for(0)`). The result may be off grid, as a route's `stop` end is. A
/// drag `plan_for` refuses counts as blocked.
pub fn last_clear(
    pcb: &PcbDocument,
    copper: &Copper,
    want: Point,
    mut plan_for: impl FnMut(Point) -> Option<Plan>,
) -> Point {
    if want == Point::default() {
        return want;
    }
    let mut limits = Limits::of(pcb);
    let before = plan_for(Point::default())
        .map(|p| hits_within(pcb, copper, &p, &mut limits))
        .unwrap_or_default();
    let mut clear = |t: f64| -> bool {
        let by = along(want, t);
        by == Point::default()
            || plan_for(by)
                .is_some_and(|p| hits_within(pcb, copper, &p, &mut limits).is_subset(&before))
    };
    let length = (want.x.0 as f64).hypot(want.y.0 as f64);
    let steps = ((length / MIN_STEP).ceil() as i64).clamp(1, MAX_STEPS);
    let mut lo = 0.0;
    let mut hi = None;
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        if clear(t) {
            lo = t;
        } else {
            hi = Some(t);
            break;
        }
    }
    let Some(mut hi) = hi else {
        return want;
    };
    while (hi - lo) * length > 1.0 {
        let mid = (lo + hi) / 2.0;
        if clear(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    along(want, lo)
}

fn along(want: Point, t: f64) -> Point {
    Point::new(
        Nm((want.x.0 as f64 * t).trunc() as i64),
        Nm((want.y.0 as f64 * t).trunc() as i64),
    )
}
