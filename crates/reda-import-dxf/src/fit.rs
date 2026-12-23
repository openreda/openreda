//! Smooth curves as arcs: each span of a curve is replaced by the arc through its ends and
//! its middle, and split in two until the whole curve between keeps within the tolerance
//! of that arc (0.005 mm).
//!
//! Samples of the curve only rule an arc out: they see nothing of where the curve runs
//! between them, and a heavily weighted span runs far in a sliver of its parameter. An arc
//! is kept once it is shown to hold: the curve lies within the convex hull of its control
//! points, and that hull, halved where it is too coarse to tell, keeps within the tolerance.

use std::f64::consts::TAU;

use crate::shape::{Piece, Xy};

/// A curve the fitter can bound: each stretch of it lies within the convex hull of a few
/// points, as a rational curve with positive weights lies within its control points'.
pub(crate) trait Curve {
    /// The point at parameter `t`.
    fn point(&self, t: f64) -> Xy;
    /// Points whose convex hull holds the curve from `a` to `b`, both within one span
    /// between the breaks it is fitted over.
    fn hull(&self, a: f64, b: f64) -> Vec<Xy>;
}

/// Curve samples checked against each arc, besides its three points, to rule it out
/// before bounding it.
const SAMPLES: usize = 16;
/// The share of the tolerance the fit keeps to, leaving room for rounding.
const MARGIN: f64 = 1.0 - 1e-6;
/// How many times a span may be halved.
const MAX_DEPTH: u32 = 24;
/// How many times a span's hull may be halved in showing that it keeps to its arc. One
/// that still can't tell is halved as a span instead.
const MAX_HULL_DEPTH: u32 = 12;
/// The most pieces one curve becomes. A curve that needs more is far too large for a
/// board, and the import refuses it on its size.
const MAX_PIECES: usize = 1 << 16;

/// `curve` from `breaks[0]` to its last break as arcs and lines within `tolerance` of it.
/// Each span between breaks is fitted alone, so a corner at a break stays sharp.
pub(crate) fn fit(curve: &dyn Curve, breaks: &[f64], tolerance: f64) -> Vec<Piece> {
    let mut fitter = Fitter {
        curve,
        tolerance,
        pieces: Vec::new(),
    };
    for span in breaks.windows(2) {
        let (t0, t1) = (span[0], span[1]);
        if t1 > t0 {
            fitter.span(t0, t1, curve.point(t0), curve.point(t1), 0);
        }
    }
    fitter.pieces
}

struct Fitter<'c> {
    curve: &'c dyn Curve,
    tolerance: f64,
    pieces: Vec<Piece>,
}

impl Fitter<'_> {
    fn span(&mut self, t0: f64, t1: f64, p0: Xy, p1: Xy, depth: u32) {
        let tm = (t0 + t1) / 2.0;
        let pm = self.curve.point(tm);
        let finite = |p: Xy| p.x.is_finite() && p.y.is_finite();
        if !(finite(p0) && finite(pm) && finite(p1)) {
            // Coordinates past what a float holds: a broken file, with nothing to fit. The
            // pieces either side end here, so the import refuses the drawing on its size.
            self.pieces.push(Piece::Line { from: p0, to: p1 });
            return;
        }
        // Coordinates far past a board's lose the tolerance in rounding; a fit to a ten
        // millionth of their size is as close as they hold, and far below the tolerance on
        // anything within an import's reach.
        let size = [p0, pm, p1]
            .iter()
            .flat_map(|p| [p.x.abs(), p.y.abs()])
            .fold(0.0, f64::max);
        let tolerance = self.tolerance.max(size * 1e-7) * MARGIN;
        let stop = depth >= MAX_DEPTH || self.pieces.len() >= MAX_PIECES;
        // A span that comes back to where it started has no arc through its ends.
        let closed = p0 == p1 && pm != p0;
        if !closed || stop {
            let piece = through(p0, pm, p1);
            let fits = stop
                || ((1..SAMPLES).all(|i| {
                    let t = t0 + (t1 - t0) * i as f64 / SAMPLES as f64;
                    // Not-a-number distances never fit, so a broken curve stops at the
                    // limits.
                    distance(piece, self.curve.point(t)) <= tolerance
                }) && self.holds(piece, t0, t1, tolerance, 0));
            if fits {
                if p0 != p1 {
                    self.pieces.push(piece);
                }
                return;
            }
        }
        self.span(t0, tm, p0, pm, depth + 1);
        self.span(tm, t1, pm, p1, depth + 1);
    }

    /// Whether the curve from `a` to `b` keeps within `tolerance` of `piece` everywhere:
    /// shown on the hull of its control points, halved while that hull is too coarse to
    /// tell, and refused at the first point of it found too far.
    fn holds(&self, piece: Piece, a: f64, b: f64, tolerance: f64, depth: u32) -> bool {
        let m = (a + b) / 2.0;
        let pm = self.curve.point(m);
        let off = distance(piece, pm);
        if off.is_nan() || off > tolerance {
            return false;
        }
        if bound(piece, &self.curve.hull(a, b), pm) <= tolerance {
            return true;
        }
        depth < MAX_HULL_DEPTH
            && self.holds(piece, a, m, tolerance, depth + 1)
            && self.holds(piece, m, b, tolerance, depth + 1)
    }
}

/// The largest of `values`, or not a number when any is.
fn worst(values: impl Iterator<Item = f64>) -> f64 {
    values.fold(0.0, |m, d| if d > m || d.is_nan() { d } else { m })
}

/// How far, at most, any point in the convex hull of `hull` is from `piece`. `inside` is
/// a point within the hull.
fn bound(piece: Piece, hull: &[Xy], inside: Xy) -> f64 {
    // Distance to a convex set is convex, and so is distance to a point: over the hull,
    // either is greatest at a corner.
    let corners = |f: &dyn Fn(Xy) -> f64| worst(hull.iter().map(|v| f(*v)));
    match piece {
        Piece::Line { .. } => corners(&|v| distance(piece, v)),
        Piece::Arc {
            from,
            sweep,
            centre,
            radius,
            ..
        } => {
            // Nothing in the hull is further from the arc than from `inside`, plus as far
            // as `inside` is from the arc.
            let near = distance(piece, inside) + corners(&|v| length(sub(v, inside)));
            match radial(from, sweep, centre, radius, hull, inside) {
                Some(radial) if !near.is_nan() => near.min(radial),
                _ => near,
            }
        }
    }
}

/// The bound on the hull's distance from the arc's circle when the hull lies within the
/// arc's sweep, seen from its centre, where that is its distance from the arc: the
/// hull's farthest corner from the centre past the radius, or the radius past the hull's
/// nearest reach towards the centre. `None` when the hull may reach out of the sweep.
fn radial(from: Xy, sweep: f64, centre: Xy, radius: f64, hull: &[Xy], inside: Xy) -> Option<f64> {
    let towards = sub(inside, centre);
    let reach = length(towards);
    if reach.is_nan() || reach <= 0.0 {
        return None;
    }
    let n = Xy::new(towards.x / reach, towards.y / reach);
    let sweep = sweep.to_radians();
    let start = (from.y - centre.y).atan2(from.x - centre.x);
    let at = n.y.atan2(n.x);
    // Angles are measured from the arc's start, the way it sweeps.
    let turn = if sweep >= 0.0 { 1.0 } else { -1.0 };
    let along = (turn * (at - start)).rem_euclid(TAU);
    let (mut first, mut last) = (along, along);
    let (mut nearest, mut farthest) = (f64::INFINITY, 0.0f64);
    for v in hull {
        let d = sub(*v, centre);
        let ahead = d.x * n.x + d.y * n.y;
        // Every corner within a quarter turn of `inside` keeps the hull in a convex cone
        // from the centre, between the corners' extreme angles.
        if ahead.is_nan() || ahead <= 0.0 {
            return None;
        }
        let angle = along + turn * cross(n, d).atan2(ahead);
        first = first.min(angle);
        last = last.max(angle);
        // The hull lies beyond the line through its nearest corner across `n`.
        nearest = nearest.min(ahead);
        farthest = farthest.max(length(d));
    }
    (first >= 0.0 && last <= sweep.abs()).then(|| (farthest - radius).max(radius - nearest))
}

fn sub(a: Xy, b: Xy) -> Xy {
    Xy::new(a.x - b.x, a.y - b.y)
}

fn cross(a: Xy, b: Xy) -> f64 {
    a.x * b.y - a.y * b.x
}

fn length(a: Xy) -> f64 {
    a.x.hypot(a.y)
}

/// The arc from `a` through `m` to `b`, or the line from `a` to `b` when the three are in
/// line.
pub(crate) fn through(a: Xy, m: Xy, b: Xy) -> Piece {
    // Worked in units of the longer side from `a`, so huge coordinates don't overflow.
    let unit = length(sub(m, a)).max(length(sub(b, a)));
    let scaled = |p: Xy| Xy::new((p.x - a.x) / unit, (p.y - a.y) / unit);
    let (am, ab) = (scaled(m), scaled(b));
    let turn = cross(am, ab);
    if unit.is_nan() || unit <= 0.0 || turn.abs() <= 1e-12 {
        return Piece::Line { from: a, to: b };
    }
    // The circumcentre, from `a`.
    let (sm, sb) = (am.x * am.x + am.y * am.y, ab.x * ab.x + ab.y * ab.y);
    let d = 2.0 * turn;
    let cx = (ab.y * sm - am.y * sb) / d * unit;
    let cy = (am.x * sb - ab.x * sm) / d * unit;
    let centre = Xy::new(a.x + cx, a.y + cy);
    let angle = |p: Xy| (p.y - centre.y).atan2(p.x - centre.x);
    let (from, to) = (angle(a), angle(b));
    // a → m → b turns left on a counter-clockwise arc.
    let sweep = if turn > 0.0 {
        (to - from).rem_euclid(std::f64::consts::TAU)
    } else {
        -(from - to).rem_euclid(std::f64::consts::TAU)
    };
    Piece::Arc {
        from: a,
        to: b,
        sweep: sweep.to_degrees(),
        centre,
        radius: cx.hypot(cy),
    }
}

/// How far `p` is from `piece`.
pub(crate) fn distance(piece: Piece, p: Xy) -> f64 {
    match piece {
        Piece::Line { from, to } => {
            let (d, ap) = (sub(to, from), sub(p, from));
            let len2 = d.x * d.x + d.y * d.y;
            let s = if len2 > 0.0 {
                ((ap.x * d.x + ap.y * d.y) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            length(sub(p, Xy::new(from.x + d.x * s, from.y + d.y * s)))
        }
        Piece::Arc {
            from,
            to,
            sweep,
            centre,
            radius,
        } => {
            let start = (from.y - centre.y).atan2(from.x - centre.x);
            let at = (p.y - centre.y).atan2(p.x - centre.x);
            let sweep = sweep.to_radians();
            let along = if sweep >= 0.0 {
                (at - start).rem_euclid(std::f64::consts::TAU)
            } else {
                (start - at).rem_euclid(std::f64::consts::TAU)
            };
            if along <= sweep.abs() {
                (length(sub(p, centre)) - radius).abs()
            } else {
                length(sub(p, from)).min(length(sub(p, to)))
            }
        }
    }
}
