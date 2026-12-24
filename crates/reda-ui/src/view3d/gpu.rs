//! How the 3D view looks at a board's 3D Scene on the GPU ([`BoardMeshes`], which Board
//! Images draw from too).

use egui::Vec2;
use reda_3d::Bounds3;
use reda_engine::render::gpu::MeshView;

pub use reda_engine::board_meshes::{BoardMeshes, upload};

use super::Orbit;

/// How `orbit` looks at a scene within `bounds` on a view `size` points large: the
/// camera, and the key light from over the viewer's left shoulder, so faces read as the board
/// turns.
pub fn mesh_view(orbit: &Orbit, size: Vec2, bounds: Bounds3) -> MeshView {
    MeshView {
        view_proj: orbit.view_proj(size, bounds),
        light: orbit.camera().light(),
        eye: orbit
            .camera()
            .viewer([f64::from(size.x), f64::from(size.y)]),
    }
}
