//! Using a Library collection of the user's own in place of the built-in one.
//! `library.collection.install`
//! copies and checks the whole file, which takes seconds for a large one, so it is detached
//! from the engine and runs on a thread of its own. The window polls it each frame.

use std::path::{Path, PathBuf};

use reda_engine::command::CommandError;
use reda_engine::library::own_collection;
use serde_json::{Value, json};

use crate::background::Background;
use crate::shell::Shell;

const INSTALL: &str = "library.collection.install";
const REMOVE: &str = "library.collection.remove";

/// The file being copied and checked, and how the last one went.
#[derive(Default)]
pub struct LibraryInstall {
    running: Option<(PathBuf, Background)>,
    /// Why the last file wasn't taken, or the built-in one couldn't be gone back to.
    pub problem: Option<String>,
}

impl LibraryInstall {
    /// The file being copied and checked.
    pub fn file(&self) -> Option<&Path> {
        self.running.as_ref().map(|(file, ..)| file.as_path())
    }
}

impl Shell {
    /// Starts using the Library in the one file `file`, unless another is being checked.
    pub fn install_library_file(&mut self, file: &Path) {
        if self.library_install.running.is_some() {
            return;
        }
        self.library_install.problem = None;
        // The app closes without waiting for it; the last file stays in use.
        let started = Background::start(self, INSTALL, json!({ "file": file }), None);
        match started {
            Ok(run) => self.library_install.running = Some((file.to_owned(), run)),
            Err(e) => self.library_install.problem = Some(e.message),
        }
    }

    /// Called each frame: takes note of a file that is done. Whether one is still being
    /// checked.
    pub fn poll_library_file(&mut self) -> bool {
        if (self.library_install.running.as_ref()).is_some_and(|(_, run)| run.is_finished()) {
            self.wait_library_file();
        }
        self.library_install.running.is_some()
    }

    /// Waits for the file being checked.
    pub fn wait_library_file(&mut self) {
        let Some((_, run)) = self.library_install.running.take() else {
            return;
        };
        match run.wait(self) {
            Ok(out) => self.after_run(INSTALL, &out),
            Err(e) => self.library_install.problem = Some(e.message),
        }
    }

    /// Goes back to the Library collection that ships with REDA.
    pub fn use_built_in_library_file(&mut self) {
        let out: Result<Value, CommandError> = self.run(REMOVE, json!({}));
        self.library_install.problem = out.err().map(|e| e.message);
    }

    /// Whether the user put a Library collection in place of the built-in one.
    pub fn has_own_library_file(&self) -> bool {
        let dirs = self.engine().user_dirs();
        dirs.is_some_and(|dirs| own_collection(dirs).is_file())
    }
}
