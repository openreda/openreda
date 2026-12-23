//! The board's 3D Scene for `reda-render`'s 3D pass, which takes plain slices: each
//! distinct mesh once, each placed copy with its 3 × 4 transform and colour. A new Show
//! set or selection only recolours the copies ([`BoardMeshes::restyle`]).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use egui::Vec2;
use reda_3d::Bounds3;
use reda_3d::vec3::{dot, sub};
use reda_engine::model::Uuid;
use reda_engine::render::Rgba;
use reda_engine::render::gpu::{GpuMeshes, MeshData, MeshInstance, MeshView, wgpu};

use super::Orbit;

/// A board's 3D Scene on the GPU, with what a frame needs to order its copies.
pub struct BoardMeshes {
    pub meshes: GpuMeshes,
    copies: Vec<Copy>,
    bounds: Bounds3,
}

/// What ordering a copy needs.
struct Copy {
    /// Its centre on the board.
    centre: [f64; 3],
    translucent: bool,
    /// The Show set draws it.
    drawn: bool,
    /// For a flat copy, all of whose faces look one way (a film of copper, mask or
    /// silkscreen): that way, and a point on it. Seen from behind it draws nothing, so a
    /// frame leaves it out rather than have the GPU cull it triangle by triangle.
    flat: Option<([f64; 3], [f64; 3])>,
}

/// Uploads `scene`: a mesh shared by several copies (an unchanged one a rebuild reused)
/// goes up once.
pub fn upload(device: &wgpu::Device, scene: &reda_3d::Scene) -> BoardMeshes {
    let mut index: HashMap<*const reda_3d::Mesh, usize> = HashMap::new();
    let mut distinct: Vec<&reda_3d::Mesh> = Vec::new();
    let mut instances = Vec::with_capacity(scene.meshes.len());
    let mut copies = Vec::with_capacity(scene.meshes.len());
    let mut bounds: Option<reda_3d::Bounds3> = None;
    for m in &scene.meshes {
        let mesh = *index.entry(Arc::as_ptr(&m.mesh)).or_insert_with(|| {
            distinct.push(&m.mesh);
            distinct.len() - 1
        });
        let t = &m.transform;
        instances.push(MeshInstance {
            mesh,
            transform: std::array::from_fn(|r| {
                let row = t.rotation[r];
                [row[0], row[1], row[2], t.translation[r]].map(|v| v as f32)
            }),
            colour: m.colour,
        });
        let b = m.bounds();
        bounds = match (bounds, b) {
            (Some(a), Some(b)) => Some(a.union(b)),
            (a, b) => a.or(b),
        };
        copies.push(Copy {
            centre: b.map_or([0.0; 3], |b| b.centre()),
            translucent: m.is_translucent(),
            drawn: true,
            flat: flat(&m.mesh).map(|(n, p)| (rotate(t, n), place(t, p))),
        });
    }
    let data: Vec<MeshData> = distinct
        .iter()
        .map(|m| MeshData {
            positions: &m.positions,
            normals: &m.normals,
            indices: &m.indices,
        })
        .collect();
    BoardMeshes {
        meshes: GpuMeshes::new(device, &data, &instances),
        copies,
        bounds: bounds.unwrap_or(Bounds3 {
            min: [0.0; 3],
            max: [1.0; 3],
        }),
    }
}

impl BoardMeshes {
    /// The order to draw the copies in, looking along `forward` (from `eye` in
    /// perspective): the opaque ones in Scene order, then the translucent ones farthest
    /// first, as [`reda_3d::Scene::draw_order`] orders them. A flat copy seen from
    /// behind is left out.
    pub fn order(&self, forward: [f64; 3], eye: Option<[f64; 3]>) -> Vec<usize> {
        let depth = |i: usize| dot(self.copies[i].centre, forward);
        let seen = |c: &Copy| match (c.flat, eye) {
            (None, _) => true,
            (Some((normal, _)), None) => dot(normal, forward) < 0.0,
            (Some((normal, on)), Some(eye)) => dot(normal, sub(eye, on)) > 0.0,
        };
        let (mut clear, opaque): (Vec<usize>, Vec<usize>) = (0..self.copies.len())
            .filter(|&i| self.copies[i].drawn && seen(&self.copies[i]))
            .partition(|&i| self.copies[i].translucent);
        clear.sort_by(|&a, &b| depth(b).total_cmp(&depth(a)));
        opaque.into_iter().chain(clear).collect()
    }

    /// Draws `scene` (the one uploaded) as `show` has it, the objects `selected` in the
    /// selection colour: a kind switched off is left out, a faded one drawn translucent.
    /// Writes only the copies' colours.
    pub fn restyle(
        &mut self,
        queue: &wgpu::Queue,
        scene: &reda_3d::Scene,
        show: &reda_3d::Show,
        selected: &BTreeSet<Uuid>,
    ) {
        let colours: Vec<Rgba> = (scene.meshes.iter().zip(&mut self.copies))
            .map(|(m, copy)| {
                let chosen = m.object.is_some_and(|o| selected.contains(&o));
                let colour = show.colour(m, chosen);
                copy.drawn = colour.is_some();
                let colour = colour.unwrap_or(Rgba([0, 0, 0, 0]));
                copy.translucent = colour.0[3] < 255;
                colour
            })
            .collect();
        self.meshes.set_colours(queue, &colours);
    }

    /// The box around every copy, (min, max) in board millimetres.
    pub fn bounds(&self) -> Bounds3 {
        self.bounds
    }
}

/// The way a mesh all of whose normals agree looks, and one of its points; `None` for
/// any other mesh.
fn flat(mesh: &reda_3d::Mesh) -> Option<([f64; 3], [f64; 3])> {
    let first = *mesh.normals.first()?;
    let same = |n: &[f32; 3]| (0..3).all(|i| (n[i] - first[i]).abs() < 1e-6);
    (mesh.normals.iter().all(same) && !mesh.positions.is_empty())
        .then(|| (first.map(f64::from), mesh.positions[0].map(f64::from)))
}

fn rotate(t: &reda_3d::Transform, v: [f64; 3]) -> [f64; 3] {
    t.rotation.map(|row| dot(row, v))
}

fn place(t: &reda_3d::Transform, p: [f64; 3]) -> [f64; 3] {
    let r = rotate(t, p);
    [0, 1, 2].map(|i| r[i] + t.translation[i])
}

/// How `orbit` looks at a scene within `bounds` on a view `size` points large: the
/// camera, and a light from over the viewer's left shoulder, so faces read as the board
/// turns.
pub fn mesh_view(orbit: &Orbit, size: Vec2, bounds: Bounds3) -> MeshView {
    MeshView {
        view_proj: orbit.view_proj(size, bounds),
        light: orbit.camera().light(),
    }
}
