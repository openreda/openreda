//! What Face on board takes under the pointer:
//! a planar face of a Model Body's Model, or a circular edge, read from the Model's exact
//! geometry; on a Model the reader could only mesh, the plane of the flat triangles under
//! the pointer. Only the one Body being placed is picked: nothing else takes the ray or
//! stops it. Extruded and Stand-in Bodies have no picks, so their meshes never match.

use reda_step::Circle;

use crate::pick::{Hit, Ray};
use crate::scene::{Scene, SceneMesh, Source};
use crate::show::Show;
use crate::vec3::{cross, dot, sub};

/// What a face pick took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FacePickKind {
    /// A planar face of the Model's exact geometry.
    Face,
    /// A circular edge (a whole circle or an arc).
    CircularEdge,
    /// The plane of the flat triangles under the pointer, on a mesh-only Model.
    Facets,
}

/// What to highlight for a pick, in board coordinates (mm).
#[derive(Clone, Debug, PartialEq)]
pub enum Outline {
    /// The triangles of the face, or of the flat triangles in the plane.
    Triangles(Vec<[[f64; 3]; 3]>),
    /// The circle, as a closed polyline.
    Loop(Vec<[f64; 3]>),
}

/// A face or circular edge to stand a Model on, as `library.footprint.body.face_on_board`
/// takes it.
#[derive(Clone, Debug, PartialEq)]
pub struct FacePick {
    pub hit: Hit,
    pub kind: FacePickKind,
    /// A point on the face, or the circle's centre, in the Model's own coordinates.
    pub point: [f64; 3],
    /// The outward unit normal, in the Model's own coordinates: a face's out of the solid;
    /// a circular edge's plane's on the side away from the Model's centre.
    pub normal: [f64; 3],
    pub outline: Outline,
}

/// How many points a highlighted circle is drawn with.
const RING: usize = 64;

impl Scene {
    /// The face or circular edge `ray` takes on the meshes of `source` (a Model Body)
    /// drawn with `show`. Over a planar face, the face, unless one of its circular edges
    /// passes within `near` mm of the ray; over a curved face, its nearest circular edge;
    /// over triangles with no exact geometry, their plane. `None` when the ray misses the
    /// Body, or meets a curved face with no circular edge.
    pub fn face_pick(&self, ray: &Ray, show: &Show, source: Source, near: f64) -> Option<FacePick> {
        let hit = self.pick_where(ray, show, |m| m.source == source)?;
        let m = &self.meshes[hit.mesh];
        let exact = (m.mesh.hotspots.as_deref()).and_then(|h| {
            let face = *h.triangle_face.get(hit.triangle)? as usize;
            let offers = !h.faces[face].is_empty()
                || h.planes[face].is_some()
                || !h.circles[face].is_empty();
            offers.then_some((h, face))
        });
        let Some((h, face)) = exact else {
            return Some(facets(m, hit));
        };
        let off_ray = off_ray(ray);
        let circle = (h.circles[face].iter())
            .map(|c| {
                let ring = ring(m, c);
                let d = ring
                    .iter()
                    .map(|&p| off_ray(p))
                    .fold(f64::INFINITY, f64::min);
                (c, ring, d)
            })
            .min_by(|a, b| a.2.total_cmp(&b.2));
        let take_circle = |(c, ring, _): (&Circle, Vec<[f64; 3]>, f64)| {
            let centre = self.model_centre(source).unwrap_or(c.centre);
            let away = dot(c.axis, sub(c.centre, centre));
            let normal = if away < 0.0 {
                c.axis.map(|v| -v)
            } else {
                c.axis
            };
            FacePick {
                hit,
                kind: FacePickKind::CircularEdge,
                point: c.centre,
                normal,
                outline: Outline::Loop(ring),
            }
        };
        match h.planes[face] {
            Some(normal) => match circle {
                Some(c) if c.2 <= near => Some(take_circle(c)),
                _ => {
                    let triangles: Vec<usize> = (h.triangle_face.iter().enumerate())
                        .filter(|(_, f)| **f as usize == face)
                        .map(|(t, _)| t)
                        .collect();
                    let point = corners(m, hit.triangle)[0];
                    Some(FacePick {
                        hit,
                        kind: FacePickKind::Face,
                        point,
                        normal,
                        outline: Outline::Triangles(placed(m, &triangles)),
                    })
                }
            },
            None => circle.map(take_circle),
        }
    }

    /// The centre of the box around the meshes of `source`, in their own coordinates: a
    /// Model Body's Model's centre.
    fn model_centre(&self, source: Source) -> Option<[f64; 3]> {
        let bounds = (self.meshes.iter())
            .filter(|m| m.source == source)
            .filter_map(|m| m.mesh.bounds())
            .reduce(|a, b| a.union(b))?;
        Some(std::array::from_fn(|i| {
            (bounds.min[i] + bounds.max[i]) / 2.0
        }))
    }
}

/// On a mesh with no exact geometry under `hit`: the plane of the triangle hit, with
/// every triangle of the mesh flat in that plane.
fn facets(m: &SceneMesh, hit: Hit) -> FacePick {
    let [a, b, c] = corners(m, hit.triangle);
    let n = cross(sub(b, a), sub(c, a));
    let length = dot(n, n).sqrt();
    let normal = n.map(|v| v / length);
    let in_plane = |t: usize| {
        let [p, q, r] = corners(m, t);
        let tn = cross(sub(q, p), sub(r, p));
        let tl = dot(tn, tn).sqrt();
        tl > 0.0
            && dot(tn, normal) / tl > 1.0 - 1e-6
            && [p, q, r]
                .iter()
                .all(|v| dot(sub(*v, a), normal).abs() < 1e-4)
    };
    let triangles: Vec<usize> = (0..m.mesh.triangle_count())
        .filter(|&t| in_plane(t))
        .collect();
    FacePick {
        hit,
        kind: FacePickKind::Facets,
        point: a,
        normal,
        outline: Outline::Triangles(placed(m, &triangles)),
    }
}

/// The corners of triangle `t` of `m`, in its own coordinates.
fn corners(m: &SceneMesh, t: usize) -> [[f64; 3]; 3] {
    let i = &m.mesh.indices[t * 3..t * 3 + 3];
    std::array::from_fn(|k| m.mesh.positions[i[k] as usize].map(f64::from))
}

/// `triangles` of `m` in board coordinates.
fn placed(m: &SceneMesh, triangles: &[usize]) -> Vec<[[f64; 3]; 3]> {
    (triangles.iter())
        .map(|&t| corners(m, t).map(|p| m.transform.apply(p)))
        .collect()
}

/// Circle `c` of `m`'s Model, as a closed polyline in board coordinates.
fn ring(m: &SceneMesh, c: &Circle) -> Vec<[f64; 3]> {
    // Two directions across the axis.
    let side = if c.axis[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let u = cross(c.axis, side);
    let ul = dot(u, u).sqrt();
    let u = u.map(|v| v / ul);
    let v = cross(c.axis, u);
    (0..RING)
        .map(|k| {
            let t = k as f64 / RING as f64 * std::f64::consts::TAU;
            let (s, co) = t.sin_cos();
            let p = std::array::from_fn(|i| c.centre[i] + c.radius * (co * u[i] + s * v[i]));
            m.transform.apply(p)
        })
        .collect()
}

/// How far a board point is from the line of `ray`.
fn off_ray(ray: &Ray) -> impl Fn([f64; 3]) -> f64 {
    let length = dot(ray.direction, ray.direction).sqrt();
    let direction = ray.direction.map(|d| d / length);
    let origin = ray.origin;
    move |p| {
        let v = sub(p, origin);
        let along = dot(v, direction);
        (dot(v, v) - along * along).max(0.0).sqrt()
    }
}
