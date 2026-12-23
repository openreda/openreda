//! The rigid move under every drag: a group of segments (and the Via or Free Pad they
//! hang on) moves by one offset, and each end where the group meets copper that stays
//! put is resolved by the slide rules. A branch on a moved segment ends where its own line
//! meets the segment's new place ([`super::junction`]).
//!
//! Every new point is an affine function of how far along the offset the drag gets, so
//! where a neighbour would shrink past nothing, or a moved segment would fold over, the
//! drag is cut back to exactly that fraction: the drag stops there.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Track, TrackGeometry, Uuid};

use super::arcs::{self, Shape, Touched};
use super::junction::{self, Branch, Rail};
use super::{Options, Plan, move_object};
use crate::copper::{Copper, Item};

pub(super) type V = (f64, f64);

/// Below this a squeezed neighbour counts as gone and a merge as collinear, in nm: what
/// rounding to whole nanometres can leave.
pub(super) const SNAP: f64 = 2.0;

/// A moved segment the drag would leave shorter than this, in nm, goes: the drag takes
/// the last step to where nothing is left of it, and what joined its ends meets there.
const MIN_LENGTH: f64 = 1_000.0;

pub(super) fn vec(p: Point) -> V {
    (p.x.0 as f64, p.y.0 as f64)
}

pub(super) fn point(v: V) -> Point {
    Point::new(Nm(v.0.round() as i64), Nm(v.1.round() as i64))
}

pub(super) fn sub(a: V, b: V) -> V {
    (a.0 - b.0, a.1 - b.1)
}

fn add(a: V, b: V) -> V {
    (a.0 + b.0, a.1 + b.1)
}

fn scale(a: V, k: f64) -> V {
    (a.0 * k, a.1 * k)
}

pub(super) fn dot(a: V, b: V) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

pub(super) fn cross(a: V, b: V) -> f64 {
    a.0 * b.1 - a.1 * b.0
}

pub(super) fn unit(a: V) -> V {
    let l = a.0.hypot(a.1);
    if l == 0.0 {
        (0.0, 0.0)
    } else {
        scale(a, 1.0 / l)
    }
}

/// The unit normal of the line from `a` to `b` (the direction turned a quarter
/// counter-clockwise).
pub(super) fn normal(a: Point, b: Point) -> V {
    let u = unit(sub(vec(b), vec(a)));
    (-u.1, u.0)
}

/// `geometry` with each end mapped by `f`; an arc keeps its sweep.
pub(super) fn map_ends(geometry: TrackGeometry, f: impl Fn(Point) -> Point) -> TrackGeometry {
    match geometry {
        TrackGeometry::Line { from, to } => TrackGeometry::Line {
            from: f(from),
            to: f(to),
        },
        TrackGeometry::Arc { from, to, sweep } => TrackGeometry::Arc {
            from: f(from),
            to: f(to),
            sweep,
        },
    }
}

/// What a group end meets.
enum Meets<'a> {
    /// Nothing: the end moves with the group.
    Free,
    /// Copper that can't follow: a connector joins it.
    Fixed,
    /// A lone straight neighbour that keeps its line; `far` is its other end.
    Stretch { neighbour: &'a Track, far: Point },
    /// A lone arc tangent to the segment: the segment moves as if it met the arc's other
    /// neighbour in the arc's sharp corner, which [`arcs::round`] makes round again.
    Arc(arcs::Beside<'a>),
    /// A lone neighbour whose end follows the group (no angle keeping).
    Follow { neighbour: &'a Track },
    /// The through Track of a T-junction, which the end slides along. Past its end, a
    /// connector joins it there.
    Slide(Rail),
    /// A T-junction that goes with the group (no angle keeping): the Tracks ending there,
    /// and those running through it, which are cut.
    Carry {
        ends: Vec<&'a Track>,
        through: Vec<&'a Track>,
    },
}

/// One end of a moved segment where the group meets copper that stays put.
struct Joint<'a> {
    member: usize,
    at: Point,
    meets: Meets<'a>,
    /// Which way a mitred connector from a fixed end leans along the segment: `1.0`
    /// inward (the default), `-1.0` outward where inward would run back over copper
    /// already at the end.
    lean: f64,
}

impl Joint<'_> {
    /// Where the segment meets the line of a neighbour that keeps it, before the drag, and
    /// how far back along that line it may go.
    fn stretch(&self) -> Option<(V, Point)> {
        match &self.meets {
            Meets::Stretch { far, .. } => Some((vec(self.at), *far)),
            Meets::Arc(arc) => Some((arc.corner, arc.far)),
            _ => None,
        }
    }
}

/// Moves `members` (and `object`) by `m`, resolving their outer ends by the slide rules.
/// With `options.preserve_angle` the drag stops where a neighbour runs out; `plan.by`
/// says how far it got.
pub(super) fn run(
    pcb: &PcbDocument,
    copper: &Copper,
    members: &[Track],
    object: Option<Item>,
    m: Point,
    options: Options,
    mut new_id: impl FnMut() -> Uuid,
) -> Plan {
    let tracks = members;
    let ids: Vec<Uuid> = members.iter().map(|t| t.uuid).collect();
    let preserve = options.preserve_angle;
    let mut joints = Vec::new();
    for (i, t) in tracks.iter().enumerate() {
        let (a, b) = t.geometry.ends();
        for at in [a, b] {
            let shared = tracks.iter().enumerate().any(|(j, o)| {
                let (p, q) = o.geometry.ends();
                j != i && o.layer == t.layer && (p == at || q == at)
            });
            let items = copper.items_at(t.layer, at);
            if shared || object.is_some_and(|o| items.contains(&o)) {
                continue;
            }
            let here = junction::meeting(pcb, copper, t, at, &ids);
            let line = matches!(t.geometry, TrackGeometry::Line { .. });
            let meets = match &here.ends[..] {
                _ if here.solid => Meets::Fixed,
                _ if here.is_junction() && here.held => Meets::Fixed,
                [] if here.through.is_empty() => Meets::Free,
                [n] if here.through.is_empty() => {
                    let arc = (preserve && line && m != Point::default())
                        .then(|| arcs::beside(pcb, copper, t, at, n, members))
                        .flatten();
                    arc.map_or_else(|| classify(t, at, n, preserve), Meets::Arc)
                }
                _ if !preserve || !line => Meets::Carry {
                    ends: here.ends.clone(),
                    through: here.through.clone(),
                },
                _ => match junction::rail(pcb, copper, &here, at) {
                    Some(rail) if !parallel(t, rail.ends) => Meets::Slide(rail),
                    _ => Meets::Fixed,
                },
            };
            let lean = match meets {
                Meets::Fixed => lean(t, at, here.ends.iter().chain(&here.through), m),
                _ => 1.0,
            };
            joints.push(Joint {
                member: i,
                at,
                meets,
                lean,
            });
        }
    }

    let branches = junction::branches(pcb, copper, members, object);

    let at_fraction = |k: f64| -> Vec<V> {
        let mv = scale(vec(m), k);
        joints
            .iter()
            .map(|j| resolve(&tracks[j.member], j, mv, options))
            .collect()
    };
    let mut k = 1.0_f64;
    // How long each moved segment is before the drag, and how much of that the whole
    // offset takes; only of those that shrink.
    let mut shrinks: Vec<(usize, f64, f64)> = Vec::new();
    if preserve {
        let one = at_fraction(1.0);
        for (j, p1) in joints.iter().zip(&one) {
            if let Some((at, far)) = j.stretch() {
                let v = unit(sub(at, vec(far)));
                let g0 = dot(sub(at, vec(far)), v);
                let g1 = dot(sub(*p1, vec(far)), v);
                if g1 < 0.0 {
                    k = k.min(g0 / (g0 - g1));
                }
            }
        }
        // A branch squeezed to nothing stops the drag as a neighbour does.
        for b in &branches {
            let Some(far) = b.far else { continue };
            let Some(p1) = meets_moved(tracks, b, vec(m)) else {
                continue;
            };
            let v = unit(sub(vec(b.at), vec(far)));
            let g0 = dot(sub(vec(b.at), vec(far)), v);
            let g1 = dot(sub(p1, vec(far)), v);
            if g1 < 0.0 {
                k = k.min(g0 / (g0 - g1));
            }
        }
        for (i, t) in tracks.iter().enumerate() {
            if !matches!(t.geometry, TrackGeometry::Line { .. }) {
                continue;
            }
            let (a, b) = t.geometry.ends();
            let u = unit(sub(vec(b), vec(a)));
            let start_at = |e: Point| {
                (joints.iter())
                    .find(|j| j.member == i && j.at == e)
                    .and_then(Joint::stretch)
                    .map_or(vec(e), |(at, _)| at)
            };
            let h0 = dot(sub(start_at(b), start_at(a)), u);
            let end_at = |e: Point| {
                joints
                    .iter()
                    .zip(&one)
                    .find(|(j, _)| j.member == i && j.at == e)
                    .map_or(add(vec(e), vec(m)), |(_, p)| *p)
            };
            let h1 = dot(sub(end_at(b), end_at(a)), u);
            if h1 < h0 {
                shrinks.push((i, h0, h0 - h1));
            }
        }
        k = used_up(k.max(0.0), &shrinks, vec(m).0.hypot(vec(m).1));
    }
    let m = if k == 1.0 { m } else { point(scale(vec(m), k)) };
    let mv = vec(m);
    let mut ends: Vec<V> = joints
        .iter()
        .map(|j| resolve(&tracks[j.member], j, mv, options))
        .collect();
    let moved_ends: Vec<(V, V)> = (tracks.iter().enumerate())
        .map(|(i, t)| {
            let (a, b) = t.geometry.ends();
            let end = |e: Point| {
                (joints.iter().zip(&ends))
                    .find(|(j, _)| j.member == i && j.at == e)
                    .map_or(add(vec(e), mv), |(_, p)| *p)
            };
            (end(a), end(b))
        })
        .collect();
    let mut riding = ride(tracks, &branches, &moved_ends, mv, options);

    let mut plan = Plan {
        by: m,
        ..Plan::default()
    };
    // A segment with nothing left goes, and both its ends meet in one point.
    for &(i, h0, less) in &shrinks {
        if h0 - k * less > SNAP {
            continue;
        }
        let own: Vec<usize> = (0..joints.len())
            .filter(|&j| joints[j].member == i)
            .collect();
        let (a, b) = tracks[i].geometry.ends();
        // An end that goes with the group is where the group puts it.
        let carried = ([a, b].into_iter())
            .find(|e| !own.iter().any(|&j| joints[j].at == *e))
            .map(|e| {
                (riding.iter())
                    .find(|r| r.branch.at == e && !r.connected)
                    .map_or(e + m, |r| point(r.to))
            });
        let far = own.iter().find_map(|&j| {
            let (at, far) = joints[j].stretch()?;
            gone(at, far, ends[j]).then_some(far)
        });
        let at = match (carried, far) {
            (Some(at), Some(far)) if at != far => continue,
            (Some(at), _) | (None, Some(at)) => at,
            (None, None) => point(ends[own[0]]),
        };
        for j in own {
            ends[j] = vec(at);
        }
        for r in riding
            .iter_mut()
            .filter(|r| r.member.uuid == tracks[i].uuid)
        {
            r.to = vec(at);
        }
        plan.collapsed.push((tracks[i].uuid, at));
    }
    // Each member's ends: a joint's resolved point, else moved with the group.
    for (i, t) in tracks.iter().enumerate() {
        if plan.collapsed.iter().any(|(uuid, _)| *uuid == t.uuid) {
            if pcb.track(t.uuid).is_some() {
                plan.deleted.push(t.uuid);
            }
            continue;
        }
        let mut moved = (*t).clone();
        moved.geometry = map_ends(t.geometry, |e| {
            joints
                .iter()
                .zip(&ends)
                .find(|(j, _)| j.member == i && j.at == e)
                .map_or_else(
                    // Two halves of a through Track go on meeting at the junction.
                    || {
                        (riding.iter())
                            .find(|r| r.branch.at == e && !r.connected)
                            .map_or(e + m, |r| point(r.to))
                    },
                    |(j, p)| match j.stretch() {
                        Some((at, far)) if gone(at, far, *p) => far,
                        _ => point(*p),
                    },
                )
        });
        // The second part of a Track cut at the junction is new.
        if pcb.track(moved.uuid).is_some() {
            plan.modify(moved);
        } else {
            plan.created.push(moved);
        }
    }
    let connect = |plan: &mut Plan, t: &Track, from: Point, to: Point, id: Uuid| {
        plan.created.push(Track {
            teardrop: t.teardrop,
            uuid: id,
            locked: false,
            layer: t.layer,
            net: t.net,
            width: t.width,
            geometry: TrackGeometry::Line { from, to },
        });
    };
    for r in &riding {
        let to = point(r.to);
        if !r.connected {
            match r.branch.far {
                Some(far) if gone(vec(r.branch.at), far, r.to) => {
                    plan.modified.retain(|o| o.uuid != r.branch.track.uuid);
                    plan.deleted.push(r.branch.track.uuid);
                }
                _ => restretch(&mut plan, r.branch.track, r.branch.at, to),
            }
        } else if to != r.branch.at {
            connect(&mut plan, r.member, r.branch.at, to, new_id());
        }
    }
    let touch = |plan: &mut Plan, t: &Track, at: Point| {
        plan.touched.push(Touched {
            layer: t.layer,
            at,
            shape: Shape::Sharp,
        });
    };
    for (j, p) in joints.iter().zip(&ends) {
        let t = &tracks[j.member];
        match &j.meets {
            Meets::Free => {}
            Meets::Arc(beside) => {
                let arc = beside.arc;
                plan.deleted.push(arc.uuid);
                if gone(beside.corner, beside.far, *p) {
                    if let Some(n) = beside.beyond {
                        plan.modified.retain(|o| o.uuid != n.uuid);
                        plan.deleted.push(n.uuid);
                    }
                    touch(&mut plan, t, beside.far);
                    continue;
                }
                let to = point(*p);
                match beside.beyond {
                    Some(n) => restretch(&mut plan, n, beside.other, to),
                    None => connect(&mut plan, arc, beside.other, to, new_id()),
                }
                plan.touched.push(Touched {
                    layer: t.layer,
                    at: to,
                    shape: Shape::Arc(arc.clone()),
                });
            }
            Meets::Fixed => {
                let to = point(*p);
                // A connector running back over the whole Track beyond a fixed end
                // (square ones run along the normal, so they can) finds that copper
                // already there.
                let there = super::ending_at(pcb, copper, t.layer, j.at).any(|o| {
                    let (a, b) = o.geometry.ends();
                    matches!(o.geometry, TrackGeometry::Line { .. })
                        && ((a, b) == (j.at, to) || (b, a) == (j.at, to))
                });
                if to != j.at && !there {
                    touch(&mut plan, t, j.at);
                    touch(&mut plan, t, to);
                    connect(&mut plan, t, j.at, to, new_id());
                }
            }
            Meets::Stretch { neighbour, far } => {
                if gone(vec(j.at), *far, *p) {
                    plan.modified.retain(|o| o.uuid != neighbour.uuid);
                    plan.deleted.push(neighbour.uuid);
                    touch(&mut plan, t, *far);
                } else {
                    let to = point(*p);
                    touch(&mut plan, t, to);
                    restretch(&mut plan, neighbour, j.at, to);
                }
            }
            Meets::Follow { neighbour } => {
                touch(&mut plan, t, j.at + m);
                restretch(&mut plan, neighbour, j.at, j.at + m);
            }
            Meets::Slide(rail) => {
                let to = point(*p);
                let stop = rail_stop(rail, along(t), add(vec(j.at), mv));
                if let Some(stop) = stop {
                    if to != stop {
                        touch(&mut plan, t, to);
                        connect(&mut plan, t, stop, to, new_id());
                    }
                } else if rail
                    .halves
                    .iter()
                    .any(|(_, far)| junction::on_line(j.at, *far, to))
                {
                    for (half, _) in &rail.halves {
                        let half = pcb.track(*half).expect("a Track at the junction");
                        restretch(&mut plan, half, j.at, to);
                    }
                }
            }
            Meets::Carry { ends, through } => {
                for o in ends {
                    restretch(&mut plan, o, j.at, j.at + m);
                }
                for o in through {
                    let (from, to) = o.geometry.ends();
                    let mut first = (*o).clone();
                    first.geometry = TrackGeometry::Line { from, to: j.at + m };
                    plan.modify(first);
                    connect(&mut plan, o, j.at + m, to, new_id());
                }
            }
        }
    }
    if let Some(item) = object {
        move_object(pcb, &mut plan, item, m);
    }
    plan
}

/// How much of an offset of length `offset` a drag takes, `k` of it being where a
/// neighbour stops it: no further than where one of the segments that shrink (each its
/// length and how much of that the whole offset takes) has nothing left, and all the way
/// there when it would leave a segment shorter than [`MIN_LENGTH`].
fn used_up(k: f64, shrinks: &[(usize, f64, f64)], offset: f64) -> f64 {
    let zero = |&(_, length, less): &(usize, f64, f64)| length / less;
    let k = shrinks.iter().map(zero).fold(k, f64::min);
    (shrinks.iter())
        .filter(|&&(_, length, less)| length - k * less < MIN_LENGTH)
        .map(zero)
        .filter(|z| (z - k) * offset <= 2.0 * MIN_LENGTH)
        .reduce(f64::min)
        .unwrap_or(k)
}

/// A branch as the moved Tracks leave it.
struct Riding<'a> {
    branch: &'a Branch<'a>,
    /// The moved Track it is on.
    member: &'a Track,
    /// Where on it the branch's end goes, or the connector from its fixed end.
    to: V,
    /// Whether the end stays and a connector joins it.
    connected: bool,
}

/// Where each of `branches` goes, the moved Tracks now having the ends `moved`.
fn ride<'a>(
    tracks: &'a [Track],
    branches: &'a [Branch<'a>],
    moved: &[(V, V)],
    mv: V,
    options: Options,
) -> Vec<Riding<'a>> {
    let mut out: Vec<Riding<'a>> = Vec::new();
    for branch in branches {
        let on: Vec<usize> = (0..tracks.len())
            .filter(|&i| carries(&tracks[i], branch))
            .collect();
        let Some(&first) = on.first() else { continue };
        let member = &tracks[first];
        let ride = |to: V| Riding {
            branch,
            member,
            to,
            connected: false,
        };
        if !options.preserve_angle && branch.far.is_some() {
            out.push(ride(add(vec(branch.at), mv)));
            continue;
        }
        let within = |p: V| {
            on.iter().any(|&i| {
                let (a, b) = moved[i];
                let u = unit(sub(b, a));
                (-0.5..=dot(sub(b, a), u) + 0.5).contains(&dot(sub(p, a), u))
            })
        };
        if let Some(to) = meets_moved(tracks, branch, mv)
            && within(to)
        {
            out.push(ride(to));
            continue;
        }
        if out.iter().any(|r| r.connected && r.branch.at == branch.at) {
            continue;
        }
        let there: Vec<&Track> = (branches.iter())
            .filter(|b| b.at == branch.at)
            .map(|b| b.track)
            .collect();
        let to = if options.preserve_angle {
            // The whole moved line where two halves of it meet at the branch.
            let line = on[1..].iter().fold(moved[first], |line, &i| {
                let u = unit(sub(line.1, line.0));
                let s = |p: V| dot(sub(p, line.0), u);
                [moved[i].0, moved[i].1].iter().fold(line, |(a, b), &p| {
                    if s(p) < s(a) {
                        (p, b)
                    } else if s(p) > s(b) {
                        (a, p)
                    } else {
                        (a, b)
                    }
                })
            });
            junction::connector(branch.at, line, options.miter, &there)
        } else {
            add(vec(branch.at), mv)
        };
        out.push(Riding {
            connected: true,
            ..ride(to)
        });
    }
    out
}

/// Whether `branch`'s end is on `t`.
fn carries(t: &Track, branch: &Branch<'_>) -> bool {
    let (a, b) = t.geometry.ends();
    t.layer == branch.track.layer
        && matches!(t.geometry, TrackGeometry::Line { .. })
        && junction::on_line(a, b, branch.at)
}

/// Where the line of `branch` meets the line of the Track it is on, moved by `mv`; `None`
/// where they are parallel or it keeps no line.
fn meets_moved(tracks: &[Track], branch: &Branch<'_>, mv: V) -> Option<V> {
    let t = tracks.iter().find(|t| carries(t, branch))?;
    let u = along(t);
    cross_at(add(vec(branch.at), mv), u, vec(branch.at), vec(branch.far?))
}

/// The unit direction of `t` from its start to its end.
fn along(t: &Track) -> V {
    let (a, b) = t.geometry.ends();
    unit(sub(vec(b), vec(a)))
}

/// Where the line through `p` along `u` meets the line through `a` and `b`.
fn cross_at(p: V, u: V, a: V, b: V) -> Option<V> {
    let w = sub(a, b);
    let denom = cross(u, w);
    if (denom / w.0.hypot(w.1)).abs() < 1e-6 {
        return None;
    }
    let s = cross(sub(b, p), w) / denom;
    Some(add(p, scale(u, s)))
}

/// Whether the line of `t` never meets the one from `a` to `b`.
fn parallel(t: &Track, (a, b): (Point, Point)) -> bool {
    cross_at(vec(a), along(t), vec(a), vec(b)).is_none()
}

/// The end of `rail` that a line through `moved` along `u` would pass: `None` where it
/// meets the rail between its ends.
fn rail_stop(rail: &Rail, u: V, moved: V) -> Option<Point> {
    let (a, b) = rail.ends;
    let p = cross_at(moved, u, vec(a), vec(b))?;
    let v = unit(sub(vec(b), vec(a)));
    let s = dot(sub(p, vec(a)), v);
    if s < -0.5 {
        Some(a)
    } else if s > dot(sub(vec(b), vec(a)), v) + 0.5 {
        Some(b)
    } else {
        None
    }
}

/// Moves `neighbour`'s end at `at` to `to`, on top of earlier changes to it; a neighbour
/// left with no length goes.
fn restretch(plan: &mut Plan, neighbour: &Track, at: Point, to: Point) {
    if plan.deleted.contains(&neighbour.uuid) {
        return;
    }
    let current = plan
        .modified
        .iter()
        .find(|o| o.uuid == neighbour.uuid)
        .cloned()
        .unwrap_or_else(|| neighbour.clone());
    let mut moved = current.clone();
    moved.geometry = map_ends(current.geometry, |e| if e == at { to } else { e });
    if super::zero(&moved) {
        plan.modified.retain(|o| o.uuid != neighbour.uuid);
        plan.deleted.push(neighbour.uuid);
    } else {
        plan.modify(moved);
    }
}

/// Whether a stretched neighbour from `far` to `at`, its end now at `p`, has shrunk to
/// nothing (or past it).
fn gone(at: V, far: Point, p: V) -> bool {
    let v = unit(sub(at, vec(far)));
    dot(sub(p, vec(far)), v) <= SNAP
}

fn classify<'a>(t: &Track, at: Point, n: &'a Track, preserve: bool) -> Meets<'a> {
    let TrackGeometry::Line { from, to } = n.geometry else {
        return Meets::Fixed;
    };
    if n.locked {
        return Meets::Fixed;
    }
    let line = matches!(t.geometry, TrackGeometry::Line { .. });
    if !preserve || !line {
        return Meets::Follow { neighbour: n };
    }
    let far = if from == at { to } else { from };
    let (a, b) = t.geometry.ends();
    let along = unit(sub(vec(b), vec(a)));
    let across = sub(vec(far), vec(at));
    if (cross(along, across)).abs() < SNAP {
        // Parallel: its line never meets the moved segment's.
        return Meets::Fixed;
    }
    Meets::Stretch { neighbour: n, far }
}

/// Which way a mitred connector from the fixed end `at` of `t` leans when the group
/// moves by `m` (see [`Joint::lean`]): outward when the inward lean would run along a
/// straight Track in `others`, such as the rest of the Track beyond a Via. The lean
/// doesn't change as the drag is cut back, since that only shortens `m`.
fn lean<'a>(t: &Track, at: Point, others: impl Iterator<Item = &'a &'a Track>, m: Point) -> f64 {
    let (a, b) = t.geometry.ends();
    let other = if a == at { b } else { a };
    let u = unit(sub(vec(other), vec(at)));
    let n = (-u.1, u.0);
    let d = dot(vec(m), n);
    let inward = unit(add(scale(n, d.signum()), u));
    let mut others = others;
    let retraced = others.any(|o| {
        let TrackGeometry::Line { from, to } = o.geometry else {
            return false;
        };
        [from, to].into_iter().any(|beyond| {
            let v = unit(sub(vec(beyond), vec(at)));
            cross(inward, v).abs() < 1e-6 && dot(inward, v) > 0.0
        })
    });
    if retraced { -1.0 } else { 1.0 }
}

/// Where the line through `p` along `u` meets the one through `at` and `far`, which is not
/// parallel to it.
fn along_line(p: V, u: V, at: V, far: Point) -> V {
    let w = sub(at, vec(far));
    let s = cross(sub(vec(far), p), w) / cross(u, w);
    add(p, scale(u, s))
}

/// Where the joint `j` of `t` goes when the group moves by `mv`.
fn resolve(t: &Track, j: &Joint<'_>, mv: V, options: Options) -> V {
    let at = vec(j.at);
    let moved = add(at, mv);
    let (a, b) = t.geometry.ends();
    let line = matches!(t.geometry, TrackGeometry::Line { .. });
    let other = if a == j.at { b } else { a };
    // Inward along the segment, from this end.
    let u = unit(sub(vec(other), at));
    // Where a connector from the fixed point `from` meets the moved line.
    let connected = |from: V| {
        let n = (-u.1, u.0);
        let d = dot(sub(moved, from), n);
        let side = scale(n, d);
        if options.miter {
            add(add(from, side), scale(u, d.abs() * j.lean))
        } else {
            add(from, side)
        }
    };
    match &j.meets {
        Meets::Free | Meets::Follow { .. } | Meets::Carry { .. } => moved,
        Meets::Slide(rail) => match rail_stop(rail, u, moved) {
            Some(stop) => connected(vec(stop)),
            None => cross_at(moved, u, vec(rail.ends.0), vec(rail.ends.1)).unwrap_or(moved),
        },
        Meets::Fixed if options.preserve_angle && line => connected(at),
        Meets::Fixed => moved,
        // The moved segment's line, met with the one its neighbour keeps.
        Meets::Stretch { far, .. } => along_line(moved, u, at, *far),
        Meets::Arc(arc) => along_line(moved, u, arc.corner, arc.far),
    }
}
