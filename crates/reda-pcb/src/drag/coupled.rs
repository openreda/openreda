//! Keep Coupled: the copper of
//! the other Net of a pair that a slid segment or a dragged Via takes with it.
//!
//! - **A segment's partner** is the unlocked straight Track of the pair's other Net on its
//!   Layer that runs coupled beside it: parallel, with an edge-to-edge gap in the pair's
//!   coupling window, along the longest stretch. Slid by the same offset, the two keep
//!   their gap, and their neighbours, keeping their lines, keep theirs.
//! - **A Via's partner** is the unlocked Via of the pair's other Net over the same Layers
//!   nearest it, no further than the two lands and the widest coupled gap apart: the other
//!   Via of the two a Layer change placed, side by side or staggered.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Track, TrackGeometry, Uuid, Via};
use rstar::AABB;

use crate::copper::{Copper, Item};
use crate::diff_pair::coupling::Windows;

/// The other Net of `net`'s pair, and the pair's coupling windows on `layer`.
fn other(pcb: &PcbDocument, net: Option<Uuid>, layer: Uuid) -> Option<(Uuid, Windows<'_>)> {
    let net = net?;
    let pair = pcb.diff_pair_of_net(net)?;
    Some((pair.other(net), Windows::new(pcb, pair, layer)))
}

fn xy(p: Point) -> (f64, f64) {
    (p.x.0 as f64, p.y.0 as f64)
}

/// The Track a slide of `track` takes with it (see the module docs); with `locked_too`,
/// the one it runs coupled with even if locked.
pub(crate) fn segment(
    pcb: &PcbDocument,
    copper: &Copper,
    track: &Track,
    locked_too: bool,
) -> Option<Uuid> {
    let TrackGeometry::Line { from, to } = track.geometry else {
        return None;
    };
    let (other, windows) = other(pcb, track.net, track.layer)?;
    let (a, b) = (xy(from), xy(to));
    let len = (b.0 - a.0).hypot(b.1 - a.1);
    if len == 0.0 {
        return None;
    }
    let d = ((b.0 - a.0) / len, (b.1 - a.1) / len);
    let reach = windows.widest().ceil() as i64 + 2 * track.width.0;
    let area = AABB::from_corners(
        [from.x.0.min(to.x.0) - reach, from.y.0.min(to.y.0) - reach],
        [from.x.0.max(to.x.0) + reach, from.y.0.max(to.y.0) + reach],
    );
    let mut best: Option<(f64, Uuid)> = None;
    for (item, _) in copper.pieces_in(track.layer, area) {
        let Item::Track { uuid } = item else {
            continue;
        };
        let Some(t) = pcb.track(uuid).filter(|t| {
            let held = t.locked || pcb.pattern_of_track(t.uuid).is_some();
            t.net == Some(other) && (locked_too || !held)
        }) else {
            continue;
        };
        let TrackGeometry::Line { from: c, to: e } = t.geometry else {
            continue;
        };
        let (c, e) = (xy(c), xy(e));
        let other_len = (e.0 - c.0).hypot(e.1 - c.1);
        if other_len == 0.0 {
            continue;
        }
        let du = ((e.0 - c.0) / other_len, (e.1 - c.1) / other_len);
        if (d.0 * du.1 - d.1 * du.0).abs() > 1e-3 {
            continue;
        }
        let along = |p: (f64, f64)| (p.0 - a.0) * d.0 + (p.1 - a.1) * d.1;
        let across = |p: (f64, f64)| ((p.0 - a.0) * -d.1 + (p.1 - a.1) * d.0).abs();
        let gap = (across(c) + across(e)) / 2.0 - (track.width.0 + t.width.0) as f64 / 2.0;
        let (s, z) = (along(c).min(along(e)), along(c).max(along(e)));
        let (s, z) = (s.max(0.0), z.min(len));
        let overlap = z - s;
        // The window where the two face each other: at the middle of what they share.
        let middle = (s + z) / 2.0;
        let (lo, hi) = windows.at(Point::new(
            Nm((a.0 + d.0 * middle).round() as i64),
            Nm((a.1 + d.1 * middle).round() as i64),
        ));
        if (lo..=hi).contains(&gap) && overlap > 0.0 && best.is_none_or(|(most, _)| overlap > most)
        {
            best = Some((overlap, uuid));
        }
    }
    best.map(|(_, uuid)| uuid)
}

/// The Via a drag of `via` takes with it (see the module docs).
pub(super) fn via(pcb: &PcbDocument, copper: &Copper, via: &Via) -> Option<Uuid> {
    let layer = via.span.from;
    let (other, windows) = other(pcb, via.net, layer)?;
    let (_, hi) = windows.at(via.at);
    let land = via.diameter_on(layer).0;
    let reach = 2 * land + hi.ceil() as i64;
    let area = AABB::from_corners(
        [via.at.x.0 - reach, via.at.y.0 - reach],
        [via.at.x.0 + reach, via.at.y.0 + reach],
    );
    let mut best: Option<(f64, Uuid)> = None;
    for (item, _) in copper.pieces_in(layer, area) {
        let Item::Via { uuid } = item else {
            continue;
        };
        let Some(v) = pcb.via(uuid) else {
            continue;
        };
        if v.net != Some(other) || v.locked || v.span != via.span {
            continue;
        }
        let apart = (xy(v.at).0 - xy(via.at).0).hypot(xy(v.at).1 - xy(via.at).1);
        let most = (land + v.diameter_on(layer).0) as f64 / 2.0 + hi;
        if apart <= most && best.is_none_or(|(near, _)| apart < near) {
            best = Some((apart, uuid));
        }
    }
    best.map(|(_, uuid)| uuid)
}
