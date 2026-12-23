//! How the files REDA writes for itself reach the disk.
//!
//! `view.json`, `state.json`, `preferences.toml` and the Zone fill caches are written as a
//! side effect of using the app, so their writes must not make the window wait for a slow
//! disk. A front end with a window hands the [`crate::Session`] a [`FileWriter`] that
//! writes on a thread of its own; without one (the CLI, most tests) a write is done when
//! it returns. `reda_engine::fs` reads and writes through [`Files`].

use std::fmt;
use std::path::Path;
use std::sync::Arc;

/// Writes files later, on another thread.
pub trait FileWriter: fmt::Debug + Send + Sync {
    /// Takes `bytes` as the newest content of `path`, to be written through a temp file
    /// and a rename. Content of `path` still waiting to be written is dropped for it.
    fn write(&self, path: &Path, bytes: Vec<u8>);

    /// The newest content of `path` that is not on disk yet, if any.
    fn unwritten(&self, path: &Path) -> Option<Arc<[u8]>>;
}

/// The [`FileWriter`] in use, if any. It is a means, not a value: any two are equal.
#[derive(Clone, Debug, Default)]
pub struct Files(Option<Arc<dyn FileWriter>>);

impl Files {
    pub fn new(writer: Arc<dyn FileWriter>) -> Files {
        Files(Some(writer))
    }

    pub fn writer(&self) -> Option<&dyn FileWriter> {
        self.0.as_deref()
    }
}

impl PartialEq for Files {
    fn eq(&self, _: &Files) -> bool {
        true
    }
}

impl Eq for Files {}
