//! The router's view of the board: [`RouteBoard`] implements `reda-router`'s [`Board`]
//! trait over the Copper index, so the router has no index of its own.
//!
//! It names what the Track Tool obeys, with the same rules DRC uses: other-Net copper and
//! plated bores at the clearance rules, the Board Outline, Board Cutouts and non-plated
//! holes at `edge_clearance`, Keepouts that restrict the copper at their clearance (one
//! with cutouts as an area with holes), and the Net Tie rule. Copper of the route's own Net
//! is no obstacle. Zone fills are no obstacle either: they refill round new copper after
//! the route ends, as in KiCad.
//!
//! The router sees only opaque ids. Board objects are numbered as they are first handed
//! over, so the numbering depends only on what was asked, and the same request always
//! gives the same ids.
//!
//! [`Laid`] lays the route's overlay over the Copper index as a small list of removed and
//! added items, what the route holds and the board does not have yet: the neighbours
//! earlier clicks pushed (every level of the overlay: their Tracks removed, their lines
//! added where they went) and the route's own placed copper. For a push it also names each
//! movable Track as its whole line, from joint to joint, so the router pushes the line and
//! keeps both its ends (`reda_router::Board::is_fixed`), but where the Via or T-junction one
//! is on makes way with it ([`joints`]).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use reda_model::geom::grown::{Prim, Shape};
use reda_model::geom::{Bounds, Millideg, Nm, Point, Vertex};
use reda_model::{
    KeepoutShape, PcbDocument, Restriction, RuleField, RuleKind, TrackGeometry, Uuid,
};
use reda_router::board::read_steps;
use reda_router::{
    Board, Budget, End, Item as RouterItem, ItemId, ItemShape, Joint, JointId, Layer, NetId,
    OutOfSteps, Path, Piece,
};
use rstar::AABB;

use crate::copper::shape::{BoardShape as _, P, arc_points};
use crate::copper::ties::Ties;
use crate::copper::{Copper, Item};
use crate::route::bends::{self, Bend};
use crate::route::{Pushed, tally::Tally};
use crate::rules::place::Place;
use crate::rules::{largest, net_rules};
use crate::zone::poly;

mod bodies;
mod joints;

/// A board object the router has been handed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Obj {
    /// A piece of copper in the index.
    Copper(Item),
    /// The teardrop copper a Track carries beyond its own segment, at its start (`false`)
    /// or its end.
    Teardrops(Uuid, bool),
    /// The bore of a plated hole.
    Bore(Item),
    /// A non-plated hole, by its place in the Copper index's list.
    Hole(usize),
    Keepout(Uuid),
    /// One segment of the Board Outline, by the index of its first corner.
    Outline(Uuid, usize),
    Cutout(Uuid),
    /// A line of Tracks from joint to joint, by its place in the board's list.
    Line(usize),
    /// A piece of the route's own placed copper, by its place in the overlay.
    Placed(usize),
    /// Piece `.1` of line `.0`, named in pieces where it runs coupled ([`bodies`]).
    Part(usize, usize),
    /// A coupled stretch of two lines as one body ([`bodies`]).
    Body(usize),
}

/// What the router sees laid over the Copper index for one route: the removed and added
/// items.
#[derive(Clone, Default)]
pub(crate) struct Laid<'a> {
    /// Name each movable Track as its whole line, for a push. Every other Track is then
    /// fixed.
    pub lines: bool,
    /// With `lines`, name the joints a push may move: unlocked Vias and T-junctions
    /// (`pcb.route.push_vias`).
    pub joints: bool,
    /// The neighbours earlier clicks pushed, the board plus every level of the overlay:
    /// their Tracks are removed and their lines added where they went.
    pub moved: &'a [Pushed],
    /// The route's own placed copper, which is not on the board yet: `(layer, net,
    /// shape)`.
    pub placed: Vec<(Uuid, Option<Uuid>, Shape)>,
    /// For the body of a Differential Pair or a Bundle, its Net and the other Nets it
    /// stands for: their copper is no obstacle to the body either
    /// ([`Request::partners`](super::Request)). Empty for any other route.
    pub pair: Vec<Uuid>,
}

/// The Nets of the body a request routes, if it routes one: its Net, then its partners.
pub(crate) fn pair_of(r: &super::Request) -> Vec<Uuid> {
    match r.net {
        Some(net) if !r.partners.is_empty() => std::iter::once(net)
            .chain(r.partners.iter().copied())
            .collect(),
        _ => Vec::new(),
    }
}

/// A line of Tracks the board named: joined end to end at plain two-way joints, on one
/// Layer, Net and width.
#[derive(Clone, Debug)]
pub(crate) struct BoardLine {
    pub tracks: Vec<Uuid>,
    /// The Tracks it has only a part of ([`Pushed::cut`]).
    pub cut: Vec<Uuid>,
    /// Its corners on the board; an earlier click may have pushed it since.
    pub board: Vec<Point>,
    /// The arcs that round those.
    pub board_bends: Vec<Bend>,
    /// The joints earlier clicks moved it with ([`Pushed::joints`]).
    pub joints: Vec<Point>,
    pub layer: Uuid,
    pub net: Option<Uuid>,
    pub width: Nm,
    /// Its corners now: where the board has them, or where an earlier click pushed them.
    pub points: Vec<Point>,
    /// The arcs that round those.
    pub bends: Vec<Bend>,
    /// Whether a push may move it.
    pub movable: bool,
}

impl BoardLine {
    /// Its copper now, arcs and all, as the router measures it.
    fn path(&self) -> Path {
        if self.bends.is_empty() {
            return Path::through(&self.points);
        }
        Path {
            start: self.points[0],
            pieces: (bends::pieces(&self.points, &self.bends).iter())
                .map(|g| match *g {
                    TrackGeometry::Line { to, .. } => Piece::Line { to },
                    TrackGeometry::Arc { to, sweep, .. } => Piece::Arc { to, sweep },
                })
                .collect(),
        }
    }

    /// Whether its Tracks on the board take in one that runs from `a` to `b`, or back.
    fn holds(&self, (a, b): (Point, Point)) -> bool {
        (bends::pieces(&self.board, &self.board_bends).iter())
            .any(|g| g.ends() == (a, b) || g.ends() == (b, a))
    }

    /// Whether it is the same line on the board as `other`, either way round.
    fn is(&self, other: &BoardLine) -> bool {
        let of = |l: &BoardLine| bends::pieces(&l.board, &l.board_bends);
        let (mine, theirs) = (of(self), of(other));
        self.layer == other.layer
            && (mine == theirs || (mine.iter().rev().map(bends::reversed)).eq(theirs))
    }

    /// [`Pushed::key`] of the line once it is pushed.
    pub(crate) fn key(&self) -> (Uuid, Option<Point>) {
        match self.tracks.first() {
            Some(&track) => (track, None),
            None => (
                self.cut.first().copied().unwrap_or_default(),
                self.board.first().copied(),
            ),
        }
    }
}

/// What the board knows about an object it named.
#[derive(Clone, Copy, Debug)]
struct Named {
    obj: Obj,
    net: Option<Uuid>,
    /// The clearance field of a bore.
    field: RuleField,
}

/// Board UUIDs and objects numbered for the router, in the order they were first named.
#[derive(Default)]
struct Ids {
    named: Vec<Named>,
    by_obj: BTreeMap<Obj, u64>,
    nets: Vec<Uuid>,
}

impl Ids {
    fn item(&mut self, obj: Obj, net: Option<Uuid>, field: RuleField) -> ItemId {
        let next = self.named.len() as u64;
        let id = *self.by_obj.entry(obj).or_insert(next);
        if id == next {
            self.named.push(Named { obj, net, field });
        }
        ItemId(id)
    }

    fn net(&mut self, net: Uuid) -> NetId {
        match self.nets.iter().position(|&n| n == net) {
            Some(i) => NetId(i as u64),
            None => {
                self.nets.push(net);
                NetId(self.nets.len() as u64 - 1)
            }
        }
    }
}

/// A Board Outline or Board Cutout as the router measures it.
struct Contour {
    uuid: Uuid,
    corners: Vec<Point>,
    keeps_inside: bool,
}

/// The board as the router sees it for one route: the Copper index and the board's rules.
pub(crate) struct RouteBoard<'a> {
    copper: &'a Copper,
    pcb: &'a PcbDocument,
    /// Objects left out, such as the copper a no-Net route started on.
    ignore: &'a [Uuid],
    /// How far past an item's box copper can still be too close to it.
    reach: i64,
    ties: Ties,
    contours: Vec<Contour>,
    ids: RefCell<Ids>,
    lines_mode: bool,
    joints_mode: bool,
    placed: Vec<(Uuid, Option<Uuid>, Shape)>,
    pair: Vec<Uuid>,
    /// The Tracks the overlay moved, hidden from the index.
    hidden: BTreeSet<Uuid>,
    /// Every Tuning Pattern's segments: a pattern is a fixed obstacle, pushed by nothing.
    patterned: BTreeSet<Uuid>,
    /// The lines named so far; the overlay's moved lines come first.
    lines: RefCell<Vec<BoardLine>>,
    /// The lines each Track is part of, one for each part of a Track cut along its way.
    /// Empty for a Track named on its own.
    line_of: RefCell<BTreeMap<Uuid, Vec<usize>>>,
    moved_lines: usize,
    coupled: RefCell<bodies::Coupled>,
    joints: RefCell<joints::Joints>,
    /// The Vias earlier clicks moved.
    moved_vias: Vec<Pushed>,
    /// The Rule Areas some clearance record names: between copper near them, the
    /// clearance is the one where the two face each other.
    areas: std::sync::Arc<crate::rules::place::Areas>,
}

impl<'a> RouteBoard<'a> {
    /// The board for one route, with `overlay` laid over the Copper index.
    pub(crate) fn with(
        copper: &'a Copper,
        pcb: &'a PcbDocument,
        ignore: &'a [Uuid],
        overlay: Laid<'_>,
    ) -> Self {
        let reach = reach(pcb);
        let contours = crate::drc::edge::Edge::all(pcb)
            .into_iter()
            .map(|e| Contour {
                uuid: e.uuid,
                corners: e.corners().iter().map(|&c| point(c)).collect(),
                keeps_inside: e.keeps_inside,
            })
            .collect();
        let mut lines = Vec::new();
        let mut line_of: BTreeMap<Uuid, Vec<usize>> = BTreeMap::new();
        for moved in overlay.moved.iter().filter(|m| m.via.is_none()) {
            let all: BTreeSet<Uuid> = moved.tracks.iter().chain(&moved.cut).copied().collect();
            for t in all {
                line_of.entry(t).or_default().push(lines.len());
            }
            lines.push(BoardLine {
                tracks: moved.tracks.clone(),
                cut: moved.cut.clone(),
                board: crate::route::smoothing::board_points(pcb, moved)
                    .unwrap_or_else(|| moved.points.clone()),
                board_bends: moved.board_bends.clone(),
                joints: moved.joints.clone(),
                layer: moved.layer,
                net: moved.net,
                width: moved.width,
                points: moved.points.clone(),
                bends: moved.bends.clone(),
                movable: moved.cut.is_empty()
                    || !joins_itself(&bends::pieces(&moved.board, &moved.board_bends)),
            });
        }
        let patterned = pcb
            .tuning_patterns()
            .flat_map(|p| p.all_segments().copied())
            .collect();
        RouteBoard {
            copper,
            pcb,
            ignore,
            patterned,
            reach: reach.0,
            ties: Ties::of(pcb),
            contours,
            ids: RefCell::default(),
            lines_mode: overlay.lines,
            joints_mode: overlay.lines && overlay.joints,
            placed: overlay.placed,
            pair: overlay.pair,
            hidden: overlay.moved.iter().flat_map(Pushed::objects).collect(),
            moved_lines: lines.len(),
            joints: RefCell::default(),
            moved_vias: (overlay.moved.iter())
                .filter(|m| m.via.is_some())
                .cloned()
                .collect(),
            lines: RefCell::new(lines),
            line_of: RefCell::new(line_of),
            coupled: RefCell::default(),
            areas: crate::rules::place::Areas::named_by_cached(
                pcb,
                &[RuleKind::Clearance, RuleKind::DiffPair],
            ),
        }
    }

    /// The copper clearance between `a` on `net` and `b` on `other` on `layer`: the one
    /// for where they face each other, inside the Rule Areas both closest points are in
    /// (pushing uses the values for where the
    /// copper is).
    fn copper_clearance(
        &self,
        (a, net): (&RouterItem, Option<Uuid>),
        (b, other): (&RouterItem, Option<Uuid>),
        layer: Uuid,
    ) -> Nm {
        let outside =
            || crate::rules::clearance_at(self.pcb, net, other, Place { layer, areas: &[] });
        if self.areas.is_empty() {
            return outside();
        }
        let (Some(sa), Some(sb)) = (copper_of(a), copper_of(b)) else {
            return outside();
        };
        if !self.areas.near(sa.bounds(), self.reach) || !self.areas.near(sb.bounds(), self.reach) {
            return outside();
        }
        let [pa, pb] = sa.closest_points(&sb);
        let shared = crate::rules::place::common(&self.areas.at(pa), &self.areas.at(pb));
        crate::rules::clearance_at(
            self.pcb,
            net,
            other,
            Place {
                layer,
                areas: &shared,
            },
        )
    }

    /// The clearance copper on `net` keeps from a bore on `bored`, by the bore's `field`:
    /// the one inside the Rule Areas that both the bore's centre and the copper's point
    /// nearest it are in.
    fn bore_clearance(
        &self,
        (copper, net): (&RouterItem, Option<Uuid>),
        (bore, bored): (&RouterItem, Option<Uuid>),
        layer: Uuid,
        field: RuleField,
    ) -> Nm {
        let shared = || {
            if self.areas.is_empty() {
                return Vec::new();
            }
            let (Some(copper), Some(bore)) = (copper_of(copper), copper_of(bore)) else {
                return Vec::new();
            };
            let (lo, hi) = bore.bounds();
            let centre = Point::new(
                Nm(lo[0] + (hi[0] - lo[0]) / 2),
                Nm(lo[1] + (hi[1] - lo[1]) / 2),
            );
            let inside = self.areas.at(centre);
            if inside.is_empty() {
                return inside;
            }
            let [nearest, _] = copper.closest_points(&bore);
            crate::rules::place::common(&inside, &self.areas.at(nearest))
        };
        let areas = &shared();
        crate::rules::bore_clearance(self.pcb, net, bored, Place { layer, areas }, field)
    }

    /// How many lines the overlay moved: the first in the list.
    fn hidden_lines(&self) -> usize {
        self.moved_lines
    }

    /// Hands the router line `i` as one Track item, in its present shape.
    fn push_line(&self, out: &mut Vec<RouterItem>, layer: Layer, i: usize) {
        let line = self.lines.borrow()[i].clone();
        let shape = ItemShape::Track {
            path: line.path(),
            width: line.width,
        };
        self.push(
            out,
            layer,
            (Obj::Line(i), line.net, RuleField::Value),
            shape,
        );
    }

    /// The line the router's item `id` names, if it names one.
    pub(crate) fn line(&self, id: ItemId) -> Option<BoardLine> {
        match self.named(Some(id))?.obj {
            Obj::Line(i) => self.lines.borrow().get(i).cloned(),
            _ => None,
        }
    }

    /// The line `track` belongs to: one the overlay moved, or with lines named, the
    /// movable line through it. `None` names the Track on its own. Following a line from
    /// joint to joint comes out of `budget`, as it goes.
    fn line_index(&self, track: Uuid, budget: &mut Budget) -> Result<Vec<usize>, OutOfSteps> {
        if let Some(found) = self.line_of.borrow().get(&track) {
            return Ok(found.clone());
        }
        let mut found = Vec::new();
        if self.lines_mode {
            let parts = self.parts(track, budget)?;
            for k in 0..parts.len() {
                // A part a line of the same Track holds already, as a loop would.
                let named = found
                    .iter()
                    .any(|&i: &usize| self.lines.borrow()[i].holds(parts[k].ends()));
                if named {
                    continue;
                }
                let Some(line) = self.chain(track, &parts, k, budget)? else {
                    continue;
                };
                // Another Track of the line may have named it.
                let known = {
                    let lines = self.lines.borrow();
                    (0..lines.len()).find(|&i| lines[i].is(&line))
                };
                found.push(known.unwrap_or_else(|| {
                    let mut lines = self.lines.borrow_mut();
                    lines.push(line);
                    lines.len() - 1
                }));
            }
        }
        let mut line_of = self.line_of.borrow_mut();
        // A line of whole Tracks is known by each; a cut Track is asked about itself, as its
        // other parts are lines of their own.
        if let [i] = found[..] {
            let line = &self.lines.borrow()[i];
            for t in line.tracks.iter().filter(|t| !line.cut.contains(t)) {
                line_of.insert(*t, vec![i]);
            }
        }
        line_of.insert(track, found.clone());
        Ok(found)
    }

    /// The parts of `track`, from its start to its end: cut wherever a Track of
    /// its Net ends on it or a Via of its Net is centred on it part way along, as a joint
    /// is there. Empty for a Track no push may move. The tests come out of `budget`.
    fn parts(&self, track: Uuid, budget: &mut Budget) -> Result<Vec<TrackGeometry>, OutOfSteps> {
        let Some(whole) = self.pushable(track) else {
            return Ok(Vec::new());
        };
        let (from, to) = whole.ends();
        let t = self.pcb.track(track).expect("a pushable Track");
        let mut cuts: Vec<Point> = Vec::new();
        let mut tests = 0;
        for item in self.copper.contacts(Item::Track { uuid: track }) {
            tests += 1;
            if t.net.is_none() || self.copper.net(item) != t.net {
                continue;
            }
            let ends: Vec<Point> = match item {
                Item::Track { uuid } => self
                    .pcb
                    .track(uuid)
                    .filter(|o| o.layer == t.layer)
                    .map(|o| o.geometry.ends())
                    .map_or(Vec::new(), |(a, b)| vec![a, b]),
                Item::Via { uuid } => self.pcb.via(uuid).map_or(Vec::new(), |v| vec![v.at]),
                _ => continue,
            };
            for &at in &ends {
                if at == from || at == to || cuts.contains(&at) || !self.at_joint(track, at) {
                    continue;
                }
                // The next Track of its own line, turning straight back along it: the line
                // ends on itself and is not pushed ([`chain`](Self::chain)).
                if let Some(&corner) = ends.iter().find(|&&p| p == from || p == to)
                    && whole.arc().is_none()
                    && self.joined(track, corner, budget)?.map(|(_, far)| far) == Some(at)
                {
                    continue;
                }
                cuts.push(at);
            }
        }
        budget.spend_boxes(tests)?;
        let along = |p: Point| {
            i128::from(p.x.0 - from.x.0) * i128::from(to.x.0 - from.x.0)
                + i128::from(p.y.0 - from.y.0) * i128::from(to.y.0 - from.y.0)
        };
        if whole.arc().is_some() {
            cuts.sort_by(|&p, &q| whole.fraction_at(p).total_cmp(&whole.fraction_at(q)));
        } else {
            cuts.sort_by_key(|&p| along(p));
        }
        if cuts.is_empty() {
            return Ok(vec![whole]);
        }
        let points: Vec<Point> = std::iter::once(from).chain(cuts).chain([to]).collect();
        Ok((points.windows(2))
            .map(|w| crate::arc_track::part(&whole, w[0], w[1]))
            .collect())
    }

    /// `track`'s geometry, if a push may move it: unlocked, and no Tuning Pattern's. An Arc
    /// Track of a Differential Pair's Net stays fixed, as a coupled stretch is made of
    /// straight Tracks ([`bodies`]).
    fn pushable(&self, track: Uuid) -> Option<TrackGeometry> {
        let t = self.pcb.track(track)?;
        let in_pair = || {
            t.net
                .is_some_and(|net| self.pcb.diff_pair_of_net(net).is_some())
        };
        (!t.locked
            && !self.ignore.contains(&track)
            && !self.patterned.contains(&track)
            && (t.geometry.arc().is_none() || !in_pair()))
        .then_some(t.geometry)
    }

    /// The Track joined to `track` at `at` by a plain two-way joint: the only other copper
    /// there is one movable Track of the same Net and width with an end at `at`. A Track
    /// counts at the joint when it ends there or its centreline runs through it (a
    /// T-junction); one whose copper only overlaps the point, as a short segment's
    /// neighbour but one does, is no part of the joint. Each test made comes out of
    /// `budget`: the index's, and one for each item found at `at`.
    fn joined(
        &self,
        track: Uuid,
        at: Point,
        budget: &mut Budget,
    ) -> Result<Option<(Uuid, Point)>, OutOfSteps> {
        let Some(t) = self.pcb.track(track) else {
            return Ok(None);
        };
        let (here, tests) = self.copper.items_at_and_tests(t.layer, at);
        budget.spend(tests + here.len() as u64)?;
        Ok(self.joint(track, t, at, here))
    }

    /// The Track [`joined`](Self::joined) finds among the copper `here` at `at`.
    fn joint(
        &self,
        track: Uuid,
        t: &reda_model::Track,
        at: Point,
        here: Vec<Item>,
    ) -> Option<(Uuid, Point)> {
        let others: Vec<Item> = here
            .into_iter()
            .filter(|i| {
                *i != Item::Track { uuid: track }
                    && !i.is_artwork()
                    && !matches!(i, Item::Zone { .. })
                    && match i {
                        Item::Track { uuid } => self.at_joint(*uuid, at),
                        _ => true,
                    }
            })
            .collect();
        let [Item::Track { uuid: next }] = others[..] else {
            return None;
        };
        let n = self.pcb.track(next)?;
        let (from, to) = self.pushable(next)?.ends();
        if n.net != t.net || n.width != t.width {
            return None;
        }
        if from == at {
            Some((next, to))
        } else if to == at {
            Some((next, from))
        } else {
            None
        }
    }

    /// Whether Track `track` ends at `at` or its centreline runs through it
    /// ([`at_joint`]).
    fn at_joint(&self, track: Uuid, at: Point) -> bool {
        at_joint(self.pcb, track, at)
    }

    /// The movable line through part `k` of `track`'s `parts`, followed both ways to its
    /// joints. Each test made comes out of `budget` as it goes.
    fn chain(
        &self,
        track: Uuid,
        parts: &[TrackGeometry],
        k: usize,
        budget: &mut Budget,
    ) -> Result<Option<BoardLine>, OutOfSteps> {
        let Some(t) = self.pcb.track(track) else {
            return Ok(None);
        };
        let (from, to) = parts[k].ends();
        // The Tracks the line has a part of, and those whose first part is not in it.
        let mut cut: Vec<Uuid> = Vec::new();
        let mut rest: Vec<Uuid> = Vec::new();
        if parts.len() > 1 {
            cut.push(track);
            if k > 0 {
                rest.push(track);
            }
        }
        let mut seen = BTreeSet::from([track]);
        let mut follow = |mut at: Point, mut current: Uuid, on: bool, budget: &mut Budget| {
            let mut out = Vec::new();
            let mut on = on;
            while on && let Some((next, _)) = self.joined(current, at, budget)? {
                if !seen.insert(next) {
                    break;
                }
                let parts = self.parts(next, budget)?;
                let whole = parts.len() == 1;
                let (first, last) = (parts[0], parts[parts.len() - 1]);
                // Its part from here, to its far end or where it is cut first.
                let part = if first.ends().0 == at {
                    first
                } else {
                    bends::reversed(&last)
                };
                let far = part.ends().1;
                if !whole {
                    cut.push(next);
                    if first.ends().0 != at {
                        rest.push(next);
                    }
                }
                on = whole;
                out.push((next, part));
                current = next;
                at = far;
            }
            Ok(out)
        };
        let ahead = follow(to, track, k + 1 == parts.len(), budget)?;
        let behind = follow(from, track, k == 0, budget)?;
        let mut tracks: Vec<Uuid> = behind.iter().rev().map(|(t, _)| *t).collect();
        let mut laid: Vec<TrackGeometry> = (behind.iter().rev())
            .map(|(_, g)| bends::reversed(g))
            .collect();
        tracks.push(track);
        laid.push(parts[k]);
        for (t, g) in ahead {
            tracks.push(t);
            laid.push(g);
        }
        let (points, bends) = self.corners((t.layer, t.width, t.net), &laid, budget)?;
        // An end on the line's own body would come off it when the body moves: a line
        // that turns straight back to end on itself, or a ring, whose ends meet (a push
        // from a point back to it could shrink it to nothing). No line to push. Where it
        // has the rest of a Track that a line beside it has a part of, it is still a line,
        // one that stays, so that part is written with the Track.
        budget.spend(2 * tracks.len() as u64)?;
        let joins_itself = joins_itself(&laid);
        if joins_itself && cut.is_empty() {
            return Ok(None);
        }
        tracks.retain(|t| !rest.contains(t));
        Ok(Some(BoardLine {
            tracks,
            cut,
            board: points.clone(),
            board_bends: bends.clone(),
            joints: Vec::new(),
            layer: t.layer,
            net: t.net,
            width: t.width,
            points,
            bends,
            movable: !joins_itself,
        }))
    }

    /// The corners and arcs of the line whose Tracks `(layer, width, net)` are `laid`. An arc
    /// has a corner for each quarter turn, or where the copper at such a corner would lie
    /// too close to the board's, for each eighth or sixteenth. The checks come out of
    /// `budget`.
    fn corners(
        &self,
        track: (Uuid, Nm, Option<Uuid>),
        laid: &[TrackGeometry],
        budget: &mut Budget,
    ) -> Result<(Vec<Point>, Vec<Bend>), OutOfSteps> {
        use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, FRAC_PI_8};
        let hidden: Vec<Uuid> = self.hidden.iter().chain(self.ignore).copied().collect();
        for step in [FRAC_PI_2, FRAC_PI_4] {
            let (points, bends) = bends::corners(laid, step);
            let tally = Tally::default();
            let clear = bends.iter().all(|b| {
                let (from, to) = b.arc.ends();
                let round: Vec<Point> = std::iter::once(from)
                    .chain(points[b.first..=b.last].iter().copied())
                    .chain([to])
                    .collect();
                round.windows(2).all(|w| {
                    w[0] == w[1]
                        || crate::route::check(
                            self.copper,
                            self.pcb,
                            track,
                            &hidden,
                            w[0],
                            w[1],
                            &tally,
                        )
                        .is_empty()
                })
            });
            tally.pay(budget)?;
            if clear {
                return Ok((points, bends));
            }
        }
        Ok(bends::corners(laid, FRAC_PI_8))
    }

    /// The router's Layer for a copper Layer of the board.
    pub(crate) fn layer(&self, layer: Uuid) -> Option<Layer> {
        let n = self.pcb.copper_number(layer)?;
        Some(Layer(u16::try_from(n - 1).ok()?))
    }

    fn layer_uuid(&self, layer: Layer) -> Option<Uuid> {
        self.pcb
            .copper_layers()
            .nth(usize::from(layer.0))
            .map(|l| l.uuid)
    }

    /// The router's id for a Net.
    pub(crate) fn net(&self, net: Option<Uuid>) -> Option<NetId> {
        net.map(|n| self.ids.borrow_mut().net(n))
    }

    fn net_uuid(&self, net: Option<NetId>) -> Option<Uuid> {
        let ids = self.ids.borrow();
        net.and_then(|n| ids.nets.get(n.0 as usize).copied())
    }

    fn named(&self, id: Option<ItemId>) -> Option<Named> {
        id.and_then(|i| self.ids.borrow().named.get(i.0 as usize).copied())
    }

    fn push(
        &self,
        out: &mut Vec<RouterItem>,
        layer: Layer,
        (obj, net, field): (Obj, Option<Uuid>, RuleField),
        shape: ItemShape,
    ) {
        let id = self.ids.borrow_mut().item(obj, net, field);
        out.push(RouterItem {
            id: Some(id),
            net: self.net(net),
            layer,
            shape,
        });
    }

    /// The router's shape for a piece of copper, and the teardrops a Track carries.
    fn copper_shape(&self, item: Item, layer: Uuid, shape: &Shape) -> (ItemShape, Vec<Prim>) {
        match item {
            Item::Track { uuid } => {
                let Some(track) = self.pcb.track(uuid) else {
                    return (ItemShape::Pad(shape.clone()), Vec::new());
                };
                let own = Shape::track(&track.geometry, track.width).prims.len();
                let extra = shape.prims.get(own..).unwrap_or_default().to_vec();
                let path = match track.geometry {
                    TrackGeometry::Line { from, to } => Path::through(&[from, to]),
                    TrackGeometry::Arc { from, to, sweep } => Path {
                        start: from,
                        pieces: vec![Piece::Arc { to, sweep }],
                    },
                };
                let width = track.width;
                (ItemShape::Track { path, width }, extra)
            }
            Item::Via { uuid } => match self.pcb.via(uuid) {
                Some(via) => (
                    ItemShape::Via {
                        at: via.at,
                        diameter: via.diameter_on(layer),
                    },
                    Vec::new(),
                ),
                None => (ItemShape::Pad(shape.clone()), Vec::new()),
            },
            _ => (ItemShape::Pad(shape.clone()), Vec::new()),
        }
    }
}

/// How far past an item's copper other copper can still be too close to it: the largest
/// clearance the board's rules ask for.
pub(super) fn reach(pcb: &PcbDocument) -> Nm {
    [
        largest(pcb, RuleKind::Clearance, RuleField::Value),
        largest(pcb, RuleKind::DiffPair, RuleField::GapMin),
        largest(pcb, RuleKind::Clearance, RuleField::HoleVia),
        largest(pcb, RuleKind::Clearance, RuleField::HolePad),
        largest(pcb, RuleKind::EdgeClearance, RuleField::Value),
    ]
    .into_iter()
    .max()
    .unwrap_or(Nm::ZERO)
}

/// An item's copper as DRC measures it; `None` for an area (a Zone or a Keepout).
fn copper_of(item: &RouterItem) -> Option<Shape> {
    match &item.shape {
        ItemShape::Track { path, width } => Some(Shape::chain(&path.flattened().0, width.0 / 2)),
        ItemShape::Via { at, diameter } => Some(Shape::disc(*at, *diameter)),
        ItemShape::Pad(shape) => Some(shape.clone()),
        ItemShape::Zone { .. } | ItemShape::Keepout { .. } => None,
    }
}

fn point(p: P) -> Point {
    Point::new(Nm(p[0]), Nm(p[1]))
}

fn meets(lo: P, hi: P, area: &AABB<P>) -> bool {
    let (a, b) = (area.lower(), area.upper());
    lo[0] <= b[0] && hi[0] >= a[0] && lo[1] <= b[1] && hi[1] >= a[1]
}

fn box_of(points: &[Point], grow: i64) -> (P, P) {
    let b = Bounds::of_points(points.iter().copied()).expect("a contour has corners");
    (
        [b.min.x.0 - grow, b.min.y.0 - grow],
        [b.max.x.0 + grow, b.max.y.0 + grow],
    )
}

/// A closed contour's corners, arcs as chords.
fn corners(vertices: &[Vertex]) -> Vec<Point> {
    let n = vertices.len();
    let mut out = Vec::new();
    for (i, v) in vertices.iter().enumerate() {
        if v.sweep == Millideg::ZERO {
            out.push(v.point());
        } else {
            let arc = arc_points(v.point(), vertices[(i + 1) % n].point(), v.sweep);
            out.extend_from_slice(&arc[..arc.len() - 1]);
        }
    }
    out
}

/// Whether an end of the line laid as `pieces`, in order along it, is on another piece of
/// it than its own: it turns back to end on itself, or is a ring.
fn joins_itself(pieces: &[TrackGeometry]) -> bool {
    let (Some(first), Some(last)) = (pieces.first(), pieces.last()) else {
        return false;
    };
    pieces[1..].iter().any(|g| runs_to(g, first.ends().0))
        || (pieces[..pieces.len() - 1].iter()).any(|g| runs_to(g, last.ends().1))
}

/// Whether Track `track` ends at `at` or its centreline runs through it.
pub(crate) fn at_joint(pcb: &PcbDocument, track: Uuid, at: Point) -> bool {
    (pcb.track(track)).is_none_or(|t| runs_to(&t.geometry, at))
}

/// Whether `geometry` ends at `at` or its centreline runs through it.
fn runs_to(geometry: &TrackGeometry, at: Point) -> bool {
    let TrackGeometry::Line { from, to } = *geometry else {
        return geometry.runs_through(at);
    };
    if from == at || to == at {
        return true;
    }
    let (dx, dy) = ((to.x.0 - from.x.0) as f64, (to.y.0 - from.y.0) as f64);
    let (px, py) = ((at.x.0 - from.x.0) as f64, (at.y.0 - from.y.0) as f64);
    let len2 = dx * dx + dy * dy;
    let u = if len2 == 0.0 {
        0.0
    } else {
        ((px * dx + py * dy) / len2).clamp(0.0, 1.0)
    };
    (px - u * dx).hypot(py - u * dy) <= 1.0
}

/// An open chain of vertices as a path of Line and Arc pieces.
fn chain(vertices: &[Vertex]) -> Path {
    Path {
        start: vertices[0].point(),
        pieces: vertices
            .windows(2)
            .map(|w| {
                let to = w[1].point();
                if w[0].sweep == Millideg::ZERO {
                    Piece::Line { to }
                } else {
                    Piece::Arc {
                        to,
                        sweep: w[0].sweep,
                    }
                }
            })
            .collect(),
    }
}

impl Board for RouteBoard<'_> {
    /// Reading costs a step for each piece of copper the index hands back, the items'
    /// own [`read_steps`], and the tests made to follow each line it names from joint to
    /// joint (once per line and board), each charged as it is made.
    fn near(
        &self,
        layer: Layer,
        area: Bounds,
        budget: &mut Budget,
    ) -> Result<Vec<RouterItem>, OutOfSteps> {
        let Some(on) = self.layer_uuid(layer) else {
            return Ok(Vec::new());
        };
        let r = self.reach;
        let search = AABB::from_corners(
            [area.min.x.0 - r, area.min.y.0 - r],
            [area.max.x.0 + r, area.max.y.0 + r],
        );
        let none = RuleField::Value;
        let mut out = Vec::new();
        let mut named_lines = BTreeSet::new();
        let mut named_pieces = BTreeSet::new();
        // By item, not in the index's order, which depends on how the board was built up:
        // the same board gives the same route and the same steps, live or loaded.
        let mut pieces: Vec<(Item, &Shape)> = self.copper.pieces_in(on, search).collect();
        pieces.sort_by_key(|(item, shape)| (*item, shape.bounds()));
        for (item, shape) in pieces {
            budget.spend(1)?;
            if matches!(item, Item::Zone { .. }) || self.ignore.contains(&item.object()) {
                continue;
            }
            let net = self.copper.net(item);
            let (router_shape, teardrops) = self.copper_shape(item, on, shape);
            // A Track a push moved is shown as its line, where it went; a movable one
            // as its whole line.
            let line = match item {
                Item::Track { uuid } if self.hidden.contains(&uuid) => Vec::new(),
                Item::Track { uuid } => self.line_index(uuid, budget)?,
                _ => Vec::new(),
            };
            match item {
                Item::Track { uuid } | Item::Via { uuid } if self.hidden.contains(&uuid) => {}
                _ if !line.is_empty() => {
                    for i in line {
                        if named_lines.insert(i) {
                            self.name_line(&mut out, layer, i, &mut named_pieces, budget)?;
                        }
                    }
                }
                _ => self.push(
                    &mut out,
                    layer,
                    (Obj::Copper(item), net, none),
                    router_shape,
                ),
            }
            // Teardrops sit at a line's ends, and go where the joint there went.
            if let (false, Item::Track { uuid }) = (teardrops.is_empty(), item) {
                for (end, drops) in self.teardrops_at(uuid, teardrops, budget)? {
                    let drops = ItemShape::Pad(drops);
                    self.push(
                        &mut out,
                        layer,
                        (Obj::Teardrops(uuid, end), net, none),
                        drops,
                    );
                }
            }
        }
        for via in &self.moved_vias {
            let half = via.width.0 / 2 + 1;
            let (lo, hi) = box_of(&via.points, half);
            if meets(lo, hi, &search) {
                self.name_moved_via(&mut out, layer, on, via);
            }
        }
        let moved = self.hidden_lines();
        for i in 0..moved {
            let line = self.lines.borrow()[i].clone();
            let (lo, hi) = box_of(&line.points, line.width.0 / 2 + 1);
            if line.layer == on && meets(lo, hi, &search) && named_lines.insert(i) {
                self.name_line(&mut out, layer, i, &mut named_pieces, budget)?;
            }
        }
        for (i, (l, net, shape)) in self.placed.iter().enumerate() {
            let (lo, hi) = shape.bounds();
            if *l == on && meets(lo, hi, &search) {
                let item = ItemShape::Pad(shape.clone());
                self.push(&mut out, layer, (Obj::Placed(i), *net, none), item);
            }
        }
        let mut bores = self.copper.bores_in(on, search);
        bores.sort_by_key(|(item, .., shape)| (*item, shape.bounds()));
        for (item, net, field, shape) in bores {
            if !self.ignore.contains(&item.object()) && !self.hidden.contains(&item.object()) {
                let bore = ItemShape::Pad(shape.clone());
                self.push(&mut out, layer, (Obj::Bore(item), net, field), bore);
            }
        }
        for (i, hole) in self.copper.bare_holes().enumerate() {
            let (lo, hi) = hole.shape.bounds();
            if meets(lo, hi, &search) {
                let hole = ItemShape::Pad(hole.shape.clone());
                self.push(&mut out, layer, (Obj::Hole(i), None, none), hole);
            }
        }
        for keepout in self.pcb.keepouts() {
            let restricts =
                keepout.restricts(Restriction::Tracks) || keepout.restricts(Restriction::Vias);
            if !restricts || !keepout.on_layer(on) {
                continue;
            }
            let pieces = match &keepout.shape {
                KeepoutShape::Polygon { vertices, cutouts } if cutouts.is_empty() => {
                    let outline = corners(vertices);
                    let (lo, hi) = box_of(&outline, 0);
                    vec![(ItemShape::Keepout { outline }, lo, hi)]
                }
                // Cutouts make it an area with holes, as a Zone is: copper inside a
                // cutout is reached by walking along the cutout's edge.
                KeepoutShape::Polygon { .. } => crate::keepout::area(keepout)
                    .into_iter()
                    .filter(|rings| !rings.is_empty())
                    .map(|rings| {
                        let ring = |c: &Vec<_>| c.iter().copied().map(poly::point).collect();
                        let outline: Vec<Point> = ring(&rings[0]);
                        let holes = rings[1..].iter().map(ring).collect();
                        let (lo, hi) = box_of(&outline, 0);
                        (ItemShape::Zone { outline, holes }, lo, hi)
                    })
                    .collect(),
                KeepoutShape::Line { vertices, width } if !vertices.is_empty() => {
                    let path = chain(vertices);
                    let (lo, hi) = box_of(&path.flattened().0, width.0 / 2 + 1);
                    let width = *width;
                    vec![(ItemShape::Track { path, width }, lo, hi)]
                }
                KeepoutShape::Line { .. } => continue,
            };
            for (shape, lo, hi) in pieces {
                if meets(lo, hi, &search) {
                    self.push(
                        &mut out,
                        layer,
                        (Obj::Keepout(keepout.uuid), None, none),
                        shape,
                    );
                }
            }
        }
        for contour in &self.contours {
            let c = &contour.corners;
            if !contour.keeps_inside {
                let (lo, hi) = box_of(c, 0);
                if meets(lo, hi, &search) {
                    let shape = ItemShape::Keepout { outline: c.clone() };
                    self.push(
                        &mut out,
                        layer,
                        (Obj::Cutout(contour.uuid), None, none),
                        shape,
                    );
                }
                continue;
            }
            // The outline's inside is the board: each edge near the copper is a line of
            // no width that the route may not cross.
            for i in 0..c.len() {
                let ends = [c[i], c[(i + 1) % c.len()]];
                let (lo, hi) = box_of(&ends, 0);
                if meets(lo, hi, &search) {
                    let shape = ItemShape::Track {
                        path: Path::through(&ends),
                        width: Nm::ZERO,
                    };
                    let obj = Obj::Outline(contour.uuid, i);
                    self.push(&mut out, layer, (obj, None, none), shape);
                }
            }
        }
        budget.spend(read_steps(&out))?;
        Ok(out)
    }

    fn is_fixed(&self, item: ItemId) -> bool {
        match self.named(Some(item)).map(|n| n.obj) {
            Some(Obj::Line(i)) => self.lines.borrow().get(i).is_none_or(|l| !l.movable),
            // With lines named, a Track named on its own is one a push may not move.
            Some(Obj::Copper(Item::Track { .. })) if self.lines_mode => true,
            Some(Obj::Copper(Item::Track { uuid })) => {
                self.patterned.contains(&uuid) || self.pcb.track(uuid).is_none_or(|t| t.locked)
            }
            Some(Obj::Copper(Item::Via { uuid })) => self.pcb.via(uuid).is_none_or(|v| v.locked),
            Some(obj @ (Obj::Part(..) | Obj::Body(_))) => self.piece_fixed(obj),
            _ => true,
        }
    }

    fn corners_of(&self, line: ItemId) -> Option<Vec<Point>> {
        self.line(line)
            .filter(|l| !l.bends.is_empty())
            .map(|l| l.points)
    }

    fn joint_of(&self, item: ItemId, budget: &mut Budget) -> Result<Option<JointId>, OutOfSteps> {
        self.copper_joint(item, budget)
    }

    fn joint_at(
        &self,
        line: ItemId,
        end: End,
        budget: &mut Budget,
    ) -> Result<Option<JointId>, OutOfSteps> {
        self.line_joint(line, end, budget)
    }

    fn joint(&self, id: JointId) -> Option<Joint> {
        self.joint_items(id)
    }

    /// The clearance between `a`, a Track or Via the router is placing or moving, and
    /// `b`, anything the board named (or other copper the router is making).
    fn clearance(&self, a: &RouterItem, b: &RouterItem) -> Option<Nm> {
        if a.id.is_some() && a.id == b.id {
            return None;
        }
        if let Some(found) = self.body_clearance(a, b) {
            return found;
        }
        let layer = self.layer_uuid(a.layer)?;
        let net = self.net_uuid(a.net);
        // A body's: its partners' copper is its own.
        let body = self.pair.first().is_some_and(|&first| net == Some(first));
        let own = |other: Option<Uuid>| {
            net.is_some()
                && (other == net || (body && other.is_some_and(|o| self.pair.contains(&o))))
        };
        // A bore on the move keeps its own clearance from copper, and none from what only
        // its Via's land is measured against; the hole-to-hole rule is the last check's.
        if let Some(Named {
            obj: Obj::Bore(_),
            field,
            ..
        }) = self.named(a.id)
        {
            let theirs = self.named(b.id);
            if let Some(n) = theirs
                && !matches!(
                    n.obj,
                    Obj::Copper(_)
                        | Obj::Teardrops(..)
                        | Obj::Line(_)
                        | Obj::Part(..)
                        | Obj::Placed(_)
                )
            {
                let edge = matches!(n.obj, Obj::Hole(_) | Obj::Outline(..) | Obj::Cutout(_));
                return net_rules(self.pcb, net).edge_clearance.filter(|_| edge);
            }
            let other = theirs.map_or_else(|| self.net_uuid(b.net), |n| n.net);
            return (!own(other)).then(|| self.bore_clearance((b, other), (a, net), layer, field));
        }
        let Some(other) = self.named(b.id) else {
            let other = self.net_uuid(b.net);
            return if own(other) {
                None
            } else {
                Some(self.copper_clearance((a, net), (b, other), layer))
            };
        };
        let same_net = own(other.net);
        match other.obj {
            Obj::Copper(item) | Obj::Bore(item) if same_net || self.ties.tie_pad_on(net, item) => {
                // A Net Tie's other Pads need no clearance, but touching one is a short.
                (!same_net && matches!(other.obj, Obj::Copper(_))).then_some(Nm::ZERO)
            }
            Obj::Teardrops(..) | Obj::Line(_) | Obj::Part(..) | Obj::Body(_) | Obj::Placed(_)
                if same_net =>
            {
                None
            }
            Obj::Copper(_)
            | Obj::Teardrops(..)
            | Obj::Line(_)
            | Obj::Part(..)
            | Obj::Body(_)
            | Obj::Placed(_) => Some(self.copper_clearance((a, net), (b, other.net), layer)),
            Obj::Bore(_) => Some(self.bore_clearance((a, net), (b, other.net), layer, other.field)),
            Obj::Keepout(uuid) => {
                let kind = match a.shape {
                    ItemShape::Via { .. } => Restriction::Vias,
                    _ => Restriction::Tracks,
                };
                let keepout = self.pcb.keepout(uuid)?;
                (keepout.restricts(kind) && keepout.on_layer(layer))
                    .then(|| crate::keepout::clearance_on(self.pcb, net, Some(layer)).0)
            }
            Obj::Hole(_) | Obj::Outline(..) | Obj::Cutout(_) => {
                net_rules(self.pcb, net).edge_clearance
            }
        }
    }
}
