//! The Tuning Tool's side of the Shell: its clicks and moves, its keys and aim after their
//! Commands run, and the pattern in flight laid again when what it was laid from changes.

use super::*;
use crate::pcb::tuning_commands::{AimParams, TuningCommand};

impl Shell {
    pub fn tuner(&self) -> &pcb::Tuner {
        &self.tuner
    }

    pub fn tuner_mut(&mut self) -> &mut pcb::Tuner {
        &mut self.tuner
    }

    /// A click at the board point `at` while tuning.
    pub fn tuning_click(&mut self, at: Point) {
        self.with_tuner(|t, shell| t.click(shell, at));
    }

    /// The cursor moved to the board point `at` while tuning.
    pub fn tuning_hover(&mut self, at: Point) {
        self.with_tuner(|t, shell| t.hover(shell, at));
    }

    /// Once a frame, with the route's sync: the pattern in flight is laid again if the
    /// board, the record or the aim changed since, whoever changed them.
    pub(super) fn sync_tuning(&mut self) {
        if self.tool() == Tool::Tuning {
            self.with_tuner(|t, shell| t.sync(shell));
        }
    }

    /// Applies a Tuning Tool Command after it ran.
    pub(super) fn apply_tuning_command(&mut self, command: Option<TuningCommand>, out: &Value) {
        match command {
            Some(TuningCommand::Mode) => {
                if let Ok(asked) = serde_json::from_value::<ModeAskedIn>(out.clone()) {
                    self.with_tuner(|t, shell| t.change_mode(shell, asked.mode));
                    // The record was written: lay the pattern again at once.
                    self.sync_tuning();
                }
            }
            Some(TuningCommand::Aim) => {
                if let Ok(aim) = serde_json::from_value::<AimParams>(out.clone()) {
                    self.with_tuner(|t, shell| t.set_aim(shell, aim.aim, aim.member));
                }
            }
            Some(TuningCommand::End) => self.with_tuner(|t, shell| t.end(shell)),
            None => {}
        }
    }

    pub(super) fn with_tuner(&mut self, f: impl FnOnce(&mut pcb::Tuner, &mut Shell)) {
        let mut tuner = std::mem::take(&mut self.tuner);
        f(&mut tuner, self);
        self.tuner = tuner;
    }
}

/// `pcb.tuning.mode`'s output, read back.
#[derive(serde::Deserialize)]
struct ModeAskedIn {
    mode: crate::pcb::tuning_commands::TuningMode,
}
