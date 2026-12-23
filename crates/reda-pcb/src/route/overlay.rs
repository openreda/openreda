//! The overlay of pushed neighbours a route holds until it ends:
//! one level per click. A click freezes what it
//! pushed into a new level, and the next move works from the board plus every level
//! ([`Overlay::moved`] is what `Request::moved` carries). Backspace drops the last level,
//! so the neighbours that click pushed go back to where the level before had them. Ending
//! the route commits every level in the one `batch`.
//!
//! Each move is still worked from scratch: the overlay is an input of
//! `propose()`, never state the router keeps.

use reda_model::geom::Point;
use reda_model::{PcbDocument, Uuid};

use super::{Obstacles, Pushed, push};
use crate::copper::{Copper, Proposal};

/// What one click pushed: each line it moved, in its shape after the click, and each line
/// it put back where the board has it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Level {
    /// Lines this click moved, or moved further.
    pub moved: Vec<Pushed>,
    /// Lines this click returned to their board place, each by its [`Pushed::key`].
    pub restored: Vec<(Uuid, Option<Point>)>,
}

/// The levels of a route's overlay, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overlay {
    levels: Vec<Level>,
}

impl Overlay {
    /// The levels, one per click, oldest first.
    pub fn levels(&self) -> &[Level] {
        &self.levels
    }

    /// How many levels there are.
    pub fn len(&self) -> usize {
        self.levels.len()
    }

    pub fn is_empty(&self) -> bool {
        self.levels.is_empty()
    }

    /// The board plus every level: each line moved off its board place, in its latest
    /// shape, in the order the lines were first pushed.
    pub fn moved(&self) -> Vec<Pushed> {
        let mut out: Vec<Pushed> = Vec::new();
        for level in &self.levels {
            out.retain(|p| !level.restored.contains(&p.key()));
            for line in &level.moved {
                match out.iter_mut().find(|p| p.key() == line.key()) {
                    Some(old) => *old = line.clone(),
                    None => out.push(line.clone()),
                }
            }
        }
        out
    }

    /// Freezes a click as a new level. `pushed` is every neighbour moved once the click is
    /// placed (`Proposed::pushed`, which holds the earlier levels too); the level keeps
    /// only what differs from the levels before. A click that pushed nothing still makes
    /// a level, so there is one per click.
    pub fn freeze(&mut self, pushed: &[Pushed]) {
        let now = self.moved();
        let moved = pushed
            .iter()
            .filter(|p| !now.contains(p))
            .cloned()
            .collect();
        let restored = now
            .iter()
            .filter(|p| !pushed.iter().any(|q| q.key() == p.key()))
            .map(Pushed::key)
            .collect();
        self.levels.push(Level { moved, restored });
    }

    /// Drops the last level: the neighbours that click pushed go back.
    pub fn drop_last(&mut self) -> Option<Level> {
        self.levels.pop()
    }

    /// Keeps the first `levels` levels and drops the rest.
    pub fn truncate(&mut self, levels: usize) {
        self.levels.truncate(levels);
    }
}

/// What a proposed Via (one member of a stack) breaks the rules with on the board with the
/// pushed neighbours `moved` laid over it (the board plus every level of the overlay):
/// other-Net copper, a pushed Track where it is now and not where the board has it,
/// Keepouts and board edges. The objects in `ignore` are left out.
pub fn via_obstacles(
    copper: &Copper,
    pcb: &PcbDocument,
    proposal: &Proposal,
    ignore: &[Uuid],
    moved: &[Pushed],
) -> Obstacles {
    let laid = push::Moved::of(moved);
    let ignore: Vec<Uuid> = ignore.iter().chain(&laid.hidden).copied().collect();
    let mut copper_hits = copper.clearance(pcb, proposal, &ignore);
    copper_hits.extend(laid.via_hits(pcb, proposal));
    // Sorted and without repeats, as every `Obstacles` is.
    let mut found = Obstacles::default();
    found.extend(Obstacles {
        copper: copper_hits,
        keepouts: crate::keepout::keepouts_hit(pcb, proposal),
        edges: super::edges_hit(pcb, proposal),
    });
    found
}
