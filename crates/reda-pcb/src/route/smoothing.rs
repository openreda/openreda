//! Smoothing: the last pass of `propose()`,
//! which shortens copper and removes needless corners on the route and on the neighbours
//! it pushed. The pass over one line is `reda_router::smooth`; this file says which lines
//! it covers, how far back and with what.
//!
//! - **`off`** only cleans up: overlaps, zero-length pieces and micro-segments. **`weak`**
//!   also takes needless corners out of what this click places, or (for neighbours) of the
//!   lines this move pushed. **`strong`** also shortens the current leg's earlier
//!   segments, and pulls every pushed neighbour back toward its board place where room
//!   opens up: to the board place itself where that keeps the rules, else to its board
//!   shape walked round the route and the other pushed lines, when that is shorter.
//! - **The route is smoothed back to the current leg's first point** (where it left a Pad,
//!   a Via or a change of width), each stretch at one width on its own. A segment that
//!   breaks a rule (in `ignore` and `highlight`) stays as it is.
//! - **Smoothing never touches board copper this route did not push**: it works only on
//!   the route and on the lines in `pushed`.
//! - **New segments keep the corner style**: the route's run in its Corner mode's
//!   directions, a neighbour's in the directions it has.
//! - **`pcb.route.pad_entry_stability`** guards a line end at a Pad's anchor whose segment
//!   leaves along one of the Pad's axes (a centred entry): smoothing takes it off the axes
//!   only to save more than the stability times a fifth of the Pad's smaller side. An entry
//!   already off them is not guarded, so smoothing never pulls it back to the centre.
//!
//! Shortening and pulling back spend the move's budget and stop where it runs out. The
//! clean-up always runs, so no value leaves a micro-segment it could take out.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, RuleField, RuleKind, Uuid};
use reda_router::smooth::length;
use reda_router::{Angles, Budget, Entry, smooth};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::board::Laid;
use super::coupled::smooth as body;
use super::tally::Tally;
use super::{CornerMode, Pushed, Request, Step, push, walk};
use crate::copper::{Copper, Item};

/// How strongly a route, or the neighbours it pushed, is smoothed. Kept in
/// `pcb.route.smoothing` and `pcb.route.smoothing_neighbours`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Smoothing {
    /// Only overlaps and zero-length pieces are cleaned up.
    Off,
    /// Needless corners go from what this click placed or pushed.
    Weak,
    /// As `weak`, and it also shortens this route's earlier segments and pulls pushed
    /// neighbours back toward where they were when room opens up.
    #[default]
    Strong,
}

impl Smoothing {
    /// The value `S` goes to next: `off`, `weak`, `strong`.
    pub fn next(self) -> Smoothing {
        match self {
            Smoothing::Off => Smoothing::Weak,
            Smoothing::Weak => Smoothing::Strong,
            Smoothing::Strong => Smoothing::Off,
        }
    }
}

/// The smoothing a route is proposed with: the route's own, its neighbours', and how
/// firmly a centred Pad entry holds; and what a push does with the neighbours' joints.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SmoothingOptions {
    /// `pcb.route.smoothing`.
    pub route: Smoothing,
    /// `pcb.route.smoothing_neighbours`.
    pub neighbours: Smoothing,
    /// `pcb.route.pad_entry_stability`, 0 (off) to [`MAX_PAD_ENTRY_STABILITY`].
    pub pad_entry_stability: u8,
    /// `pcb.route.push_vias`: a push moves unlocked Vias and T-junctions, each with its
    /// Tracks.
    pub push_vias: bool,
    /// How the neighbours a push moves corner.
    pub hugging: super::Hugging,
}

/// The highest `pcb.route.pad_entry_stability`.
pub const MAX_PAD_ENTRY_STABILITY: u8 = 10;

impl Default for SmoothingOptions {
    /// The shipped Preferences: `strong` for the route, `weak` for neighbours, stability 5,
    /// Vias and T-junctions pushed.
    fn default() -> SmoothingOptions {
        SmoothingOptions {
            route: Smoothing::Strong,
            neighbours: Smoothing::Weak,
            pad_entry_stability: 5,
            push_vias: true,
            hugging: super::Hugging::default(),
        }
    }
}

/// The longest segment DRC flags as a micro-segment on `net`; zero for none.
pub(crate) fn micro_segment(pcb: &PcbDocument, net: Option<Uuid>) -> Nm {
    crate::rules::resolve(pcb, net, RuleKind::MicroSegment, RuleField::MaxLength)
        .and_then(|limit| limit.value.length())
        .unwrap_or(Nm::ZERO)
}

/// Whether `points` has a segment no longer than `net`'s micro-segment length.
pub(super) fn has_micro_segment(pcb: &PcbDocument, net: Option<Uuid>, points: &[Point]) -> bool {
    let micro = micro_segment(pcb, net).0 as f64;
    micro > 0.0 && points.windows(2).any(|w| length(w) <= micro)
}

/// The entry smoothing guards at `at` on `layer`: a Pad whose anchor is `at`, with a
/// penalty of `stability` fifths of its smaller side. None at stability 0.
pub(super) fn entry(
    copper: &Copper,
    pcb: &PcbDocument,
    layer: Uuid,
    at: Point,
    stability: u8,
) -> Option<Entry> {
    if stability == 0 {
        return None;
    }
    copper.items_at(layer, at).into_iter().find_map(|item| {
        let pad = match item {
            Item::Pad { footprint, pad } => {
                let instance = pcb.footprint(footprint)?;
                crate::placed::placed_pads(pcb, instance)
                    .into_iter()
                    .find(|p| p.pad == pad)?
            }
            Item::FreePad { uuid } => crate::placed::placed_free_pad(pcb.free_pad(uuid)?),
            _ => return None,
        };
        let side = pad.outline.width.0.min(pad.outline.height.0);
        (pad.at == at).then_some(Entry {
            rotation: pad.rotation,
            penalty: Nm(side * i64::from(stability) / 5),
        })
    })
}

/// The directions the route's new segments take: its Corner mode's.
fn angles(corner: CornerMode) -> Angles {
    match corner {
        CornerMode::Deg90 | CornerMode::Deg90Arc => Angles::Orthogonal,
        CornerMode::Deg45 | CornerMode::Deg45Arc => Angles::Octagonal,
        CornerMode::Any => Angles::Any,
    }
}

/// `points`, a walked route on `r`'s Layer, cleaned up: its micro-segments taken out
/// where a replacement keeps the rules (`clear`). Spends no budget.
pub(super) fn clean_route(
    pcb: &PcbDocument,
    r: &Request,
    points: &[Point],
    clear: &impl Fn(Point, Point) -> bool,
) -> Vec<Point> {
    let settings = reda_router::Smoothing {
        shorten: false,
        from: 0,
        fixed: Vec::new(),
        angles: angles(r.corner),
        micro: micro_segment(pcb, r.net),
        entries: [None, None],
    };
    smooth(
        points,
        &settings,
        &|a, b, _: &mut Budget| clear(a, b),
        &mut Budget::new(0),
    )
}

/// The route as smoothing leaves it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Smoothed {
    /// How many of the current leg's placed points stay, when `strong` reshaped the
    /// rest or the route ran back over the leg and was folded; `None` when the leg stays
    /// as it is.
    pub kept: Option<usize>,
    /// From the last point that stays (the request's start, or the last kept point) to
    /// the end.
    pub path: Vec<Point>,
    /// Each segment's width.
    pub widths: Vec<Nm>,
    /// The pieces of the placed leg a loop removal inside the route took out, as
    /// `(from, to, width)`, for the red preview of what loop removal deletes.
    pub removed: Vec<(Point, Point, Nm)>,
}

/// The route's `path` from `r.start` (each segment's width in `widths`, and `broken`
/// where it breaks a rule) smoothed at `r.smoothing.route`, the current leg's earlier
/// segments with it at `strong`. `clear` says whether a segment of a width keeps the
/// rules, and takes what its check costs from the budget it is handed.
///
/// Where the smoothed route runs straight back over itself, as when a shortened path
/// lies along copper the leg before it laid (`off` and up clean up overlaps), the stretch it backs over is folded out (`fold`), as
/// [`place`](super::place) folds a leg. With loop removal on, a leg that comes back onto
/// the route's own copper takes the loop out (`unloop`), and one that ends beside it lands
/// on it (`land`). The corner any
/// of these leaves joins two clicks' copper where no click was, so it is this click's
/// corner: the route is smoothed again from just before it.
///
/// `arriving` is the point before the leg's start where the leg before it joins it on
/// this Layer. `start_ours` says `r.start` is a corner the route left where it came back
/// onto a leg it laid before its Vias, partway along a segment, and no click: in Any Angle
/// it is cut where it is sharp, as the router's other corners are.
#[allow(clippy::too_many_arguments, reason = "one pass's whole setting")]
pub(super) fn route(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    (path, arriving, start_ours): (&[Point], Option<Point>, bool),
    widths: &[Nm],
    broken: &[bool],
    clear: &impl Fn(Point, Point, Nm, &mut Budget) -> bool,
    budget: &mut Budget,
) -> Smoothed {
    let level = r.smoothing.route;
    let leg: &[Point] = if r.leg.len() > 1 && r.leg.last() == Some(&r.start) {
        &r.leg
    } else {
        &[]
    };
    let k = leg.len().saturating_sub(1);
    let mut points = leg[..k].to_vec();
    points.extend_from_slice(path);
    let mut seg_widths = vec![r.width; k];
    seg_widths.extend_from_slice(widths);
    // Which placed segments break a rule is not smoothing's work: not charged.
    let mut unpaid = Budget::new(u64::MAX);
    let mut fixed: Vec<bool> = leg
        .windows(2)
        .map(|w| {
            level == Smoothing::Strong
                && r.mode.violates()
                && !clear(w[0], w[1], r.width, &mut unpaid)
        })
        .collect();
    fixed.extend_from_slice(broken);
    let mut from = if level == Smoothing::Strong { 0 } else { k };
    let stability = r.smoothing.pad_entry_stability;
    let last = points.len() - 1;
    let entries = [
        entry(copper, pcb, r.layer, points[0], stability),
        entry(copper, pcb, r.layer, points[last], stability),
    ];
    let pass = Pass {
        level,
        angles: angles(r.corner),
        micro: micro_segment(pcb, r.net),
        entries,
        clear,
    };
    let mut line = Line {
        points,
        widths: seg_widths,
        fixed,
    };
    // The sharpest join the router may make itself, in the Any Angle mode (the others
    // turn by 45° or 90° only).
    let min = sharpest_join(pcb).filter(|_| r.corner.straight() == CornerMode::Any);
    let loops = loops_on(pcb, r);
    let unpaid = |a: Point, b: Point, width: Nm| clear(a, b, width, &mut Budget::new(u64::MAX));
    // Copper on the board where the route ends: a Pad, a Via or Track it joins there.
    let joins = |p: Point| !copper.items_at(r.layer, p).is_empty();
    // A walk back round what the leg before it walked round retraces it, and so can a
    // shortened path, and a leg can come back onto the route's own copper: the route is
    // folded and its loops taken out before the first pass and after each. Each takes
    // points out, so this ends; the cap only guards the budget.
    let mut removed: Vec<(Point, Point, Nm)> = Vec::new();
    let unsmoothed = line.clone();
    for round in 0..=MAX_FOLDS {
        let corner = clean(&mut line, loops, pass.micro, &unpaid, &joins, &mut removed);
        if let Some(corner) = corner {
            from = from.min(corner.saturating_sub(1));
        } else if round > 0 {
            break;
        }
        line = pass.run(&line, from, budget);
    }
    if let Some(min) = min {
        // The router's own corners: every one but the click and the leg's corners whose
        // joins this click left as they were (which hold the earlier clicks).
        let ours = |a: Point, p: Point, b: Point| {
            (p != r.start || start_ours)
                && !r
                    .leg
                    .windows(3)
                    .any(|w| w[1] == p && (w[0], w[2]) == (a, b))
        };
        // Where a chord across a corner on a Rule Area's edge crosses that edge.
        let areas = super::areas::width_areas(pcb);
        let edge = |a: Point, b: Point| match areas.split_segment(a, b)[..] {
            [_, (_, at, _)] => Some(at),
            _ => None,
        };
        let sides = super::areas::Sides::of(pcb, r);
        let on_side =
            |a: Point, b: Point, width: Nm| sides.as_ref().is_some_and(|s| s.fits(a, b, width));
        cut_sharp(
            &mut line,
            min,
            pass.micro,
            &ours,
            (&edge, &on_side),
            &|a, b, width| clear(a, b, width, &mut Budget::new(u64::MAX)),
        );
        // The join at the line's start with the leg before it, across a width change,
        // is out of `cut_sharp`'s reach: where smoothing made it sharp, the line keeps
        // its shape (folded and without its loops).
        let sharp_start = |l: &Line| {
            arriving.is_some_and(
                |q| matches!(l.points[..], [p, b, ..] if p != q && join_angle(q, p, b) < min),
            )
        };
        if sharp_start(&line) && !sharp_start(&unsmoothed) {
            line = unsmoothed;
            removed.clear();
            clean(&mut line, loops, pass.micro, &unpaid, &joins, &mut removed);
        }
    }
    let Line {
        points: out,
        widths: out_widths,
        ..
    } = line;
    let same = leg.iter().zip(&out).take_while(|(x, y)| x == y).count();
    // What the red preview shows: only copper the user sees placed.
    removed.retain(|&(a, b, _)| {
        leg.windows(2)
            .any(|w| on_segment(a, w[0], w[1]) && on_segment(b, w[0], w[1]))
    });
    if leg.is_empty() || same == leg.len() {
        Smoothed {
            kept: None,
            path: out[k..].to_vec(),
            widths: out_widths[k..].to_vec(),
            removed,
        }
    } else {
        Smoothed {
            kept: Some(same),
            path: out[same - 1..].to_vec(),
            widths: out_widths[same - 1..].to_vec(),
            removed,
        }
    }
}

/// The sharpest join the route may make where no click is, in millidegrees: what the
/// board's `acute_angle` `min` passes (`drc.run` allows its tolerance under it). `None`
/// when the rule is off.
pub(super) fn sharpest_join(pcb: &PcbDocument) -> Option<f64> {
    let rule = pcb
        .board_rule_of(RuleKind::AcuteAngle)
        .filter(|rule| rule.enabled)?;
    let min = rule.values.angle_min?;
    Some(min.0 as f64 - crate::drc::acute_angle::TOLERANCE)
}

/// The angle at `p` between `p`–`a` and `p`–`b`, in millidegrees from 0 (a hairpin) to
/// 180 000 (straight on), as `drc.run` measures a join.
pub(super) fn join_angle(a: Point, p: Point, b: Point) -> f64 {
    let u = ((a.x.0 - p.x.0) as f64, (a.y.0 - p.y.0) as f64);
    let v = ((b.x.0 - p.x.0) as f64, (b.y.0 - p.y.0) as f64);
    let cross = u.0 * v.1 - u.1 * v.0;
    let dot = u.0 * v.0 + u.1 * v.1;
    cross.abs().atan2(dot).to_degrees() * 1000.0
}

/// Takes out each corner of an Any Angle `line` that `ours` names (given the corner with
/// the points before and after it) and that joins sharper than `min` millidegrees:
/// the router never makes a sharp join where no
/// click is. The corner goes where the segment that skips it
/// keeps the rules, else the largest chord across it that keeps them cuts it, which leaves
/// two joins of at least 90°. A hairpin too narrow for a chord moves its corner along one
/// of its segments, past the other's corner. A cut leaves no micro-segment; a corner
/// nothing can cut stays. The line's ends stay, and so does a corner next to a segment that breaks a rule.
/// A corner where the width changes, on a Rule Area's edge, is cut only by a chord broken
/// where it crosses that edge (`edge`), each side at its width: the break stays on the
/// edge. Where one of its segments runs along the edge, no chord crosses it: the chord
/// from that segment, on the edge, runs on one side at that side's width (`on_side`), and
/// the break stays where it starts. `clear` says whether a segment of a width keeps the
/// rules; this is clean-up and spends no budget.
fn cut_sharp(
    line: &mut Line,
    min: f64,
    micro: Nm,
    ours: &impl Fn(Point, Point, Point) -> bool,
    (edge, on_side): (
        &impl Fn(Point, Point) -> Option<Point>,
        &impl Fn(Point, Point, Nm) -> bool,
    ),
    clear: &impl Fn(Point, Point, Nm) -> bool,
) {
    let long = |q: Point, r: Point| q != r && (micro.0 <= 0 || length(&[q, r]) > micro.0 as f64);
    let mut i = 1;
    let mut rounds = 4 * line.points.len() + 16;
    while i + 1 < line.points.len() && rounds > 0 {
        rounds -= 1;
        let (a, p, b) = (line.points[i - 1], line.points[i], line.points[i + 1]);
        let width = line.widths[i];
        if !ours(a, p, b) || line.fixed[i - 1] || line.fixed[i] || join_angle(a, p, b) >= min {
            i += 1;
            continue;
        }
        let before = line.widths[i - 1];
        if before != width {
            // The largest chord that crosses the edge once and keeps the rules each side.
            let (to_a, to_b) = (length(&[p, a]), length(&[p, b]));
            let toward = |q: Point, d: f64, s: f64| {
                Point::new(
                    Nm(p.x.0 + ((q.x.0 - p.x.0) as f64 * s / d).round() as i64),
                    Nm(p.y.0 + ((q.y.0 - p.y.0) as f64 * s / d).round() as i64),
                )
            };
            let mut s = to_a.min(to_b);
            let mut added = 0;
            while s >= 1.0 && added == 0 {
                let (qa, qb) = (toward(a, to_a, s), toward(b, to_b, s));
                let crossing = edge(qa, qb).filter(|&e| {
                    long(a, qa)
                        && long(qa, e)
                        && long(e, qb)
                        && long(qb, b)
                        && clear(qa, e, before)
                        && clear(e, qb, width)
                });
                if let Some(e) = crossing {
                    line.points.splice(i..=i, [qa, e, qb]);
                    line.widths.splice(i..i, [before, width]);
                    line.fixed.splice(i..i, [false, false]);
                    added = 3;
                } else if let Some(w) = [width, before].into_iter().find(|&w| {
                    long(a, qa)
                        && long(qa, qb)
                        && long(qb, b)
                        && on_side(qa, qb, w)
                        && clear(qa, qb, w)
                }) {
                    line.points.splice(i..=i, [qa, qb]);
                    line.widths.insert(i, w);
                    line.fixed.insert(i, false);
                    added = 2;
                }
                s /= 2.0;
            }
            i += added.max(1);
            continue;
        }
        if long(a, b) && clear(a, b, width) {
            line.points.remove(i);
            line.widths.remove(i);
            line.fixed.remove(i);
            i = (i - 1).max(1);
            continue;
        }
        let (to_a, to_b) = (length(&[p, a]), length(&[p, b]));
        let toward = |q: Point, d: f64, s: f64| {
            Point::new(
                Nm(p.x.0 + ((q.x.0 - p.x.0) as f64 * s / d).round() as i64),
                Nm(p.y.0 + ((q.y.0 - p.y.0) as f64 * s / d).round() as i64),
            )
        };
        let mut s = to_a.min(to_b);
        let mut cut = None;
        while s >= 1.0 && cut.is_none() {
            let (qa, qb) = (toward(a, to_a, s), toward(b, to_b, s));
            if long(a, qa) && long(qa, qb) && long(qb, b) && clear(qa, qb, width) {
                cut = Some((qa, qb));
            }
            s /= 2.0;
        }
        if let Some((qa, qb)) = cut {
            line.points.splice(i..=i, [qa, qb]);
            line.widths.insert(i, width);
            line.fixed.insert(i, false);
            i += 2;
            continue;
        }
        // A hairpin too narrow for a chord longer than a micro-segment: keep the corner on
        // one side and meet the other segment further along it, past where the hairpin
        // turns, where that keeps the rules. The point moves along a segment the line
        // had, so the join there is straight on.
        let mut moved = None;
        for (keep, far, to_keep, to_far) in [(a, b, to_a, to_b), (b, a, to_b, to_a)] {
            let mut t = to_far;
            while t > to_keep && moved.is_none() {
                let q = toward(far, to_far, t);
                if long(keep, q) && long(q, far) && clear(keep, q, width) {
                    moved = Some(q);
                }
                t /= 2.0;
            }
        }
        match moved {
            Some(q) => {
                line.points[i] = q;
                i = (i - 1).max(1);
            }
            None => i += 1,
        }
    }
}

/// Whether loop removal is on for the route: `pcb.route.loop_removal`, unless the Net's
/// own `loop_removal` turns it off.
pub(super) fn loops_on(pcb: &PcbDocument, r: &Request) -> bool {
    r.loops.enabled
        && r.net
            .is_none_or(|net| pcb.net(net).is_none_or(|n| n.loop_removal))
}

/// `line` folded ([`fold`]) and, with loop removal on, without its loops ([`unloop`]) and
/// landed on its own copper ([`land`]), until none is left, with what those took out in
/// `removed`. Returns the first corner any of them left, or `None` when nothing changed.
fn clean(
    line: &mut Line,
    loops: bool,
    micro: Nm,
    clear: &impl Fn(Point, Point, Nm) -> bool,
    joins: &impl Fn(Point) -> bool,
    removed: &mut Vec<(Point, Point, Nm)>,
) -> Option<usize> {
    let mut first: Option<usize> = None;
    // Each step takes at least one point out.
    for _ in 0..=line.points.len() {
        let corner = fold(line, micro, clear).or_else(|| {
            loops
                .then(|| unloop(line, clear, removed).or_else(|| land(line, joins, removed)))
                .flatten()
        });
        let Some(corner) = corner else {
            break;
        };
        first = Some(first.map_or(corner, |f| f.min(corner)));
    }
    first
}

/// `line` with its first loop taken out: where a segment comes back onto copper the line
/// laid before (a corner, partway along a segment, or across one, within
/// [`ROUNDING`](super::ROUNDING)), the line goes on from that point, and the loop it ran
/// round since it was last there goes, with any click on it. This is loop removal
/// inside one route: the loop leads nowhere
/// the route goes on to. A piece that is not part of a segment the line had is laid only
/// where `clear` says it keeps the rules. Returns the corner where the line now comes
/// back, or `None` when it has no loop. What goes is added to `removed`.
fn unloop(
    line: &mut Line,
    clear: &impl Fn(Point, Point, Nm) -> bool,
    removed: &mut Vec<(Point, Point, Nm)>,
) -> Option<usize> {
    let n = line.points.len();
    // Segment `k` runs from point `k - 1` to point `k`.
    for k2 in 3..n {
        let (c, d) = (line.points[k2 - 1], line.points[k2]);
        let mut best: Option<(f64, usize, Point)> = None;
        for k1 in 1..k2 - 1 {
            let (a, b) = (line.points[k1 - 1], line.points[k1]);
            if let Some((t, x)) = contact(a, b, c, d)
                && best.is_none_or(|(s, ..)| t < s)
            {
                best = Some((t, k1, x));
            }
        }
        let Some((_, k1, x)) = best else {
            continue;
        };
        let (before, after) = (line.points[k1 - 1], line.points[k2]);
        let (w1, w2) = (line.widths[k1 - 1], line.widths[k2 - 1]);
        if (!on_segment(x, before, line.points[k1]) && !clear(before, x, w1))
            || (!on_segment(x, c, after) && !clear(x, after, w2))
        {
            continue;
        }
        let (f1, f2) = (line.fixed[k1 - 1], line.fixed[k2 - 1]);
        // The loop: from where the line comes back, round, and back to it.
        if x != line.points[k1] {
            removed.push((x, line.points[k1], w1));
        }
        for i in k1..k2 - 1 {
            removed.push((line.points[i], line.points[i + 1], line.widths[i]));
        }
        if c != x {
            removed.push((c, x, w2));
        }
        let mut points = line.points[..k1].to_vec();
        let mut widths = line.widths[..k1 - 1].to_vec();
        let mut fixed = line.fixed[..k1 - 1].to_vec();
        if x != before {
            points.push(x);
            widths.push(w1);
            fixed.push(f1);
        }
        let corner = points.len() - 1;
        if after != x {
            points.push(after);
            widths.push(w2);
            fixed.push(f2);
        }
        points.extend_from_slice(&line.points[k2 + 1..]);
        widths.extend_from_slice(&line.widths[k2..]);
        fixed.extend_from_slice(&line.fixed[k2..]);
        *line = Line {
            points,
            widths,
            fixed,
        };
        return Some(corner);
    }
    None
}

/// Where `c`-`d` first meets `a`-`b`, going from `c`: how far along (0 to 1) and the
/// point. Within [`ROUNDING`](super::ROUNDING) counts as meeting.
pub(super) fn contact(a: Point, b: Point, c: Point, d: Point) -> Option<(f64, Point)> {
    let mut best: Option<(f64, Point)> = None;
    let mut take = |t: f64, x: Point| {
        if best.is_none_or(|(s, _)| t < s) {
            best = Some((t, x));
        }
    };
    if near_on(c, a, b) {
        take(0.0, c);
    }
    if near_on(d, a, b) {
        take(1.0, d);
    }
    for p in [a, b] {
        if near_on(p, c, d) {
            take(fraction(p, c, d), p);
        }
    }
    let (o1, o2) = (turn(c, d, a), turn(c, d, b));
    let (o3, o4) = (turn(a, b, c), turn(a, b, d));
    if o1.signum() * o2.signum() < 0 && o3.signum() * o4.signum() < 0 {
        let t = o3 as f64 / (o3 - o4) as f64;
        let x = Point::new(
            Nm(c.x.0 + ((d.x.0 - c.x.0) as f64 * t).round() as i64),
            Nm(c.y.0 + ((d.y.0 - c.y.0) as f64 * t).round() as i64),
        );
        take(t, x);
    }
    best
}

/// The cross product of `b - a` and `c - a`: positive when `c` lies to the left of `a`-`b`.
fn turn(a: Point, b: Point, c: Point) -> i128 {
    let (u, v) = (
        (i128::from(b.x.0 - a.x.0), i128::from(b.y.0 - a.y.0)),
        (i128::from(c.x.0 - a.x.0), i128::from(c.y.0 - a.y.0)),
    );
    u.0 * v.1 - u.1 * v.0
}

/// How far along `a`-`b` the foot of `p` lies, as a fraction of its length.
fn fraction(p: Point, a: Point, b: Point) -> f64 {
    let d = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let q = ((p.x.0 - a.x.0) as f64, (p.y.0 - a.y.0) as f64);
    (d.0 * q.0 + d.1 * q.1) / (d.0 * d.0 + d.1 * d.1)
}

/// Whether `p` lies on `a`-`b`, ends included, within [`ROUNDING`](super::ROUNDING).
fn near_on(p: Point, a: Point, b: Point) -> bool {
    let d = (i128::from(b.x.0 - a.x.0), i128::from(b.y.0 - a.y.0));
    let q = (i128::from(p.x.0 - a.x.0), i128::from(p.y.0 - a.y.0));
    let length = d.0 * d.0 + d.1 * d.1;
    let along = d.0 * q.0 + d.1 * q.1;
    let cross = turn(a, b, p);
    length > 0
        && (0..=length).contains(&along)
        && cross * cross <= super::ROUNDING * super::ROUNDING * length
}

/// Whether `p` lies exactly on `a`-`b`, ends included.
pub(super) fn on_segment(p: Point, a: Point, b: Point) -> bool {
    let d = (i128::from(b.x.0 - a.x.0), i128::from(b.y.0 - a.y.0));
    let q = (i128::from(p.x.0 - a.x.0), i128::from(p.y.0 - a.y.0));
    turn(a, b, p) == 0 && (0..=d.0 * d.0 + d.1 * d.1).contains(&(d.0 * q.0 + d.1 * q.1))
}

/// `line` landed on its own copper where its end lies beside it: off the centre line of
/// an earlier segment but close enough that the two Tracks' copper touch, which
/// `drc.run` reports as a `poor_connection`. The line ends instead at the point of that
/// segment nearest its end, and what it ran after that point goes, as [`unloop`] takes a
/// loop out: the route lands on copper it laid. Only where the line runs round a loop to
/// get there, and not on the segment before the last; an end that `joins` board copper
/// stays. What goes is added to `removed`.
/// Returns the new end's corner, or `None`.
fn land(
    line: &mut Line,
    joins: &impl Fn(Point) -> bool,
    removed: &mut Vec<(Point, Point, Nm)>,
) -> Option<usize> {
    let n = line.points.len();
    let end = line.points[n - 1];
    if n < 3 || joins(end) {
        return None;
    }
    let last = line.widths[n - 2].0 as f64;
    let mut best: Option<(f64, usize, Point)> = None;
    // Not the segment the last one turns off: their joint is a click's or a corner's.
    for m in 1..n - 2 {
        let (a, b) = (line.points[m - 1], line.points[m]);
        if a == b {
            continue;
        }
        let t = fraction(end, a, b).clamp(0.0, 1.0);
        let foot = Point::new(
            Nm(a.x.0 + ((b.x.0 - a.x.0) as f64 * t).round() as i64),
            Nm(a.y.0 + ((b.y.0 - a.y.0) as f64 * t).round() as i64),
        );
        let off = ((end.x.0 - foot.x.0) as f64).hypot((end.y.0 - foot.y.0) as f64);
        let width = line.widths[m - 1].0 as f64;
        // Only a loop: the line runs well over both widths from there round to its end,
        // not round a few short corners.
        let round = length(&[foot, b]) + length(&line.points[m..]);
        if 2.0 * off > width
            && 2.0 * off < width + last
            && round > 2.0 * (width + last)
            && best.is_none_or(|(o, ..)| off < o)
        {
            best = Some((off, m, foot));
        }
    }
    let (_, m, foot) = best?;
    let (w, f) = (line.widths[m - 1], line.fixed[m - 1]);
    if foot != line.points[m] {
        removed.push((foot, line.points[m], w));
    }
    for i in m..n - 1 {
        removed.push((line.points[i], line.points[i + 1], line.widths[i]));
    }
    line.points.truncate(m);
    line.widths.truncate(m - 1);
    line.fixed.truncate(m - 1);
    if foot != line.points[m - 1] {
        line.points.push(foot);
        line.widths.push(w);
        line.fixed.push(f);
    }
    Some(line.points.len() - 1)
}

/// How many times [`route`] folds the route and smooths it again, at most.
const MAX_FOLDS: usize = 4;

/// A route being smoothed: its corners, and each segment's width and whether it breaks a
/// rule (and so stays as it is).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    points: Vec<Point>,
    widths: Vec<Nm>,
    fixed: Vec<bool>,
}

/// One smoothing pass over the route: its level and settings.
struct Pass<'a, C> {
    level: Smoothing,
    angles: Angles,
    micro: Nm,
    /// The Pad entries at the route's start and end.
    entries: [Option<Entry>; 2],
    clear: &'a C,
}

impl<C: Fn(Point, Point, Nm, &mut Budget) -> bool> Pass<'_, C> {
    /// `line` smoothed from the point after `from`, each stretch at one width on its own;
    /// a segment that breaks a rule stays as it is.
    fn run(&self, line: &Line, from: usize, budget: &mut Budget) -> Line {
        let Line {
            points,
            widths,
            fixed,
        } = line;
        let last = points.len() - 1;
        let mut out = Line {
            points: vec![points[0]],
            widths: Vec::new(),
            fixed: Vec::new(),
        };
        let mut a = 0;
        while a < last {
            let width = widths[a];
            if fixed[a] {
                out.points.push(points[a + 1]);
                out.widths.push(width);
                out.fixed.push(true);
                a += 1;
                continue;
            }
            let mut b = a + 1;
            while b < last && !fixed[b] && widths[b] == width {
                b += 1;
            }
            let run = &points[a..=b];
            let smoothed = if from >= b {
                run.to_vec()
            } else {
                let settings = reda_router::Smoothing {
                    shorten: self.level != Smoothing::Off,
                    from: from.saturating_sub(a),
                    fixed: Vec::new(),
                    angles: self.angles,
                    micro: self.micro,
                    entries: [
                        self.entries[0].filter(|_| a == 0),
                        self.entries[1].filter(|_| b == last),
                    ],
                };
                smooth(
                    run,
                    &settings,
                    &|p, q, b: &mut Budget| (self.clear)(p, q, width, b),
                    budget,
                )
            };
            out.points.extend_from_slice(&smoothed[1..]);
            out.widths
                .extend(std::iter::repeat_n(width, smoothed.len() - 1));
            out.fixed
                .extend(std::iter::repeat_n(false, smoothed.len() - 1));
            a = b;
        }
        out
    }
}

/// `line` folded where it runs straight back over itself: the stretch it backs over goes,
/// rather than be laid twice, as [`place`](super::place) folds a leg. Straight back means
/// within [`ROUNDING`](super::ROUNDING), as a leg back to a corner at 45° may miss it by
/// that. Only where both segments have one width and neither breaks a rule; the line's
/// ends stay. Where it comes back less than a `micro` segment short of where it ran out
/// from, that piece goes too, the line running on from there, where `clear` lets it: two
/// walks round one corner, out and back, may turn a few micrometres apart. Returns the
/// first corner the fold left (the point where the line now turns), or `None` when
/// nothing folded.
fn fold(line: &mut Line, micro: Nm, clear: &impl Fn(Point, Point, Nm) -> bool) -> Option<usize> {
    let mut first: Option<usize> = None;
    let mut k = 1;
    while k + 1 < line.points.len() {
        let (a, b, c) = (line.points[k - 1], line.points[k], line.points[k + 1]);
        if a == b {
            // A piece of no length, left where a fold came back a rounding off its start.
            let gone = if k + 1 < line.points.len() { k } else { k - 1 };
            line.points.remove(gone);
            line.widths.remove(k - 1);
            line.fixed.remove(k - 1);
            k = (k - 1).max(1);
            continue;
        }
        let back = (i128::from(b.x.0 - a.x.0), i128::from(b.y.0 - a.y.0));
        let on = (i128::from(c.x.0 - b.x.0), i128::from(c.y.0 - b.y.0));
        let (there, again) = (back.0 * back.0 + back.1 * back.1, on.0 * on.0 + on.1 * on.1);
        let cross = back.0 * on.1 - back.1 * on.0;
        let doubles_back = back.0 * on.0 + back.1 * on.1 < 0
            && cross * cross <= super::ROUNDING * super::ROUNDING * there.max(again);
        let foldable = line.widths[k - 1] == line.widths[k] && !line.fixed[k - 1] && !line.fixed[k];
        let gap = (i128::from(c.x.0 - a.x.0), i128::from(c.y.0 - a.y.0));
        // `c` is `a` again, or a rounding off it.
        let same = gap.0 * gap.0 + gap.1 * gap.1 <= super::ROUNDING * super::ROUNDING;
        // `c` is short of `a` by less than a micro-segment, and the line can run on from
        // `a` to the point after `c` instead.
        let short = !same
            && doubles_back
            && foldable
            && again < there
            && k + 2 < line.points.len()
            && (gap.0 * gap.0 + gap.1 * gap.1) < i128::from(micro.0) * i128::from(micro.0)
            && !line.fixed[k + 1]
            && clear(a, line.points[k + 2], line.widths[k + 1]);
        // A line that runs out and straight back to its start is left as it is.
        let whole = same && k == 1 && k + 2 == line.points.len();
        if !(doubles_back && foldable) || whole {
            k += 1;
            continue;
        }
        // `b` goes: the line runs from `a` to `c`, along `a`-`b` or on past `a`.
        line.points.remove(k);
        line.widths.remove(k);
        line.fixed.remove(k);
        let corner = if again < there && !same && !short {
            k
        } else {
            if same || short {
                // The piece from `a` to `c` goes too, the line's end stays.
                let gone = if k + 1 < line.points.len() { k } else { k - 1 };
                line.points.remove(gone);
                line.widths.remove(k - 1);
                line.fixed.remove(k - 1);
            }
            k - 1
        };
        first = Some(first.map_or(corner, |f| f.min(corner)));
        k = (k - 1).max(1);
    }
    first
}

/// The neighbours the route `pushed`, smoothed at `r.smoothing.neighbours` against the
/// route as it now runs: the current leg and the path ahead as `(from, to, width)`
/// segments on `r.layer`, with the earlier legs and Vias in `steps`. A line back in its
/// board place leaves the list.
#[allow(clippy::too_many_arguments, reason = "one pass's whole setting")]
pub(super) fn neighbours(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    route: &[(Point, Point, Nm)],
    pushed: Vec<Pushed>,
    budget: &mut Budget,
) -> Vec<Pushed> {
    if r.smoothing.neighbours == Smoothing::Off || pushed.is_empty() {
        return pushed;
    }
    let route = push::route_copper(copper, pcb, r, steps, ends, route);
    neighbours_against(copper, pcb, r, &route, &[], pushed, budget)
}

/// [`neighbours`] against the head's copper `route`, `(layer, net, shape)`, with the board
/// objects `hidden` (copper a drag moved off its board place) left out of every check.
pub(super) fn neighbours_against(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    route: &[(Uuid, Option<Uuid>, reda_model::geom::grown::Shape)],
    hidden: &[Uuid],
    mut pushed: Vec<Pushed>,
    budget: &mut Budget,
) -> Vec<Pushed> {
    let level = r.smoothing.neighbours;
    if level == Smoothing::Off || pushed.is_empty() {
        return pushed;
    }
    // A pushed pair's coupled stretches are smoothed as one body.
    let pairs = body::pairs(pcb, &pushed);
    let pass = body::Pass::Neighbours(level);
    body::bodies(
        copper,
        pcb,
        r,
        route,
        hidden,
        &mut pushed,
        &pairs,
        pass,
        budget,
    );
    if level == Smoothing::Strong {
        return_joints(copper, pcb, r, route, hidden, &mut pushed, budget);
    }
    for i in 0..pushed.len() {
        if (level == Smoothing::Weak && r.moved.contains(&pushed[i]))
            || pushed[i].via.is_some()
            || body::paired(&pairs, i)
        {
            continue;
        }
        let tally = Tally::default();
        let points = {
            let check = push::line_clear(copper, pcb, route, hidden, &pushed, i, &tally);
            let clear = |a, b, budget: &mut Budget| {
                let clear = check(a, b);
                tally.pay(budget).is_ok() && clear
            };
            let line = &pushed[i];
            // Weak changes only what this click pushed; strong may also change what earlier
            // clicks pushed, but never the board's copper.
            let fixed = match level {
                Smoothing::Weak => before(pcb, r, line),
                _ => board_points(pcb, line).unwrap_or_default(),
            };
            let shorter = line_pass(
                copper,
                pcb,
                r,
                line,
                &line.points,
                &fixed,
                true,
                &clear,
                budget,
            );
            if level == Smoothing::Strong {
                pull_back(copper, pcb, r, route, &pushed, i, shorter, &clear, budget)
            } else {
                shorter
            }
        };
        // A smoothed line keeps its ends' connections: no end left poorly joined or dangling.
        // Nor does it gain a micro-segment, which the push it smooths would have refused:
        // shortened onto a point just short of a corner it keeps, it would.
        // Shortened onto a corner the push left (board copper, so fixed), it can run back
        // over the stretch past it: that is folded, which leaves the copper as it is.
        let smoothed = Pushed {
            points: push::tidy(points),
            ..pushed[i].clone()
        };
        // Shortened at any angle, it can join sharp where it did not: such a join is cut,
        // or else the smoothing is not taken.
        let had = before(pcb, r, &pushed[i]);
        let smoothed = {
            let check = push::line_clear(copper, pcb, route, hidden, &pushed, i, &tally);
            Pushed {
                points: push::tidy(cut_sharp_joins(pcb, &smoothed, &had, &|a, b| check(a, b))),
                ..smoothed
            }
        };
        let old = std::mem::replace(&mut pushed[i], smoothed);
        if pushed[i].points != old.points {
            // Back in its board place it is as it was there; elsewhere its corners are made
            // again from what they were.
            let board = board_points(pcb, &pushed[i]).unwrap_or_default();
            let home = pushed[i].points == board;
            let was = if home {
                (board, old.board_bends.clone())
            } else {
                (old.points.clone(), old.bends.clone())
            };
            let around = around(copper, pcb, r, route, hidden);
            super::hug::refit(&around, &mut pushed, i, (&was.0, &was.1), &tally);
        }
        let smoothed = pushed[i].clone();
        let bad = push::gains_bad_end(copper, &pushed, i, hidden, &tally)
            || push::gains_micro_segment(pcb, &smoothed, &tally)
            || gains_sharp_join(pcb, &smoothed, &had);
        // Paid like any test; the line is decided either way.
        tally.pay(budget).ok();
        if bad {
            pushed[i] = old;
        }
    }
    drop_unmoved(pcb, &mut pushed);
    pushed
}

/// Drops each neighbour that is back where the board has it, but a part of a cut Track
/// ([`Pushed::cut`]) while another part of it has moved: the Track is written whole.
fn drop_unmoved(pcb: &PcbDocument, pushed: &mut Vec<Pushed>) {
    let mut kept: Vec<bool> = (pushed.iter())
        .map(|line| {
            board_points(pcb, line).as_deref() != Some(&line.points[..])
                || line.bends != line.board_bends
        })
        .collect();
    loop {
        let more = (0..pushed.len()).find(|&i| {
            !kept[i]
                && (0..pushed.len())
                    .any(|j| kept[j] && pushed[i].cut.iter().any(|t| pushed[j].cut.contains(t)))
        });
        let Some(i) = more else { break };
        kept[i] = true;
    }
    let mut kept = kept.into_iter();
    pushed.retain(|_| kept.next() == Some(true));
}

/// Puts each Via and T-junction back where the board has it, with every line on it and
/// every joint those lines moved with, where all of that keeps the rules.
fn return_joints(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    route: &[(Uuid, Option<Uuid>, reda_model::geom::grown::Shape)],
    hidden: &[Uuid],
    pushed: &mut Vec<Pushed>,
    budget: &mut Budget,
) {
    let mut done = vec![false; pushed.len()];
    for first in 0..pushed.len() {
        if done[first] || pushed[first].joints.is_empty() {
            continue;
        }
        let mut group = vec![first];
        let mut k = 0;
        while k < group.len() {
            let on = &pushed[group[k]];
            k += 1;
            for (i, p) in pushed.iter().enumerate() {
                let joined = p.net == on.net && p.joints.iter().any(|at| on.joints.contains(at));
                if joined && !group.contains(&i) {
                    group.push(i);
                }
            }
        }
        for &i in &group {
            done[i] = true;
        }
        let mut back = pushed.clone();
        for &i in &group {
            let Some(board) = board_points(pcb, &back[i]) else {
                continue;
            };
            back[i].points = board;
            back[i].bends = back[i].board_bends.clone();
            back[i].joints.clear();
        }
        let tally = Tally::default();
        let clear = group.iter().all(|&i| {
            let clear = if back[i].via.is_some() {
                push::via_clear(copper, pcb, route, hidden, &back, i, &tally)
            } else {
                let clear = push::line_clear(copper, pcb, route, hidden, &back, i, &tally);
                let round = push::geometry_clear(copper, pcb, &back, i, hidden, &tally);
                let on_route = |g| {
                    let line = &back[i];
                    let track = (line.layer, line.width, line.net);
                    let shape = {
                        use crate::copper::shape::BoardShape as _;
                        reda_model::geom::grown::Shape::track(g, line.width)
                    };
                    push::too_close(pcb, track, shape, route, &tally)
                };
                let whole = if back[i].bends.is_empty() {
                    (back[i].points.windows(2)).all(|w| clear(w[0], w[1]))
                } else {
                    back[i].pieces().iter().all(|g| round(g) && !on_route(g))
                };
                whole && !gains_sharp_join(pcb, &back[i], &before(pcb, r, &back[i]))
            };
            tally.pay(budget).is_ok() && clear
        });
        if clear {
            *pushed = back;
        }
    }
}

/// Each of the `lines` of `pushed` cleaned up against the route's copper `route` and the
/// other pushed lines: their micro-segments taken out where a replacement keeps the
/// rules. Spends no budget.
pub(super) fn clean_neighbours(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    route: &[(Uuid, Option<Uuid>, reda_model::geom::grown::Shape)],
    hidden: &[Uuid],
    pushed: &mut [Pushed],
    lines: &[usize],
) {
    let pairs: Vec<(usize, usize)> = body::pairs(pcb, pushed)
        .into_iter()
        .filter(|&(a, b)| lines.contains(&a) || lines.contains(&b))
        .collect();
    let mut none = Budget::new(0);
    body::bodies(
        copper,
        pcb,
        r,
        route,
        hidden,
        pushed,
        &pairs,
        body::Pass::Clean,
        &mut none,
    );
    let own = |i: usize, pushed: &[Pushed]| pushed[i].via.is_none() && !body::paired(&pairs, i);
    for &i in lines {
        if !own(i, pushed) {
            continue;
        }
        let points = {
            let unpaid = Tally::default();
            let check = push::line_clear(copper, pcb, route, hidden, pushed, i, &unpaid);
            let clear = |a, b, _: &mut Budget| check(a, b);
            let line = &pushed[i];
            let mut none = Budget::new(0);
            let fixed = before(pcb, r, line);
            line_pass(
                copper,
                pcb,
                r,
                line,
                &line.points,
                &fixed,
                false,
                &clear,
                &mut none,
            )
        };
        pushed[i].points = push::tidy(points);
        let line = &pushed[i];
        let unpaid = Tally::default();
        let check = push::line_clear(copper, pcb, route, hidden, pushed, i, &unpaid);
        let had = before(pcb, r, line);
        let cut = cut_sharp_joins(pcb, line, &had, &|a, b| check(a, b));
        pushed[i].points = push::tidy(cut);
    }
}

/// Gives each of the `lines` of `pushed` its arcs again, in the Hugging Style
/// ([`hug::refit`](super::hug::refit)), in order: a line round another one's arc comes after
/// it. The checks come out of `budget`.
#[allow(clippy::too_many_arguments, reason = "one pass's whole setting")]
pub(super) fn round_off(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    route: &[(Uuid, Option<Uuid>, reda_model::geom::grown::Shape)],
    hidden: &[Uuid],
    pushed: &mut [Pushed],
    lines: &[usize],
    budget: &mut Budget,
) -> Result<(), reda_router::OutOfSteps> {
    let around = around(copper, pcb, r, route, hidden);
    for &i in lines {
        let was = (r.moved.iter())
            .find(|m| m.key() == pushed[i].key())
            .map(|m| (m.points.clone(), m.bends.clone()))
            .unwrap_or_else(|| {
                let board = board_points(pcb, &pushed[i]).unwrap_or_default();
                (board, pushed[i].board_bends.clone())
            });
        let tally = Tally::default();
        super::hug::refit(&around, pushed, i, (&was.0, &was.1), &tally);
        tally.pay(budget)?;
    }
    Ok(())
}

fn around<'a>(
    copper: &'a Copper,
    pcb: &'a PcbDocument,
    r: &Request,
    route: &'a [(Uuid, Option<Uuid>, reda_model::geom::grown::Shape)],
    hidden: &'a [Uuid],
) -> super::hug::Around<'a> {
    super::hug::Around {
        copper,
        pcb,
        route,
        hidden,
        hugging: r.smoothing.hugging,
    }
}

/// Pushed `line`'s points with each sharp corner it gained cut as [`cut_sharp`] cuts the
/// route's: a corner sharper than the board's `acute_angle` that is new, or sharper than
/// the line had it at that point (`had`: the line's corners before). A line pushed at any
/// angle, or round a slanted segment, can meet what pushed it at a sharp angle, or close
/// a corner it had, and the router never makes a sharp join where no click is. `clear`
/// says whether a segment keeps the rules. Spends no budget.
pub(super) fn cut_sharp_joins(
    pcb: &PcbDocument,
    line: &Pushed,
    had: &[Point],
    clear: &impl Fn(Point, Point) -> bool,
) -> Vec<Point> {
    let Some(min) = sharpest_join(pcb) else {
        return line.points.clone();
    };
    let n = line.points.len();
    let mut cut = Line {
        points: line.points.clone(),
        widths: vec![line.width; n],
        fixed: vec![false; n],
    };
    cut_sharp(
        &mut cut,
        min,
        micro_segment(pcb, line.net),
        &|a, p, b| sharpened(had, p, join_angle(a, p, b)),
        // One width all along: no corner is on a width change.
        (&|_: Point, _: Point| None, &|_: Point, _: Point, _: Nm| {
            false
        }),
        &|a, b, _| clear(a, b),
    );
    cut.points
}

/// Whether pushed `line` joins sharper than the board's `acute_angle` at a corner it
/// gained or sharpened (`had`: its corners before): such a push or smoothing is refused,
/// as one that gains a micro-segment is. An arc that rounds a corner joins the line by its
/// tangents, which are the line's only where there was room for the whole arc.
pub(super) fn gains_sharp_join(pcb: &PcbDocument, line: &Pushed, had: &[Point]) -> bool {
    let Some(min) = sharpest_join(pcb) else {
        return false;
    };
    line.pieces().windows(2).any(|w| {
        crate::drc::acute_angle::join(&w[0], &w[1])
            .is_some_and(|angle| angle < min && sharpened(had, w[1].ends().0, angle))
    })
}

/// Whether a corner at `p` of `now` millidegrees is new to a line whose corners were
/// `had`, or sharper than the line had it there.
fn sharpened(had: &[Point], p: Point, now: f64) -> bool {
    !had.windows(3)
        .any(|w| w[1] == p && join_angle(w[0], w[1], w[2]) <= now)
}

/// The corners of pushed `line` as they were before this click: where an earlier click
/// pushed it, else on the board.
pub(super) fn before(pcb: &PcbDocument, r: &Request, line: &Pushed) -> Vec<Point> {
    r.moved
        .iter()
        .find(|m| m.key() == line.key())
        .map(|m| m.points.clone())
        .or_else(|| board_points(pcb, line))
        .unwrap_or_default()
}

/// One pass over `points`, a shape of pushed `line`, in the directions it has, with the
/// corners at `fixed` staying where they are.
#[allow(clippy::too_many_arguments, reason = "one pass's whole setting")]
fn line_pass(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    line: &Pushed,
    points: &[Point],
    fixed: &[Point],
    shorten: bool,
    clear: &impl Fn(Point, Point, &mut Budget) -> bool,
    budget: &mut Budget,
) -> Vec<Point> {
    let stability = r.smoothing.pad_entry_stability;
    let last = *points.last().expect("a line has points");
    let settings = reda_router::Smoothing {
        shorten,
        from: 0,
        fixed: fixed.to_vec(),
        angles: Angles::of(points),
        micro: micro_segment(pcb, line.net),
        entries: [
            entry(copper, pcb, line.layer, points[0], stability),
            entry(copper, pcb, line.layer, last, stability),
        ],
    };
    smooth(points, &settings, clear, budget)
}

/// Pushed line `i`, now at `current`, pulled back toward its board place: to the board
/// place itself where that keeps the rules, else to its board shape walked round the
/// route and the other pushed lines, when that keeps the rules and is shorter.
#[allow(clippy::too_many_arguments, reason = "one pass's whole setting")]
fn pull_back(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    route: &[(Uuid, Option<Uuid>, reda_model::geom::grown::Shape)],
    pushed: &[Pushed],
    i: usize,
    current: Vec<Point>,
    clear: &impl Fn(Point, Point, &mut Budget) -> bool,
    budget: &mut Budget,
) -> Vec<Point> {
    let line = &pushed[i];
    let Some(board) = board_points(pcb, line) else {
        return current;
    };
    // A line whose end moved with its joint goes back only with the joint.
    if board == current || (board.first(), board.last()) != (current.first(), current.last()) {
        return current;
    }
    let keeps = |points: &[Point], budget: &mut Budget| {
        points
            .windows(2)
            .all(|w| budget.spend(1).is_ok() && clear(w[0], w[1], budget))
    };
    if keeps(&board, budget) {
        return board;
    }
    // In the Any Angle mode a line this click pushed afresh is already its board shape
    // walked round turned hulls of what pushed it: a walk round octagons, which hold those
    // hulls, can't be shorter, and round a stack of slanted lines it costs many steps.
    let earlier = r.moved.iter().any(|m| m.key() == line.key());
    if r.corner == CornerMode::Any && !earlier {
        return current;
    }
    let others: Vec<Pushed> = pushed
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != i)
        .map(|(_, p)| p.clone())
        .collect();
    let laid = Laid {
        lines: false,
        joints: false,
        moved: &others,
        placed: route.to_vec(),
        pair: Vec::new(),
    };
    let track = (line.layer, line.width, line.net);
    let Ok(walked) = walk::walk(
        copper,
        pcb,
        track,
        CornerMode::Deg45,
        &line.tracks,
        laid,
        &board,
        budget,
    ) else {
        return current;
    };
    let fixed = board_points(pcb, line).unwrap_or_default();
    let walked = line_pass(copper, pcb, r, line, &walked, &fixed, true, clear, budget);
    if length(&walked) + 2.0 < length(&current)
        && !has_micro_segment(pcb, line.net, &walked)
        && keeps(&walked, budget)
    {
        walked
    } else {
        current
    }
}

/// The corners pushed `line` has on the board, from the end its new path starts at.
pub(super) fn board_points(pcb: &PcbDocument, line: &Pushed) -> Option<Vec<Point>> {
    if !line.board.is_empty() {
        return Some(line.board.clone());
    }
    let mut points = vec![*line.points.first()?];
    for track in &line.tracks {
        let (a, b) = pcb.track(*track)?.geometry.ends();
        let at = *points.last().expect("a start");
        if a == at {
            points.push(b);
        } else if b == at {
            points.push(a);
        } else {
            return None;
        }
    }
    Some(points)
}
