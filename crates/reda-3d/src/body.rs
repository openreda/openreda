//! Extruded Bodies as meshes: that of their native construction ([`crate::extrusion`]), so
//! the 3D view and a STEP file come from the same solid.
//! [`Placed`](crate::Placed) puts them on the
//! board.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use reda_model::geom::Nm;
use reda_model::{BodyOutline, ExtrudedBody};

use crate::native::{NativeModel, extrusion};
use crate::scene::Mesh;

/// What the mesh follows from: a Body's Material is only its finish, and where its bottom is
/// only its placement.
type Shape = (BodyOutline, Nm);
/// A mesh, or why there is none.
type Made = Result<Arc<Mesh>, String>;

/// The mesh of `body` in its construction's own coordinates, which
/// [`offset`](reda_package::extrusion::offset) places, or why its outline makes no solid.
/// Bodies of one shape share theirs, as a board has many of each.
pub(crate) fn extruded(body: &ExtrudedBody) -> Made {
    /// The most shapes remembered.
    const MOST: usize = 10_000;
    static MADE: LazyLock<Mutex<HashMap<Shape, Made>>> = LazyLock::new(Mutex::default);
    let made = || MADE.lock().unwrap_or_else(PoisonError::into_inner);
    let shape = (body.outline.clone(), body.top - body.bottom);
    if let Some(mesh) = made().get(&shape) {
        return mesh.clone();
    }
    let mesh = make(body);
    let mut made = made();
    if made.len() >= MOST {
        made.clear();
    }
    made.insert(shape, mesh.clone());
    mesh
}

fn make(body: &ExtrudedBody) -> Made {
    let package = extrusion(body)?;
    let configuration = (package.configuration(None)).map_err(|issue| issue.message)?;
    let model = NativeModel::of(&package, configuration, None);
    let part = model.parts.first().ok_or("nothing of it can be drawn")?;
    Ok(part.mesh.clone())
}
