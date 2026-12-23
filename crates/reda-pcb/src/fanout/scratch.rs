//! The scratch board a run is placed and checked on: a copy of the Project whose board
//! holds only the copper and Footprints round the planned fanouts, so the Track Tool's
//! checks and DRC cost what the fanouts touch, not the whole board.
//!
//! Every check that can name a fanout sees on the scratch board all it would see on the
//! whole board:
//!
//! - **What a check measures between two objects** spans at most the largest distance a
//!   design rule sets (clearances, hole spacing, edge and silkscreen spacing, mask
//!   expansion, the return path's reach, the dangling tolerance), plus a millimetre for
//!   strokes and pens. Every Track, Via, Pad, Free Pad, hole, Zone and Footprint (its
//!   drawing and its text) within that [reach](reach) of a planned fanout stays.
//! - **What a check counts over a whole Net:** `via_count` counts a Net's Vias (and a
//!   Signal Path's), and `diff_pair_uncoupled` measures a pair's two Nets together. So the
//!   Nets of the fanouts, with the Signal Paths and pairs they belong to, keep all their
//!   copper and Footprints when such a check applies.
//! - **Everything else stays whole:** the outline, cutouts, Keepouts, Rule Areas, rules,
//!   Nets, board text and graphics.
//!
//! The other checks name no fanout (the `length` family names Nets, paths and groups), so
//! what they find on the scratch board is never counted against one.

use std::collections::BTreeSet;

use reda_command::Fonts;
use reda_model::geom::{Bounds, Nm, Point};
use reda_model::{PcbDocument, Project, RuleKind, Uuid};
use rstar::AABB;

use crate::copper::Copper;
use crate::placed::footprint_bounds;

/// What a run is placed and checked against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extent {
    /// The copper round the fanouts: what `pcb.fanout.add` and `.preview` use.
    Neighbourhood,
    /// The whole board: the slow reference a test holds the neighbourhood to.
    WholeBoard,
}

/// Room for what a rule's distance leaves out: stroke and pen widths, a land's grown edge.
const SLACK: Nm = Nm(1_000_000);

/// The scratch Project for fanouts within `around` (the box round every planned Track and
/// Via) whose Nets are `nets`.
pub(super) fn scratch(
    project: &Project,
    copper: &Copper,
    fonts: &Fonts,
    around: Option<Bounds>,
    nets: &BTreeSet<Uuid>,
    extent: Extent,
) -> Project {
    let Some(pcb) = project.pcb() else {
        return project.clone();
    };
    if extent == Extent::WholeBoard {
        return project.clone();
    }
    let mut keep = BTreeSet::new();
    if let Some(around) = around {
        near(pcb, copper, fonts, grown(around, reach(pcb)), &mut keep);
    }
    whole_nets(pcb, &counted_nets(pcb, nets), &mut keep);
    project.with_pcb_subset(pcb.uuid, |uuid| keep.contains(&uuid))
}

/// How far apart two objects can be and still meet in a check: the largest distance any
/// rule record sets, plus [`SLACK`]. Sizes of single objects (widths, holes, rings), counts,
/// lengths, angles and areas are left out.
pub(super) fn reach(pcb: &PcbDocument) -> Nm {
    let mut most = 0;
    for rule in pcb.rules() {
        use RuleKind::*;
        if matches!(
            rule.kind,
            Length
                | ViaCount
                | DeadCopper
                | ComponentHeight
                | AcuteAngle
                | TrackWidth
                | ViaSize
                | HoleSize
                | AnnularRing
                | MicroviaSize
                | ViaSpan
                | SilkWidth
                | SilkTextHeight
                | MicroSegment
                | PasteExpansion
        ) {
            continue;
        }
        if let Ok(values) = serde_json::to_value(&rule.values) {
            largest(&values, &mut most);
        }
    }
    Nm(most) + SLACK
}

/// The largest whole number in `value`, a pair's skew and uncoupled length left out.
fn largest(value: &serde_json::Value, most: &mut i64) {
    match value {
        serde_json::Value::Number(n) => {
            if let Some(n) = n.as_i64() {
                *most = (*most).max(n);
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|v| largest(v, most)),
        serde_json::Value::Object(fields) => {
            for (key, v) in fields {
                if key != "skew" && key != "uncoupled_length" {
                    largest(v, most);
                }
            }
        }
        _ => {}
    }
}

fn grown(b: Bounds, by: Nm) -> Bounds {
    Bounds {
        min: Point::new(b.min.x - by, b.min.y - by),
        max: Point::new(b.max.x + by, b.max.y + by),
    }
}

fn meets(a: Bounds, b: Bounds) -> bool {
    a.min.x <= b.max.x && b.min.x <= a.max.x && a.min.y <= b.max.y && b.min.y <= a.max.y
}

/// Adds every board object with copper, a hole, drawing or text inside `area`.
fn near(
    pcb: &PcbDocument,
    copper: &Copper,
    fonts: &Fonts,
    area: Bounds,
    keep: &mut BTreeSet<Uuid>,
) {
    let envelope = AABB::from_corners([area.min.x.0, area.min.y.0], [area.max.x.0, area.max.y.0]);
    for layer in pcb.copper_layers() {
        keep.extend(
            copper
                .pieces_in(layer.uuid, envelope)
                .map(|(i, _)| i.object()),
        );
        keep.extend((copper.bores_in(layer.uuid, envelope).into_iter()).map(|b| b.0.object()));
    }
    for hole in copper.bare_holes() {
        let (lo, hi) = hole.shape.bounds();
        let bounds = Bounds {
            min: Point::new(Nm(lo[0]), Nm(lo[1])),
            max: Point::new(Nm(hi[0]), Nm(hi[1])),
        };
        if meets(bounds, area) {
            keep.extend(hole.objects.first().copied());
        }
    }
    for instance in pcb.footprints() {
        if keep.contains(&instance.uuid) {
            continue;
        }
        let drawn = meets(footprint_bounds(pcb, instance), area)
            || crate::text::footprint_texts(pcb, instance, fonts)
                .iter()
                .any(|t| meets(text_bounds(t), area));
        if drawn {
            keep.insert(instance.uuid);
        }
    }
    for zone in pcb.zones() {
        let outline = Bounds::of_points(pcb.zone_vertices(zone).iter().map(|v| v.point()));
        if outline.is_some_and(|b| meets(b, area)) {
            keep.insert(zone.uuid);
        }
    }
}

/// A box no glyph of `text` leaves: each line at most two heights a character.
fn text_bounds(text: &reda_model::PcbText) -> Bounds {
    let chars = text
        .text
        .lines()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(0) as i64;
    let lines = text.text.lines().count().max(1) as i64;
    let height = text.style.height.0;
    let reach = height * 2 * (chars.max(lines) + 1) + text.style.thickness.0;
    Bounds::around(text.position, Nm(reach))
}

/// The Nets whose every Via or Track a check counts together with `nets`: `nets` and
/// the Nets of their Signal Paths when a `via_count` record is on, and the other Net of
/// each pair one of them is in.
fn counted_nets(pcb: &PcbDocument, nets: &BTreeSet<Uuid>) -> BTreeSet<Uuid> {
    let mut out = BTreeSet::new();
    if pcb
        .rules()
        .any(|r| r.kind == RuleKind::ViaCount && r.enabled)
    {
        out.extend(nets.iter().copied());
        for path in pcb.signal_paths() {
            let path_nets: Vec<Uuid> = crate::signal_path::nets(pcb, path)
                .into_iter()
                .flatten()
                .collect();
            if path_nets.iter().any(|n| nets.contains(n)) {
                out.extend(path_nets);
            }
        }
    }
    for pair in pcb.diff_pairs() {
        if nets.contains(&pair.positive) || nets.contains(&pair.negative) {
            out.extend([pair.positive, pair.negative]);
        }
    }
    out
}

/// Adds all the copper of `nets`, and every Footprint with a Pad on one of them.
fn whole_nets(pcb: &PcbDocument, nets: &BTreeSet<Uuid>, keep: &mut BTreeSet<Uuid>) {
    if nets.is_empty() {
        return;
    }
    let on = |net: Option<Uuid>| net.is_some_and(|n| nets.contains(&n));
    keep.extend(pcb.tracks().filter(|t| on(t.net)).map(|t| t.uuid));
    keep.extend(pcb.vias().filter(|v| on(v.net)).map(|v| v.uuid));
    keep.extend(pcb.free_pads().filter(|p| on(p.net)).map(|p| p.uuid));
    keep.extend(pcb.zones().filter(|z| on(z.net)).map(|z| z.uuid));
    keep.extend(
        pcb.footprints()
            .filter(|f| f.pads.iter().any(|p| on(p.net)))
            .map(|f| f.uuid),
    );
}
