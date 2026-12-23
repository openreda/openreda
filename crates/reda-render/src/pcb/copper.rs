//! Tracks, Pads, Vias and drilled holes.

use std::collections::HashMap;

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{LayerKind, PadKind, PcbDocument, Side, TrackGeometry, Uuid};

use super::{BoardGeometry, BoardPad, Builder, capsule};
use crate::arc;
use crate::color::BoardColor;
use crate::polygon::triangulate;
use crate::scene::{Primitive, SceneLayer};

/// The object each Track is drawn as: a Tuning Pattern's segments as the pattern, so a
/// click picks the whole pattern, never one of its segments; any other Track as itself.
pub(super) fn track_objects(pcb: &PcbDocument) -> impl Fn(Uuid) -> Uuid {
    let owner: HashMap<Uuid, Uuid> = pcb
        .tuning_patterns()
        .flat_map(|p| p.segments.iter().map(move |s| (*s, p.uuid)))
        .collect();
    move |track| owner.get(&track).copied().unwrap_or(track)
}

/// Each Track's copper.
pub(super) fn tracks(b: &mut Builder) {
    let only = b.only;
    let pcb = b.pcb;
    let object_of = track_objects(pcb);
    for track in only.tracks(pcb) {
        let first = b.scene.items.len();
        let object = object_of(track.uuid);
        match track.geometry {
            TrackGeometry::Line { from, to } => {
                b.on_layer(object, track.layer, capsule(from, to, track.width));
            }
            TrackGeometry::Arc { from, to, sweep } => {
                let points = arc::through(from, to, sweep);
                b.polyline(object, track.layer, &points, track.width, false);
            }
        }
        b.net_overlay(track.net, first);
    }
}

/// Each Pad's copper, and its mask and paste: the `openings` given, else the copper's
/// shape on its mask and paste Layers.
pub(super) fn pads(b: &mut Builder, geometry: &BoardGeometry) {
    let openings = geometry.openings.as_deref();
    for pad in &geometry.pads {
        let child = match pad.child {
            Some(crate::Child::Pad { pad, .. }) => Some(pad),
            _ => None,
        };
        let both = [Some(Side::Top), Some(Side::Bottom)];
        let (copper, mask, paste): (Vec<_>, Vec<_>, Vec<_>) = match (pad.kind, pad.side) {
            (PadKind::Smd, side) => (
                vec![b.find(LayerKind::Copper, side)],
                vec![b.find(LayerKind::SolderMask, side)],
                vec![b.find(LayerKind::Paste, side)],
            ),
            (PadKind::PlatedThroughHole, _) => (
                b.pcb.copper_layers().map(|l| Some(l.uuid)).collect(),
                both.map(|s| b.find(LayerKind::SolderMask, s)).to_vec(),
                Vec::new(),
            ),
            (PadKind::NonPlated, _) => (
                Vec::new(),
                both.map(|s| b.find(LayerKind::SolderMask, s)).to_vec(),
                Vec::new(),
            ),
        };
        let first = b.scene.items.len();
        for layer in copper.iter().copied().flatten() {
            if geometry.omitted_lands.contains(&(pad.object, child, layer)) {
                continue;
            }
            let side = b.pcb.layers().layer(layer).expect("Pad Layer").side;
            b.on_layer(
                pad.object,
                layer,
                outline_shape(pad.at, pad.rotation, pad.outline_on(side)),
            );
            if let Some(item) = b.scene.items.last_mut() {
                item.child = pad.child.clone();
            }
        }
        b.net_overlay(pad.net, first);
        if openings.is_some() {
            continue;
        }
        for layer in mask.into_iter().chain(paste).flatten() {
            let side = b.pcb.layers().layer(layer).expect("Pad Layer").side;
            b.on_layer(
                pad.object,
                layer,
                outline_shape(pad.at, pad.rotation, pad.outline_on(side)),
            );
            if let Some(item) = b.scene.items.last_mut() {
                item.child = pad.child.clone();
            }
        }
    }
    for opening in openings.unwrap_or_default() {
        let kind = match opening.paste {
            true => LayerKind::Paste,
            false => LayerKind::SolderMask,
        };
        if let Some(layer) = b.find(kind, Some(opening.side)) {
            let shape = outline_shape(opening.at, opening.rotation, &opening.outline);
            b.on_layer(opening.object, layer, shape);
        }
    }
}

/// An outline in a Pad's frame, anchored at `at` and turned by `rotation`, as one
/// primitive.
fn outline_shape(at: Point, rotation: Millideg, o: &reda_model::geom::CornerRect) -> Primitive {
    let center = (o.center + at).rotated_about(at, rotation);
    if o.is_circle() {
        return Primitive::Ring {
            center,
            outer: Nm(o.width.0 / 2),
            inner: Nm(0),
        };
    }
    match o.uniform_radius() {
        Some(corner_radius) => Primitive::Rect {
            center,
            size: (o.width, o.height),
            rotation: rotation.normalized(),
            corner_radius,
            stroke: None,
        },
        None => {
            let points: Vec<Point> = o
                .polygon(PAD_ARC_TOLERANCE)
                .into_iter()
                .map(|p| (p + at).rotated_about(at, rotation))
                .collect();
            Primitive::Triangles(triangulate(&points))
        }
    }
}

/// How far a drawn Pad's chords may stray from its rounded corners.
const PAD_ARC_TOLERANCE: Nm = Nm(1_000);

pub(super) fn vias(b: &mut Builder, geometry: &BoardGeometry) {
    let only = b.only;
    let pcb = b.pcb;
    for via in only.vias(pcb) {
        let first = b.scene.items.len();
        for layer in pcb.span_layers(via.span) {
            if geometry.omitted_lands.contains(&(via.uuid, None, layer)) {
                continue;
            }
            let disc = Primitive::Ring {
                center: via.at,
                outer: Nm(via.diameter_on(layer).0 / 2),
                inner: Nm(0),
            };
            b.on_layer(via.uuid, layer, disc);
        }
        b.net_overlay(via.net, first);
    }
}

/// Every drilled hole, over every Layer: Pads with holes, then Vias.
pub(super) fn holes(b: &mut Builder, pads: &[BoardPad]) {
    let only = b.only;
    for pad in pads {
        let Some(hole) = pad.hole else { continue };
        let primitive = if hole.width == hole.height {
            Primitive::Ring {
                center: pad.at,
                outer: Nm(hole.width.0 / 2),
                inner: Nm(0),
            }
        } else {
            Primitive::Rect {
                center: pad.at,
                size: (hole.width, hole.height),
                rotation: (pad.rotation + hole.rotation).normalized(),
                corner_radius: Nm(hole.width.0.min(hole.height.0) / 2),
                stroke: None,
            }
        };
        b.push(pad.object, SceneLayer::Drill, BoardColor::Hole, primitive);
        if let Some(item) = b.scene.items.last_mut() {
            item.child = pad.child.clone();
        }
    }
    let pcb = b.pcb;
    for via in only.vias(pcb) {
        let radius = Nm(via.hole.0 / 2);
        if !via.span.joins(pcb.stackup().through_type().span()) {
            let start = Point::new(via.at.x + radius, via.at.y);
            for (id, sweep) in [(via.span.from, 180_000), (via.span.to, -180_000)] {
                if let Some(layer) = b.layer(id) {
                    let color = BoardColor::for_layer(pcb, layer);
                    let points = arc::about(via.at, start, Millideg(sweep));
                    b.push(
                        via.uuid,
                        SceneLayer::Drill,
                        color,
                        Primitive::Triangles(triangulate(&points)),
                    );
                }
            }
            continue;
        }
        let disc = Primitive::Ring {
            center: via.at,
            outer: radius,
            inner: Nm(0),
        };
        b.push(via.uuid, SceneLayer::Drill, BoardColor::Hole, disc);
    }
}

/// Whether a `width` × `height` shape turned by `rotation` is taller than wide on the
/// board.
pub(super) fn upright(width: Nm, height: Nm, rotation: Millideg) -> bool {
    let quarter = (rotation.normalized().0 + 45_000) / 90_000 % 2 == 1;
    (height > width) != quarter
}
