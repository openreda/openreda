//! The Hotspots of a face: the points a pointer
//! snaps to on it, read from the model's exact geometry rather than its triangles. Each
//! edge of the face's bounds gives its vertices and, unless it is a whole closed curve,
//! the point halfway along it; each circle or arc its centre; and a planar face its own
//! centre, the middle of its area. A faceted B-rep's face (a mesh in the file) offers none:
//! a Model the reader could only mesh offers its triangles' vertices only.

use std::f64::consts::TAU;

use super::curve::Curve;
use super::face::{EdgeCache, FaceMesh};
use super::geometry::{Frame, V3, point};
use super::surface::Surface;
use crate::records::{
    EdgeCurve, EdgeLoop, Face, FaceBound, OrientedEdge, PolyLoop, RecordId, VertexPoint,
};

/// What a [`Hotspot`] is on its face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HotspotKind {
    /// A vertex: where edges meet.
    Vertex,
    /// The point halfway along an edge.
    EdgeMidpoint,
    /// The centre of a circle or an arc.
    Centre,
    /// The centre of a planar face: the middle of its area.
    FaceCentre,
}

/// A point a pointer snaps to, in the coordinates of the part that holds it (mm).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hotspot {
    pub point: [f64; 3],
    pub kind: HotspotKind,
}

/// A circular edge of a face, a whole circle or an arc, in the coordinates of the part
/// that holds it (mm): what Face on board takes for a circular edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circle {
    pub centre: [f64; 3],
    /// The unit normal of the circle's plane, either way round.
    pub axis: [f64; 3],
    pub radius: f64,
}

/// What a face offers a pointer: its Hotspots, and what Face on board can take of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FaceSnaps {
    pub hotspots: Vec<Hotspot>,
    /// A planar face's unit normal, pointing the way its triangles face.
    pub plane: Option<[f64; 3]>,
    pub circles: Vec<Circle>,
}

/// How near, in mm, two Hotspots of one kind count as one.
const SAME: f64 = 1e-9;

/// What face `id`, meshed as `mesh`, offers: its Hotspots, its plane and its circular
/// edges. An edge whose curve cannot be evaluated still gives its vertices.
pub(crate) fn of_face(cache: &mut EdgeCache, id: RecordId, mesh: &FaceMesh) -> FaceSnaps {
    let model = cache.model();
    let mut out: Vec<Hotspot> = Vec::new();
    let mut circles: Vec<Circle> = Vec::new();
    let mut add = |point: V3, kind: HotspotKind| {
        let p = point.array();
        let near =
            |h: &Hotspot| h.kind == kind && (0..3).all(|i| (h.point[i] - p[i]).abs() <= SAME);
        if point.is_finite() && !out.iter().any(near) {
            out.push(Hotspot { point: p, kind });
        }
    };
    let Some(face) = model.get::<Face>(id) else {
        return FaceSnaps::default();
    };
    // A faceted B-rep's facet is a piece of a mesh, not of the shape: it has no edges, curves
    // or face of the shape to snap to. The reader could only mesh it, so it offers nothing
    // of its own and a pointer snaps to its triangles' vertices.
    let faceted = face.bounds.iter().any(|&b| {
        model
            .get::<FaceBound>(b)
            .is_some_and(|b| model.get::<PolyLoop>(b.bound).is_some())
    });
    if faceted {
        return FaceSnaps::default();
    }
    let edges = face
        .bounds
        .iter()
        .filter_map(|&b| model.get::<FaceBound>(b))
        .filter_map(|b| model.get::<EdgeLoop>(b.bound))
        .flat_map(|l| l.edge_list.iter())
        .filter_map(|&oe| model.get::<OrientedEdge>(oe))
        .map(|oe| oe.edge_element)
        .collect::<Vec<_>>();
    for edge in edges {
        let Some(e) = model.get::<EdgeCurve>(edge) else {
            continue;
        };
        let vertex = |v: RecordId| {
            model
                .get::<VertexPoint>(v)
                .and_then(|v| point(model, v.vertex_geometry))
        };
        let (Some(start), Some(end)) = (vertex(e.edge_start), vertex(e.edge_end)) else {
            continue;
        };
        add(start, HotspotKind::Vertex);
        add(end, HotspotKind::Vertex);
        let closed = e.edge_start == e.edge_end;
        let curve = Curve::of(model, e.edge_geometry);
        if let Ok(Curve::Circle(f, r)) = &curve {
            add(f.origin, HotspotKind::Centre);
            let circle = Circle {
                centre: f.origin.array(),
                axis: f.z.array(),
                radius: *r,
            };
            let same = |c: &Circle| {
                (0..3).all(|i| (c.centre[i] - circle.centre[i]).abs() <= SAME)
                    && (c.radius - circle.radius).abs() <= SAME
                    && f.z.cross(V3(c.axis[0], c.axis[1], c.axis[2])).length() <= SAME
            };
            if circle.centre.iter().all(|v| v.is_finite()) && !circles.iter().any(same) {
                circles.push(circle);
            }
        }
        if closed {
            continue;
        }
        let middle = match curve {
            Ok(Curve::Line { .. }) => Some((start + end) * 0.5),
            Ok(Curve::Circle(f, r)) => {
                let angle = |p: V3| {
                    let l = f.to_local(p);
                    l.1.atan2(l.0)
                };
                let (a, b) = (angle(start), angle(end));
                // The sweep from start to end, the way the edge runs, as the mesher takes it.
                let mut sweep = if e.same_sense { b - a } else { a - b }.rem_euclid(TAU);
                if sweep < 1e-12 {
                    sweep = TAU;
                }
                let t = if e.same_sense {
                    a + sweep / 2.0
                } else {
                    a - sweep / 2.0
                };
                Some(f.to_world(V3(r * t.cos(), r * t.sin(), 0.0)))
            }
            // Other curves: halfway along the edge's points, within the chord tolerance.
            Ok(_) => cache.edge(edge).ok().and_then(halfway),
            Err(_) => None,
        };
        if let Some(m) = middle {
            add(m, HotspotKind::EdgeMidpoint);
        }
    }
    let mut normal = None;
    if let Ok(Surface::Plane(plane)) = Surface::of(model, face.face_geometry) {
        if let Some(c) = plane_centre(cache, face, plane).or_else(|| area_centre(mesh)) {
            add(c, HotspotKind::FaceCentre);
        }
        // The way the face's triangles face, which is out of the solid.
        let facing = facing(mesh);
        let z = if plane.z.dot(facing) < 0.0 {
            plane.z * -1.0
        } else {
            plane.z
        };
        normal = (z.length() > 0.0).then(|| (z * (1.0 / z.length())).array());
    }
    FaceSnaps {
        hotspots: out,
        plane: normal,
        circles,
    }
}

/// The sum of the triangles' area normals: the way the face as meshed faces.
fn facing(mesh: &FaceMesh) -> V3 {
    let mut sum = V3::default();
    for t in &mesh.triangles {
        let [a, b, c] = t.map(|i| mesh.positions[i as usize]);
        sum = sum + (b - a).cross(c - a);
    }
    sum
}

/// The middle of a planar face's area, from its bounds (Green's theorem in the plane):
/// exact along lines and circular arcs, within the chord tolerance along other curves.
/// `None` when an edge cannot be followed or the bounds enclose no area.
fn plane_centre(cache: &mut EdgeCache, face: &Face, plane: Frame) -> Option<V3> {
    let model = cache.model();
    let local = |p: V3| {
        let l = plane.to_local(p);
        (l.0, l.1)
    };
    let mut sums = Moments::default();
    for &b in &face.bounds {
        let bound = model.get::<FaceBound>(b)?;
        let Some(l) = model.get::<EdgeLoop>(bound.bound) else {
            continue;
        };
        for &oe in &l.edge_list {
            let oe = model.get::<OrientedEdge>(oe)?;
            let e = model.get::<EdgeCurve>(oe.edge_element)?;
            // Whether the loop runs along the edge from its start vertex to its end.
            let forward = oe.orientation == bound.orientation;
            let vertex = |v: RecordId| {
                model
                    .get::<VertexPoint>(v)
                    .and_then(|v| point(model, v.vertex_geometry))
            };
            let (start, end) = (vertex(e.edge_start)?, vertex(e.edge_end)?);
            match Curve::of(model, e.edge_geometry).ok()? {
                Curve::Line { .. } => {
                    let (a, b) = if forward { (start, end) } else { (end, start) };
                    sums.segment(local(a), local(b));
                }
                Curve::Circle(f, r) => {
                    let angle = |p: V3| {
                        let l = f.to_local(p);
                        l.1.atan2(l.0)
                    };
                    let mut sweep = if e.same_sense {
                        angle(end) - angle(start)
                    } else {
                        angle(start) - angle(end)
                    }
                    .rem_euclid(TAU);
                    if e.edge_start == e.edge_end || sweep < 1e-12 {
                        sweep = TAU;
                    }
                    // Counter-clockwise about the circle's axis when it runs its own way;
                    // seen in the plane, about the plane's normal.
                    let mut turn = if e.same_sense { sweep } else { -sweep };
                    if !forward {
                        turn = -turn;
                    }
                    if f.z.dot(plane.z) < 0.0 {
                        turn = -turn;
                    }
                    let from = if forward { start } else { end };
                    let centre = local(f.origin);
                    let (u, v) = local(from);
                    let t0 = (v - centre.1).atan2(u - centre.0);
                    sums.arc(centre, r, t0, t0 + turn);
                }
                _ => {
                    let mut points = cache.edge(oe.edge_element).ok()?.to_vec();
                    if !forward {
                        points.reverse();
                    }
                    for w in points.windows(2) {
                        sums.segment(local(w[0]), local(w[1]));
                    }
                }
            }
        }
    }
    let (u, v) = sums.centre()?;
    Some(plane.to_world(V3(u, v, 0.0)))
}

/// The area and its first moments, summed along a boundary in the plane:
/// `area = ∮ u dv`, `u = ∮ u²/2 dv`, `v = −∮ v²/2 du`.
#[derive(Default)]
struct Moments {
    area: f64,
    u: f64,
    v: f64,
}

impl Moments {
    fn segment(&mut self, (u0, v0): (f64, f64), (u1, v1): (f64, f64)) {
        let (du, dv) = (u1 - u0, v1 - v0);
        self.area += (u0 + u1) / 2.0 * dv;
        self.u += dv * (u0 * u0 + u0 * u1 + u1 * u1) / 6.0;
        self.v -= du * (v0 * v0 + v0 * v1 + v1 * v1) / 6.0;
    }

    /// The arc about `(cu, cv)` of radius `r` from angle `t0` to `t1`.
    fn arc(&mut self, (cu, cv): (f64, f64), r: f64, t0: f64, t1: f64) {
        let between = |f: &dyn Fn(f64) -> f64| f(t1) - f(t0);
        let sin = between(&|t: f64| t.sin());
        let cos = between(&|t: f64| -t.cos());
        let cos2 = between(&|t: f64| t / 2.0 + (2.0 * t).sin() / 4.0);
        let sin2 = between(&|t: f64| t / 2.0 - (2.0 * t).sin() / 4.0);
        let cos3 = between(&|t: f64| t.sin() - t.sin().powi(3) / 3.0);
        let sin3 = between(&|t: f64| -t.cos() + t.cos().powi(3) / 3.0);
        // u = cu + r cos t, v = cv + r sin t: dv = r cos t dt, du = −r sin t dt.
        self.area += cu * r * sin + r * r * cos2;
        self.u += r / 2.0 * (cu * cu * sin + 2.0 * cu * r * cos2 + r * r * cos3);
        self.v += r / 2.0 * (cv * cv * cos + 2.0 * cv * r * sin2 + r * r * sin3);
    }

    fn centre(&self) -> Option<(f64, f64)> {
        (self.area.abs() > 1e-12 && self.area.is_finite())
            .then(|| (self.u / self.area, self.v / self.area))
    }
}

/// The point halfway along a polyline, by length.
fn halfway(points: &[V3]) -> Option<V3> {
    let lengths: Vec<f64> = points.windows(2).map(|w| (w[1] - w[0]).length()).collect();
    let total: f64 = lengths.iter().sum();
    if total.is_nan() || total <= 0.0 {
        return points.first().copied();
    }
    let mut left = total / 2.0;
    for (w, l) in points.windows(2).zip(lengths) {
        if left <= l && l > 0.0 {
            return Some(w[0] + (w[1] - w[0]) * (left / l));
        }
        left -= l;
    }
    points.last().copied()
}

/// The middle of the triangles' area.
fn area_centre(mesh: &FaceMesh) -> Option<V3> {
    let (mut sum, mut area) = (V3::default(), 0.0);
    for t in &mesh.triangles {
        let [a, b, c] = t.map(|i| mesh.positions[i as usize]);
        let w = (b - a).cross(c - a).length() / 2.0;
        sum = sum + (a + b + c) * (w / 3.0);
        area += w;
    }
    (area > 0.0).then(|| sum * (1.0 / area))
}
