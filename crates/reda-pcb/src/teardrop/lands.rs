//! A Track taper starts where its centreline exits the actual posed land on its Layer.
use super::{Junction, path, percent};
use crate::{Copper, Item, rules::teardrop};
use reda_model::geom::{
    Nm, Point,
    grown::{Core, Shape},
};
use reda_model::{PadKind, PadRef, PcbDocument, TeardropKind, TeardropLocation, Track};

pub(super) fn junction<'a>(
    pcb: &PcbDocument,
    copper: &Copper,
    track: &'a Track,
    at: Point,
    target: Item,
) -> Option<Junction<'a>> {
    let kind = match target {
        Item::Via { uuid } if pcb.via(uuid)?.teardrop => TeardropKind::Via,
        Item::FreePad { uuid } => {
            let p = pcb.free_pad(uuid)?;
            pad_kind(p.kind, p.teardrop)?
        }
        Item::Pad { footprint, pad } => {
            let p = pcb.footprint_pad(PadRef { footprint, pad })?;
            pad_kind(p.kind, p.teardrop)?
        }
        _ => return None,
    };
    let rule = teardrop(pcb, track.net, track.layer, kind);
    if !rule.enabled {
        return None;
    }
    let land = copper
        .item_pieces(target)
        .into_iter()
        .find(|(layer, _)| *layer == track.layer)?
        .1;
    // An Arc Track leaves along its curve: its first chord is its tangent here.
    let line = path::centreline(track, at)?;
    let end = *line.last()?;
    if land.contains(end) {
        return None;
    }
    let next = *line.iter().find(|p| **p != at)?;
    let dx = (next.x.0 - at.x.0) as f64;
    let dy = (next.y.0 - at.y.0) as f64;
    let span = dx.hypot(dy);
    let size = transverse_extent(land, at, [-dy / span, dx / span]);
    if i128::from(track.width.0) * 100 >= i128::from(size.0) * i128::from(rule.skip_ratio) {
        return None;
    }
    let (anchor, inside) = exit(land, &line);
    let requested = percent(size, rule.length, rule.max_length);
    let (mut path, path_tracks) = path::follow(
        pcb,
        copper,
        track,
        target,
        at,
        Nm(requested.0.saturating_add(inside.0)),
    );
    // The path starts on the land; an arc's first chords stay inside it. The taper starts
    // at the exit, so the corners up to there go, and a path that never leaves has none.
    let outside = path.iter().skip(1).position(|p| !land.contains(*p))? + 1;
    path.drain(1..outside);
    path[0] = anchor;
    path.dedup();
    (path.len() >= 2).then_some(Junction {
        track,
        target,
        location: TeardropLocation {
            track: track.uuid,
            target: target.object(),
            pad: if let Item::Pad { pad, .. } = target {
                Some(pad)
            } else {
                None
            },
            layer: track.layer,
            at: anchor,
        },
        rule,
        size,
        path,
        path_tracks,
    })
}

fn pad_kind(kind: PadKind, allow: bool) -> Option<TeardropKind> {
    if !allow {
        return None;
    }
    match kind {
        PadKind::Smd => Some(TeardropKind::SmdPad),
        PadKind::PlatedThroughHole => Some(TeardropKind::ThroughHolePad),
        PadKind::NonPlated => None,
    }
}

/// The projected width of a grown shape is the width of its core plus its diameter.
fn transverse_extent(shape: &Shape, at: Point, normal: [f64; 2]) -> Nm {
    let (low, high) = transverse_range(shape, at, normal);
    Nm((high - low).round() as i64)
}

/// How far a grown shape reaches on either side of the line through `at` along which
/// `normal` is zero, as the lowest and highest projections on `normal`. Coordinates
/// relative to `at` avoid subtracting large absolute projections.
pub(super) fn transverse_range(shape: &Shape, at: Point, normal: [f64; 2]) -> (f64, f64) {
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for p in &shape.prims {
        let mut add = |point: [i64; 2]| {
            let projection =
                (point[0] - at.x.0) as f64 * normal[0] + (point[1] - at.y.0) as f64 * normal[1];
            low = low.min(projection - p.radius as f64);
            high = high.max(projection + p.radius as f64);
        };
        match &p.core {
            Core::Seg(a, b) => {
                add(*a);
                add(*b);
            }
            Core::Poly(points) => points.iter().copied().for_each(add),
            Core::Arc(_) => p
                .core
                .chords(crate::zone::ARC_TOLERANCE.0 as f64)
                .into_iter()
                .for_each(add),
        }
    }
    (low, high)
}

/// Plated and SMD lands are convex. The centreline starts inside and ends outside,
/// so find the piece it leaves in (the only one for a line, a chord of an arc) and
/// bisect the transition to the nearest design nanometre. Also how far along the
/// centreline that is.
fn exit(land: &Shape, line: &[Point]) -> (Point, Nm) {
    let mut travelled = 0.;
    for w in line.windows(2) {
        let (a, b) = (w[0], w[1]);
        let span = ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64);
        if land.contains(b) {
            travelled += span;
            continue;
        }
        let mut lo = 0.;
        let mut hi = 1.;
        while (hi - lo) * span > 0.25 {
            let mid = (lo + hi) * 0.5;
            if land.contains(path::along(a, b, mid)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        return (
            path::along(a, b, lo),
            Nm((travelled + lo * span).ceil() as i64),
        );
    }
    let end = *line.last().expect("two ends");
    (end, Nm(travelled.ceil() as i64))
}
