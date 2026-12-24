//! A board's 3D Scene on the GPU for `reda-render`'s 3D pass, the one way the 3D view and
//! Board Images draw it: each distinct mesh goes up once, each placed copy with its 3 × 4
//! transform and materials. A new Show set or selection only rewrites the materials
//! ([`BoardMeshes::restyle`]). [`BoardMeshes::ready`] puts up what a quality reads besides.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use reda_3d::Bounds3;
use reda_3d::vec3::{dot, sub};
use reda_model::Uuid;
use reda_render::gpu::{GpuContext, GpuFailure, GpuMeshes, MeshData, MeshInstance};
use reda_render::{MemoryLimits, MeshTree, Quality, Rgba, SurfaceMaterial};

/// A board's 3D Scene on the GPU, with what a frame needs to order its copies.
pub struct BoardMeshes {
    pub meshes: GpuMeshes,
    copies: Vec<Copy>,
    bounds: Bounds3,
}

/// What ordering a copy needs.
#[derive(Clone)]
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
/// goes up once. All of it, within `limits`, or none.
pub fn upload(
    context: &GpuContext,
    limits: &MemoryLimits,
    scene: &reda_3d::Scene,
) -> Result<BoardMeshes, GpuFailure> {
    let (distinct, index) = distinct(scene);
    let mut instances = Vec::with_capacity(scene.meshes.len());
    let mut copies = Vec::with_capacity(scene.meshes.len());
    let mut bounds: Option<reda_3d::Bounds3> = None;
    for m in &scene.meshes {
        let t = &m.transform;
        instances.push(MeshInstance {
            mesh: index[&Arc::as_ptr(&m.mesh)],
            transform: std::array::from_fn(|r| {
                let row = t.rotation[r];
                [row[0], row[1], row[2], t.translation[r]].map(|v| v as f32)
            }),
            materials: &m.materials,
            prints: &m.prints,
            textures: &m.textures,
            casts: m.source.casts(),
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
            regions: &m.regions,
        })
        .collect();
    Ok(BoardMeshes {
        meshes: GpuMeshes::upload(context, limits, &data, &instances)?,
        copies,
        bounds: bounds.unwrap_or(Bounds3 {
            min: [0.0; 3],
            max: [1.0; 3],
        }),
    })
}

/// The meshes of `scene`, each once in the order they first come, and where each is.
fn distinct(
    scene: &reda_3d::Scene,
) -> (
    Vec<&Arc<reda_3d::Mesh>>,
    HashMap<*const reda_3d::Mesh, usize>,
) {
    let mut index = HashMap::new();
    let mut meshes = Vec::new();
    for m in &scene.meshes {
        index.entry(Arc::as_ptr(&m.mesh)).or_insert_with(|| {
            meshes.push(&m.mesh);
            meshes.len() - 1
        });
    }
    (meshes, index)
}

impl BoardMeshes {
    /// Puts up what drawing `scene` (the one uploaded) at `quality` reads besides the
    /// meshes, once for every view that shares them.
    pub fn ready(
        &self,
        context: &GpuContext,
        limits: &MemoryLimits,
        scene: &reda_3d::Scene,
        quality: Quality,
    ) -> Result<(), GpuFailure> {
        if quality.shadows.rays() == 0 || self.meshes.is_traced() {
            return Ok(());
        }
        let (meshes, _) = distinct(scene);
        let trees: BTreeMap<usize, Arc<MeshTree>> = (self.meshes.casting_meshes().into_iter())
            .map(|i| (i, reda_3d::mesh_tree(meshes[i])))
            .collect();
        self.meshes.trace(context, limits, |i| &trees[&i])
    }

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
    /// Writes only the copies' materials.
    pub fn restyle(
        &mut self,
        context: &GpuContext,
        limits: &MemoryLimits,
        scene: &reda_3d::Scene,
        show: &reda_3d::Show,
        selected: &BTreeSet<Uuid>,
    ) -> Result<(), GpuFailure> {
        let shown: Vec<Option<Arc<[SurfaceMaterial]>>> = (scene.meshes.iter())
            .map(|m| show.materials(m, m.object.is_some_and(|o| selected.contains(&o))))
            .collect();
        for (copy, materials) in self.copies.iter_mut().zip(&shown) {
            copy.drawn = materials.is_some();
            copy.translucent =
                (materials.iter().flat_map(|m| m.iter())).any(SurfaceMaterial::is_translucent);
        }
        // One not drawn is clear all over: what isn't seen throws no shadow.
        let clear = |m: &reda_3d::SceneMesh| {
            vec![SurfaceMaterial::unlit(Rgba([0; 4])); m.materials.len()].into()
        };
        let shown: Vec<Arc<[SurfaceMaterial]>> = (shown.into_iter().zip(&scene.meshes))
            .map(|(materials, m)| materials.unwrap_or_else(|| clear(m)))
            .collect();
        let materials: Vec<&[SurfaceMaterial]> = shown.iter().map(AsRef::as_ref).collect();
        self.meshes.set_materials(context, limits, &materials)
    }

    /// The same Scene for another view, which shares the meshes on the GPU and has its own
    /// Show set and selection.
    pub fn again(
        &self,
        context: &GpuContext,
        limits: &MemoryLimits,
    ) -> Result<BoardMeshes, GpuFailure> {
        Ok(BoardMeshes {
            meshes: self.meshes.again(context, limits)?,
            copies: self.copies.clone(),
            bounds: self.bounds,
        })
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
