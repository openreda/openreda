//! The display meshes of Models, each made once.
//!
//! A mesh is kept under a [`Key`]: a digest of everything it is made from, the versions of what
//! makes it included, and nothing that only colours or places it. So two placements, two
//! finishes of a package and two Projects share one, in memory (the same [`Arc`], which goes to
//! the GPU once) and on disk. While anything still draws it, it is found in memory. After that
//! it is read back from the user's cache folder, or made anew when it isn't there, is damaged or
//! belongs to another version. Nothing but time is lost with the folder: a cache that can't be
//! read or written only means that meshes are made again.
//!
//! Whoever asks for a mesh another thread is making waits for that one.

mod entry;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};

use reda_model::Uuid;
use reda_package::sha256_hex;
use reda_render::Rgba;

pub use crate::disk::Stored;

use crate::disk;
use crate::proofs::Proofs;
use crate::scene::Mesh;

/// Goes into every key, and up whenever the meshes made from the same geometry change: the
/// reader, the subdivision or the way regions split them.
const GENERATOR: u32 = 1;

/// What a mesh is made from, digested.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key(String);

impl Key {
    /// The key of what `kind` of mesher makes of `inputs`.
    pub(crate) fn of(kind: &str, inputs: &[&[u8]]) -> Key {
        let mut all = format!("reda mesh {GENERATOR}.{} {kind}", entry::VERSION).into_bytes();
        for input in inputs {
            // The length keeps two inputs from running into each other.
            all.extend((input.len() as u64).to_le_bytes());
            all.extend(*input);
        }
        Key(sha256_hex(&all))
    }

    /// Its name on disk, in hexadecimal.
    pub fn name(&self) -> &str {
        &self.0
    }
}

/// Which of the meshes made together one is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// A surface region of a native solid.
    Region(Uuid),
    /// What a STEP file has in one colour, or in none.
    Colour(Option<Rgba>),
}

/// The meshes made from one key.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Made {
    pub meshes: Vec<(Part, Arc<Mesh>)>,
    /// What of it can't be drawn: the first thing, and how many there are.
    pub undrawn: Option<(String, u32)>,
}

/// [`Made`] for as long as someone draws it.
struct Kept {
    meshes: Vec<(Part, Weak<Mesh>)>,
    undrawn: Option<(String, u32)>,
}

impl Kept {
    fn of(made: &Made) -> Kept {
        Kept {
            meshes: (made.meshes.iter())
                .map(|(part, mesh)| (*part, Arc::downgrade(mesh)))
                .collect(),
            undrawn: made.undrawn.clone(),
        }
    }

    fn get(&self) -> Option<Made> {
        let meshes = (self.meshes.iter())
            .map(|(part, mesh)| Some((*part, mesh.upgrade()?)))
            .collect::<Option<_>>()?;
        Some(Made {
            meshes,
            undrawn: self.undrawn.clone(),
        })
    }
}

/// How often a [`MeshCache`] did what since it was opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Found in memory, or made by another thread meanwhile.
    pub shared: u64,
    /// Read from disk.
    pub read: u64,
    /// Made from the geometry.
    pub made: u64,
    /// Entries on disk that were damaged or stale, and so removed.
    pub refused: u64,
}

#[derive(Default)]
struct Counters {
    shared: AtomicU64,
    read: AtomicU64,
    made: AtomicU64,
    refused: AtomicU64,
}

/// The display meshes of one cache folder, and the proofs of the shapes they are made from.
/// Cheap to clone: the clones are one cache.
#[derive(Clone, Default)]
pub struct MeshCache(Arc<Shared>, Proofs);

#[derive(Default)]
struct Shared {
    known: Mutex<Known>,
    /// A mesh was made, or given up.
    done: Condvar,
    disk: Option<disk::Folder>,
    counts: Counters,
}

#[derive(Default)]
struct Known {
    kept: HashMap<Key, Kept>,
    /// Being read or made by some thread.
    making: HashSet<Key>,
}

/// One cache for each folder in use, however many editors and jobs of the process use it.
static OPEN: Mutex<Vec<(PathBuf, Weak<Shared>)>> = Mutex::new(Vec::new());

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl std::fmt::Debug for MeshCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (f.debug_struct("MeshCache"))
            .field("folder", &self.0.disk.as_ref().map(disk::Folder::path))
            .field("counts", &self.counts())
            .finish()
    }
}

/// Takes a key out of the ones being made however the making ends, a panic included.
struct Making<'a> {
    shared: &'a Shared,
    key: &'a Key,
}

impl Drop for Making<'_> {
    fn drop(&mut self) {
        locked(&self.shared.known).making.remove(self.key);
        self.shared.done.notify_all();
    }
}

impl MeshCache {
    /// The cache of the folder `path`, which needn't exist yet, holding `limit` bytes at most:
    /// the one already open in this process, if any, with the new limit.
    pub fn on_disk(path: &Path, limit: u64) -> MeshCache {
        let mut open = locked(&OPEN);
        open.retain(|(_, cache)| cache.strong_count() > 0);
        let found = (open.iter())
            .find(|(p, _)| p == path)
            .and_then(|(_, cache)| cache.upgrade());
        if let Some(shared) = found {
            if let Some(disk) = &shared.disk {
                disk.set_limit(limit);
            }
            return MeshCache(shared, Proofs::default());
        }
        let shared = Arc::new(Shared {
            disk: Some(disk::Folder::new(path, "mesh", Some(limit))),
            ..Shared::default()
        });
        open.push((path.to_owned(), Arc::downgrade(&shared)));
        MeshCache(shared, Proofs::default())
    }

    /// It with these proofs: a package they have isn't proved again to be drawn.
    pub fn with_proofs(self, proofs: Proofs) -> MeshCache {
        MeshCache(self.0, proofs)
    }

    pub fn proofs(&self) -> &Proofs {
        &self.1
    }

    pub fn counts(&self) -> Counts {
        let c = &self.0.counts;
        Counts {
            shared: c.shared.load(Ordering::Relaxed),
            read: c.read.load(Ordering::Relaxed),
            made: c.made.load(Ordering::Relaxed),
            refused: c.refused.load(Ordering::Relaxed),
        }
    }

    /// What is on disk now; nothing for a cache in memory alone.
    pub fn stored(&self) -> Stored {
        (self.0.disk.as_ref()).map_or_else(Stored::default, disk::Folder::stored)
    }

    /// Removes every entry on disk and says what that was. What is drawn stays in memory.
    pub fn clear(&self) -> std::io::Result<Stored> {
        match &self.0.disk {
            Some(disk) => disk.clear(),
            None => Ok(Stored::default()),
        }
    }

    /// The meshes of `key`: those someone draws, those on disk, or else what `make` makes.
    /// `None`, and nothing kept, when it can't.
    pub(crate) fn get(&self, key: &Key, make: impl FnOnce() -> Option<Made>) -> Option<Made> {
        let shared = &*self.0;
        let mut known = locked(&shared.known);
        loop {
            if let Some(made) = known.kept.get(key).and_then(Kept::get) {
                shared.counts.shared.fetch_add(1, Ordering::Relaxed);
                return Some(made);
            }
            if known.making.insert(key.clone()) {
                break;
            }
            known = (shared.done.wait(known)).unwrap_or_else(PoisonError::into_inner);
        }
        drop(known);
        let making = Making { shared, key };
        let made = self.read(key).or_else(|| {
            let made = make()?;
            shared.counts.made.fetch_add(1, Ordering::Relaxed);
            if let Some(disk) = &shared.disk {
                disk.write(key.name(), &entry::written(key, &made));
            }
            Some(made)
        });
        if let Some(made) = &made {
            let mut known = locked(&shared.known);
            // Those no one draws any more go as new ones come.
            (known.kept).retain(|_, k| k.meshes.iter().all(|(_, m)| m.strong_count() > 0));
            known.kept.insert(key.clone(), Kept::of(made));
        }
        drop(making);
        made
    }

    /// `key`'s entry on disk, if there is a sound one. One that isn't is removed.
    fn read(&self, key: &Key) -> Option<Made> {
        let disk = self.0.disk.as_ref()?;
        let bytes = disk.read(key.name())?;
        match entry::read(key, &bytes) {
            Some(made) => {
                self.0.counts.read.fetch_add(1, Ordering::Relaxed);
                Some(made)
            }
            None => {
                self.0.counts.refused.fetch_add(1, Ordering::Relaxed);
                disk.remove(key.name());
                None
            }
        }
    }
}
