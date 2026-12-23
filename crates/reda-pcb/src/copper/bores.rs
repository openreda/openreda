//! Plated bores indexed on their physical Layers, including where no land survives. Built
//! with the copper index and kept up to date with it, per Pad and Via.
use super::shape::{BoardShape as _, P, Shape};
use super::{Copper, Entry, Item, Proposal};
use crate::drill::{DrillHole, footprint_holes, free_pad_hole, holes, via_hole};
use crate::placed::{placed_free_pad, placed_pads};
use reda_model::{PcbDocument, RuleField, Uuid, geom::Point};
use rstar::{AABB, RTree};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Bore {
    pub item: Item,
    pub field: RuleField,
    pub net: Option<Uuid>,
    pub shape: Shape,
}

/// A non-plated hole, whose edge copper keeps `edge_clearance` from.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BareHole {
    /// The Footprint instance then the Pad, or the Free Pad.
    pub objects: Vec<Uuid>,
    pub shape: Shape,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Bores {
    bores: Vec<Option<Bore>>,
    /// Slots of `bores` emptied by removals, filled again first.
    free: Vec<usize>,
    /// Each plated hole's slot and the Layers it is indexed on.
    slots: BTreeMap<Item, (usize, Vec<Uuid>)>,
    layers: BTreeMap<Uuid, RTree<Entry>>,
    /// The plated holes on each Net: the Pads and Vias whose unused lands a change to the
    /// Net's copper can change, whether or not any land of theirs is left.
    by_net: BTreeMap<Uuid, BTreeSet<Item>>,
    /// The non-plated holes, by their Pad.
    bare: BTreeMap<Item, BareHole>,
}

impl Bores {
    pub fn of(pcb: &PcbDocument) -> Self {
        let mut rows = Self::default();
        for h in holes(pcb) {
            rows.add(pcb, h);
        }
        rows
    }

    /// Indexes the hole of Via `uuid` again, as it is in `pcb` (none when it is gone).
    pub fn refresh_via(&mut self, pcb: &PcbDocument, uuid: Uuid) {
        self.remove(Item::Via { uuid });
        if let Some(via) = pcb.via(uuid) {
            self.add(pcb, via_hole(pcb, via));
        }
    }

    /// Indexes the holes of Free Pad `uuid` again.
    pub fn refresh_free_pad(&mut self, pcb: &PcbDocument, uuid: Uuid) {
        self.remove(Item::FreePad { uuid });
        if let Some(h) = pcb.free_pad(uuid).and_then(free_pad_hole) {
            self.add(pcb, h);
        }
    }

    /// Indexes the holes of the Pads of Footprint instance `footprint` again.
    pub fn refresh_footprint(&mut self, pcb: &PcbDocument, footprint: Uuid) {
        let (lo, hi) = (
            Item::Pad {
                footprint,
                pad: Uuid::NIL,
            },
            Item::Pad {
                footprint,
                pad: Uuid::from_u128(u128::MAX),
            },
        );
        let old: Vec<Item> = (self.slots.range(lo..=hi).map(|(item, _)| *item))
            .chain(self.bare.range(lo..=hi).map(|(item, _)| *item))
            .collect();
        for item in old {
            self.remove(item);
        }
        if let Some(instance) = pcb.footprint(footprint) {
            for h in footprint_holes(pcb, instance) {
                self.add(pcb, h);
            }
        }
    }

    fn add(&mut self, pcb: &PcbDocument, h: DrillHole) {
        if h.ring.is_none() {
            self.bare.insert(
                h.item,
                BareHole {
                    objects: h.objects,
                    shape: h.shape,
                },
            );
            return;
        }
        let layers = h.layers(pcb);
        if let Some(net) = h.net {
            self.by_net.entry(net).or_default().insert(h.item);
        }
        let bore = Bore {
            field: h.field(),
            item: h.item,
            net: h.net,
            shape: h.shape,
        };
        let envelope = bore.shape.envelope();
        let slot = match self.free.pop() {
            Some(slot) => {
                self.bores[slot] = Some(bore);
                slot
            }
            None => {
                self.bores.push(Some(bore));
                self.bores.len() - 1
            }
        };
        for layer in &layers {
            self.layers
                .entry(*layer)
                .or_default()
                .insert(Entry { slot, envelope });
        }
        self.slots.insert(h.item, (slot, layers));
    }

    fn remove(&mut self, item: Item) {
        self.bare.remove(&item);
        let Some((slot, layers)) = self.slots.remove(&item) else {
            return;
        };
        let bore = self.bores[slot].take().expect("a bore's slot");
        if let Some(net) = bore.net
            && let Some(items) = self.by_net.get_mut(&net)
        {
            items.remove(&item);
            if items.is_empty() {
                self.by_net.remove(&net);
            }
        }
        let entry = Entry {
            slot,
            envelope: bore.shape.envelope(),
        };
        for layer in layers {
            if let Some(tree) = self.layers.get_mut(&layer) {
                tree.remove(&entry);
            }
        }
        self.free.push(slot);
    }

    /// The Pads and Vias with a plated hole on `net`.
    pub fn on_net(&self, net: Uuid) -> impl Iterator<Item = Item> + '_ {
        self.by_net.get(&net).into_iter().flatten().copied()
    }

    /// The non-plated holes, in Pad order.
    pub fn bare(&self) -> impl Iterator<Item = &BareHole> {
        self.bare.values()
    }

    pub fn near(&self, layer: Uuid, search: AABB<P>) -> impl Iterator<Item = &Bore> {
        self.layers
            .get(&layer)
            .into_iter()
            .flat_map(move |tree| tree.locate_in_envelope_intersecting(search))
            .map(|entry| self.bores[entry.slot].as_ref().expect("an indexed bore"))
    }
}

impl PartialEq for Bores {
    /// The same holes on the same Layers, however they were indexed.
    fn eq(&self, other: &Bores) -> bool {
        let holes = |b: &Bores| -> BTreeMap<Item, (Bore, Vec<Uuid>)> {
            (b.slots.iter())
                .map(|(item, (slot, layers))| {
                    let bore = b.bores[*slot].clone().expect("an indexed bore");
                    (*item, (bore, layers.clone()))
                })
                .collect()
        };
        let indexed = |b: &Bores| -> usize { b.layers.values().map(|t| t.size()).sum() };
        self.bare == other.bare && holes(self) == holes(other) && indexed(self) == indexed(other)
    }
}

impl Copper {
    /// A Track endpoint inside the design land restores it when the edit commits.
    pub(super) fn joins_bore(
        &self,
        pcb: &PcbDocument,
        layer: Uuid,
        bore: &Bore,
        proposal: &Proposal,
    ) -> bool {
        if !self.unused.contains(bore.item, layer) {
            return true;
        }
        let Proposal::Track { geometry, .. } = proposal else {
            return false;
        };
        let land = design_land(pcb, bore.item, layer);
        let (start, end) = geometry.ends();
        land.is_some_and(|shape| shape.contains(start) || shape.contains(end))
    }

    /// The Pads and Vias whose land on `layer` was removed as unused although its design
    /// land holds `point`, sorted. A Track ending there brings the land back, so a route
    /// may start from one and take its Net.
    pub fn removed_lands_at(&self, pcb: &PcbDocument, layer: Uuid, point: Point) -> Vec<Item> {
        self.unused
            .iter()
            .filter(|&(item, l)| {
                l == layer && design_land(pcb, item, layer).is_some_and(|s| s.contains(point))
            })
            .map(|(item, _)| item)
            .collect()
    }
}

/// The land `item` has on `layer` by design, whether or not it is omitted there.
fn design_land(pcb: &PcbDocument, item: Item, layer: Uuid) -> Option<Shape> {
    let side = pcb.layers().layer(layer).and_then(|l| l.side);
    match item {
        Item::Via { uuid } => pcb
            .via(uuid)
            .map(|v| Shape::disc(v.at, v.diameter_on(layer))),
        Item::FreePad { uuid } => pcb
            .free_pad(uuid)
            .map(|p| super::lands::pad_shape(&placed_free_pad(p), side)),
        Item::Pad { footprint, pad } => pcb
            .footprint(footprint)
            .and_then(|f| placed_pads(pcb, f).into_iter().find(|p| p.pad == pad))
            .map(|p| super::lands::pad_shape(&p, side)),
        _ => None,
    }
}
