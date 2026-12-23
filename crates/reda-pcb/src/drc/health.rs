//! The health checks: data that passes the other checks but harms outputs. Zero-length
//! Tracks, micro-segments (Tracks no longer than the `micro_segment` length), duplicate
//! Tracks and Vias, and Zones whose outline encloses no area.
//!
//! They read only the PCB Document, never copper or Zone fills, so they are cheap enough
//! to run whenever a board opens. Each finding names the object `drc.fix` removes.
//! [`Health`] keeps what they find up to date from each edit, for Properties.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{
    ChangeSet, DrcCheck, Limit, Object, PcbDocument, Project, RuleField, RuleKind, RuleValue,
    Track, TrackGeometry, UnusedLayers, Uuid, Via, Violation, Zone, ZoneConnection,
};

use crate::rules::{Sourced, resolve};
use crate::zone::poly;

/// One thing a health check found.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub check: DrcCheck,
    /// The objects involved: for a duplicate, the copy kept and then the duplicate.
    pub objects: Vec<Uuid>,
    /// The object `drc.fix` removes: the last of `objects`.
    pub remove: Uuid,
    at: Point,
    layers: Vec<Uuid>,
    /// A micro-segment's length, its limit and the record that set it.
    length: Option<(Nm, Nm, Uuid)>,
}

impl Finding {
    /// The Violation it is reported as, with `severity`.
    pub fn violation(&self, pcb: &PcbDocument, severity: reda_model::Severity) -> Violation {
        let mut v = Violation::new(self.check.id(), severity)
            .located(pcb.uuid, self.at)
            .on_layers(self.layers.iter().copied())
            .objects(self.objects.iter().copied());
        if let Some((measured, required, rule)) = self.length {
            v = v
                .length(measured, required, Limit::Min, rule)
                .arg("length", measured)
                .arg("max_length", required);
        }
        v
    }
}

/// Everything the health checks find on `pcb`, check by check in table order, each
/// check's in UUID order. It reads the whole board; [`Health::of`] keeps the same
/// findings up to date from what each edit changed.
pub fn findings(pcb: &PcbDocument) -> Vec<Finding> {
    let mut out: Vec<Finding> = pcb.tracks().filter_map(zero_length).collect();
    let mut limits = MicroLimits::default();
    out.extend(
        pcb.tracks()
            .filter_map(|t| micro_segment(pcb, &mut limits, t)),
    );
    out.extend(duplicates(pcb));
    out.extend(pcb.active_zones().filter_map(|z| zero_area(pcb, z)));
    out
}

/// What `zero_length_track` finds on `track`.
fn zero_length(track: &Track) -> Option<Finding> {
    (track.geometry.length() == 0.0).then(|| Finding {
        check: DrcCheck::ZeroLengthTrack,
        objects: vec![track.uuid],
        remove: track.uuid,
        at: track.geometry.ends().0,
        layers: vec![track.layer],
        length: None,
    })
}

/// The `micro_segment` limit of each Net asked for: one Net's Tracks share it.
type MicroLimits = BTreeMap<Option<Uuid>, Option<Sourced<RuleValue>>>;

/// What `micro_segment` finds on `track`, with each Net's limit worked out once in
/// `limits`.
fn micro_segment(pcb: &PcbDocument, limits: &mut MicroLimits, track: &Track) -> Option<Finding> {
    let length = track.geometry.length();
    if length == 0.0 {
        return None;
    }
    let limit = limits
        .entry(track.net)
        .or_insert_with(|| resolve(pcb, track.net, RuleKind::MicroSegment, RuleField::MaxLength))
        .as_ref()?;
    let max = limit.value.length().expect("a length");
    (length <= max.0 as f64).then(|| {
        let (a, b) = track.geometry.ends();
        Finding {
            check: DrcCheck::MicroSegment,
            objects: vec![track.uuid],
            remove: track.uuid,
            at: a.midpoint(b),
            layers: vec![track.layer],
            length: Some((Nm(length.round() as i64), max, limit.rule)),
        }
    })
}

/// What `zero_area_zone` finds on `zone`, an active Zone.
fn zero_area(pcb: &PcbDocument, zone: &Zone) -> Option<Finding> {
    let vertices = pcb.zone_vertices(zone);
    if vertices.is_empty() || !poly::polygon(poly::contour(vertices)).is_empty() {
        return None;
    }
    Some(Finding {
        check: DrcCheck::ZeroAreaZone,
        objects: vec![zone.uuid],
        remove: zone.uuid,
        at: vertices[0].point(),
        layers: vec![zone.layer],
        length: None,
    })
}

/// What makes two Tracks duplicates: the same Layer, Net, width and centreline.
type TrackKey = (Uuid, Option<Uuid>, Nm, ((Nm, Nm), (Nm, Nm), Millideg));

fn track_key(track: &Track) -> TrackKey {
    (
        track.layer,
        track.net,
        track.width,
        centreline(track.geometry),
    )
}

/// What makes two Vias duplicates: the same place, Net, sizes on each Layer, hole,
/// unused-Layer mode, Zone connection and span.
type ViaKey = (
    (Nm, Nm),
    Option<Uuid>,
    Vec<Nm>,
    Nm,
    UnusedLayers,
    Option<ZoneConnection>,
    (Uuid, Uuid),
);

fn via_key(pcb: &PcbDocument, via: &Via) -> ViaKey {
    (
        (via.at.x, via.at.y),
        via.net,
        pcb.span_layers(via.span)
            .into_iter()
            .map(|l| via.diameter_on(l))
            .collect(),
        via.hole,
        via.unused_layers,
        via.zone_connection,
        (via.span.from, via.span.to),
    )
}

/// `duplicate_copper` on Track `duplicate`, which repeats `first`.
fn duplicate_track(first: Uuid, duplicate: &Track) -> Finding {
    Finding {
        check: DrcCheck::DuplicateCopper,
        objects: vec![first, duplicate.uuid],
        remove: duplicate.uuid,
        at: duplicate.geometry.ends().0,
        layers: vec![duplicate.layer],
        length: None,
    }
}

/// `duplicate_copper` on Via `duplicate`, which repeats `first`.
fn duplicate_via(pcb: &PcbDocument, first: Uuid, duplicate: &Via) -> Finding {
    Finding {
        check: DrcCheck::DuplicateCopper,
        objects: vec![first, duplicate.uuid],
        remove: duplicate.uuid,
        at: duplicate.at,
        layers: pcb.span_layers(duplicate.span),
        length: None,
    }
}

/// Tracks, and Vias, that repeat an earlier one (by UUID) exactly: same Layer or span,
/// Net and size, and the same centreline in either direction.
fn duplicates(pcb: &PcbDocument) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut tracks: BTreeMap<TrackKey, Uuid> = BTreeMap::new();
    for track in pcb.tracks() {
        match tracks.get(&track_key(track)) {
            Some(&first) => out.push(duplicate_track(first, track)),
            None => {
                tracks.insert(track_key(track), track.uuid);
            }
        }
    }
    let mut vias: BTreeMap<ViaKey, Uuid> = BTreeMap::new();
    for via in pcb.vias() {
        let key = via_key(pcb, via);
        match vias.get(&key) {
            Some(&first) => out.push(duplicate_via(pcb, first, via)),
            None => {
                vias.insert(key, via.uuid);
            }
        }
    }
    out
}

/// A Track's centreline in one direction, whichever way it was drawn.
fn centreline(geometry: TrackGeometry) -> ((Nm, Nm), (Nm, Nm), Millideg) {
    let (from, to, sweep) = match geometry {
        TrackGeometry::Line { from, to } => (from, to, Millideg::ZERO),
        TrackGeometry::Arc { from, to, sweep } => (from, to, sweep),
    };
    let (a, b) = ((from.x, from.y), (to.x, to.y));
    if a <= b {
        (a, b, sweep)
    } else {
        (b, a, -sweep)
    }
}

/// What the health checks find on a board, kept by the Project and brought up to date
/// from what each edit changed, so asking after an edit costs what the edit touched,
/// not the board. An edit of Tracks, Vias or Zones is applied object by object;
/// an edit of the rules, Nets, Layers or the Board Outline, which any finding can hang
/// on, works everything out again.
#[derive(Clone, Debug, Default)]
pub struct Health {
    zero_length: BTreeSet<Uuid>,
    micro: BTreeSet<Uuid>,
    tracks: Repeats<TrackKey>,
    vias: Repeats<ViaKey>,
    zero_area: BTreeSet<Uuid>,
}

impl Health {
    /// The health of `project`'s board, kept with the Project; `None` without a PCB
    /// Document.
    pub fn of(project: &Project) -> Option<Arc<Health>> {
        let pcb = project.pcb()?;
        Some(project.derived_carried(
            pcb.uuid,
            || Health::build(pcb),
            |old, since| {
                let mut health = Arc::unwrap_or_clone(old);
                if !health.apply(pcb, &since.changes) {
                    health = Health::build(pcb);
                }
                health
            },
        ))
    }

    /// The health of `pcb`, worked out over the whole board.
    pub fn build(pcb: &PcbDocument) -> Health {
        let mut health = Health::default();
        let mut limits = MicroLimits::default();
        for track in pcb.tracks() {
            health.add_track(pcb, &mut limits, track);
        }
        for via in pcb.vias() {
            health.vias.insert(via.uuid, via_key(pcb, via));
        }
        for zone in pcb.active_zones() {
            health.add_zone(pcb, zone);
        }
        health
    }

    /// Brings the health up to date with `changes`, committed to the board that `pcb` is
    /// now. False, having changed nothing that counts, when the changes touch what every
    /// finding hangs on: then [`build`](Self::build) it again.
    fn apply(&mut self, pcb: &PcbDocument, changes: &ChangeSet) -> bool {
        let mut tracks = BTreeSet::new();
        let mut vias = BTreeSet::new();
        let mut zones = BTreeSet::new();
        for (uuid, change) in changes.iter() {
            match change.after.as_ref().or(change.before.as_ref()) {
                Some(Object::Track(_)) => {
                    tracks.insert(*uuid);
                }
                Some(Object::Via(_)) => {
                    vias.insert(*uuid);
                }
                Some(Object::Zone(_)) => {
                    zones.insert(*uuid);
                }
                // Objects no health check reads.
                Some(
                    Object::FootprintInstance(_)
                    | Object::FootprintCopy(_)
                    | Object::FreePad(_)
                    | Object::PcbText(_)
                    | Object::PcbGraphic(_)
                    | Object::Dimension(_)
                    | Object::Keepout(_)
                    | Object::ZoneCutout(_)
                    | Object::TuningPattern(_)
                    | Object::Guide(_)
                    | Object::BoardGrid(_)
                    | Object::LocalGrid(_)
                    | Object::OutputOrigin(_)
                    | Object::Waiver(_),
                ) => {}
                _ => return false,
            }
        }
        let mut limits = MicroLimits::default();
        for uuid in tracks {
            self.zero_length.remove(&uuid);
            self.micro.remove(&uuid);
            self.tracks.remove(uuid);
            if let Some(track) = pcb.track(uuid) {
                self.add_track(pcb, &mut limits, track);
            }
        }
        for uuid in vias {
            self.vias.remove(uuid);
            if let Some(via) = pcb.via(uuid) {
                self.vias.insert(uuid, via_key(pcb, via));
            }
        }
        for uuid in zones {
            self.zero_area.remove(&uuid);
            if let Some(zone) = pcb.zone(uuid).filter(|z| !z.shelved) {
                self.add_zone(pcb, zone);
            }
        }
        true
    }

    fn add_track(&mut self, pcb: &PcbDocument, limits: &mut MicroLimits, track: &Track) {
        if zero_length(track).is_some() {
            self.zero_length.insert(track.uuid);
        }
        if micro_segment(pcb, limits, track).is_some() {
            self.micro.insert(track.uuid);
        }
        self.tracks.insert(track.uuid, track_key(track));
    }

    fn add_zone(&mut self, pcb: &PcbDocument, zone: &Zone) {
        if zero_area(pcb, zone).is_some() {
            self.zero_area.insert(zone.uuid);
        }
    }

    /// How many findings each health check has, in table order; checks that find
    /// nothing are left out.
    pub fn counts(&self) -> Vec<(DrcCheck, usize)> {
        [
            (DrcCheck::ZeroLengthTrack, self.zero_length.len()),
            (DrcCheck::MicroSegment, self.micro.len()),
            (
                DrcCheck::DuplicateCopper,
                self.tracks.duplicates().count() + self.vias.duplicates().count(),
            ),
            (DrcCheck::ZeroAreaZone, self.zero_area.len()),
        ]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .collect()
    }

    /// The findings, as [`findings`] gives them; `pcb` is the board this health is of.
    pub fn findings(&self, pcb: &PcbDocument) -> Vec<Finding> {
        let tracks = |set: &BTreeSet<Uuid>| -> Vec<&Track> {
            set.iter().filter_map(|u| pcb.track(*u)).collect()
        };
        let mut out: Vec<Finding> = (tracks(&self.zero_length).into_iter())
            .filter_map(zero_length)
            .collect();
        let mut limits = MicroLimits::default();
        out.extend(
            (tracks(&self.micro).into_iter()).filter_map(|t| micro_segment(pcb, &mut limits, t)),
        );
        let mut repeated: Vec<(Uuid, Uuid)> = self.tracks.duplicates().collect();
        repeated.sort_by_key(|(_, duplicate)| *duplicate);
        out.extend(
            (repeated.into_iter())
                .filter_map(|(first, d)| Some(duplicate_track(first, pcb.track(d)?))),
        );
        let mut repeated: Vec<(Uuid, Uuid)> = self.vias.duplicates().collect();
        repeated.sort_by_key(|(_, duplicate)| *duplicate);
        out.extend(
            (repeated.into_iter())
                .filter_map(|(first, d)| Some(duplicate_via(pcb, first, pcb.via(d)?))),
        );
        out.extend(
            (self.zero_area.iter())
                .filter_map(|u| pcb.zone(*u))
                .filter_map(|z| zero_area(pcb, z)),
        );
        out
    }
}

/// Objects by a key, with the keys more than one object shares.
#[derive(Clone, Debug)]
struct Repeats<K> {
    keys: BTreeMap<Uuid, K>,
    by_key: BTreeMap<K, BTreeSet<Uuid>>,
    /// The keys more than one object has.
    repeated: BTreeSet<K>,
}

impl<K> Default for Repeats<K> {
    fn default() -> Self {
        Repeats {
            keys: BTreeMap::new(),
            by_key: BTreeMap::new(),
            repeated: BTreeSet::new(),
        }
    }
}

impl<K: Ord + Clone> Repeats<K> {
    fn insert(&mut self, uuid: Uuid, key: K) {
        let same = self.by_key.entry(key.clone()).or_default();
        same.insert(uuid);
        if same.len() > 1 {
            self.repeated.insert(key.clone());
        }
        self.keys.insert(uuid, key);
    }

    fn remove(&mut self, uuid: Uuid) {
        let Some(key) = self.keys.remove(&uuid) else {
            return;
        };
        let Some(same) = self.by_key.get_mut(&key) else {
            return;
        };
        same.remove(&uuid);
        if same.len() < 2 {
            self.repeated.remove(&key);
        }
        if same.is_empty() {
            self.by_key.remove(&key);
        }
    }

    /// Each object that repeats an earlier one (by UUID), as `(earlier, repeat)`.
    fn duplicates(&self) -> impl Iterator<Item = (Uuid, Uuid)> + '_ {
        self.repeated.iter().flat_map(|key| {
            let same = &self.by_key[key];
            let first = *same.first().expect("a repeated key has objects");
            same.iter().skip(1).map(move |d| (first, *d))
        })
    }
}
