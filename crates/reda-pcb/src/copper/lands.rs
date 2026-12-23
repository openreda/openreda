//! Derive omitted lands from the design intent on each Layer, independently of fills.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use reda_model::geom::Point;
use reda_model::{
    ChangeSet, ConnectionStyle, ConnectionTarget, LayerSpan, Object, PcbDocument, Side, Track,
    UnusedLayers, Uuid, Via, ViaDiameter, ZoneConnection,
};
use rstar::RTree;

use super::Item;
use super::shape::{BoardShape as _, P, Shape};
use crate::placed::{PlacedPad, placed_free_pad, placed_pads};
use crate::zone::{fill, poly};

/// Physical Pad or Via lands removed by their owner's unused-Layer mode.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnusedLands(pub(super) BTreeSet<(Item, Uuid)>);

impl UnusedLands {
    pub fn of(pcb: &PcbDocument) -> Self {
        Self::with(pcb, &OnceLock::new())
    }

    /// [`UnusedLands::of`], reading the board's connections from `connections`, which
    /// it fills when it needs them and it is empty. A board using the default keep mode
    /// needs no endpoint or Zone index, so it stays empty.
    pub(super) fn with(pcb: &PcbDocument, connections: &OnceLock<Connections>) -> Self {
        let mut out = Self::default();
        for pad in pcb.free_pads() {
            out.add_free_pad(pcb, connections, pad);
        }
        for instance in pcb.footprints() {
            out.add_footprint(pcb, connections, instance);
        }
        for via in pcb.vias() {
            out.add_via(pcb, connections, via);
        }
        out
    }

    /// Works out again the lands of the owners in `owners` alone, the rest kept, and
    /// returns the Pads and Vias whose removed lands changed. `owners` must hold
    /// every owner whose lands an edit can have changed: the edited ones, and those on
    /// the Nets whose Track ends or Via lands moved.
    pub(super) fn refresh(
        &mut self,
        pcb: &PcbDocument,
        connections: &OnceLock<Connections>,
        owners: &Owners,
    ) -> BTreeSet<Item> {
        let mut now = UnusedLands::default();
        let mut was = BTreeSet::new();
        let mut take = |lands: &mut BTreeSet<(Item, Uuid)>, owner: &dyn Fn(Item) -> bool, from| {
            let gone: Vec<(Item, Uuid)> = (lands.range((from, Uuid::NIL)..))
                .take_while(|(i, _)| owner(*i))
                .copied()
                .collect();
            for land in gone {
                lands.remove(&land);
                was.insert(land);
            }
        };
        for &footprint in &owners.footprints {
            let first = Item::Pad {
                footprint,
                pad: Uuid::NIL,
            };
            let of = move |i: Item| matches!(i, Item::Pad { footprint: f, .. } if f == footprint);
            take(&mut self.0, &of, first);
            if let Some(instance) = pcb.footprint(footprint) {
                now.add_footprint(pcb, connections, instance);
            }
        }
        for &uuid in &owners.free_pads {
            let item = Item::FreePad { uuid };
            take(&mut self.0, &move |i| i == item, item);
            if let Some(pad) = pcb.free_pad(uuid) {
                now.add_free_pad(pcb, connections, pad);
            }
        }
        for &uuid in &owners.vias {
            let item = Item::Via { uuid };
            take(&mut self.0, &move |i| i == item, item);
            if let Some(via) = pcb.via(uuid) {
                now.add_via(pcb, connections, via);
            }
        }
        let changed = was.symmetric_difference(&now.0).map(|(i, _)| *i).collect();
        self.0.extend(now.0);
        changed
    }

    fn add_free_pad(
        &mut self,
        pcb: &PcbDocument,
        connections: &OnceLock<Connections>,
        pad: &reda_model::FreePad,
    ) {
        if pad.unused_layers == UnusedLayers::Remove {
            self.add_pad(
                pcb,
                connections,
                Item::FreePad { uuid: pad.uuid },
                &placed_free_pad(pad),
            );
        }
    }

    fn add_footprint(
        &mut self,
        pcb: &PcbDocument,
        connections: &OnceLock<Connections>,
        instance: &reda_model::FootprintInstance,
    ) {
        if !pcb
            .footprint_copy(instance.footprint)
            .is_some_and(|c| c.footprint.pads.iter().any(|p| !p.unused_layers.is_keep()))
        {
            return;
        }
        for pad in placed_pads(pcb, instance)
            .iter()
            .filter(|p| p.unused_layers == UnusedLayers::Remove)
        {
            let item = Item::Pad {
                footprint: instance.uuid,
                pad: pad.pad,
            };
            self.add_pad(pcb, connections, item, pad);
        }
    }

    fn add_pad(
        &mut self,
        pcb: &PcbDocument,
        connections: &OnceLock<Connections>,
        item: Item,
        pad: &PlacedPad,
    ) {
        for layer in pcb.copper_layers().filter(|l| l.side.is_none()) {
            let connected = pad.net.is_some_and(|net| {
                connections.get_or_init(|| Connections::of(pcb)).connected(
                    pcb,
                    (layer.uuid, net),
                    &pad_shape(pad, layer.side),
                    pad.copper_center(),
                    Owner::Pad,
                    pad.zone_connection.as_ref(),
                )
            });
            if !connected {
                self.0.insert((item, layer.uuid));
            }
        }
    }

    fn add_via(&mut self, pcb: &PcbDocument, connections: &OnceLock<Connections>, via: &Via) {
        if via.unused_layers.is_keep() {
            return;
        }
        let intent = ViaIntent {
            via: Some(via.uuid),
            at: via.at,
            span: via.span,
            diameter: via.diameter,
            mode: via.unused_layers,
            net: via.net,
            connection: via.zone_connection.as_ref(),
        };
        for layer in intent.omitted(pcb, connections, &[]) {
            self.0.insert((Item::Via { uuid: via.uuid }, layer));
        }
    }

    pub fn contains(&self, item: Item, layer: Uuid) -> bool {
        self.0.contains(&(item, layer))
    }

    pub fn iter(&self) -> impl Iterator<Item = (Item, Uuid)> + '_ {
        self.0.iter().copied()
    }

    /// The Layers `item` has its land removed on, read for that item alone.
    pub fn layers_of(&self, item: Item) -> impl Iterator<Item = Uuid> + '_ {
        (self.0.range((item, Uuid::NIL)..))
            .take_while(move |(i, _)| *i == item)
            .map(|(_, layer)| *layer)
    }
}

/// The Pads (by Footprint instance), Free Pads and Vias whose lands
/// [`UnusedLands::refresh`] works out again.
#[derive(Debug, Default)]
pub(super) struct Owners {
    pub footprints: BTreeSet<Uuid>,
    pub free_pads: BTreeSet<Uuid>,
    pub vias: BTreeSet<Uuid>,
}

pub(super) fn pad_shape(pad: &PlacedPad, side: Option<Side>) -> Shape {
    let (_, outline) = pad.copper_on(side);
    Shape::outline(&outline, |p| {
        let q = pad.point(p.into());
        [q.x.0, q.y.0]
    })
}

/// Shared by stored Vias and the route preview, whose endpoints have not been committed.
pub(super) struct ViaIntent<'a> {
    /// The stored Via, or `None` for one not placed yet.
    pub via: Option<Uuid>,
    pub at: Point,
    pub span: LayerSpan,
    pub diameter: ViaDiameter,
    pub mode: UnusedLayers,
    pub net: Option<Uuid>,
    pub connection: Option<&'a ZoneConnection>,
}

impl ViaIntent<'_> {
    pub fn omitted(
        &self,
        pcb: &PcbDocument,
        connections: &OnceLock<Connections>,
        route_ends: &[(Uuid, Point)],
    ) -> Vec<Uuid> {
        if self.mode.is_keep() {
            return Vec::new();
        }
        pcb.span_layers(self.span)
            .into_iter()
            .filter(|&layer| {
                if self.mode == UnusedLayers::RemoveKeepEnds
                    && (layer == self.span.from || layer == self.span.to)
                {
                    return false;
                }
                let Some(net) = self.net else {
                    return true;
                };
                let land = Shape::disc(self.at, self.diameter.on(self.span, layer));
                !(route_ends
                    .iter()
                    .any(|&(l, p)| l == layer && land.contains(p))
                    || connections.get_or_init(|| Connections::of(pcb)).connected(
                        pcb,
                        (layer, net),
                        &land,
                        self.at,
                        Owner::Via(self.via),
                        self.connection,
                    ))
            })
            .collect()
    }
}

/// Whose land is asked about: a through-hole Pad's, or a Via's (`None` before it is
/// placed, so no stored Via is itself).
#[derive(Clone, Copy, Debug)]
pub(super) enum Owner {
    Pad,
    Via(Option<Uuid>),
}

#[derive(Clone, Debug, Default)]
pub(super) struct Connections {
    ends: BTreeMap<(Uuid, Uuid), RTree<P>>,
    /// The lands of Vias on a Net on their end Layers, by design: a Via stacked end to
    /// end on another connects to it.
    via_ends: BTreeMap<(Uuid, Uuid), Vec<(Uuid, Shape)>>,
    outlines: BTreeMap<(Uuid, Uuid), Vec<poly::ZoneArea>>,
}

impl Connections {
    pub(super) fn of(pcb: &PcbDocument) -> Self {
        let mut out = Self::default();
        for track in pcb.tracks() {
            out.add_track(track);
        }
        for via in pcb.vias() {
            out.add_via(via);
        }
        out.outlines = Self::outlines(pcb);
        out
    }

    /// Brings them up to date with `changes`, committed to the board that is now `pcb`:
    /// the ends of the Tracks and Vias that changed move, and the Zone outlines are
    /// worked out again unless every change is to copper that cannot shape them.
    pub(super) fn apply(&mut self, pcb: &PcbDocument, changes: &ChangeSet) {
        let mut outlines = false;
        for (_, change) in changes.iter() {
            for (object, add) in [(&change.before, false), (&change.after, true)] {
                match object {
                    Some(Object::Track(t)) if add => self.add_track(&t.object),
                    Some(Object::Track(t)) => self.remove_track(&t.object),
                    Some(Object::Via(v)) if add => self.add_via(&v.object),
                    Some(Object::Via(v)) => self.remove_via(&v.object),
                    // A Tuning Pattern's segments are Tracks in the same change set;
                    // the pattern itself shapes no Zone outline.
                    Some(
                        Object::FreePad(_)
                        | Object::FootprintInstance(_)
                        | Object::FootprintCopy(_)
                        | Object::PcbText(_)
                        | Object::PcbGraphic(_)
                        | Object::TuningPattern(_),
                    )
                    | None => {}
                    Some(_) => outlines = true,
                }
            }
        }
        if outlines {
            self.outlines = Self::outlines(pcb);
        }
    }

    fn track_ends(track: &Track) -> Option<((Uuid, Uuid), [P; 2])> {
        let (from, to) = track.geometry.ends();
        Some((
            (track.layer, track.net?),
            [[from.x.0, from.y.0], [to.x.0, to.y.0]],
        ))
    }

    fn add_track(&mut self, track: &Track) {
        if let Some((key, ends)) = Self::track_ends(track) {
            let tree = self.ends.entry(key).or_default();
            for end in ends {
                tree.insert(end);
            }
        }
    }

    fn remove_track(&mut self, track: &Track) {
        if let Some((key, ends)) = Self::track_ends(track)
            && let Some(tree) = self.ends.get_mut(&key)
        {
            for end in ends {
                tree.remove(&end);
            }
        }
    }

    fn add_via(&mut self, via: &Via) {
        let Some(net) = via.net else { return };
        for layer in [via.span.from, via.span.to] {
            self.via_ends
                .entry((layer, net))
                .or_default()
                .push((via.uuid, Shape::disc(via.at, via.diameter_on(layer))));
        }
    }

    fn remove_via(&mut self, via: &Via) {
        let Some(net) = via.net else { return };
        for layer in [via.span.from, via.span.to] {
            if let Some(ends) = self.via_ends.get_mut(&(layer, net)) {
                ends.retain(|(uuid, _)| *uuid != via.uuid);
            }
        }
    }

    fn outlines(pcb: &PcbDocument) -> BTreeMap<(Uuid, Uuid), Vec<poly::ZoneArea>> {
        let mut out: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for zone in pcb.active_zones() {
            let Some(net) = zone.net else { continue };
            let area = fill::outline_area(pcb, zone);
            if let Some(area) = poly::ZoneArea::new(area) {
                out.entry((zone.layer, net)).or_default().push(area);
            }
        }
        out
    }

    fn connected(
        &self,
        pcb: &PcbDocument,
        (layer, net): (Uuid, Uuid),
        land: &Shape,
        center: Point,
        owner: Owner,
        own: Option<&ZoneConnection>,
    ) -> bool {
        let (via, target) = match owner {
            Owner::Pad => (None, ConnectionTarget::ThroughHole),
            Owner::Via(via) => (via, ConnectionTarget::Via),
        };
        if self.ends.get(&(layer, net)).is_some_and(|ends| {
            ends.locate_in_envelope(land.envelope())
                .any(|&p| land.contains(p.into()))
        }) {
            return true;
        }
        if self.via_ends.get(&(layer, net)).is_some_and(|ends| {
            ends.iter()
                .any(|(other, end)| Some(*other) != via && end.touches(land))
        }) {
            return true;
        }
        let Some(zones) = self.outlines.get(&(layer, net)) else {
            return false;
        };
        let bounds = land.bounds();
        zones.iter().any(|zone| zone.covers(land, center, bounds))
            && crate::rules::zone_connection_on(pcb, Some(net), Some(layer), target, own).style
                != ConnectionStyle::None
    }
}

impl PartialEq for Connections {
    /// The same ends, Via lands and Zone outlines, however they were indexed.
    fn eq(&self, other: &Connections) -> bool {
        type Ends = BTreeMap<(Uuid, Uuid), Vec<P>>;
        let ends = |c: &Connections| -> Ends {
            (c.ends.iter())
                .filter(|(_, tree)| tree.size() > 0)
                .map(|(key, tree)| {
                    let mut points: Vec<P> = tree.iter().copied().collect();
                    points.sort();
                    (*key, points)
                })
                .collect()
        };
        let vias = |c: &Connections| -> BTreeMap<(Uuid, Uuid), Vec<(Uuid, Shape)>> {
            (c.via_ends.iter())
                .filter(|(_, v)| !v.is_empty())
                .map(|(key, v)| {
                    let mut v = v.clone();
                    v.sort_by_key(|(uuid, _)| *uuid);
                    (*key, v)
                })
                .collect()
        };
        ends(self) == ends(other) && vias(self) == vias(other) && self.outlines == other.outlines
    }
}
