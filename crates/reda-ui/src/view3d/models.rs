//! Loading the embedded Models a 3D view draws: each Model
//! Body's Model is meshed once for each way it is used and kept in a [`ModelCache`], shared by every 3D
//! job of the session. The cache keeps only the Models still placed
//! ([`ModelCache::retain`]), so replacing a Model does not leave the old one's meshes
//! behind.
//!
//! The STEP text is found (`Engine::model_reader`: from the session's attached Models or a
//! Library's or the Project's `models/`) and meshed on the job's thread
//! ([`ModelLoad::load`]), off the UI thread like the Scene itself, so a slow disk never
//! holds up a switch to 3D. A board's canvas and a Footprint editor's 3D view load
//! them the same way.
//!
//! The meshes themselves come from the user's [`MeshCache`], which Board Images use too. Those
//! it hasn't are made on a few threads, and what is ready is shown meanwhile
//! ([`ModelLoad::load`]).

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use reda_3d::{Early, Input, MeshCache, Model, Models};
use reda_engine::appearance::LookCache;
use reda_engine::model::{Body, ModelUse, PcbDocument, Side};

/// Meshed Models by what they are used as, and what Parts print on them. Cheap to clone:
/// the clones share one cache.
#[derive(Clone, Debug, Default)]
pub struct ModelCache {
    meshed: Arc<Mutex<HashMap<ModelUse, Arc<Model>>>>,
    looks: LookCache,
}

/// Finds the STEP text or the record with a hash.
type FindText = Box<dyn Fn(&str) -> Option<Arc<[u8]>> + Send>;

/// What a job needs to draw some Models: those already meshed, and where to find the STEP
/// text of the rest, to read and mesh on the job's thread. The default draws none.
#[derive(Default)]
pub struct ModelLoad {
    cache: ModelCache,
    /// Held from [`ModelCache::prepare`] on, so pruning the cache meanwhile loses none.
    meshed: Vec<(ModelUse, Arc<Model>)>,
    /// One thread at a time reads files, which gains nothing from more.
    text: Option<Mutex<FindText>>,
    meshes: MeshCache,
    /// The side of the board that is looked at: its Models are loaded first.
    pub first: Option<Side>,
}

/// How long what is ready waits for more before it is shown.
const SHOWN_EVERY: Duration = Duration::from_millis(250);

/// The most threads that read and mesh Models: the rest of the computer stays the user's.
const THREADS: usize = 4;

/// The Models `bodies` place, as they use them.
pub fn wanted<'a>(bodies: impl IntoIterator<Item = &'a Body>) -> BTreeSet<ModelUse> {
    (bodies.into_iter()).filter_map(Body::uses).collect()
}

/// The Models the Footprints of board `pcb` place, each in the configuration and finish its
/// Component chose.
pub fn wanted_on_board(pcb: &PcbDocument) -> BTreeSet<ModelUse> {
    (pcb.footprints())
        .filter_map(|i| Some((i, pcb.footprint_copy(i.footprint)?)))
        .flat_map(|(i, copy)| i.appearance.models(&copy.footprint))
        .collect()
}

impl ModelCache {
    /// Gets ready to draw `wanted`: the job takes the STEP text of each not yet meshed
    /// from `text` (a Model no one has draws nothing, and says so), and its meshes from
    /// `meshes`.
    pub fn prepare(
        &self,
        wanted: &BTreeSet<ModelUse>,
        text: impl Fn(&str) -> Option<Arc<[u8]>> + Send + 'static,
        meshes: MeshCache,
    ) -> ModelLoad {
        let meshed = self.with(|m| {
            (wanted.iter())
                .filter_map(|h| Some((h.clone(), m.get(h)?.clone())))
                .collect()
        });
        ModelLoad {
            cache: self.clone(),
            meshed,
            text: Some(Mutex::new(Box::new(text))),
            meshes,
            first: None,
        }
    }

    /// Forgets every Model but those of `keep`: the Models still placed.
    pub fn retain(&self, keep: &BTreeSet<ModelUse>) {
        self.with(|m| m.retain(|what, _| keep.contains(what)));
        self.looks.retain(keep);
    }

    /// How many Models are meshed and kept.
    pub fn len(&self) -> usize {
        self.with(|m| m.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `model` meshed, when it has been.
    pub fn get(&self, model: &ModelUse) -> Option<Arc<Model>> {
        self.with(|m| m.get(model).cloned())
    }

    fn with<T>(&self, f: impl FnOnce(&mut HashMap<ModelUse, Arc<Model>>) -> T) -> T {
        f(&mut self.meshed.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl ModelLoad {
    /// Reads and meshes the Models of `wanted` not meshed yet, in that order, keeps them in the
    /// cache, and returns every one. One that can't be had or read is there too, with what is
    /// wrong ([`Model::fault`]); a text that is not STEP is kept in the cache as such, so it
    /// is not read again, while one no one has is looked for again the next time.
    ///
    /// While it goes on, `early` gets those there are, every quarter of a second at most. Once
    /// it says that no one waits for the rest, nothing more is begun and the answer is `None`;
    /// what was made is kept.
    pub fn load(
        &self,
        wanted: &[ModelUse],
        early: &mut dyn FnMut(&Models) -> bool,
    ) -> Option<Models> {
        let mut models = Models::default();
        for (what, model) in &self.meshed {
            if wanted.contains(what) {
                models.insert(what.clone(), model.clone());
            }
        }
        let Some(text) = &self.text else {
            return Some(models);
        };
        let left: Vec<&ModelUse> = (wanted.iter())
            .filter(|what| models.get(what).is_none())
            .collect();
        let find = |hash: &str| (text.lock().unwrap_or_else(PoisonError::into_inner))(hash);
        let (next, stop) = (AtomicUsize::new(0), AtomicBool::new(false));
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2);
        std::thread::scope(|scope| {
            let (send, made) = channel();
            for _ in 0..threads.clamp(1, THREADS).min(left.len()) {
                let send = send.clone();
                let (left, find, next, stop) = (&left, &find, &next, &stop);
                scope.spawn(move || {
                    while !stop.load(Ordering::Relaxed)
                        && let Some(what) = left.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        // The other end only goes when no one waits for it.
                        let _ = send.send(((*what).clone(), self.one(what, find)));
                    }
                });
            }
            drop(send);
            let mut shown = Instant::now();
            let mut news = true;
            loop {
                match made.recv_timeout(SHOWN_EVERY.saturating_sub(shown.elapsed())) {
                    Ok((what, model)) => {
                        models.insert(what, model);
                        news = true;
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return Some(models),
                }
                if shown.elapsed() >= SHOWN_EVERY {
                    // Asked even with nothing new: a newer job may wait.
                    if news && !early(&models) {
                        stop.store(true, Ordering::Relaxed);
                        return None;
                    }
                    news = false;
                    shown = Instant::now();
                }
            }
        })
    }

    /// `what`, meshed now unless another job has meanwhile.
    fn one(&self, what: &ModelUse, find: &dyn Fn(&str) -> Option<Arc<[u8]>>) -> Arc<Model> {
        if let Some(model) = self.cache.get(what) {
            return model;
        }
        let model = Arc::new(Model::load(&self.meshes, what, find));
        if model.fault != Some(reda_3d::Fault::NotFound) {
            self.cache.with(|m| m.insert(what.clone(), model.clone()));
        }
        model
    }

    /// The input of a view of the board `pcb` with its Models, each in its Part's print and
    /// finishes; `early` gets it with those there are while the rest load.
    pub fn dress(&self, input: Input, pcb: &PcbDocument, early: &mut Early<'_>) -> Option<Input> {
        let dressed = |input: Input| match &self.text {
            Some(text) => {
                let text = text.lock().unwrap_or_else(PoisonError::into_inner);
                reda_engine::appearance::dress(input, pcb, &**text, &self.cache.looks).0
            }
            None => input,
        };
        let models = self.load(&self.in_order(&input), &mut |models| {
            let mut input = dressed(input.clone().with_models(models.clone()));
            // Whether a print is lost is known with the last Model.
            input.dressed.lost.clear();
            early(input)
        })?;
        Some(dressed(input.with_models(models)))
    }

    /// The Models `input` places: those on the side looked at first, the ones placed most often
    /// at the head, then the rest.
    fn in_order(&self, input: &Input) -> Vec<ModelUse> {
        let mut seen: HashMap<&ModelUse, (bool, usize)> = HashMap::new();
        for placed in &input.board.footprints {
            for model in placed.bodies.iter().filter_map(|b| b.model()) {
                let (first, times) = seen.entry(model).or_default();
                *first |= self.first == Some(placed.side);
                *times += 1;
            }
        }
        let mut all: Vec<ModelUse> = input.wanted_models().into_iter().collect();
        // Stable, so equal ones keep their order from run to run.
        all.sort_by_key(|m| std::cmp::Reverse(seen.get(m).copied().unwrap_or_default()));
        all
    }
}
