//! Copper connectivity: which pieces of copper on the board touch, kept in an `rstar`
//! index per copper Layer and updated from each transaction's change set.
//!
//! The copper is every Pad of every placed Footprint and every Free Pad (non-plated Pads
//! have none), every Track, every Via, free text and graphics on copper Layers, and,
//! once handed over with [`Copper::set_zone_fills`], every island of the Zone fills.
//! Copper on one Layer
//! connects where it touches or overlaps, except free text and graphics, which cannot
//! form connections. A Via and a plated through-hole Pad connect their copper on every
//! Layer they reach.
//!
//! [`Copper`] answers:
//! - what copper touches what ([`Copper::contacts`]) and which copper is physically
//!   connected to an object ([`Copper::connected`], "select connected"),
//! - the copper and Net under a point ([`Copper::items_at`], [`Copper::net_at`]),
//! - the islands each Net's copper forms and the Ratsnest that joins them
//!   ([`Copper::ratsnest`]),
//! - whether proposed copper keeps its clearance ([`Copper::clearance`]).

use shape::BoardShape as _;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use crate::placed::{PlacedPad, placed_free_pad, placed_pads};
use reda_command::Fonts;
use reda_model::geom::Point;
use reda_model::{
    ChangeSet, DerivedSince as Since, LayerKind, Object, PadKind, PcbDocument, Uuid, ZoneFills,
};
use rstar::{AABB, RTree, RTreeObject};
use schemars::JsonSchema;
use serde::Serialize;

mod bores;
mod clearance;
mod lands;
pub use lands::UnusedLands;
mod ratsnest;
pub(crate) mod shape;
pub(crate) mod ties;

pub use clearance::{ClearanceHit, Halo, Laid, Proposal};
pub(crate) use clearance::{bore_breach_between, breach_between, breaches_clearance, exempt_pair};
pub use ratsnest::{Connections, RatsnestEnds, RatsnestLine, RatsnestVisibility};

use shape::{P, Shape};

/// One piece of copper on the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Item {
    /// A Pad of a placed Footprint.
    Pad {
        /// The Footprint instance.
        footprint: Uuid,
        /// The Pad of its Footprint copy.
        pad: Uuid,
    },
    /// A Pad placed on the board on its own.
    FreePad {
        uuid: Uuid,
    },
    Via {
        uuid: Uuid,
    },
    Track {
        uuid: Uuid,
    },
    /// Free text etched on a copper Layer.
    Text {
        uuid: Uuid,
    },
    /// A free line, arc or rectangle etched on a copper Layer.
    Graphic {
        uuid: Uuid,
    },
    /// One island (connected piece) of a Zone's fill, numbered in fill order.
    Zone {
        zone: Uuid,
        island: u32,
    },
    /// A Plated Edge: the plating along one edge of the Board Outline or a Board Cutout,
    /// copper of its Net on every copper Layer.
    PlatedEdge {
        /// The Board Outline or Board Cutout.
        contour: Uuid,
        /// The index of the vertex that starts the edge.
        edge: u32,
    },
}

impl Item {
    /// Free text and graphics have physical copper but can never carry a connection.
    pub fn is_artwork(self) -> bool {
        matches!(self, Self::Text { .. } | Self::Graphic { .. })
    }

    /// The stored object the copper belongs to: the Footprint instance for a Pad.
    pub fn object(&self) -> Uuid {
        match *self {
            Item::Pad { footprint, .. } => footprint,
            Item::FreePad { uuid }
            | Item::Track { uuid }
            | Item::Via { uuid }
            | Item::Text { uuid }
            | Item::Graphic { uuid } => uuid,
            Item::Zone { zone, .. } => zone,
            Item::PlatedEdge { contour, .. } => contour,
        }
    }

    /// Whether it is a Plated Edge, which is no object of its own to pick or move.
    pub fn is_plated_edge(self) -> bool {
        matches!(self, Self::PlatedEdge { .. })
    }
}

/// An item's copper on one Layer.
#[derive(Clone, Debug)]
struct Piece {
    item: Item,
    layer: Uuid,
    shape: Shape,
}

/// An entry of a Layer's index: the slot of a [`Piece`] and its bounding box.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    slot: usize,
    envelope: AABB<P>,
}

impl RTreeObject for Entry {
    type Envelope = AABB<P>;
    fn envelope(&self) -> AABB<P> {
        self.envelope
    }
}

/// A shape about to be indexed, ready to be tested against each piece its box meets. A
/// Zone fill island is thousands of triangles; testing one Pad against it should look at
/// the few triangles near the Pad, not all of them, so a large shape's primitives get an
/// index of their own.
enum Near<'a> {
    Small(&'a Shape),
    Large(&'a Shape, RTree<Entry>),
}

/// From how many primitives a shape is worth an index of its own.
const NEAR_INDEX_FROM: usize = 64;

impl<'a> Near<'a> {
    fn of(shape: &'a Shape) -> Near<'a> {
        if shape.prims.len() < NEAR_INDEX_FROM {
            return Near::Small(shape);
        }
        let entries = (shape.prims.iter().enumerate())
            .map(|(slot, prim)| Entry {
                slot,
                envelope: Shape {
                    prims: vec![prim.clone()],
                }
                .envelope(),
            })
            .collect();
        Near::Large(shape, RTree::bulk_load(entries))
    }

    /// Whether `other` touches the shape. Coordinates are whole nanometres, so
    /// primitives within [`TOUCH`](reda_model::geom::grown::TOUCH) of each other have
    /// boxes that meet: only those are measured.
    fn touches(&self, other: &Shape) -> bool {
        match self {
            Near::Small(shape) => other.touches(shape),
            Near::Large(shape, index) => {
                let prims = index
                    .locate_in_envelope_intersecting(other.envelope())
                    .map(|e| shape.prims[e.slot].clone())
                    .collect();
                other.touches(&Shape { prims })
            }
        }
    }
}

/// What an item is: its Net and where its centre or ends are, for the Ratsnest.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Info {
    net: Option<Uuid>,
    anchors: Vec<Point>,
}

/// The board's copper and how it connects. Build it once with [`Copper::build`], then
/// keep it current with [`Copper::apply`] after each committed change set.
#[derive(Clone, Debug)]
pub struct Copper {
    /// The drilled holes, indexed with the copper and kept current with it.
    bores: bores::Bores,
    /// Track ends, Via lands and Zone outlines by Layer and Net, which decide the lands
    /// that unused-Layer modes remove. Built the first time a Pad or Via that removes its
    /// unused lands needs them, then kept current by [`Copper::apply`].
    land_connections: std::sync::OnceLock<lands::Connections>,
    unused: UnusedLands,
    fonts: Fonts,
    pieces: Vec<Option<Piece>>,
    free: Vec<usize>,
    index: BTreeMap<Uuid, RTree<Entry>>,
    slots: BTreeMap<Item, Vec<usize>>,
    info: BTreeMap<Item, Info>,
    /// Every item on each Net, so one Net's islands read that Net, not the board.
    by_net: BTreeMap<Uuid, BTreeSet<Item>>,
    /// Each Net's count of connections made, kept until its copper changes.
    connections: ratsnest::NetConnections,
    contacts: BTreeMap<Item, BTreeSet<Item>>,
    pads: BTreeMap<Uuid, Vec<Item>>,
    /// The Zone fills the index holds, kept to re-index a Zone after a change.
    fills: Option<ZoneFills>,
}

impl Copper {
    pub(crate) fn teardrops(&self) -> &[reda_model::TeardropFill] {
        self.fills.as_ref().map_or(&[], |f| &f.teardrops)
    }

    /// The copper of `project`'s PCB Document with the Zone fills the Project holds for it
    /// (stale ones too: they stay copper until the next fill), or `None` without a PCB
    /// Document. The index is kept in the Project and built once; after the board or its
    /// fills change, the next ask brings it up to date with [`Copper::apply`] from what
    /// changed, so callers can ask for it on every query and the first query after a
    /// commit costs only what the commit touched.
    pub fn of(project: &reda_model::Project) -> Option<std::sync::Arc<Copper>> {
        let pcb = project.pcb()?;
        Some(project.derived_carried(
            pcb.uuid,
            || Self::with_fills(project, pcb, &Fonts::default()),
            |old, since| {
                let mut copper = Arc::unwrap_or_clone(old);
                copper.catch_up(project, pcb, since);
                copper
            },
        ))
    }

    /// The cached copper of a Project, including text in the supplied installed fonts.
    pub fn of_with_fonts(project: &reda_model::Project, fonts: &Fonts) -> Option<Arc<Copper>> {
        if fonts.families().next().is_none() {
            return Self::of(project);
        }
        let pcb = project.pcb()?;
        let cache = project.derived_carried(
            pcb.uuid,
            Mutex::<Option<Arc<Copper>>>::default,
            |old, since| {
                let old = old.lock().unwrap_or_else(|e| e.into_inner()).take();
                Mutex::new(old.map(|old| {
                    let mut copper = Arc::unwrap_or_clone(old);
                    copper.catch_up(project, pcb, since);
                    Arc::new(copper)
                }))
            },
        );
        let mut slot = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(copper) = slot.as_ref().filter(|c| c.fonts.same_faces(fonts)) {
            return Some(copper.clone());
        }
        let copper = Arc::new(Self::with_fills(project, pcb, fonts));
        *slot = Some(copper.clone());
        Some(copper)
    }

    fn with_fills(project: &reda_model::Project, pcb: &PcbDocument, fonts: &Fonts) -> Copper {
        let mut copper = Copper::build_with_fonts(pcb, fonts);
        if let Some(fills) = project.zone_fills(pcb.uuid) {
            copper.set_zone_fills(pcb, Some(fills));
        }
        copper
    }

    /// Brings copper kept for `project`'s board `pcb` up to date with what changed since.
    fn catch_up(&mut self, project: &reda_model::Project, pcb: &PcbDocument, since: &Since) {
        self.apply(pcb, &since.changes);
        if since.zone_fills {
            self.set_zone_fills(pcb, project.zone_fills(pcb.uuid));
        }
    }

    /// The copper of `pcb`, indexed from scratch.
    pub fn build(pcb: &PcbDocument) -> Copper {
        Self::build_with_fonts(pcb, &Fonts::default())
    }

    /// The copper of `pcb`, with free text in the fonts used for plotting.
    pub fn build_with_fonts(pcb: &PcbDocument, fonts: &Fonts) -> Copper {
        let connections = std::sync::OnceLock::new();
        let unused = UnusedLands::with(pcb, &connections);
        let mut copper = Self::with_lands(pcb, fonts, unused);
        copper.land_connections = connections;
        copper
    }

    pub(crate) fn with_lands(pcb: &PcbDocument, fonts: &Fonts, unused: UnusedLands) -> Copper {
        let mut copper = Copper {
            bores: bores::Bores::of(pcb),
            land_connections: Default::default(),
            unused,
            fonts: fonts.clone(),
            pieces: Vec::new(),
            free: Vec::new(),
            index: BTreeMap::new(),
            slots: BTreeMap::new(),
            info: BTreeMap::new(),
            by_net: BTreeMap::new(),
            connections: Default::default(),
            contacts: BTreeMap::new(),
            pads: BTreeMap::new(),
            fills: None,
        };
        for instance in pcb.footprints() {
            copper.add_footprint(pcb, instance.uuid);
        }
        for pad in pcb.free_pads() {
            copper.add_free_pad(pcb, pad.uuid);
        }
        for track in pcb.tracks() {
            copper.add_track(pcb, track.uuid);
        }
        for via in pcb.vias() {
            copper.add_via(pcb, via.uuid);
        }
        for text in pcb.texts() {
            copper.add_artwork(pcb, Item::Text { uuid: text.uuid });
        }
        for graphic in pcb.graphics() {
            copper.add_artwork(pcb, Item::Graphic { uuid: graphic.uuid });
        }
        for contour in contours(pcb) {
            copper.add_plated_edges(pcb, contour);
        }
        copper
    }

    /// Brings the index up to date with a change set committed to the Project that `pcb`
    /// belongs to (`pcb` is the PCB Document after it). Only the copper the change set
    /// touches is re-indexed: a Footprint instance that moved, turned, flipped or changed
    /// a Pad's Net has all its Pads re-indexed. A change to the Layers re-indexes
    /// everything. The drilled holes and the connections that decide unused lands are
    /// kept current the same way.
    pub fn apply(&mut self, pcb: &PcbDocument, changes: &ChangeSet) {
        if let Some(connections) = self.land_connections.get_mut() {
            connections.apply(pcb, changes);
        }
        let mut footprints = BTreeSet::new();
        let mut free_pads = BTreeSet::new();
        let mut tracks = BTreeSet::new();
        let mut vias = BTreeSet::new();
        let mut zones = BTreeSet::new();
        let mut contours = BTreeSet::new();
        let mut artwork = Vec::new();
        for (uuid, change) in changes.iter() {
            let object = change.after.as_ref().or(change.before.as_ref());
            match object {
                Some(Object::LayerSet(_)) => {
                    let fills = self.fills.take();
                    *self = Copper::build_with_fonts(pcb, &self.fonts);
                    self.set_zone_fills(pcb, fills.as_ref());
                    return;
                }
                Some(Object::PcbText(_)) => artwork.push(Item::Text { uuid: *uuid }),
                Some(Object::PcbGraphic(_)) => artwork.push(Item::Graphic { uuid: *uuid }),
                Some(Object::Zone(_)) => {
                    zones.insert(*uuid);
                }
                Some(Object::FootprintInstance(_)) => {
                    footprints.insert(*uuid);
                }
                Some(Object::FootprintCopy(_)) => {
                    footprints.extend(
                        pcb.footprints()
                            .filter(|f| f.footprint == *uuid)
                            .map(|f| f.uuid),
                    );
                }
                Some(Object::FreePad(_)) => {
                    free_pads.insert(*uuid);
                }
                Some(Object::Track(_)) => {
                    tracks.insert(*uuid);
                }
                Some(Object::Via(_)) => {
                    vias.insert(*uuid);
                }
                Some(Object::BoardOutline(_) | Object::BoardCutout(_)) => {
                    contours.insert(*uuid);
                }
                _ => {}
            }
        }
        for &uuid in &footprints {
            self.bores.refresh_footprint(pcb, uuid);
        }
        for &uuid in &free_pads {
            self.bores.refresh_free_pad(pcb, uuid);
        }
        for &uuid in &vias {
            self.bores.refresh_via(pcb, uuid);
        }
        // An edit to a Track end, Zone outline or its connection rules can also
        // change a land on a different object. Re-index just the affected owners.
        let changed: BTreeSet<Item> =
            match self.land_owners(changes, &footprints, &free_pads, &vias) {
                // Only Track ends, Via lands and the edited owners changed: the owners
                // they reach are those on the same Nets.
                Some(owners) => self.unused.refresh(pcb, &self.land_connections, &owners),
                None => {
                    let unused = UnusedLands::with(pcb, &self.land_connections);
                    let changed = (self.unused.0.symmetric_difference(&unused.0))
                        .map(|(item, _)| *item)
                        .collect();
                    self.unused = unused;
                    changed
                }
            };
        for item in changed {
            match item {
                Item::Pad { footprint, .. } => {
                    footprints.insert(footprint);
                }
                Item::FreePad { uuid } => {
                    free_pads.insert(uuid);
                }
                Item::Via { uuid } => {
                    vias.insert(uuid);
                }
                _ => unreachable!("only Pads and Vias have unused lands"),
            }
        }
        for footprint in footprints {
            for item in self.pads.remove(&footprint).unwrap_or_default() {
                self.remove(item);
            }
            self.add_footprint(pcb, footprint);
        }
        for uuid in free_pads {
            self.remove(Item::FreePad { uuid });
            self.add_free_pad(pcb, uuid);
        }
        for uuid in tracks {
            self.remove(Item::Track { uuid });
            self.add_track(pcb, uuid);
        }
        for uuid in vias {
            self.remove(Item::Via { uuid });
            self.add_via(pcb, uuid);
        }
        for item in artwork {
            self.remove(item);
            self.add_artwork(pcb, item);
        }
        for uuid in zones {
            self.remove_zone(uuid);
            self.add_zone(pcb, uuid);
        }
        for uuid in contours {
            self.remove_plated_edges(uuid);
            self.add_plated_edges(pcb, uuid);
        }
    }

    /// The owners whose removed lands `changes` can have changed, when the change set
    /// moves only Track ends and Via lands and edits Pads and Vias themselves: the
    /// edited owners (`footprints`, `free_pads`, `vias`), and every Pad and Via with a
    /// plated hole on a Net whose Track ends or Via lands moved (only a plated hole can
    /// lose a land, and the holes are indexed whether or not a land is left). `None`
    /// when anything else changed (a Zone, a rule, the Board Outline, a Footprint copy):
    /// then every owner is read again.
    fn land_owners(
        &self,
        changes: &ChangeSet,
        footprints: &BTreeSet<Uuid>,
        free_pads: &BTreeSet<Uuid>,
        vias: &BTreeSet<Uuid>,
    ) -> Option<lands::Owners> {
        let mut nets = BTreeSet::new();
        for (_, change) in changes.iter() {
            for object in [&change.before, &change.after].into_iter().flatten() {
                match object {
                    Object::Track(t) => nets.extend(t.object.net),
                    Object::Via(v) => nets.extend(v.object.net),
                    // A Tuning Pattern owns no copper of its own: its segments are
                    // Tracks in the same change set.
                    Object::FreePad(_)
                    | Object::FootprintInstance(_)
                    | Object::PcbText(_)
                    | Object::PcbGraphic(_)
                    | Object::TuningPattern(_) => {}
                    _ => return None,
                }
            }
        }
        let mut owners = lands::Owners {
            footprints: footprints.clone(),
            free_pads: free_pads.clone(),
            vias: vias.clone(),
        };
        for item in nets.iter().flat_map(|net| self.bores.on_net(*net)) {
            match item {
                Item::Pad { footprint, .. } => {
                    owners.footprints.insert(footprint);
                }
                Item::FreePad { uuid } => {
                    owners.free_pads.insert(uuid);
                }
                Item::Via { uuid } => {
                    owners.vias.insert(uuid);
                }
                _ => {}
            }
        }
        Some(owners)
    }

    /// Hands the index the Zone fills to treat as copper (`None` drops them). A fill of a
    /// Zone that no longer exists, or is shelved, is skipped; each island takes its Zone's current Net and
    /// Layer. [`Copper::apply`] keeps them in step with later changes to the Zones.
    pub fn set_zone_fills(&mut self, pcb: &PcbDocument, fills: Option<&ZoneFills>) {
        let old: Vec<Uuid> = self
            .fills
            .as_ref()
            .map(|f| f.zones.keys().copied().collect())
            .unwrap_or_default();
        for zone in old {
            self.remove_zone(zone);
        }
        let tracks: BTreeSet<_> = self
            .fills
            .iter()
            .chain(fills)
            .flat_map(|f| f.teardrops.iter().map(|d| d.location.track))
            .collect();
        self.fills = fills.cloned();
        for track in tracks {
            self.remove(Item::Track { uuid: track });
            self.add_track(pcb, track);
        }
        let zones: Vec<Uuid> = self
            .fills
            .as_ref()
            .map(|f| f.zones.keys().copied().collect())
            .unwrap_or_default();
        for zone in zones {
            self.add_zone(pcb, zone);
        }
    }

    /// The Zone fills the index holds, if any.
    pub(crate) fn zone_fills(&self) -> Option<&ZoneFills> {
        self.fills.as_ref()
    }

    /// The Pad and Via lands omitted from this index.
    pub fn unused_lands(&self) -> &UnusedLands {
        &self.unused
    }

    /// Every piece of copper, sorted.
    pub fn items(&self) -> impl Iterator<Item = Item> + '_ {
        self.info.keys().copied()
    }

    /// The Net an item is on, `None` for no Net or an unknown item.
    pub fn net(&self, item: Item) -> Option<Uuid> {
        self.info.get(&item).and_then(|i| i.net)
    }

    /// Where an item's centre is (a Pad or Via) or its two ends are (a Track), as the
    /// Ratsnest joins them; empty for an unknown item.
    pub fn anchors(&self, item: Item) -> &[Point] {
        self.info.get(&item).map_or(&[], |i| &i.anchors)
    }

    /// The copper an item touches, sorted.
    pub fn contacts(&self, item: Item) -> impl Iterator<Item = Item> + '_ {
        self.contacts.get(&item).into_iter().flatten().copied()
    }

    /// Every pair of touching items `(a, b)` with `a < b`, sorted. A pair on different
    /// Nets is a short.
    pub fn touching_pairs(&self) -> Vec<(Item, Item)> {
        self.contacts
            .iter()
            .flat_map(|(a, bs)| bs.iter().filter(move |b| *a < **b).map(move |b| (*a, *b)))
            .collect()
    }

    /// All the copper physically connected to `item` (itself included), whatever its Net,
    /// sorted: what "select connected" selects.
    pub fn connected(&self, item: Item) -> Vec<Item> {
        if !self.info.contains_key(&item) {
            return Vec::new();
        }
        self.flood(item, |_| true).into_iter().collect()
    }

    /// The pieces of copper on `layer` under `point`, sorted.
    pub fn items_at(&self, layer: Uuid, point: Point) -> Vec<Item> {
        self.items_at_and_tests(layer, point).0
    }

    /// [`items_at`](Self::items_at), with how many pieces of copper it tested: the work
    /// the router's budget pays for.
    pub fn items_at_and_tests(&self, layer: Uuid, point: Point) -> (Vec<Item>, u64) {
        let probe = Shape::disc(point, reda_model::geom::Nm::ZERO);
        let mut tests = 0;
        let mut found: Vec<Item> = self
            .candidates(layer, probe.envelope())
            .filter(|piece| {
                tests += 1;
                piece.shape.contains(point)
            })
            .map(|piece| piece.item)
            .collect();
        found.sort();
        found.dedup();
        (found, tests)
    }

    /// The Net of the copper on `layer` under `point`: Pads first, then Free Pads, then
    /// Vias, then Tracks, the first on a Net.
    pub fn net_at(&self, layer: Uuid, point: Point) -> Option<Uuid> {
        self.items_at(layer, point)
            .into_iter()
            .find_map(|item| self.net(item))
    }

    /// The Track segments of the whole Track `track` is part of: neighbours on its Layer
    /// joined end to end, up to a Pad, a Via or a branch. Empty for an unknown Track.
    pub fn whole_track(&self, track: Uuid) -> Vec<Uuid> {
        let start = Item::Track { uuid: track };
        let Some(&first) = self.slots.get(&start).and_then(|s| s.first()) else {
            return Vec::new();
        };
        let layer = self.piece(first).layer;
        let mut seen = BTreeSet::from([start]);
        let mut todo = vec![start];
        while let Some(item) = todo.pop() {
            for end in &self.info[&item].anchors {
                let others: Vec<Item> = self
                    .items_at(layer, *end)
                    .into_iter()
                    .filter(|i| *i != item && !i.is_artwork() && !matches!(i, Item::Zone { .. }))
                    .collect();
                if let [next @ Item::Track { .. }] = others[..]
                    && self.info[&next].anchors.contains(end)
                    && seen.insert(next)
                {
                    todo.push(next);
                }
            }
        }
        seen.into_iter().map(|i| i.object()).collect()
    }

    /// The islands of `net`: groups of its copper that touch each other, through copper
    /// on the same Net only. Each island is sorted; islands are in order of their first
    /// item.
    pub fn islands(&self, net: Uuid) -> Vec<Vec<Item>> {
        let items = self.by_net.get(&net).cloned().unwrap_or_default();
        self.islands_among(net, items)
    }

    /// Every Net's copper, by Net: one pass where [`islands`](Self::islands) for each Net
    /// would pass over the whole board once per Net.
    pub(crate) fn items_by_net(&self) -> BTreeMap<Uuid, BTreeSet<Item>> {
        self.by_net.clone()
    }

    /// The islands of `net`, whose copper is `left`, as [`islands`](Self::islands).
    pub(crate) fn islands_among(&self, net: Uuid, mut left: BTreeSet<Item>) -> Vec<Vec<Item>> {
        let mut islands = Vec::new();
        while let Some(start) = left.pop_first() {
            let island = self.flood(start, |i| self.net(i) == Some(net));
            left.retain(|i| !island.contains(i));
            islands.push(island.into_iter().collect());
        }
        islands
    }

    /// The copper on `net`, sorted.
    pub fn net_items(&self, net: Uuid) -> impl Iterator<Item = Item> + '_ {
        self.by_net.get(&net).into_iter().flatten().copied()
    }

    /// The Tracks on `net`, in UUID order, without reading the rest of the board. `pcb` is
    /// the board this index is of.
    pub(crate) fn net_tracks<'a>(
        &'a self,
        pcb: &'a PcbDocument,
        net: Uuid,
    ) -> impl Iterator<Item = &'a reda_model::Track> + 'a {
        self.net_items(net).filter_map(move |i| match i {
            Item::Track { uuid } => pcb.track(uuid),
            _ => None,
        })
    }

    /// The Vias on `net`, in UUID order, those with no land left included, without reading
    /// the rest of the board.
    pub(crate) fn net_vias<'a>(
        &'a self,
        pcb: &'a PcbDocument,
        net: Uuid,
    ) -> impl Iterator<Item = &'a reda_model::Via> + 'a {
        let vias: BTreeSet<Uuid> = self
            .net_items(net)
            .chain(self.bores.on_net(net))
            .filter_map(|i| match i {
                Item::Via { uuid } => Some(uuid),
                _ => None,
            })
            .collect();
        vias.into_iter().filter_map(move |uuid| pcb.via(uuid))
    }

    /// The Nets any copper is on, sorted.
    pub fn nets(&self) -> BTreeSet<Uuid> {
        self.info.values().filter_map(|i| i.net).collect()
    }

    fn flood(&self, start: Item, keep: impl Fn(Item) -> bool) -> BTreeSet<Item> {
        let mut seen = BTreeSet::from([start]);
        let mut todo = vec![start];
        while let Some(item) = todo.pop() {
            for next in self.contacts(item) {
                if keep(next) && seen.insert(next) {
                    todo.push(next);
                }
            }
        }
        seen
    }

    /// Every piece of copper on `layer` with its shape, in no particular order.
    pub(crate) fn pieces_on(&self, layer: Uuid) -> impl Iterator<Item = (Item, &Shape)> + '_ {
        self.index
            .get(&layer)
            .into_iter()
            .flat_map(|tree| tree.iter())
            .map(|entry| {
                let piece = self.piece(entry.slot);
                (piece.item, &piece.shape)
            })
    }

    /// Indexed pieces whose bounding boxes lie within `reach` of a physical shape's box.
    pub(crate) fn pieces_near(
        &self,
        layer: Uuid,
        shape: &Shape,
        reach: reda_model::geom::Nm,
    ) -> impl Iterator<Item = (Item, &Shape)> {
        let (lo, hi) = shape.bounds();
        let search = AABB::from_corners(
            [lo[0] - reach.0, lo[1] - reach.0],
            [hi[0] + reach.0, hi[1] + reach.0],
        );
        self.candidates(layer, search).map(|p| (p.item, &p.shape))
    }

    /// Indexed pieces on `layer` whose bounding boxes meet `envelope`.
    pub(crate) fn pieces_in(
        &self,
        layer: Uuid,
        envelope: AABB<P>,
    ) -> impl Iterator<Item = (Item, &Shape)> {
        self.candidates(layer, envelope).map(|p| (p.item, &p.shape))
    }

    /// The plated bores on `layer` whose boxes meet `envelope`, landed or not: each with
    /// its Pad or Via, its Net, the clearance field that applies to it and its shape.
    pub(crate) fn bores_in(
        &self,
        layer: Uuid,
        envelope: AABB<P>,
    ) -> Vec<(Item, Option<Uuid>, reda_model::RuleField, &Shape)> {
        self.bores
            .near(layer, envelope)
            .map(|b| (b.item, b.net, b.field, &b.shape))
            .collect()
    }

    /// The non-plated holes, whose edges copper keeps `edge_clearance` from, in Pad order.
    pub(crate) fn bare_holes(&self) -> impl Iterator<Item = &bores::BareHole> {
        self.bores.bare()
    }

    /// Whether the connections that decide unused lands are built (and so kept current
    /// by [`Copper::apply`]): only after a Pad or Via that removes its unused lands has
    /// needed them.
    #[doc(hidden)]
    pub fn has_land_connections(&self) -> bool {
        self.land_connections.get().is_some()
    }

    /// The copper of `item`, one shape per Layer it is on.
    pub(crate) fn item_pieces(&self, item: Item) -> Vec<(Uuid, &Shape)> {
        self.slots
            .get(&item)
            .into_iter()
            .flatten()
            .map(|&slot| {
                let piece = self.piece(slot);
                (piece.layer, &piece.shape)
            })
            .collect()
    }

    /// The items that can form a connection and touch `shape` on `layer`, sorted.
    pub(crate) fn items_touching(&self, layer: Uuid, shape: &Shape) -> Vec<Item> {
        let mut found: Vec<Item> = self
            .candidates(layer, shape.envelope())
            .filter(|piece| !piece.item.is_artwork() && piece.shape.touches(shape))
            .map(|piece| piece.item)
            .collect();
        found.sort();
        found.dedup();
        found
    }

    /// Whether `item`'s copper on `layer` touches any other copper there.
    pub(crate) fn touches_on(&self, item: Item, layer: Uuid) -> bool {
        self.item_pieces(item)
            .into_iter()
            .filter(|(l, _)| *l == layer)
            .any(|(_, shape)| {
                self.candidates(layer, shape.envelope()).any(|other| {
                    !other.item.is_artwork() && other.item != item && other.shape.touches(shape)
                })
            })
    }

    fn piece(&self, slot: usize) -> &Piece {
        self.pieces[slot].as_ref().expect("an indexed slot")
    }

    /// Every piece on `layer`, in slot order: read straight from the slots, which is
    /// quicker than walking the Layer's tree.
    fn layer_pieces(&self, layer: Uuid) -> impl Iterator<Item = &Piece> + '_ {
        self.pieces
            .iter()
            .flatten()
            .filter(move |p| p.layer == layer)
    }

    fn candidates(&self, layer: Uuid, envelope: AABB<P>) -> impl Iterator<Item = &Piece> + '_ {
        self.index
            .get(&layer)
            .into_iter()
            .flat_map(move |tree| tree.locate_in_envelope_intersecting(envelope))
            .map(|entry| self.piece(entry.slot))
    }

    fn add_footprint(&mut self, pcb: &PcbDocument, uuid: Uuid) {
        let Some(instance) = pcb.footprint(uuid) else {
            return;
        };
        let mut items = Vec::new();
        for pad in placed_pads(pcb, instance) {
            let item = Item::Pad {
                footprint: uuid,
                pad: pad.pad,
            };
            if pad.kind != PadKind::NonPlated {
                self.add_pad(pcb, item, &pad);
                items.push(item);
            }
        }
        self.pads.insert(uuid, items);
    }

    fn add_free_pad(&mut self, pcb: &PcbDocument, uuid: Uuid) {
        if let Some(pad) = pcb.free_pad(uuid).filter(|p| p.kind != PadKind::NonPlated) {
            self.add_pad(pcb, Item::FreePad { uuid }, &placed_free_pad(pad));
        }
    }

    fn add_pad(&mut self, pcb: &PcbDocument, item: Item, pad: &PlacedPad) {
        let info = Info {
            net: pad.net,
            anchors: vec![pad.at],
        };
        let pieces = pcb
            .copper_layers()
            .filter(|l| pad.side.is_none() || pad.side == l.side)
            .filter(|l| !self.unused.contains(item, l.uuid))
            .map(|l| (l.uuid, lands::pad_shape(pad, l.side)))
            .collect::<Vec<_>>();
        self.insert(item, info, pieces);
    }

    fn add_artwork(&mut self, pcb: &PcbDocument, item: Item) {
        let on_copper = |layer| {
            pcb.layers()
                .layer(layer)
                .is_some_and(|l| l.kind == LayerKind::Copper)
        };
        let (layer, shape) = match item {
            Item::Text { uuid } => {
                let Some(t) = pcb.text(uuid).filter(|t| on_copper(t.layer)) else {
                    return;
                };
                (t.layer, crate::text_geometry(t, &self.fonts).shape())
            }
            Item::Graphic { uuid } => {
                let Some(g) = pcb.graphic(uuid).filter(|g| on_copper(g.layer)) else {
                    return;
                };
                (g.layer, shape::graphic_shape(&g.shape, g.width))
            }
            _ => unreachable!("expected free text or a graphic"),
        };
        if !shape.prims.is_empty() {
            self.insert(
                item,
                Info {
                    net: None,
                    anchors: Vec::new(),
                },
                [(layer, shape)],
            );
        }
    }

    fn add_track(&mut self, pcb: &PcbDocument, uuid: Uuid) {
        let Some(track) = pcb.track(uuid) else {
            return;
        };
        let (from, to) = track.geometry.ends();
        let info = Info {
            net: track.net,
            anchors: vec![from, to],
        };
        let mut shape = Shape::track(&track.geometry, track.width);
        for drop in self
            .fills
            .iter()
            .flat_map(|f| &f.teardrops)
            .filter(|d| d.location.track == uuid && d.location.layer == track.layer)
        {
            for polygon in &drop.shapes {
                shape.prims.extend(crate::zone::shape_copper(polygon).prims);
            }
        }
        self.insert(Item::Track { uuid }, info, [(track.layer, shape)]);
    }

    fn add_via(&mut self, pcb: &PcbDocument, uuid: Uuid) {
        let Some(via) = pcb.via(uuid) else {
            return;
        };
        let info = Info {
            net: via.net,
            anchors: vec![via.at],
        };
        let item = Item::Via { uuid };
        let pieces = pcb
            .span_layers(via.span)
            .into_iter()
            .filter(|l| !self.unused.contains(item, *l))
            .map(|l| (l, Shape::disc(via.at, via.diameter_on(l))))
            .collect::<Vec<_>>();
        if !pieces.is_empty() {
            self.insert(item, info, pieces);
        }
    }

    fn add_zone(&mut self, pcb: &PcbDocument, uuid: Uuid) {
        let (Some(zone), Some(shapes)) = (
            pcb.zone(uuid).filter(|z| !z.shelved),
            self.fills.as_ref().and_then(|f| f.zones.get(&uuid)),
        ) else {
            return;
        };
        let pieces: Vec<(Info, Shape)> = shapes
            .shapes
            .iter()
            .map(|s| {
                // Up to 32 points along the outer edge anchor the Ratsnest.
                let step = s.outer.len().div_ceil(32).max(1);
                let anchors = s.outer.iter().step_by(step).copied().collect();
                (
                    Info {
                        net: zone.net,
                        anchors,
                    },
                    crate::zone::shape_copper(s),
                )
            })
            .collect();
        let layer = zone.layer;
        for (island, (info, shape)) in pieces.into_iter().enumerate() {
            let item = Item::Zone {
                zone: uuid,
                island: island as u32,
            };
            self.insert(item, info, [(layer, shape)]);
        }
    }

    /// The Plated Edges of the Board Outline or Board Cutout `contour`, each a line of no
    /// width along the edge (arcs as chords) on every copper Layer.
    fn add_plated_edges(&mut self, pcb: &PcbDocument, contour: Uuid) {
        let edges = crate::plated::contour_edges(pcb, contour);
        let layers: Vec<Uuid> = pcb.copper_layers().map(|l| l.uuid).collect();
        for edge in edges {
            let shape = shape::plated_edge_shape(&edge);
            let item = Item::PlatedEdge {
                contour,
                edge: edge.edge as u32,
            };
            let info = Info {
                net: edge.net,
                anchors: Vec::new(),
            };
            self.insert(item, info, layers.iter().map(|l| (*l, shape.clone())));
        }
    }

    fn remove_plated_edges(&mut self, contour: Uuid) {
        let edges: Vec<Item> = self
            .slots
            .range(
                Item::PlatedEdge { contour, edge: 0 }..=Item::PlatedEdge {
                    contour,
                    edge: u32::MAX,
                },
            )
            .map(|(item, _)| *item)
            .collect();
        for item in edges {
            self.remove(item);
        }
    }

    fn remove_zone(&mut self, uuid: Uuid) {
        let islands: Vec<Item> = self
            .slots
            .range(
                Item::Zone {
                    zone: uuid,
                    island: 0,
                }..=Item::Zone {
                    zone: uuid,
                    island: u32::MAX,
                },
            )
            .map(|(item, _)| *item)
            .collect();
        for item in islands {
            self.remove(item);
        }
    }

    fn insert(&mut self, item: Item, info: Info, pieces: impl IntoIterator<Item = (Uuid, Shape)>) {
        let mut touching = BTreeSet::new();
        let mut slots = Vec::new();
        for (layer, shape) in pieces {
            let envelope = shape.envelope();
            if !item.is_artwork() {
                let near = Near::of(&shape);
                touching.extend(
                    self.candidates(layer, envelope)
                        .filter(|other| {
                            !other.item.is_artwork()
                                && other.item != item
                                && near.touches(&other.shape)
                        })
                        .map(|other| other.item),
                );
            }
            let piece = Piece { item, layer, shape };
            let slot = match self.free.pop() {
                Some(slot) => {
                    self.pieces[slot] = Some(piece);
                    slot
                }
                None => {
                    self.pieces.push(Some(piece));
                    self.pieces.len() - 1
                }
            };
            self.index
                .entry(layer)
                .or_default()
                .insert(Entry { slot, envelope });
            slots.push(slot);
        }
        for other in &touching {
            self.contacts.entry(*other).or_default().insert(item);
        }
        self.contacts.insert(item, touching);
        self.slots.insert(item, slots);
        if let Some(net) = info.net {
            self.by_net.entry(net).or_default().insert(item);
            self.connections.forget(net);
        }
        let net = info.net;
        if let Some(old) = self.info.insert(item, info)
            && old.net != net
        {
            self.forget_net(item, old.net);
        }
    }

    fn remove(&mut self, item: Item) {
        for slot in self.slots.remove(&item).unwrap_or_default() {
            let piece = self.pieces[slot].take().expect("an indexed slot");
            let entry = Entry {
                slot,
                envelope: piece.shape.envelope(),
            };
            if let Some(tree) = self.index.get_mut(&piece.layer) {
                tree.remove(&entry);
            }
            self.free.push(slot);
        }
        for other in self.contacts.remove(&item).unwrap_or_default() {
            if let Some(set) = self.contacts.get_mut(&other) {
                set.remove(&item);
            }
        }
        if let Some(info) = self.info.remove(&item) {
            self.forget_net(item, info.net);
        }
    }

    /// Takes `item` out of `net`'s items.
    fn forget_net(&mut self, item: Item, net: Option<Uuid>) {
        if let Some(net) = net {
            self.connections.forget(net);
        }
        if let Some(net) = net
            && let Some(items) = self.by_net.get_mut(&net)
        {
            items.remove(&item);
            if items.is_empty() {
                self.by_net.remove(&net);
            }
        }
    }
}

/// The Board Outline and every Board Cutout, by UUID.
fn contours(pcb: &PcbDocument) -> Vec<Uuid> {
    (pcb.outline().map(|o| o.uuid).into_iter())
        .chain(pcb.cutouts().map(|c| c.uuid))
        .collect()
}

impl PartialEq for Copper {
    /// Two indexes are equal when they hold the same copper with the same contacts, the
    /// same holes and the same unused lands, however they were built. The connections that
    /// decide unused lands are compared when both have built them.
    fn eq(&self, other: &Copper) -> bool {
        let lands = match (self.land_connections.get(), other.land_connections.get()) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        self.info == other.info
            && self.by_net == other.by_net
            && self.contacts == other.contacts
            && self.layers() == other.layers()
            && self.unused == other.unused
            && self.bores == other.bores
            && lands
    }
}

impl Copper {
    fn layers(&self) -> BTreeMap<Item, Vec<(Uuid, Shape)>> {
        self.slots
            .iter()
            .map(|(item, slots)| {
                let mut pieces: Vec<(Uuid, Shape)> = slots
                    .iter()
                    .map(|s| (self.piece(*s).layer, self.piece(*s).shape.clone()))
                    .collect();
                pieces.sort_by_key(|p| p.0);
                (*item, pieces)
            })
            .collect()
    }
}
