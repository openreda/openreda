//! Physical drilled holes, independent of the lands present on each Layer.
use crate::copper::{
    Item,
    shape::{Core, Prim, Shape},
};
use crate::placed::{self, PlacedPad};
use reda_model::geom::{CornerRect, Nm, Point};
use reda_model::{ConnectionTarget, Hole, PadKind, PcbDocument, RuleField, Uuid, ZoneConnection};

/// One drilled hole on the board.
pub(crate) struct DrillHole {
    /// The Via, or the Footprint instance then the Pad, or the Free Pad.
    pub objects: Vec<Uuid>,
    pub size: Hole,
    /// Its Net, which picks its rules.
    pub net: Option<Uuid>,
    /// A Via bore follows its drilling span. Other holes run through the board.
    via: Option<ViaBore>,
    pub item: Item,
    pub own: Option<ZoneConnection>,
    /// The copper ring around a plated hole; `None` for a bare (non-plated) hole.
    pub(crate) ring: Option<Rings>,
    pub shape: Shape,
}

#[derive(Clone, Copy)]
struct ViaBore {
    at: Point,
    first: usize,
    last: usize,
}

/// A Via follows its drilling span. Pad rings are measured in board-side order.
#[derive(Clone, Copy)]
pub(crate) enum Rings {
    Via,
    Pad { top: Nm, middle: Nm, bottom: Nm },
}

/// Every hole, Vias first, then Footprint Pads, then Free Pads, each in UUID order.
pub(crate) fn holes(pcb: &PcbDocument) -> Vec<DrillHole> {
    let mut out: Vec<DrillHole> = pcb.vias().map(|via| via_hole(pcb, via)).collect();
    for instance in pcb.footprints() {
        out.extend(footprint_holes(pcb, instance));
    }
    for pad in pcb.free_pads() {
        out.extend(free_pad_hole(pad));
    }
    out
}

/// A Via's bore.
pub(crate) fn via_hole(pcb: &PcbDocument, via: &reda_model::Via) -> DrillHole {
    let size = Hole::new(via.hole, via.hole);
    let from = pcb
        .copper_number(via.span.from)
        .expect("Via starts on copper");
    let to = pcb.copper_number(via.span.to).expect("Via ends on copper");
    DrillHole {
        objects: vec![via.uuid],
        size,
        net: via.net,
        via: Some(ViaBore {
            at: via.at,
            first: from.min(to),
            last: from.max(to),
        }),
        item: Item::Via { uuid: via.uuid },
        own: via.zone_connection,
        ring: Some(Rings::Via),
        shape: hole_shape((via.at, via.at), size),
    }
}

/// The holes of a placed Footprint's Pads, in Pad order.
pub(crate) fn footprint_holes(
    pcb: &PcbDocument,
    instance: &reda_model::FootprintInstance,
) -> Vec<DrillHole> {
    placed::placed_pads(pcb, instance)
        .iter()
        .filter_map(|pad| {
            let item = Item::Pad {
                footprint: instance.uuid,
                pad: pad.pad,
            };
            pad_hole(item, vec![instance.uuid, pad.pad], pad)
        })
        .collect()
}

/// A Free Pad's hole, `None` for a Pad without one.
pub(crate) fn free_pad_hole(pad: &reda_model::FreePad) -> Option<DrillHole> {
    pad_hole(
        Item::FreePad { uuid: pad.uuid },
        vec![pad.uuid],
        &placed::placed_free_pad(pad),
    )
}

fn pad_hole(item: Item, objects: Vec<Uuid>, pad: &PlacedPad) -> Option<DrillHole> {
    let size = pad.hole?;
    let ring = (pad.kind == PadKind::PlatedThroughHole).then(|| {
        let top = annular_ring(&pad.outline, size);
        Rings::Pad {
            top,
            middle: pad.middle.map_or(top, |(_, o)| annular_ring(&o, size)),
            bottom: pad.bottom.map_or(top, |(_, o)| annular_ring(&o, size)),
        }
    });
    Some(DrillHole {
        objects,
        size,
        net: pad.net,
        via: None,
        item,
        own: pad.zone_connection,
        ring,
        shape: hole_shape(pad.hole_ends()?, size),
    })
}

/// The narrowest copper between a Pad's hole and the edge of its copper, negative when
/// the hole reaches outside it. The copper is convex, so the narrowest point is at an end
/// of the slot's centre line.
fn annular_ring(outline: &CornerRect, hole: Hole) -> Nm {
    let (a, b) = hole.ends();
    let inside = outline.edge_distance(a).min(outline.edge_distance(b));
    Nm((inside - hole.diameter().0 as f64 / 2.0).floor() as i64)
}

/// A hole's outline: a disc, or a slot between the `ends` of its centre line.
fn hole_shape(ends: (Point, Point), size: Hole) -> Shape {
    let end = |p: Point| [p.x.0, p.y.0];
    Shape {
        prims: vec![Prim {
            core: Core::Seg(end(ends.0), end(ends.1)),
            radius: size.diameter().0 / 2,
        }],
    }
}

impl DrillHole {
    pub fn is_via(&self) -> bool {
        self.via.is_some()
    }

    /// The hole's centre: the middle of its centre line, where Rule Areas judge it.
    pub fn centre(&self) -> Point {
        match self.shape.prims.first().map(|p| &p.core) {
            Some(Core::Seg(a, b)) => Point::new(Nm((a[0] + b[0]) / 2), Nm((a[1] + b[1]) / 2)),
            _ => {
                let (lo, hi) = self.shape.bounds();
                Point::new(Nm((lo[0] + hi[0]) / 2), Nm((lo[1] + hi[1]) / 2))
            }
        }
    }

    /// The inclusive copper positions where hole spacing applies. Two Vias of one
    /// Net can meet end to end at the same centre without a spacing violation.
    pub fn spacing_span(&self, other: &Self, layer_count: usize) -> Option<(usize, usize)> {
        match (self.via, other.via) {
            (Some(a), Some(b)) => {
                let first = a.first.max(b.first);
                let last = a.last.min(b.last);
                let stacked =
                    first == last && a.at == b.at && self.net.is_some() && self.net == other.net;
                (first <= last && !stacked).then_some((first, last))
            }
            (Some(via), None) | (None, Some(via)) => Some((via.first, via.last)),
            (None, None) => Some((1, layer_count)),
        }
    }

    pub fn layers(&self, pcb: &PcbDocument) -> Vec<Uuid> {
        if let Item::Via { uuid } = self.item {
            pcb.span_layers(pcb.via(uuid).expect("Via hole").span)
        } else {
            pcb.copper_layers().map(|l| l.uuid).collect()
        }
    }

    pub fn field(&self) -> RuleField {
        if self.is_via() {
            RuleField::HoleVia
        } else {
            RuleField::HolePad
        }
    }

    pub fn connection(&self, pcb: &PcbDocument, layer: Uuid) -> crate::rules::Connection {
        let target = if self.is_via() {
            ConnectionTarget::Via
        } else {
            ConnectionTarget::ThroughHole
        };
        crate::rules::zone_connection_on(pcb, self.net, Some(layer), target, self.own.as_ref())
    }
}
