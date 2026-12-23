//! Arc Tracks under a drag.
//!
//! - **Dragging an arc** ([`resize`]) changes its radius: the arc's middle follows the
//!   pointer across it, and both neighbours keep their lines. An end on a Pad or a branch
//!   stays, a straight piece along the tangent joining it to a smaller arc. Under half the
//!   Track width the arc becomes the sharp corner where its tangents meet.
//! - **A segment sliding beside an arc** moves as if the arc were that sharp corner
//!   ([`beside`]). The corners a slide touches are then made again ([`round`]) by the
//!   Hugging Style: an arc keeps its radius where its legs have room (`mixed`, `rounded`),
//!   becomes the sharp corner in `45`, and in `rounded` each sharp corner becomes an arc.
//! - **Smooth** ([`smooth`]) turns a vertex into an arc whose middle follows the pointer.

use std::collections::VecDeque;

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Track, TrackGeometry, Uuid};

use super::translate::{V, cross, dot, point, sub, unit, vec};
use super::{Options, Plan, junction, merge};
use crate::arc_track::{self, Reshaped, Tangents};
use crate::copper::{Copper, Item};
use crate::route::arcs::{Legs, Want, fit_on, turn};
use crate::route::{Hugging, HuggingStyle, at_joint, micro_segment};

/// A corner a drag moved or made, for [`round`] to shape.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Touched {
    pub layer: Uuid,
    pub at: Point,
    pub shape: Shape,
}

/// What was at a touched corner, or is wanted there.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Shape {
    /// A sharp corner.
    Sharp,
    /// This Arc Track, which the plan holds as deleted until its corner is round again.
    Arc(Track),
    /// An arc of up to this radius (Smooth).
    Radius(Nm),
}

/// An arc tangent to a segment that slides: the corner it rounds, and what is past it.
pub(super) struct Beside<'a> {
    pub arc: &'a Track,
    /// Where its two tangents meet.
    pub corner: V,
    /// Its end away from the segment.
    pub other: Point,
    /// The straight neighbour that keeps its line there, if one can.
    pub beyond: Option<&'a Track>,
    /// How far back along that tangent the corner may go: `beyond`'s far end, or `other`.
    pub far: Point,
}

/// Whether `corner` lies straight on past `at` from `inner`, as the tangent of an arc
/// whose ends and sweep are rounded.
fn straight_on(inner: Point, at: Point, corner: V) -> bool {
    let u = unit(sub(vec(at), vec(inner)));
    let on = sub(corner, vec(at));
    dot(u, on) > 0.0 && cross(u, on).abs() <= 2.0 + 1e-3 * on.0.hypot(on.1)
}

/// The arc `arc` at the end `at` of the sliding segment `t` as the corner it rounds;
/// `None` where it can't follow: locked, not tangent, a half turn or more, with a branch
/// on it, or with one of the `members` at its other end.
pub(super) fn beside<'a>(
    pcb: &'a PcbDocument,
    copper: &Copper,
    t: &Track,
    at: Point,
    arc: &'a Track,
    members: &[Track],
) -> Option<Beside<'a>> {
    if arc.locked || arc.net != t.net || arc_track::carries(pcb, copper, arc) {
        return None;
    }
    let corner = Tangents::of(&arc.geometry).ok()?.corner;
    let (a, b) = t.geometry.ends();
    if !straight_on(if a == at { b } else { a }, at, corner) {
        return None;
    }
    let (p, q) = arc.geometry.ends();
    let other = if p == at { q } else { p };
    if members.iter().any(|m| {
        let (a, b) = m.geometry.ends();
        m.layer == arc.layer && (a == other || b == other)
    }) {
        return None;
    }
    let here = junction::meeting(pcb, copper, arc, other, &[]);
    let beyond = match &here.ends[..] {
        [n] if !here.solid && here.through.is_empty() && !n.locked && n.net == arc.net => {
            match n.geometry {
                TrackGeometry::Line { from, to } => {
                    let far = if from == other { to } else { from };
                    straight_on(far, other, corner).then_some((*n, far))
                }
                TrackGeometry::Arc { .. } => None,
            }
        }
        _ => None,
    };
    Some(Beside {
        arc,
        corner,
        other,
        beyond: beyond.map(|(n, _)| n),
        far: beyond.map_or(other, |(_, far)| far),
    })
}

/// A touched corner between two straight Tracks, ready to be rounded.
struct Vertex {
    at: Point,
    lines: [Uuid; 2],
    want: Want,
    arc: Option<Track>,
}

fn line_ends(t: &Track) -> Option<(Point, Point)> {
    match t.geometry {
        TrackGeometry::Line { from, to } => Some((from, to)),
        TrackGeometry::Arc { .. } => None,
    }
}

/// The Track `uuid` as `plan` leaves it.
fn planned<'a>(pcb: &'a PcbDocument, plan: &'a Plan, uuid: Uuid) -> Option<&'a Track> {
    (plan.modified.iter().chain(&plan.created))
        .find(|t| t.uuid == uuid)
        .or_else(|| pcb.track(uuid))
}

/// The touched corner as one to round: two straight Tracks of one Net and width meeting end
/// to end and nothing else there, and an arc to make of it.
fn vertex(
    pcb: &PcbDocument,
    copper: &Copper,
    plan: &Plan,
    touched: Touched,
    hugging: Hugging,
    moved: Option<Item>,
) -> Option<Vertex> {
    let Touched { layer, at, shape } = touched;
    let here = merge::after(pcb, copper, plan, layer, at);
    let [a, b] = &here[..] else { return None };
    let in_plan = |uuid: Uuid| {
        (plan.modified.iter().chain(&plan.created)).any(|t| t.uuid == uuid)
            || plan.deleted.contains(&uuid)
    };
    let fixed =
        |t: &Track| (t.locked || pcb.pattern_of_track(t.uuid).is_some()) && !in_plan(t.uuid);
    if a.net != b.net || a.width != b.width || fixed(a) || fixed(b) {
        return None;
    }
    line_ends(a).and(line_ends(b))?;
    let through = copper.items_at(layer, at).into_iter().any(|i| {
        matches!(i, Item::Track { uuid } if !in_plan(uuid)
            && uuid != a.uuid
            && uuid != b.uuid
            && pcb.track(uuid).is_some_and(|t| t.layer == layer && t.net == a.net)
            && at_joint(pcb, uuid, at))
    });
    if through || merge::solid(copper, plan, moved, layer, at) {
        return None;
    }
    let (radius, arc) = match shape {
        Shape::Sharp if hugging.style == HuggingStyle::Rounded => (hugging.arc_radius, None),
        Shape::Sharp => return None,
        Shape::Arc(arc) => {
            let radius = arc_track::radius(&arc.geometry)?;
            (Nm(radius.round() as i64), Some(arc))
        }
        Shape::Radius(radius) => (radius, None),
    };
    let width = arc.as_ref().map_or(a.width, |t| t.width).0 as f64;
    let floor = match hugging.style {
        HuggingStyle::Mixed => (width / 2.0).max(hugging.min_arc_ratio * width),
        _ => width / 2.0,
    };
    Some(Vertex {
        at,
        lines: [a.uuid, b.uuid],
        want: Want {
            radius,
            floor: Nm(floor.ceil() as i64),
        },
        arc,
    })
}

/// The `vertices` that share lines, in order along each run, with the lines either side of
/// each.
fn runs(vertices: &[Vertex]) -> Vec<(VecDeque<usize>, VecDeque<Uuid>)> {
    let mut used = vec![false; vertices.len()];
    let mut out = Vec::new();
    for start in 0..vertices.len() {
        if used[start] {
            continue;
        }
        used[start] = true;
        let mut along = VecDeque::from([start]);
        let mut lines = VecDeque::from(vertices[start].lines);
        for forward in [false, true] {
            loop {
                let line = if forward {
                    lines[lines.len() - 1]
                } else {
                    lines[0]
                };
                let next =
                    (0..vertices.len()).find(|&i| !used[i] && vertices[i].lines.contains(&line));
                let Some(next) = next else { break };
                used[next] = true;
                let [a, b] = vertices[next].lines;
                let beyond = if a == line { b } else { a };
                if forward {
                    along.push_back(next);
                    lines.push_back(beyond);
                } else {
                    along.push_front(next);
                    lines.push_front(beyond);
                }
            }
        }
        out.push((along, lines));
    }
    out
}

/// Shapes the corners `plan` touched by the Hugging Style. Where two arcs want more of the
/// line between them than it has, both shrink alike.
pub(super) fn round(
    pcb: &PcbDocument,
    copper: &Copper,
    plan: &mut Plan,
    hugging: Hugging,
    moved: Option<Item>,
    new_id: &mut dyn FnMut() -> Uuid,
) {
    let touched = std::mem::take(&mut plan.touched);
    let mut vertices: Vec<Vertex> = Vec::new();
    if hugging.style == HuggingStyle::Deg45 {
        return;
    }
    for t in touched {
        let known = |v: &Vertex| v.at == t.at;
        if hugging.style != HuggingStyle::Rounded && t.shape == Shape::Sharp {
            continue;
        }
        let Some(v) = vertex(pcb, copper, plan, t.clone(), hugging, moved) else {
            continue;
        };
        if !vertices.iter().any(|o| known(o) && o.lines == v.lines) {
            vertices.push(v);
        }
    }
    for (along, lines) in runs(&vertices) {
        let tracks: Vec<Track> = (lines.iter())
            .filter_map(|&u| planned(pcb, plan, u).cloned())
            .collect();
        if tracks.len() != lines.len() {
            continue;
        }
        let far = |t: &Track, at: Point| {
            let (a, b) = t.geometry.ends();
            if a == at { b } else { a }
        };
        let (first, last) = (along[0], along[along.len() - 1]);
        let mut points = vec![far(&tracks[0], vertices[first].at)];
        points.extend(along.iter().map(|&i| vertices[i].at));
        points.push(far(&tracks[tracks.len() - 1], vertices[last].at));
        let want =
            |i: usize| (i.checked_sub(1).and_then(|i| along.get(i))).map(|&v| vertices[v].want);
        // How much of each leg the corner at `i` asks for.
        let tangent = |i: usize| {
            let theta = turn(points[i - 1], points[i], points[i + 1]).unwrap_or(0.0);
            want(i).map_or(0.0, |w| w.radius.0 as f64) * (theta.abs() / 2.0).tan()
        };
        let micro = micro_segment(pcb, tracks[0].net).0 as f64;
        let legs = Legs {
            split: &|i| {
                let (a, b) = (tangent(i), tangent(i + 1));
                if a + b > 0.0 { a / (a + b) } else { 0.5 }
            },
            least: &|_, _, _| micro,
            slop: 5.0,
        };
        let fillets = fit_on(&points, &want, &legs, &mut |_, _| true);
        let at = |i: usize| fillets.iter().find(|f| f.vertex == i);
        for (k, t) in tracks.iter().enumerate() {
            let (from, to) = (points[k], points[k + 1]);
            let (start, end) = (
                at(k).map_or(from, |f| f.to),
                at(k + 1).map_or(to, |f| f.from),
            );
            if (start, end) == (from, to) {
                continue;
            }
            if start == end {
                plan.remove(t.uuid);
                continue;
            }
            let mut trimmed = t.clone();
            trimmed.geometry = if t.geometry.ends().0 == from {
                TrackGeometry::Line {
                    from: start,
                    to: end,
                }
            } else {
                TrackGeometry::Line {
                    from: end,
                    to: start,
                }
            };
            plan.put(trimmed);
        }
        for f in &fillets {
            let vertex = &vertices[along[f.vertex - 1]];
            match &vertex.arc {
                Some(arc) => {
                    let mut arc = arc.clone();
                    arc.geometry = running_as(f.geometry(), &arc.geometry);
                    plan.deleted.retain(|u| *u != arc.uuid);
                    plan.modify(arc);
                }
                None => {
                    let mut arc = tracks[f.vertex - 1].clone();
                    arc.uuid = new_id();
                    arc.locked = false;
                    arc.geometry = f.geometry();
                    plan.created.push(arc);
                }
            }
        }
    }
}

/// `arc` running the way `was` does: turning to the same side.
fn running_as(arc: TrackGeometry, was: &TrackGeometry) -> TrackGeometry {
    match (arc, was) {
        (TrackGeometry::Arc { from, to, sweep }, TrackGeometry::Arc { sweep: old, .. })
            if sweep.0.signum() != old.0.signum() =>
        {
            TrackGeometry::Arc {
                from: to,
                to: from,
                sweep: reda_model::geom::Millideg(-sweep.0),
            }
        }
        _ => arc,
    }
}

/// Drags the Arc Track `t` by `by`: its middle moves by the part of `by` along the line
/// from the corner of its tangents to its centre, which sets the radius. It stops where a
/// neighbour has no length left, and an end that stays put lets it only shrink.
pub(super) fn resize(
    pcb: &PcbDocument,
    copper: &Copper,
    t: &Track,
    by: Point,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Result<Plan, String> {
    let tangents = Tangents::of(&t.geometry)?;
    if arc_track::carries(pcb, copper, t) {
        return Err("a branch or Via on the arc holds it".into());
    }
    let (inward, rise) = (tangents.inward, tangents.rise);
    if rise <= 1e-9 {
        return Err("the arc is too flat to drag".into());
    }
    let mut state = Reshaped::default();
    let ends = arc_track::ends(pcb, copper, t, true, &state);
    let room = (ends.iter().map(|e| e.room(tangents.tangent()))).fold(f64::INFINITY, f64::min);
    let floor = t.width.0 as f64 / 2.0;
    let mut radius = tangents.radius + dot(vec(by), inward) / rise;
    radius = radius.min((room / tangents.half).max(0.0)).min(1e12);
    if radius < floor && ends.iter().any(|e| matches!(e, arc_track::End::Free)) {
        // A free end has no line for a sharp corner to run on.
        radius = floor.min(tangents.radius);
    }
    let sharp = radius < floor.min(tangents.radius);
    if sharp {
        radius = 0.0;
        arc_track::sharpen(t, &tangents, ends, &mut state, new_id);
    } else {
        arc_track::reshape(t, Nm(radius.round() as i64), ends, &mut state, new_id)?;
    }
    let across = (radius - tangents.radius) * rise;
    Ok(Plan {
        modified: state.changed.into_values().collect(),
        created: state.created,
        deleted: state.deleted.into_iter().collect(),
        by: point((inward.0 * across, inward.1 * across)),
        ..Plan::default()
    })
}

/// Turns the corner at `at` of the straight Tracks `a` and `b` into an arc whose middle is
/// `by` away, along the line that halves the corner: as large as the two allow, and none
/// (an empty plan) under half the Track width.
#[allow(clippy::too_many_arguments, reason = "a corner and the pointer")]
pub(super) fn smooth(
    pcb: &PcbDocument,
    copper: &Copper,
    a: &Track,
    b: &Track,
    at: Point,
    by: Point,
    options: Options,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Result<Plan, String> {
    let far = |t: &Track| line_ends(t).map(|(p, q)| if p == at { q } else { p });
    let (Some(p), Some(q)) = (far(a), far(b)) else {
        return Err("only a corner of two straight segments can be smoothed".into());
    };
    if a.net != b.net || a.width != b.width {
        return Err("a corner where the width changes can't be smoothed".into());
    }
    let theta = turn(p, at, q).ok_or("the two segments run straight on")?;
    let (u, v) = (unit(sub(vec(p), vec(at))), unit(sub(vec(q), vec(at))));
    let inward = unit((u.0 + v.0, u.1 + v.1));
    let rise = 1.0 / (theta / 2.0).cos() - 1.0;
    if inward == (0.0, 0.0) || rise <= 1e-9 {
        return Err("the two segments fold back or run straight on".into());
    }
    let radius = (dot(vec(by), inward) / rise).min(1e12);
    if radius < a.width.0 as f64 / 2.0 {
        return Ok(Plan::default());
    }
    let mut plan = Plan {
        modified: vec![a.clone(), b.clone()],
        touched: vec![Touched {
            layer: a.layer,
            at,
            shape: Shape::Radius(Nm(radius.round() as i64)),
        }],
        ..Plan::default()
    };
    // The pointer sizes it, so only the half-width floor holds.
    let sized = Hugging {
        style: HuggingStyle::Mixed,
        min_arc_ratio: 0.0,
        ..options.hugging
    };
    round(pcb, copper, &mut plan, sized, None, new_id);
    let made = (plan.created.iter()).find_map(|t| arc_track::radius(&t.geometry));
    let Some(made) = made else {
        return Ok(Plan::default());
    };
    plan.by = point((inward.0 * made * rise, inward.1 * made * rise));
    Ok(plan)
}
