//! The Bundle as one body: the run is routed
//! as one line as wide as every Track and gap together, through the Track Tool's own
//! router, as a pair's body is ([`super::super::pair`]).
//!
//! - **One line, the whole Bundle wide.** The offsets centre the Bundle on its centreline,
//!   so the body, the sum of the widths and the gaps wide, has the outer Tracks' outer
//!   edges for its edges on a straight stretch, and in an arc corner its arc is the
//!   Tracks' concentric arcs and the gaps between them. Copper of any of the Bundle's Nets
//!   is no obstacle to it ([`Request::partners`]), and it pushes none of them.
//! - **Every obstacle mode is the Track Tool's.** `push` shoves what is in the body's way
//!   and falls back to `walkaround` then `stop`; `hug_push` walks first; `walkaround`
//!   goes round; `stop` clips; `ignore` goes through. The body never splits: what one
//!   Track can't pass, the whole Bundle goes round, or stops at. Smoothing is the last
//!   pass, on the body, so it keeps every width and gap.
//! - **The move's budget** is one per `propose()` times the Track count.
//! - **The arcs' floor** is half the body's width: the innermost Track's radius, the
//!   centreline's less its offset, is then at least half its width.
//!
//! The body's clearance is the first Track's Net's. Every Track it stands for is checked
//! again on its own, per Net, before anything is placed (`propose`).

use reda_model::PcbDocument;
use reda_model::geom::{Nm, Point};

use super::super::areas::Follow;
use super::super::{Leg, LoopOptions, Proposed, Request, Step, corner_path, propose_head};
use super::{BundleRoute, BundleSettings, lanes};
use crate::copper::Copper;

/// The body's width for Tracks `widths` (by Track) at `offsets` (by Track, `order`
/// across): twice the furthest any Track's edge lies off the centreline, rounded up to
/// the nanometre.
pub(super) fn width(widths: &[Nm], order: &[usize], offsets: &[f64]) -> Nm {
    let half = order
        .iter()
        .map(|&t| offsets[t].abs() + widths[t].0 as f64 / 2.0)
        .fold(0.0f64, f64::max);
    Nm((2.0 * half).ceil() as i64)
}

/// The body's route from `ahead[0]` (where the run ends, or starts) along the corner path
/// `ahead` to its last point, in the Multi-Track Tool's settings, the Tracks in `order`
/// at `offsets`: its path, the neighbours it pushed, its arcs and what it fell back to, as
/// the Track Tool's `propose` gives them. `leads` are the Lead-ins and end Lead-ins it
/// places with it, by Track: copper of the route that pushed neighbours keep clear of, as
/// are the Tracks placed so far.
pub(super) fn route(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    (order, offsets): (&[usize], &[f64]),
    ahead: &[Point],
    leads: &[Vec<Vec<Point>>],
    s: &BundleSettings,
) -> Proposed {
    let (from, aim) = (ahead[0], *ahead.last().expect("a path has points"));
    let posture = if corner_path(from, aim, s.corner(), s.posture) == ahead {
        s.posture
    } else {
        s.posture.flipped()
    };
    let mut steps: Vec<Step> = Vec::new();
    for set in leads {
        for (t, lead) in set.iter().enumerate() {
            if lead.len() > 1 {
                steps.push(Step::Leg(Leg::new(r.layer, r.widths[t], lead.clone())));
            }
        }
    }
    // The Tracks as placed, which a pushed neighbour keeps clear of: their mitred corners
    // reach beyond the body's round ones. Before a Rule Area's edge, each stretch's.
    for stretch in &r.left {
        for (t, (points, _)) in stretch.laid().into_iter().enumerate() {
            if points.len() > 1 {
                steps.push(Step::Leg(Leg::new(r.layer, stretch.widths[t], points)));
            }
        }
    }
    if r.running() {
        let placed = lanes(&r.centre, super::heading(&r.centre), &r.order, &r.offsets);
        for &t in &r.order {
            steps.push(Step::Leg(Leg::new(r.layer, r.widths[t], placed[t].clone())));
        }
    }
    let leg = if r.running() {
        r.centre.clone()
    } else {
        vec![from]
    };
    let nets: Vec<_> = order.iter().map(|&t| r.starts[t].net).collect();
    let width = width(&r.widths, order, offsets);
    let request = Request {
        mode: s.mode(),
        corner: s.corner,
        arc_radius: s.arc_radius,
        posture,
        lookahead: false,
        partners: nets[1..].to_vec(),
        auto_terminate: false,
        loops: LoopOptions {
            enabled: false,
            ..s.loops
        },
        moved: r.pushed.clone(),
        leg_arcs: if r.running() {
            r.centre_arcs.clone()
        } else {
            Vec::new()
        },
        leg,
        smoothing: s.smoothing,
        follow: Follow::Body(width),
        ..Request::new(from, aim, r.layer, width, Some(nets[0]))
    };
    propose_head(copper, pcb, &request, &steps, &[], order.len())
}
