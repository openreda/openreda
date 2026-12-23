//! Hulls: the area round an obstacle that a walking line's centreline must stay out of.
//!
//! A hull is grown past the obstacle's copper by the clearance, half the walking line's
//! width and [`SLACK`]. A line laid along a hull is therefore clear by the slack, and the
//! exact test ([`crate::collide`]) checks it at the real clearance.
//!
//! This is the only place that knows the horizontal, vertical and 45° limit: every hull is
//! an octagon whose edges run in those eight directions, the smallest such octagon round
//! the grown copper. A line walked round hulls therefore runs in them too. For the 90°
//! Corner mode ([`Directions::Orthogonal`]) every hull is the smallest rectangle instead.
//! At any angle ([`Directions::Any`]) a straight Track segment's octagon is turned to run
//! with the segment, so a line walked round it runs beside it at the segment's own angle;
//! the walk itself has no angle rule.

use std::f64::consts::{FRAC_PI_2, SQRT_2, TAU};

use reda_geom::grown::Core;
use reda_geom::{Bounds, Millideg, Nm, Point};

use crate::board::{Item, ItemShape};
use crate::types::{Path, Piece};

/// How far a hull reaches past the clearance a line needs, in nanometres.
///
/// Set with the nested-stack tests.
/// `a_nested_stack_of_walked_lines_keeps_the_clearance_at_every_depth` (eight lines, each
/// walked round a Via and every line before it) fails with no slack and passes from 2 nm.
/// The walk may lay a line up to [`crate::walk::INSIDE`] inside a hull and still count it
/// as on it, so the slack must exceed that; 10 nm is five times it and far below anything a
/// fab resolves. The router case `tests/router/walkaround_nested_stack` builds the same
/// stack through `pcb.track.route` and passes DRC at every depth; it guards the value but
/// passes at any slack from 0, since DRC flags only copper strictly inside the clearance.
pub const SLACK: Nm = Nm(10);

/// The directions a hull's edges run in, and so the directions a line walked round it
/// takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Directions {
    /// Horizontal, vertical and 45°: every hull is an octagon.
    #[default]
    Octagonal,
    /// Horizontal and vertical only: every hull is a rectangle.
    Orthogonal,
    /// Any angle: a straight Track segment's hull is the octagon turned to run with the
    /// segment (two edges along it, two across its ends, four cutting the corners at 45°
    /// to it). Every other hull is as [`Directions::Octagonal`] makes it, and so is a
    /// segment that already runs horizontal, vertical or at 45°.
    Any,
}

/// A convex polygon, counter-clockwise (x right, y up), with no repeated corner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hull {
    points: Vec<Point>,
    bounds: Bounds,
}

impl Hull {
    /// A hull from the corners of any convex polygon, either winding. The walk accepts any
    /// convex hull; only [`Hull::of`] keeps to eight directions.
    pub fn convex(mut points: Vec<Point>) -> Hull {
        points.dedup();
        if points.len() > 1 && points.first() == points.last() {
            points.pop();
        }
        if signed_area2(&points) < 0 {
            points.reverse();
        }
        let bounds = Bounds::of_points(points.iter().copied()).expect("a hull has corners");
        Hull { points, bounds }
    }

    pub fn points(&self) -> &[Point] {
        &self.points
    }

    pub fn bounds(&self) -> Bounds {
        self.bounds
    }

    /// Whether `p` lies inside, further than `depth` nanometres from every edge.
    pub fn holds(&self, p: Point, depth: f64) -> bool {
        let n = self.points.len();
        n > 2
            && (0..n).all(|i| {
                let (a, b) = (fp(self.points[i]), fp(self.points[(i + 1) % n]));
                let (ux, uy) = (b.0 - a.0, b.1 - a.1);
                let cross = ux * (p.y.0 as f64 - a.1) - uy * (p.x.0 as f64 - a.0);
                cross > depth * ux.hypot(uy)
            })
    }

    /// The octagonal hulls round `item`'s copper (or area), grown past it by `grow`: the
    /// clearance, half the walking line's width and [`SLACK`] (see [`grow`]).
    ///
    /// One hull for a Via, a straight Track segment, each Pad primitive and a convex area;
    /// one per quarter turn of an arc; one per edge of an area that is not convex or has
    /// holes. Hulls of one item overlap, and the walk goes round them as one.
    pub fn of(item: &Item, grow: Nm) -> Vec<Hull> {
        Hull::of_in(item, grow, Directions::Octagonal)
    }

    /// As [`Hull::of`], with edges in `dirs`.
    pub fn of_in(item: &Item, grow: Nm, dirs: Directions) -> Vec<Hull> {
        let g = grow.0 as f64;
        match &item.shape {
            ItemShape::Track { path, width } => track_hulls(path, width.0 as f64 / 2.0 + g, dirs),
            ItemShape::Via { at, diameter } => {
                vec![round(&[fp(*at)], diameter.0 as f64 / 2.0 + g, dirs)]
            }
            ItemShape::Pad(shape) => shape
                .prims
                .iter()
                .map(|prim| {
                    // A Pad's copper holds no arc; any other core is hulled by its chords.
                    let corners: Vec<(f64, f64)> = match &prim.core {
                        Core::Seg(a, b) => vec![fa(*a), fa(*b)],
                        Core::Poly(c) => c.iter().map(|&p| fa(p)).collect(),
                        Core::Arc(_) => prim
                            .core
                            .chords(ARC_HULL_TOLERANCE)
                            .into_iter()
                            .map(fa)
                            .collect(),
                    };
                    round(&corners, prim.radius as f64 + g, dirs)
                })
                .collect(),
            ItemShape::Zone { outline, holes } if !holes.is_empty() => std::iter::once(outline)
                .chain(holes)
                .flat_map(|ring| edge_hulls(ring, g, dirs))
                .collect(),
            ItemShape::Zone { outline, .. } | ItemShape::Keepout { outline } => {
                area_hulls(outline, g, dirs)
            }
        }
    }
}

/// How far the chords hulling an arc core may stray inside it: the hull's own slack
/// covers it.
const ARC_HULL_TOLERANCE: f64 = 1.0;

/// How far hulls reach past an obstacle for a line of `width` that needs `clearance`.
pub fn grow(clearance: Nm, width: Nm) -> Nm {
    clearance + Nm(width.0.div_euclid(2) + width.0.rem_euclid(2)) + SLACK
}

fn fp(p: Point) -> (f64, f64) {
    (p.x.0 as f64, p.y.0 as f64)
}

fn fa(p: [i64; 2]) -> (f64, f64) {
    (p[0] as f64, p[1] as f64)
}

/// Twice the signed area: positive counter-clockwise.
fn signed_area2(points: &[Point]) -> i128 {
    let n = points.len();
    (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            i128::from(a.x.0) * i128::from(b.y.0) - i128::from(b.x.0) * i128::from(a.y.0)
        })
        .sum()
}

/// The eight directions an octagon's edges face: the axes and the diagonals, as
/// unnormalised vectors.
const DIRS: [(f64, f64); 8] = [
    (1.0, 0.0),
    (1.0, 1.0),
    (0.0, 1.0),
    (-1.0, 1.0),
    (-1.0, 0.0),
    (-1.0, -1.0),
    (0.0, -1.0),
    (1.0, -1.0),
];

/// The smallest polygon with edges in `dirs` round a convex core (given by `support`, the
/// furthest the core reaches along a direction) grown by `r`.
fn polygon(support: impl Fn((f64, f64)) -> f64, r: f64, dirs: Directions) -> Hull {
    match dirs {
        Directions::Octagonal | Directions::Any => octagon(support, r),
        Directions::Orthogonal => rectangle(support, r),
    }
}

/// The smallest rectangle with horizontal and vertical edges round a convex core grown by
/// `r`, each edge pushed out to the next whole nanometre.
fn rectangle(support: impl Fn((f64, f64)) -> f64, r: f64) -> Hull {
    let reach = |d: (f64, f64)| (support(d) + r).ceil() as i64;
    let (x1, y1) = (reach((1.0, 0.0)), reach((0.0, 1.0)));
    let (x0, y0) = (-reach((-1.0, 0.0)), -reach((0.0, -1.0)));
    let pt = |x: i64, y: i64| Point::new(Nm(x), Nm(y));
    Hull::convex(vec![pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1)])
}

/// The smallest octagon with edges in the eight directions round a convex core (given by
/// `support`, the furthest the core reaches along each of [`DIRS`]) grown by `r`. Each
/// edge is pushed out to the next whole nanometre, so the octagon always encloses the
/// grown core and stays exactly symmetric under mirrors and quarter turns.
fn octagon(support: impl Fn((f64, f64)) -> f64, r: f64) -> Hull {
    let reach: Vec<i64> = DIRS
        .iter()
        .map(|&d| {
            let len = if d.0 != 0.0 && d.1 != 0.0 {
                SQRT_2
            } else {
                1.0
            };
            (support(d) + r * len).ceil() as i64
        })
        .collect();
    // x ≤ x1, x + y ≤ s1, y ≤ y1, y − x ≤ e1, x ≥ −x0, x + y ≥ −s0, y ≥ −y0, x − y ≤ d1.
    let [x1, s1, y1, e1, x0, s0, y0, d1] = reach[..] else {
        unreachable!("eight directions")
    };
    let (x0, s0, y0) = (-x0, -s0, -y0);
    let pt = |x: i64, y: i64| Point::new(Nm(x), Nm(y));
    Hull::convex(vec![
        pt(x1, x1 - d1),
        pt(x1, s1 - x1),
        pt(s1 - y1, y1),
        pt(y1 - e1, y1),
        pt(x0, x0 + e1),
        pt(x0, s0 - x0),
        pt(s0 - y0, y0),
        pt(y0 + d1, y0),
    ])
}

/// The hull with edges in `dirs` round the convex hull of `corners`, grown by `r`.
fn round(corners: &[(f64, f64)], r: f64, dirs: Directions) -> Hull {
    polygon(
        |(dx, dy)| {
            corners
                .iter()
                .map(|&(x, y)| dx * x + dy * y)
                .fold(f64::NEG_INFINITY, f64::max)
        },
        r,
        dirs,
    )
}

/// A Track's hulls: one per straight piece, one per quarter turn of each arc.
fn track_hulls(path: &Path, r: f64, dirs: Directions) -> Vec<Hull> {
    let mut hulls = Vec::new();
    let mut from = path.start;
    if path.pieces.is_empty() {
        hulls.push(round(&[fp(from)], r, dirs));
    }
    for piece in &path.pieces {
        match *piece {
            Piece::Line { to } if dirs == Directions::Any && !eight_ways(from, to) => {
                hulls.push(along_segment(from, to, r));
            }
            Piece::Line { to } => hulls.push(round(&[fp(from), fp(to)], r, dirs)),
            Piece::Arc { to, sweep } => hulls.extend(arc_hulls(from, to, sweep, r, dirs)),
        }
        from = piece.to();
    }
    hulls
}

/// Whether the segment from `a` to `b` runs horizontal, vertical or at 45° exactly.
fn eight_ways(a: Point, b: Point) -> bool {
    let (dx, dy) = ((b.x.0 - a.x.0).abs(), (b.y.0 - a.y.0).abs());
    dx == 0 || dy == 0 || dx == dy
}

/// The octagon round the segment from `a` to `b` grown by `r`, turned to run with it: in
/// the segment's own frame (along it from `a`, and across it to the left) its corners are
/// those of [`octagon`] round a horizontal segment. Each corner is rounded to the
/// nanometre, which can move an edge in by up to √½ nm, so the octagon is grown by 1 nm
/// more and still encloses the grown copper. The arithmetic is laid out so that a mirror
/// or a quarter turn of the segment gives exactly the mirrored or turned corners.
fn along_segment(a: Point, b: Point, r: f64) -> Hull {
    let (a, b) = (fp(a), fp(b));
    let len = (b.0 - a.0).hypot(b.1 - a.1);
    let u = ((b.0 - a.0) / len, (b.1 - a.1) / len);
    let n = (-u.1, u.0);
    let r = r + 1.0;
    let c = r * (SQRT_2 - 1.0);
    let local = [
        (len + r, -c),
        (len + r, c),
        (len + c, r),
        (-c, r),
        (-r, c),
        (-r, -c),
        (-c, -r),
        (len + c, -r),
    ];
    let world = |(x, y): (f64, f64)| {
        Point::new(
            Nm((a.0 + x * u.0 + y * n.0).round() as i64),
            Nm((a.1 + x * u.1 + y * n.1).round() as i64),
        )
    };
    Hull::convex(local.into_iter().map(world).collect())
}

/// The arc from `from` to `to` sweeping `sweep`, cut into pieces of at most a quarter turn,
/// each enclosed by its own octagon grown by `r`. The octagon of a quarter turn is cut off
/// by the chord, so it does not cover the inside of the curve.
fn arc_hulls(from: Point, to: Point, sweep: Millideg, r: f64, dirs: Directions) -> Vec<Hull> {
    let theta = (sweep.0 as f64 / 1000.0).to_radians();
    let (f, t) = (fp(from), fp(to));
    let chord = (t.0 - f.0).hypot(t.1 - f.1);
    if theta == 0.0 || chord == 0.0 {
        return vec![round(&[f, t], r, dirs)];
    }
    // The centre lies off the chord's midpoint by half the chord times cot(θ / 2).
    let k = 1.0 / (theta / 2.0).tan();
    let c = (
        (f.0 + t.0) / 2.0 - k * (t.1 - f.1) / 2.0,
        (f.1 + t.1) / 2.0 + k * (t.0 - f.0) / 2.0,
    );
    let radius = (f.0 - c.0).hypot(f.1 - c.1);
    let start = (f.1 - c.1).atan2(f.0 - c.0);
    let n = (theta.abs() / FRAC_PI_2).ceil().max(1.0) as usize;
    (0..n)
        .map(|i| {
            let a = start + theta * i as f64 / n as f64;
            let b = start + theta * (i + 1) as f64 / n as f64;
            let (lo, span) = if b >= a { (a, b - a) } else { (b, a - b) };
            let end = |ang: f64| (c.0 + radius * ang.cos(), c.1 + radius * ang.sin());
            let (pa, pb) = (end(lo), end(lo + span));
            polygon(
                |(dx, dy)| {
                    let along = dy.atan2(dx);
                    let swept = (along - lo).rem_euclid(TAU) <= span;
                    if swept {
                        dx * c.0 + dy * c.1 + radius * dx.hypot(dy)
                    } else {
                        (dx * pa.0 + dy * pa.1).max(dx * pb.0 + dy * pb.1)
                    }
                },
                r,
                dirs,
            )
        })
        .collect()
}

/// An area's hulls: one when the outline is convex, else one per edge, which overlap at
/// the corners into a ring the walk goes round.
fn area_hulls(outline: &[Point], r: f64, dirs: Directions) -> Vec<Hull> {
    if is_convex(outline) {
        let corners: Vec<(f64, f64)> = outline.iter().map(|&p| fp(p)).collect();
        return vec![round(&corners, r, dirs)];
    }
    edge_hulls(outline, r, dirs)
}

/// A hull round each edge of the closed `ring`. They overlap at the corners into a ring a
/// line can walk along on either side, so copper inside a Zone's hole stays reachable.
fn edge_hulls(ring: &[Point], r: f64, dirs: Directions) -> Vec<Hull> {
    let corners: Vec<(f64, f64)> = ring.iter().map(|&p| fp(p)).collect();
    let n = corners.len();
    (0..n)
        .map(|i| round(&[corners[i], corners[(i + 1) % n]], r, dirs))
        .collect()
}

/// Whether every corner of the closed outline turns the same way.
fn is_convex(outline: &[Point]) -> bool {
    let n = outline.len();
    let mut sign = 0;
    for i in 0..n {
        let (a, b, c) = (outline[i], outline[(i + 1) % n], outline[(i + 2) % n]);
        let cross = i128::from(b.x.0 - a.x.0) * i128::from(c.y.0 - b.y.0)
            - i128::from(b.y.0 - a.y.0) * i128::from(c.x.0 - b.x.0);
        let s = cross.signum();
        if s != 0 {
            if sign != 0 && s != sign {
                return false;
            }
            sign = s;
        }
    }
    true
}
