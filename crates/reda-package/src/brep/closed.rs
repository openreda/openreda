//! A solid of planes, cylinders, cones, spheres and rings with straight and circular
//! edges, measured in closed form.

use super::RAYS;
use super::curve::{self, V, boxes_meet, distance, span, sub, times};
use super::face::{Face, Side};
use crate::rigid::dot;

/// A proven solid, in nm. Its shells enclose the material: the first from outside, the
/// others round its voids.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Closed {
    pub(super) vertices: Vec<V>,
    pub(super) sides: Vec<Side>,
    pub(super) faces: Vec<Face>,
    pub(super) shells: usize,
    pub(super) span: [V; 2],
    /// What counted as the same place when it was proved.
    pub(super) tolerance: f64,
}

/// Its numbers are all finite, so it equals itself.
impl Eq for Closed {}

impl Closed {
    pub(super) fn new(
        vertices: Vec<V>,
        sides: Vec<Side>,
        mut faces: Vec<Face>,
        shells: usize,
        tolerance: f64,
    ) -> Closed {
        for face in &mut faces {
            face.span = face.span_of(&sides);
        }
        let mut solid = Closed {
            vertices,
            sides,
            faces,
            shells,
            span: [[0.0; 3]; 2],
            tolerance,
        };
        solid.span = span(|n| solid.reach(n));
        solid
    }

    /// How far it reaches from its origin along the unit vector `n`.
    pub fn reach(&self, n: V) -> f64 {
        (self.faces.iter())
            .map(|f| f.reach(&self.sides, n))
            .fold(f64::NEG_INFINITY, f64::max)
    }

    /// The volume of its material in nm³, to about ten digits.
    pub fn volume(&self) -> f64 {
        self.faces.iter().map(Face::volume).sum()
    }

    /// Whether face `face`, counted over all shells, has the material behind the side its
    /// surface naturally faces: away from the axis or centre, or along a plane's Z.
    pub fn faces_out(&self, face: usize) -> bool {
        self.faces[face].sign > 0.0
    }

    /// How far face `face`, counted over all shells, reaches along the unit vector `n`.
    pub fn face_reach(&self, face: usize, n: V) -> f64 {
        self.faces[face].reach(&self.sides, n)
    }

    /// The longest diagonal of its box.
    pub(super) fn size(&self) -> f64 {
        distance(self.span[0], self.span[1])
    }

    pub(super) fn middle(&self) -> V {
        times(curve::add(self.span[0], self.span[1]), 0.5)
    }

    /// How far `p` is from its surface, inside or out.
    pub fn distance(&self, p: V) -> f64 {
        let edges = (self.sides.iter()).map(|s| s.nearest(p));
        let faces = self.faces.iter().filter_map(|f| {
            let off = f.surface.off(p);
            let foot = f.surface.point(f.surface.chart(p));
            f.place(&self.sides, foot).inside.then_some(off.abs())
        });
        edges.chain(faces).fold(f64::INFINITY, f64::min)
    }

    /// Whether `p` is in the material; `None` when it is too near the surface to say.
    pub fn contains(&self, p: V) -> Option<bool> {
        let around = (0..self.shells)
            .map(|s| self.winding(s, p))
            .sum::<Option<i64>>()?;
        Some(around > 0)
    }

    /// How often shell `s` goes round `p`: 1 inside a shell that faces out, −1 inside
    /// one that faces in. `None` when no ray from `p` crosses it cleanly.
    pub(super) fn winding(&self, s: usize, p: V) -> Option<i64> {
        let inside_box = boxes_meet(&self.span, &[p, p], 0.0);
        if !inside_box {
            return Some(0);
        }
        RAYS.iter().find_map(|ray| {
            let ray = curve::unit(*ray)?;
            let hits = self.crossings(s, p, ray)?;
            Some(hits.iter().map(|(_, out)| if *out { 1 } else { -1 }).sum())
        })
    }

    /// Where the ray from `p` along the unit vector `ray` goes through shell `s`, in
    /// order, and whether it leaves the material there. `None` when it grazes the shell
    /// or passes near an edge, where a crossing can't be counted.
    pub(super) fn crossings(&self, s: usize, p: V, ray: V) -> Option<Vec<(f64, bool)>> {
        let far = self.size() + distance(p, self.middle());
        let mut hits: Vec<(f64, bool)> = Vec::new();
        for face in self.faces.iter().filter(|f| f.shell == s) {
            // The crossings of this face, each with the length over which it is one.
            let mut own: Vec<(f64, bool, f64)> = Vec::new();
            let mut steps = 0;
            // The distance to a surface never changes faster than the point moves, so a
            // stretch shorter than the distance at its middle crosses nothing.
            let mut open = vec![(0.0, far)];
            while let Some((from, to)) = open.pop() {
                steps += 1;
                if steps > 4096 {
                    return None;
                }
                let (middle, half) = ((from + to) / 2.0, (to - from) / 2.0);
                let at = curve::add(p, times(ray, middle));
                let off = face.surface.off(at);
                if off.abs() > half {
                    continue;
                }
                if half > CROSSING {
                    open.extend([(from, middle), (middle, to)]);
                    continue;
                }
                let foot = face.surface.point(face.surface.chart(at));
                let place = face.place(&self.sides, foot);
                if place.edge <= 2.0 * self.tolerance + CROSSING {
                    return None;
                }
                if !place.inside {
                    continue;
                }
                let slope = dot(face.outward(foot), ray);
                if slope.abs() < 1e-3 {
                    return None;
                }
                // One crossing may end in several stretches side by side.
                let wide = 4.0 * CROSSING / slope.abs();
                if own
                    .iter()
                    .all(|(t, _, w)| (t - middle).abs() > wide.max(*w))
                {
                    own.push((middle, slope > 0.0, wide));
                }
            }
            hits.extend(own.into_iter().map(|(t, leaves, _)| (t, leaves)));
        }
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        Some(hits)
    }

    /// The points a ray may start from to see shell `s` from outside it.
    pub(super) fn outside_of(&self, target: V, ray: V) -> V {
        sub(target, times(ray, 2.0 * self.size()))
    }
}

/// How finely a crossing is pinned down, in nm.
const CROSSING: f64 = 1e-2;
