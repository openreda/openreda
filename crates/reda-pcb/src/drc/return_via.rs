//! `return_via`: where the
//! `return_path` record covering a Net sets `max_stitch_distance`, each of the Net's
//! Vias that changes Reference Layer must have a Return Via nearby.
//!
//! - **Which Vias:** a Via whose Tracks of its own Net on its sides have different
//!   Reference Layers. A side is a copper Layer where a Track of the Net touches the
//!   Via; a Via with such Tracks on one Layer only is not tested, nor is a through-hole
//!   Pad.
//! - **Each side's Reference Layer** is the nearer of the Track Layer's two
//!   ([`references`]): measured between copper middles through the Stackup. On a tie it
//!   is the one facing the Via's other sides.
//! - **The record** is judged at the Via's centre, inside the Rule Areas there, for each
//!   side's Layer; the smallest `max_stitch_distance` among them applies.
//! - **The reference copper's Net** on each Reference Layer is the Net of the nearest
//!   copper there that is not on the Via's own Net, within `max_stitch_distance` of its
//!   centre. Where the Reference Layers carry different Nets, or one has no such copper or
//!   only copper on no Net, the Via is skipped.
//! - **A Return Via** is a Via or plated through-hole Pad on that Net whose bore reaches
//!   every Reference Layer, with its centre within `max_stitch_distance` of the signal
//!   Via's. One may serve several signal Vias.
//! - **One Violation per signal Via,** with the distance to the nearest Via or Pad that
//!   would qualify but for its distance as `measured` when there is one.

use reda_model::geom::{Nm, Point};
use reda_model::{DrcCheck, Limit, PcbDocument, RuleKind, Uuid, Via};
use rstar::AABB;

use super::{Board, Report};
use crate::copper::Item;
use crate::copper::shape::{Core, Shape};
use crate::impedance::rules::references;
use crate::length::stack::Heights;
use crate::rules::place::Areas;
use crate::rules::return_path::{ReturnPath, return_path_in};

/// Two Reference Layers closer than this to a Track's Layer, in nm, are equally near.
const TIE: f64 = 1.0;

pub(super) fn check(board: &Board<'_>, report: &mut Report) {
    if report.is_off(DrcCheck::ReturnVia) {
        return;
    }
    let pcb = board.pcb;
    if !pcb.rules().any(|r| {
        r.kind == RuleKind::ReturnPath && r.enabled && r.values.max_stitch_distance.is_some()
    }) {
        return;
    }
    let areas = Areas::named_by(
        pcb,
        &[
            RuleKind::ReturnPath,
            RuleKind::TrackWidth,
            RuleKind::DiffPair,
        ],
    );
    let heights = Heights::of(pcb);
    for via in pcb.vias() {
        let Some(tested) = tested(board, &heights, &areas, via) else {
            continue;
        };
        let reach = tested
            .rule
            .max_stitch_distance
            .expect("a tested Via has a distance");
        let nearest = nearest_return(board, &tested.references, tested.ground, via.at);
        if nearest.is_some_and(|d| d <= reach.0 as f64) {
            continue;
        }
        let net = pcb.net(tested.net).map_or("", |n| n.name.as_str());
        let name = |layer: Uuid| layer_name(pcb, layer);
        let from = name(tested.references[0]);
        let to = name(*tested.references.last().expect("two references"));
        let rule = tested.rule.rule;
        let measured = nearest.map(|d| Nm(d.round() as i64));
        let layers: Vec<Uuid> = tested
            .sides
            .iter()
            .chain(&tested.references)
            .copied()
            .collect();
        report.add(DrcCheck::ReturnVia, |v| {
            let mut v = v
                .arg("net", net)
                .arg("from", from.as_str())
                .arg("to", to.as_str())
                .arg("maximum", reach)
                .arg("found", if measured.is_some() { "yes" } else { "no" })
                .object(via.uuid)
                .located(pcb.uuid, via.at)
                .on_layers(layers);
            match measured {
                Some(d) => v = v.length(d, reach, Limit::Max, rule).arg("actual", d),
                None => {
                    v.required = Some(reda_model::Measurement::Length(reach));
                    v.limit = Some(Limit::Max);
                    v = v.with_rule(rule);
                }
            }
            v
        });
    }
}

/// A signal Via the check tests.
struct Tested {
    net: Uuid,
    /// The copper Layers its Net's Tracks meet it on, top first.
    sides: Vec<Uuid>,
    /// The sides' Reference Layers, top first, each once: at least two.
    references: Vec<Uuid>,
    /// The Net of the reference copper on every one of them.
    ground: Uuid,
    rule: ReturnPath,
}

/// Whether `via` is tested, and against what: `None` for a Via the check skips.
fn tested(board: &Board<'_>, heights: &Heights, areas: &Areas, via: &Via) -> Option<Tested> {
    let pcb = board.pcb;
    let net = via.net?;
    let mut sides: Vec<Uuid> = board
        .copper
        .contacts(Item::Via { uuid: via.uuid })
        .filter_map(|item| match item {
            Item::Track { uuid } => pcb.track(uuid).filter(|t| t.net == Some(net)),
            _ => None,
        })
        .map(|t| t.layer)
        .collect();
    let height = |l: &Uuid| heights.height(*l).unwrap_or(f64::MAX);
    sides.sort_by(|a, b| height(a).total_cmp(&height(b)));
    sides.dedup();
    if sides.len() < 2 {
        return None;
    }
    let inside = areas.at(via.at);
    let rule = sides
        .iter()
        .filter_map(|l| return_path_in(pcb, Some(net), Some(*l), &inside))
        .filter(|r| r.max_stitch_distance.is_some())
        .min_by_key(|r| r.max_stitch_distance)?;
    let reach = rule.max_stitch_distance?;
    let mut refs = Vec::new();
    for side in &sides {
        refs.push(nearest_reference(
            pcb, heights, net, *side, &sides, &inside,
        )?);
    }
    refs.sort_by(|a, b| height(a).total_cmp(&height(b)));
    refs.dedup();
    if refs.len() < 2 {
        return None;
    }
    let ground = reference_net(board, refs[0], via.at, net, reach)?;
    for r in &refs[1..] {
        if reference_net(board, *r, via.at, net, reach)? != ground {
            return None;
        }
    }
    Some(Tested {
        net,
        sides,
        references: refs,
        ground,
        rule,
    })
}

/// The Reference Layer nearer to `layer` of the two a Track of `net` there has; on a tie,
/// the one facing the Via's other `sides` (the upper one when they lie evenly both
/// ways). `None` where it has none.
fn nearest_reference(
    pcb: &PcbDocument,
    heights: &Heights,
    net: Uuid,
    layer: Uuid,
    sides: &[Uuid],
    inside: &[Uuid],
) -> Option<Uuid> {
    let (top, bottom) = references(pcb, Some(net), layer, inside);
    let (top, bottom) = (top.filter(|r| *r != layer), bottom.filter(|r| *r != layer));
    let (top, bottom) = match (top, bottom) {
        (Some(t), Some(b)) => (t, b),
        (one, other) => return one.or(other),
    };
    let z = heights.height(layer)?;
    let gap = |r: Uuid| heights.height(r).map_or(f64::MAX, |h| (h - z).abs());
    let (up, down) = (gap(top), gap(bottom));
    if (up - down).abs() >= TIE {
        return Some(if up < down { top } else { bottom });
    }
    let (above, below) = sides
        .iter()
        .filter(|s| **s != layer)
        .filter_map(|s| heights.height(*s))
        .fold(
            (0, 0),
            |(a, b), h| if h < z { (a + 1, b) } else { (a, b + 1) },
        );
    Some(if below > above { bottom } else { top })
}

/// The Net of the copper on `layer` nearest `at` that is not on `own`, within `reach`:
/// what a Return Via there must join. `None` where there is no such copper, or the
/// nearest is on no Net.
fn reference_net(board: &Board<'_>, layer: Uuid, at: Point, own: Uuid, reach: Nm) -> Option<Uuid> {
    let pcb = board.pcb;
    let probe = Shape::disc(at, Nm::ZERO);
    let (x, y, r) = (at.x.0, at.y.0, reach.0);
    let envelope = AABB::from_corners([x - r, y - r], [x + r, y + r]);
    board
        .copper
        .pieces_in(layer, envelope)
        .filter(|(item, _)| match item {
            Item::Zone { zone, .. } => pcb.zone(*zone).is_some_and(|z| !z.shelved),
            _ => true,
        })
        .filter_map(|(item, shape)| {
            let net = board.copper.net(item);
            (net != Some(own)).then(|| (shape.distance(&probe).max(0.0), item, net))
        })
        .filter(|(d, _, _)| *d <= r as f64)
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        .and_then(|(_, _, net)| net)
}

/// How far from `at` the nearest Via or plated through-hole Pad on `net` lies whose bore
/// reaches every one of `layers`, centre to centre; `None` where there is none.
fn nearest_return(board: &Board<'_>, layers: &[Uuid], net: Uuid, at: Point) -> Option<f64> {
    let everywhere = AABB::from_corners([i64::MIN / 4; 2], [i64::MAX / 4; 2]);
    let on = |layer: Uuid| -> Vec<(Item, [f64; 2])> {
        board
            .copper
            .bores_in(layer, everywhere)
            .into_iter()
            .filter(|(item, n, _, _)| {
                *n == Some(net)
                    && matches!(
                        item,
                        Item::Via { .. } | Item::Pad { .. } | Item::FreePad { .. }
                    )
            })
            .map(|(item, _, _, shape)| (item, centre(shape)))
            .collect()
    };
    let (first, rest) = layers.split_first()?;
    let others: Vec<Vec<(Item, [f64; 2])>> = rest.iter().map(|l| on(*l)).collect();
    on(*first)
        .into_iter()
        .filter(|(item, _)| others.iter().all(|o| o.iter().any(|(i, _)| i == item)))
        .map(|(_, c)| (c[0] - at.x.0 as f64).hypot(c[1] - at.y.0 as f64))
        .min_by(f64::total_cmp)
}

/// The middle of a bore's centre line.
fn centre(shape: &Shape) -> [f64; 2] {
    match shape.prims.first().map(|p| &p.core) {
        Some(Core::Seg(a, b)) => [
            (a[0] as f64 + b[0] as f64) / 2.0,
            (a[1] as f64 + b[1] as f64) / 2.0,
        ],
        _ => {
            let (lo, hi) = shape.bounds();
            [
                (lo[0] as f64 + hi[0] as f64) / 2.0,
                (lo[1] as f64 + hi[1] as f64) / 2.0,
            ]
        }
    }
}

/// A Layer's own name, else its copper number, such as `L2`.
fn layer_name(pcb: &PcbDocument, layer: Uuid) -> String {
    pcb.layers()
        .layer(layer)
        .and_then(|l| l.name.clone())
        .or_else(|| pcb.copper_number(layer).map(|n| format!("L{n}")))
        .unwrap_or_default()
}
