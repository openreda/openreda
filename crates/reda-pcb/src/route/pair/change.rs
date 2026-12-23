//! A pair's Layer change:
//! two Vias, one per Net, of one size and one type, side by side or staggered.
//!
//! - **Where the Vias go** ([`places`]): about the cursor, as near each other as the
//!   clearance and the `hole_to_hole` rule between the two Nets allow, and never nearer
//!   than the pitch across the pair. `side_by_side` sets them square across the direction
//!   the run arrives in; `staggered` keeps them only as far apart across as lets each
//!   Track pass the other Net's Via, with the positive Net's ahead.
//! - **The run spreads into them** as it spreads into a target pair: the end Lead-ins from
//!   the coupled run to each Via ([`propose_change`]). The route then goes on from them on
//!   the new Layer as from a pair of Via starts, with fresh Lead-ins into a new coupled
//!   run ([`PairRoute::change_layer`]), its width and gap resolved for that Layer.
//! - **Staggered Vias** (`pcb.route.via_stagger`): where each Net's change needs several
//!   Vias, both chains are set out together ([`super::super::stagger::set_out_pair`]):
//!   along the direction of travel, taking the same turn, parallel and never crossing.
//!   The Via pattern sets where each chain starts.
//! - **What a change keeps clear of:** the board and the pushed neighbours, as a Track
//!   route's Vias do; the route's own Vias by `hole_to_hole`; and the other Net's copper
//!   of the route itself, its earlier Layers and the two new Vias ([`own_hits`]).

use reda_model::LayerSpan;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::super::stagger::{self, Chain, Change, ViaStagger};
use super::super::{RouteVia, Step};
use super::*;
use crate::copper::{ClearanceHit, Item, breach_between};
use crate::diff_pair::coupling::Windows;
use crate::rules::clearance_at;

/// Where the pair Tool puts its two Vias at a Layer change (`5`). Kept in
/// `pcb.route.pair_via_pattern`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PairViaPattern {
    /// Across the pair's direction.
    #[default]
    SideBySide,
    /// One ahead of the other.
    Staggered,
}

impl PairViaPattern {
    /// Both patterns, in the order `5` steps them.
    pub const ALL: [PairViaPattern; 2] = [PairViaPattern::SideBySide, PairViaPattern::Staggered];

    /// The pattern `5` goes to next.
    pub fn next(self) -> PairViaPattern {
        match self {
            PairViaPattern::SideBySide => PairViaPattern::Staggered,
            PairViaPattern::Staggered => PairViaPattern::SideBySide,
        }
    }
}

/// A Layer change the pair Tool (or `pcb.diff_pair.route`) asks for at the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairChange {
    /// The Layer the Vias take the route to.
    pub to_layer: Uuid,
    /// The single Via or stack each Net gets: the same for both, one size and one type.
    pub members: Vec<RouteVia>,
    pub pattern: PairViaPattern,
    pub stagger: ViaStagger,
    /// The width and the gap the route takes on the Layer it goes on along.
    pub next: (Nm, Nm),
    /// The width on each Layer the Vias reach, for the Tracks joining Staggered Vias.
    pub widths: Vec<(Uuid, Nm)>,
    /// `2`: the Vias are placed and the route stays on its Layer, going on from them.
    pub stay: bool,
}

/// The two Vias a Layer change places, and where the route goes on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairVias {
    /// Each Net's Vias, positive first: its Via (or Via Stack) at the pattern's place, or
    /// Staggered Vias from there.
    pub chains: [Chain; 2],
    /// The Layer the route goes on along.
    pub layer: Uuid,
    pub width: Nm,
    pub gap: Nm,
    /// The route goes on from the Vias' first centres, on its own Layer.
    pub stay: bool,
    /// The Rule Areas where the route goes on, whose width and gap it takes.
    pub areas: Vec<Uuid>,
    /// The least gap the rules allow there ([`PairRoute::floor`]).
    pub floor: Nm,
    /// Past a split or a change of the pair's size: a point of the line the centreline
    /// goes on along ([`PairRoute::line`]).
    pub line: Option<Point>,
    /// The route goes on narrowed through a tight spot ([`PairRoute::shrunk`]).
    pub shrunk: bool,
}

impl PairVias {
    /// Whether this is a Rule Area's edge where the width or gap changes, or the end of a
    /// split or of a change of the pair's size: the route goes on on its Layer from each
    /// Track's end, with no Via.
    pub fn is_edge(&self) -> bool {
        self.chains.iter().all(|c| c.members().next().is_none())
    }

    /// Where each Net's Track goes on from.
    pub fn starts(&self) -> [Point; 2] {
        [0, 1].map(|i| {
            if self.stay {
                self.chains[i].start()
            } else {
                self.chains[i].end()
            }
        })
    }
}

/// Why a Layer change places nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeRefused {
    /// No run reaches the cursor to arrive at the Vias by.
    NotStarted,
    /// The run doesn't reach the Vias: they wait where it stops.
    Blocked,
    /// A Via, or a Track joining Staggered Vias, breaks a rule.
    Vias,
    /// Too close to a Via the route placed before (`hole_to_hole`).
    OwnHole,
    /// No direction lets the Staggered Vias of both Nets keep the rules.
    NoRoom,
}

/// A Layer the pair route has left at a Layer change (or the side of a Rule Area's edge
/// it has left, with no Vias): what it placed there and the Vias it changed Layer by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftLayer {
    /// The route on that Layer, as placed, its end Lead-ins running into the Vias.
    pub route: PairRoute,
    /// Each Net's Vias, positive first.
    pub vias: [Chain; 2],
    /// Each Net's Tracks there as they commit.
    pub laid: [Vec<TrackGeometry>; 2],
}

impl LeftLayer {
    /// Whether the route left this stretch at an edge ([`PairVias::is_edge`]), with no
    /// Vias.
    pub fn is_edge(&self) -> bool {
        self.vias.iter().all(|c| c.members().next().is_none())
    }
}

impl PairRoute {
    /// Whether anything is placed: on this Layer, or on one the route has left.
    pub fn started(&self) -> bool {
        self.placed() || !self.left.is_empty()
    }

    /// Every Layer of the route, in order: those it left, then this one.
    pub fn stretches(&self) -> Vec<&PairRoute> {
        self.left.iter().map(|l| &l.route).chain([self]).collect()
    }

    /// Ends this Layer at `vias`: what is placed here goes to [`Self::left`], and the route
    /// goes on from the Vias on their Layer (or on this one) at their width and gap, with
    /// nothing placed there yet.
    pub fn change_layer(&mut self, vias: &PairVias) {
        let mut stretch = self.clone();
        stretch.left.clear();
        stretch.pushed.clear();
        let laid = stretch.geometry();
        self.left.push(LeftLayer {
            route: stretch,
            vias: vias.chains.clone(),
            laid,
        });
        // At a Rule Area's edge the Tracks go on on the same sides.
        self.keep = if vias.is_edge() { self.first } else { None };
        self.layer = vias.layer;
        self.width = vias.width;
        self.gap = vias.gap;
        self.areas = vias.areas.clone();
        self.floor = vias.floor;
        self.starts = vias.starts();
        self.line = vias.line;
        self.shrunk = vias.shrunk;
        self.split = None;
        self.first = None;
        self.lead_ins = [Vec::new(), Vec::new()];
        self.centre.clear();
        self.centre_arcs.clear();
        self.end_lead_ins = None;
    }

    /// Each Net's copper on the Layers the route has left, as a preview draws it: its
    /// Tracks there and those joining Staggered Vias, each a polyline with its Layer and
    /// width. Positive first.
    pub fn left_tracks(&self) -> [Vec<(Uuid, Nm, Vec<Point>)>; 2] {
        [0, 1].map(|i| {
            let mut out = Vec::new();
            for left in &self.left {
                let r = &left.route;
                out.push((r.layer, r.width, r.tracks()[i].clone()));
                out.extend(
                    (left.vias[i].joins.iter()).map(|j| (j.layer, j.width, j.points.clone())),
                );
            }
            out
        })
    }

    /// Each Net's Vias placed so far: centre and member, positive first.
    pub fn placed_vias(&self) -> [Vec<(Point, RouteVia)>; 2] {
        [0, 1].map(|i| {
            (self.left.iter())
                .flat_map(|l| &l.vias[i].centres)
                .flat_map(|(at, members)| members.iter().map(|m| (*at, *m)))
                .collect()
        })
    }

    /// The route's Vias placed so far, as route steps: each Net's, positive first.
    pub fn via_steps(&self) -> [Vec<Step>; 2] {
        [0, 1].map(|i| self.left.iter().flat_map(|l| l.vias[i].steps()).collect())
    }
}

/// The largest land of `via` on any Layer.
pub(in crate::route) fn widest(via: &RouteVia) -> Nm {
    [
        Some(via.diameter.start),
        via.diameter.middle,
        via.diameter.end,
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(Nm::ZERO)
}

/// Whether `layer` is one `span` joins.
pub(in crate::route) fn spans(pcb: &PcbDocument, span: LayerSpan, layer: Uuid) -> bool {
    pcb.span_layers(span).contains(&layer)
}

/// What a hit on the route's own copper names: no item on the board, which reports of
/// what blocks a click leave out.
pub const OWN: Uuid = Uuid::from_u128(0);

/// Each copper piece of Net `net` (0 positive, 1 negative) the route itself has on `layer`
/// besides the current Layer's run: its Tracks on Layers it left, its Vias' lands and the
/// Tracks joining Staggered Vias, each with its width (a land as a dot of its diameter).
pub(super) fn own_copper(pcb: &PcbDocument, r: &PairRoute, net: usize, layer: Uuid) -> Vec<Shape> {
    let mut out = Vec::new();
    for left in &r.left {
        if left.route.layer == layer {
            out.extend(
                left.laid[net]
                    .iter()
                    .map(|g| Shape::track(g, left.route.width)),
            );
        }
        let chain = &left.vias[net];
        for (at, members) in &chain.centres {
            for m in members.iter().filter(|m| spans(pcb, m.span, layer)) {
                out.push(Shape::disc(*at, m.diameter.on(m.span, layer)));
            }
        }
        for join in chain.joins.iter().filter(|j| j.layer == layer) {
            out.push(Shape::chain(&join.points, join.width.0 / 2));
        }
    }
    out
}

/// What `shape`, copper of Net `net` on `layer`, comes nearer than the clearance between
/// the two Nets to on the other Net's copper of the route itself ([`own_copper`]). Back on
/// a Layer it left, it keeps from the other Net's Tracks it laid there first at least the
/// widest gap the pair counts as coupled (`coupling::window`): beside them nearer than
/// that, the two would read as a coupled stretch off the pair's gap. A hit names no
/// object: the copper is not on the board yet.
pub(super) fn own_hits(
    pcb: &PcbDocument,
    r: &PairRoute,
    net: usize,
    layer: Uuid,
    shape: &Shape,
) -> Vec<ClearanceHit> {
    if r.left.is_empty() {
        return Vec::new();
    }
    let other = r.nets[1 - net];
    let (own, theirs) = (Some(r.nets[net]), Some(other));
    let hit = |gap: f64, required: Nm| ClearanceHit {
        item: Item::Track { uuid: OWN },
        layer,
        net: Some(other),
        required,
        actual: Nm(gap.max(0.0).floor() as i64),
    };
    let windows = (pcb.diff_pair(r.pair)).map(|p| Windows::new(pcb, p, layer));
    let uncoupled = |piece: &Shape| {
        let [p, _] = shape.closest_points(piece);
        (windows.as_ref()).map_or(Nm::ZERO, |w| Nm(w.at(p).1.ceil() as i64))
    };
    // A stretch left at a Rule Area's edge runs on coupled into this one: its Tracks keep
    // only the clearance ([`own_copper`] has them), as the jog comes off them.
    let tracks = r
        .left
        .iter()
        .filter(|left| left.route.layer == layer && !left.is_edge())
        .flat_map(|left| {
            left.laid[1 - net]
                .iter()
                .map(|g| Shape::track(g, left.route.width))
        })
        .filter_map(|piece| {
            let (gap, least) = (shape.distance(&piece), uncoupled(&piece));
            (gap < least.0 as f64).then(|| hit(gap, least))
        });
    own_copper(pcb, r, 1 - net, layer)
        .iter()
        .filter_map(|piece| {
            let gap = shape.distance(piece);
            breach_between(pcb, (shape, own), (piece, theirs), layer, gap)
        })
        .map(|(gap, required)| hit(gap, required))
        .chain(tracks)
        .take(1)
        .collect()
}

/// How far apart the two Vias' centres must be: their lands the clearance between the two
/// Nets apart on every Layer they share, and their holes `hole_to_hole`.
/// The clearance is the largest of those inside each of the sets of Rule Areas `on`.
pub(in crate::route) fn least_apart(
    pcb: &PcbDocument,
    nets: [Uuid; 2],
    members: &[RouteVia],
    on: &[Vec<Uuid>],
) -> (f64, f64) {
    let (p, n) = (Some(nets[0]), Some(nets[1]));
    let diameter = members.iter().map(widest).max().unwrap_or(Nm::ZERO);
    let hole = members.iter().map(|m| m.hole).max().unwrap_or(Nm::ZERO);
    let clearance = members
        .iter()
        .flat_map(|m| pcb.span_layers(m.span))
        .flat_map(|layer| {
            (on.iter()).map(move |areas| clearance_at(pcb, p, n, Place { layer, areas }))
        })
        .max()
        .unwrap_or(Nm::ZERO);
    let holes = crate::rules::hole_to_hole_between(pcb, p, n).unwrap_or(Nm::ZERO);
    let apart = (diameter.0 + clearance.0).max(hole.0 + holes.0) as f64;
    // A Track of one Net passing the other Net's Via: half the land, the clearance and
    // half the Track.
    let pass = diameter.0 as f64 / 2.0 + clearance.0 as f64;
    (apart, pass)
}

/// What the whole nanometre can take from a Track passing a Via's land where the run goes
/// along `d`, in nm: off 0° and 90° both the Track and the Via round off their lines, each
/// by up to 1/√2 nm.
pub(in crate::route) fn slanted(d: (i64, i64)) -> f64 {
    if d.0 == 0 || d.1 == 0 { 0.0 } else { 2.0 }
}

/// Where the two Vias go about `at` for a run arriving along `d` with the positive Net's
/// Track on side `first`, positive first. Side by side: square across `d`, as near as the
/// rules allow and at least the pitch apart. Staggered: across, only as far as lets each
/// Track (of width up to `width`) pass the other Net's Via and at least the pitch; along,
/// as far again as the rules need, the positive Net's ahead, and `behind` further still:
/// the negative Net's chain's reach, when its Vias are staggered.
pub fn places(
    pcb: &PcbDocument,
    r: &PairRoute,
    first: Side,
    (at, d): (Point, (i64, i64)),
    change: &PairChange,
    behind: Nm,
) -> [Point; 2] {
    settled(pcb, at, |on| {
        places_on(pcb, r, first, (at, d), change, behind, on).to_vec()
    })
    .try_into()
    .expect("two Vias")
}

/// Where Vias go about `at`, from `lay`, which places them given the sets of Rule Areas
/// whose clearances to keep: those `at` is in, and where that puts two Vias at an area's
/// edge, laid again with those the two share.
pub(in crate::route) fn settled(
    pcb: &PcbDocument,
    at: Point,
    lay: impl Fn(&[Vec<Uuid>]) -> Vec<Point>,
) -> Vec<Point> {
    let areas = super::edges::areas(pcb);
    let mut on = vec![areas.at(at)];
    let laid = lay(&on);
    if areas.is_empty() {
        return laid;
    }
    let inside: Vec<Vec<Uuid>> = laid.iter().map(|&p| areas.at(p)).collect();
    for (i, a) in inside.iter().enumerate() {
        for b in &inside[i + 1..] {
            let shared = crate::rules::place::common(a, b);
            if !on.contains(&shared) {
                on.push(shared);
            }
        }
    }
    if on.len() == 1 { laid } else { lay(&on) }
}

/// [`places`], keeping the clearances inside each of the sets of Rule Areas `on`.
fn places_on(
    pcb: &PcbDocument,
    r: &PairRoute,
    first: Side,
    (at, d): (Point, (i64, i64)),
    change: &PairChange,
    behind: Nm,
    on: &[Vec<Uuid>],
) -> [Point; 2] {
    let (apart, pass) = least_apart(pcb, r.nets, &change.members, on);
    let width = change
        .widths
        .iter()
        .map(|(_, w)| *w)
        .chain([r.width, change.next.0])
        .max()
        .unwrap_or(r.width);
    let pitch = r.pitch().0 as f64;
    let (across, along) = match change.pattern {
        PairViaPattern::SideBySide => (apart.max(pitch), 0.0),
        PairViaPattern::Staggered => {
            let across = pitch.max(pass + width.0 as f64 / 2.0 + slanted(d));
            let along = (apart * apart - across * across).max(0.0).sqrt();
            (across, along + behind.0 as f64)
        }
    };
    let (dx, dy) = (d.0 as f64, d.1 as f64);
    let length = dx.hypot(dy).max(1.0);
    let u = (dx / length, dy / length);
    // Left of the run.
    let v = (-u.1, u.0);
    let s = if first == Side::Left { 1.0 } else { -1.0 };
    // The smallest scale, from 1, that keeps the whole-nanometre places far enough apart.
    let mut k = 1.0;
    loop {
        let (a, b) = (across * k / 2.0, along * k / 2.0);
        let off = (s * v.0 * a + u.0 * b, s * v.1 * a + u.1 * b);
        let p = Point::new(
            Nm(at.x.0 + off.0.round() as i64),
            Nm(at.y.0 + off.1.round() as i64),
        );
        let n = Point::new(
            Nm(at.x.0 - off.0.round() as i64),
            Nm(at.y.0 - off.1.round() as i64),
        );
        let lateral = ((p.x.0 - n.x.0) as f64 * v.0 + (p.y.0 - n.y.0) as f64 * v.1).abs();
        if start::distance(p, n) >= apart && lateral >= across - 0.5 {
            return [p, n];
        }
        k += 1.0 / across.max(1.0);
    }
}

/// Whether the two Nets' chains keep the rules between them: every land on a Layer both
/// reach the clearance apart, every hole `hole_to_hole` apart, and each joining Track the
/// clearance from the other's lands and joining Tracks.
pub(in crate::route) fn chains_apart(
    pcb: &PcbDocument,
    nets: [Uuid; 2],
    chains: [&Chain; 2],
) -> bool {
    let (p, n) = (Some(nets[0]), Some(nets[1]));
    let holes = crate::rules::hole_to_hole_between(pcb, p, n)
        .unwrap_or(Nm::ZERO)
        .0 as f64;
    let copper = |i: usize, layer: Uuid| -> Vec<Shape> {
        let chain = chains[i];
        let lands = chain.centres.iter().flat_map(|(at, members)| {
            members
                .iter()
                .filter(|m| spans(pcb, m.span, layer))
                .map(|m| Shape::disc(*at, m.diameter.on(m.span, layer)))
        });
        let joins = (chain.joins.iter())
            .filter(|j| j.layer == layer)
            .map(|j| Shape::chain(&j.points, j.width.0 / 2));
        lands.chain(joins).collect()
    };
    let layers: Vec<Uuid> = pcb.copper_layers().map(|l| l.uuid).collect();
    let lands_ok = layers.iter().all(|&layer| {
        let (a, b) = (copper(0, layer), copper(1, layer));
        a.iter().all(|x| {
            b.iter()
                .all(|y| breach_between(pcb, (x, p), (y, n), layer, x.distance(y)).is_none())
        })
    });
    let holes_ok = chains[0].centres.iter().all(|(a, va)| {
        chains[1].centres.iter().all(|(b, vb)| {
            va.iter().all(|x| {
                vb.iter().all(|y| {
                    start::distance(*a, *b) - (x.hole.0 / 2 + y.hole.0 / 2) as f64 >= holes
                })
            })
        })
    });
    lands_ok && holes_ok
}

/// Whether a Via of `chain` (of Net `net`) has its hole nearer than `hole_to_hole` to a
/// Via of the other Net the route placed before, where their spans share a Layer.
fn crowds_other(pcb: &PcbDocument, r: &PairRoute, net: usize, chain: &Chain) -> bool {
    r.left
        .iter()
        .any(|l| !chains_apart(pcb, r.nets, ordered(net, chain, &l.vias[1 - net])))
}

/// `mine` (of Net `net`) and `theirs`, positive first.
fn ordered<'a>(net: usize, mine: &'a Chain, theirs: &'a Chain) -> [&'a Chain; 2] {
    if net == 0 {
        [mine, theirs]
    } else {
        [theirs, mine]
    }
}

/// The side the positive Net's Track runs on and the direction the run arrives at `cursor`
/// in: from the end of the placed run, the corner path's last piece (else the run's last);
/// with nothing placed, as fresh Lead-ins and the run from them would go. A last piece
/// shorter than the pitch is a jog onto the cursor, not the way the pair goes: the piece
/// before it is. With the direction, a point on the line the run arrives along.
fn heading_in(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    cursor: Point,
    s: &PairSettings,
) -> Option<(Side, (i64, i64), Point)> {
    let pitch = r.pitch().0 as f64;
    let last = |path: &[Point]| {
        let pieces = || {
            (path.windows(2).rev())
                .map(|w| (delta(w[0], w[1]), w[0]))
                .filter(|(d, _)| *d != (0, 0))
        };
        pieces()
            .find(|(d, _)| (d.0 as f64).hypot(d.1 as f64) >= pitch)
            .or_else(|| pieces().next())
    };
    match r.first {
        Some(first) => {
            let from = *r.centre.last()?;
            let path = corner_path(from, cursor, s.corner.straight(), s.posture);
            let (d, on) = last(&path).or_else(|| last(&r.centre))?;
            Some((first, d, on))
        }
        None => {
            let (lead, run, heading) = fresh(copper, pcb, r, cursor, s)?;
            let (d, on) = last(&run).unwrap_or((heading, lead.centre));
            Some((lead.first, d, on))
        }
    }
}

/// `cursor` moved onto the line through `on` in direction `d` where it is no more than
/// `slack` beside it: a run into Vias that far off its line would jog within the gap's
/// slack, and its two Tracks' jogs, a pitch apart along it, leave a stretch off the gap.
fn onto_line(cursor: Point, on: Point, d: (i64, i64), slack: Option<f64>) -> Point {
    let Some(slack) = slack else {
        return cursor;
    };
    let length = (d.0 as f64).hypot(d.1 as f64);
    let u = (d.0 as f64 / length, d.1 as f64 / length);
    let (dx, dy) = ((cursor.x.0 - on.x.0) as f64, (cursor.y.0 - on.y.0) as f64);
    let across = dx * -u.1 + dy * u.0;
    if across.abs() > slack {
        return cursor;
    }
    let along = dx * u.0 + dy * u.1;
    Point::new(
        Nm(on.x.0 + (u.0 * along).round() as i64),
        Nm(on.y.0 + (u.1 * along).round() as i64),
    )
}

/// `out` as a Layer change refused for `why`: nothing placed at its end.
fn refused(why: ChangeRefused, mut out: PairProposed) -> PairProposed {
    out.refused = Some(why);
    out.vias = None;
    out.ends_route = false;
    out.end_lead_ins = None;
    out.first = None;
    out
}

/// The pair Tool's Layer change at `cursor`: the two Vias as `change` asks, set out as
/// [`places`] says, and the run spreading into them as it spreads into a target pair. What
/// the click places is [`PairProposed::vias`]; where nothing can be placed, why
/// ([`PairProposed::refused`]), with the run as far as it goes.
pub fn propose_change(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    cursor: Point,
    change: &PairChange,
    s: &PairSettings,
) -> PairProposed {
    let Some((first, d, on)) = heading_in(copper, pcb, r, cursor, s) else {
        return refused(
            ChangeRefused::NotStarted,
            propose(copper, pcb, r, cursor, None, s),
        );
    };
    let slack = centre::jog_slack(pcb, r, s.corner);
    let cursor = onto_line(cursor, on, d, slack);
    let out = change_at(copper, pcb, r, cursor, (first, d), change, s);
    // The body may bring the run back beside a piece placed before, which the way in did
    // not show: the Vias then go on that piece's line, where they can.
    let mut placed = r.clone();
    place(&mut placed, &out);
    let into = placed.left.last().map_or(&placed, |left| &left.route);
    let on_line = beside(&into.centre, slack).map(|(on, d)| onto_line(cursor, on, d, slack));
    if let Some(on_line) = on_line.filter(|p| out.vias.is_some() && *p != cursor) {
        let again = change_at(copper, pcb, r, on_line, (first, d), change, s);
        if again.vias.is_some() {
            return again;
        }
    }
    out
}

/// The piece two before the last of `centre`, by a point and its direction, where the last
/// runs on in that direction beside its line by no more than `slack`: a jog [`unjog`]
/// can't take out, both ends of it being held.
///
/// [`unjog`]: centre::unjog
fn beside(centre: &[Point], slack: Option<f64>) -> Option<(Point, (i64, i64))> {
    let [.., a, b, c, e] = *centre else {
        return None;
    };
    let (u, v) = (delta(a, b), delta(c, e));
    let length = (u.0 as f64).hypot(u.1 as f64);
    let w = delta(a, c);
    let across = (w.1 as f64 * u.0 as f64 - w.0 as f64 * u.1 as f64) / length;
    (same_direction(u, v) && across.abs() > 1.0 && across.abs() <= slack?).then_some((a, u))
}

/// [`propose_change`] with the Vias about `cursor` itself, for a run arriving along `d`
/// with the positive Net's Track on side `first`.
fn change_at(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    cursor: Point,
    (first, d): (Side, (i64, i64)),
    change: &PairChange,
    s: &PairSettings,
) -> PairProposed {
    let violates = s.mode().violates();
    let moved = r.pushed.clone();
    let earlier = r.via_steps();
    let width = |layer: Uuid| {
        (change.widths.iter())
            .find(|(l, _)| *l == layer)
            .map_or(change.next.0, |(_, w)| *w)
    };
    let ends: Vec<(Uuid, Point)> = Vec::new();
    let laid = |at: [Point; 2]| {
        [0, 1].map(|i| Change {
            at: at[i],
            from: r.layer,
            arriving: Some((Point::new(Nm(at[i].x.0 - d.0), Nm(at[i].y.0 - d.1)), at[i])),
            net: Some(r.nets[i]),
            members: &change.members,
            stagger: change.stagger,
            ignore: &[],
            moved: &moved,
            ends: &ends,
            earlier: &earlier[i],
            violates,
        })
    };
    // Staggered, the positive Net's chain starts a stagger beyond the negative's last
    // centre, so the two chains run on in line and never land beside land.
    let behind = match change.pattern {
        PairViaPattern::SideBySide => Nm::ZERO,
        PairViaPattern::Staggered => {
            let at = places(pcb, r, first, (cursor, d), change, Nm::ZERO);
            stagger::reach(pcb, &laid(at)[1], &width)
        }
    };
    let at = places(pcb, r, first, (cursor, d), change, behind);
    let changes = laid(at);
    let apart = |chains: [&Chain; 2]| chains_apart(pcb, r.nets, chains);
    let Ok(chains) = stagger::set_out_pair(copper, pcb, [&changes[0], &changes[1]], &width, &apart)
    else {
        return refused(
            ChangeRefused::NoRoom,
            propose(copper, pcb, r, cursor, None, s),
        );
    };
    // The route with the new Vias as its own copper, which the run into them keeps
    // clear of.
    let mut with = r.clone();
    with.left.push(LeftLayer {
        route: PairRoute {
            left: Vec::new(),
            ..r.clone()
        },
        vias: chains.clone(),
        laid: [Vec::new(), Vec::new()],
    });
    let mut out = propose::aimed(copper, pcb, &with, cursor, Some(at), s, false);
    if !out.ends_route {
        return refused(ChangeRefused::Blocked, out);
    }
    // The Vias themselves: the board and the pushed neighbours where this move leaves
    // them, the route's own earlier Vias, and the other Net's copper of the route.
    let mut placed = r.clone();
    place(&mut placed, &out);
    let placed = placed.geometry();
    let mut found = Obstacles::default();
    let mut crowded = false;
    for i in 0..2 {
        let chain = &chains[i];
        let lands: Vec<(Uuid, Point)> = Vec::new();
        found.extend(chain.obstacles(
            copper,
            pcb,
            Some(r.nets[i]),
            (&[], &out.pushed),
            &lands,
            true,
        ));
        crowded |=
            chain.crowds(pcb, Some(r.nets[i]), &earlier[i], true) || crowds_other(pcb, r, i, chain);
        for (centre, members) in &chain.centres {
            for m in members {
                for layer in pcb.span_layers(m.span) {
                    let land = Shape::disc(*centre, m.diameter.on(m.span, layer));
                    found.copper.extend(own_hits(pcb, r, i, layer, &land));
                    found
                        .copper
                        .extend(current_hits(pcb, r, &placed, i, layer, &land));
                }
            }
        }
    }
    if crowded && !violates {
        return refused(ChangeRefused::OwnHole, out);
    }
    if !found.is_empty() {
        if !violates {
            out.obstacles.extend(found);
            return refused(ChangeRefused::Vias, out);
        }
        out.status = Status::Violating;
        if s.mode() == ObstacleMode::Highlight {
            out.obstacles.extend(found);
        }
    }
    out.ends_route = false;
    let layer = if change.stay {
        r.layer
    } else {
        change.to_layer
    };
    let areas = super::edges::areas(pcb).at(cursor);
    out.vias = Some(PairVias {
        chains,
        layer,
        width: change.next.0,
        gap: change.next.1,
        stay: change.stay,
        floor: least_gap(pcb, r.pair, layer, &areas),
        areas,
        line: None,
        shrunk: false,
    });
    out
}

/// What a land of Net `net` on `layer` comes too near on the other Net's Track of the
/// current Layer, `placed` as the move would leave it.
fn current_hits(
    pcb: &PcbDocument,
    r: &PairRoute,
    placed: &[Vec<TrackGeometry>; 2],
    net: usize,
    layer: Uuid,
    land: &Shape,
) -> Vec<ClearanceHit> {
    if layer != r.layer {
        return Vec::new();
    }
    let other = r.nets[1 - net];
    placed[1 - net]
        .iter()
        .filter_map(|g| {
            let track = Shape::track(g, r.width);
            let gap = land.distance(&track);
            let own = (land, Some(r.nets[net]));
            breach_between(pcb, own, (&track, Some(other)), layer, gap)
        })
        .map(|(gap, required)| ClearanceHit {
            item: Item::Track { uuid: OWN },
            layer,
            net: Some(other),
            required,
            actual: Nm(gap.max(0.0).floor() as i64),
        })
        .take(1)
        .collect()
}
