//! T-junctions under a drag: what meets at a
//! point of a Track, and which Tracks ride with it. A junction is where three Track ends
//! meet, or where an end lies on a Track that runs on past it.
//!
//! - **The junction point** drags as a joint, a Track running through it cut there
//!   ([`pieces`]).
//! - **Sliding the through Track** takes its straight continuation past the junction along
//!   ([`continuations`]), and each branch keeps its own line ([`branches`]).
//! - **Sliding a branch** moves the junction along the through Track ([`rail`]).

use reda_model::geom::Point;
use reda_model::geom::grown::Shape;
use reda_model::{PcbDocument, Track, TrackGeometry, Uuid};

use super::translate::{V, cross, dot, sub, unit, vec};
use crate::copper::shape::BoardShape as _;
use crate::copper::{Copper, Item};
use crate::route::at_joint;

/// How far off a line a point rounded to whole nanometres can be, as the sine of the
/// angle two Tracks may differ by and still count as one straight line.
const STRAIGHT: f64 = 1e-6;

/// What meets at a point of a Track besides the Track itself.
pub(super) struct Meeting<'a> {
    /// The Tracks with an end there, by UUID.
    pub ends: Vec<&'a Track>,
    /// The straight Tracks of the same Net that run on through it.
    pub through: Vec<&'a Track>,
    /// Whether a Pad, a Free Pad, a Via or a Tuning Pattern's end is there.
    pub solid: bool,
    /// Whether one of its Tracks is locked, or an arc it lies on: it can't move.
    pub held: bool,
}

/// What meets at `at` on `t`, leaving out the Tracks `except`.
pub(super) fn meeting<'a>(
    pcb: &'a PcbDocument,
    copper: &Copper,
    t: &Track,
    at: Point,
    except: &[Uuid],
) -> Meeting<'a> {
    let items = copper.items_at(t.layer, at);
    let solid = (items.iter()).any(|i| {
        matches!(
            i,
            Item::Pad { .. } | Item::FreePad { .. } | Item::Via { .. }
        )
    });
    let mut out = Meeting {
        ends: Vec::new(),
        through: Vec::new(),
        solid,
        held: false,
    };
    for item in items {
        let Item::Track { uuid } = item else { continue };
        let Some(o) = pcb.track(uuid) else { continue };
        if uuid == t.uuid || except.contains(&uuid) || o.layer != t.layer {
            continue;
        }
        // A Tuning Pattern's ends stay put, as a Pad does.
        out.solid |= pcb.pattern_of_track(uuid).is_some();
        let (a, b) = o.geometry.ends();
        if a == at || b == at {
            out.held |= o.locked;
            out.ends.push(o);
        } else if o.net == t.net && at_joint(pcb, uuid, at) {
            let arc = matches!(o.geometry, TrackGeometry::Arc { .. });
            out.held |= o.locked || arc;
            out.through.push(o);
        }
    }
    out.ends.sort_by_key(|o| o.uuid);
    out.through.sort_by_key(|o| o.uuid);
    out
}

impl Meeting<'_> {
    /// Whether it is a T-junction: more than a corner or a free end.
    pub fn is_junction(&self) -> bool {
        self.ends.len() + 2 * self.through.len() > 1
    }

    /// Whether it is one a drag may move.
    pub fn moves(&self) -> bool {
        self.is_junction() && !self.solid && !self.held
    }
}

/// The far end of `t` from its end `at`; `None` for an arc.
fn far(t: &Track, at: Point) -> Option<Point> {
    match t.geometry {
        TrackGeometry::Line { from, to } if from == at => Some(to),
        TrackGeometry::Line { from, to } if to == at => Some(from),
        _ => None,
    }
}

/// Whether `b` lies straight on from `a` past `at`.
fn opposite(at: Point, a: Point, b: Point) -> bool {
    let (u, v) = (unit(sub(vec(a), vec(at))), unit(sub(vec(b), vec(at))));
    // Two ends each up to a nanometre off the line.
    let slack = |p: Point| 2.0 / dist(p, at).max(1.0);
    cross(u, v).abs() <= STRAIGHT + slack(a) + slack(b) && dot(u, v) < 0.0
}

fn dist(a: Point, b: Point) -> f64 {
    let d = sub(vec(a), vec(b));
    d.0.hypot(d.1)
}

/// The Tracks that slide with the straight Track `t`: its straight continuations past
/// each T-junction at its ends that may move, and theirs.
pub(super) fn continuations(pcb: &PcbDocument, copper: &Copper, t: &Track) -> Vec<Uuid> {
    let mut out = vec![t.uuid];
    let (a, b) = t.geometry.ends();
    for (mut at, mut from) in [(a, b), (b, a)] {
        let mut last = t;
        loop {
            let here = meeting(pcb, copper, last, at, &[]);
            // A corner between two straight Tracks in line is a fixed end, as in v0.1.
            if !here.moves() || here.ends.len() < 2 {
                break;
            }
            let next = (here.ends.iter())
                .find_map(|o| Some((*o, far(o, at)?)).filter(|(_, f)| opposite(at, from, *f)));
            let Some((next, beyond)) = next else { break };
            if out.contains(&next.uuid) {
                break;
            }
            out.push(next.uuid);
            (last, from, at) = (next, at, beyond);
        }
    }
    out
}

/// The through Track a branch's junction slides along.
#[derive(Clone, Debug)]
pub(super) struct Rail {
    /// The two ends of its straight stretch.
    pub ends: (Point, Point),
    /// The two Tracks that meet at the junction with nothing but the branch: they meet
    /// where it goes, while that is on one of them.
    pub halves: Vec<(Uuid, Point)>,
}

/// The straight through Track at the junction `here`, at `at`; `None` where no two of its
/// Tracks make one.
pub(super) fn rail(
    pcb: &PcbDocument,
    copper: &Copper,
    here: &Meeting<'_>,
    at: Point,
) -> Option<Rail> {
    if let Some(t) = here.through.first() {
        let (a, b) = t.geometry.ends();
        return Some(Rail {
            ends: (beyond(pcb, copper, t, b, a), beyond(pcb, copper, t, a, b)),
            halves: Vec::new(),
        });
    }
    for (i, one) in here.ends.iter().enumerate() {
        for other in &here.ends[i + 1..] {
            let (Some(a), Some(b)) = (far(one, at), far(other, at)) else {
                continue;
            };
            if !opposite(at, a, b) {
                continue;
            }
            let halves = if here.ends.len() == 2 {
                vec![(one.uuid, a), (other.uuid, b)]
            } else {
                Vec::new()
            };
            return Some(Rail {
                ends: (
                    beyond(pcb, copper, one, at, a),
                    beyond(pcb, copper, other, at, b),
                ),
                halves,
            });
        }
    }
    None
}

/// How far the straight line of `t`, from `from` to its end `to`, runs on over the Tracks
/// beyond.
fn beyond(pcb: &PcbDocument, copper: &Copper, t: &Track, from: Point, to: Point) -> Point {
    let (mut last, mut from, mut to) = (t.uuid, from, to);
    let mut seen = vec![last];
    loop {
        let next = super::joined(pcb, copper, t.layer, to, &[last])
            .into_iter()
            .filter(|o| !seen.contains(&o.uuid))
            .find_map(|o| Some((o.uuid, far(o, to)?)).filter(|(_, f)| opposite(to, from, *f)));
        let Some((uuid, end)) = next else { return to };
        seen.push(uuid);
        (last, from, to) = (uuid, to, end);
    }
}

/// A Track with an end on a moved Track, off that Track's own ends or where two moved
/// Tracks meet.
pub(super) struct Branch<'a> {
    pub track: &'a Track,
    pub at: Point,
    /// Its other end, where it is a straight Track that may keep its line.
    pub far: Option<Point>,
}

/// The branches on the straight `members`, which move together.
pub(super) fn branches<'a>(
    pcb: &'a PcbDocument,
    copper: &Copper,
    members: &[Track],
    object: Option<Item>,
) -> Vec<Branch<'a>> {
    let ids: Vec<Uuid> = members.iter().map(|t| t.uuid).collect();
    let mut out: Vec<Branch<'a>> = Vec::new();
    for (i, t) in members.iter().enumerate() {
        let TrackGeometry::Line { from, to } = t.geometry else {
            continue;
        };
        let shared = |at: Point| {
            (members.iter().enumerate()).any(|(j, o)| {
                let (p, q) = o.geometry.ends();
                j != i && o.layer == t.layer && (p == at || q == at)
            })
        };
        let along = Shape::chain(&[from, to], t.width.0 / 2);
        let mut near: Vec<Uuid> = (copper.pieces_in(t.layer, along.envelope()))
            .filter_map(|(item, _)| match item {
                Item::Track { uuid } if !ids.contains(&uuid) => Some(uuid),
                _ => None,
            })
            .collect();
        near.sort();
        near.dedup();
        for o in near.into_iter().filter_map(|u| pcb.track(u)) {
            if o.net != t.net || o.layer != t.layer {
                continue;
            }
            let (a, b) = o.geometry.ends();
            for (at, other) in [(a, b), (b, a)] {
                let on = if at == from || at == to {
                    shared(at)
                } else {
                    on_line(from, to, at)
                };
                if !on || out.iter().any(|x| x.track.uuid == o.uuid && x.at == at) {
                    continue;
                }
                let here = meeting(pcb, copper, t, at, &ids);
                if object.is_some_and(|i| copper.items_at(t.layer, at).contains(&i)) {
                    continue;
                }
                let free = !here.solid && !here.held && !o.locked;
                let line = matches!(o.geometry, TrackGeometry::Line { .. });
                out.push(Branch {
                    track: o,
                    at,
                    far: (free && line).then_some(other),
                });
            }
        }
    }
    out
}

/// Whether `at` is on the line from `from` to `to`, within a whole-nanometre rounding.
pub(super) fn on_line(from: Point, to: Point, at: Point) -> bool {
    let (d, p) = (sub(vec(to), vec(from)), sub(vec(at), vec(from)));
    let len = d.0.hypot(d.1);
    let s = dot(p, d) / len;
    len > 0.0 && (cross(d, p) / len).abs() <= 1.0 && (-1.0..=len + 1.0).contains(&s)
}

/// The Tracks of the junction `here` as pieces that all end at `at`, with `t` the grabbed
/// one: a Track running through it is cut there, its first part keeping its UUID.
pub(super) fn pieces(
    t: &Track,
    here: &Meeting<'_>,
    at: Point,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Vec<Track> {
    let mut out = vec![t.clone()];
    out.extend(here.ends.iter().map(|o| (*o).clone()));
    for o in &here.through {
        let (from, to) = o.geometry.ends();
        let mut first = (*o).clone();
        first.geometry = TrackGeometry::Line { from, to: at };
        let mut second = (*o).clone();
        second.uuid = new_id();
        second.geometry = TrackGeometry::Line { from: at, to };
        out.extend([first, second]);
    }
    out
}

/// Where a connector from the fixed point `at` meets the moved segment from `a` to `b`:
/// at 45° with `miter` (else square), the way that lands on it and runs back over none of
/// the straight Tracks `there`; else on its nearer end.
pub(super) fn connector(at: Point, (a, b): (V, V), miter: bool, there: &[&Track]) -> V {
    let p = vec(at);
    let u = unit(sub(b, a));
    let n = (-u.1, u.0);
    let d = dot(sub(a, p), n);
    let foot = (p.0 + n.0 * d, p.1 + n.1 * d);
    let lean = |k: f64| (foot.0 + u.0 * d.abs() * k, foot.1 + u.1 * d.abs() * k);
    // Towards the middle of the segment first.
    let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let side = if dot(sub(mid, foot), u) < 0.0 {
        -1.0
    } else {
        1.0
    };
    let len = dot(sub(b, a), u);
    let lands = |q: &V| (0.0..=len).contains(&dot(sub(*q, a), u));
    let clear = |q: &V| {
        let v = unit(sub(*q, p));
        !there.iter().any(|o| {
            far(o, at).is_some_and(|f| {
                let w = unit(sub(vec(f), p));
                cross(v, w).abs() < STRAIGHT && dot(v, w) > 0.0
            })
        })
    };
    let leans = if miter {
        vec![lean(side), lean(-side)]
    } else {
        Vec::new()
    };
    let nearer = |q: V| {
        let d = sub(q, p);
        d.0.hypot(d.1)
    };
    (leans.into_iter().chain([foot]))
        .find(|q| lands(q) && clear(q))
        .unwrap_or(if nearer(a) <= nearer(b) { a } else { b })
}
