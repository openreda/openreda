//! What a click in the 3D view hits: the nearest
//! face seen along a ray from the pointer, of the meshes the Show set draws.

use reda_model::Uuid;
use reda_render::SurfaceMaterial;

use crate::scene::{Scene, SceneMesh, ShowKind};
use crate::show::Show;
use crate::vec3::{cross, dot, mul, sub};

/// A ray in board coordinates (mm): from `origin` along `direction`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    pub origin: [f64; 3],
    pub direction: [f64; 3],
}

/// What a ray hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    /// The index of the mesh in the Scene.
    pub mesh: usize,
    /// What selecting it selects; `None` for the board.
    pub object: Option<Uuid>,
    /// The triangle of that mesh it met: an index into its triangles.
    pub triangle: usize,
    /// How far along the ray, in mm.
    pub distance: f64,
}

impl Scene {
    /// The nearest face `ray` meets, of the meshes drawn with `show`, seen from in front
    /// as the view draws it. A mesh that is drawn translucent and selects nothing (the
    /// solder mask, a faded board) lets the ray through, so a click reaches the copper
    /// under the mask, and so does a Height Area, so a click reaches the Components
    /// inside it. `None` when the ray meets nothing.
    pub fn pick(&self, ray: &Ray, show: &Show) -> Option<Hit> {
        self.pick_where(ray, show, |_| true)
    }

    /// [`Scene::pick`] among the meshes `keep` keeps only: what else is drawn neither
    /// takes the ray nor stops it.
    pub fn pick_where(
        &self,
        ray: &Ray,
        show: &Show,
        keep: impl Fn(&SceneMesh) -> bool,
    ) -> Option<Hit> {
        let length = dot(ray.direction, ray.direction).sqrt();
        if length == 0.0 || !length.is_finite() {
            return None;
        }
        let ray = Ray {
            origin: ray.origin,
            direction: ray.direction.map(|d| d / length),
        };
        let mut best: Option<Hit> = None;
        for (i, m) in self.meshes.iter().enumerate() {
            if !keep(m) {
                continue;
            }
            let Some(materials) = show.materials(m, false) else {
                continue;
            };
            let see_through = m.object.is_none() || m.source.kind() == ShowKind::HeightAreas;
            if see_through && materials.iter().any(SurfaceMaterial::is_translucent) {
                continue;
            }
            let nearest = best.map_or(f64::INFINITY, |b| b.distance);
            if let Some((triangle, distance)) = hit_mesh(m, &ray, nearest) {
                best = Some(Hit {
                    mesh: i,
                    object: m.object,
                    triangle,
                    distance,
                });
            }
        }
        best
    }
}

/// Which triangle of `m` `ray` (its direction of length 1) first meets from in front, and
/// how far along, when nearer than `nearest`.
fn hit_mesh(m: &SceneMesh, ray: &Ray, nearest: f64) -> Option<(usize, f64)> {
    // Into the mesh's own coordinates: the same distance along the ray holds there.
    let inverse = invert(&m.transform.rotation)?;
    let from = sub(ray.origin, m.transform.translation);
    let origin = mul(&inverse, from);
    let direction = mul(&inverse, ray.direction);
    let local = Ray { origin, direction };
    let bounds = m.mesh.bounds()?;
    if !meets_box(&local, bounds.min, bounds.max, nearest) {
        return None;
    }
    let p = |i: u32| m.mesh.positions[i as usize].map(f64::from);
    let mut best = None;
    let mut limit = nearest;
    for (i, t) in m.mesh.indices.chunks_exact(3).enumerate() {
        if let Some(d) = hit_triangle(&local, p(t[0]), p(t[1]), p(t[2]))
            && d < limit
        {
            limit = d;
            best = Some((i, d));
        }
    }
    best
}

/// Where `ray` meets triangle `a b c` from its front, counter-clockwise, side
/// (Möller–Trumbore).
fn hit_triangle(ray: &Ray, a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Option<f64> {
    let (e1, e2) = (sub(b, a), sub(c, a));
    // Seen from behind, it is not drawn.
    if dot(cross(e1, e2), ray.direction) >= 0.0 {
        return None;
    }
    let p = cross(ray.direction, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let s = sub(ray.origin, a);
    let u = dot(s, p) / det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = dot(ray.direction, q) / det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = dot(e2, q) / det;
    (t >= 0.0).then_some(t)
}

/// Whether `ray` meets the box `min..max` nearer than `nearest` (slabs).
fn meets_box(ray: &Ray, min: [f64; 3], max: [f64; 3], nearest: f64) -> bool {
    let (mut lo, mut hi) = (0.0f64, nearest);
    for i in 0..3 {
        // A box flat on an axis still counts as hit when the ray lies on it.
        let (a, b) = (min[i] - 1e-9, max[i] + 1e-9);
        if ray.direction[i] == 0.0 {
            if ray.origin[i] < a || ray.origin[i] > b {
                return false;
            }
            continue;
        }
        let (t0, t1) = (
            (a - ray.origin[i]) / ray.direction[i],
            (b - ray.origin[i]) / ray.direction[i],
        );
        lo = lo.max(t0.min(t1));
        hi = hi.min(t0.max(t1));
        if lo > hi {
            return false;
        }
    }
    true
}

pub(crate) fn invert(m: &[[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let c = |r: usize, k: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (k1, k2) = ((k + 1) % 3, (k + 2) % 3);
        m[r1][k1] * m[r2][k2] - m[r1][k2] * m[r2][k1]
    };
    let det = m[0][0] * c(0, 0) + m[0][1] * c(0, 1) + m[0][2] * c(0, 2);
    if det.abs() < 1e-12 {
        return None;
    }
    // The inverse is the transposed cofactors over the determinant.
    Some(std::array::from_fn(|r| {
        std::array::from_fn(|k| c(k, r) / det)
    }))
}
