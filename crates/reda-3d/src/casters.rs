//! The trees shadows are traced through ([`MeshTree`]), one per mesh that casts, kept as long
//! as the mesh: a mesh shared by many placed copies, by a rebuild or by several views has its
//! tree made once. The [`Worker`](crate::Worker) makes them right after a build, so drawing
//! finds them ready.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use reda_render::MeshTree;

use crate::scene::{Mesh, Scene};

/// Every tree made, by its mesh's address: the weak handle keeps the address from being
/// given to another mesh.
type Kept = Option<HashMap<usize, (Weak<Mesh>, Arc<MeshTree>)>>;

static TREES: Mutex<Kept> = Mutex::new(None);

fn kept() -> MutexGuard<'static, Kept> {
    TREES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn address(mesh: &Arc<Mesh>) -> usize {
    Arc::as_ptr(mesh) as usize
}

/// The tree of `mesh`, made now unless it was before.
pub fn mesh_tree(mesh: &Arc<Mesh>) -> Arc<MeshTree> {
    let found = |kept: &Kept| Some((kept.as_ref()?.get(&address(mesh))?).1.clone());
    if let Some(tree) = found(&kept()) {
        return tree;
    }
    // Not under the lock: a large mesh takes a while, and a canvas may be asking for others.
    let tree = MeshTree::new(&mesh.positions, &mesh.indices, &mesh.regions);
    let mut kept = kept();
    let trees = kept.get_or_insert_default();
    let entry = (Arc::downgrade(mesh), Arc::new(tree));
    trees.entry(address(mesh)).or_insert(entry).1.clone()
}

/// Makes the trees of everything in `scene` that casts, and drops those of meshes that are
/// gone.
pub fn warm(scene: &Scene) {
    for mesh in scene.meshes.iter().filter(|m| m.source.casts()) {
        mesh_tree(&mesh.mesh);
    }
    if let Some(trees) = kept().as_mut() {
        trees.retain(|_, (mesh, _)| mesh.strong_count() > 0);
    }
}
