//! The copper checks: clearance, short circuits, Track width and Keepouts.

use reda_model::{ComponentType, DrcCheck, Limit, RuleField, RuleKind, footprint_copper};

use super::{Board, Report, item_objects};
use crate::copper::Item;
use crate::copper::shape::Shape;
use crate::keepout;
use crate::rules::net_rules_in;
use crate::rules::place::Areas;

pub(super) fn check(board: &Board<'_>, report: &mut Report) {
    clearance(board, report);
    short_circuit(board, report);
    footprint_copper(board, report);
    track_width(board, report);
    keepout(board, report);
}

/// Copper of different Nets closer than the larger of their Net Classes' clearances. One
/// Violation per pair, objects the lesser item's then the other's.
fn clearance(board: &Board<'_>, report: &mut Report) {
    if report.is_off(DrcCheck::Clearance) {
        return;
    }
    for gap in board.copper.gaps(board.pcb) {
        if let Some([a, b]) = gap.points {
            report.add(DrcCheck::Clearance, |v| {
                v.length(gap.actual, gap.required, Limit::Min, gap.rule)
                    .distance_points(a, b)
                    .on_layers(gap.layers.iter().copied())
                    .arg("required", gap.required)
                    .arg("actual", gap.actual)
                    .objects(item_objects(gap.a))
                    .objects(item_objects(gap.b))
            });
            continue;
        }
        let pieces: Vec<_> = board
            .copper
            .item_pieces(gap.a)
            .into_iter()
            .filter(|(layer, _)| gap.layers.contains(layer))
            .collect();
        let found = closest_gap(
            &pieces,
            &board.copper.item_pieces(gap.b),
            gap.required,
            gap.a.is_artwork() || gap.b.is_artwork(),
        )
        .expect("gap shares a Layer");
        report.add(DrcCheck::Clearance, |v| {
            v.length(gap.actual, gap.required, Limit::Min, gap.rule)
                .distance_points(found.points[0], found.points[1])
                .on_layers(found.layers)
                .arg("required", gap.required)
                .arg("actual", gap.actual)
                .objects(item_objects(gap.a))
                .objects(item_objects(gap.b))
        });
    }
}

/// Where two items' copper breaks a clearance: the closest points of the nearest pieces
/// and every shared Layer where they come closer than required.
#[derive(Debug, PartialEq)]
struct GapAt {
    points: [reda_model::geom::Point; 2],
    layers: Vec<reda_model::Uuid>,
}

/// The [`GapAt`] of two items' pieces that breach clearance on a shared Layer.
fn closest_gap(
    a: &[(reda_model::Uuid, &Shape)],
    b: &[(reda_model::Uuid, &Shape)],
    required: reda_model::geom::Nm,
    artwork: bool,
) -> Option<GapAt> {
    let pairs: Vec<_> = (a.iter())
        .flat_map(|&(layer, a)| {
            (b.iter())
                .filter(move |(l, _)| *l == layer)
                .map(move |&(_, b)| (layer, a, b))
        })
        .filter(|(_, a, b)| crate::copper::breaches_clearance(a.distance(b), required, artwork))
        .collect();
    let (_, a, b) = pairs
        .iter()
        .min_by(|(_, a, b), (_, c, d)| a.distance(b).total_cmp(&c.distance(d)))?;
    Some(GapAt {
        points: a.closest_points(b),
        layers: pairs.iter().map(|(layer, _, _)| *layer).collect(),
    })
}

/// Copper of two different Nets touching, Zone fills included. Copper on no Net touching a
/// Net is unassigned copper, not a short. One Violation per Net pair and Layer, at the first
/// contact, listing every object of the pair touching on that Layer (several islands of one
/// Zone count once).
fn short_circuit(board: &Board<'_>, report: &mut Report) {
    if report.is_off(DrcCheck::ShortCircuit) {
        return;
    }
    let copper = board.copper;
    let ties = crate::copper::ties::Ties::of(board.pcb);
    let mut shorts: Vec<Short> = Vec::new();
    for (a, b) in copper.touching_pairs() {
        let (na, nb) = (copper.net(a), copper.net(b));
        let (Some(na), Some(nb)) = (na, nb) else {
            continue;
        };
        // Plated Edges meeting with different Nets have a check of their own.
        if na == nb || ties.same_tie(a, b) || (a.is_plated_edge() && b.is_plated_edge()) {
            continue;
        }
        for (layer, pa, pb) in touching_pieces(copper, a, b) {
            let key = (na.min(nb), na.max(nb), layer);
            let short = match shorts.iter_mut().position(|s| s.key() == key) {
                Some(i) => &mut shorts[i],
                None => {
                    shorts.push(Short {
                        nets: (na, nb),
                        layer,
                        at: pa.closest_points(pb)[0],
                        items: Vec::new(),
                    });
                    shorts.last_mut().expect("just pushed")
                }
            };
            for item in [a, b] {
                if !short.items.contains(&item) {
                    short.items.push(item);
                }
            }
        }
    }
    for short in shorts {
        report.add(DrcCheck::ShortCircuit, |v| {
            v.located(board.pcb.uuid, short.at)
                .on_layers([short.layer])
                .arg("net_a", board.net_name(Some(short.nets.0)))
                .arg("net_b", board.net_name(Some(short.nets.1)))
                .objects(short.items.into_iter().flat_map(item_objects))
        });
    }
}

/// Both items' indexed copper on each physical Layer where it actually touches.
fn touching_pieces(
    copper: &crate::Copper,
    a: Item,
    b: Item,
) -> impl Iterator<Item = (reda_model::Uuid, &Shape, &Shape)> {
    let other = copper.item_pieces(b);
    copper
        .item_pieces(a)
        .into_iter()
        .filter_map(move |(layer, first)| {
            let (_, second) = other
                .iter()
                .find(|(l, shape)| *l == layer && first.touches(shape))?;
            Some((layer, first, *second))
        })
}

/// The copper of one Net pair touching on one Layer.
struct Short {
    /// The Nets as the first contact found them.
    nets: (reda_model::Uuid, reda_model::Uuid),
    layer: reda_model::Uuid,
    at: reda_model::geom::Point,
    items: Vec<crate::copper::Item>,
}

impl Short {
    fn key(&self) -> (reda_model::Uuid, reda_model::Uuid, reda_model::Uuid) {
        let (a, b) = self.nets;
        (a.min(b), a.max(b), self.layer)
    }
}

/// `shorted_copper` and `net_tie_not_joined` on each placed Footprint, read from its copy
/// and its indexed copper. Each touching pair of differently numbered Pads produces
/// one `shorted_copper` on the Layers where the two lands meet.
fn footprint_copper(board: &Board<'_>, report: &mut Report) {
    let pcb = board.pcb;
    for instance in pcb.footprints() {
        let Some(copy) = pcb.footprint_copy(instance.footprint) else {
            continue;
        };
        let footprint = &copy.footprint;
        if instance.component_type == ComponentType::NetTie {
            if let Some(problem) = footprint_copper::tie_problem(footprint) {
                report.add(DrcCheck::NetTieNotJoined, |v| {
                    v.arg("footprint", footprint.name.as_str())
                        .arg("reason", problem.id())
                        .object(instance.uuid)
                });
            }
            continue;
        }
        if report.is_off(DrcCheck::ShortedCopper) {
            continue;
        }
        for a in &footprint.pads {
            let item = Item::Pad {
                footprint: instance.uuid,
                pad: a.uuid,
            };
            for other in board.copper.contacts(item) {
                let Item::Pad {
                    footprint: owner,
                    pad,
                } = other
                else {
                    continue;
                };
                if owner != instance.uuid || pad <= a.uuid {
                    continue;
                }
                let Some(b) = footprint
                    .pads
                    .iter()
                    .find(|p| p.uuid == pad && p.number != a.number)
                else {
                    continue;
                };
                let mut hits = touching_pieces(board.copper, item, other);
                let Some((layer, pa, pb)) = hits.next() else {
                    continue;
                };
                report.add(DrcCheck::ShortedCopper, |v| {
                    v.located(pcb.uuid, pa.closest_points(pb)[0])
                        .on_layers(std::iter::once(layer).chain(hits.map(|(l, _, _)| l)))
                        .arg("pad_a", a.number.as_str())
                        .arg("pad_b", b.number.as_str())
                        .arg("footprint", footprint.name.as_str())
                        .objects([instance.uuid, a.uuid, instance.uuid, b.uuid])
                });
            }
        }
    }
}

/// Tracks narrower than the `track_width` minimum or wider than the maximum that applies
/// to their Net: a pair's `diff_pair` `width` where a record sets it. Each part of a Track
/// is measured against the limits where it is: a Track that crosses a Rule Area's edge
/// meets both sides' limits, and a breach is drawn at the middle of the part at fault.
fn track_width(board: &Board<'_>, report: &mut Report) {
    let areas = Areas::named_by(board.pcb, &[RuleKind::TrackWidth, RuleKind::DiffPair]);
    for track in board.pcb.tracks() {
        let parts = if areas.is_empty() {
            Vec::new()
        } else {
            areas.split_path(&track_points(&track.geometry))
        };
        let crosses = parts.len() > 1;
        let places: Vec<(&[reda_model::Uuid], Option<_>)> = if parts.is_empty() {
            vec![(&[], None)]
        } else {
            parts
                .iter()
                .map(|p| (p.areas.as_slice(), crosses.then(|| p.middle())))
                .collect()
        };
        let mut seen = Vec::new();
        for (place, at) in places {
            let range = net_rules_in(board.pcb, track.net, Some(track.layer), place).track_width;
            let Some(found) = range.breach(track.width) else {
                continue;
            };
            let field = match found.0 {
                Limit::Min => RuleField::Min,
                Limit::Max => RuleField::Max,
            };
            let source = crate::rules::pair::track_width_in(
                board.pcb,
                track.net,
                Some(track.layer),
                place,
                field,
            )
            .expect("a breached limit applies");
            // One Violation per record and limit, at the first part that breaks it.
            if seen.contains(&(source.rule, found)) {
                continue;
            }
            seen.push((source.rule, found));
            report.add(DrcCheck::TrackWidth, |v| {
                let v = breach(v, track.width, found, source.rule).object(track.uuid);
                match at {
                    Some(at) => v.located(board.pcb.uuid, at).on_layers([track.layer]),
                    None => v,
                }
            });
        }
    }
}

/// A Track's centre line: its two ends, or an arc's chords.
pub(crate) fn track_points(geometry: &reda_model::TrackGeometry) -> Vec<reda_model::geom::Point> {
    match *geometry {
        reda_model::TrackGeometry::Line { from, to } => vec![from, to],
        reda_model::TrackGeometry::Arc { from, to, sweep } => {
            crate::copper::shape::arc_points(from, to, sweep)
        }
    }
}

/// A Violation of a size `actual` beyond a `(limit, bound)`: its measurement and the
/// `actual`, `limit` and `minimum` or `maximum` arguments.
pub(super) fn breach(
    v: reda_model::Violation,
    actual: reda_model::geom::Nm,
    (limit, bound): (Limit, reda_model::geom::Nm),
    rule: reda_model::Uuid,
) -> reda_model::Violation {
    let (name, word) = match limit {
        Limit::Min => ("minimum", "min"),
        Limit::Max => ("maximum", "max"),
    };
    v.length(actual, bound, limit, rule)
        .arg(name, bound)
        .arg("actual", actual)
        .arg("limit", word)
}

/// Objects of a kind a Keepout restricts, on one of its Layers, inside it or closer than
/// the clearance (none under `zero_keepout_clearance`). Tracks, Vias, Pads and Free Pads
/// are checked by their copper; a Footprint by its Courtyard, or fallback box, on the
/// Keepout's side, with no clearance. One Violation per object and Keepout. Zone fills
/// leave Keepouts out when they are made.
fn keepout(board: &Board<'_>, report: &mut Report) {
    if report.is_off(DrcCheck::Keepout) || board.pcb.keepouts().next().is_none() {
        return;
    }
    let pcb = board.pcb;
    let copper = board.copper;
    for item in copper.items() {
        let Some(kind) = keepout::restriction(pcb, item) else {
            continue;
        };
        let pieces = copper.item_pieces(item);
        for hit in keepout::entered(pcb, &pieces, kind, copper.net(item)) {
            report.add(DrcCheck::Keepout, |v| {
                v.length(hit.actual, hit.required, Limit::Min, hit.rule)
                    .distance_points(hit.points[0], hit.points[1])
                    .arg("required", hit.required)
                    .arg("actual", hit.actual)
                    .objects(item_objects(item))
                    .object(hit.keepout)
                    .on_layers(hit.layers.iter().copied())
            });
        }
    }
    super::placement::footprints_in_keepouts(board, report);
}
