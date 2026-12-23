//! The work budget: a count of steps, never a time, so results are the same on every
//! machine.
//!
//! A step is one exact geometric test: a segment against one hull, or one segment (or
//! other primitive of copper) measured against another in the clearance test. Building
//! one hull and one advance along a hull edge are a step each too, and so is reading one
//! segment (or primitive, or corner) of an item from the board
//! ([`Item::read_steps`](crate::Item::read_steps)), and each further test the board makes
//! to name it. A box test, which only rules a pair out before any exact test, costs a
//! fraction of a step: [`BOX_TESTS_PER_STEP`] of them make one.
//!
//! Every piece of work is charged where it is done, by what it does, so the steps a move
//! takes grow with the segments it handles, and a whole budget costs about the same time
//! on any copper: a few lines of many short segments cost as many steps as the many
//! plain lines that take the same time.

use reda_geom::grown::Work;

/// The steps one line of the head may take in one `propose()`:
/// a whole budget costs about 33 ms on
/// the build PC, and it is more than 10 times the worst move of the cursor sweeps, which
/// `reda-pcb`'s step-count gate (`tests/route_steps.rs`) checks.
pub const STEPS_PER_LINE: u64 = 250_000;

/// How many box tests make one step.
pub const BOX_TESTS_PER_STEP: u64 = 8;

/// The work left for one `propose()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Budget {
    limit: u64,
    used: u64,
    /// Box tests made that do not yet add up to a whole step.
    boxes: u64,
}

/// The budget ran out before the work was done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfSteps;

impl Budget {
    /// A budget of `limit` steps.
    pub fn new(limit: u64) -> Budget {
        Budget {
            limit,
            used: 0,
            boxes: 0,
        }
    }

    /// The budget of one `propose()` for a head of `lines` lines.
    pub fn for_lines(lines: usize) -> Budget {
        Budget::new(STEPS_PER_LINE.saturating_mul(lines.max(1) as u64))
    }

    /// Takes `steps` from the budget, or fails when fewer are left. A failed spend leaves
    /// the budget used up.
    pub fn spend(&mut self, steps: u64) -> Result<(), OutOfSteps> {
        let used = self.used.saturating_add(steps);
        if used > self.limit {
            self.used = self.limit;
            return Err(OutOfSteps);
        }
        self.used = used;
        Ok(())
    }

    /// Takes `boxes` box tests from the budget, a step for each [`BOX_TESTS_PER_STEP`] of
    /// them; what does not add up to a step is kept for the next.
    pub fn spend_boxes(&mut self, boxes: u64) -> Result<(), OutOfSteps> {
        self.spend_work(Work { measured: 0, boxes })
    }

    /// Takes what a distance between two shapes cost: a step for each pair it measured,
    /// and its box tests.
    pub fn spend_work(&mut self, work: Work) -> Result<(), OutOfSteps> {
        let boxes = self.boxes.saturating_add(work.boxes);
        self.boxes = boxes % BOX_TESTS_PER_STEP;
        self.spend(work.measured.saturating_add(boxes / BOX_TESTS_PER_STEP))
    }

    /// The steps taken so far.
    pub fn used(&self) -> u64 {
        self.used
    }

    pub fn left(&self) -> u64 {
        self.limit - self.used
    }

    /// The steps the whole budget holds, used or not.
    pub fn limit(&self) -> u64 {
        self.limit
    }

    /// Runs `work` on this budget with `held` steps held back: the work runs out when only
    /// `held` steps are left, and every step it takes comes out of this budget. So what
    /// runs after it always has `held` steps, and the two together never take more than
    /// this budget.
    pub fn holding_back<T>(&mut self, held: u64, work: impl FnOnce(&mut Budget) -> T) -> T {
        let mut part = Budget::new(self.left().saturating_sub(held));
        part.boxes = self.boxes;
        let out = work(&mut part);
        self.used += part.used;
        self.boxes = part.boxes;
        out
    }
}
