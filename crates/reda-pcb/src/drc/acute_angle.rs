//! The acute angle check: two Track segments of one
//! Net that share an end point on one Layer and meet at less than the board-wide
//! `acute_angle` `min`.
//!
//! - **The angle** is between the two segments' directions away from the joint: a line's
//!   towards its other end, an arc's along its tangent there. A straight run is 180°, a
//!   hairpin 0°.
//! - **A joint of three or more segments** has every pair measured, and is reported once,
//!   with its sharpest pair.
//! - **A joint on a Pad, Free Pad or Via of the same Net is skipped:** that copper covers
//!   the corner.
//! - **The limit is strict,** with a fixed tolerance of [`TOLERANCE`]: a join of exactly
//!   `min`, or one stored with rounding just under it, passes.
//!
//! One Violation per joint: the two Tracks of the sharpest pair, the angle as `measured`
//! and `min` as `required`, both tagged `angle`, at the joint on its Layer.

use std::collections::BTreeMap;

use reda_model::geom::grown::ArcCore;
use reda_model::geom::{Millideg, Point};
use reda_model::{DrcCheck, Limit, Measurement, RuleKind, TrackGeometry, Uuid, Violation};

use super::{Board, Report};
use crate::copper::Item;

/// How far under `min` a joint may measure and still pass, in millidegrees: a 45° join
/// whose ends are rounded to whole nanometres measures a fraction of a millidegree short.
pub const TOLERANCE: f64 = 10.0;

/// A joint: a Net, a Layer and the point where segment ends meet.
type Joint = (Uuid, Uuid, Point);

pub(super) fn check(board: &Board<'_>, report: &mut Report) {
    let pcb = board.pcb;
    if report.is_off(DrcCheck::AcuteAngle) {
        return;
    }
    let Some(rule) = pcb
        .board_rule_of(RuleKind::AcuteAngle)
        .filter(|r| r.enabled)
    else {
        return;
    };
    let Some(min) = rule.values.angle_min else {
        return;
    };
    let mut joints: BTreeMap<Joint, Vec<(Uuid, [f64; 2])>> = BTreeMap::new();
    for track in pcb.tracks() {
        let Some(net) = track.net else { continue };
        for (end, direction) in leaving(&track.geometry) {
            joints
                .entry((net, track.layer, end))
                .or_default()
                .push((track.uuid, direction));
        }
    }
    for ((net, layer, at), ends) in joints {
        if ends.len() < 2 || covered(board, net, layer, at) {
            continue;
        }
        let mut sharpest: Option<(f64, Uuid, Uuid)> = None;
        for (i, a) in ends.iter().enumerate() {
            for b in &ends[i + 1..] {
                let angle = between(a.1, b.1);
                if sharpest.is_none_or(|(s, _, _)| angle < s) {
                    sharpest = Some((angle, a.0, b.0));
                }
            }
        }
        let Some((angle, a, b)) = sharpest else {
            continue;
        };
        if angle >= min.0 as f64 - TOLERANCE {
            continue;
        }
        let measured = Millideg(angle.round() as i64);
        let name = board.net_name(Some(net));
        report.add(DrcCheck::AcuteAngle, |v: Violation| {
            v.comparison(
                Measurement::Angle(measured),
                Measurement::Angle(min),
                Limit::Min,
                rule.uuid,
            )
            .located(pcb.uuid, at)
            .on_layers([layer])
            .arg("net", name.as_str())
            .arg("actual", measured.0)
            .arg("minimum", min.0)
            .objects([a.min(b), a.max(b)])
        });
    }
}

/// Whether a Pad, Free Pad or Via of `net` covers `at` on `layer`.
fn covered(board: &Board<'_>, net: Uuid, layer: Uuid, at: Point) -> bool {
    board.copper.items_at(layer, at).into_iter().any(|item| {
        matches!(
            item,
            Item::Pad { .. } | Item::FreePad { .. } | Item::Via { .. }
        ) && board.copper.net(item) == Some(net)
    })
}

/// A segment's two ends, each with the direction the segment leaves it in: towards a
/// line's other end, along an arc's tangent. A segment of no length has none.
fn leaving(geometry: &TrackGeometry) -> Vec<(Point, [f64; 2])> {
    let f = |p: Point| [p.x.0 as f64, p.y.0 as f64];
    let line = |from: Point, to: Point| {
        let (a, b) = (f(from), f(to));
        let d = [b[0] - a[0], b[1] - a[1]];
        if d == [0.0, 0.0] {
            return Vec::new();
        }
        vec![(from, d), (to, [-d[0], -d[1]])]
    };
    match *geometry {
        TrackGeometry::Line { from, to } => line(from, to),
        TrackGeometry::Arc { from, to, sweep } => {
            match ArcCore::through([from.x.0, from.y.0], [to.x.0, to.y.0], sweep) {
                Some(arc) => {
                    // Along the arc at an angle `t` about the centre, the direction of travel
                    // is (-sin t, cos t) times the sweep's sign.
                    let sign = arc.sweep.signum();
                    let tangent = |t: f64| [-t.sin() * sign, t.cos() * sign];
                    let start = tangent(arc.start);
                    let end = tangent(arc.start + arc.sweep);
                    vec![(from, start), (to, [-end[0], -end[1]])]
                }
                None => line(from, to),
            }
        }
    }
}

/// The angle, in millidegrees, at which `a` meets `b`, where `a` ends and `b` starts.
/// `None` where one has no length.
pub(crate) fn join(a: &TrackGeometry, b: &TrackGeometry) -> Option<f64> {
    let (_, arriving) = *leaving(a).get(1)?;
    let (_, on) = *leaving(b).first()?;
    Some(between(arriving, on))
}

/// The angle between two directions, in millidegrees from 0 to 180 000.
fn between(a: [f64; 2], b: [f64; 2]) -> f64 {
    let cross = a[0] * b[1] - a[1] * b[0];
    let dot = a[0] * b[0] + a[1] * b[1];
    cross.abs().atan2(dot).to_degrees() * 1000.0
}
