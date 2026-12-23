//! What rule checks cost the move's work budget (`reda_router::budget`). A check of a
//! segment notes its work in a [`Tally`] as it goes, since it is often handed on as a
//! plain `Fn`; the code that holds the budget then pays what was noted.
//!
//! A check costs [`CHECK_STEPS`], a step for each pair of copper primitives it measures
//! and a fraction of one for each box test, as `reda_router::budget` defines a step.

use std::cell::Cell;

use reda_model::geom::grown::Work;
use reda_router::{Budget, OutOfSteps};

/// What a rule check of one segment costs besides the copper it measures, in steps: the
/// Copper index query, and the board's outline, holes, Keepouts and rules it reads.
pub(super) const CHECK_STEPS: u64 = 1;

/// Work noted by rule checks and not yet paid.
#[derive(Debug, Default)]
pub(super) struct Tally(Cell<Work>);

impl Tally {
    /// Notes the work of measuring copper.
    pub fn note(&self, work: Work) {
        let mut w = self.0.get();
        w.measured += work.measured;
        w.boxes += work.boxes;
        self.0.set(w);
    }

    /// Notes `n` exact tests, a step each.
    pub fn tests(&self, n: u64) {
        self.note(Work {
            measured: n,
            boxes: 0,
        });
    }

    /// Notes `n` box tests (or tests as cheap).
    pub fn boxes(&self, n: u64) {
        self.note(Work {
            measured: 0,
            boxes: n,
        });
    }

    /// Takes everything noted so far from `budget`.
    pub fn pay(&self, budget: &mut Budget) -> Result<(), OutOfSteps> {
        budget.spend_work(self.0.take())
    }
}
