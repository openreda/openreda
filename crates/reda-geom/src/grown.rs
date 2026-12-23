//! Grown shapes, the copper of Pads, Tracks and Vias, and the distance between them.
//!
//! Every piece of copper is a union of primitives, each a core (a segment, possibly of zero
//! length, or a convex polygon) grown by a radius: a Track is a segment grown by half its
//! width, a round Pad a point grown by its radius, a rectangular Pad a polygon grown by
//! nothing, a rounded one a smaller polygon grown by its corner radius, and one with mixed corners
//! the polygon through its corners with a disc in each rounded one. An Arc Track is its true
//! arc grown by half its width ([`ArcCore`]), never chords. The distance
//! between two primitives is the distance between their cores less both radii, so it is
//! negative where they overlap and 0 where they touch.
//!
//! Orientation and intersection tests are exact in `i128`; distances are `f64`.

mod arc;
mod closest;

pub use arc::ArcCore;

use crate::{CornerRect, Millideg, Nm, Point};

pub type P = [i64; 2];

/// The core of a primitive.
#[derive(Clone, Debug, PartialEq)]
pub enum Core {
    /// A segment; a point when both ends are the same.
    Seg(P, P),
    /// A convex polygon of at least three corners, either winding.
    Poly(Vec<P>),
    /// A circular arc, measured exactly.
    Arc(ArcCore),
}

/// A core grown by `radius`.
#[derive(Clone, Debug, PartialEq)]
pub struct Prim {
    pub core: Core,
    pub radius: i64,
}

/// A piece of copper on one Layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub prims: Vec<Prim>,
}

impl Shape {
    pub fn disc(at: Point, diameter: Nm) -> Shape {
        let p = [at.x.0, at.y.0];
        Shape {
            prims: vec![Prim {
                core: Core::Seg(p, p),
                radius: diameter.0 / 2,
            }],
        }
    }

    /// The shape moved by `by`.
    pub fn shifted(&self, by: Point) -> Shape {
        let moved = |p: P| [p[0] + by.x.0, p[1] + by.y.0];
        let prims = (self.prims.iter())
            .map(|prim| Prim {
                core: match &prim.core {
                    Core::Seg(a, b) => Core::Seg(moved(*a), moved(*b)),
                    Core::Poly(points) => Core::Poly(points.iter().map(|&p| moved(p)).collect()),
                    Core::Arc(arc) => Core::Arc(arc.placed(moved)),
                },
                radius: prim.radius,
            })
            .collect();
        Shape { prims }
    }

    /// A chain of segments through `points`, each grown by `radius`: a Track's copper.
    pub fn chain(points: &[Point], radius: i64) -> Shape {
        let prims = points
            .windows(2)
            .map(|w| Prim {
                core: Core::Seg([w[0].x.0, w[0].y.0], [w[1].x.0, w[1].y.0]),
                radius,
            })
            .collect();
        Shape { prims }
    }

    /// The arc from `from` to `to` sweeping `sweep`, grown by `radius`: an Arc Track's
    /// copper. An arc with no sweep or coinciding ends is the segment between its ends.
    pub fn arc(from: Point, to: Point, sweep: Millideg, radius: i64) -> Shape {
        let (a, b) = ([from.x.0, from.y.0], [to.x.0, to.y.0]);
        let core = ArcCore::through(a, b, sweep).map_or(Core::Seg(a, b), Core::Arc);
        Shape {
            prims: vec![Prim { core, radius }],
        }
    }

    /// A Pad's copper outline (in the Pad's frame) with each core point moved by `place`,
    /// which must be a rigid motion (turns, flips and shifts). Uniform corners make one
    /// rectangle grown by their radius; otherwise the outline is the polygon through its
    /// corners with a disc in each rounded one.
    pub fn outline(outline: &CornerRect, place: impl Fn(P) -> P) -> Shape {
        let (cx, cy) = (outline.center.x.0, outline.center.y.0);
        let moved = |core: Core| match core {
            Core::Seg(a, b) => {
                Core::Seg(place([a[0] + cx, a[1] + cy]), place([b[0] + cx, b[1] + cy]))
            }
            Core::Poly(points) => Core::Poly(
                points
                    .into_iter()
                    .map(|p| place([p[0] + cx, p[1] + cy]))
                    .collect(),
            ),
            Core::Arc(arc) => Core::Arc(arc.placed(|p| place([p[0] + cx, p[1] + cy]))),
        };
        let (hw, hh) = (outline.width.0 / 2, outline.height.0 / 2);
        if let Some(r) = outline.uniform_radius() {
            let r = r.0.clamp(0, hw.min(hh));
            return Shape {
                prims: vec![Prim {
                    core: moved(rect_core(hw - r, hh - r)),
                    radius: r,
                }],
            };
        }
        let corners: Vec<P> = outline
            .contour()
            .iter()
            .map(|v| place([v.x.0, v.y.0]))
            .collect();
        let mut prims = vec![Prim {
            core: Core::Poly(corners),
            radius: 0,
        }];
        prims.extend(outline.round_corners().into_iter().map(|(c, r)| {
            let c = place([c.x.0, c.y.0]);
            Prim {
                core: Core::Seg(c, c),
                radius: r.0,
            }
        }));
        Shape { prims }
    }

    /// The lower and upper corners of a box around the copper.
    pub fn bounds(&self) -> (P, P) {
        let mut lo = [i64::MAX, i64::MAX];
        let mut hi = [i64::MIN, i64::MIN];
        for prim in &self.prims {
            let (plo, phi) = prim.grown_box();
            lo = [lo[0].min(plo[0]), lo[1].min(plo[1])];
            hi = [hi[0].max(phi[0]), hi[1].max(phi[1])];
        }
        (lo, hi)
    }

    /// The gap between the two shapes' copper: negative where they overlap.
    pub fn distance(&self, other: &Shape) -> f64 {
        self.distance_and_work(other).0
    }

    /// [`distance`](Self::distance), with the work it took: how many pairs of primitives
    /// it measured and how many box tests it made, for a caller that pays for its work.
    pub fn distance_and_work(&self, other: &Shape) -> (f64, Work) {
        let mut work = Work::default();
        let d = self.closest(other, f64::NEG_INFINITY, &mut work, None);
        (d.expect("no limit"), work)
    }

    /// [`distance_and_work`](Self::distance_and_work), giving up (`None`) once the work
    /// passes `limit`, after the primitive of the larger shape it is at.
    pub fn distance_within(&self, other: &Shape, limit: Limit) -> Option<(f64, Work)> {
        let mut work = Work::default();
        let d = self.closest(other, f64::NEG_INFINITY, &mut work, Some(limit))?;
        Some((d, work))
    }

    /// Whether the copper touches or overlaps `other`'s.
    pub fn touches(&self, other: &Shape) -> bool {
        self.closest(other, TOUCH, &mut Work::default(), None)
            .expect("no limit")
            <= TOUCH
    }

    /// The least of the primitives' distances, as [`distance`](Self::distance) gives it,
    /// or the first one found at or below `enough`. A pair of primitives whose boxes are
    /// already further apart than the best so far is never measured: the box gap is a
    /// lower bound of their distance. So a Zone fill of thousands of triangles costs one
    /// box test per triangle against a Pad, not a distance each.
    ///
    /// The answer is exactly what measuring every pair gives, to the last bit: a pair is
    /// skipped only when its box gap beats the best by [`PRUNE_SLACK`], far more than any
    /// rounding in either, and each pair is measured as `self`'s primitive against
    /// `other`'s, whichever shape is walked first.
    fn closest(
        &self,
        other: &Shape,
        enough: f64,
        work: &mut Work,
        limit: Option<Limit>,
    ) -> Option<f64> {
        let self_is_big = self.prims.len() >= other.prims.len();
        let (big, small) = if self_is_big {
            (self, other)
        } else {
            (other, self)
        };
        let boxes: Vec<(P, P)> = small.prims.iter().map(Prim::grown_box).collect();
        let Some(all) = boxes.iter().copied().reduce(union) else {
            return Some(f64::INFINITY);
        };
        let far = |gap: f64, best: f64| gap > 0.0 && gap - PRUNE_SLACK >= best;
        let mut best = f64::INFINITY;
        for a in &big.prims {
            let a_box = a.grown_box();
            work.boxes += 1;
            if far(box_gap(a_box, all), best) {
                continue;
            }
            for (b, b_box) in small.prims.iter().zip(&boxes) {
                work.boxes += 1;
                if far(box_gap(a_box, *b_box), best) {
                    continue;
                }
                let (mine, theirs) = if self_is_big { (a, b) } else { (b, a) };
                work.measured += 1;
                let d = core_distance(&mine.core, &theirs.core)
                    - mine.radius as f64
                    - theirs.radius as f64;
                best = best.min(d);
                if best <= enough {
                    return Some(best);
                }
            }
            if limit.is_some_and(|l| l.passed(*work)) {
                return None;
            }
        }
        Some(best)
    }

    /// Whether `point` lies on this copper (its edge included).
    pub fn contains(&self, point: Point) -> bool {
        self.touches(&Shape::disc(point, Nm::ZERO))
    }
}

impl Prim {
    /// The box around the grown primitive.
    fn grown_box(&self) -> (P, P) {
        let r = self.radius;
        let mut lo = [i64::MAX, i64::MAX];
        let mut hi = [i64::MIN, i64::MIN];
        let mut add = |p: &P| {
            lo = [lo[0].min(p[0] - r), lo[1].min(p[1] - r)];
            hi = [hi[0].max(p[0] + r), hi[1].max(p[1] + r)];
        };
        match &self.core {
            Core::Seg(a, b) => {
                add(a);
                add(b);
            }
            Core::Poly(points) => points.iter().for_each(add),
            Core::Arc(arc) => {
                // Rounded outwards, so the box never cuts the arc and pruning stays exact.
                let (l, h) = arc.bounds();
                add(&[l[0].floor() as i64 - 1, l[1].floor() as i64 - 1]);
                add(&[h[0].ceil() as i64 + 1, h[1].ceil() as i64 + 1]);
            }
        }
        (lo, hi)
    }
}

/// How much work a distance may take: `most` box tests, where one pair measured counts
/// as `measure` of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limit {
    pub measure: u64,
    pub most: u64,
}

impl Limit {
    fn passed(self, work: Work) -> bool {
        work.measured
            .saturating_mul(self.measure)
            .saturating_add(work.boxes)
            > self.most
    }
}

/// The work one distance between two shapes took.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// Pairs of primitives measured exactly.
    pub measured: u64,
    /// Box tests made, each of which may rule a pair or a primitive out unmeasured.
    pub boxes: u64,
}

fn union(a: (P, P), b: (P, P)) -> (P, P) {
    (
        [a.0[0].min(b.0[0]), a.0[1].min(b.0[1])],
        [a.1[0].max(b.1[0]), a.1[1].max(b.1[1])],
    )
}

/// How far apart two boxes are; 0 when they touch or overlap.
fn box_gap(a: (P, P), b: (P, P)) -> f64 {
    let axis = |i: usize| (b.0[i] - a.1[i]).max(a.0[i] - b.1[i]).max(0) as f64;
    axis(0).hypot(axis(1))
}

/// How much further apart than the best so far two primitives' boxes must be before
/// [`Shape::distance`] skips measuring them: a whole nanometre, where the rounding of a
/// distance on a board-sized plane is under a millionth of one.
const PRUNE_SLACK: f64 = 1.0;

/// Copper closer than half a nanometre touches: coordinates are whole nanometres.
pub const TOUCH: f64 = 0.5;

impl Core {
    /// The core's corners: a segment's two ends, a polygon's corners or an arc's ends
    /// (rounded to the nanometre).
    pub fn points(&self) -> Vec<P> {
        match self {
            Core::Seg(a, b) => vec![*a, *b],
            Core::Poly(points) => points.clone(),
            Core::Arc(arc) => vec![round(arc.from), round(arc.to)],
        }
    }

    /// The core as corners joined by straight lines, an arc as chords within `tolerance`
    /// of it (rounded to the nanometre): for drawing it and for polygon work that holds
    /// no arcs.
    pub fn chords(&self, tolerance: f64) -> Vec<P> {
        match self {
            Core::Arc(arc) => arc.points(tolerance).into_iter().map(round).collect(),
            core => core.points(),
        }
    }
}

/// The core of a rectangle with half-sizes `hw` × `hh` about the origin, as a segment or
/// a point when it has no area.
fn rect_core(hw: i64, hh: i64) -> Core {
    match (hw, hh) {
        (0, _) => Core::Seg([0, -hh], [0, hh]),
        (_, 0) => Core::Seg([-hw, 0], [hw, 0]),
        _ => Core::Poly(vec![[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]]),
    }
}

/// How far a chord of a flattened arc may stray from the arc: 0.001 mm.
pub const ARC_TOLERANCE: Nm = Nm(1_000);

/// The corners of a chain of chords along the arc from `from` to `to` sweeping `sweep`,
/// none further than [`ARC_TOLERANCE`] from the arc.
pub fn arc_points(from: Point, to: Point, sweep: Millideg) -> Vec<Point> {
    let theta = (sweep.0 as f64 / 1000.0).to_radians();
    let (fx, fy) = (from.x.0 as f64, from.y.0 as f64);
    let (tx, ty) = (to.x.0 as f64, to.y.0 as f64);
    let (cx, cy) = (tx - fx, ty - fy);
    let chord = cx.hypot(cy);
    if theta == 0.0 || chord == 0.0 {
        return vec![from, to];
    }
    let half = chord / 2.0;
    let offset = half / (theta / 2.0).tan();
    let (mx, my) = ((fx + tx) / 2.0, (fy + ty) / 2.0);
    let (ox, oy) = (mx - cy / chord * offset, my + cx / chord * offset);
    let radius = (fx - ox).hypot(fy - oy);
    let tolerance = ARC_TOLERANCE.0 as f64;
    let step = if radius > tolerance {
        2.0 * (1.0 - tolerance / radius).acos()
    } else {
        theta.abs()
    };
    let n = ((theta.abs() / step).ceil() as usize).clamp(1, 1 << 16);
    let start = (fy - oy).atan2(fx - ox);
    let mut points = vec![from];
    for i in 1..n {
        let a = start + theta * i as f64 / n as f64;
        points.push(Point::new(
            Nm((ox + radius * a.cos()).round() as i64),
            Nm((oy + radius * a.sin()).round() as i64),
        ));
    }
    points.push(to);
    points
}

fn round(p: [f64; 2]) -> P {
    [p[0].round() as i64, p[1].round() as i64]
}

fn fp(p: P) -> [f64; 2] {
    [p[0] as f64, p[1] as f64]
}

fn orient(a: P, b: P, c: P) -> i128 {
    let (ax, ay) = (a[0] as i128, a[1] as i128);
    (b[0] as i128 - ax) * (c[1] as i128 - ay) - (b[1] as i128 - ay) * (c[0] as i128 - ax)
}

fn within(a: P, b: P, p: P) -> bool {
    p[0] >= a[0].min(b[0])
        && p[0] <= a[0].max(b[0])
        && p[1] >= a[1].min(b[1])
        && p[1] <= a[1].max(b[1])
}

fn segments_cross(a: P, b: P, c: P, d: P) -> bool {
    let (o1, o2) = (orient(a, b, c).signum(), orient(a, b, d).signum());
    let (o3, o4) = (orient(c, d, a).signum(), orient(c, d, b).signum());
    if o1 * o2 < 0 && o3 * o4 < 0 {
        return true;
    }
    (o1 == 0 && within(a, b, c))
        || (o2 == 0 && within(a, b, d))
        || (o3 == 0 && within(c, d, a))
        || (o4 == 0 && within(c, d, b))
}

fn point_segment(p: P, a: P, b: P) -> f64 {
    let (px, py) = (p[0] as f64, p[1] as f64);
    let (ax, ay) = (a[0] as f64, a[1] as f64);
    let (dx, dy) = (b[0] as f64 - ax, b[1] as f64 - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0)
    };
    (px - ax - t * dx).hypot(py - ay - t * dy)
}

fn segment_segment(a: P, b: P, c: P, d: P) -> f64 {
    if segments_cross(a, b, c, d) {
        return 0.0;
    }
    point_segment(a, c, d)
        .min(point_segment(b, c, d))
        .min(point_segment(c, a, b))
        .min(point_segment(d, a, b))
}

fn poly_contains(poly: &[P], p: P) -> bool {
    let n = poly.len();
    let (mut pos, mut neg) = (false, false);
    for i in 0..n {
        let o = orient(poly[i], poly[(i + 1) % n], p);
        pos |= o > 0;
        neg |= o < 0;
    }
    !(pos && neg)
}

fn edges(poly: &[P]) -> impl Iterator<Item = (P, P)> + '_ {
    (0..poly.len()).map(move |i| (poly[i], poly[(i + 1) % poly.len()]))
}

fn poly_segment(poly: &[P], a: P, b: P) -> f64 {
    if poly_contains(poly, a) || poly_contains(poly, b) {
        return 0.0;
    }
    edges(poly)
        .map(|(c, d)| segment_segment(a, b, c, d))
        .fold(f64::INFINITY, f64::min)
}

fn core_distance(a: &Core, b: &Core) -> f64 {
    match (a, b) {
        (Core::Seg(a0, a1), Core::Seg(b0, b1)) => segment_segment(*a0, *a1, *b0, *b1),
        (Core::Poly(poly), Core::Seg(s0, s1)) | (Core::Seg(s0, s1), Core::Poly(poly)) => {
            poly_segment(poly, *s0, *s1)
        }
        (Core::Poly(pa), Core::Poly(pb)) => {
            if pa.iter().any(|p| poly_contains(pb, *p)) || pb.iter().any(|p| poly_contains(pa, *p))
            {
                return 0.0;
            }
            edges(pa)
                .map(|(a0, a1)| poly_segment(pb, a0, a1))
                .fold(f64::INFINITY, f64::min)
        }
        (Core::Arc(arc), Core::Seg(s0, s1)) | (Core::Seg(s0, s1), Core::Arc(arc)) => {
            arc::segment_arc(fp(*s0), fp(*s1), arc)
        }
        (Core::Arc(arc), Core::Poly(poly)) | (Core::Poly(poly), Core::Arc(arc)) => {
            poly_arc(poly, arc)
        }
        (Core::Arc(a), Core::Arc(b)) => arc::arc_arc(a, b),
    }
}

fn poly_arc(poly: &[P], arc: &ArcCore) -> f64 {
    if poly_contains(poly, round(arc.from)) || poly_contains(poly, round(arc.to)) {
        return 0.0;
    }
    edges(poly)
        .map(|(c, d)| arc::segment_arc(fp(c), fp(d), arc))
        .fold(f64::INFINITY, f64::min)
}
