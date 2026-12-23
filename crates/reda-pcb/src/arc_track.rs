//! Arc Tracks in the other Track rules ([arc tracks]):
//! two arcs of one circle merged into one, an arc broken at a point on it, the part of an
//! arc between two of its points, and an arc given a new radius. Each works on the true
//! circle; the ends land on whole nanometres and the sweeps on whole millidegrees.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{PcbDocument, Track, TrackGeometry, Uuid};

use crate::Copper;
use crate::copper::Item;

/// How far a merged arc may stray from the two it replaces: the rounding of their ends to
/// whole nanometres and of their sweeps to whole millidegrees moves each arc's centre a
/// little.
pub const MERGE_TOLERANCE: f64 = 10.0;

/// The sweep from `joint` along `g` to its far end, and that far end; `None` when
/// `joint` is not an end of the arc.
fn leaving(g: &TrackGeometry, joint: Point) -> Option<(Point, Millideg)> {
    let TrackGeometry::Arc { from, to, sweep } = *g else {
        return None;
    };
    if from == joint {
        Some((to, sweep))
    } else if to == joint {
        Some((from, Millideg(-sweep.0)))
    } else {
        None
    }
}

/// Where `p` (in floating point) is from the arc `g`'s true circle within its span.
fn off(g: &TrackGeometry, p: [f64; 2]) -> f64 {
    g.arc().map_or(f64::INFINITY, |arc| arc.nearest(p).1)
}

fn middle(g: &TrackGeometry) -> [f64; 2] {
    g.arc().map_or([0.0; 2], |arc| arc.at(0.5))
}

/// Two arcs that meet end to end at `joint`, on one circle (the same centre and radius)
/// and turning the same way, as one arc from `a`'s far end to `b`'s far end. `None` when
/// they are not, or when together they would close the circle.
pub fn merged(a: &TrackGeometry, b: &TrackGeometry, joint: Point) -> Option<TrackGeometry> {
    let (start, back) = leaving(a, joint)?;
    let (end, on) = leaving(b, joint)?;
    // `a` runs from `start` to the joint, sweeping the reverse of `back`.
    let first = Millideg(-back.0);
    if first.0.signum() != on.0.signum() || start == end {
        return None;
    }
    let sweep = Millideg(first.0 + on.0);
    if sweep.0.abs() >= 360_000 {
        return None;
    }
    let whole = TrackGeometry::Arc {
        from: start,
        to: end,
        sweep,
    };
    let joint_f = [joint.x.0 as f64, joint.y.0 as f64];
    let fits = [joint_f, middle(a), middle(b)]
        .iter()
        .all(|p| off(&whole, *p) <= MERGE_TOLERANCE);
    fits.then_some(whole)
}

/// The arc broken at its point nearest `at`, into the part from its start to that point
/// and the part from there to its end. An error when that point is an end, or when either
/// part would sweep less than a millidegree.
pub fn split(g: &TrackGeometry, at: Point) -> Result<(TrackGeometry, TrackGeometry), String> {
    let TrackGeometry::Arc { from, to, sweep } = *g else {
        return Err("not an arc".into());
    };
    let arc = g.arc().ok_or("the arc has no sweep")?;
    let t = g.fraction_at(at);
    let first = Millideg((sweep.0 as f64 * t).round() as i64);
    let second = Millideg(sweep.0 - first.0);
    if first.0 == 0 || second.0 == 0 {
        return Err("the break must be inside the arc".into());
    }
    let p = arc.at(first.0 as f64 / sweep.0 as f64);
    let vertex = Point::new(Nm(p[0].round() as i64), Nm(p[1].round() as i64));
    if vertex == from || vertex == to {
        return Err("the break must be inside the arc".into());
    }
    Ok((
        TrackGeometry::Arc {
            from,
            to: vertex,
            sweep: first,
        },
        TrackGeometry::Arc {
            from: vertex,
            to,
            sweep: second,
        },
    ))
}

/// The part of `g` from its point `p` to its point `q` (both on it), running the same way:
/// a line's piece, or an arc's sweeping the matching share of its turn (a straight piece
/// when that share rounds to nothing).
pub fn part(g: &TrackGeometry, p: Point, q: Point) -> TrackGeometry {
    match *g {
        TrackGeometry::Line { .. } => TrackGeometry::Line { from: p, to: q },
        TrackGeometry::Arc { sweep, .. } => {
            let share = g.fraction_at(q) - g.fraction_at(p);
            let sweep = Millideg((sweep.0 as f64 * share).round() as i64);
            if sweep.0 == 0 {
                TrackGeometry::Line { from: p, to: q }
            } else {
                TrackGeometry::Arc {
                    from: p,
                    to: q,
                    sweep,
                }
            }
        }
    }
}

/// An arc's centreline radius, in nm; `None` for a line.
pub fn radius(g: &TrackGeometry) -> Option<f64> {
    g.arc().map(|arc| arc.radius)
}

/// The two end tangents of an arc of under a half turn, and how its radius follows from
/// the corner where they meet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tangents {
    /// Where the two tangents meet, in nm: on the line from the centre through the middle.
    pub corner: (f64, f64),
    /// The unit direction from there to the centre.
    pub inward: (f64, f64),
    pub radius: f64,
    /// `tan(θ/2)`: the distance from the corner to each end, per radius.
    pub half: f64,
    /// `1/cos(θ/2) − 1`: the distance from the corner to the arc's middle, per radius.
    pub rise: f64,
}

impl Tangents {
    /// Those of `g`. An error for a line, and for an arc of a half turn or more, whose
    /// tangents never meet ahead of it.
    pub fn of(g: &TrackGeometry) -> Result<Tangents, String> {
        let arc = g.arc().ok_or("only an Arc Track has a radius")?;
        let theta = arc.sweep.abs();
        if theta >= std::f64::consts::PI - 1e-9 {
            return Err(
                "an arc of a half turn or more keeps its radius: its tangents never meet".into(),
            );
        }
        let sec = 1.0 / (theta / 2.0).cos();
        let mid = arc.at(0.5);
        let (dx, dy) = (mid[0] - arc.centre[0], mid[1] - arc.centre[1]);
        Ok(Tangents {
            corner: (arc.centre[0] + dx * sec, arc.centre[1] + dy * sec),
            inward: (-dx / arc.radius, -dy / arc.radius),
            radius: arc.radius,
            half: (theta / 2.0).tan(),
            rise: sec - 1.0,
        })
    }

    /// The distance from the corner to each end.
    pub fn tangent(&self) -> f64 {
        self.radius * self.half
    }
}

/// The arc with its centreline radius set to `radius`, keeping its sweep and the corner
/// where its two end tangents meet, so the tangents (and the lines of neighbours along
/// them) stay: each end slides along its tangent. An error for an arc of a half turn or
/// more, whose tangents never meet ahead of it.
pub fn with_radius(g: &TrackGeometry, radius: Nm) -> Result<TrackGeometry, String> {
    let TrackGeometry::Arc { from, to, sweep } = *g else {
        return Err("only an Arc Track has a radius".into());
    };
    let tangents = Tangents::of(g)?;
    if radius.0 <= 0 {
        return Err("a radius must be positive".into());
    }
    let corner = [tangents.corner.0, tangents.corner.1];
    // Each end lies R·tan(θ/2) back from the corner along its tangent.
    let k = radius.0 as f64 / tangents.radius;
    let moved = |end: Point| {
        let (ex, ey) = (end.x.0 as f64 - corner[0], end.y.0 as f64 - corner[1]);
        Point::new(
            Nm((corner[0] + ex * k).round() as i64),
            Nm((corner[1] + ey * k).round() as i64),
        )
    };
    let (new_from, new_to) = (moved(from), moved(to));
    if new_from == new_to {
        return Err("the radius is too small for the arc".into());
    }
    Ok(TrackGeometry::Arc {
        from: new_from,
        to: new_to,
        sweep,
    })
}

/// Tracks as reshaping arcs leaves them, over the board's.
#[derive(Clone, Debug, Default)]
pub(crate) struct Reshaped {
    pub changed: BTreeMap<Uuid, Track>,
    /// Straight pieces from an end that stays put to the smaller arc.
    pub created: Vec<Track>,
    /// Neighbours with no length left, and an arc made sharp.
    pub deleted: BTreeSet<Uuid>,
}

impl Reshaped {
    fn current(&self, pcb: &PcbDocument, uuid: Uuid) -> Option<Track> {
        if self.deleted.contains(&uuid) {
            return None;
        }
        (self.changed.get(&uuid).cloned()).or_else(|| pcb.track(uuid).cloned())
    }

    /// Writes `track`, or takes it away when it has no length left.
    fn write(&mut self, track: Track) {
        let (a, b) = track.geometry.ends();
        if a == b {
            self.changed.remove(&track.uuid);
            if self.created.iter().any(|t| t.uuid == track.uuid) {
                self.created.retain(|t| t.uuid != track.uuid);
            } else {
                self.deleted.insert(track.uuid);
            }
        } else if let Some(t) = self.created.iter_mut().find(|t| t.uuid == track.uuid) {
            *t = track;
        } else {
            self.changed.insert(track.uuid, track);
        }
    }
}

/// What holds an end of an arc.
#[derive(Clone, Debug)]
pub(crate) enum End {
    /// Nothing is there: the end slides along its tangent.
    Free,
    /// A straight neighbour on the tangent, which keeps its line; `far` is its other end.
    Line { track: Track, far: Point },
    /// Something else, for this reason: the end stays, and a straight piece joins it to a
    /// smaller arc.
    Held(String),
}

impl End {
    /// The most the distance from the corner to this end can be; it is `now` now.
    pub fn room(&self, now: f64) -> f64 {
        match self {
            End::Free => f64::INFINITY,
            End::Line { track, .. } => {
                let (a, b) = track.geometry.ends();
                now + distance(a, b)
            }
            End::Held(_) => now,
        }
    }
}

fn distance(a: Point, b: Point) -> f64 {
    ((a.x.0 - b.x.0) as f64).hypot((a.y.0 - b.y.0) as f64)
}

/// Whether something ends part way along `arc`, a branch or a Via, which a new radius
/// would leave behind.
pub(crate) fn carries(pcb: &PcbDocument, copper: &Copper, arc: &Track) -> bool {
    let (p, q) = arc.geometry.ends();
    let on = |at: Point| at != p && at != q && crate::route::at_joint(pcb, arc.uuid, at);
    (copper.contacts(Item::Track { uuid: arc.uuid })).any(|i| match i {
        Item::Track { uuid } => pcb.track(uuid).is_some_and(|t| {
            let (a, b) = t.geometry.ends();
            t.layer == arc.layer && (on(a) || on(b))
        }),
        Item::Via { uuid } => pcb.via(uuid).is_some_and(|v| on(v.at)),
        Item::FreePad { uuid } => pcb.free_pad(uuid).is_some_and(|p| on(p.at)),
        _ => false,
    })
}

/// What holds each end of `arc`, as `state` leaves the board. A locked neighbour holds its
/// end when `locked_holds`.
pub(crate) fn ends(
    pcb: &PcbDocument,
    copper: &Copper,
    arc: &Track,
    locked_holds: bool,
    state: &Reshaped,
) -> [End; 2] {
    let (from, to) = arc.geometry.ends();
    let corner = Tangents::of(&arc.geometry).map(|t| t.corner);
    [from, to].map(|at| {
        let place = format!("the arc's end at ({}, {}) nm", at.x.0, at.y.0);
        let solid = copper.items_at(arc.layer, at).into_iter().any(|i| {
            matches!(
                i,
                Item::Pad { .. } | Item::FreePad { .. } | Item::Via { .. }
            )
        });
        if solid {
            return End::Held(format!("{place} is on a Pad or Via, which holds it"));
        }
        let on_board = (copper.items_at(arc.layer, at).into_iter())
            .filter_map(|i| match i {
                Item::Track { uuid } if !state.changed.contains_key(&uuid) => Some(uuid),
                _ => None,
            })
            .filter_map(|uuid| state.current(pcb, uuid));
        let mut here: Vec<Track> = on_board
            .chain(state.changed.values().cloned())
            .chain(state.created.iter().cloned())
            .filter(|t| t.layer == arc.layer && t.net == arc.net && t.uuid != arc.uuid)
            .filter(|t| t.geometry.runs_through(at))
            .collect();
        let Some(track) = here.pop() else {
            return End::Free;
        };
        let (a, b) = track.geometry.ends();
        if !here.is_empty() || (a != at && b != at) {
            return End::Held(format!("{place} is a branch"));
        }
        if matches!(track.geometry, TrackGeometry::Arc { .. }) {
            return End::Held("the arc's neighbour is another arc, which holds its end".into());
        }
        if track.locked && locked_holds {
            return End::Held(format!("{place} is on a locked Track"));
        }
        let far = if a == at { b } else { a };
        // On the tangent: straight on from the neighbour to the corner.
        let on = corner.as_ref().is_ok_and(|c| {
            let u = [(at.x.0 - far.x.0) as f64, (at.y.0 - far.y.0) as f64];
            let w = [c.0 - at.x.0 as f64, c.1 - at.y.0 as f64];
            let len = u[0].hypot(u[1]);
            len > 0.0
                && (u[0] * w[0] + u[1] * w[1]) > 0.0
                && ((u[0] * w[1] - u[1] * w[0]) / len).abs() <= 2.0 + 1e-3 * w[0].hypot(w[1])
        });
        if !on {
            return End::Held(format!("{place} is not tangent to its neighbour"));
        }
        End::Line { track, far }
    })
}

/// How far past an end's room the rounding to whole nanometres may put it.
const SLACK: f64 = 3.0;

/// Gives `arc` the centreline `radius` in `state`: [`with_radius`], each end in `ends`
/// doing as [`End`] says. An error where an end has no room for it.
pub(crate) fn reshape(
    arc: &Track,
    radius: Nm,
    ends: [End; 2],
    state: &mut Reshaped,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Result<(), String> {
    let TrackGeometry::Arc { sweep, .. } = arc.geometry else {
        return Err("only an Arc Track has a radius".into());
    };
    let (old, new) = (
        arc.geometry.ends(),
        with_radius(&arc.geometry, radius)?.ends(),
    );
    let corner = Tangents::of(&arc.geometry)?.corner;
    let corner = Point::new(Nm(corner.0.round() as i64), Nm(corner.1.round() as i64));
    let mut at = [new.0, new.1];
    for ((end, was), now) in ends.iter().zip([old.0, old.1]).zip(&mut at) {
        // How much of the end's line is left, from where it can't go past.
        let (stop, reason) = match end {
            End::Free => continue,
            End::Line { far, .. } => (*far, "the radius leaves no room for the arc's neighbour"),
            End::Held(reason) => (was, reason.as_str()),
        };
        let left = distance(corner, stop) - distance(corner, *now);
        if left < -SLACK {
            return Err(reason.into());
        }
        if left <= SLACK {
            *now = stop;
        }
    }
    if at[0] == at[1] {
        return Err("the radius is too small for the arc".into());
    }
    for ((end, was), now) in ends.into_iter().zip([old.0, old.1]).zip(at) {
        follow(arc, end, was, now, state, new_id);
    }
    state.write(Track {
        geometry: TrackGeometry::Arc {
            from: at[0],
            to: at[1],
            sweep,
        },
        ..arc.clone()
    });
    Ok(())
}

/// Replaces `arc` in `state` by the sharp corner where its tangents meet.
pub(crate) fn sharpen(
    arc: &Track,
    tangents: &Tangents,
    ends: [End; 2],
    state: &mut Reshaped,
    new_id: &mut dyn FnMut() -> Uuid,
) {
    let (x, y) = tangents.corner;
    let corner = Point::new(Nm(x.round() as i64), Nm(y.round() as i64));
    let (from, to) = arc.geometry.ends();
    for (end, was) in ends.into_iter().zip([from, to]) {
        follow(arc, end, was, corner, state, new_id);
    }
    state.changed.remove(&arc.uuid);
    state.deleted.insert(arc.uuid);
}

/// Takes what is at an arc's `end` from `was` to `now`.
fn follow(
    arc: &Track,
    end: End,
    was: Point,
    now: Point,
    state: &mut Reshaped,
    new_id: &mut dyn FnMut() -> Uuid,
) {
    if was == now {
        return;
    }
    match end {
        End::Free => {}
        End::Line { mut track, .. } => {
            let (a, b) = track.geometry.ends();
            track.geometry = if a == was {
                TrackGeometry::Line { from: now, to: b }
            } else {
                TrackGeometry::Line { from: a, to: now }
            };
            state.write(track);
        }
        End::Held(_) => state.created.push(Track {
            uuid: new_id(),
            locked: false,
            geometry: TrackGeometry::Line { from: was, to: now },
            ..arc.clone()
        }),
    }
}

/// Gives the Arc Track `arc` the centreline `radius` in `state`, as dragging the arc to it
/// does ([`crate::drag`]): its straight neighbours keep their lines and follow, and an end
/// on a Pad, a Via, a branch or another arc stays, a straight piece joining it to a
/// smaller arc. An error where there is no room for the radius.
pub(crate) fn set_radius(
    pcb: &PcbDocument,
    copper: &Copper,
    arc: Uuid,
    radius: Nm,
    state: &mut Reshaped,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Result<(), String> {
    let track = (state.current(pcb, arc)).ok_or_else(|| format!("no Track has UUID {arc}"))?;
    if carries(pcb, copper, &track) {
        return Err("a branch or Via on the arc holds it".into());
    }
    let ends = ends(pcb, copper, &track, false, state);
    reshape(&track, radius, ends, state, new_id)
}
