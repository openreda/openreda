//! Converting the corners of existing Tracks (`pcb.track.set_corners`): a sharp corner rounded into
//! a tangent Arc Track, or an Arc Track straightened back into the sharp corner where its
//! two tangents meet.
//!
//! - **A plain corner** is two Tracks of one Net, Layer and width meeting end to end with
//!   nothing else there. The corners taken are those of the given Tracks: a given straight
//!   Track's two ends, and for `straight` each given arc and each arc at the end of a given
//!   straight Track.
//! - **Left alone and counted:** a T-junction (a third Track there, or one running
//!   through), a corner on a Pad, Free Pad or Via, a width change and a corner with a
//!   locked Track, in that order of precedence. So is a corner that can't be converted:
//!   one whose arc can't fit even the half-width floor, an arc of a half turn or more, whose
//!   tangents never meet, and one whose new copper would break clearance.
//! - **`arc`:** the radius is the given one, [`ARC_RADIUS`] by default, shrunk so the arc
//!   fits its legs; a leg whose other end is rounded too gives each corner half of itself.
//!   Below half the Track width the corner stays sharp. Where the arc would break the Track
//!   Tool's rules, the radius halves, down to the floor, until it keeps them.
//! - **`straight`:** each arc's ends stay; a straight neighbour along its tangent runs on to
//!   the corner, and any other end gets a new straight Track to it.
//!
//! Every corner is worked out on the board as it was, so the result does not depend on
//! the order they are taken in, apart from the clearance between two Nets' new copper.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::geom::grown::Shape;
use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{PcbDocument, Track, TrackGeometry, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::tally::Tally;
use super::{check_geometry, point, push};
use crate::copper::shape::BoardShape as _;
use crate::copper::{Copper, Item};

/// The largest centreline radius a rounded corner gets by default: the shipped value of
/// `pcb.route.arc_radius`.
pub const ARC_RADIUS: Nm = Nm(1_000_000);

/// How far a straight neighbour's line may miss an arc's corner and still run on to it:
/// the rounding of the arc's ends to whole nanometres turns its tangents a little.
const ON_TANGENT: f64 = 10.0;

/// Which way `pcb.track.set_corners` converts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CornerStyle {
    /// Each sharp corner becomes a tangent Arc Track.
    Arc,
    /// Each Arc Track becomes the sharp corner where its tangents meet.
    Straight,
}

/// The corners left as they were, by why.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct LeftAlone {
    /// A third Track meets there, or runs through.
    pub t_junctions: usize,
    /// The corner is on a Pad, Free Pad or Via.
    pub pads_and_vias: usize,
    /// The two Tracks differ in width.
    pub width_changes: usize,
    /// A Track of the corner is locked, or a Tuning Pattern's.
    pub locked: usize,
    /// The new copper would break clearance (or another of the Track Tool's rules).
    pub clearance: usize,
    /// `arc`: the legs can't fit even an arc of half the Track width. `straight`: the arc
    /// turns half a turn or more, so its tangents never meet.
    pub no_room: usize,
}

impl LeftAlone {
    /// How many corners were left in all.
    pub fn total(&self) -> usize {
        self.t_junctions
            + self.pads_and_vias
            + self.width_changes
            + self.locked
            + self.clearance
            + self.no_room
    }

    fn count(&mut self, why: Why) {
        *match why {
            Why::TJunction => &mut self.t_junctions,
            Why::PadOrVia => &mut self.pads_and_vias,
            Why::WidthChange => &mut self.width_changes,
            Why::Locked => &mut self.locked,
            Why::Clearance => &mut self.clearance,
            Why::NoRoom => &mut self.no_room,
        } += 1;
    }
}

/// What converting the corners of the given Tracks does.
#[derive(Debug, Default)]
pub struct CornerSetting {
    /// How many corners were converted.
    pub converted: usize,
    pub left_alone: LeftAlone,
    /// The Tracks set to new ends or deleted, sorted.
    pub changed: Vec<Uuid>,
    /// The Commands that write it: `pcb.track.set`, `.add` and `.delete`.
    pub steps: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    TJunction,
    PadOrVia,
    WidthChange,
    Locked,
    Clearance,
    NoRoom,
}

/// What meets a Track's end.
enum Joint {
    /// Nothing: a free end.
    Free,
    /// Only a Pad, Free Pad or Via.
    OnPad,
    /// A plain corner with this other Track.
    Plain(Track),
    /// A corner left alone.
    Left(Why),
    /// Another Net's copper: a short, not a corner.
    Other,
}

/// The corners of `tracks` converted to `style`, arcs of at most `radius`. Tracks that are
/// not on the board are left out; the caller checks them.
pub fn set_corners(
    copper: &Copper,
    pcb: &PcbDocument,
    tracks: &[Uuid],
    style: CornerStyle,
    radius: Nm,
) -> CornerSetting {
    let given: BTreeSet<Uuid> = tracks
        .iter()
        .copied()
        .filter(|t| pcb.track(*t).is_some() && pcb.pattern_of_track(*t).is_none())
        .collect();
    let mut edits = Edits::default();
    let mut out = CornerSetting::default();
    match style {
        CornerStyle::Arc => round(copper, pcb, &given, radius, &mut edits, &mut out),
        CornerStyle::Straight => straighten(copper, pcb, &given, &mut edits, &mut out),
    }
    edits.write(pcb, &mut out);
    out
}

/// What meets `track`'s end `at` on its Layer.
fn joint(copper: &Copper, pcb: &PcbDocument, track: &Track, at: Point) -> Joint {
    let items = copper.items_at(track.layer, at);
    let held = items.iter().any(|i| {
        matches!(
            i,
            Item::Pad { .. } | Item::FreePad { .. } | Item::Via { .. }
        )
    });
    let mut ends = Vec::new();
    let mut through = false;
    for item in items {
        let Item::Track { uuid } = item else {
            continue;
        };
        if uuid == track.uuid {
            continue;
        }
        let Some(other) = pcb.track(uuid) else {
            continue;
        };
        let (a, b) = other.geometry.ends();
        if a == at || b == at {
            ends.push(other.clone());
        } else if passes(pcb, other, at) {
            through = true;
        }
    }
    if through || ends.len() > 1 {
        return Joint::Left(Why::TJunction);
    }
    let Some(other) = ends.pop() else {
        return if held { Joint::OnPad } else { Joint::Free };
    };
    if other.net != track.net {
        Joint::Other
    } else if held {
        Joint::Left(Why::PadOrVia)
    } else if other.width != track.width {
        Joint::Left(Why::WidthChange)
    } else if other.locked || track.locked || pcb.pattern_of_track(other.uuid).is_some() {
        Joint::Left(Why::Locked)
    } else {
        Joint::Plain(other)
    }
}

/// Whether `at` lies on `track`'s centreline, as a joint sees it.
fn passes(pcb: &PcbDocument, track: &Track, at: Point) -> bool {
    match track.geometry {
        TrackGeometry::Line { .. } => super::board::at_joint(pcb, track.uuid, at),
        TrackGeometry::Arc { .. } => track.geometry.runs_through(at),
    }
}

fn f(p: Point) -> [f64; 2] {
    [p.x.0 as f64, p.y.0 as f64]
}

fn whole(p: [f64; 2]) -> Point {
    Point::new(Nm(p[0].round() as i64), Nm(p[1].round() as i64))
}

/// The end of a straight Track other than `at`.
fn far_end(track: &Track, at: Point) -> Point {
    let (a, b) = track.geometry.ends();
    if a == at { b } else { a }
}

/// The new ends of the Tracks a run changes, the Tracks it adds and deletes, and the new
/// copper laid so far (for the clearance between two Nets' new copper).
#[derive(Default)]
struct Edits {
    ends: BTreeMap<Uuid, BTreeMap<Point, Point>>,
    added: Vec<(Track, TrackGeometry)>,
    deleted: BTreeSet<Uuid>,
    laid: Vec<(Uuid, Option<Uuid>, Shape)>,
}

impl Edits {
    fn move_end(&mut self, track: Uuid, was: Point, now: Point) {
        self.ends.entry(track).or_default().insert(was, now);
    }

    /// Whether `geometry` as a Track like `like` keeps the Track Tool's rules against the
    /// board, leaving out `ignore`, and against the new copper laid so far.
    fn clear(
        &self,
        copper: &Copper,
        pcb: &PcbDocument,
        like: &Track,
        ignore: &[Uuid],
        geometry: &TrackGeometry,
    ) -> bool {
        let tally = Tally::default();
        let track = (like.layer, like.width, like.net);
        check_geometry(copper, pcb, track, ignore, geometry, &tally).is_empty()
            && !push::too_close(
                pcb,
                track,
                Shape::track(geometry, like.width),
                &self.laid,
                &tally,
            )
    }

    fn lay(&mut self, like: &Track, geometry: TrackGeometry) {
        self.laid
            .push((like.layer, like.net, Shape::track(&geometry, like.width)));
        self.added.push((like.clone(), geometry));
    }

    /// The Commands: each changed Track set to its new ends (or deleted where they meet),
    /// then the new Tracks, then the deleted ones.
    fn write(self, pcb: &PcbDocument, out: &mut CornerSetting) {
        let mut deleted = self.deleted;
        let mut changed = BTreeSet::new();
        for (uuid, moves) in &self.ends {
            let Some(track) = pcb.track(*uuid) else {
                continue;
            };
            let (from, to) = track.geometry.ends();
            let new = |p: Point| moves.get(&p).copied().unwrap_or(p);
            let (start, end) = (new(from), new(to));
            changed.insert(*uuid);
            if start == end {
                deleted.insert(*uuid);
                continue;
            }
            out.steps.push(json!({"id": "pcb.track.set", "params": {
                "tracks": [uuid], "start": point(start), "end": point(end)}}));
        }
        for (like, geometry) in &self.added {
            let (from, to) = geometry.ends();
            let mut first = point(from);
            if let TrackGeometry::Arc { sweep, .. } = geometry {
                first["sweep"] = json!(sweep.0);
            }
            out.steps.push(json!({"id": "pcb.track.add", "params": {
                "net": like.net, "layer": like.layer, "width": like.width.0,
                "points": [first, point(to)]}}));
        }
        if !deleted.is_empty() {
            out.steps.push(json!({"id": "pcb.track.delete", "params": {
                "tracks": deleted.iter().collect::<Vec<_>>()}}));
        }
        changed.extend(deleted);
        out.changed = changed.into_iter().collect();
    }
}

/// A sharp corner to round: the given straight Track `a` and its plain neighbour `b`,
/// meeting at `at`.
struct Sharp {
    a: Track,
    b: Track,
    at: Point,
}

/// The signed turn from `a`'s direction into `at` to `b`'s direction out of it, in
/// radians; `None` when the two run straight on.
fn turn(sharp: &Sharp) -> Option<f64> {
    let (p, q) = (
        f(far_end(&sharp.a, sharp.at)),
        f(far_end(&sharp.b, sharp.at)),
    );
    let j = f(sharp.at);
    let (ax, ay) = (j[0] - p[0], j[1] - p[1]);
    let (bx, by) = (q[0] - j[0], q[1] - j[1]);
    let theta = (ax * by - ay * bx).atan2(ax * bx + ay * by);
    let millideg = (theta.to_degrees() * 1000.0).round();
    (millideg != 0.0).then_some(theta)
}

fn round(
    copper: &Copper,
    pcb: &PcbDocument,
    given: &BTreeSet<Uuid>,
    radius: Nm,
    edits: &mut Edits,
    out: &mut CornerSetting,
) {
    // Every corner of the given straight Tracks, once each by Layer and place, in the
    // order of the Tracks' UUIDs and ends, which a turned or mirrored board keeps.
    let mut seen: BTreeSet<(Uuid, Point)> = BTreeSet::new();
    let mut corners: Vec<((Uuid, Point), Result<Sharp, Why>)> = Vec::new();
    for uuid in given {
        let track = pcb.track(*uuid).expect("a given Track");
        if !matches!(track.geometry, TrackGeometry::Line { .. }) {
            continue;
        }
        let (from, to) = track.geometry.ends();
        for at in [from, to] {
            let key = (track.layer, at);
            if seen.contains(&key) {
                continue;
            }
            let found = match joint(copper, pcb, track, at) {
                Joint::Plain(other) => {
                    if !matches!(other.geometry, TrackGeometry::Line { .. }) {
                        continue;
                    }
                    Ok(Sharp {
                        a: track.clone(),
                        b: other,
                        at,
                    })
                }
                Joint::Left(why) => Err(why),
                Joint::Free | Joint::OnPad | Joint::Other => continue,
            };
            if found.as_ref().is_ok_and(|s| turn(s).is_none()) {
                continue;
            }
            seen.insert(key);
            corners.push((key, found));
        }
    }
    let rounded: BTreeSet<(Uuid, Point)> = corners
        .iter()
        .filter(|(_, c)| c.is_ok())
        .map(|(k, _)| *k)
        .collect();
    for ((layer, _), corner) in &corners {
        let sharp = match corner {
            Err(why) => {
                out.left_alone.count(*why);
                continue;
            }
            Ok(sharp) => sharp,
        };
        // Each leg: how much of it the corner may take, and the point it may go to.
        let leg = |t: &Track| {
            let far = far_end(t, sharp.at);
            let length = t.geometry.length();
            if rounded.contains(&(*layer, far)) {
                let (p, q) = (f(far), f(sharp.at));
                (
                    length / 2.0,
                    whole([(p[0] + q[0]) / 2.0, (p[1] + q[1]) / 2.0]),
                )
            } else {
                (length, far)
            }
        };
        let theta = turn(sharp).expect("a turning corner");
        let half = (theta.abs() / 2.0).tan();
        let ((room_a, stop_a), (room_b, stop_b)) = (leg(&sharp.a), leg(&sharp.b));
        let fits = room_a.min(room_b) / half;
        let floor = sharp.a.width.0 as f64 / 2.0;
        let largest = (radius.0 as f64).min(fits);
        if largest < floor {
            out.left_alone.count(Why::NoRoom);
            continue;
        }
        let along = |stop: Point, room: f64, r: f64| {
            let t = r * half;
            if t >= room - 0.5 {
                return stop;
            }
            let (j, s) = (f(sharp.at), f(stop));
            let k = t / room;
            whole([j[0] + (s[0] - j[0]) * k, j[1] + (s[1] - j[1]) * k])
        };
        let sweep = Millideg((theta.to_degrees() * 1000.0).round() as i64);
        let ignore = [sharp.a.uuid, sharp.b.uuid];
        let mut tries = Vec::new();
        let mut r = largest;
        while r > floor {
            tries.push(r);
            r /= 2.0;
        }
        tries.push(floor);
        let found = tries.into_iter().find_map(|r| {
            let (from, to) = (along(stop_a, room_a, r), along(stop_b, room_b, r));
            let arc = TrackGeometry::Arc { from, to, sweep };
            (from != to && edits.clear(copper, pcb, &sharp.a, &ignore, &arc)).then_some(arc)
        });
        let Some(arc) = found else {
            out.left_alone.count(Why::Clearance);
            continue;
        };
        let (from, to) = arc.ends();
        edits.move_end(sharp.a.uuid, sharp.at, from);
        edits.move_end(sharp.b.uuid, sharp.at, to);
        edits.lay(&sharp.a, arc);
        out.converted += 1;
    }
}

fn straighten(
    copper: &Copper,
    pcb: &PcbDocument,
    given: &BTreeSet<Uuid>,
    edits: &mut Edits,
    out: &mut CornerSetting,
) {
    // The given arcs, and the arcs at the plain ends of the given straight Tracks.
    let mut arcs = BTreeSet::new();
    for uuid in given {
        let track = pcb.track(*uuid).expect("a given Track");
        match track.geometry {
            TrackGeometry::Arc { .. } => {
                arcs.insert(*uuid);
            }
            TrackGeometry::Line { from, to } => {
                for at in [from, to] {
                    if let Joint::Plain(other) = joint(copper, pcb, track, at)
                        && matches!(other.geometry, TrackGeometry::Arc { .. })
                    {
                        arcs.insert(other.uuid);
                    }
                }
            }
        }
    }
    for uuid in arcs {
        let arc = pcb.track(uuid).expect("an arc on the board");
        match straightened(copper, pcb, arc, edits) {
            Ok(()) => out.converted += 1,
            Err(Some(why)) => out.left_alone.count(why),
            Err(None) => {}
        }
    }
}

/// `arc` replaced by the sharp corner where its tangents meet, into `edits`; why not when
/// it is left alone (`None` for an end on another Net's copper, which is no corner).
fn straightened(
    copper: &Copper,
    pcb: &PcbDocument,
    arc: &Track,
    edits: &mut Edits,
) -> Result<(), Option<Why>> {
    if arc.locked {
        return Err(Some(Why::Locked));
    }
    let core = arc.geometry.arc().ok_or(Some(Why::NoRoom))?;
    let theta = core.sweep.abs();
    if theta >= std::f64::consts::PI - 1e-9 {
        return Err(Some(Why::NoRoom));
    }
    let (from, to) = arc.geometry.ends();
    let mut neighbours = Vec::new();
    for at in [from, to] {
        neighbours.push(match joint(copper, pcb, arc, at) {
            Joint::Free => None,
            Joint::Plain(other) => Some(other),
            Joint::OnPad => return Err(Some(Why::PadOrVia)),
            Joint::Left(why) => return Err(Some(why)),
            Joint::Other => return Err(None),
        });
    }
    // The corner lies on the bisector, R / cos(θ/2) from the centre.
    let mid = core.at(0.5);
    let corner = whole([
        core.centre[0] + (mid[0] - core.centre[0]) / (theta / 2.0).cos(),
        core.centre[1] + (mid[1] - core.centre[1]) / (theta / 2.0).cos(),
    ]);
    // Each end: the straight neighbour running on to the corner, or a new leg to it.
    let mut runs = Vec::new();
    let mut legs = Vec::new();
    for (at, neighbour) in [from, to].into_iter().zip(neighbours) {
        let leg = TrackGeometry::Line {
            from: at,
            to: corner,
        };
        if !edits.clear(copper, pcb, arc, &[arc.uuid], &leg) {
            return Err(Some(Why::Clearance));
        }
        match neighbour {
            Some(n) if along_tangent(&n, at, corner) => runs.push((n.uuid, at)),
            _ => legs.push(leg),
        }
    }
    for (track, at) in runs {
        edits.move_end(track, at, corner);
        let piece = TrackGeometry::Line {
            from: at,
            to: corner,
        };
        edits
            .laid
            .push((arc.layer, arc.net, Shape::track(&piece, arc.width)));
    }
    for leg in legs {
        edits.lay(arc, leg);
    }
    edits.deleted.insert(arc.uuid);
    Ok(())
}

/// Whether straight Track `n`, ending at `at`, runs on through `at` to `corner`.
fn along_tangent(n: &Track, at: Point, corner: Point) -> bool {
    if !matches!(n.geometry, TrackGeometry::Line { .. }) {
        return false;
    }
    let (p, j, c) = (f(far_end(n, at)), f(at), f(corner));
    let (dx, dy) = (j[0] - p[0], j[1] - p[1]);
    let (ex, ey) = (c[0] - j[0], c[1] - j[1]);
    let length = dx.hypot(dy);
    length > 0.0 && dx * ex + dy * ey > 0.0 && (dx * ey - dy * ex).abs() / length <= ON_TANGENT
}
