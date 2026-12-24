//! The embedded Models a session has at hand.
//!
//! A Model lives on disk as `models/<hash>.stpz` in a Library or Project, but between
//! attaching it and saving it lives only here: `library.footprint.body.add_model` keeps
//! the text it read, and saving an element or the Project writes every Model its Bodies
//! name from here when the folder lacks it. A native Model's records wait here the same
//! way, each by its own hash. Placing a Footprint keeps its Models here
//! too, so the Project's `models/` gets them on save even if the Library changes first.
//! Each entry also caches what meshing the Model found ([`ModelInfo`]), so checks and
//! heights mesh a Model once per session, and, once an aid has needed them, the points
//! its mesh draws ([`Models::points`]), so seating a turned Model again does not mesh it
//! again.

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use reda_model::look::ModelParts;
use reda_model::{ModelHash, ModelInfo, ModelUse};

/// Model texts and what is known of them, by hash. Clones share one store, so a
/// [`crate::PartSource`] made for one Command run can add to the session's.
#[derive(Clone, Default)]
pub struct Models(Arc<Mutex<Held>>);

#[derive(Default)]
struct Held {
    /// By hash: STEP text, and each record of a native Model.
    texts: BTreeMap<String, Arc<[u8]>>,
    known: BTreeMap<ModelUse, Known>,
    /// What native Models physically are, by hash.
    parts: BTreeMap<ModelHash, ModelParts>,
}

#[derive(Default)]
struct Known {
    info: Option<ModelInfo>,
    points: Option<Points>,
    contacts: Option<Contacts>,
}

/// Every point a Model's mesh draws, in mm in the Model's own coordinates.
pub type Points = Arc<[[f64; 3]]>;

/// The contacts of a native Model, as the crate that measures them keeps them.
pub type Contacts = Arc<dyn Any + Send + Sync>;

impl Models {
    fn with<T>(&self, f: impl FnOnce(&mut Held) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Keeps the bytes of Model `hash` (STEP text, uncompressed, as given), or of one
    /// record of a native Model.
    pub fn keep_text(&self, hash: &str, text: Arc<[u8]>) {
        self.with(|m| m.texts.insert(hash.to_owned(), text));
    }

    /// Keeps what was found out about `model`.
    pub fn keep_info(&self, model: &ModelUse, info: ModelInfo) {
        self.with(|m| m.known.entry(model.clone()).or_default().info = Some(info));
    }

    /// Keeps the points `model`'s mesh draws.
    pub fn keep_points(&self, model: &ModelUse, points: Points) {
        self.with(|m| m.known.entry(model.clone()).or_default().points = Some(points));
    }

    /// The points `model`'s mesh draws, if kept.
    pub fn points(&self, model: &ModelUse) -> Option<Points> {
        self.with(|m| m.known.get(model).and_then(|k| k.points.clone()))
    }

    /// Keeps the contacts of `model`.
    pub fn keep_contacts(&self, model: &ModelUse, contacts: Contacts) {
        self.with(|m| m.known.entry(model.clone()).or_default().contacts = Some(contacts));
    }

    /// The contacts of `model`, if kept.
    pub fn contacts(&self, model: &ModelUse) -> Option<Contacts> {
        self.with(|m| m.known.get(model).and_then(|k| k.contacts.clone()))
    }

    /// Keeps what `model` physically is.
    pub fn keep_parts(&self, model: &ModelHash, parts: ModelParts) {
        self.with(|m| m.parts.insert(model.clone(), parts));
    }

    /// What `model` physically is, if kept.
    pub fn parts(&self, model: &ModelHash) -> Option<ModelParts> {
        self.with(|m| m.parts.get(model).cloned())
    }

    /// The bytes of Model or record `hash`, if kept.
    pub fn text(&self, hash: &str) -> Option<Arc<[u8]>> {
        self.with(|m| m.texts.get(hash).cloned())
    }

    /// What is known of `model`, if it has been worked out.
    pub fn info(&self, model: &ModelUse) -> Option<ModelInfo> {
        self.with(|m| m.known.get(model).and_then(|k| k.info))
    }
}

impl fmt::Debug for Models {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hashes: Vec<String> = self.with(|m| m.texts.keys().cloned().collect());
        f.debug_tuple("Models").field(&hashes).finish()
    }
}
