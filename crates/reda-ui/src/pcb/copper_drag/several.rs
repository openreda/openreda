//! A drag of several selected Tracks:
//! which of the selection moves with the Track grabbed, and the slide of several segments
//! whose gaps `B` and Shift+B change.
//!
//! - **A slide** takes the unlocked selected segments parallel to the grabbed one.
//! - **An end drag** takes the selected ends: where the selection is several separate runs
//!   of Tracks, the outer end of each other run nearest the grabbed end. Where the grabbed
//!   vertex is between two selected segments, that vertex moves alone.

use std::collections::{BTreeMap, BTreeSet};

use reda_engine::model::geom::{Nm, Point};
use reda_engine::model::{PcbDocument, Uuid};
use reda_engine::pcb::drag::{self, Obstacles, Plan, TrackEnd, several};
use reda_engine::pcb::route::{self, FallbackReason, FellBack, ObstacleMode, Pushed};

use super::{CopperDrag, Grab, distance};
use crate::shell::Shell;

/// What of the selection moves with the grabbed copper.
#[derive(Debug)]
pub(super) enum Also {
    None,
    /// The segments that slide with it.
    Slide(Vec<Uuid>),
    /// Every end that moves, the grabbed one first.
    Ends(Vec<(Uuid, TrackEnd)>),
}

impl Also {
    /// What moves with a drag of `grab` on `target`, pressed near `anchor`, and how many
    /// selected Tracks stay put in a slide.
    pub fn of(
        shell: &Shell,
        pcb: &PcbDocument,
        target: Uuid,
        grab: Grab,
        anchor: Point,
    ) -> (Also, usize) {
        let selection = &shell.selection().objects;
        if !selection.contains(&target) {
            return (Also::None, 0);
        }
        let tracks: Vec<Uuid> = (selection.iter().copied())
            .filter(|t| pcb.track(*t).is_some())
            .collect();
        let locked = |t: &Uuid| pcb.track(*t).is_some_and(|t| t.locked);
        match grab {
            Grab::Slide if tracks.len() > 1 => {
                let (along, stay) = several::parallel(pcb, target, &tracks);
                let (held, along): (Vec<Uuid>, Vec<Uuid>) = along.into_iter().partition(locked);
                let stay = stay.len() + held.len();
                if along.is_empty() {
                    (Also::None, stay)
                } else {
                    (Also::Slide(along), stay)
                }
            }
            Grab::End(end) if tracks.len() > 1 => {
                let mut ends = vec![(target, end)];
                ends.extend(
                    outer_ends(pcb, &tracks, target, anchor)
                        .into_iter()
                        .filter(|(t, _)| !locked(t)),
                );
                if ends.len() == 1 {
                    (Also::None, 0)
                } else {
                    (Also::Ends(ends), 0)
                }
            }
            _ => (Also::None, 0),
        }
    }

    pub fn is_none(&self) -> bool {
        matches!(self, Also::None)
    }

    /// The Tracks that move with the grabbed one.
    pub fn tracks(&self) -> Vec<Uuid> {
        match self {
            Also::None => Vec::new(),
            Also::Slide(tracks) => tracks.clone(),
            Also::Ends(ends) => ends.iter().skip(1).map(|(t, _)| *t).collect(),
        }
    }
}

/// The end nearest `anchor` of each run of joined `tracks` but `target`'s own, of those
/// where the run ends; none where `anchor` is inside a run.
fn outer_ends(
    pcb: &PcbDocument,
    tracks: &[Uuid],
    target: Uuid,
    anchor: Point,
) -> Vec<(Uuid, TrackEnd)> {
    let mut at: BTreeMap<(i64, i64), Vec<(Uuid, TrackEnd)>> = BTreeMap::new();
    for t in tracks {
        let (from, to) = pcb.track(*t).expect("a Track").geometry.ends();
        for (p, end) in [(from, TrackEnd::From), (to, TrackEnd::To)] {
            at.entry((p.x.0, p.y.0)).or_default().push((*t, end));
        }
    }
    let here = |p: Point| at.get(&(p.x.0, p.y.0)).map_or(0, Vec::len);
    if here(anchor) > 1 {
        return Vec::new();
    }
    let mut seen: BTreeSet<Uuid> = BTreeSet::new();
    let mut run_of = |start: Uuid| -> Vec<Uuid> {
        let mut run = Vec::new();
        let mut next = vec![start];
        while let Some(t) = next.pop() {
            if !seen.insert(t) {
                continue;
            }
            run.push(t);
            let (a, b) = pcb.track(t).expect("a Track").geometry.ends();
            for p in [a, b] {
                next.extend(at[&(p.x.0, p.y.0)].iter().map(|(o, _)| *o));
            }
        }
        run
    };
    run_of(target);
    let mut out = Vec::new();
    for t in tracks {
        let nearest = run_of(*t)
            .into_iter()
            .flat_map(|t| {
                let (from, to) = pcb.track(t).expect("a Track").geometry.ends();
                [(t, TrackEnd::From, from), (t, TrackEnd::To, to)]
            })
            .filter(|(_, _, p)| here(*p) == 1)
            .min_by(|a, b| distance(a.2, anchor).total_cmp(&distance(b.2, anchor)));
        out.extend(nearest.map(|(t, end, _)| (t, end)));
    }
    out
}

/// Where a slide of several segments is now.
pub(super) struct Settled {
    pub by: Point,
    pub gap: Nm,
    pub pushed: Vec<Pushed>,
    /// The plan a push smoothed.
    pub smoothed: Option<Plan>,
}

/// Why a slide of several stays at its last good position in `push`.
pub(super) fn blocked() -> FellBack {
    FellBack {
        to: ObstacleMode::Stop,
        reason: FallbackReason::Blocked,
    }
}

impl CopperDrag {
    /// Whether the drag changes anything: the copper moves, or its gaps change.
    pub(super) fn moved(&self) -> bool {
        self.by != Point::default() || self.kept_gap != Nm::ZERO
    }

    /// The slide of the grabbed segment and the others by `by`, their gaps changed by
    /// `gap`.
    pub(super) fn plan_several(
        &self,
        pcb: &PcbDocument,
        by: Point,
        gap: Nm,
    ) -> Result<Plan, String> {
        let Also::Slide(others) = &self.also else {
            return Err("one Track is dragged".into());
        };
        let mut n = 0u128;
        let new_id = || {
            n += 1;
            Uuid::v4_from_bits(u128::MAX - n)
        };
        let options = self.options();
        several::segments(
            pcb,
            &self.copper,
            self.target,
            others,
            by,
            gap,
            options,
            new_id,
        )
    }

    /// Where a slide of several goes for the pointer in the obstacle mode; `None` where a
    /// push finds no legal result. `hint` is the last result, where the drag follows it.
    pub(super) fn settle_several(
        &self,
        pcb: &PcbDocument,
        obstacles: Obstacles,
        hint: &[Pushed],
    ) -> Option<Settled> {
        let copper = &self.copper;
        let mode = obstacles.mode();
        let stops = mode == ObstacleMode::Stop;
        let plan_for = |by, gap| self.plan_several(pcb, by, gap);
        let (by, gap) = several::reach(pcb, copper, self.want, self.gap, stops, plan_for).ok()?;
        let mut out = Settled {
            by,
            gap,
            pushed: Vec::new(),
            smoothed: None,
        };
        if mode == ObstacleMode::Push && (by != Point::default() || gap != Nm::ZERO) {
            let plan = plan_for(by, gap).ok()?;
            let held = drag::Held::Track(self.target).points(&plan);
            let smoothing = obstacles.smoothing;
            let push = route::push_drag(copper, pcb, &plan, &held, smoothing, hint);
            out.pushed = push.pushed.ok()?;
            out.smoothed = Some(push.plan);
        }
        Some(out)
    }

    /// `B` (`step` −1) and Shift+B (+1): the gaps between the slid segments a grid step
    /// closer or wider. A step that changes nothing, or that has no room where the drag
    /// is, is not taken, and a note says why.
    pub(super) fn step_gap(&mut self, shell: &mut Shell, step: i64) {
        if !matches!(self.also, Also::Slide(_)) {
            shell.set_note(crate::tr!("drag-gap-one"));
            return;
        }
        let grid = shell.grid(self.document).x;
        let grid = if grid > Nm::ZERO {
            grid
        } else {
            crate::pcb::route::bundle::sizing::GRIDLESS_STEP
        };
        let was = (self.gap, self.by, self.kept_gap);
        let shape = |d: &CopperDrag, shell: &Shell| {
            let pcb = shell.engine().project()?.pcb()?;
            d.plan_several(pcb, d.by, d.kept_gap).ok()
        };
        let before = shape(self, shell);
        self.gap = Nm(self.gap.0 + step * grid.0);
        self.settle(shell);
        let refused = if self.fell_back.is_some() || self.kept_gap != self.gap || self.by != was.1 {
            Some(crate::tr!("drag-gap-no-room"))
        } else if shape(self, shell) == before {
            Some(crate::tr!("drag-gap-least"))
        } else {
            None
        };
        if let Some(note) = refused {
            (self.gap, self.kept_gap) = (was.0, was.2);
            self.settle(shell);
            shell.set_note(note);
        }
        self.show(shell);
    }
}
