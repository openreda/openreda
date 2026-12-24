//! The user's cache of display meshes ([`reda_3d::MeshCache`]): the one way the 3D view, Board Images and
//! `app.mesh_cache.clear` come to it, in the user's cache folder and within the Preference
//! `pcb.view3d.mesh_cache`. The proofs of the shapes are beside them.

use std::sync::OnceLock;

use reda_3d::{MeshCache, Proofs};
use reda_command::UserDirs;

/// The meshes of the user of `dirs`, however many editors and jobs ask. Without a user, those
/// of this process, in memory alone.
pub fn mesh_cache(dirs: Option<&UserDirs>) -> MeshCache {
    static MEMORY: OnceLock<MeshCache> = OnceLock::new();
    match dirs {
        Some(dirs) => {
            let limit = crate::preferences::current(Some(dirs)).pcb.view3d;
            let meshes = MeshCache::on_disk(&dirs.cache.join("meshes"), limit.mesh_cache_bytes());
            meshes.with_proofs(proofs(Some(dirs)))
        }
        None => MEMORY.get_or_init(MeshCache::default).clone(),
    }
}

/// The proofs of the shapes the user of `dirs` has opened, resolved or drawn.
pub fn proofs(dirs: Option<&UserDirs>) -> Proofs {
    dirs.map_or_else(Proofs::default, |dirs| {
        Proofs::in_cache(&dirs.cache.join("proofs"))
    })
}
