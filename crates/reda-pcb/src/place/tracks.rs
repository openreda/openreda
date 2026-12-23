//! Tracks when a Footprint moves:
//! which copper goes along
//! rigidly, and what the router does with the rest on release.
//!
//! - [`inside`]: the Track runs whose two ends both sit on moved Footprints.
//! - [`with_routing`]: those, and the relevant routing of one moved Footprint.
//! - [`broken`]: the carried copper that breaks a rule where it now stands.
//! - [`Carried::plan`]: the carried copper at its new place.
//! - [`settle`]: with the Footprints moved, the carried copper pushes existing Tracks out
//!   of its way, and every Track end the move detached is routed to its Pad's or Via's new
//!   place ([`reconnect`]). It gives the Tracks and Vias that change ([`Settled`]) and
//!   writes nothing.

mod reconnect;
mod runs;

use std::collections::BTreeMap;

use reda_model::geom::Point;
use reda_model::{InDocument, Object, PcbDocument, Project, Track, Uuid, Via};
use serde_json::{Value, json};

use crate::commands::placement::{Op, moved_copper};
use crate::copper::Copper;
use crate::drag::{Plan, TrackEnd};
use crate::route::{self, Smoothing, SmoothingOptions};

/// A Footprint that moves, and the ops that move it.
#[derive(Clone, Debug, PartialEq)]
pub struct Moving {
    pub footprint: Uuid,
    pub ops: Vec<Op>,
}

/// Copper that moves rigidly with a Footprint, by the same ops.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Carried {
    pub tracks: Vec<Uuid>,
    pub vias: Vec<Uuid>,
    pub ops: Vec<Op>,
}

impl Carried {
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.vias.is_empty()
    }

    /// Every Track and Via carried.
    pub fn objects(&self) -> Vec<Uuid> {
        self.tracks.iter().chain(&self.vias).copied().collect()
    }

    /// The copper at its new place on `pcb`.
    pub fn plan(&self, pcb: &PcbDocument) -> Plan {
        moved_copper(pcb, self)
    }

    fn drop_objects(&mut self, objects: &[Uuid]) {
        self.tracks.retain(|t| !objects.contains(t));
        self.vias.retain(|v| !objects.contains(v));
    }
}

/// The copper inside the moved selection: every Track run, Vias included, whose two ends
/// both sit on Pads of Footprints that move by the same ops. `objects` are the objects
/// that move already. Copper has no side to turn to, so a flip carries none.
pub fn inside(
    pcb: &PcbDocument,
    copper: &Copper,
    moving: &[Moving],
    objects: &[Uuid],
) -> Vec<Carried> {
    let mut groups: Vec<(&[Op], Vec<Uuid>)> = Vec::new();
    for m in moving {
        if m.ops.iter().any(|op| matches!(op, Op::Flip(_))) {
            continue;
        }
        match groups.iter_mut().find(|(ops, _)| *ops == m.ops) {
            Some((_, footprints)) => footprints.push(m.footprint),
            None => groups.push((&m.ops, vec![m.footprint])),
        }
    }
    let groups = groups.into_iter().map(|(ops, footprints)| {
        let mut carried = runs::between(pcb, copper, &footprints);
        carried.drop_objects(objects);
        carried.ops = ops.to_vec();
        carried
    });
    groups.filter(|c| !c.is_empty()).collect()
}

/// The copper [`inside`] the moved selection and the relevant routing of the moved
/// `footprint`, which goes along as if it
/// were part of it.
pub fn with_routing(
    pcb: &PcbDocument,
    copper: &Copper,
    moving: &[Moving],
    objects: &[Uuid],
    footprint: Uuid,
) -> Vec<Carried> {
    let mut out = inside(pcb, copper, moving, objects);
    let own = moving.iter().find(|m| m.footprint == footprint);
    let Some(own) = own.filter(|m| !m.ops.iter().any(|op| matches!(op, Op::Flip(_)))) else {
        return out;
    };
    let mut routing = runs::relevant(pcb, copper, footprint);
    routing.drop_objects(objects);
    for group in &out {
        routing.drop_objects(&group.objects());
    }
    if routing.is_empty() {
        return out;
    }
    match out.iter_mut().find(|c| c.ops == own.ops) {
        Some(group) => {
            group.tracks.extend(routing.tracks);
            group.vias.extend(routing.vias);
        }
        None => {
            routing.ops = own.ops.clone();
            out.push(routing);
        }
    }
    out
}

/// The Tracks and Vias of `objects` that break a rule where they are on `pcb`, whose
/// copper is `copper`: too close to other copper, a hole or an edge, or in a Keepout.
pub fn broken(pcb: &PcbDocument, copper: &Copper, objects: &[Uuid]) -> Vec<Uuid> {
    let mut limits = crate::drag::stop::Limits::of(pcb);
    let mut breaks = |uuid: &Uuid| {
        let plan = Plan {
            modified: pcb.track(*uuid).cloned().into_iter().collect(),
            vias: pcb.via(*uuid).cloned().into_iter().collect(),
            ..Plan::default()
        };
        !crate::drag::stop::hits_within(pcb, copper, &plan, &mut limits).is_empty()
    };
    objects.iter().copied().filter(|o| breaks(o)).collect()
}

/// A Track end a move detached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detached {
    pub track: Uuid,
    pub end: TrackEnd,
    pub layer: Uuid,
    pub net: Uuid,
    /// Where it is.
    pub at: Point,
    /// The Pad or Via it was on, and where on it now.
    pub from: crate::copper::Item,
    pub to: Point,
}

/// What [`settle`] does to the board's copper once the Footprints have moved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settled {
    /// Tracks that change: carried, pushed or reconnected.
    pub tracks: Vec<Track>,
    /// New Tracks, with UUIDs that stand for them until they are written.
    pub added: Vec<Track>,
    pub deleted: Vec<Uuid>,
    /// Carried and pushed Vias, at their new place.
    pub vias: Vec<Via>,
    /// The ends the router reconnected.
    pub reconnected: usize,
    /// The ends still detached.
    pub left: Vec<Detached>,
}

impl Settled {
    /// The Commands that write it, after those that move the Footprints.
    pub fn steps(&self) -> Vec<Value> {
        let point = |p: Point| json!({"x": p.x, "y": p.y});
        let mut out = Vec::new();
        if !self.deleted.is_empty() {
            out.push(json!({"id": "pcb.track.delete", "params": {"tracks": self.deleted}}));
        }
        for v in &self.vias {
            out.push(json!({"id": "pcb.via.set", "params": {
                "vias": [v.uuid], "at": point(v.at)}}));
        }
        for t in &self.tracks {
            let (from, to) = t.geometry.ends();
            let mut params = json!({"tracks": [t.uuid], "start": point(from), "end": point(to)});
            if let reda_model::TrackGeometry::Arc { sweep, .. } = t.geometry {
                params["sweep"] = json!(sweep.0);
            }
            out.push(json!({"id": "pcb.track.set", "params": params}));
        }
        for t in &self.added {
            let (from, to) = t.geometry.ends();
            let mut from = point(from);
            if let reda_model::TrackGeometry::Arc { sweep, .. } = t.geometry {
                from["sweep"] = json!(sweep.0);
            }
            out.push(json!({"id": "pcb.track.add", "params": {
                "net": t.net, "layer": t.layer, "width": t.width,
                "points": [from, point(to)]}}));
        }
        out
    }

    /// Whether nothing changes.
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
            && self.added.is_empty()
            && self.deleted.is_empty()
            && self.vias.is_empty()
    }
}

/// The board while it settles: a Project of its own, its copper kept current, and what
/// each Track and Via was before anything here touched it.
pub(crate) struct Scratch {
    project: Project,
    document: Uuid,
    pub copper: Copper,
    tracks: BTreeMap<Uuid, Option<Track>>,
    vias: BTreeMap<Uuid, Via>,
    ids: u128,
}

impl Scratch {
    /// `project`, whose copper is `copper`, with `moved` in place of the objects they are.
    fn new(project: &Project, copper: &Copper, moved: Vec<Object>) -> Option<Scratch> {
        let document = project.pcb()?.uuid;
        let mut scratch = Scratch {
            project: project.clone(),
            document,
            copper: copper.clone(),
            tracks: BTreeMap::new(),
            vias: BTreeMap::new(),
            ids: 0,
        };
        let mut tx = scratch.project.transaction();
        for object in moved {
            tx.replace(object).ok()?;
        }
        let changes = tx.commit().ok()?;
        scratch.copper.apply(scratch.project.pcb()?, &changes);
        Some(scratch)
    }

    pub fn pcb(&self) -> &PcbDocument {
        self.project.pcb().expect("made from a board")
    }

    /// A UUID no board object has: new Tracks get their own when they are written.
    pub fn new_id(&mut self) -> Uuid {
        self.ids += 1;
        Uuid::v4_from_bits(u128::MAX - self.ids)
    }

    /// Writes the Tracks and Vias of `plan`. `false`, and nothing written, where the board
    /// refuses them.
    pub fn write(&mut self, plan: &Plan) -> bool {
        let document = self.document;
        let was: Vec<(Uuid, Option<Track>)> = (plan.touched().into_iter())
            .chain(plan.created.iter().map(|t| t.uuid))
            .map(|u| (u, self.pcb().track(u).cloned()))
            .collect();
        let vias: Vec<Via> = (plan.vias.iter())
            .filter_map(|v| self.pcb().via(v.uuid).cloned())
            .collect();
        let mut tx = self.project.transaction();
        let written = (plan.modified.iter())
            .try_for_each(|t| tx.replace(Object::Track(InDocument::new(document, t.clone()))))
            .and_then(|()| {
                (plan.vias.iter())
                    .try_for_each(|v| tx.replace(Object::Via(InDocument::new(document, v.clone()))))
            })
            .and_then(|()| {
                (plan.created.iter()).try_for_each(|t| {
                    tx.insert(Object::Track(InDocument::new(document, t.clone())))
                })
            })
            .and_then(|()| (plan.deleted.iter()).try_for_each(|u| tx.remove(*u).map(|_| ())));
        if written.is_err() {
            return false;
        }
        let Ok(changes) = tx.commit() else {
            return false;
        };
        let pcb = self.project.pcb().expect("made from a board");
        self.copper.apply(pcb, &changes);
        for (uuid, track) in was {
            if !plan.vias.iter().any(|v| v.uuid == uuid) {
                self.tracks.entry(uuid).or_insert(track);
            }
        }
        for via in vias {
            self.vias.entry(via.uuid).or_insert(via);
        }
        true
    }

    /// What was written, against the board the scratch started from.
    fn settled(&self) -> Settled {
        let mut out = Settled::default();
        let pcb = self.pcb();
        for (uuid, was) in &self.tracks {
            match (was, pcb.track(*uuid)) {
                (Some(was), Some(now)) if was != now => out.tracks.push(now.clone()),
                (None, Some(now)) => out.added.push(now.clone()),
                (Some(_), None) => out.deleted.push(*uuid),
                _ => {}
            }
        }
        for (uuid, was) in &self.vias {
            out.vias
                .extend(pcb.via(*uuid).filter(|now| *now != was).cloned());
        }
        out
    }
}

/// Settles the copper of `project` (its copper `copper`) after a move that puts `moved` in
/// place of what they were: `footprints` moved or pushed, and `carried` goes along.
///
/// - **The carried copper** pushes the unlocked Tracks in its way; where that fails it
///   stays where it is dropped and nothing is pushed.
/// - **With `reconnect`,** each detached end is then routed to its Pad's or Via's new
///   place. An end with no path stays detached.
/// - **`smoothing`** says how both shape what they lay and push, and whether they push Vias.
///
/// `None` only where the board refuses the move itself.
pub fn settle(
    project: &Project,
    copper: &Copper,
    moved: Vec<Object>,
    footprints: &[Uuid],
    carried: &[Carried],
    smoothing: SmoothingOptions,
    reconnect: bool,
) -> Option<Settled> {
    let pcb = project.pcb()?;
    let mut scratch = Scratch::new(project, copper, moved)?;
    // One after another: groups that move by different ops are apart.
    for group in carried {
        let plan = group.plan(pcb);
        let held: Vec<Point> = (plan.modified.iter())
            .flat_map(|t| <[Point; 2]>::from(t.geometry.ends()))
            .collect();
        let rigid = SmoothingOptions {
            route: Smoothing::Off,
            ..smoothing
        };
        let push = route::push_drag(&scratch.copper, scratch.pcb(), &plan, &held, rigid, &[]);
        // Rigid: the push's own cleaning of the carried copper is left out.
        if !scratch.write(&plan) {
            return None;
        }
        let aside = reconnect::laid_aside(&mut scratch, &push.pushed.unwrap_or_default());
        scratch.write(&aside);
    }
    let ends = detached(pcb, copper, &scratch, footprints, carried);
    let (mut reconnected, mut left) = (0, ends);
    if reconnect {
        let mut limits = crate::drag::stop::Limits::of(scratch.pcb());
        let tried = left.len();
        left = reconnect::combs(&mut scratch, left, &mut limits);
        reconnected = tried - left.len();
        // An end in another's way moves off once it is reconnected, so those with no path
        // at first are tried again.
        loop {
            let tried = left.len();
            left.retain(|end| {
                let joined = reconnect::end(&mut scratch, end, smoothing, &mut limits);
                reconnected += usize::from(joined);
                !joined
            });
            if left.is_empty() || left.len() == tried {
                break;
            }
        }
    }
    Some(Settled {
        reconnected,
        left,
        ..scratch.settled()
    })
}

/// Where a point of the board before a move is after it.
type Place = Box<dyn Fn(Point) -> Point>;

/// The Track ends the move took off a Pad of `footprints` or off a carried Via, nearest
/// their new place first, then the foremost in the way they go; one of each set of ends that meet in one point, which one path
/// joins again (a Via on a Pad moves with it). `pcb` and
/// `copper` are the board before the move and `after` is after it.
fn detached(
    pcb: &PcbDocument,
    copper: &Copper,
    after: &Scratch,
    footprints: &[Uuid],
    carried: &[Carried],
) -> Vec<Detached> {
    use crate::copper::Item;
    let now = after.pcb();
    let gone: Vec<Uuid> = carried.iter().flat_map(Carried::objects).collect();
    let mut anchors: Vec<(Item, Place)> = Vec::new();
    for f in footprints {
        let (Some(was), Some(is)) = (pcb.footprint(*f), now.footprint(*f)) else {
            continue;
        };
        // A flip to the other side only detaches.
        if was.side != is.side {
            continue;
        }
        let (was_at, is_at) = (crate::placed::Frame::of(was), crate::placed::Frame::of(is));
        for pad in crate::placed::placed_pads(pcb, was) {
            let item = Item::Pad {
                footprint: *f,
                pad: pad.pad,
            };
            let centre = (copper.anchors(item).first().copied())
                .zip(after.copper.anchors(item).first().copied());
            anchors.push((
                item,
                Box::new(move |p| match centre {
                    Some((old, new)) if old == p => new,
                    _ => is_at.point(was_at.local(p)),
                }),
            ));
        }
    }
    for via in carried.iter().flat_map(|c| &c.vias) {
        if let Some(v) = now.via(*via) {
            let at = v.at;
            anchors.push((Item::Via { uuid: *via }, Box::new(move |_| at)));
        }
    }
    let mut out: Vec<Detached> = Vec::new();
    for (item, place) in anchors {
        let Some(net) = copper.net(item) else {
            continue;
        };
        for touching in copper.contacts(item) {
            let Item::Track { uuid } = touching else {
                continue;
            };
            let (Some(was), Some(is)) = (pcb.track(uuid), now.track(uuid)) else {
                continue;
            };
            if gone.contains(&uuid) || was.net != Some(net) {
                continue;
            }
            let (from, to) = was.geometry.ends();
            let (from_now, to_now) = is.geometry.ends();
            for (end, old, at) in [(TrackEnd::From, from, from_now), (TrackEnd::To, to, to_now)] {
                let on = |c: &Copper, p: Point| c.items_at(was.layer, p).contains(&item);
                if !on(copper, old) || on(&after.copper, at) {
                    continue;
                }
                let found = Detached {
                    track: uuid,
                    end,
                    layer: was.layer,
                    net,
                    at,
                    from: item,
                    to: place(old),
                };
                if !(out.iter()).any(|d| (d.layer, d.at) == (found.layer, at)) {
                    out.push(found);
                }
            }
        }
    }
    let far = |d: &Detached| {
        let by = d.to - d.at;
        (by.x.0 as f64).hypot(by.y.0 as f64)
    };
    // Of ends that go equally far, the foremost in the way they go is first: the others
    // then have the room it leaves.
    let ahead = |d: &Detached| {
        let by = d.to - d.at;
        i128::from(d.at.x.0) * i128::from(by.x.0) + i128::from(d.at.y.0) * i128::from(by.y.0)
    };
    out.sort_by(|a, b| {
        far(a)
            .total_cmp(&far(b))
            .then_with(|| ahead(b).cmp(&ahead(a)))
            .then_with(|| (a.track, a.at.x, a.at.y).cmp(&(b.track, b.at.x, b.at.y)))
    });
    out
}
