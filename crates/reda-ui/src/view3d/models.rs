//! Loading the embedded Models a 3D view draws: each Model
//! Body's Model is meshed once per hash and kept in a [`ModelCache`], shared by every 3D
//! job of the session. The cache keeps only the Models still placed
//! ([`ModelCache::retain`]), so replacing a Model does not leave the old one's meshes
//! behind.
//!
//! The STEP text is found (`Engine::model_reader`: from the session's attached Models or a
//! Library's or the Project's `models/`) and meshed on the job's thread
//! ([`ModelLoad::load`]), off the UI thread like the Scene itself, so a slow disk never
//! holds up a switch to 3D. A board's canvas and a Footprint editor's 3D view load
//! them the same way.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use reda_3d::{Model, Models};
use reda_engine::model::{Body, ModelHash, PcbDocument};

/// Meshed Models by hash. Cheap to clone: the clones share one cache.
#[derive(Clone, Debug, Default)]
pub struct ModelCache(Arc<Mutex<HashMap<ModelHash, Arc<Model>>>>);

/// Finds the STEP text of a Model by hash.
type FindText = Box<dyn Fn(&str) -> Option<Arc<[u8]>> + Send>;

/// What a job needs to draw some Models: those already meshed, and where to find the STEP
/// text of the rest, to read and mesh on the job's thread. The default draws none.
#[derive(Default)]
pub struct ModelLoad {
    cache: ModelCache,
    /// Held from [`ModelCache::prepare`] on, so pruning the cache meanwhile loses none.
    meshed: Vec<(ModelHash, Arc<Model>)>,
    text: Option<FindText>,
}

/// The Models `bodies` place, by hash.
pub fn wanted<'a>(bodies: impl IntoIterator<Item = &'a Body>) -> BTreeSet<ModelHash> {
    (bodies.into_iter())
        .filter_map(Body::model)
        .cloned()
        .collect()
}

/// The Models the Footprints of board `pcb` place: those of its part table, which holds
/// every placed Footprint's copy.
pub fn wanted_on_board(pcb: &PcbDocument) -> BTreeSet<ModelHash> {
    wanted(pcb.footprint_copies().flat_map(|c| &c.footprint.bodies))
}

impl ModelCache {
    /// Gets ready to draw `wanted`: the job takes the STEP text of each not yet meshed
    /// from `text` (a Model no one has is left out, and draws nothing).
    pub fn prepare(
        &self,
        wanted: &BTreeSet<ModelHash>,
        text: impl Fn(&str) -> Option<Arc<[u8]>> + Send + 'static,
    ) -> ModelLoad {
        let meshed = self.with(|m| {
            (wanted.iter())
                .filter_map(|h| Some((h.clone(), m.get(h.as_str())?.clone())))
                .collect()
        });
        ModelLoad {
            cache: self.clone(),
            meshed,
            text: Some(Box::new(text)),
        }
    }

    /// Forgets every Model but those of `keep`: the Models still placed.
    pub fn retain(&self, keep: &BTreeSet<ModelHash>) {
        self.with(|m| m.retain(|hash, _| keep.contains(hash)));
    }

    /// How many Models are meshed and kept.
    pub fn len(&self) -> usize {
        self.with(|m| m.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The meshed Model `hash`, when it has been meshed.
    pub fn get(&self, hash: &str) -> Option<Arc<Model>> {
        self.with(|m| m.get(hash).cloned())
    }

    fn with<T>(&self, f: impl FnOnce(&mut HashMap<ModelHash, Arc<Model>>) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl ModelLoad {
    /// Reads and meshes the Models not meshed yet, keeps them in the cache, and returns
    /// every Model of `wanted` there is. A text that is not STEP is kept as a Model that draws
    /// nothing, so it is not read again.
    pub fn load(self, wanted: &BTreeSet<ModelHash>) -> Models {
        let mut models = Models::default();
        for (hash, model) in self.meshed {
            if wanted.contains(&hash) {
                models.insert(hash, model);
            }
        }
        let Some(text) = self.text else {
            return models;
        };
        for hash in wanted {
            if models.get(hash).is_some() {
                continue;
            }
            // Another job may have meshed it meanwhile.
            let model = match self.cache.get(hash) {
                Some(model) => model,
                None => {
                    let Some(text) = text(hash) else {
                        continue;
                    };
                    let model = Arc::new(Model::from_step(&text).unwrap_or_default());
                    self.cache.with(|m| m.insert(hash.clone(), model.clone()));
                    model
                }
            };
            models.insert(hash.clone(), model);
        }
        models
    }
}
