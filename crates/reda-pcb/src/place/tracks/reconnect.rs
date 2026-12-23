//! Reconnect: a detached Track end routed to its
//! Pad's or Via's new place, on its Layer at its width, in `push` with the walk-around
//! fallback.
//!
//! - **The line the end belongs to is the route's leg,** as if it were being routed, so it
//!   folds where the way back runs along it. It first goes back to where a 45° path to
//!   the new place leaves it, so no hook is left behind. Past that it stays as it is:
//!   smoothing never touches board copper a route did not push, so `strong` acts as
//!   `weak` here and shapes only the new copper.
//! - **Ends side by side that went the same way go together** ([`comb`]): each leaves its
//!   line a little further back than the one behind it, so that their parallel 45° pieces
//!   keep their clearance. One at a time, the first could not know the room the rest need.
//! - **The result is checked again** as a drag's is. Copper that breaks a rule is not
//!   placed, and the end stays detached.

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{Track, TrackGeometry, Uuid};
use serde_json::Value;

use super::{Detached, Scratch};
use crate::copper::{Item, Proposal};
use crate::drag::{Plan, stop};
use crate::route::areas::{Follow, width_areas};
use crate::route::{
    Leg, LoopOptions, ObstacleMode, Pushed, Request, Smoothing, SmoothingOptions, Status, Step,
    commit_pushed, place, propose_with_vias,
};
use crate::rules::place::{Areas, Place};

/// The most Tracks of a line that take part in its reconnect.
const LONGEST_LINE: usize = 64;

/// Routes the detached `end` to its new place and writes it. `false` where there is no
/// legal path: nothing changes then.
pub(super) fn end(
    scratch: &mut Scratch,
    end: &Detached,
    smoothing: SmoothingOptions,
    limits: &mut stop::Limits,
) -> bool {
    let Some(line) = line(scratch, end) else {
        return false;
    };
    let smoothing = SmoothingOptions {
        route: match smoothing.route {
            Smoothing::Strong => Smoothing::Weak,
            other => other,
        },
        ..smoothing
    };
    let width = line.width;
    let follow = Follow::Chosen(width);
    if !line.rejoins(scratch, end, &width_areas(scratch.pcb())) {
        return false;
    }
    // The line comes off the board while it is routed on, as a route's leg does.
    let removed = Plan {
        deleted: line.tracks.iter().map(|t| t.uuid).collect(),
        ..Plan::default()
    };
    let back = Plan {
        created: line.tracks.clone(),
        ..Plan::default()
    };
    let mut legs = vec![retreat(&line.points, end.to, width)];
    if legs[0] != line.points {
        legs.push(line.points.clone());
    }
    for leg in legs {
        if !scratch.write(&removed) {
            return false;
        }
        let found = path(scratch, end, width, leg, smoothing, follow);
        assert!(scratch.write(&back), "Tracks just taken off go back");
        let Some((pieces, pushed)) = found else {
            continue;
        };
        let mut plan = relay(scratch, &line.tracks, &line.like, &pieces);
        let aside = laid_aside(scratch, &pushed);
        plan.modified.extend(aside.modified);
        plan.created.extend(aside.created);
        plan.deleted.extend(aside.deleted);
        plan.vias.extend(aside.vias);
        if keeps_rules(scratch, &plan, limits) && scratch.write(&plan) {
            return true;
        }
    }
    false
}

/// One end of a [`comb`]: its line, whose last piece runs up or across to it.
struct Tooth {
    end: Detached,
    line: Line,
    /// The line's points without those it runs straight on through.
    points: Vec<Point>,
    /// The unit direction its last piece goes in.
    way: (i64, i64),
}

impl Tooth {
    /// `end` as a tooth, where its line ends in a level or upright piece of its own.
    fn of(scratch: &Scratch, end: &Detached, areas: &Areas) -> Option<Tooth> {
        let line = line(scratch, end)?;
        if line.tracks.is_empty() || !line.rejoins(scratch, end, areas) {
            return None;
        }
        let points = straightened(&line.points);
        let [.., a, b] = points[..] else {
            return None;
        };
        let way = (b - a).x.0.signum().abs() + (b - a).y.0.signum().abs();
        (way == 1).then(|| Tooth {
            end: *end,
            way: ((b - a).x.0.signum(), (b - a).y.0.signum()),
            line,
            points,
        })
    }

    /// How far `p` lies along the last piece's way, and to the left of it.
    fn place(&self, p: Point) -> (i64, i64) {
        let (x, y) = self.way;
        (p.x.0 * x + p.y.0 * y, p.y.0 * x - p.x.0 * y)
    }

    /// The point at `along`, `left`, as [`place`](Self::place) counts them.
    fn point(&self, along: i64, left: i64) -> Point {
        let (x, y) = self.way;
        Point::new(Nm(along * x - left * y), Nm(along * y + left * x))
    }

    /// The line that leaves its last piece at `along` for the end's new place: 45° over to
    /// it, then on along it.
    fn laid(&self, along: i64) -> Vec<Point> {
        let left = self.place(self.end.at).1;
        let to = self.place(self.end.to).1;
        let mut points = self.points[..self.points.len() - 1].to_vec();
        points.push(self.point(along, left));
        points.push(self.point(along + (to - left).abs(), to));
        points.push(self.end.to);
        points.dedup();
        straightened(&points)
    }
}

/// Reconnects together those of `ends` that lie side by side and went the same way, as a
/// Footprint's row of Pads takes them: 45° pieces side by side lie closer than the lines
/// they join, so each end leaves its line further back than the one behind it. Returns the
/// ends still to do: a row with no such way is left as it was.
pub(super) fn combs(
    scratch: &mut Scratch,
    ends: Vec<Detached>,
    limits: &mut stop::Limits,
) -> Vec<Detached> {
    let areas = width_areas(scratch.pcb());
    let mut rows: Vec<Vec<Tooth>> = Vec::new();
    for end in &ends {
        let Some(tooth) = Tooth::of(scratch, end, &areas) else {
            continue;
        };
        let key = |t: &Tooth| (t.end.layer, t.way, t.end.to - t.end.at);
        match rows.iter_mut().find(|r| key(&r[0]) == key(&tooth)) {
            Some(row) => row.push(tooth),
            None => rows.push(vec![tooth]),
        }
    }
    let mut left = ends;
    for row in rows.into_iter().filter(|r| r.len() > 1) {
        let done: Vec<Point> = row.iter().map(|t| t.end.at).collect();
        let layer = row[0].end.layer;
        if comb(scratch, row, limits) {
            left.retain(|e| e.layer != layer || !done.contains(&e.at));
        }
    }
    left
}

/// Reconnects `row`, the hindmost first: each end leaves its line where the 45° piece to
/// its new place begins, or as much further back as its clearance to the 45° piece behind
/// it and to the board asks. `false`, and nothing written, where one has no such place.
fn comb(scratch: &mut Scratch, mut row: Vec<Tooth>, limits: &mut stop::Limits) -> bool {
    let side = |t: &Tooth| t.place(t.end.to).1 - t.place(t.end.at).1;
    let over = side(&row[0]);
    row.sort_by_key(|t| over.signum() * t.place(t.end.at).1);
    let own: Vec<Uuid> = (row.iter().flat_map(|t| &t.line.tracks))
        .map(|t| t.uuid)
        .collect();
    let mut plan = Plan::default();
    let mut behind: Option<(i64, usize)> = None;
    for i in 0..row.len() {
        let t = &row[i];
        let width = t.line.width;
        let from = t.place(t.points[t.points.len() - 2]).0;
        let least = from + width.0;
        let (at, to) = (t.place(t.end.at).0, t.place(t.end.to).0);
        let mut along = at.min(to - over.abs());
        if let Some((last, j)) = behind.filter(|_| over != 0) {
            let u = &row[j];
            let apart = (t.place(t.end.at).1 - u.place(u.end.at).1).abs();
            let clearance = {
                let pcb = scratch.pcb();
                let areas = crate::diff_pair::coupling::gap_areas(pcb);
                // The pieces run from one end to the other: the most asked at either.
                [t.end.at, t.end.to]
                    .map(|p| {
                        let (layer, areas) = (t.end.layer, &areas.at(p));
                        let place = Place { layer, areas };
                        crate::rules::clearance_at(pcb, Some(t.end.net), Some(u.end.net), place)
                    })
                    .into_iter()
                    .max()
                    .expect("two ends")
            };
            let need = clearance.0 as f64 + (width.0 + u.line.width.0) as f64 / 2.0;
            // The pieces lie (apart + step) / √2 apart; a nanometre more for rounding.
            let step = (need * std::f64::consts::SQRT_2 - apart as f64).ceil() as i64 + 1;
            along = along.min(last - step.max(0));
        }
        let kept = t.points.len() - 2;
        let clear = |along: i64| {
            t.laid(along)[kept..].windows(2).all(|w| {
                let proposal = Proposal::Track {
                    layer: t.end.layer,
                    geometry: TrackGeometry::Line {
                        from: w[0],
                        to: w[1],
                    },
                    width,
                    net: Some(t.end.net),
                };
                (scratch.copper.clearance(scratch.pcb(), &proposal, &own)).is_empty()
            })
        };
        // Back past what is beside the way over, such as the Pads behind, half a width at
        // a time and then to within a few micrometres.
        let mut blocked = None;
        while along >= least && !clear(along) {
            blocked = Some(along);
            along -= width.0 / 2;
        }
        if along < least {
            return false;
        }
        if let Some(mut far) = blocked {
            while far - along > 5_000 {
                let middle = along + (far - along) / 2;
                if clear(middle) {
                    along = middle;
                } else {
                    far = middle;
                }
            }
        }
        behind = Some((along, i));
        let pieces: Vec<Piece> = (t.laid(along).windows(2))
            .map(|w| (w[0], w[1], width))
            .collect();
        let laid = relay(scratch, &t.line.tracks, &t.line.like, &pieces);
        plan.modified.extend(laid.modified);
        plan.created.extend(laid.created);
        plan.deleted.extend(laid.deleted);
    }
    let on_place = |t: &Tooth| {
        let items = scratch.copper.items_at(t.end.layer, t.end.to);
        items.contains(&t.end.from)
    };
    row.iter().all(on_place) && keeps_rules(scratch, &plan, limits) && scratch.write(&plan)
}

/// A stretch of straight copper and its width.
type Piece = (Point, Point, Nm);

/// The path from the end of `leg` to the detached `end`'s new place, as the pieces of the
/// whole line, and the neighbours it pushes.
fn path(
    scratch: &Scratch,
    end: &Detached,
    width: Nm,
    points: Vec<Point>,
    smoothing: SmoothingOptions,
    follow: Follow,
) -> Option<(Vec<Piece>, Vec<Pushed>)> {
    let (copper, pcb) = (&scratch.copper, scratch.pcb());
    let mut leg = Leg::new(end.layer, width, points);
    let start = *leg.points.last()?;
    let mut steps: Vec<Step> = Vec::new();
    let mut pushed = Vec::new();
    if start != end.to {
        let request = Request {
            mode: ObstacleMode::Push,
            lookahead: false,
            auto_terminate: false,
            loops: LoopOptions {
                enabled: false,
                ..LoopOptions::default()
            },
            leg: leg.points.clone(),
            smoothing,
            change_layer: false,
            follow,
            ..Request::new(start, end.to, end.layer, width, Some(end.net))
        };
        let ends: Vec<(Uuid, Point)> = leg.points.iter().map(|p| (end.layer, *p)).collect();
        let found = propose_with_vias(copper, pcb, &request, &[], &ends);
        if !found.blocked.is_empty() || !found.obstacles.is_empty() || found.status != Status::Clear
        {
            return None;
        }
        place(&mut steps, &mut leg, &found);
        pushed = found.pushed;
    }
    let reached = *leg.points.last()?;
    if !copper.items_at(end.layer, reached).contains(&end.from) {
        return None;
    }
    steps.push(Step::Leg(leg));
    let pieces = steps
        .iter()
        .filter_map(|s| match s {
            Step::Leg(l) => Some(l),
            Step::Via(..) => None,
        })
        .flat_map(|l| {
            let corners = straightened(&l.points);
            let pieces = corners.windows(2).map(|w| (w[0], w[1], l.width));
            pieces.collect::<Vec<_>>()
        })
        .collect();
    Some((pieces, pushed))
}

/// `points` without those a straight stretch runs on through.
fn straightened(points: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for &p in points {
        while let [.., a, b] = out[..] {
            let (u, v) = (b - a, p - b);
            let (ux, uy) = (i128::from(u.x.0), i128::from(u.y.0));
            let (vx, vy) = (i128::from(v.x.0), i128::from(v.y.0));
            if ux * vy != uy * vx || ux * vx + uy * vy < 0 {
                break;
            }
            out.pop();
        }
        out.push(p);
    }
    out
}

/// The line a detached end belongs to, from its far joint to the end.
struct Line {
    /// Its Tracks in order; none where the end can only be routed on from.
    tracks: Vec<Track>,
    points: Vec<Point>,
    /// What new Tracks are like.
    like: Track,
    width: Nm,
}

impl Line {
    /// Whether the rules take new copper at the line's width where `end` is: at another
    /// width the end could only be joined against the rules.
    fn rejoins(&self, scratch: &Scratch, end: &Detached, areas: &Areas) -> bool {
        let inside = areas.at(end.at);
        let follow = Follow::Chosen(self.width);
        follow.width(scratch.pcb(), Some(end.net), end.layer, &inside) == self.width
    }
}

/// The line of straight unlocked Tracks of one width that ends at the detached `end` and
/// touches nothing on its way: up to its first joint, a change of width, an Arc Track, or
/// locked or Tuning Pattern copper. `None` where no Track ends there any more.
fn line(scratch: &Scratch, end: &Detached) -> Option<Line> {
    let (pcb, copper) = (scratch.pcb(), &scratch.copper);
    let ours = |item: &Item| {
        copper.net(*item) == Some(end.net)
            && !item.is_artwork()
            && !matches!(item, Item::Zone { .. })
    };
    let at = |p: Point, but: Option<Uuid>| -> Vec<Item> {
        (copper.items_at(end.layer, p).into_iter())
            .filter(|i| ours(i) && Some(i.object()) != but)
            .collect()
    };
    let ending = |p: Point, item: &Item| match item {
        Item::Track { uuid } => pcb.track(*uuid).filter(|t| {
            let (a, b) = t.geometry.ends();
            t.layer == end.layer && (a == p || b == p)
        }),
        _ => None,
    };
    let here = at(end.at, None);
    let first = here.iter().find_map(|i| ending(end.at, i))?.clone();
    let width = first.width;
    let mut out = Line {
        tracks: Vec::new(),
        points: vec![end.at],
        like: first.clone(),
        width,
    };
    let [Item::Track { .. }] = here[..] else {
        return Some(out);
    };
    let (mut track, mut near) = (first, end.at);
    while out.tracks.len() < LONGEST_LINE {
        let TrackGeometry::Line { from, to } = track.geometry else {
            break;
        };
        if track.locked || track.width != width || pcb.pattern_of_track(track.uuid).is_some() {
            break;
        }
        let far = if from == near { to } else { from };
        let joint = at(far, Some(track.uuid));
        let known = |item: &Item| {
            *item == end.from
                || joint.contains(item)
                || out.tracks.iter().any(|t| t.uuid == item.object())
        };
        let mut touching = copper.contacts(Item::Track { uuid: track.uuid });
        if touching.any(|item| ours(&item) && !known(&item)) {
            break;
        }
        out.tracks.push(track.clone());
        out.points.push(far);
        near = far;
        let [ref next] = joint[..] else {
            break;
        };
        match ending(far, next) {
            Some(t) if !out.tracks.iter().any(|o| o.uuid == t.uuid) => track = t.clone(),
            _ => break,
        }
    }
    out.tracks.reverse();
    out.points.reverse();
    Some(out)
}

/// `line` cut back from its end to where a 45° path to `to` turns off it: the distance
/// beside it short of `to`. No piece shorter than `width` is left of a cut segment.
fn retreat(line: &[Point], to: Point, width: Nm) -> Vec<Point> {
    let mut line = line.to_vec();
    while let [.., a, b] = line[..] {
        let (dx, dy) = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
        let length = dx.hypot(dy);
        let (ux, uy) = (dx / length, dy / length);
        let (px, py) = ((to.x.0 - a.x.0) as f64, (to.y.0 - a.y.0) as f64);
        let (along, aside) = (px * ux + py * uy, (px * uy - py * ux).abs());
        let keep = along - aside;
        if keep >= length - 1.0 {
            break;
        }
        if length == 0.0 || keep <= width.0 as f64 {
            // The next round looks at the segment before.
            line.pop();
            continue;
        }
        let last = line.last_mut().expect("two points");
        *last = Point::new(
            Nm(a.x.0 + (ux * keep).round() as i64),
            Nm(a.y.0 + (uy * keep).round() as i64),
        );
        break;
    }
    line
}

/// The plan that lays `pieces` in place of `tracks`, which keep their UUIDs in order, the
/// last on the last piece; further pieces are new Tracks like `like`.
fn relay(scratch: &mut Scratch, tracks: &[Track], like: &Track, pieces: &[Piece]) -> Plan {
    let (n, k) = (tracks.len(), pieces.len());
    let mut plan = Plan::default();
    // A Track keeps the way it was drawn.
    let laid = |t: &Track, (from, to, width): Piece| {
        let (a, b) = t.geometry.ends();
        let (was, is) = (b - a, to - from);
        let along = was.x.0 as f64 * is.x.0 as f64 + was.y.0 as f64 * is.y.0 as f64;
        let (from, to) = if along < 0.0 { (to, from) } else { (from, to) };
        Track {
            width,
            geometry: TrackGeometry::Line { from, to },
            ..t.clone()
        }
    };
    let last = n >= 2 && k >= 2 && n != k;
    let kept = if last { n.min(k) - 1 } else { n.min(k) };
    for (t, piece) in tracks[..kept].iter().zip(pieces) {
        plan.modified.push(laid(t, *piece));
    }
    if last {
        plan.modified.push(laid(&tracks[n - 1], pieces[k - 1]));
    }
    let new = kept..if last { k - 1 } else { k };
    for piece in &pieces[new] {
        let mut t = laid(like, *piece);
        t.uuid = scratch.new_id();
        t.locked = false;
        plan.created.push(t);
    }
    let left = kept..if last { n - 1 } else { n };
    plan.deleted.extend(tracks[left].iter().map(|t| t.uuid));
    // Unchanged Tracks are no part of the plan.
    plan.modified.retain(|t| !tracks.contains(t));
    plan
}

/// The plan that puts the pushed neighbours in their new places: what the Commands that
/// commit a push ([`commit_pushed`]) write.
pub(super) fn laid_aside(scratch: &mut Scratch, pushed: &[Pushed]) -> Plan {
    let mut plan = Plan::default();
    for line in pushed {
        let like = (line.tracks.iter().chain(&line.cut))
            .find_map(|t| scratch.pcb().track(*t))
            .cloned();
        for step in commit_pushed(std::slice::from_ref(line)) {
            let params = &step["params"];
            let point = |v: &Value| serde_json::from_value::<Point>(v.clone()).ok();
            let uuids = |key: &str| -> Vec<Uuid> {
                serde_json::from_value(params[key].clone()).unwrap_or_default()
            };
            let shape = |from: Point, to: Point, sweep: &Value| match sweep.as_i64() {
                Some(sweep) => TrackGeometry::Arc {
                    from,
                    to,
                    sweep: Millideg(sweep),
                },
                None => TrackGeometry::Line { from, to },
            };
            match step["id"].as_str() {
                Some("pcb.via.set") => {
                    let at = point(&params["at"]);
                    let via = uuids("vias").first().and_then(|v| scratch.pcb().via(*v));
                    if let (Some(via), Some(at)) = (via.cloned(), at) {
                        plan.vias.push(reda_model::Via { at, ..via });
                    }
                }
                Some("pcb.track.set") => {
                    let ends = point(&params["start"]).zip(point(&params["end"]));
                    let track = uuids("tracks")
                        .first()
                        .and_then(|t| scratch.pcb().track(*t));
                    if let (Some(track), Some((from, to))) = (track.cloned(), ends) {
                        plan.modify(Track {
                            geometry: shape(from, to, &params["sweep"]),
                            ..track
                        });
                    }
                }
                Some("pcb.track.add") => {
                    let Some(like) = &like else { continue };
                    let points = params["points"].as_array().cloned().unwrap_or_default();
                    for pair in points.windows(2) {
                        let at = |p: &Value| {
                            Some(Point::new(coordinate(&p["x"])?, coordinate(&p["y"])?))
                        };
                        if let Some((from, to)) = at(&pair[0]).zip(at(&pair[1])) {
                            plan.created.push(Track {
                                uuid: scratch.new_id(),
                                locked: false,
                                geometry: shape(from, to, &pair[0]["sweep"]),
                                ..like.clone()
                            });
                        }
                    }
                }
                Some("pcb.track.delete") => plan.deleted.extend(uuids("tracks")),
                other => unreachable!("a push commits no {other:?} step"),
            }
        }
    }
    plan
}

fn coordinate(v: &Value) -> Option<Nm> {
    v.as_i64().map(Nm)
}

/// Whether `plan` breaks nothing the Tracks it changes did not break already.
fn keeps_rules(scratch: &Scratch, plan: &Plan, limits: &mut stop::Limits) -> bool {
    let (pcb, copper) = (scratch.pcb(), &scratch.copper);
    let now = stop::hits_within(pcb, copper, plan, limits);
    if !now.is_empty() {
        let was = Plan {
            modified: (plan.touched().iter())
                .filter_map(|u| pcb.track(*u).cloned())
                .collect(),
            ..Plan::default()
        };
        if !now.is_subset(&stop::hits_within(pcb, copper, &was, limits)) {
            return false;
        }
    }
    !stop::crowds_itself(pcb, plan)
}
