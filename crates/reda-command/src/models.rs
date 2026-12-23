//! The embedded Models a session has at hand.
//!
//! A Model lives on disk as `models/<hash>.stpz` in a Library or Project, but between
//! attaching it and saving it lives only here: `library.footprint.body.add_model` keeps
//! the text it read, and saving an element or the Project writes every Model its Bodies
//! name from here when the folder lacks it. Placing a Footprint keeps its Models here
//! too, so the Project's `models/` gets them on save even if the Library changes first.
//! Each entry also caches what meshing the Model found ([`ModelInfo`]), so checks and
//! heights mesh a Model once per session, and, once an aid has needed them, the points
//! its mesh draws ([`Models::points`]), so seating a turned Model again does not mesh it
//! again.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use reda_model::ModelInfo;

/// Model texts and what is known of them, by hash. Clones share one store, so a
/// [`crate::PartSource`] made for one Command run can add to the session's.
#[derive(Clone, Default)]
pub struct Models(Arc<Mutex<BTreeMap<String, Held>>>);

#[derive(Clone, Default)]
struct Held {
    text: Option<Arc<[u8]>>,
    info: Option<ModelInfo>,
    points: Option<Points>,
}

/// Every point a Model's mesh draws, in mm in the Model's own coordinates.
pub type Points = Arc<[[f64; 3]]>;

impl Models {
    fn with<T>(&self, f: impl FnOnce(&mut BTreeMap<String, Held>) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Keeps the STEP text of Model `hash` (uncompressed, as given).
    pub fn keep_text(&self, hash: &str, text: Arc<[u8]>) {
        self.with(|m| m.entry(hash.to_owned()).or_default().text = Some(text));
    }

    /// Keeps what meshing Model `hash` found.
    pub fn keep_info(&self, hash: &str, info: ModelInfo) {
        self.with(|m| m.entry(hash.to_owned()).or_default().info = Some(info));
    }

    /// Keeps the points Model `hash`'s mesh draws.
    pub fn keep_points(&self, hash: &str, points: Points) {
        self.with(|m| m.entry(hash.to_owned()).or_default().points = Some(points));
    }

    /// The points Model `hash`'s mesh draws, if kept.
    pub fn points(&self, hash: &str) -> Option<Points> {
        self.with(|m| m.get(hash).and_then(|h| h.points.clone()))
    }

    /// The STEP text of Model `hash`, if kept.
    pub fn text(&self, hash: &str) -> Option<Arc<[u8]>> {
        self.with(|m| m.get(hash).and_then(|h| h.text.clone()))
    }

    /// What is known of Model `hash`, if it has been meshed.
    pub fn info(&self, hash: &str) -> Option<ModelInfo> {
        self.with(|m| m.get(hash).and_then(|h| h.info))
    }
}

impl fmt::Debug for Models {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hashes: Vec<String> = self.with(|m| m.keys().cloned().collect());
        f.debug_tuple("Models").field(&hashes).finish()
    }
}
