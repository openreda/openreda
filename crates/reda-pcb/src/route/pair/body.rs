//! The pair as one body: the coupled
//! run is routed as one line two Tracks wide, through the Track Tool's own router.
//!
//! - **One line, both Tracks and the gap wide.** The body is the centreline at twice the
//!   width plus the gap, so on a straight stretch its edges are the two Tracks' outer
//!   edges, and in an arc corner its arc is exactly both Tracks' concentric arcs and the
//!   gap between them. Copper of either Net is no obstacle to it
//!   ([`Request::partners`]), and it pushes neither.
//! - **Every obstacle mode is the Track Tool's.** `push` shoves what is in the body's way
//!   and falls back to `walkaround` then `stop`; `hug_push` walks first; `walkaround`
//!   goes round; `stop` clips; `ignore` goes through. Smoothing is the last pass, on the
//!   body, so it keeps the width and the gap. The move's budget is two lines'.
//! - **The arcs' floor** is half the body's width: the inner Track's radius, the
//!   centreline's less half the pitch, is then at least half its width.
//!
//! The body's clearance is the positive Net's. The two Tracks it stands for are checked
//! again one by one, per Net, before anything is placed (`propose`).

use reda_model::geom::{Nm, Point};

use super::super::{Leg, LoopOptions, Proposed, Request, Step, corner_path, propose_head};
use super::{PairRoute, PairSettings, rails};
use crate::copper::Copper;
use reda_model::PcbDocument;

/// How many lines the body's head counts as for the move's budget.
const LINES: usize = 2;

/// The body's width: both Tracks and the gap between them.
pub(super) fn width(r: &PairRoute) -> Nm {
    Nm(2 * r.width.0 + r.gap.0)
}

/// The body's route from `ahead[0]` (where the run ends, or starts) along the corner path
/// `ahead` to its last point, in the pair Tool's settings: its path, the neighbours it
/// pushed, its arcs and what it fell back to, as the Track Tool's `propose` gives them.
/// `leads` are the Lead-ins and end Lead-ins it places with it: copper of the route that
/// pushed neighbours keep clear of, as are the Tracks placed so far.
pub(super) fn route(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    ahead: &[Point],
    leads: &[&[Point]],
    s: &PairSettings,
) -> Proposed {
    let (from, aim) = (ahead[0], *ahead.last().expect("a path has points"));
    let posture = if corner_path(from, aim, s.corner, s.posture) == ahead {
        s.posture
    } else {
        s.posture.flipped()
    };
    let mut steps: Vec<Step> = leads
        .iter()
        .filter(|l| l.len() > 1)
        .map(|l| Step::Leg(Leg::new(r.layer, r.width, l.to_vec())))
        .collect();
    if let Some(first) = r.first {
        // The two Tracks as placed, which a pushed neighbour keeps clear of: their mitred
        // corners reach beyond the body's round ones.
        for side in [first, first.other()] {
            let rail = rails::rail(
                &r.centre,
                super::heading(&r.centre),
                side,
                first,
                r.spacing(),
            );
            steps.push(Step::Leg(Leg::new(r.layer, r.width, rail)));
        }
    }
    // The Layers the route left and its Vias: copper a pushed neighbour keeps clear of.
    for left in &r.left {
        for track in left.route.tracks() {
            if track.len() > 1 {
                steps.push(Step::Leg(Leg::new(
                    left.route.layer,
                    left.route.width,
                    track,
                )));
            }
        }
    }
    for vias in r.via_steps() {
        steps.extend(vias);
    }
    let leg = if r.placed() {
        r.centre.clone()
    } else {
        vec![from]
    };
    let request = Request {
        mode: s.mode(),
        corner: s.corner,
        arc_radius: s.arc_radius,
        posture,
        lookahead: false,
        partners: vec![r.nets[1]],
        auto_terminate: false,
        loops: LoopOptions {
            enabled: false,
            ..s.loops
        },
        moved: r.pushed.clone(),
        leg_arcs: if r.placed() {
            r.centre_arcs.clone()
        } else {
            Vec::new()
        },
        leg,
        smoothing: s.smoothing,
        ..Request::new(from, aim, r.layer, width(r), Some(r.nets[0]))
    };
    propose_head(copper, pcb, &request, &steps, &[], LINES)
}
