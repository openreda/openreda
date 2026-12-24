//! Measuring the Models of an open Footprint away from the window. The first time, that
//! proves a native Model's shape, which takes seconds for a wound inductor.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use reda_engine::model::{Footprint, ModelUse};

use super::Shell;

/// How long the window waits for a Model, so that a simple one shows at once.
const PATIENCE: Duration = Duration::from_millis(100);

/// The Models asked for: whoever measures one ends its channel when it is done. `None` for
/// one that is.
#[derive(Default)]
pub(super) struct Measuring(BTreeMap<ModelUse, Option<Receiver<()>>>);

impl Shell {
    /// Whether every Model of `footprint` is measured, or known to be missing. Those that
    /// aren't are measured on threads, which wake the window of `ctx`.
    pub(crate) fn models_measured(&mut self, ctx: &egui::Context, footprint: &Footprint) -> bool {
        let mut all = true;
        for model in footprint.bodies.iter().filter_map(|body| body.uses()) {
            if !self.measuring.0.contains_key(&model) {
                let started = self.engine.measurer(&model).and_then(|measure| {
                    let (tx, rx) = channel();
                    let ctx = ctx.clone();
                    let work = move || {
                        measure();
                        drop(tx);
                        ctx.request_repaint();
                    };
                    let thread = std::thread::Builder::new().name("measure-model".into());
                    thread.spawn(work).ok()?;
                    let still = rx.recv_timeout(PATIENCE) == Err(RecvTimeoutError::Timeout);
                    still.then_some(rx)
                });
                self.measuring.0.insert(model.clone(), started);
            }
            let Some(slot) = self.measuring.0.get_mut(&model) else {
                continue;
            };
            slot.take_if(|rx| rx.try_recv() == Err(std::sync::mpsc::TryRecvError::Disconnected));
            all &= slot.is_none();
        }
        all
    }
}
