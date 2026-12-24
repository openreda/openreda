//! Images Save image… is still drawing. Each runs `view.3d.save_image` detached from the
//! engine, on a thread of its own and a copy of what was on screen as it was asked for, so
//! the view goes on moving meanwhile and the image is of the moment it was asked for.
//! A window that closes waits for them.

use std::thread::JoinHandle;

use reda_engine::Finished;
use reda_engine::command::{CommandError, Registry, Signals, ViewState};
use serde_json::{Value, json};

use super::{View3dState, save_image};
use crate::shell::Shell;
use crate::tr;

/// The images being drawn, in the order they were asked for.
#[derive(Default)]
pub struct Saving {
    running: Vec<JoinHandle<Finished>>,
}

impl Saving {
    /// Starts saving what is on screen with `params`, those of `view.3d.save_image`, waking
    /// the window through `wake` when it is done. An error means nothing was started.
    pub fn start(
        &mut self,
        shell: &mut Shell,
        mut params: Value,
        wake: impl Fn() + Send + 'static,
    ) -> Result<(), CommandError> {
        // The thread knows nothing of tabs.
        if params["document"].is_null()
            && let Some(active) = shell.active_document()
        {
            params["document"] = json!(active.document);
        }
        let mut registry = Registry::new();
        save_image::register(&mut registry);
        let mut view = ViewState::default();
        let on_screen = shell.engine().view().get::<View3dState>();
        view.set(on_screen.cloned().unwrap_or_default());
        let engine = shell.engine();
        let detached = engine.detach_view(registry, view, save_image::COMMAND, params)?;
        let thread = std::thread::Builder::new()
            .name("save-image".into())
            .spawn(move || {
                let done = detached.run(&Signals::default());
                wake();
                done
            })
            .map_err(|e| CommandError::internal(format!("could not start: {e}")))?;
        self.running.push(thread);
        shell.set_note(tr!("save-image-saving"));
        Ok(())
    }

    /// Whether an image is still being drawn.
    pub fn busy(&self) -> bool {
        !self.running.is_empty()
    }

    /// Journals the images that are done, and says in the status bar where they are or why
    /// there is none.
    pub fn poll(&mut self, shell: &mut Shell) {
        let done = (self.running).extract_if(.., |thread| thread.is_finished());
        for thread in done.collect::<Vec<_>>() {
            let outcome = match thread.join() {
                Ok(done) => shell.finish_detached(done),
                Err(_) => Err(CommandError::internal("the image stopped unexpectedly")),
            };
            match outcome {
                Ok(out) => {
                    let path = out["path"].as_str().unwrap_or_default();
                    shell.set_note(tr!("save-image-saved", path = path));
                }
                Err(e) => shell.report(tr!("error-command", error = e.message)),
            }
        }
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        for thread in self.running.drain(..) {
            // Nobody is left to tell; the image is written or the old file stays.
            let _ = thread.join();
        }
    }
}
