//! A Command that takes long, run beside the window: it is detached from the engine
//! ([`Engine::detach`](reda_engine::Engine::detach)) and runs on a thread of its own, so the
//! window keeps drawing its progress with Cancel. Whoever started it asks each frame whether
//! it is done, and then hands its outcome back to the engine.

use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use egui::{Align, Layout, Ui};
use reda_engine::command::{CancelToken, CommandError, Progress, Signals};
use reda_engine::{Detached, Finished};
use serde_json::Value;

use crate::settings::layout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::{tr, widgets};

/// Called whenever a run reports progress or ends, to wake the window.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Wakes the window of `ctx`.
pub fn waker(ctx: &egui::Context) -> Waker {
    let ctx = ctx.clone();
    Arc::new(move || ctx.request_repaint())
}

/// The last progress a run reported.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Step {
    /// From 0 to 1.
    pub fraction: f32,
    pub message: String,
}

struct Reporter {
    step: Mutex<Step>,
    waker: Option<Waker>,
}

impl Progress for Reporter {
    fn report(&self, progress: f64, total: Option<f64>, message: &str) {
        let fraction = match total {
            Some(total) if total > 0.0 => (progress / total).clamp(0.0, 1.0) as f32,
            _ => 0.0,
        };
        if let Ok(mut step) = self.step.lock() {
            *step = Step {
                fraction,
                message: message.to_owned(),
            };
        }
        if let Some(wake) = &self.waker {
            wake();
        }
    }
}

/// A Command that runs on its own thread. One that is dropped is asked to stop, and nobody
/// hears what became of it.
pub struct Background {
    cancel: CancelToken,
    reporter: Arc<Reporter>,
    /// There until its outcome is taken.
    thread: Option<JoinHandle<Finished>>,
}

impl Background {
    /// Starts the Command `id`, which must be one that can be detached.
    pub fn start(
        shell: &Shell,
        id: &str,
        params: Value,
        waker: Option<Waker>,
    ) -> Result<Background, CommandError> {
        let run = shell.engine().detach(id, params)?;
        Background::spawn(run, tr!("background-starting"), CancelToken::new(), waker)
    }

    /// Starts `run`. It says `first` until it reports its progress.
    pub fn spawn(
        run: Detached,
        first: String,
        cancel: CancelToken,
        waker: Option<Waker>,
    ) -> Result<Background, CommandError> {
        let reporter = Arc::new(Reporter {
            step: Mutex::new(Step {
                fraction: 0.0,
                message: first,
            }),
            waker: waker.clone(),
        });
        let signals = Signals::new(cancel.clone()).with_progress(reporter.clone());
        let thread = std::thread::Builder::new()
            .name("background".into())
            .spawn(move || {
                let done = run.run(&signals);
                if let Some(wake) = waker {
                    wake();
                }
                done
            })
            .map_err(|e| CommandError::internal(format!("could not start the run: {e}")))?;
        Ok(Background {
            cancel,
            reporter,
            thread: Some(thread),
        })
    }

    /// The last progress reported.
    pub fn step(&self) -> Step {
        self.reporter
            .step
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    /// Asks the run to stop. It stops at its next step, up to when it starts writing.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Whether Cancel was asked for.
    pub fn cancelling(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Whether the run has ended, so [`wait`](Self::wait) will not block.
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Waits for the run to end, journals it and returns its outcome.
    pub fn wait(mut self, shell: &mut Shell) -> Result<Value, CommandError> {
        match self.thread.take().map(JoinHandle::join) {
            Some(Ok(done)) => shell.finish_detached(done),
            _ => Err(CommandError::internal("the run stopped unexpectedly")),
        }
    }

    /// Draws its progress, named `name`, with what it does now below the bar.
    pub fn show_progress(&self, ui: &mut Ui, name: &str) {
        let step = self.step();
        let t = ui.tokens();
        ui.add(widgets::progress(step.fraction).named(name));
        ui.add_space(t.space.stack);
        ui.horizontal(|ui| {
            // The percentage first, so a long message is cut rather than pushing it out.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let percent = format!("{:.0}%", step.fraction.clamp(0.0, 1.0) * 100.0);
                ui.label(t.ty.numeric_small.rich(percent).color(t.color.text.muted));
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    layout::muted(ui, &step.message);
                });
            });
        });
    }

    /// The Cancel button; whether it was clicked.
    pub fn cancel_button(&self, ui: &mut Ui) -> bool {
        let label = match self.cancelling() {
            true => tr!("output-job-cancelling"),
            false => tr!("dialog-cancel"),
        };
        ui.add_enabled(!self.cancelling(), widgets::button(label))
            .clicked()
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
