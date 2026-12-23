//! The 2D Scene's primitives as flat polygons and triangles, in nm.

use std::f64::consts::{PI, TAU};

use i_triangle::i_overlay::core::fill_rule::FillRule;
use i_triangle::i_overlay::core::overlay::{Overlay, ShapeType};
use i_triangle::i_overlay::core::overlay_rule::OverlayRule;
use i_triangle::i_overlay::i_float::int::point::IntPoint;
use i_triangle::int::unchecked::IntUncheckedTriangulatable;
use reda_model::geom::{Millideg, Nm, Point, Vertex};
use reda_render::{Item, Primitive};

/// A point in nm.
pub(crate) type P = [i64; 2];
/// A closed contour, the last point not repeating the first.
pub(crate) type Contour = Vec<IntPoint<i64>>;
/// Shapes, each an outer contour (counter-clockwise) and its holes (clockwise), as
/// `i_overlay` returns them.
pub(crate) type Area = Vec<Vec<Contour>>;

/// How far a drawn circle's chords may stray inside it: 5 µm.
const ROUND_TOLERANCE: f64 = 5_000.0;
/// Arcs of the Board Outline are drawn as chords of at most this angle.
const ARC_STEP: f64 = 5.0;

/// One primitive's area.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Piece {
    /// A convex polygon, counter-clockwise.
    Convex(Vec<P>),
    /// The ring between two concentric circles of as many points, both
    /// counter-clockwise.
    Annulus { outer: Vec<P>, inner: Vec<P> },
    /// Triangles, either winding.
    Triangles(Vec<[P; 3]>),
}

impl Piece {
    /// The piece as flat triangles, counter-clockwise.
    pub(crate) fn triangles(&self, out: &mut Vec<[P; 3]>) {
        match self {
            Piece::Convex(points) => {
                for i in 1..points.len().saturating_sub(1) {
                    out.push(ccw([points[0], points[i], points[i + 1]]));
                }
            }
            Piece::Annulus { outer, inner } => {
                let n = outer.len();
                for i in 0..n {
                    let j = (i + 1) % n;
                    out.push(ccw([outer[i], outer[j], inner[j]]));
                    out.push(ccw([outer[i], inner[j], inner[i]]));
                }
            }
            Piece::Triangles(triangles) => out.extend(triangles.iter().map(|t| ccw(*t))),
        }
    }

    /// The piece as shapes for polygon booleans.
    pub(crate) fn shapes(&self, out: &mut Area) {
        let contour = |points: &[P]| points.iter().map(|p| IntPoint::new(p[0], p[1])).collect();
        match self {
            Piece::Convex(points) => out.push(vec![contour(points)]),
            Piece::Annulus { outer, inner } => {
                let mut hole: Contour = contour(inner);
                hole.reverse();
                out.push(vec![contour(outer), hole]);
            }
            Piece::Triangles(triangles) => {
                out.extend(triangles.iter().map(|t| vec![contour(&ccw(*t))]))
            }
        }
    }
}

/// A triangle turned counter-clockwise, if it was not.
fn ccw(t: [P; 3]) -> [P; 3] {
    let [a, b, c] = t;
    let cross = (b[0] - a[0]) as i128 * (c[1] - a[1]) as i128
        - (b[1] - a[1]) as i128 * (c[0] - a[0]) as i128;
    if cross < 0 { [a, c, b] } else { t }
}

/// The area a 2D Scene item covers. Hairlines and view-only labels cover none.
pub(crate) fn pieces(item: &Item, out: &mut Vec<Piece>) {
    match &item.primitive {
        Primitive::Capsule { a, b, width } => out.push(capsule(*a, *b, *width)),
        Primitive::Rect {
            center,
            size,
            rotation,
            corner_radius,
            stroke,
        } => match stroke {
            None => out.push(rect(*center, *size, *rotation, *corner_radius)),
            Some(width) => {
                let corners = rect(*center, *size, *rotation, Nm(0));
                if let Piece::Convex(c) = corners {
                    for i in 0..c.len() {
                        let (a, b) = (c[i], c[(i + 1) % c.len()]);
                        out.push(capsule(point(a), point(b), *width));
                    }
                }
            }
        },
        Primitive::Ring {
            center,
            outer,
            inner,
        } => out.push(ring(*center, *outer, *inner)),
        Primitive::Hairline { .. } => {}
        Primitive::Triangles(mesh) => out.push(mesh_piece(mesh)),
        Primitive::Glyphs(run) => {
            if run.view_label {
                return;
            }
            for s in &run.strokes {
                out.push(capsule(s.a, s.b, run.stroke_width));
            }
            if !run.fill.indices.is_empty() {
                out.push(mesh_piece(&run.fill));
            }
        }
    }
}

fn mesh_piece(mesh: &reda_render::Mesh) -> Piece {
    let p = |i: u32| {
        let q = mesh.points[i as usize];
        [q.x.0, q.y.0]
    };
    Piece::Triangles(
        mesh.indices
            .chunks_exact(3)
            .map(|t| [p(t[0]), p(t[1]), p(t[2])])
            .collect(),
    )
}

fn point(p: P) -> Point {
    Point::new(Nm(p[0]), Nm(p[1]))
}

/// How many chords a full circle of radius `r` nm is drawn with: a multiple of four, at
/// least 8 and at most 64.
fn segments(r: f64) -> usize {
    if r <= ROUND_TOLERANCE {
        return 8;
    }
    let step = 2.0 * (1.0 - ROUND_TOLERANCE / r).acos();
    let n = (TAU / step).ceil() as usize;
    (n.div_ceil(4) * 4).clamp(8, 64)
}

fn at(c: [f64; 2], r: f64, angle: f64) -> P {
    [
        (c[0] + r * angle.cos()).round() as i64,
        (c[1] + r * angle.sin()).round() as i64,
    ]
}

/// A round-capped stroke from `a` to `b`, `width` wide; a dot when `a == b`.
fn capsule(a: Point, b: Point, width: Nm) -> Piece {
    let r = width.0 as f64 / 2.0;
    let (ax, ay) = (a.x.0 as f64, a.y.0 as f64);
    let (bx, by) = (b.x.0 as f64, b.y.0 as f64);
    if a == b {
        return disc([ax, ay], r);
    }
    let dir = (by - ay).atan2(bx - ax);
    let half = segments(r) / 2;
    let mut points = Vec::with_capacity(2 * half + 2);
    // The cap round `b` from the right side to the left, then round `a` back.
    for (c, start) in [([bx, by], dir - PI / 2.0), ([ax, ay], dir + PI / 2.0)] {
        for i in 0..=half {
            points.push(at(c, r, start + PI * i as f64 / half as f64));
        }
    }
    Piece::Convex(points)
}

fn disc(c: [f64; 2], r: f64) -> Piece {
    Piece::Convex(circle(c, r, segments(r)))
}

fn circle(c: [f64; 2], r: f64, n: usize) -> Vec<P> {
    (0..n)
        .map(|i| at(c, r, TAU * i as f64 / n as f64))
        .collect()
}

fn ring(center: Point, outer: Nm, inner: Nm) -> Piece {
    let c = [center.x.0 as f64, center.y.0 as f64];
    let (ro, ri) = (outer.0 as f64, inner.0 as f64);
    if inner.0 <= 0 {
        return disc(c, ro);
    }
    let n = segments(ro);
    Piece::Annulus {
        outer: circle(c, ro, n),
        inner: circle(c, ri, n),
    }
}

/// A filled rectangle `size` about `center`, turned `rotation`, its corners rounded by
/// `radius`.
fn rect(center: Point, size: (Nm, Nm), rotation: Millideg, radius: Nm) -> Piece {
    let (hw, hh) = (size.0.0 as f64 / 2.0, size.1.0 as f64 / 2.0);
    let r = (radius.0 as f64).clamp(0.0, hw.min(hh));
    let mut local: Vec<[f64; 2]> = Vec::new();
    let corners = [
        ([hw - r, hh - r], 0.0),
        ([-hw + r, hh - r], PI / 2.0),
        ([-hw + r, -hh + r], PI),
        ([hw - r, -hh + r], 1.5 * PI),
    ];
    for (c, start) in corners {
        if r <= 0.0 {
            local.push(c);
            continue;
        }
        let quarter = (segments(r) / 4).max(1);
        for i in 0..=quarter {
            let a = start + PI / 2.0 * i as f64 / quarter as f64;
            local.push([c[0] + r * a.cos(), c[1] + r * a.sin()]);
        }
    }
    let angle = (rotation.0 as f64 / 1000.0).to_radians();
    let (sin, cos) = angle.sin_cos();
    let (cx, cy) = (center.x.0 as f64, center.y.0 as f64);
    let mut points: Vec<P> = local
        .iter()
        .map(|p| {
            [
                (cx + p[0] * cos - p[1] * sin).round() as i64,
                (cy + p[0] * sin + p[1] * cos).round() as i64,
            ]
        })
        .collect();
    points.dedup();
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    Piece::Convex(points)
}

/// A point in nm as the overlay takes it.
pub(crate) fn int_point(p: P) -> IntPoint<i64> {
    IntPoint::new(p[0], p[1])
}

/// A circle of radius `r` nm round `c` as a closed contour of chords, counter-clockwise.
pub(crate) fn circle_contour(c: [f64; 2], r: f64) -> Contour {
    circle(c, r, segments(r))
        .into_iter()
        .map(int_point)
        .collect()
}

/// A closed contour of straight and arc edges, the arcs as chords.
pub(crate) fn contour(vertices: &[Vertex]) -> Contour {
    let n = vertices.len();
    let mut out = Vec::new();
    for (i, v) in vertices.iter().enumerate() {
        out.push(IntPoint::new(v.x.0, v.y.0));
        arc_chords(v, &vertices[(i + 1) % n], &mut out);
    }
    out
}

/// The area within `width / 2` of the open line through `vertices`, the arcs as chords
/// and the ends round (a line Keepout's area).
pub(crate) fn line_area(vertices: &[Vertex], width: Nm) -> Area {
    let mut points: Contour = Vec::new();
    for pair in vertices.windows(2) {
        points.push(IntPoint::new(pair[0].x.0, pair[0].y.0));
        arc_chords(&pair[0], &pair[1], &mut points);
    }
    points.extend(vertices.last().map(|v| IntPoint::new(v.x.0, v.y.0)));
    let point = |p: &IntPoint<i64>| Point::new(Nm(p.x), Nm(p.y));
    let mut pieces = Vec::new();
    match points.as_slice() {
        [only] => pieces.push(capsule(point(only), point(only), width)),
        points => {
            for pair in points.windows(2) {
                pieces.push(capsule(point(&pair[0]), point(&pair[1]), width));
            }
        }
    }
    let mut area = Area::new();
    pieces.iter().for_each(|p| p.shapes(&mut area));
    difference(&area, &Area::new())
}

/// The points between `v` and `next` along `v`'s arc, if its edge is one: chords of at
/// most [`ARC_STEP`] degrees, neither end included.
fn arc_chords(v: &Vertex, next: &Vertex, out: &mut Contour) {
    if v.sweep.0 == 0 {
        return;
    }
    let (ax, ay) = (v.x.0 as f64, v.y.0 as f64);
    let (bx, by) = (next.x.0 as f64, next.y.0 as f64);
    let sweep = (v.sweep.0 as f64 / 1000.0).to_radians();
    let (dx, dy) = (bx - ax, by - ay);
    let chord = dx.hypot(dy);
    if chord == 0.0 {
        return;
    }
    let half = sweep / 2.0;
    let k = 0.5 / half.tan();
    let c = [(ax + bx) / 2.0 - dy * k, (ay + by) / 2.0 + dx * k];
    let r = (ax - c[0]).hypot(ay - c[1]);
    let a0 = (ay - c[1]).atan2(ax - c[0]);
    let steps = (sweep.abs().to_degrees() / ARC_STEP).ceil().max(1.0) as usize;
    for s in 1..steps {
        let a = a0 + sweep * s as f64 / steps as f64;
        let p = at(c, r, a);
        out.push(IntPoint::new(p[0], p[1]));
    }
}

/// `subject` less `clip`, either winding, overlaps counted once.
pub(crate) fn difference(subject: &Area, clip: &Area) -> Area {
    if subject.is_empty() {
        return Vec::new();
    }
    let mut overlay = Overlay::new(subject.len() + clip.len());
    overlay.add_source(subject, ShapeType::Subject);
    overlay.add_source(clip, ShapeType::Clip);
    let rule = match clip.is_empty() {
        true => OverlayRule::Subject,
        false => OverlayRule::Difference,
    };
    overlay.overlay(rule, FillRule::NonZero)
}

/// The triangles filling `area`, counter-clockwise.
pub(crate) fn triangulate(area: &Area, out: &mut Vec<[P; 3]>) {
    if area.is_empty() {
        return;
    }
    let t = area.uncheck_triangulate().into_triangulation::<u32>();
    let p = |i: u32| {
        let q = t.points[i as usize];
        [q.x, q.y]
    };
    out.extend(
        t.indices
            .chunks_exact(3)
            .map(|i| ccw([p(i[0]), p(i[1]), p(i[2])])),
    );
}
