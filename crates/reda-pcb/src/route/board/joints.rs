//! The joints a push may move: an
//! unlocked Via, with the Tracks ending on it on every Layer, and a T-junction, a point
//! where Tracks of one Net meet on one Layer with nothing else there.
//!
//! - **A line ends at each joint.** A Track with a branch or a Via part way along it is cut
//!   there ([`RouteBoard::parts`]), so each side of the joint is a line of its own.
//! - **What fixes a joint:** a Pad (a Footprint's, a Free Pad) or a Plated Edge it is on, a
//!   Track on it that a push may not move (locked, a Tuning Pattern's, a pair's coupled
//!   stretch), a Track of its Net that touches a Via's land and is in no line ending there
//!   (it would come off), a locked Via, and another Via whose land touches but which is not in one
//!   stack with it. Vias of one stack go together.
//! - **The board place names it**, so the same joint has the same name on every click.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::geom::grown::{Prim, Shape};
use reda_model::geom::{Nm, Point};
use reda_model::{RuleField, RuleKind, Uuid};
use reda_router::{
    Budget, End, Item as RouterItem, ItemId, ItemShape, Joint, JointId, Layer, Line, OutOfSteps,
    Path,
};

use super::{Obj, RouteBoard};
use crate::copper::Item;
use crate::copper::shape::BoardShape as _;
use crate::route::smoothing::micro_segment;
use crate::route::{Pushed, PushedVia};
use crate::rules::largest;

/// How a joint is found: by a Via of it, or by its Layer and board place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Via(Uuid),
    Point(Uuid, Point),
}

/// A joint a push may move.
#[derive(Clone, Debug)]
struct Found {
    /// Where the board has it.
    board: Point,
    /// Where it is now, with the earlier clicks' pushes.
    now: Point,
    net: Option<Uuid>,
    vias: Vec<Uuid>,
    /// Each line with an end on it.
    lines: Vec<(usize, End)>,
}

/// The joints asked about so far.
#[derive(Default)]
pub(super) struct Joints {
    found: Vec<Found>,
    by: BTreeMap<Key, Option<usize>>,
    /// Whether the router was handed one to move.
    used: bool,
}

impl RouteBoard<'_> {
    /// Whether the router was handed a joint to move: a push that failed may do better with
    /// them fixed.
    pub(crate) fn moved_joints(&self) -> bool {
        self.joints.borrow().used
    }

    /// Whether a push may move Via `uuid`.
    pub(crate) fn moves_via(&self, uuid: Uuid) -> bool {
        self.joints_mode
            && matches!(
                self.joint_by(Key::Via(uuid), &mut Budget::new(u64::MAX)),
                Ok(Some(_))
            )
    }

    /// The joint the copper `item` belongs to: a Via's land or bore, or teardrops on it.
    pub(super) fn copper_joint(
        &self,
        item: ItemId,
        budget: &mut Budget,
    ) -> Result<Option<JointId>, OutOfSteps> {
        if !self.joints_mode {
            return Ok(None);
        }
        let key = match self.named(Some(item)).map(|n| n.obj) {
            Some(Obj::Copper(Item::Via { uuid }) | Obj::Bore(Item::Via { uuid })) => Key::Via(uuid),
            Some(Obj::Teardrops(track, end)) => {
                let Some(t) = self.pcb.track(track) else {
                    return Ok(None);
                };
                let (from, to) = t.geometry.ends();
                Key::Point(t.layer, if end { to } else { from })
            }
            _ => return Ok(None),
        };
        Ok(self.joint_by(key, budget)?.map(|j| JointId(j as u64)))
    }

    /// The joint `end` of the line, or end piece of one, that `line` names is on.
    pub(super) fn line_joint(
        &self,
        line: ItemId,
        end: End,
        budget: &mut Budget,
    ) -> Result<Option<JointId>, OutOfSteps> {
        if !self.joints_mode {
            return Ok(None);
        }
        let i = match self.named(Some(line)).map(|n| n.obj) {
            Some(Obj::Line(i)) => i,
            Some(obj @ Obj::Part(i, _)) if self.end_piece(i, end, budget)? == Some(obj) => i,
            _ => return Ok(None),
        };
        let (layer, at) = {
            let line = &self.lines.borrow()[i];
            (line.layer, end_of(&line.board, end))
        };
        Ok(self
            .joint_by(Key::Point(layer, at), budget)?
            .map(|j| JointId(j as u64)))
    }

    /// What the router moves for joint `id`.
    pub(super) fn joint_items(&self, id: JointId) -> Option<Joint> {
        let found = {
            let mut joints = self.joints.borrow_mut();
            joints.used = true;
            joints.found.get(id.0 as usize)?.clone()
        };
        let by = found.now - found.board;
        let mut copper = Vec::new();
        let mut with = Vec::new();
        for &uuid in &found.vias {
            let via = self.pcb.via(uuid)?;
            let (land, bore) = (
                (Obj::Copper(Item::Via { uuid }), via.net, RuleField::Value),
                (Obj::Bore(Item::Via { uuid }), via.net, RuleField::HoleVia),
            );
            let own = largest(self.pcb, RuleKind::Clearance, RuleField::HoleVia);
            for (on, diameter) in self.lands(uuid) {
                let layer = self.layer(on)?;
                if let Some(diameter) = diameter {
                    let at = found.now;
                    self.push(&mut copper, layer, land, ItemShape::Via { at, diameter });
                    // The bore's clearance is met wherever the land's is.
                    if own.0 <= (diameter.0 - via.hole.0) / 2 {
                        continue;
                    }
                }
                let shape = ItemShape::Pad(Shape::disc(found.now, via.hole));
                self.push(&mut copper, layer, bore, shape);
            }
            let named = |obj| self.ids.borrow().by_obj.get(&obj).map(|&i| ItemId(i));
            with.extend(named(land.0));
            with.extend(named(bore.0));
        }
        let mut lines = Vec::new();
        for &(i, end) in &found.lines {
            let (item, line) = self.end_line(i, end)?;
            for (track, at_end, drops) in self.line_teardrops(i, end) {
                let obj = (Obj::Teardrops(track, at_end), found.net, RuleField::Value);
                let drops = ItemShape::Pad(drops.shifted(by));
                self.push(&mut copper, line.layer, obj, drops);
            }
            lines.push((
                Line {
                    id: Some(item),
                    ..line
                },
                end,
            ));
        }
        // A line turns to the joint by 45° at the least, so a move no longer than a
        // micro-segment would leave one.
        let step = micro_segment(self.pcb, found.net) + Nm(SPARE);
        Some(Joint {
            at: found.now,
            copper,
            with,
            lines,
            step,
        })
    }

    /// The physical span of Via `uuid`: each Layer with its land's diameter there.
    fn lands(&self, uuid: Uuid) -> Vec<(Uuid, Option<Nm>)> {
        let Some(via) = self.pcb.via(uuid) else {
            return Vec::new();
        };
        let unused = self.copper.unused_lands();
        (self.pcb.span_layers(via.span).into_iter())
            .map(|layer| {
                let omitted = unused.contains(Item::Via { uuid }, layer);
                (layer, (!omitted).then(|| via.diameter_on(layer)))
            })
            .collect()
    }

    /// Names a Via an earlier click moved, where it is now, on `layer` (`on`).
    pub(super) fn name_moved_via(
        &self,
        out: &mut Vec<RouterItem>,
        layer: Layer,
        on: Uuid,
        moved: &Pushed,
    ) {
        let Some(via) = &moved.via else { return };
        let Some(&(_, land)) = via.lands.iter().find(|(l, _)| *l == on) else {
            return;
        };
        let (item, at) = (Item::Via { uuid: via.uuid }, moved.points[0]);
        if let Some(diameter) = land {
            let obj = (Obj::Copper(item), moved.net, RuleField::Value);
            self.push(out, layer, obj, ItemShape::Via { at, diameter });
        }
        let obj = (Obj::Bore(item), moved.net, RuleField::HoleVia);
        self.push(out, layer, obj, ItemShape::Pad(Shape::disc(at, via.hole)));
    }

    /// The teardrops `prims` of `track` by the end each is at (`true` for its end), where
    /// the joint there has them now.
    pub(super) fn teardrops_at(
        &self,
        track: Uuid,
        prims: Vec<Prim>,
        budget: &mut Budget,
    ) -> Result<Vec<(bool, Shape)>, OutOfSteps> {
        let Some(t) = self.pcb.track(track) else {
            return Ok(Vec::new());
        };
        let (from, to) = t.geometry.ends();
        let mut out = Vec::new();
        for (end, shape) in by_end(prims, from, to) {
            let key = Key::Point(t.layer, if end { to } else { from });
            let by = match self.joints_mode {
                true => self.joint_by(key, budget)?.map(|j| {
                    let found = &self.joints.borrow().found[j];
                    found.now - found.board
                }),
                false => None,
            };
            out.push((end, by.map_or(shape.clone(), |by| shape.shifted(by))));
        }
        Ok(out)
    }

    /// The teardrops at `end` of line `i` where the board has them, with their Track and
    /// which of its ends they are at.
    fn line_teardrops(&self, i: usize, end: End) -> Vec<(Uuid, bool, Shape)> {
        let line = self.lines.borrow()[i].clone();
        let at = end_of(&line.board, end);
        let probe = Shape::disc(at, line.width);
        let mut out = Vec::new();
        for (item, shape) in self.copper.pieces_in(line.layer, probe.envelope()) {
            let Item::Track { uuid } = item else { continue };
            if !line.tracks.contains(&uuid) && !line.cut.contains(&uuid) {
                continue;
            }
            let Some(t) = self.pcb.track(uuid) else {
                continue;
            };
            let (from, to) = t.geometry.ends();
            let (_, drops) = self.copper_shape(item, line.layer, shape);
            for (at_end, shape) in by_end(drops, from, to) {
                if at == if at_end { to } else { from } {
                    out.push((uuid, at_end, shape));
                }
            }
        }
        out
    }

    /// The joint `key` finds, worked out the first time it is asked for.
    fn joint_by(&self, key: Key, budget: &mut Budget) -> Result<Option<usize>, OutOfSteps> {
        if let Some(&found) = self.joints.borrow().by.get(&key) {
            return Ok(found);
        }
        let via = match key {
            Key::Via(uuid) => Some(uuid),
            Key::Point(layer, at) => {
                let (here, tests) = self.copper.items_at_and_tests(layer, at);
                budget.spend(tests)?;
                let net = self.net_of_end(layer, at);
                here.into_iter().find_map(|i| match i {
                    Item::Via { uuid } if self.copper.net(i) == net => Some(uuid),
                    _ => None,
                })
            }
        };
        let known = via.and_then(|uuid| self.joints.borrow().by.get(&Key::Via(uuid)).copied());
        let found = match (known, via, key) {
            (Some(_), ..) | (None, None, Key::Via(_)) => None,
            (None, Some(uuid), _) => self.via_joint(uuid, budget)?,
            (None, None, Key::Point(layer, at)) => self.junction(layer, at, budget)?,
        };
        let mut joints = self.joints.borrow_mut();
        let index = known.unwrap_or_else(|| {
            found.map(|f| {
                joints.found.push(f);
                joints.found.len() - 1
            })
        });
        if let Some(uuid) = via {
            joints.by.insert(Key::Via(uuid), index);
        }
        if let Some(i) = index {
            for uuid in joints.found[i].vias.clone() {
                joints.by.insert(Key::Via(uuid), index);
            }
        }
        joints.by.insert(key, index);
        Ok(index)
    }

    /// The Net of the Track with an end at `at` on `layer`.
    fn net_of_end(&self, layer: Uuid, at: Point) -> Option<Uuid> {
        (self.copper.items_at(layer, at).into_iter()).find_map(|i| match i {
            Item::Track { uuid } => {
                let t = self.pcb.track(uuid)?;
                let (a, b) = t.geometry.ends();
                (a == at || b == at).then_some(t.net).flatten()
            }
            _ => None,
        })
    }

    /// The joint of Via `uuid` and any Vias stacked with it, when a push may move it.
    fn via_joint(&self, uuid: Uuid, budget: &mut Budget) -> Result<Option<Found>, OutOfSteps> {
        let Some(first) = self.pcb.via(uuid) else {
            return Ok(None);
        };
        let (at, net) = (first.at, first.net);
        let mut vias = vec![uuid];
        let mut ends: BTreeSet<(Uuid, Point)> = BTreeSet::new();
        let mut tracks: BTreeSet<Uuid> = BTreeSet::new();
        let mut passing: Vec<Uuid> = Vec::new();
        let mut k = 0;
        while k < vias.len() {
            let uuid = vias[k];
            k += 1;
            let via = self.pcb.via(uuid).expect("a Via of the stack");
            if via.locked || self.ignore.contains(&uuid) || self.patterned.contains(&uuid) {
                return Ok(None);
            }
            for item in self.copper.contacts(Item::Via { uuid }) {
                budget.spend(1)?;
                // Copper of another Net here is a short; it is not joined to the Via.
                if net.is_none() || self.copper.net(item) != net {
                    continue;
                }
                match item {
                    Item::Via { uuid: other } => {
                        if self.pcb.via(other).is_none_or(|v| v.at != at) {
                            return Ok(None);
                        }
                        if !vias.contains(&other) {
                            vias.push(other);
                        }
                    }
                    Item::Track { uuid: track } => {
                        let Some(t) = self.pcb.track(track) else {
                            return Ok(None);
                        };
                        let land = Shape::disc(at, via.diameter_on(t.layer));
                        let (a, b) = t.geometry.ends();
                        let mut on: Vec<Point> =
                            [a, b].into_iter().filter(|&p| land.contains(p)).collect();
                        // A Track through the Via's centre is cut there.
                        if on.is_empty() && self.at_joint(track, at) {
                            on.push(at);
                        }
                        if on.is_empty() {
                            passing.push(track);
                            continue;
                        }
                        ends.extend(on.into_iter().map(|p| (t.layer, p)));
                        tracks.insert(track);
                    }
                    Item::Zone { .. } | Item::Text { .. } | Item::Graphic { .. } => {}
                    Item::Pad { .. } | Item::FreePad { .. } | Item::PlatedEdge { .. } => {
                        return Ok(None);
                    }
                }
            }
        }
        let Some(lines) = self.lines_at(&tracks, &ends, budget)? else {
            return Ok(None);
        };
        // A Track that only touches a land stays joined when its line ends on the Via.
        let on_a_line = |track: &Uuid| {
            let all = self.lines.borrow();
            (lines.iter())
                .any(|&(i, _)| all[i].tracks.contains(track) || all[i].cut.contains(track))
        };
        if !passing.iter().all(on_a_line) {
            return Ok(None);
        }
        let now = (self.moved_vias.iter())
            .find(|m| m.via.as_ref().is_some_and(|v| v.uuid == uuid))
            .map_or(at, |m| m.points[0]);
        Ok(Some(Found {
            board: at,
            now,
            net,
            vias,
            lines,
        }))
    }

    /// The T-junction at `at` on `layer`, when Tracks of one Net meet there and a push may
    /// move every one of them, with nothing else there.
    fn junction(
        &self,
        layer: Uuid,
        at: Point,
        budget: &mut Budget,
    ) -> Result<Option<Found>, OutOfSteps> {
        let Some(net) = self.net_of_end(layer, at) else {
            return Ok(None);
        };
        let mut tracks = BTreeSet::new();
        for item in self.copper.items_at(layer, at) {
            budget.spend(1)?;
            match item {
                Item::Zone { .. } | Item::Text { .. } | Item::Graphic { .. } => {}
                _ if self.copper.net(item) != Some(net) => {}
                Item::Track { uuid } => {
                    if self.at_joint(uuid, at) {
                        tracks.insert(uuid);
                    }
                }
                _ => return Ok(None),
            }
        }
        let ends = BTreeSet::from([(layer, at)]);
        let Some(lines) = self.lines_at(&tracks, &ends, budget)? else {
            return Ok(None);
        };
        // A free end is no joint: nothing there makes way for it.
        if lines.len() < 2 {
            return Ok(None);
        }
        let now = {
            let all = self.lines.borrow();
            let (i, end) = lines[0];
            end_of(&all[i].points, end)
        };
        Ok(Some(Found {
            board: at,
            now,
            net: Some(net),
            vias: Vec::new(),
            lines,
        }))
    }

    /// The lines of `tracks` with an end at one of `ends`; `None` where one of the Tracks
    /// is in no line a push may move, or its end there may not.
    fn lines_at(
        &self,
        tracks: &BTreeSet<Uuid>,
        ends: &BTreeSet<(Uuid, Point)>,
        budget: &mut Budget,
    ) -> Result<Option<Vec<(usize, End)>>, OutOfSteps> {
        let mut out: Vec<(usize, End)> = Vec::new();
        for &track in tracks {
            let mut met = false;
            for i in self.line_index(track, budget)? {
                for end in [End::Start, End::End] {
                    let here = {
                        let line = &self.lines.borrow()[i];
                        let own = line.tracks.contains(&track) || line.cut.contains(&track);
                        own && line.movable
                            && ends.contains(&(line.layer, end_of(&line.board, end)))
                    };
                    if !here {
                        continue;
                    }
                    met = true;
                    let Some(piece) = self.end_piece(i, end, budget)? else {
                        return Ok(None);
                    };
                    if matches!(piece, Obj::Part(..)) && self.piece_fixed(piece) {
                        return Ok(None);
                    }
                    if !out.contains(&(i, end)) {
                        out.push((i, end));
                    }
                }
            }
            if !met {
                return Ok(None);
            }
        }
        Ok(Some(out))
    }

    /// How line `i`'s piece at `end` is named: whole, or its own piece there; `None` where
    /// that end is a pair's coupled stretch.
    fn end_piece(
        &self,
        i: usize,
        end: End,
        budget: &mut Budget,
    ) -> Result<Option<Obj>, OutOfSteps> {
        Ok(match self.end_share(i, end, budget)? {
            None => Some(Obj::Line(i)),
            Some(Some((k, _))) => Some(Obj::Part(i, k)),
            Some(None) => None,
        })
    }

    /// Line `i`'s piece at `end` as the router's line, by its id.
    fn end_line(&self, i: usize, end: End) -> Option<(ItemId, Line)> {
        let share = self
            .end_share(i, end, &mut Budget::new(u64::MAX))
            .expect("an unlimited budget");
        let line = self.lines.borrow()[i].clone();
        let (obj, points) = match share {
            None => (Obj::Line(i), line.points),
            Some(Some((k, (from, to)))) => (Obj::Part(i, k), line.points[from..=to].to_vec()),
            Some(None) => return None,
        };
        let id = (self.ids.borrow_mut()).item(obj, line.net, RuleField::Value);
        let net = self.net(line.net);
        Some((
            id,
            Line {
                id: Some(id),
                net,
                layer: self.layer(line.layer)?,
                width: line.width,
                path: Path::through(&points),
            },
        ))
    }

    /// The Vias of the joints `moved` (each by how far) in their new places, and for each
    /// joint its board place and its lines.
    #[allow(clippy::type_complexity, reason = "one private hand-over")]
    pub(super) fn moved_vias_of(
        &self,
        moved: &[(JointId, Point)],
    ) -> (Vec<Pushed>, Vec<(Point, Vec<usize>)>) {
        let joints = self.joints.borrow();
        let (mut vias, mut lines) = (Vec::new(), Vec::new());
        for &(id, by) in moved {
            let found = &joints.found[id.0 as usize];
            lines.push((found.board, found.lines.iter().map(|(i, _)| *i).collect()));
            for &uuid in &found.vias {
                let Some(via) = self.pcb.via(uuid) else {
                    continue;
                };
                let lands = self.lands(uuid);
                let width = (lands.iter().filter_map(|(_, d)| *d).max()).unwrap_or(via.hole);
                vias.push(Pushed {
                    layer: via.span.from,
                    net: via.net,
                    width,
                    points: vec![found.now + by],
                    via: Some(PushedVia {
                        uuid,
                        hole: via.hole,
                        lands,
                    }),
                    board: vec![found.board],
                    joints: vec![found.board],
                    ..Pushed::default()
                });
            }
        }
        (vias, lines)
    }
}

/// What a joint's least step has over a micro-segment's length, in nanometres: more than
/// its lines' ends can lose to rounding.
const SPARE: i64 = 5;

fn end_of(points: &[Point], end: End) -> Point {
    match end {
        End::Start => points[0],
        End::End => points[points.len() - 1],
    }
}

/// `prims`, teardrops of a Track from `from` to `to`, by the end each is nearer.
fn by_end(prims: Vec<Prim>, from: Point, to: Point) -> Vec<(bool, Shape)> {
    let mut at = [Vec::new(), Vec::new()];
    for prim in prims {
        let shape = Shape {
            prims: vec![prim.clone()],
        };
        let near = |p: Point| shape.distance(&Shape::disc(p, Nm::ZERO));
        at[usize::from(near(to) < near(from))].push(prim);
    }
    let [start, end] = at;
    [(false, start), (true, end)]
        .into_iter()
        .filter(|(_, prims)| !prims.is_empty())
        .map(|(end, prims)| (end, Shape { prims }))
        .collect()
}
