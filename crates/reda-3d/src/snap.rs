//! The one snapping engine of every 3D view (bodies.md#placing-a-model-by-picking): a point under the pointer snaps to a Hotspot of
//! what is there. A Model read with its exact geometry offers each face's vertices, edge
//! midpoints, circle and arc centres and, for a planar face, its centre
//! ([`reda_step::Hotspot`]); any other mesh (a Model the reader could only mesh,
//! an Extruded Body, the board, copper) offers the vertices of the triangle
//! under the pointer. Measure and the height above board read the snapped point; placing
//! a Model by picking reads it in the Model's own coordinates ([`Snap::local`]).

use reda_step::{Hotspot, HotspotKind};

use crate::pick::{Hit, Ray};
use crate::scene::{Scene, Source};
use crate::show::Show;
use crate::vec3::{dot, sub};

/// A point snapped to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snap {
    /// What the pointer is over.
    pub hit: Hit,
    /// The Hotspot, in board coordinates (mm).
    pub point: [f64; 3],
    /// The same point in the hit mesh's own coordinates: a Model's, for a Model Body.
    pub local: [f64; 3],
    pub kind: HotspotKind,
    /// Whether it is only a corner of the mesh of an imported Model, of which REDA has no
    /// geometry there: what is measured from it is an estimate.
    pub estimate: bool,
}

impl Scene {
    /// The Hotspots of what `hit` is on, in its mesh's own coordinates: those of the
    /// Model face it hit, or the vertices of the triangle it hit.
    pub fn hotspots(&self, hit: &Hit) -> Vec<Hotspot> {
        let Some(m) = self.meshes.get(hit.mesh) else {
            return Vec::new();
        };
        let exact = (m.mesh.hotspots.as_deref()).map_or(&[][..], |h| h.of_triangle(hit.triangle));
        if !exact.is_empty() {
            return exact.to_vec();
        }
        let corners = m.mesh.indices.get(hit.triangle * 3..hit.triangle * 3 + 3);
        corners
            .into_iter()
            .flatten()
            .map(|&i| Hotspot {
                point: m.mesh.positions[i as usize].map(f64::from),
                kind: HotspotKind::Vertex,
            })
            .collect()
    }

    /// The Hotspot `ray` snaps to: of what it meets first among the meshes drawn with
    /// `show` ([`Scene::pick`]), the Hotspot nearest the ray, which is the nearest on
    /// screen. `None` when the ray meets nothing.
    pub fn snap(&self, ray: &Ray, show: &Show) -> Option<Snap> {
        self.snap_where(ray, show, |_| true)
    }

    /// [`Scene::snap`] on the meshes of `source` only, as Point to point picks its Model
    /// Hotspot on the one Body it places (bodies.md#placing-a-model-by-picking).
    pub fn snap_on(&self, ray: &Ray, show: &Show, source: Source) -> Option<Snap> {
        self.snap_where(ray, show, |m| m.source == source)
    }

    fn snap_where(
        &self,
        ray: &Ray,
        show: &Show,
        keep: impl Fn(&crate::SceneMesh) -> bool,
    ) -> Option<Snap> {
        let hit = self.pick_where(ray, show, keep)?;
        let m = &self.meshes[hit.mesh];
        let length = dot(ray.direction, ray.direction).sqrt();
        let direction = ray.direction.map(|d| d / length);
        let off_ray = |p: [f64; 3]| {
            let v = sub(p, ray.origin);
            let along = dot(v, direction);
            (dot(v, v) - along * along).max(0.0)
        };
        let to_board = |p: [f64; 3]| m.transform.apply(p);
        let best = self
            .hotspots(&hit)
            .into_iter()
            .map(|h| (to_board(h.point), h))
            .min_by(|a, b| off_ray(a.0).total_cmp(&off_ray(b.0)))?;
        Some(Snap {
            hit,
            point: best.0,
            local: best.1.point,
            kind: best.1.kind,
            estimate: self.is_only_mesh(&hit),
        })
    }

    /// How high `point` (board coordinates, mm) is above the nearest board surface,
    /// measured out from it: up from the top surface, down from the bottom, negative
    /// inside the board. `None` for a Scene with no board.
    pub fn height_above_board(&self, point: [f64; 3]) -> Option<f64> {
        let board = self
            .meshes
            .iter()
            .filter(|m| m.source == Source::Board)
            .filter_map(|m| m.bounds())
            .reduce(|a, b| a.union(b))?;
        let (bottom, top) = (board.min[2], board.max[2]);
        let z = point[2];
        Some(if z >= (bottom + top) / 2.0 {
            z - top
        } else {
            bottom - z
        })
    }
}

/// What Measure shows: the span between two points (board coordinates, mm).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub from: [f64; 3],
    pub to: [f64; 3],
}

impl Span {
    /// The straight distance between the ends.
    pub fn length(&self) -> f64 {
        let d = sub(self.to, self.from);
        dot(d, d).sqrt()
    }

    /// How far apart the ends are along the board's X and Y and in height.
    pub fn parts(&self) -> [f64; 3] {
        sub(self.to, self.from).map(f64::abs)
    }

    /// Its middle, where its readout goes.
    pub fn middle(&self) -> [f64; 3] {
        [0, 1, 2].map(|i| (self.from[i] + self.to[i]) / 2.0)
    }
}
