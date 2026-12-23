//! Tuning a Differential Pair as one body: the
//! coupled stretch a click on a pair member is on ([`Body::find`]), the centreline a
//! pattern folds along there ([`Body::walk`]), and both Tracks laid from the folded
//! centreline ([`rails_of`]).
//!
//! - **A body** is a coupled stretch of the pair's two Nets on one Layer, as the pair Tool
//!   lays one and [`coupled::find`] reads it: the two Tracks parallel at one pitch (width
//!   plus gap) through mitred corners. Only straight Tracks are read: an arc ends it.
//! - **The shapes fold the centreline** at the body's width (the pitch and one Track), so
//!   `space` is the copper gap between two folds of the body, as it is between two
//!   switchbacks of one Track.
//! - **Both Tracks are the folded centreline's rails** at half the pitch either side
//!   ([`rails::rails`]); an arc of the centreline is two concentric arcs
//!   ([`rails::fillets`]). The gap is exact through every fold, as in the pair Tool. A
//!   fold whose inner Track would turn back on itself, or whose inner arc would be under
//!   half a Track wide, is in the way, as an obstacle is.

use reda_command::CommandError;
use reda_model::geom::{Nm, Point};
use reda_model::{CornerStyle, PcbDocument, Track, TrackGeometry, TuningSettings, Uuid};

use super::path::{F, Path, Seg, fp, pt};
use super::stretch::{Stretch, route, stretch};
use crate::diff_pair::coupling::Windows;
use crate::route::arcs::{self, Fillet, Part};
use crate::route::coupled;
use crate::route::pair::rails::{self, Pitch, Side};

/// How far, in nm, a rail's end may lie from the end of its Net's stretch and still be
/// taken for it: the whole-nanometre rounding of both.
const NEAR: f64 = 3.0;

/// How much nearer than the pitch, in nm, the two Tracks may come where the rails round
/// their corners to the nanometre.
const PITCH_SLACK: f64 = 2.0;

/// A coupled stretch of a pair through a clicked Track.
#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    /// The Differential Pair.
    pub pair: Uuid,
    /// The clicked Track's Net, then its partner.
    pub nets: [Uuid; 2],
    /// The positive Net is `nets[0]`.
    pub clicked_positive: bool,
    pub layer: Uuid,
    /// Each Track's width.
    pub width: Nm,
    /// Centre to centre.
    pub pitch: Nm,
    /// The pitch as the two Tracks are laid at it.
    pub spacing: Pitch,
    /// The stretch's centreline, in the clicked line's direction.
    pub centre: Vec<Point>,
    /// Each Net's corners along the stretch, square across from the centreline's: the
    /// clicked Net's, then its partner's.
    pub lines: [Vec<Point>; 2],
    /// The side of the centreline the clicked Net runs on, looking along it.
    pub side: Side,
    /// The centreline segment beside the clicked Track at the click.
    pub at: usize,
    /// The furthest apart, centre to centre, two of its Tracks' pieces still run coupled:
    /// the coupling window's widest gap and one Track.
    pub reach: f64,
}

/// The centreline from a pattern's start to its end, ready to fold, and each Net's
/// stretch it replaces.
#[derive(Clone, Debug)]
pub(crate) struct Walk {
    pub path: Path,
    /// The clicked Net's stretch, then its partner's.
    pub stretches: [Stretch; 2],
    /// The side of the walk the clicked Net runs on.
    pub side: Side,
    /// The centreline just before and after the walk, in its direction.
    pub before: Option<Seg>,
    pub after: Option<Seg>,
}

fn xy(p: Point) -> F {
    fp(p)
}

/// The point of segment `a`–`b` nearest `p`, how far along it is (0 to 1), and how far
/// `p` is from it.
fn foot(p: Point, a: Point, b: Point) -> (Point, f64, f64) {
    let (a, b, q) = (xy(a), xy(b), xy(p));
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 {
        0.0
    } else {
        (((q[0] - a[0]) * dx + (q[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
    };
    let f = [a[0] + t * dx, a[1] + t * dy];
    (pt(f), t, (q[0] - f[0]).hypot(q[1] - f[1]))
}

/// Where a Net's stretch ends on its line `own`, square across from centreline point `c`:
/// of the whole-nanometre points within two nanometres of the foot, the one whose distance
/// from the partner's line `across` is nearest the pitch, then nearest its own line, then
/// nearest the foot, as `route::pair::rails` rounds a pair's second Track against its
/// first. Each end, rounded on its own, could lie over a nanometre off the pitch from the
/// partner's copper beyond it.
fn square_end(c: Point, own: (Point, Point), across: (Point, Point), pitch: f64) -> Point {
    let line = |(a, b): (Point, Point)| {
        let (a, b) = (xy(a), xy(b));
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l = dx.hypot(dy);
        move |p: F| ((p[0] - a[0]) * dy - (p[1] - a[1]) * dx).abs() / l
    };
    let (a, b) = (xy(own.0), xy(own.1));
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    if l2 == 0.0 || across.0 == across.1 {
        return foot(c, own.0, own.1).0;
    }
    let q = xy(c);
    let t = (((q[0] - a[0]) * dx + (q[1] - a[1]) * dy) / l2).clamp(0.0, 1.0);
    let f = [a[0] + t * dx, a[1] + t * dy];
    let (on, off) = (line(own), line(across));
    let fine = |v: f64| (v * 1e6).round() as i64;
    let (rx, ry) = (f[0].round() as i64, f[1].round() as i64);
    let mut best: Option<((i64, i64, i64), Point)> = None;
    for ex in -2..=2 {
        for ey in -2..=2 {
            let p = [(rx + ex) as f64, (ry + ey) as f64];
            let near = (p[0] - f[0]).hypot(p[1] - f[1]);
            if near > 2.0 {
                continue;
            }
            let key = (fine((off(p) - pitch).abs()), fine(on(p)), fine(near));
            if best.is_none_or(|(k, _)| key < k) {
                best = Some((key, Point::new(Nm(rx + ex), Nm(ry + ey))));
            }
        }
    }
    best.map_or_else(|| pt(f), |(_, p)| p)
}

/// The straight run of `track`'s route through plain joints around it, as a line of
/// corners in the route's direction, and the Track each segment is.
fn straight_run(pcb: &PcbDocument, copper: &crate::Copper, track: &Track) -> Vec<Point> {
    let links = route(pcb, copper, track);
    let at = links
        .iter()
        .position(|l| l.track.uuid == track.uuid)
        .unwrap_or(0);
    let line = |i: usize| matches!(links[i].track.geometry, TrackGeometry::Line { .. });
    let mut lo = at;
    while lo > 0 && line(lo - 1) {
        lo -= 1;
    }
    let mut hi = at;
    while hi + 1 < links.len() && line(hi + 1) {
        hi += 1;
    }
    let mut points = Vec::new();
    for link in &links[lo..=hi] {
        let (a, b) = link.along().ends();
        if points.is_empty() {
            points.push(a);
        }
        points.push(b);
    }
    points
}

impl Body {
    /// The coupled stretch of `track`'s pair that the click `at` (on the Track's
    /// centreline) is on; `None` where the Track's Net is in no pair, or no straight
    /// Track of the other Net runs coupled with it there. Refused where the one that does
    /// is locked or in a Tuning Pattern: the two fold together or not at all.
    pub fn find(
        pcb: &PcbDocument,
        copper: &crate::Copper,
        track: &Track,
        at: Point,
    ) -> Result<Option<Body>, CommandError> {
        let Some(partner) = Body::partner_beside(pcb, track, at) else {
            return Ok(None);
        };
        let held = if partner.locked {
            "is locked"
        } else if pcb.pattern_of_track(partner.uuid).is_some() {
            "is a segment of a Tuning Pattern"
        } else {
            return Ok(Body::with(pcb, copper, track, partner, at));
        };
        Err(CommandError::rejected(format!(
            "the Track runs coupled with its pair's other Track there, which {held}, and a \
             coupled stretch tunes both together: turn One Track on (`one_track`) to tune \
             this one against it"
        )))
    }

    /// The other Net's straight Track beside the click `at` on `track`, coupled: parallel,
    /// the edge gap in the window, with the click square across from it. The nearest.
    fn partner_beside<'a>(pcb: &'a PcbDocument, track: &Track, at: Point) -> Option<&'a Track> {
        let net = track.net?;
        let pair = crate::rules::pair::pair_of(pcb, Some(net))?;
        let other = pair.other(net);
        let TrackGeometry::Line { from: s, to: e } = track.geometry else {
            return None;
        };
        let windows = Windows::new(pcb, pair, track.layer);
        let window = windows.at(at);
        let w = track.width.0 as f64;
        let along = {
            let (dx, dy) = ((e.x.0 - s.x.0) as f64, (e.y.0 - s.y.0) as f64);
            let l = dx.hypot(dy);
            (dx / l, dy / l)
        };
        pcb.tracks()
            .filter(|t| t.net == Some(other) && t.layer == track.layer && t.width == track.width)
            .filter_map(|t| {
                let TrackGeometry::Line { from, to } = t.geometry else {
                    return None;
                };
                let (dx, dy) = ((to.x.0 - from.x.0) as f64, (to.y.0 - from.y.0) as f64);
                let l = dx.hypot(dy);
                if l == 0.0 || (along.0 * dy - along.1 * dx).abs() / l > 1e-3 {
                    return None;
                }
                let (_, _, off) = foot(at, from, to);
                let gap = off - w;
                (gap >= window.0 && gap <= window.1).then_some((off, t))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, t)| t)
    }

    /// The coupled stretch of `track` and `partner` that `at` is on.
    fn with(
        pcb: &PcbDocument,
        copper: &crate::Copper,
        track: &Track,
        partner: &Track,
        at: Point,
    ) -> Option<Body> {
        let net = track.net?;
        let pair = crate::rules::pair::pair_of(pcb, Some(net))?;
        let windows = Windows::new(pcb, pair, track.layer);
        let mut a = straight_run(pcb, copper, track);
        let mut b = straight_run(pcb, copper, partner);
        let mut found = coupled::find(&mut a, &mut b, track.width, &|p| windows.at(p));
        coupled::at_rule(pcb, Some(net), track.layer, track.width, &mut found);
        // The segment of the clicked line the click is on.
        let k = (0..a.len().saturating_sub(1))
            .map(|k| (k, foot(at, a[k], a[k + 1]).2))
            .min_by(|x, y| x.1.total_cmp(&y.1))
            .map(|(k, _)| k)?;
        let s = found.into_iter().find(|s| s.a[0] <= k && k < s.a[1])?;
        let bs = s.b_indices();
        let lines = [
            a[s.a[0]..=s.a[1]].to_vec(),
            bs.iter().map(|&i| b[i]).collect::<Vec<Point>>(),
        ];
        Some(Body {
            pair: pair.uuid,
            nets: [net, pair.other(net)],
            clicked_positive: pair.positive == net,
            layer: track.layer,
            width: track.width,
            pitch: s.pitch,
            spacing: s.spacing(),
            at: k - s.a[0],
            centre: s.centre,
            lines,
            side: s.side,
            reach: windows.at(at).1 + track.width.0 as f64,
        })
    }

    /// The body's width: the pitch and one Track.
    pub fn body_width(&self) -> f64 {
        (self.pitch.0 + self.width.0) as f64
    }

    /// The centreline's point square across from `p` on segment `at`.
    pub fn across(&self, p: Point) -> Point {
        foot(p, self.centre[self.at], self.centre[self.at + 1]).0
    }

    /// The centreline's point nearest `p`: on the clicked segment only unless `corners`.
    pub fn nearest(&self, p: Point, corners: bool) -> Point {
        self.locate(p, corners).2
    }

    /// The centreline segment nearest `p` (the clicked one only unless `corners`), how
    /// far along it, the point there, and how far `p` is from it.
    fn locate(&self, p: Point, corners: bool) -> (usize, f64, Point, f64) {
        let range = if corners {
            0..self.centre.len() - 1
        } else {
            self.at..self.at + 1
        };
        range
            .map(|j| {
                let (q, t, off) = foot(p, self.centre[j], self.centre[j + 1]);
                (j, t, q, off)
            })
            .min_by(|x, y| {
                x.3.total_cmp(&y.3)
                    .then(x.0.abs_diff(self.at).cmp(&y.0.abs_diff(self.at)))
            })
            .expect("a stretch has a segment")
    }

    /// The Tracks the body runs along at the corners of the centreline segment `j`, on
    /// Net `i`: the segment of its line square across.
    fn line_segment(&self, i: usize, j: usize) -> (Point, Point) {
        (self.lines[i][j], self.lines[i][j + 1])
    }

    /// The centreline from `from` (square across from the click) to `to` (anywhere on the
    /// centreline when `corners`, on the clicked segment otherwise), and each Net's
    /// stretch: from and to square across on its line.
    pub(crate) fn walk(
        &self,
        pcb: &PcbDocument,
        copper: &crate::Copper,
        clicked: &Track,
        (from, to): (Point, Point),
        corners: bool,
    ) -> Result<Walk, CommandError> {
        let (i0, t0, a, _) = self.locate(from, false);
        let (i1, t1, b, off) = self.locate(to, corners);
        let reach = self.body_width() / 2.0 + 1.0;
        if off > reach {
            return Err(CommandError::invalid_params(
                "/to",
                "the point is not on the pair's coupled stretch: a pair pattern runs along \
                 the stretch where the two Tracks are coupled",
            ));
        }
        if a == b {
            return Err(CommandError::invalid_params(
                "/to",
                "`to` is where `from` is: the stretch has no length",
            ));
        }
        let forward = (i0, t0) <= (i1, t1);
        let mut points = vec![a];
        if forward {
            points.extend(self.centre[i0 + 1..=i1].iter().copied());
        } else {
            points.extend(self.centre[i1 + 1..=i0].iter().rev().copied());
        }
        points.push(b);
        let points = rails::dedup(&points);
        let pieces: Vec<Seg> = points
            .windows(2)
            .map(|w| Seg::Line(fp(w[0]), fp(w[1])))
            .collect();
        let path = Path::new(pieces);
        // Each Net's ends, square across on its own line, at the pitch from the other's.
        let pitch = self.pitch.0 as f64;
        let ends = |i: usize| -> (Point, Point) {
            let end = |c: Point, j: usize| {
                square_end(
                    c,
                    self.line_segment(i, j),
                    self.line_segment(1 - i, j),
                    pitch,
                )
            };
            (end(a, i0), end(b, i1))
        };
        let track_at = |net: Uuid, p: Point| -> Option<Track> {
            pcb.tracks()
                .filter(|t| t.net == Some(net) && t.layer == self.layer)
                .filter_map(|t| match t.geometry {
                    TrackGeometry::Line { from, to } => {
                        let (_, _, off) = foot(p, from, to);
                        (off <= 2.0).then_some((off, t))
                    }
                    TrackGeometry::Arc { .. } => None,
                })
                .min_by(|x, y| x.0.total_cmp(&y.0))
                .map(|(_, t)| t.clone())
        };
        let clicked_ends = ends(0);
        let partner_ends = ends(1);
        let partner = track_at(self.nets[1], partner_ends.0).ok_or_else(|| {
            CommandError::rejected("the partner's Track beside the click can't be found")
        })?;
        let own = stretch(pcb, copper, clicked, clicked_ends, corners)?;
        let other = stretch(pcb, copper, &partner, partner_ends, corners)?;
        let side = if forward {
            self.side
        } else {
            self.side.other()
        };
        let line = |p: Point, q: Point| (p != q).then(|| Seg::Line(fp(p), fp(q)));
        let (before, after) = if forward {
            (line(self.centre[i0], a), line(b, self.centre[i1 + 1]))
        } else {
            (line(self.centre[i0 + 1], a), line(b, self.centre[i1]))
        };
        Ok(Walk {
            path,
            stretches: [own, other],
            side,
            before,
            after,
        })
    }
}

/// The tangent direction of travel of an arc at its start (`at_end` false) or end.
fn tangent(g: &TrackGeometry, at_end: bool) -> Option<F> {
    let arc = g.arc()?;
    let (from, to) = g.ends();
    let p = xy(if at_end { to } else { from });
    let r = [p[0] - arc.centre[0], p[1] - arc.centre[1]];
    let l = r[0].hypot(r[1]);
    if l == 0.0 {
        return None;
    }
    let s = arc.sweep.signum();
    Some([-r[1] / l * s, r[0] / l * s])
}

/// Where the lines through `p` along `u` and through `q` along `v` cross.
fn crossing(p: F, u: F, q: F, v: F) -> Option<F> {
    let det = u[0] * v[1] - u[1] * v[0];
    if det.abs() < 1e-9 {
        return None;
    }
    let t = ((q[0] - p[0]) * v[1] - (q[1] - p[1]) * v[0]) / det;
    Some([p[0] + u[0] * t, p[1] + u[1] * t])
}

/// A centreline as a line of corners and the arcs at some of them: each arc, tangent to
/// the straights either side, stands for the corner where they would meet. An arc that
/// starts or ends the line runs from or to its own end, as a straight of no length would.
/// `None` where an arc's two straights don't meet (a half turn).
fn corners(centre: &[TrackGeometry]) -> Option<(Vec<Point>, Vec<Fillet>)> {
    let first = centre.first()?;
    let mut points = vec![first.ends().0];
    let mut fillets = Vec::new();
    let mut after_arc = false;
    for g in centre {
        match *g {
            TrackGeometry::Line { to, .. } => {
                points.push(to);
                after_arc = false;
            }
            TrackGeometry::Arc { from, to, sweep } => {
                let (u, v) = (tangent(g, false)?, tangent(g, true)?);
                let corner = pt(crossing(xy(from), u, xy(to), v)?);
                // The straight before ends where the arc starts: its corner stands in for
                // that end, unless the line starts here.
                if !after_arc && points.len() >= 2 {
                    points.pop();
                }
                points.push(corner);
                let radius = g.arc().map_or(0.0, |a| a.radius);
                fillets.push(Fillet {
                    vertex: points.len() - 1,
                    from,
                    to,
                    sweep,
                    radius: Nm(radius.round() as i64),
                });
                after_arc = true;
            }
        }
    }
    if after_arc {
        points.push(centre.last()?.ends().1);
    }
    Some((points, fillets))
}

/// Both Tracks of a folded centreline `centre`, `spacing` apart centre to centre and each
/// `width` wide: on side `first` of it (the positive Net's), then on the other, as Track
/// geometry from the centreline's start to its end. `None` where they can't hold the
/// pitch: a Track folds back on itself, an inner arc would be under half a Track wide, or
/// the two come nearer than the pitch.
pub(crate) fn rails_of(
    centre: &[TrackGeometry],
    first: Side,
    spacing: impl Into<Pitch>,
    width: Nm,
    reach: f64,
) -> Option<[Vec<TrackGeometry>; 2]> {
    let spacing = spacing.into();
    let pitch = spacing.across;
    let (points, fillets) = corners(centre)?;
    let heading = points
        .windows(2)
        .map(|w| (w[1].x.0 - w[0].x.0, w[1].y.0 - w[0].y.0))
        .find(|d| *d != (0, 0))?;
    let (lanes, laid) = rails::rounded(&points, heading, first, spacing, &fillets);
    let mut out: [Vec<TrackGeometry>; 2] = [Vec::new(), Vec::new()];
    for (i, arcs) in laid.into_iter().enumerate() {
        if arcs.len() != fillets.len() || arcs.iter().any(|f| 2 * f.radius.0 <= width.0) {
            return None;
        }
        let mut pieces = arcs::pieces(&lanes[i], &arcs);
        // A straight of no length where an arc starts or ends the line, or two meet.
        pieces.retain(|(_, g)| !matches!(g, TrackGeometry::Line { from, to } if from == to));
        for (part, g) in &pieces {
            // A straight runs the way its centreline segment does: no fold. One within the
            // rounding of nothing, between two arcs, has no way of its own.
            if let (Part::Segment(j), TrackGeometry::Line { from, to }) = (part, g)
                && g.length() >= JOIN
            {
                let (c0, c1) = (xy(points[*j]), xy(points[*j + 1]));
                let (r0, r1) = (xy(*from), xy(*to));
                let dot = (c1[0] - c0[0]) * (r1[0] - r0[0]) + (c1[1] - c0[1]) * (r1[1] - r0[1]);
                if dot <= 0.0 {
                    return None;
                }
            }
        }
        out[i] = pieces.into_iter().map(|(_, g)| g).collect();
    }
    if !apart(&out[0], &out[1], pitch.0 as f64) || !coupled_at(&out[0], &out[1], pitch, reach) {
        return None;
    }
    Some(out)
}

/// Whether every two straights of `a` and `b` that run coupled (parallel, beside each
/// other along more than the rounding, centre to centre within `reach`) lie `pitch` apart,
/// within the rounding. A fold shorter than its corners' cuts can leave one Track's piece
/// beside the other's next one, parallel and coupled but off the gap.
fn coupled_at(a: &[TrackGeometry], b: &[TrackGeometry], pitch: Nm, reach: f64) -> bool {
    let lines = |g: &[TrackGeometry]| -> Vec<(F, F)> {
        g.iter()
            .filter_map(|g| match *g {
                TrackGeometry::Line { from, to } if from != to => Some((xy(from), xy(to))),
                _ => None,
            })
            .collect()
    };
    let pitch = pitch.0 as f64;
    let (la, lb) = (lines(a), lines(b));
    la.iter().all(|&(p, q)| {
        let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
        let len = dx.hypot(dy);
        let u = [dx / len, dy / len];
        lb.iter().all(|&(r, t)| {
            let (ex, ey) = (t[0] - r[0], t[1] - r[1]);
            let lb = ex.hypot(ey);
            // Parallel either way.
            if (u[0] * ey - u[1] * ex).abs() / lb > 1e-3 {
                return true;
            }
            let along = |v: F| (v[0] - p[0]) * u[0] + (v[1] - p[1]) * u[1];
            let (s0, s1) = (along(r).min(along(t)), along(r).max(along(t)));
            let overlap = s1.min(len) - s0.max(0.0);
            let apart = ((r[0] - p[0]) * u[1] - (r[1] - p[1]) * u[0]).abs();
            overlap <= JOIN || apart > reach || (apart - pitch).abs() <= PITCH_SLACK
        })
    })
}

/// `settings` with corners both Tracks of a body `pitch` apart, each `width` wide, can
/// follow: the corner cut grows to the least at which the inner Track's arc has its ends
/// over a Track's width apart, so Signal Length follows it (mitered arcs, and a rounded
/// fold's base), or its chamfer runs the way the centreline's does and is over a
/// micro-segment (`micro`, nm; mitered lines). An accordion's least amplitude grows to a
/// fold with both corners full. The pattern keeps the settings it was laid at.
pub(crate) fn body_settings(
    settings: TuningSettings,
    pitch: Nm,
    width: Nm,
    micro: f64,
) -> TuningSettings {
    let least = |style: CornerStyle, space: Nm| -> u32 {
        // The shape's pitch at the body's width: its cut is a share of half of it.
        let half = (space.0 + pitch.0 + width.0) as f64 / 2.0;
        let cut = match style {
            // The inner Track's arc, the pitch's half under the centreline's, has its two
            // ends a Track's width apart and more: an end within reach of the straight
            // past the arc would join it there, and Signal Length cut the corner.
            CornerStyle::MiteredArcs | CornerStyle::Rounded => {
                pitch.0 as f64 / 2.0 + (width.0 as f64 + 1.0) / std::f64::consts::SQRT_2 + CUT_SLACK
            }
            // A chamfer `cut` along each leg is `cut`·√2 long; each of its two 135° turns
            // takes the pitch's half by tan 22.5° off the inner Track's, which must stay
            // longer than a micro-segment.
            CornerStyle::Mitered => {
                (micro + pitch.0 as f64 * (std::f64::consts::PI / 8.0).tan())
                    / std::f64::consts::SQRT_2
                    + CUT_SLACK
            }
        };
        ((100.0 * cut / half).ceil() as u32).min(100)
    };
    match settings {
        TuningSettings::Accordion(mut s) => {
            s.miter = s.miter.max(least(s.corner_style, s.space));
            // A fold lower than its two corners' cuts draws them smaller, too tight for
            // the inner Track: the least fold is one with full corners.
            let half = (s.space.0 + pitch.0 + width.0) as f64 / 2.0;
            let base = half * f64::from(s.miter.min(100)) / 100.0;
            let top = if s.corner_style == CornerStyle::Rounded {
                half
            } else {
                base
            };
            let full = Nm((base + top).ceil() as i64);
            s.amplitude.min = s.amplitude.min.max(full);
            s.amplitude.max = s.amplitude.max.max(s.amplitude.min);
            TuningSettings::Accordion(s)
        }
        TuningSettings::Trombone(mut s) => {
            s.miter = s.miter.max(least(s.corner_style, s.space));
            TuningSettings::Trombone(s)
        }
        TuningSettings::Sawtooth(_) => settings,
    }
}

/// How far inside its stretch a body's shape starts and ends, so that neither Track
/// starts or ends with a micro-segment (`micro`, nm) whatever the shape's first turn: past
/// where a square turn sets a Track's corner back (half the pitch), and by more than a
/// Track's `width`, so the Track's end there is out of reach of the shape's first leg
/// and Signal Length can't cut across to it.
pub(crate) fn lead(pitch: Nm, width: Nm, micro: f64) -> f64 {
    pitch.0 as f64 / 2.0 + width.0 as f64 + micro + CUT_SLACK
}

/// `geometry` with each straight that runs straight on from the one before it joined to
/// it: a body's Tracks are laid from its corners.
pub(crate) fn joined(geometry: Vec<TrackGeometry>) -> Vec<TrackGeometry> {
    let mut out: Vec<TrackGeometry> = Vec::with_capacity(geometry.len());
    for g in geometry {
        if let (
            Some(TrackGeometry::Line { from: a, to: b }),
            TrackGeometry::Line { from: c, to: d },
        ) = (out.last().copied(), g)
            && b == c
        {
            let (u, v) = (
                ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64),
                ((d.x.0 - c.x.0) as f64, (d.y.0 - c.y.0) as f64),
            );
            let cross = u.0 * v.1 - u.1 * v.0;
            let dot = u.0 * v.0 + u.1 * v.1;
            if dot > 0.0 && cross.abs() <= 1e-9 * u.0.hypot(u.1) * v.0.hypot(v.1) {
                *out.last_mut().expect("a last") = TrackGeometry::Line { from: a, to: d };
                continue;
            }
        }
        out.push(g);
    }
    out
}

/// `chain`, a run of a shape's copper, with a straight `lead` long along `walk` before it
/// and after it where it starts or ends on the route: a turn right at its end then has
/// rails that run on along the route, as the whole pattern's do.
pub(crate) fn led(chain: &[TrackGeometry], walk: &Path, lead: f64) -> Vec<TrackGeometry> {
    let along = |p: Point| -> Option<F> {
        let q = fp(p);
        walk.pieces.iter().find_map(|seg| {
            let (a, b) = (seg.start(), seg.end());
            let d = [b[0] - a[0], b[1] - a[1]];
            let n = d[0].hypot(d[1]);
            if n == 0.0 {
                return None;
            }
            let u = [d[0] / n, d[1] / n];
            let t = (q[0] - a[0]) * u[0] + (q[1] - a[1]) * u[1];
            let off = ((q[0] - a[0]) * u[1] - (q[1] - a[1]) * u[0]).abs();
            (off <= 2.0 && (-2.0..=n + 2.0).contains(&t)).then_some(u)
        })
    };
    let (Some(first), Some(last)) = (chain.first(), chain.last()) else {
        return chain.to_vec();
    };
    let mut out = Vec::with_capacity(chain.len() + 2);
    let start = first.ends().0;
    if let Some(u) = along(start) {
        let q = fp(start);
        let from = pt([q[0] - u[0] * lead, q[1] - u[1] * lead]);
        out.push(TrackGeometry::Line { from, to: start });
    }
    out.extend_from_slice(chain);
    let end = last.ends().1;
    if let Some(u) = along(end) {
        let q = fp(end);
        let to = pt([q[0] + u[0] * lead, q[1] + u[1] * lead]);
        out.push(TrackGeometry::Line { from: end, to });
    }
    joined(out)
}

/// A straight shorter than this, nm, joins two arcs within the rounding.
const JOIN: f64 = 3.0;

/// How far past the least a body's corner cut goes, nm: the arcs and the rails round to
/// the whole nanometre.
const CUT_SLACK: f64 = 1_000.0;

/// `geometry` cut into its runs of joined copper: each next piece starts where the one
/// before it ends.
pub(crate) fn chains(geometry: &[TrackGeometry]) -> Vec<&[TrackGeometry]> {
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..geometry.len() {
        if geometry[i - 1].ends().1 != geometry[i].ends().0 {
            out.push(&geometry[start..i]);
            start = i;
        }
    }
    if start < geometry.len() {
        out.push(&geometry[start..]);
    }
    out
}

/// Whether the straights of `rail` keep at least `pitch` (less the rounding) from those of
/// `other`, the other Net's copper the pattern keeps: its stretch's parts outside.
pub(crate) fn apart_from(rail: &[TrackGeometry], other: &[TrackGeometry], pitch: f64) -> bool {
    apart(rail, other, pitch)
}

/// Whether every straight of `a` keeps at least `pitch` (less the rounding) from every
/// straight of `b`, centre to centre.
fn apart(a: &[TrackGeometry], b: &[TrackGeometry], pitch: f64) -> bool {
    let lines = |g: &[TrackGeometry]| -> Vec<(Point, Point)> {
        g.iter()
            .filter_map(|g| match *g {
                TrackGeometry::Line { from, to } => Some((from, to)),
                TrackGeometry::Arc { .. } => None,
            })
            .collect()
    };
    let (la, lb) = (lines(a), lines(b));
    let bound = |(p, q): (Point, Point)| {
        (
            p.x.0.min(q.x.0) as f64,
            p.y.0.min(q.y.0) as f64,
            p.x.0.max(q.x.0) as f64,
            p.y.0.max(q.y.0) as f64,
        )
    };
    let least = pitch - PITCH_SLACK;
    la.iter().all(|&s| {
        let bs = bound(s);
        lb.iter().all(|&t| {
            let bt = bound(t);
            let far = bs.0 - bt.2 > least
                || bt.0 - bs.2 > least
                || bs.1 - bt.3 > least
                || bt.1 - bs.3 > least;
            far || rails::segment_distance(s.0, s.1, t.0, t.1) >= least
        })
    })
}

/// `rail` with its two ends set to `start` and `end`, where they lie within the rounding
/// of them; `None` otherwise.
pub(crate) fn snapped(
    mut rail: Vec<TrackGeometry>,
    start: Point,
    end: Point,
) -> Option<Vec<TrackGeometry>> {
    let d = |p: Point, q: Point| ((p.x.0 - q.x.0) as f64).hypot((p.y.0 - q.y.0) as f64);
    let n = rail.len();
    if n == 0 {
        return None;
    }
    let (s, _) = rail[0].ends();
    let (_, e) = rail[n - 1].ends();
    if d(s, start) > NEAR || d(e, end) > NEAR {
        return None;
    }
    let set = |g: &mut TrackGeometry, at_end: bool, p: Point| match g {
        TrackGeometry::Line { from, to } | TrackGeometry::Arc { from, to, .. } => {
            if at_end {
                *to = p;
            } else {
                *from = p;
            }
        }
    };
    set(&mut rail[0], false, start);
    set(&mut rail[n - 1], true, end);
    Some(rail)
}
