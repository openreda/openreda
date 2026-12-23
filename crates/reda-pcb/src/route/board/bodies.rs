//! A coupled pair's stretch named as one body for a push:
//! with lines named, a movable
//! line of a pair's Net that runs coupled with a movable line of the other Net is named in
//! pieces. Each coupled stretch of the two ([`coupled::find`]) is one Track item, the body:
//! its centreline, two Tracks and the gap wide, whose copper is of both Nets. What is left
//! of each line between and beyond the stretches is a line of its own, pushed as an
//! ordinary Track. Every piece keeps its ends, so a body's ends stay where its Tracks join
//! the rest of their lines.
//!
//! [`RouteBoard::pushed`] turns what a shove moved back into whole lines: a moved body
//! lays both its Tracks again at the stretch's pitch ([`coupled::relay`]), or the push has
//! no result.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use reda_model::Uuid;
use reda_model::geom::grown::Shape;
use reda_model::geom::{Nm, Point};
use reda_router::{Budget, End, Item as RouterItem, ItemShape, Layer, OutOfSteps, Path, Shoved};
use rstar::AABB;

use super::{Obj, RouteBoard};
use crate::copper::Item;
use crate::diff_pair::coupling::Windows;
use crate::route::Pushed;
use crate::route::coupled::{self, Stretch};
use crate::route::push::Moved;
use crate::route::smoothing::micro_segment;
use crate::route::tally::Tally;

/// A piece of a line named in pieces.
#[derive(Clone, Copy, Debug)]
enum Share {
    /// Its corners `from..=to`, pushed as a line of its own; or, `held`, a stretch coupled
    /// with a partner that can't move, which stays where it is.
    Part { from: usize, to: usize, held: bool },
    /// A body it shares with its partner.
    Body(usize),
}

/// What pairing a line up found.
enum Paired {
    None,
    /// A movable partner line, both lines split where a stretch ends part way along a
    /// segment, and the stretches.
    With(usize, Vec<Point>, Vec<Point>, Vec<Stretch>),
    /// For each of the line's segments, whether it runs coupled with a partner Track that
    /// can't move.
    Held(Vec<bool>),
}

/// A coupled stretch of two lines, named as one item.
#[derive(Clone, Debug)]
struct Body {
    /// The two lines, the stretch's first line first.
    lines: [usize; 2],
    stretch: Stretch,
    /// Each Track's width.
    width: Nm,
}

/// The bodies found so far, and how each line asked about is named.
#[derive(Default)]
pub(super) struct Coupled {
    /// Each line's pieces in order, once asked: empty for a line named whole.
    shares: BTreeMap<usize, Vec<Share>>,
    bodies: Vec<Body>,
}

impl RouteBoard<'_> {
    /// Hands the router line `i`, unless `seen` has it: as one Track item, or in pieces
    /// where it runs coupled with its partner. Pairing a line up comes out of `budget`.
    pub(super) fn name_line(
        &self,
        out: &mut Vec<RouterItem>,
        layer: Layer,
        i: usize,
        seen: &mut BTreeSet<Obj>,
        budget: &mut Budget,
    ) -> Result<(), OutOfSteps> {
        let shares = self.shares(i, budget)?;
        if shares.is_empty() {
            if seen.insert(Obj::Line(i)) {
                self.push_line(out, layer, i);
            }
            return Ok(());
        }
        for (k, share) in shares.into_iter().enumerate() {
            let line = self.lines.borrow()[i].clone();
            match share {
                Share::Part { from, to, .. } if seen.insert(Obj::Part(i, k)) => {
                    let shape = ItemShape::Track {
                        path: Path::through(&line.points[from..=to]),
                        width: line.width,
                    };
                    let named = (Obj::Part(i, k), line.net, reda_model::RuleField::Value);
                    self.push(out, layer, named, shape);
                }
                Share::Body(b) if seen.insert(Obj::Body(b)) => {
                    let body = self.coupled.borrow().bodies[b].clone();
                    let first = self.lines.borrow()[body.lines[0]].clone();
                    let shape = ItemShape::Track {
                        path: Path::through(&body.stretch.centre),
                        width: body.stretch.width(body.width),
                    };
                    let named = (Obj::Body(b), first.net, reda_model::RuleField::Value);
                    self.push(out, layer, named, shape);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Line `i`'s pieces: found the first time it is asked about, with its partner's.
    fn shares(&self, i: usize, budget: &mut Budget) -> Result<Vec<Share>, OutOfSteps> {
        if let Some(found) = self.coupled.borrow().shares.get(&i) {
            return Ok(found.clone());
        }
        let found = self.pair_up(i, budget)?;
        let mut coupled = self.coupled.borrow_mut();
        coupled.shares.entry(i).or_default();
        let (j, a, b, stretches) = match found {
            Paired::None => return Ok(Vec::new()),
            Paired::Held(held) => {
                let n = self.lines.borrow()[i].points.len();
                coupled.shares.insert(i, held_pieces(n, &held));
                return Ok(coupled.shares[&i].clone());
            }
            Paired::With(j, a, b, stretches) => (j, a, b, stretches),
        };
        let width = self.lines.borrow()[i].width;
        {
            let mut lines = self.lines.borrow_mut();
            lines[i].points = a;
            lines[j].points = b;
        }
        let first = coupled.bodies.len();
        coupled
            .bodies
            .extend(stretches.iter().cloned().map(|stretch| Body {
                lines: [i, j],
                stretch,
                width,
            }));
        let lines = self.lines.borrow();
        let ranges = |which: usize| -> Vec<(usize, usize, usize)> {
            stretches
                .iter()
                .enumerate()
                .map(|(k, s)| {
                    let [x, y] = if which == 0 { s.a } else { s.b };
                    (x.min(y), x.max(y), first + k)
                })
                .collect()
        };
        coupled
            .shares
            .insert(i, pieces(lines[i].points.len(), ranges(0)));
        coupled
            .shares
            .insert(j, pieces(lines[j].points.len(), ranges(1)));
        Ok(coupled.shares[&i].clone())
    }

    /// The movable line of the other Net of `i`'s pair that runs coupled with line `i` the
    /// longest, if one does; else the segments of line `i` that run coupled with a Track
    /// of the other Net that can't move.
    fn pair_up(&self, i: usize, budget: &mut Budget) -> Result<Paired, OutOfSteps> {
        let line = self.lines.borrow()[i].clone();
        let Some(net) = line.net else {
            return Ok(Paired::None);
        };
        let Some(pair) = self.pcb.diff_pair_of_net(net) else {
            return Ok(Paired::None);
        };
        if !line.movable || line.points.len() < 2 {
            return Ok(Paired::None);
        }
        let other = pair.other(net);
        let windows = Windows::new(self.pcb, pair, line.layer);
        let window = |p: Point| windows.at(p);
        let mut candidates: BTreeSet<usize> = (0..self.hidden_lines())
            .filter(|&j| {
                let l = &self.lines.borrow()[j];
                j != i && l.net == Some(other) && l.layer == line.layer
            })
            .collect();
        let grow = windows.widest().ceil() as i64 + line.width.0;
        let (lo_box, hi_box) = super::box_of(&line.points, grow);
        let tracks: Vec<Uuid> = self
            .copper
            .pieces_in(line.layer, AABB::from_corners(lo_box, hi_box))
            .filter_map(|(item, _)| match item {
                Item::Track { uuid } => Some(uuid),
                _ => None,
            })
            .collect();
        budget.spend(tracks.len() as u64)?;
        let mut fixed: Vec<[Point; 2]> = Vec::new();
        for uuid in tracks {
            let Some(t) = self.pcb.track(uuid).filter(|t| t.net == Some(other)) else {
                continue;
            };
            if self.hidden.contains(&uuid) || self.ignore.contains(&uuid) {
                continue;
            }
            match self.line_index(uuid, budget)? {
                lines if !lines.is_empty() => candidates.extend(lines),
                _ => {
                    if let reda_model::TrackGeometry::Line { from, to } = t.geometry {
                        fixed.push([from, to]);
                    }
                }
            }
        }
        // The longest coupled length so far, and the pairing it gives.
        let mut best: Option<(f64, Paired)> = None;
        for j in candidates {
            let partner = self.lines.borrow()[j].clone();
            let taken = self.coupled.borrow().shares.contains_key(&j);
            if taken || !partner.movable || partner.width != line.width {
                continue;
            }
            let (mut a, mut b) = (line.points.clone(), partner.points.clone());
            budget.spend_boxes((a.len() * b.len()) as u64)?;
            let mut found = coupled::find(&mut a, &mut b, line.width, &window);
            coupled::at_rule(self.pcb, line.net, line.layer, line.width, &mut found);
            let length: f64 = found
                .iter()
                .map(|s| s.centre.windows(2).map(|w| dist(w[0], w[1])).sum::<f64>())
                .sum();
            if !found.is_empty() && best.as_ref().is_none_or(|(l, _)| length > *l) {
                best = Some((length, Paired::With(j, a, b, found)));
            }
        }
        if let Some((_, paired)) = best {
            return Ok(paired);
        }
        let mut held = vec![false; line.points.len() - 1];
        budget.spend_boxes((held.len() * fixed.len()) as u64)?;
        for segment in &fixed {
            for (k, beside) in coupled::beside_any(&line.points, segment, line.width, &window)
                .into_iter()
                .enumerate()
            {
                held[k] |= beside;
            }
        }
        Ok(if held.contains(&true) {
            Paired::Held(held)
        } else {
            Paired::None
        })
    }

    /// Line `i`'s own piece at `end` and its corners, where the line is named in pieces:
    /// `Some(None)` where that end is a coupled stretch, `None` for a line named whole.
    #[allow(clippy::type_complexity, reason = "one private hand-over")]
    pub(super) fn end_share(
        &self,
        i: usize,
        end: End,
        budget: &mut Budget,
    ) -> Result<Option<Option<(usize, (usize, usize))>>, OutOfSteps> {
        let shares = self.shares(i, budget)?;
        let k = match end {
            End::Start => 0,
            End::End => shares.len().saturating_sub(1),
        };
        Ok(shares.get(k).map(|share| match *share {
            Share::Part {
                from,
                to,
                held: false,
            } => Some((k, (from, to))),
            _ => None,
        }))
    }

    /// Whether line `i`'s piece or body `obj` may move: both its lines must.
    pub(super) fn piece_fixed(&self, obj: Obj) -> bool {
        let lines = self.lines.borrow();
        let movable = |i: usize| lines.get(i).is_some_and(|l| l.movable);
        match obj {
            Obj::Part(i, k) => {
                let coupled = self.coupled.borrow();
                let held = coupled.shares.get(&i).and_then(|s| s.get(k));
                !movable(i) || matches!(held, Some(Share::Part { held: true, .. }))
            }
            Obj::Body(b) => {
                let coupled = self.coupled.borrow();
                coupled
                    .bodies
                    .get(b)
                    .is_none_or(|body| !body.lines.iter().all(|&i| movable(i)))
            }
            _ => true,
        }
    }

    /// The clearance between `a` and `b` where either is a body: the largest any of its
    /// Nets asks for, and none where either is own copper of the other. `None` where
    /// neither is a body.
    pub(super) fn body_clearance(&self, a: &RouterItem, b: &RouterItem) -> Option<Option<Nm>> {
        let nets = |item: &RouterItem| -> Option<[Option<Uuid>; 2]> {
            let Obj::Body(k) = self.named(item.id)?.obj else {
                return None;
            };
            let coupled = self.coupled.borrow();
            let lines = self.lines.borrow();
            let body = coupled.bodies.get(k)?;
            Some(body.lines.map(|i| lines[i].net))
        };
        let (of_a, of_b) = (nets(a), nets(b));
        if of_a.is_none() && of_b.is_none() {
            return None;
        }
        let each = |item: &RouterItem, of: Option<[Option<Uuid>; 2]>| -> Vec<RouterItem> {
            match of {
                Some(nets) => nets
                    .iter()
                    .map(|&net| RouterItem {
                        id: None,
                        net: self.net(net),
                        ..item.clone()
                    })
                    .collect(),
                None => vec![item.clone()],
            }
        };
        let mut most = Nm::ZERO;
        for x in each(a, of_a) {
            for y in each(b, of_b) {
                match reda_router::Board::clearance(self, &x, &y) {
                    Some(c) => most = most.max(c),
                    None => return Some(None),
                }
            }
        }
        Some(Some(most))
    }

    /// What a shove moved, `shoved`: its lines as whole lines in their new shapes: a moved
    /// piece in its place in its line, and a moved body's two Tracks laid again along its
    /// new centreline. A centreline the pair can't take is tidied ([`coupled::tidy`]),
    /// each new segment of it clear of the board (all but `hidden`), the route's copper
    /// `route` and the other pushed lines, each check paid from `budget`. After them, the other parts of
    /// each cut Track in them, as the board (or an earlier click) has them, and the Vias of
    /// the joints that moved. `None` where a
    /// body can't be laid again even so, or a line is not one the board named.
    pub(crate) fn pushed(
        &self,
        shoved: &Shoved,
        route: &[(Uuid, Option<Uuid>, Shape)],
        hidden: &[Uuid],
        budget: &mut Budget,
    ) -> Result<Option<Vec<Pushed>>, OutOfSteps> {
        let mut moved = Moves::default();
        let mut untidy: Vec<(usize, Vec<Point>)> = Vec::new();
        for line in &shoved.lines {
            let points = line.path.flattened().0;
            let Some(named) = self.named(line.id) else {
                return Ok(None);
            };
            match named.obj {
                Obj::Line(i) => {
                    moved.whole.insert(i, points);
                    moved.note(i);
                }
                Obj::Part(i, k) => {
                    moved.parts.insert((i, k), points);
                    moved.note(i);
                }
                Obj::Body(b) => {
                    let body = self.coupled.borrow().bodies[b].clone();
                    let lines = self.lines.borrow();
                    let [x, y] = body.lines;
                    let micro = micro_segment(self.pcb, lines[x].net).0 as f64;
                    let laid =
                        coupled::relay(&body.stretch, &points, &lines[x].points, &lines[y].points)
                            .filter(|tracks| {
                                tracks
                                    .iter()
                                    .all(|t| t.windows(2).all(|w| dist(w[0], w[1]) > micro))
                            });
                    match laid {
                        Some([ra, rb]) => {
                            moved.rails.insert((x, b), ra);
                            moved.rails.insert((y, b), rb);
                        }
                        None => untidy.push((b, points)),
                    }
                    moved.note(x);
                    moved.note(y);
                }
                _ => return Ok(None),
            }
        }
        if !untidy.is_empty() {
            // The other lines where the shove left them; an untidy body's lines, and any
            // other's, where they were.
            let Some(laid) = self.assemble(&moved, &[]) else {
                return Ok(None);
            };
            let tally = Tally::default();
            // Tidying checks many candidate segments: each check is paid as it is made,
            // and a tidy the budget can't pay for stops.
            let paying = RefCell::new(&mut *budget);
            let spent = Cell::new(false);
            for (b, centre) in untidy {
                let body = self.coupled.borrow().bodies[b].clone();
                let lines = self.lines.borrow();
                let [x, y] = body.lines;
                let others: Vec<Pushed> = (moved.order.iter().zip(&laid))
                    .filter(|(i, _)| ![x, y].contains(i))
                    .map(|(_, line)| line.clone())
                    .collect();
                let others = Moved::of(&others);
                let hidden: Vec<Uuid> = (laid.iter().flat_map(|l| l.objects()))
                    .chain(hidden.iter().copied())
                    .collect();
                let (a, c) = (&lines[x], &lines[y]);
                let wide = body.stretch.width(body.width);
                let clear = |p: Point, q: Point| {
                    if spent.get() {
                        return false;
                    }
                    let clear = coupled::smooth::clear(
                        self.copper,
                        self.pcb,
                        route,
                        &hidden,
                        &others,
                        (a.layer, wide, [a.net, c.net]),
                        (p, q),
                        &tally,
                    );
                    if tally.pay(&mut paying.borrow_mut()).is_err() {
                        spent.set(true);
                    }
                    clear && !spent.get()
                };
                let micro = micro_segment(self.pcb, a.net).0 as f64;
                let tidied = coupled::tidy::tidy(
                    &body.stretch,
                    &centre,
                    &a.points,
                    &c.points,
                    micro,
                    &clear,
                );
                if spent.get() {
                    return Err(OutOfSteps);
                }
                let Some([ra, rb]) = tidied else {
                    return Ok(None);
                };
                moved.rails.insert((x, b), ra);
                moved.rails.insert((y, b), rb);
            }
        }
        let (vias, joints) = self.moved_vias_of(&shoved.joints);
        // The rest of each cut Track: it is written with the part that moved.
        let mut k = 0;
        while k < moved.order.len() {
            let cut = self.lines.borrow()[moved.order[k]].cut.clone();
            k += 1;
            for track in cut {
                for i in self.line_index(track, budget)? {
                    if !moved.order.contains(&i) {
                        let points = self.lines.borrow()[i].points.clone();
                        moved.whole.insert(i, points);
                        moved.note(i);
                    }
                }
            }
        }
        Ok(self.assemble(&moved, &joints).map(|mut lines| {
            lines.extend(vias);
            lines
        }))
    }

    /// The lines `moved` names, whole, each in its order: its moved pieces where the shove
    /// left them, the rest where they were. `joints` are the moved joints' board places,
    /// each with its lines.
    fn assemble(&self, moved: &Moves, joints: &[(Point, Vec<usize>)]) -> Option<Vec<Pushed>> {
        let lines = self.lines.borrow();
        let coupled = self.coupled.borrow();
        let mut out = Vec::new();
        for &i in &moved.order {
            let line = &lines[i];
            let points = match moved.whole.get(&i) {
                Some(points) => points.clone(),
                None => {
                    let mut points: Vec<Point> = Vec::new();
                    for (k, share) in coupled.shares.get(&i)?.iter().enumerate() {
                        let piece = match *share {
                            Share::Part { from, to, .. } => moved
                                .parts
                                .get(&(i, k))
                                .cloned()
                                .unwrap_or_else(|| line.points[from..=to].to_vec()),
                            Share::Body(b) => match moved.rails.get(&(i, b)) {
                                Some(rail) => rail.clone(),
                                None => {
                                    let s = &coupled.bodies[b].stretch;
                                    let [x, y] = if coupled.bodies[b].lines[0] == i {
                                        s.a
                                    } else {
                                        s.b
                                    };
                                    line.points[x.min(y)..=x.max(y)].to_vec()
                                }
                            },
                        };
                        let skip = usize::from(points.last() == piece.first());
                        points.extend(&piece[skip..]);
                    }
                    points
                }
            };
            let mut on = line.joints.clone();
            for (at, _) in joints.iter().filter(|(_, lines)| lines.contains(&i)) {
                if !on.contains(at) {
                    on.push(*at);
                }
            }
            out.push(Pushed {
                tracks: line.tracks.clone(),
                cut: line.cut.clone(),
                board: line.board.clone(),
                board_bends: line.board_bends.clone(),
                bends: Vec::new(),
                was: (line.tracks.iter())
                    .filter_map(|&t| Some(self.pcb.track(t)?.geometry))
                    .collect(),
                joints: on,
                via: None,
                layer: line.layer,
                net: line.net,
                width: line.width,
                points: crate::route::push::tidy(points),
            });
        }
        Some(out)
    }
}

/// What a shove moved, by line: whole lines, pieces of lines and bodies' Tracks laid again,
/// and the lines in the order they first moved.
#[derive(Default)]
struct Moves {
    order: Vec<usize>,
    whole: BTreeMap<usize, Vec<Point>>,
    parts: BTreeMap<(usize, usize), Vec<Point>>,
    rails: BTreeMap<(usize, usize), Vec<Point>>,
}

impl Moves {
    fn note(&mut self, i: usize) {
        if !self.order.contains(&i) {
            self.order.push(i);
        }
    }
}

fn dist(p: Point, q: Point) -> f64 {
    ((q.x.0 - p.x.0) as f64).hypot((q.y.0 - p.y.0) as f64)
}

/// A line of `n` corners in pieces: the stretches `(from, to, body)`, and a part for each
/// stretch of a segment or more between and beyond them.
fn pieces(n: usize, mut stretches: Vec<(usize, usize, usize)>) -> Vec<Share> {
    stretches.sort();
    let mut out = Vec::new();
    let mut at = 0;
    for (from, to, body) in stretches {
        if from > at {
            out.push(Share::Part {
                from: at,
                to: from,
                held: false,
            });
        }
        out.push(Share::Body(body));
        at = to;
    }
    if at + 1 < n {
        out.push(Share::Part {
            from: at,
            to: n - 1,
            held: false,
        });
    }
    out
}

/// A line of `n` corners in pieces where `held` says which of its segments stay: each run
/// of held segments one held part, and each run of others a part.
fn held_pieces(n: usize, held: &[bool]) -> Vec<Share> {
    let mut out = Vec::new();
    let mut from = 0;
    for k in 1..=held.len() {
        if k == held.len() || held[k] != held[from] {
            out.push(Share::Part {
                from,
                to: k,
                held: held[from],
            });
            from = k;
        }
    }
    debug_assert_eq!(
        out.last()
            .map(|s| matches!(s, Share::Part { to, .. } if *to == n - 1)),
        Some(true)
    );
    out
}
