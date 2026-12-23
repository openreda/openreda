//! Smoothing a drag's own copper in `push`, with the route's value
//! (`pcb.route.smoothing`), as the Track Tool
//! smooths its route.
//!
//! - **Lines.** The straight Tracks the drag changed or added, joined end to end where two
//!   of one Layer, Net and width meet with nothing else of the Net there. At `strong` each
//!   line also takes in the board Tracks it runs on into, through such plain joints, up to
//!   a Pad, a Via, a T-junction, a width change, a locked or an Arc Track: the rest of the
//!   dragged line. At `weak` only what the drag changed is smoothed; at `off` nothing is.
//! - **What stays.** The grabbed copper's points (`held`) stay where the pointer put them,
//!   and every line keeps its ends. New segments keep the directions the line ran in
//!   before the drag, the Net's micro-segment length and the Pad entry stability, as a
//!   route's do.
//! - **Rules.** Each new segment keeps the Track Tool's rules against the board with the
//!   dragged copper and the pushed lines in their new places.
//! - **Writing it back.** A Track whose piece is still there keeps it; the line's other
//!   Tracks take its new pieces in order, further pieces are new Tracks, and Tracks left
//!   over are deleted.

use reda_model::geom::Point;
use reda_model::{PcbDocument, Track, TrackGeometry, Uuid};
use reda_router::{Angles, Budget};

use super::push::Moved;
use super::smoothing::{Smoothing, SmoothingOptions, entry, micro_segment};
use super::tally::Tally;
use super::{Pushed, check};
use crate::copper::{Copper, Item};
use crate::drag::Plan;

/// Smooths `plan`'s copper at `smoothing.route`, with the `pushed` lines in their new
/// places. The work comes out of `budget`.
pub(super) fn smooth(
    copper: &Copper,
    pcb: &PcbDocument,
    plan: &mut Plan,
    held: &[Point],
    pushed: &[Pushed],
    smoothing: SmoothingOptions,
    budget: &mut Budget,
) {
    if smoothing.route == Smoothing::Off {
        return;
    }
    let moved = Moved::of(pushed);
    let mut fresh = 0u128;
    for line in lines(copper, pcb, plan, smoothing.route == Smoothing::Strong) {
        let points = line.points();
        if points.len() < 3 {
            continue;
        }
        let first = line.tracks[0].clone();
        let mut hidden: Vec<Uuid> = plan.touched();
        hidden.extend(line.tracks.iter().map(|t| t.uuid));
        hidden.extend(moved.hidden.iter().copied());
        let track = (first.layer, first.width, first.net);
        let tally = Tally::default();
        let clear = |a: Point, b: Point, budget: &mut Budget| {
            let clear = check(copper, pcb, track, &hidden, a, b, &tally).is_empty()
                && moved.hits(pcb, track, a, b, &tally).is_empty();
            tally.pay(budget).is_ok() && clear
        };
        let last = *points.last().expect("a line has points");
        let settings = reda_router::Smoothing {
            shorten: true,
            from: 0,
            fixed: held.to_vec(),
            angles: line.angles(pcb),
            micro: micro_segment(pcb, first.net),
            entries: [
                entry(
                    copper,
                    pcb,
                    first.layer,
                    points[0],
                    smoothing.pad_entry_stability,
                ),
                entry(
                    copper,
                    pcb,
                    first.layer,
                    last,
                    smoothing.pad_entry_stability,
                ),
            ],
        };
        let smoothed = reda_router::smooth(&points, &settings, &clear, budget);
        if smoothed != points && !folds(&smoothed) {
            line.write(pcb, plan, &smoothed, &mut fresh);
        }
    }
}

/// Whether `points` runs back over itself: a corner it reaches twice, or a 0° turn.
/// Smoothing that holds a dragged corner can take a shortcut through the line's own end
/// and run out to the held corner and back; such a line is left as the drag made it.
fn folds(points: &[Point]) -> bool {
    let twice = (points.iter().enumerate()).any(|(i, p)| points[..i].contains(p));
    let hairpin = points.windows(3).any(|w| {
        let a = (
            i128::from(w[0].x.0 - w[1].x.0),
            i128::from(w[0].y.0 - w[1].y.0),
        );
        let b = (
            i128::from(w[2].x.0 - w[1].x.0),
            i128::from(w[2].y.0 - w[1].y.0),
        );
        a.0 * b.1 - a.1 * b.0 == 0 && a.0 * b.0 + a.1 * b.1 > 0
    });
    twice || hairpin
}

/// One line of the dragged copper: its Tracks in order, the first from `start`.
struct DragLine {
    start: Point,
    tracks: Vec<Track>,
}

impl DragLine {
    /// Its corners, from `start`.
    fn points(&self) -> Vec<Point> {
        let mut out = vec![self.start];
        for t in &self.tracks {
            let (a, b) = t.geometry.ends();
            let at = *out.last().expect("a start");
            out.push(if a == at { b } else { a });
        }
        out
    }

    /// The narrowest directions the line ran in before the drag: its board Tracks as
    /// they were. Smoothing keeps that corner style, so an end drag's slanted segment
    /// does not let it cut the line's corners at any angle.
    fn angles(&self, pcb: &PcbDocument) -> Angles {
        let was: Vec<(Point, Point)> = (self.tracks.iter())
            .filter_map(|t| pcb.track(t.uuid))
            .map(|t| t.geometry.ends())
            .collect();
        [Angles::Orthogonal, Angles::Octagonal]
            .into_iter()
            .find(|angles| was.iter().all(|&(a, b)| angles.allows(a, b)))
            .unwrap_or(Angles::Any)
    }

    /// Writes `points` into `plan`. A Track whose piece is still there keeps it, as it
    /// is; the other Tracks take the other pieces in order, further pieces are new
    /// Tracks (named from `fresh`), and Tracks left over go.
    fn write(&self, pcb: &PcbDocument, plan: &mut Plan, points: &[Point], fresh: &mut u128) {
        let pieces: Vec<(Point, Point)> = points.windows(2).map(|w| (w[0], w[1])).collect();
        let same = |t: &Track, (a, b): (Point, Point)| {
            let ends = t.geometry.ends();
            ends == (a, b) || ends == (b, a)
        };
        let mut owner: Vec<Option<usize>> = pieces
            .iter()
            .map(|&piece| self.tracks.iter().position(|t| same(t, piece)))
            .collect();
        let kept: Vec<usize> = owner.iter().flatten().copied().collect();
        let mut free = (0..self.tracks.len()).filter(|i| !kept.contains(i));
        for o in &mut owner {
            if o.is_none() {
                *o = free.next();
            }
        }
        let left: Vec<usize> = free.collect();
        for (&(from, to), o) in pieces.iter().zip(&owner) {
            let geometry = TrackGeometry::Line { from, to };
            match o.map(|i| &self.tracks[i]) {
                Some(t) if same(t, (from, to)) => {}
                Some(t) => {
                    let mut t = t.clone();
                    t.geometry = geometry;
                    match plan.created.iter_mut().find(|c| c.uuid == t.uuid) {
                        Some(c) => *c = t,
                        None => plan.modify(t),
                    }
                }
                None => {
                    *fresh += 1;
                    let mut t = self.tracks[0].clone();
                    t.uuid = Uuid::v4_from_bits(u128::MAX / 2 - *fresh);
                    t.locked = false;
                    t.geometry = geometry;
                    plan.created.push(t);
                }
            }
        }
        for t in left.iter().map(|&i| &self.tracks[i]) {
            if plan.created.iter().any(|c| c.uuid == t.uuid) {
                plan.created.retain(|c| c.uuid != t.uuid);
            } else {
                plan.modified.retain(|m| m.uuid != t.uuid);
                if pcb.track(t.uuid).is_some() {
                    plan.deleted.push(t.uuid);
                }
            }
        }
    }
}

/// The lines of `plan`'s straight Tracks, each run on into the board's Tracks of the
/// dragged line where `whole`.
fn lines(copper: &Copper, pcb: &PcbDocument, plan: &Plan, whole: bool) -> Vec<DragLine> {
    let tracks: Vec<&Track> = plan.modified.iter().chain(&plan.created).collect();
    let touched = plan.touched();
    let key = |t: &Track| (t.layer, t.net, t.width);
    // The plan's Tracks other than `t` with an end at `at` on its Layer.
    let plan_at = |t: &Track, at: Point| -> Vec<&Track> {
        tracks
            .iter()
            .copied()
            .filter(|o| o.uuid != t.uuid && o.layer == t.layer && has_end(o, at))
            .collect()
    };
    // The board copper of `t`'s Net at `at` that the drag leaves where it is, but for the
    // line's own Tracks (`taken`).
    let board_at = |t: &Track, at: Point, taken: &[Uuid]| -> Vec<Item> {
        copper
            .items_at(t.layer, at)
            .into_iter()
            .filter(|&i| {
                let object = i.object();
                copper.net(i) == t.net && !touched.contains(&object) && !taken.contains(&object)
            })
            .collect()
    };
    // The Track the line runs on into from `t` at its end `at`, if `at` is a plain joint.
    let next = |t: &Track, at: Point, taken: &[Uuid]| -> Option<Track> {
        let here = plan_at(t, at);
        let board = board_at(t, at, taken);
        let candidate = match (&here[..], &board[..]) {
            ([o], []) => (*o).clone(),
            ([], [Item::Track { uuid }]) if whole => {
                let o = pcb.track(*uuid)?;
                (has_end(o, at) && !o.locked).then(|| o.clone())?
            }
            _ => return None,
        };
        let straight = matches!(candidate.geometry, TrackGeometry::Line { .. });
        (straight && key(&candidate) == key(t) && !taken.contains(&candidate.uuid))
            .then_some(candidate)
    };
    let mut used: Vec<Uuid> = Vec::new();
    let mut out = Vec::new();
    for t in &tracks {
        if used.contains(&t.uuid) || !matches!(t.geometry, TrackGeometry::Line { .. }) {
            continue;
        }
        let (a, b) = t.geometry.ends();
        // Back from `t` through its start, then the whole line forward.
        let mut back: Vec<Track> = Vec::new();
        let mut taken = vec![t.uuid];
        let mut at = a;
        let mut from = (*t).clone();
        while let Some(o) = next(&from, at, &taken) {
            let (p, q) = o.geometry.ends();
            at = if p == at { q } else { p };
            taken.push(o.uuid);
            back.push(o.clone());
            from = o;
        }
        let start = at;
        back.reverse();
        let mut line = back;
        line.push((*t).clone());
        let mut at = b;
        let mut from = (*t).clone();
        while let Some(o) = next(&from, at, &taken) {
            let (p, q) = o.geometry.ends();
            at = if p == at { q } else { p };
            taken.push(o.uuid);
            line.push(o.clone());
            from = o;
        }
        used.extend(taken);
        out.push(DragLine {
            start,
            tracks: line,
        });
    }
    out
}

fn has_end(t: &Track, at: Point) -> bool {
    let (a, b) = t.geometry.ends();
    a == at || b == at
}
