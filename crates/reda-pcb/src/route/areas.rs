//! Rule Areas while routing: a route ends its
//! segment at a Rule Area's edge where the width changes, and goes on with the width for
//! the new side.
//!
//! - A route at the `preferred` width takes each side's `preferred`; a width the user
//!   chose is kept, clipped into each side's range ([`Follow`]), as at a Layer change.
//! - The side the route's current leg is on keeps the width the route has, so a route
//!   that crosses out and back comes back to it.
//! - Only an edge where the width changes breaks the route. An area that changes only
//!   the clearance is measured where the copper is by the checks, with no break.
//! - The mode's path is found at the width of the side it starts on. Where it crosses
//!   into a side of another width, the mode runs again from the edge at that width, the
//!   copper before the edge in place ([`follow`]): pushing and walking round each take
//!   the width the copper has where they are.
//! - Smoothing keeps each stretch on its own side: a segment that would cross an edge
//!   where the width changes, or lie on a side whose range its width breaks, is not taken
//!   ([`Sides::fits`]), so every break stays on its edge.

use std::sync::Arc;

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, RuleKind, Uuid};
use reda_router::Budget;

use super::modes::{self, Found};
use super::{Leg, ObstacleMode, Request, Step, corner_path};
use crate::copper::Copper;
use crate::rules::place::Areas;
use crate::rules::track_width_range_in;

/// The kinds whose area records set a Track's width: `track_width`, and `diff_pair`'s
/// `width` on a pair's Nets.
pub const WIDTH_KINDS: [RuleKind; 2] = [RuleKind::TrackWidth, RuleKind::DiffPair];

/// The Rule Areas that set a width somewhere, highest rank first.
pub fn width_areas(pcb: &PcbDocument) -> Arc<Areas> {
    Areas::named_by_cached(pcb, &WIDTH_KINDS)
}

/// The kinds whose area records set a Via's size.
pub const VIA_KINDS: [RuleKind; 2] = [RuleKind::ViaSize, RuleKind::MicroviaSize];

/// The Rule Areas that set a Via's size somewhere, highest rank first: a Via takes the
/// size for the areas its centre is in.
pub fn via_areas(pcb: &PcbDocument) -> Arc<Areas> {
    Areas::named_by_cached(pcb, &VIA_KINDS)
}

/// How many edges one move follows; past them the rest of the path takes each side's
/// width where it runs, with no further run of the mode.
const MAX_EDGES: usize = 8;

/// How a route's width follows the Rule Areas it crosses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follow {
    /// The route follows the `preferred` width: each side's.
    Preferred,
    /// A width the user chose (typed, picked from the chooser, remembered or picked up),
    /// clipped into each side's range.
    Chosen(Nm),
    /// The width of a body that stands for several Tracks (a Bundle's), which no Rule
    /// Area changes: the Tool it routes for ends its run at an edge itself.
    Body(Nm),
}

impl Follow {
    /// `Chosen` for a width the user chose, `Preferred` for none.
    pub fn new(chosen: Option<Nm>) -> Follow {
        chosen.map_or(Follow::Preferred, Follow::Chosen)
    }

    /// The width for copper on `net` on `layer` inside `areas`.
    pub fn width(self, pcb: &PcbDocument, net: Option<Uuid>, layer: Uuid, areas: &[Uuid]) -> Nm {
        let range = track_width_range_in(pcb, net, Some(layer), areas);
        match self {
            Follow::Preferred => range.default_size(),
            Follow::Chosen(width) => range.clip(width),
            Follow::Body(width) => width,
        }
    }
}

/// The width at each place along a route on one Layer: the route's own width on the side
/// its current leg is on, each other side's from [`Follow`].
#[derive(Clone)]
pub(crate) struct Sides<'a> {
    pcb: &'a PcbDocument,
    net: Option<Uuid>,
    layer: Uuid,
    follow: Follow,
    areas: Arc<Areas>,
    /// The areas the route's current leg is in, and its width there.
    base: (Vec<Uuid>, Nm),
    /// Auto-shrink is on: a segment may be narrower than its side's width.
    shrinks: bool,
}

impl<'a> Sides<'a> {
    /// The sides for `r`'s route (from `r.start`); `None` where no Rule Area
    /// sets a width. The current leg's side is where its last placed segment is, or with
    /// nothing placed where the route starts (its width was taken there).
    pub fn of(pcb: &'a PcbDocument, r: &Request) -> Option<Sides<'a>> {
        let areas = width_areas(pcb);
        if areas.is_empty() || matches!(r.follow, Follow::Body(_)) {
            return None;
        }
        // With nothing placed, the route's width was taken where it starts: that side.
        let base = match r.leg[..] {
            [.., a, b] if b == r.start && a != b => areas.at(middle(a, b)),
            _ => areas.at(r.start),
        };
        Some(Sides {
            pcb,
            net: r.net,
            layer: r.layer,
            follow: r.follow,
            areas,
            base: (base, r.width),
            shrinks: r.auto_shrink && r.mode.shrinks(),
        })
    }

    /// The width on the side inside `areas`.
    pub fn width(&self, areas: &[Uuid]) -> Nm {
        if areas == self.base.0 {
            self.base.1
        } else {
            self.follow.width(self.pcb, self.net, self.layer, areas)
        }
    }

    /// The width on the side the segment `a`–`b` is on, judged at its middle.
    pub fn width_at(&self, a: Point, b: Point) -> Nm {
        self.width(&self.areas.at(middle(a, b)))
    }

    /// `path` cut where the width changes, and each segment's width.
    pub fn split(&self, path: &[Point]) -> (Vec<Point>, Vec<Nm>) {
        let mut points = vec![path[0]];
        let mut widths: Vec<Nm> = Vec::new();
        for w in path.windows(2) {
            let mut pieces = self.areas.split_segment(w[0], w[1]).into_iter();
            let mut last = None;
            for (areas, _, to) in pieces.by_ref() {
                let width = self.width(&areas);
                match last {
                    Some(l) if l == width => {
                        *points.last_mut().expect("a start") = to;
                    }
                    Some(_) => {
                        points.push(to);
                        widths.push(width);
                    }
                    None => {
                        points.push(to);
                        widths.push(width);
                    }
                }
                last = Some(width);
            }
            // A segment ends where it ends, whatever the rounding of its last cut.
            *points.last_mut().expect("a start") = w[1];
        }
        (points, widths)
    }

    /// `path` with the widths `found` gives it (auto-shrink narrows some segments below
    /// the route's width), cut where the width changes: each segment the narrower of its
    /// side's width and the width found.
    pub fn split_narrowed(&self, path: &[Point], found: &[Nm], full: Nm) -> (Vec<Point>, Vec<Nm>) {
        let mut points = vec![path[0]];
        let mut widths: Vec<Nm> = Vec::new();
        for (i, w) in path.windows(2).enumerate() {
            let narrowed = found.get(i).copied().filter(|&n| n < full);
            let (cut, side) = self.split(&[w[0], w[1]]);
            for (to, width) in cut[1..].iter().zip(side) {
                points.push(*to);
                widths.push(narrowed.map_or(width, |n| n.min(width)));
            }
        }
        (points, widths)
    }

    /// Whether a segment `a`–`b` at `width` stays on one side and fits it: it crosses no
    /// edge where the width changes, and its width is the side's, or with auto-shrink on
    /// narrower inside the side's range. Smoothing takes only such segments: one at another
    /// width would not fold with a leg back along it at the side's width.
    pub fn fits(&self, a: Point, b: Point, width: Nm) -> bool {
        let pieces = self.areas.split_segment(a, b);
        let side = self.width(&pieces[0].0);
        if pieces[1..]
            .iter()
            .any(|(areas, ..)| self.width(areas) != side)
        {
            return false;
        }
        self.fits_side(&pieces[0].0, width)
    }

    /// Whether copper along `points` at `width` fits each side it passes through, as the
    /// DRC judges it: an arc rounded across an edge meets the width on both sides.
    pub fn fits_along(&self, points: &[Point], width: Nm) -> bool {
        self.areas
            .split_path(points)
            .iter()
            .all(|part| self.fits_side(&part.areas, width))
    }

    /// Whether `width` fits the side inside `areas`: it is the side's width, or with
    /// auto-shrink on narrower inside the side's range.
    fn fits_side(&self, areas: &[Uuid], width: Nm) -> bool {
        let side = self.width(areas);
        width == side
            || self.shrinks
                && width < side
                && track_width_range_in(self.pcb, self.net, Some(self.layer), areas)
                    .breach(width)
                    .is_none()
    }
}

fn middle(a: Point, b: Point) -> Point {
    Point::new(
        Nm(a.x.0 + (b.x.0 - a.x.0) / 2),
        Nm(a.y.0 + (b.y.0 - a.y.0) / 2),
    )
}

/// `found`, the mode's path at the width of the side `r`'s route is on, run again from
/// each edge it crosses into a side of another width at that side's width, the copper
/// before the edge laid; with each segment's width. Unchanged where no Rule Area sets a
/// width. The runs take their work from the move's `budget`.
pub(super) fn follow(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    found: Found,
    budget: &mut Budget,
) -> Found {
    if found.path.len() < 2 {
        return found;
    }
    // The request the path runs on: beyond an `auto_multilayer` Via, that Layer's.
    let (on, steps, ends) = match &found.via {
        Some(change) => modes::across(r, steps, ends, change),
        None => (r.clone(), steps.to_vec(), ends.to_vec()),
    };
    let Some(sides) = Sides::of(pcb, &on) else {
        return found;
    };
    if !found.widths.is_empty() {
        // Auto-shrink found the path: each side takes its width where it runs, no run
        // again.
        let (path, widths) = sides.split_narrowed(&found.path, &found.widths, on.width);
        return tidy(Found {
            path,
            widths,
            ..found
        });
    }
    let mut out = found;
    let mut widths: Vec<Nm> = Vec::new();
    let mut steps = steps;
    let mut ends = ends;
    let mut width = on.width;
    let mut leg: Vec<Point> = if on.leg.last() == Some(&on.start) {
        on.leg.clone()
    } else {
        vec![on.start]
    };
    let mut from = 0;
    // The request `out` was found on from `from`: what it pushed beyond an edge it pushed
    // at the wrong width.
    let mut run = on.clone();
    for round in 0..=MAX_EDGES {
        let (cut, side) = sides.split(&out.path[from..]);
        let Some(change) = side.iter().position(|&w| w != width) else {
            widths.extend(side);
            break;
        };
        // A run from an edge that crosses straight back, or past the last edge followed:
        // each side's width where the path runs.
        if (change == 0 && from > 0) || round == MAX_EDGES {
            widths.extend(side);
            out.path.truncate(from);
            out.path.extend(cut);
            break;
        }
        let (edge, next) = (cut[change], side[change]);
        let mut to_edge = cut[..=change].to_vec();
        if out.pushed != run.moved {
            // It pushed: the run again only as far as the edge, so it pushes nothing the
            // part beyond pushed at this side's width.
            let short = Request {
                cursor: edge,
                ..run.clone()
            };
            let again = modes::run(copper, pcb, &short, &steps, &ends, &to_edge, budget);
            if again.fell_back.is_none()
                && again.path.first() == to_edge.first()
                && again.path.last() == Some(&edge)
            {
                to_edge = again.path;
                out.pushed = again.pushed;
            }
        }
        widths.extend(std::iter::repeat_n(width, to_edge.len() - 1));
        leg.extend_from_slice(&to_edge[1..]);
        out.path.truncate(from);
        out.path.extend_from_slice(&to_edge);
        from = out.path.len() - 1;
        if leg.len() > 1 {
            ends.push((on.layer, edge));
            steps.push(Step::Leg(Leg::new(
                on.layer,
                width,
                std::mem::take(&mut leg),
            )));
        }
        leg = vec![edge];
        let beyond = Request {
            start: edge,
            width: next,
            mode: if on.mode == ObstacleMode::AutoMultilayer {
                ObstacleMode::Auto
            } else {
                on.mode
            },
            leg: vec![edge],
            leg_arcs: Vec::new(),
            moved: out.pushed.clone(),
            layer_changes: Vec::new(),
            previous: None,
            ..on.clone()
        };
        // The cursor's corner path from the edge, unless it jogs a micro-segment: an edge a
        // few nanometres beside the cursor's line, where the run walked round something past
        // it (the walk's rounding). Then the way the run went on from the edge.
        let mut corners = corner_path(edge, on.cursor, on.corner, on.posture);
        let micro = super::smoothing::micro_segment(pcb, on.net).0 as f64;
        let jogs = |path: &[Point]| {
            path.windows(2).any(|w| {
                let l = ((w[1].x.0 - w[0].x.0) as f64).hypot((w[1].y.0 - w[0].y.0) as f64);
                l > 0.0 && l <= micro
            })
        };
        if jogs(&corners) && !jogs(&cut[change..]) {
            corners = cut[change..].to_vec();
        }
        let again = modes::run(copper, pcb, &beyond, &steps, &ends, &corners, budget);
        out.path.extend_from_slice(&again.path[1..]);
        out.pushed = again.pushed;
        out.fell_back = out.fell_back.or(again.fell_back);
        run = beyond;
        width = next;
    }
    out.widths = widths;
    tidy(out)
}

/// `found` with no segment of no length; empty `widths` where every segment has the
/// first one's width and that is all one side.
fn tidy(mut found: Found) -> Found {
    let mut points = vec![found.path[0]];
    let mut widths = Vec::new();
    for (w, &width) in found.path.windows(2).zip(&found.widths) {
        if w[0] != w[1] {
            points.push(w[1]);
            widths.push(width);
        }
    }
    found.path = points;
    found.widths = widths;
    found
}

/// A route's corners, each segment cut where the width for `follow` changes: the Tracks
/// `pcb.track.add` lays with no width given, as `(from, to, width)`.
pub fn tracks_along(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Uuid,
    points: &[Point],
    follow: Follow,
) -> Vec<(Point, Point, Nm)> {
    let areas = width_areas(pcb);
    let mut out: Vec<(Point, Point, Nm)> = Vec::new();
    for w in points.windows(2) {
        let pieces = areas.split_segment(w[0], w[1]);
        let mut from = w[0];
        let mut last: Option<Nm> = None;
        for (areas, _, to) in pieces {
            let width = follow.width(pcb, net, layer, &areas);
            match (last, out.last_mut()) {
                (Some(l), Some(t)) if l == width => t.1 = to,
                _ => out.push((from, to, width)),
            }
            from = to;
            last = Some(width);
        }
        if let Some(t) = out.last_mut() {
            t.1 = w[1];
        }
    }
    out
}
