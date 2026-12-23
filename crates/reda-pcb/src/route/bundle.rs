//! The Multi-Track Tool's brain: a Bundle, one Track for
//! each of several Nets, routed side by side from one centreline that the cursor steers.
//!
//! - [`start::start_at`], [`start::starts_in`] and [`start::start_of`] find the starts:
//!   one Pad, Via or free Track end per Net on the active Layer.
//! - [`propose`] is one pure function from the route placed so far and the cursor to what
//!   the next click places: until the first click, the Lead-ins from every start, gathered
//!   in the order the starts lie ([`gather`]); then the run ahead from its end, routed as
//!   one body as wide as the whole Bundle in the obstacle mode ([`body`]: pushed, walked
//!   round, clipped or let through, then smoothed), each Track at its offset from the
//!   centreline, at its own Net's width and the rule's least gap to its neighbour,
//!   mitred at every sharp corner and concentric at every arc ([`round`]) with the
//!   spacing exact, every Track checked against the board per Net with the pushed
//!   neighbours in their new places; and at a row of targets the end Lead-ins and what
//!   loop removal takes per Net.
//! - [`commit`] turns the placed route into the steps of one `batch`: loop removal per
//!   Net, the pushed neighbours, then one `pcb.track.add` per Track. Nothing is stored:
//!   the result is ordinary Tracks.
//!
//! The Bundle never splits and never drops a Track along the way. Where the body won't
//! fit, the Track Tool's fallback chain applies (`push` to `walkaround` to `stop`); where
//! a Track the body stands for still breaks a rule, the whole Bundle stops at its last
//! clear point and says it fell back to `stop`. `ignore` and `highlight` place it anyway.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, TrackGeometry, Uuid};
use serde_json::json;

use super::arcs::{self, ArcCorner, Fillet};
use super::loops::{self, LoopOptions, Removal};
use super::pair::{PITCH_SLACK, delta, heading, path_between, rails, same_direction};
use super::parallel;
use super::push::Moved;
use super::stagger::Chain;
use super::tally::Tally;
use super::{
    ARC_RADIUS, Commit, CornerMode, FallbackReason, FellBack, Note, ObstacleMode, Obstacles,
    Posture, Pushed, RouteEnd, RouteVia, SmoothingOptions, Status, Step, corner_path, point,
};
use crate::copper::shape::{BoardShape as _, Shape};
use crate::copper::{ClearanceHit, Copper, Item};
use crate::rules::place::Place;

use super::laid::{LaidPiece, chain_pieces};

mod body;
pub mod change;
pub mod edges;
pub mod gather;
mod propose;
mod round;
mod shrink;
pub mod sizing;
pub mod start;

pub use change::{BundleChange, BundleViaPattern, BundleVias, propose_change};
pub use edges::Edge;
pub use propose::propose;
pub use sizing::{BundlePair, BundleSizing};
pub use start::{BundleStart, Refusal, StartKind, add, start_at, start_of, starts_in, targets_at};

/// The Rule Areas a Bundle from `starts` starts in, whose widths and gaps it takes: those
/// the middle of its starts is in.
pub fn start_areas(pcb: &PcbDocument, starts: &[BundleStart]) -> Vec<Uuid> {
    edges::areas(pcb).at(middle(&starts.iter().map(|s| s.at).collect::<Vec<_>>()))
}

/// A Bundle as placed so far. Each per-Track list is in the order of `starts`.
#[derive(Clone, Debug, PartialEq)]
pub struct BundleRoute {
    pub layer: Uuid,
    /// One start per Track.
    pub starts: Vec<BundleStart>,
    /// Each Track's width.
    pub widths: Vec<Nm>,
    /// One spacing for every gap, raised per gap to its Nets' clearance; `None` takes
    /// each gap at the least the clearance allows.
    pub spacing: Option<Nm>,
    /// What the widths and the spacing follow: on the far side of a Rule Area's edge the
    /// route takes its values from these again ([`edges`]).
    pub sizing: BundleSizing,
    /// The Rule Areas the stretch being routed lies in, which set its values.
    pub areas: Vec<Uuid>,
    /// The stretches placed before the last Rule Area edge the route crossed, first
    /// first: each a route of its own from its starts (or the edge before it) onto the
    /// edge, which this one starts from. Their own `left` is empty.
    pub left: Vec<BundleRoute>,
    /// While a run is fitted onto a Rule Area's edge: each Track's point on it with the
    /// width it goes on at, by Net, which the other Tracks' end Lead-ins keep clear of.
    pub(crate) edge_caps: Vec<(Uuid, Point, Nm)>,
    /// This stretch is narrowed through a tight spot (`pcb.route.auto_shrink`): each Track
    /// at its Net's `min`, each gap the least the clearance allows.
    pub shrunk: bool,
    /// The Tracks left to right across the run, looking along it; empty until the first
    /// click places the Lead-ins.
    pub order: Vec<usize>,
    /// Each Track's centre off the centreline, nm to the left, once placed.
    pub offsets: Vec<f64>,
    /// Each Track's Lead-in, from its start to where its Track joins the run.
    pub lead_ins: Vec<Vec<Point>>,
    /// The placed centreline: none before the first click, then at least one segment.
    pub centre: Vec<Point>,
    /// Each Track's Lead-in at the far end, from the run to its target, once the route
    /// ended on a row of targets.
    pub end_lead_ins: Option<Vec<Vec<Point>>>,
    /// The longest of the Nets' `micro_segment` lengths: no Track's piece is that short.
    pub micro: Nm,
    /// How much more than the rule each gap is: a nanometre in `45_arc`, whose arcs' ends
    /// round to whole nanometres ([`round`]), where the Bundle gathered from its starts.
    pub slack: Nm,
    /// The placed centreline's rounded corners in `45_arc` and `90_arc`, each with the
    /// radius it fitted when placed. Only a corner between two placed segments is here.
    pub centre_arcs: Vec<ArcCorner>,
    /// Every neighbour the placed clicks pushed, in its new place: the board plus every
    /// click's pushes, which the next move works from and the commit writes.
    pub pushed: Vec<Pushed>,
    /// The Differential Pairs riding inside the Bundle as one body: both Nets' starts
    /// neighbours in its order. Known once the first click placed the Lead-ins.
    pub pairs: Vec<BundlePair>,
    /// For a stretch the route left at a Layer change: each Track's Vias, by Track, which
    /// the next stretch goes on from. Empty for the stretch being routed, and for one left
    /// at a Rule Area's edge.
    pub vias: Vec<Chain>,
}

impl BundleRoute {
    /// Where the stretch in hand runs: its Layer and Rule Areas.
    pub fn place(&self) -> Place<'_> {
        Place {
            layer: self.layer,
            areas: &self.areas,
        }
    }

    /// A route on `layer` from `starts`, each Track at its own Net's preferred width there
    /// and each gap the least the clearance allows, with nothing placed.
    pub fn new(pcb: &PcbDocument, layer: Uuid, starts: Vec<BundleStart>) -> BundleRoute {
        BundleRoute::sized(pcb, layer, starts, &BundleSizing::default())
    }

    /// A route on `layer` from `starts` at the spacing and widths `sizing` gives there,
    /// with nothing placed.
    pub fn sized(
        pcb: &PcbDocument,
        layer: Uuid,
        starts: Vec<BundleStart>,
        sizing: &BundleSizing,
    ) -> BundleRoute {
        let micro = starts
            .iter()
            .map(|s| super::smoothing::micro_segment(pcb, Some(s.net)))
            .max()
            .unwrap_or(Nm::ZERO);
        // The values where the route starts: inside a Rule Area that sets them, the area's.
        let areas = start_areas(pcb, &starts);
        BundleRoute {
            layer,
            widths: sizing::widths_in(pcb, &starts, (layer, &areas), sizing),
            spacing: sizing.spacing,
            sizing: *sizing,
            areas,
            left: Vec::new(),
            edge_caps: Vec::new(),
            shrunk: false,
            lead_ins: vec![Vec::new(); starts.len()],
            offsets: vec![0.0; starts.len()],
            starts,
            order: Vec::new(),
            centre: Vec::new(),
            end_lead_ins: None,
            micro,
            slack: Nm::ZERO,
            centre_arcs: Vec::new(),
            pushed: Vec::new(),
            pairs: Vec::new(),
            vias: Vec::new(),
        }
    }

    /// The pair Tracks `a` and `b` (either way round) ride as, if they are one.
    /// The slack (`slack`, the route's or the one it gathers with) the gap between Tracks
    /// `a` and `b` keeps: none between the two Tracks of an [exact](BundlePair::exact)
    /// pair.
    pub(crate) fn slack_between(&self, a: usize, b: usize, slack: Nm) -> Nm {
        if self.pair_of(a, b).is_some_and(|p| p.exact) {
            Nm::ZERO
        } else {
            slack
        }
    }

    pub fn pair_of(&self, a: usize, b: usize) -> Option<&BundlePair> {
        self.pairs
            .iter()
            .find(|p| p.tracks == [a, b] || p.tracks == [b, a])
    }

    /// The gap between Tracks `a` and `b` side by side on the route's Layer inside the
    /// Rule Areas `areas`: a pair's own gap between its two Tracks, else the rule's least
    /// for the two Nets, or `spacing` where that is more.
    pub fn gap_in(
        &self,
        pcb: &PcbDocument,
        (a, b): (usize, usize),
        spacing: Option<Nm>,
        areas: &[Uuid],
    ) -> Nm {
        match self.pair_of(a, b).and_then(|p| pcb.diff_pair(p.pair)) {
            Some(pair) => sizing::pair_gap(pcb, pair, (self.layer, areas)),
            None => sizing::gap_in(
                pcb,
                (self.starts[a].net, self.starts[b].net),
                self.layer,
                spacing,
                areas,
            ),
        }
    }

    /// Every Track's width on `layer` inside the Rule Areas `areas` at the route's sizing,
    /// by Track: a pair's two Tracks at the pair's width.
    pub fn widths_in(&self, pcb: &PcbDocument, (layer, areas): (Uuid, &[Uuid])) -> Vec<Nm> {
        sizing::paired_widths(pcb, &self.starts, &self.pairs, (layer, areas), &self.sizing)
    }

    /// Each Track's Vias the route placed at its Layer changes, by Track: the steps of
    /// each change's chain, in order.
    pub fn via_steps(&self) -> Vec<Vec<Step>> {
        let mut out = vec![Vec::new(); self.starts.len()];
        for stretch in &self.left {
            for (t, chain) in stretch.vias.iter().enumerate() {
                out[t].extend(chain.steps());
            }
        }
        out
    }

    /// Every Via the route placed so far, with its Net: centre and member.
    pub fn placed_vias(&self) -> Vec<(Uuid, Point, RouteVia)> {
        let mut out = Vec::new();
        for stretch in &self.left {
            for (t, chain) in stretch.vias.iter().enumerate() {
                for (at, members) in &chain.centres {
                    out.extend(members.iter().map(|m| (stretch.starts[t].net, *at, *m)));
                }
            }
        }
        out
    }

    /// Every Track joining Staggered Vias the route placed so far, with its Net: Layer,
    /// width and points.
    pub fn via_joins(&self) -> Vec<(Uuid, Uuid, Nm, Vec<Point>)> {
        let mut out = Vec::new();
        for stretch in &self.left {
            for (t, chain) in stretch.vias.iter().enumerate() {
                out.extend(
                    (chain.joins.iter())
                        .map(|j| (stretch.starts[t].net, j.layer, j.width, j.points.clone())),
                );
            }
        }
        out
    }

    /// Whether a click placed anything yet.
    pub fn placed(&self) -> bool {
        !self.order.is_empty()
    }

    /// The Nets, one per Track.
    pub fn nets(&self) -> Vec<Uuid> {
        self.starts.iter().map(|s| s.net).collect()
    }

    /// Each Track along `centre`, one point per centreline point, by Track.
    fn rails(&self, centre: &[Point]) -> Vec<Vec<Point>> {
        lanes(centre, heading(centre), &self.order, &self.offsets)
    }

    /// Whether the run has begun: the first click placed its Lead-ins and a centreline.
    fn running(&self) -> bool {
        !self.centre.is_empty()
    }

    /// Each Track as it commits, by its corners, through every stretch: its Lead-in, its
    /// stretch of the run and its end Lead-in, with corners in line taken out. Every end
    /// of the run is level. In `45_arc` and `90_arc` a rounded corner is an arc
    /// ([`Self::laid`]).
    pub fn tracks(&self) -> Vec<Vec<Point>> {
        let mut out: Vec<Vec<Point>> = vec![Vec::new(); self.starts.len()];
        for stretch in self.stretches() {
            for (t, (points, _)) in stretch.laid().into_iter().enumerate() {
                for p in points {
                    if out[t].last() != Some(&p) {
                        out[t].push(p);
                    }
                }
            }
        }
        out
    }

    /// The route's stretches, first first: those before the Rule Area edges it crossed,
    /// then this one.
    pub fn stretches(&self) -> impl Iterator<Item = &BundleRoute> {
        self.left.iter().chain(std::iter::once(self))
    }

    /// The stretch the route started with, from its starts.
    fn first(&self) -> &BundleRoute {
        self.left.first().unwrap_or(self)
    }

    /// Goes on past a Rule Area's edge: this stretch, ended on the edge, is kept in
    /// [`Self::left`], and the route goes on from the edge's points at its values.
    fn cross(&mut self, edge: &Edge) {
        let mut done = self.clone();
        done.left.clear();
        self.left.push(done);
        for (start, &p) in self.starts.iter_mut().zip(&edge.points) {
            start.at = p;
        }
        self.widths = edge.widths.clone();
        self.offsets = edge.offsets.clone();
        self.areas = edge.areas.clone();
        self.shrunk = edge.shrunk;
        self.lead_ins = edge.points.iter().map(|&p| vec![p]).collect();
        self.centre.clear();
        self.centre_arcs.clear();
        self.end_lead_ins = None;
    }

    /// Each Track as it commits, with its arcs: [`Self::tracks`]'s corners and the arc at
    /// each rounded one.
    pub fn laid(&self) -> Vec<(Vec<Point>, Vec<Fillet>)> {
        if !self.placed() {
            return vec![(Vec::new(), Vec::new()); self.starts.len()];
        }
        if self.centre.is_empty() {
            // Just past a Rule Area's edge: each Track's point on it.
            return self
                .lead_ins
                .iter()
                .map(|lead| (lead.clone(), Vec::new()))
                .collect();
        }
        let fitted = Fitted::of(
            self,
            (&self.order, &self.offsets),
            &self.centre,
            &self.centre_arcs,
        );
        (0..self.starts.len())
            .map(|t| {
                let mut out = self.lead_ins[t].clone();
                out.pop();
                let first = out.len();
                out.extend(&fitted.points[t]);
                if let Some(ends) = &self.end_lead_ins {
                    out.extend(ends[t].iter().skip(1));
                }
                let mut at: Vec<Option<Fillet>> = vec![None; out.len()];
                for f in &fitted.fillets[t] {
                    at[first + f.vertex] = Some(*f);
                }
                let (mut points, fillets) = simplify_drawn(&out, &at);
                super::pair::close_up(&mut points, &fillets, self.end_lead_ins.is_none());
                (points, fillets)
            })
            .collect()
    }

    /// Each Track's copper as it commits, through every stretch: straight pieces and arcs,
    /// in order.
    pub fn geometry(&self) -> Vec<Vec<TrackGeometry>> {
        let mut out: Vec<Vec<TrackGeometry>> = vec![Vec::new(); self.starts.len()];
        for stretch in self.stretches() {
            for (t, (points, fillets)) in stretch.laid().into_iter().enumerate() {
                out[t].extend(arcs::pieces(&points, &fillets).into_iter().map(|(_, g)| g));
            }
        }
        out
    }

    /// Each Track's stretch of the run as placed, one point per centreline point, by
    /// Track: where the Tracks run side by side.
    pub fn run(&self) -> Vec<Vec<Point>> {
        if !self.placed() {
            return vec![Vec::new(); self.starts.len()];
        }
        self.rails(&self.centre)
    }

    /// The distance between the centres of Tracks `a` and `b` in the run.
    pub fn pitch(&self, a: usize, b: usize) -> f64 {
        (self.offsets[a] - self.offsets[b]).abs()
    }
}

/// The Tracks along `centre` at `offsets` (by Track), laid across the run in `order` so
/// that each rounds against its neighbour, by Track. The laying starts from whichever end
/// of `order` is the lower Track: a mirror or a turn of the board reverses `order` but
/// keeps the Tracks, so the same Track rounds on its own and the rest round against it in
/// the same sequence, and the copper turns with the board.
fn lanes(
    centre: &[Point],
    heading: (i64, i64),
    order: &[usize],
    offsets: &[f64],
) -> Vec<Vec<Point>> {
    let sequence = sequence(order);
    let by_place: Vec<f64> = sequence.iter().map(|&t| offsets[t]).collect();
    let laid = rails::lanes(centre, heading, &by_place, true);
    let mut out = vec![Vec::new(); offsets.len()];
    for (&t, lane) in sequence.iter().zip(laid) {
        out[t] = lane;
    }
    out
}

/// A Track's corners `points` with the arc at each rounded one (`fillets`, by corner),
/// corners in line taken out: in line as drawn, a rounded corner by its arc's ends. A
/// straight that runs a nanometre off its leg up to an arc ([`round`]) so keeps the corner
/// it leaves from, where its neighbours' straights leave theirs.
fn simplify_drawn(points: &[Point], fillets: &[Option<Fillet>]) -> (Vec<Point>, Vec<Fillet>) {
    let mut out: Vec<(Point, Option<Fillet>)> = Vec::with_capacity(points.len());
    // Where a corner's drawn piece leaves it, and where the next arrives at it.
    let leaves = |(p, f): (Point, Option<Fillet>)| f.map_or(p, |f| f.to);
    let arrives = |(p, f): (Point, Option<Fillet>)| f.map_or(p, |f| f.from);
    for (&p, &f) in points.iter().zip(fillets) {
        if out
            .last()
            .is_some_and(|&(q, g)| q == p && g.is_none() && f.is_none())
        {
            continue;
        }
        if let [.., a, b] = out[..]
            && b.1.is_none()
        {
            let (a, b, c) = (leaves(a), b.0, arrives((p, f)));
            let u = (i128::from(b.x.0 - a.x.0), i128::from(b.y.0 - a.y.0));
            let v = (i128::from(c.x.0 - b.x.0), i128::from(c.y.0 - b.y.0));
            if u.0 * v.1 == u.1 * v.0 && u.0 * v.0 + u.1 * v.1 > 0 {
                out.pop();
            }
        }
        out.push((p, f));
    }
    let fillets = out
        .iter()
        .enumerate()
        .filter_map(|(vertex, (_, f))| {
            f.filter(|_| vertex > 0 && vertex + 1 < out.len())
                .map(|f| Fillet { vertex, ..f })
        })
        .collect();
    (out.into_iter().map(|(p, _)| p).collect(), fillets)
}

/// How much more than the rule a Bundle that gathers from its starts in `s` lays each gap.
fn slack(s: &BundleSettings) -> Nm {
    Nm(i64::from(s.corner == CornerMode::Deg45Arc))
}

/// The order `lanes` lays `order`'s Tracks in: from whichever end holds the lower Track.
fn sequence(order: &[usize]) -> Vec<usize> {
    let mut sequence: Vec<usize> = order.to_vec();
    if sequence.last() < sequence.first() {
        sequence.reverse();
    }
    sequence
}

/// The Tracks of a centreline: each Track's corners (by Track, one point per centreline
/// point) and the arcs at its rounded ones, concentric with the centreline's.
struct Fitted {
    points: Vec<Vec<Point>>,
    fillets: Vec<Vec<Fillet>>,
    /// The centreline's own arcs.
    centre: Vec<Fillet>,
}

impl Fitted {
    /// The Tracks of `centre` on route `r` in `order` at `offsets`, with an arc at each
    /// corner `corners` rounds.
    fn of(
        r: &BundleRoute,
        (order, offsets): (&[usize], &[f64]),
        centre: &[Point],
        corners: &[ArcCorner],
    ) -> Fitted {
        let points = lanes(centre, heading(centre), order, offsets);
        let reach = order
            .iter()
            .map(|&t| offsets[t].abs())
            .fold(0.0f64, f64::max);
        let width = body::width(&r.widths, order, offsets);
        let fillets = round::centre_fillets(centre, corners, (width, reach, r.micro));
        let lanes = round::lane_fillets(
            centre,
            &points,
            (&sequence(order), offsets, &r.widths, &|a, b| {
                r.slack_between(a, b, r.slack)
            }),
            &fillets,
        );
        Fitted {
            points,
            fillets: lanes,
            centre: fillets,
        }
    }
}

/// The Multi-Track Tool's settings that [`propose`] reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BundleSettings {
    pub mode: ObstacleMode,
    pub corner: CornerMode,
    /// The largest radius of the middle of the Bundle at a bend's arc in `45_arc` and
    /// `90_arc` (`pcb.route.arc_radius`).
    pub arc_radius: Nm,
    pub posture: Posture,
    /// Look-ahead: a click places all but the last centreline segment.
    pub lookahead: bool,
    /// Reaching a row of targets ends the route.
    pub auto_terminate: bool,
    pub loops: LoopOptions,
    /// How the body and the neighbours it pushes are smoothed.
    pub smoothing: SmoothingOptions,
    /// Auto-shrink (`pcb.route.auto_shrink`): where the Bundle won't fit a tight spot,
    /// the spacing drops to the rule's least and the widths to `min` through it.
    pub auto_shrink: bool,
}

impl Default for BundleSettings {
    fn default() -> BundleSettings {
        BundleSettings {
            mode: ObstacleMode::default(),
            corner: CornerMode::default(),
            arc_radius: ARC_RADIUS,
            posture: Posture::default(),
            lookahead: true,
            auto_terminate: true,
            loops: LoopOptions::default(),
            smoothing: SmoothingOptions::default(),
            auto_shrink: false,
        }
    }
}

impl BundleSettings {
    /// The mode the Bundle acts in: `auto` and `auto_multilayer` act as `push`.
    pub fn mode(&self) -> ObstacleMode {
        super::pair::acting(self.mode)
    }

    /// The Corner mode the Lead-ins and the corner paths take: `45_arc` and `90_arc` lay
    /// them as `45` and `90`, the run's arcs fitted to its corners afterwards.
    fn corner(&self) -> CornerMode {
        self.corner.straight()
    }
}

/// One Track in the preview.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BundleTrack {
    /// Placed: its Lead-in and the run placed so far (solid).
    pub placed: Vec<Point>,
    /// What the next click places, from the end of `placed` (translucent).
    pub place: Vec<Point>,
    /// The look-ahead tail the click doesn't place (hollow).
    pub look_ahead: Vec<Point>,
}

/// What the Multi-Track Tool's next click does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BundleProposed {
    /// The Tracks left to right, as the click places them; empty when it places nothing.
    pub order: Vec<usize>,
    /// Each Track's offset from the centreline, by Track.
    pub offsets: Vec<f64>,
    /// The starts whose Lead-in can't reach the Bundle: the first click leaves them out.
    pub left_out: Vec<usize>,
    /// The Lead-ins the first click places, by Track.
    pub lead_ins: Option<Vec<Vec<Point>>>,
    /// The centreline the click places, from where the run ends now (or starts).
    pub place: Vec<Point>,
    /// The look-ahead tail of the centreline.
    pub look_ahead: Vec<Point>,
    /// The centreline out of reach, from where the route stops to the cursor.
    pub blocked: Vec<Point>,
    /// At a row of targets: each Track's Lead-in from the run to its target.
    pub end_lead_ins: Option<Vec<Vec<Point>>>,
    pub status: Status,
    /// The click ends the route on a row of targets.
    pub ends_route: bool,
    /// What loop removal deletes for every Net if the route ends here.
    pub removes: Removal,
    pub note: Option<Note>,
    pub obstacles: Obstacles,
    pub fell_back: Option<FellBack>,
    /// Each Track as the canvas draws it, by Track, an arc as its chords.
    pub tracks: Vec<BundleTrack>,
    /// How many of the placed centreline's points stay when smoothing reshaped the rest:
    /// `place` then starts at the last of them. `None` when it stays as it is.
    pub kept: Option<usize>,
    /// In `45_arc` and `90_arc`, the centreline's rounded corners from where `place`
    /// starts on, each with the radius it fits.
    pub arcs: Vec<ArcCorner>,
    /// Every neighbour moved off its board place once this is placed: those earlier
    /// clicks pushed and those this move pushes, in their new shapes.
    pub pushed: Vec<Pushed>,
    /// The router steps the move took.
    pub steps: u64,
    /// With fresh Lead-ins, how much more than the rule each gap is (`BundleRoute::slack`).
    pub slack: Nm,
    /// The click ends its run at a Rule Area's edge, and the route goes on past it.
    pub edge: Option<Edge>,
    /// With fresh Lead-ins gathered narrowed through a tight spot (auto-shrink): each
    /// Track's width, by Track.
    pub narrow: Option<Vec<Nm>>,
    /// With fresh Lead-ins: the pairs that ride inside the Bundle in the order they
    /// gather in, and each Track's width with them, by Track.
    pub pairs: Option<(Vec<BundlePair>, Vec<Nm>)>,
    /// A Layer change ([`propose_change`]): the Vias the click places, one chain per
    /// Track, and where the route goes on.
    pub vias: Option<BundleVias>,
    /// Why a Layer change places nothing.
    pub refused: Option<super::pair::ChangeRefused>,
}

impl BundleProposed {
    /// Whether the next click places anything.
    pub fn places(&self) -> bool {
        !self.order.is_empty() && (self.place.len() > 1 || self.end_lead_ins.is_some())
    }
}

/// Places what the click places on `route`. The first click leaves out the starts whose
/// Lead-in can't reach the Bundle.
pub fn place(route: &mut BundleRoute, proposed: &BundleProposed) {
    if proposed.order.is_empty() {
        return;
    }
    if let Some(leads) = &proposed.lead_ins {
        route.order = proposed.order.clone();
        route.offsets = proposed.offsets.clone();
        route.slack = proposed.slack;
        route.lead_ins = leads.clone();
        if let Some((pairs, widths)) = &proposed.pairs {
            route.pairs = pairs.clone();
            route.widths = widths.clone();
        }
        if let Some(widths) = &proposed.narrow {
            route.widths = widths.clone();
            route.shrunk = true;
        }
        route.centre.clear();
        route.centre_arcs.clear();
        if !proposed.left_out.is_empty() {
            drop_tracks(route, &proposed.left_out);
        }
    }
    if let Some(kept) = proposed.kept {
        route.centre.truncate(kept);
    }
    for &p in &proposed.place {
        if route.centre.last() != Some(&p) {
            route.centre.push(p);
        }
    }
    // The rounded corners that are corners of the run between two placed segments.
    let n = route.centre.len();
    let inner = route.centre[1.min(n)..n.saturating_sub(1).max(1.min(n))].to_vec();
    route.centre_arcs.retain(|a| inner.contains(&a.at));
    for arc in proposed.arcs.iter().filter(|a| inner.contains(&a.at)) {
        route.centre_arcs.retain(|a| a.at != arc.at);
        route.centre_arcs.push(*arc);
    }
    route.pushed = proposed.pushed.clone();
    if let Some(ends) = &proposed.end_lead_ins {
        route.end_lead_ins = Some(ends.clone());
    }
    if let Some(edge) = &proposed.edge {
        route.cross(edge);
    }
}

/// Places `proposed` on `route` and, where it is a Layer change, goes on from its Vias
/// ([`change::change_layer`]).
pub fn place_change(pcb: &PcbDocument, route: &mut BundleRoute, proposed: &BundleProposed) {
    place(route, proposed);
    if let Some(vias) = &proposed.vias {
        change::change_layer(pcb, route, vias);
    }
}

/// Places `proposed` on `route`, a click toward `cursor` (onto `targets`), and past each
/// Rule Area edge it ends at, the next proposal on toward the same aim
/// ([`edges`]): one click. Returns the last proposal placed, or the one past the last
/// edge that places nothing.
pub fn place_on(
    copper: &Copper,
    pcb: &PcbDocument,
    route: &mut BundleRoute,
    proposed: BundleProposed,
    (cursor, targets): (Point, Option<&[Point]>),
    s: &BundleSettings,
) -> BundleProposed {
    let mut proposed = proposed;
    place(route, &proposed);
    for _ in 0..edges::MAX_EDGES {
        if proposed.edge.is_none() {
            break;
        }
        let next = propose(copper, pcb, route, cursor, targets, s);
        if !next.places() {
            return next;
        }
        place(route, &next);
        proposed = next;
    }
    proposed
}

/// A point along `geometry` from its end `at` (along the tangent, for an arc): the way
/// the Track runs from that end. `None` when `at` is neither end.
fn into_track(geometry: &TrackGeometry, at: Point) -> Option<Point> {
    match *geometry {
        TrackGeometry::Line { from, to } => match at {
            _ if at == from && to != from => Some(to),
            _ if at == to && to != from => Some(from),
            _ => None,
        },
        TrackGeometry::Arc { from, to, sweep } => {
            if at != from && at != to {
                return None;
            }
            let c = reda_model::geom::arc_centre(from, to, sweep);
            let (rx, ry) = (at.x.0 - c.x.0, at.y.0 - c.y.0);
            // Along the sweep from `from`; back against it from `to`.
            let along = if sweep.0 > 0 { (-ry, rx) } else { (ry, -rx) };
            let (dx, dy) = if at == from {
                along
            } else {
                (-along.0, -along.1)
            };
            (dx, dy)
                .ne(&(0, 0))
                .then(|| Point::new(Nm(at.x.0 + dx), Nm(at.y.0 + dy)))
        }
    }
}

/// `route` without the Tracks `gone`, the others renumbered in order.
fn drop_tracks(route: &mut BundleRoute, gone: &[usize]) {
    let kept: Vec<usize> = (0..route.starts.len())
        .filter(|t| !gone.contains(t))
        .collect();
    let new_index = |t: usize| kept.iter().position(|&k| k == t);
    route.starts = kept.iter().map(|&t| route.starts[t]).collect();
    route.widths = kept.iter().map(|&t| route.widths[t]).collect();
    route.offsets = kept.iter().map(|&t| route.offsets[t]).collect();
    route.lead_ins = kept.iter().map(|&t| route.lead_ins[t].clone()).collect();
    route.order = route.order.iter().filter_map(|&t| new_index(t)).collect();
    route.pairs = (route.pairs.iter())
        .filter_map(|p| {
            Some(BundlePair {
                tracks: [new_index(p.tracks[0])?, new_index(p.tracks[1])?],
                ..*p
            })
        })
        .collect();
}

/// The Bundle's Tracks on the board, as [`gather`] and [`parallel::check_run`] see them.
struct Board<'a> {
    copper: &'a Copper,
    pcb: &'a PcbDocument,
    r: &'a BundleRoute,
    order: &'a [usize],
    offsets: &'a [f64],
    leads: &'a [Vec<Point>],
    /// The neighbours pushed so far, in their new places.
    moved: &'a Moved,
    /// The copper of the stretches before the last Rule Area edge, by Net.
    left: &'a [(Uuid, Shape)],
    /// The copper this stretch has placed so far, by Net ([`own_copper`]), which another
    /// Net's Lead-in keeps clear of.
    own: &'a [(Uuid, Shape)],
}

/// The copper of `r`'s stretches before its last Rule Area edge or Layer change on its
/// Layer, their Vias' lands there and the Tracks joining Staggered Vias there, and of the
/// next stretch where the run is fitted onto an edge or Vias: each piece with its Net,
/// which another Net's Track of the Bundle keeps clear of.
fn left_copper(pcb: &PcbDocument, r: &BundleRoute) -> Vec<(Uuid, Shape)> {
    let mut out: Vec<(Uuid, Shape)> = r
        .edge_caps
        .iter()
        .map(|&(net, at, width)| {
            let dot = TrackGeometry::Line { from: at, to: at };
            (net, Shape::track(&dot, width))
        })
        .collect();
    for stretch in &r.left {
        if stretch.layer == r.layer {
            for (t, pieces) in stretch.geometry().iter().enumerate() {
                for g in pieces {
                    out.push((stretch.starts[t].net, Shape::track(g, stretch.widths[t])));
                }
            }
        }
        for (t, chain) in stretch.vias.iter().enumerate() {
            let net = stretch.starts[t].net;
            out.extend(change::chain_copper(pcb, chain, r.layer).map(|s| (net, s)));
        }
    }
    out
}

/// The copper `r`'s stretch has placed so far, its Lead-ins and its run, each piece with
/// its Net: a Lead-in of another Net, into the run or out of it onto targets or Vias,
/// keeps clear of it where the run has come back past itself.
fn own_copper(r: &BundleRoute) -> Vec<(Uuid, Shape)> {
    if !r.running() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (t, (points, fillets)) in r.laid().into_iter().enumerate() {
        let net = r.starts[t].net;
        for (_, g) in arcs::pieces(&points, &fillets) {
            out.push((net, Shape::track(&g, r.widths[t])));
        }
    }
    out
}

impl Board<'_> {
    /// What Track `t`'s piece from `a` to `b` breaks the rules with on the board.
    fn hits(&self, t: usize, a: Point, b: Point) -> Obstacles {
        self.shape_hits(t, &TrackGeometry::Line { from: a, to: b })
    }

    /// [`Board::hits`] for a piece of any geometry, an arc's included.
    fn shape_hits(&self, t: usize, geometry: &TrackGeometry) -> Obstacles {
        let track = (self.r.layer, self.r.widths[t], Some(self.r.starts[t].net));
        let tally = Tally::default();
        let mut found = super::check_geometry(
            self.copper,
            self.pcb,
            track,
            &self.moved.hidden,
            geometry,
            &tally,
        );
        let shape = Shape::track(geometry, self.r.widths[t]);
        found.extend(Obstacles {
            copper: self.moved.shape_hits(self.pcb, track, &shape, &tally),
            ..Obstacles::default()
        });
        found.copper.extend(self.breaches(t, &shape, self.left));
        found
    }

    /// Where Track `t`'s `shape` comes nearer than the clearance to another Net's piece
    /// of `pieces`, the Bundle's own copper: each hit named by that Net's start, as the
    /// copper isn't on the board yet.
    fn breaches(&self, t: usize, shape: &Shape, pieces: &[(Uuid, Shape)]) -> Vec<ClearanceHit> {
        let mut found = Vec::new();
        let net = self.r.starts[t].net;
        for (other, piece) in pieces.iter().filter(|(n, _)| *n != net) {
            let gap = shape.distance(piece);
            if let Some((gap, required)) = crate::copper::breach_between(
                self.pcb,
                (shape, Some(net)),
                (piece, Some(*other)),
                self.r.layer,
                gap,
            ) {
                // Named by the Track's start: the stretch isn't on the board yet.
                let Some(by) = self.r.starts.iter().find(|st| st.net == *other) else {
                    continue;
                };
                found.push(ClearanceHit {
                    item: Item::Track { uuid: by.object },
                    layer: self.r.layer,
                    net: Some(*other),
                    required,
                    actual: Nm(gap.max(0.0).floor() as i64),
                });
            }
        }
        found
    }

    /// Whether Track `t`'s Lead-in `path` keeps clear of the board, has no piece as
    /// short as its Net's micro-segment, and joins the Track it starts on (if it starts on
    /// a free Track end) no sharper than the acute angle rule passes.
    fn sound(&self, t: usize, path: &[Point]) -> bool {
        let net = Some(self.r.starts[t].net);
        !super::smoothing::has_micro_segment(self.pcb, net, path)
            && self.joins_its_track(t, path)
            && self.lead_hits(t, path).is_empty()
    }

    /// Whether Track `t`'s Lead-in `path`, where it leaves the free Track end it starts
    /// on, joins that Track no sharper than the board's acute angle rule passes: one that
    /// doubled back along the Track would make a hairpin where no click is. True for a
    /// path that starts elsewhere, a start on a Pad or Via, and with the rule off.
    fn joins_its_track(&self, t: usize, path: &[Point]) -> bool {
        let start = &self.r.starts[t];
        if start.kind != StartKind::TrackEnd || path.first() != Some(&start.at) {
            return true;
        }
        let (Some(min), Some(&next), Some(into)) = (
            super::smoothing::sharpest_join(self.pcb),
            path.iter().find(|&&p| p != start.at),
            self.pcb
                .track(start.object)
                .and_then(|track| into_track(&track.geometry, start.at)),
        ) else {
            return true;
        };
        super::smoothing::join_angle(into, start.at, next) >= min
    }

    fn path_hits(&self, t: usize, path: &[Point]) -> Obstacles {
        let mut found = Obstacles::default();
        for w in path.windows(2) {
            found.extend(self.hits(t, w[0], w[1]));
        }
        found
    }

    /// What Track `n`'s piece of the run breaks the rules with on the board, and the
    /// other Nets' Lead-ins of this stretch it comes too near: a run turning back past
    /// its own Lead-ins must not cross them.
    fn run_hits(&self, n: usize, a: Point, b: Point) -> Obstacles {
        let mut found = Board::hits(self, n, a, b);
        let net = self.r.starts[n].net;
        let leads: Vec<(Uuid, Shape)> = (self.order.iter())
            .filter(|&&m| m != n && self.r.starts[m].net != net)
            .flat_map(|&m| {
                let width = self.r.widths[m];
                let net = self.r.starts[m].net;
                (self.leads.get(m).into_iter())
                    .flat_map(|lead| lead.windows(2))
                    .map(move |w| {
                        let piece = TrackGeometry::Line {
                            from: w[0],
                            to: w[1],
                        };
                        (net, Shape::track(&piece, width))
                    })
            })
            .collect();
        if !leads.is_empty() {
            let piece = TrackGeometry::Line { from: a, to: b };
            let shape = Shape::track(&piece, self.r.widths[n]);
            found.copper.extend(self.breaches(n, &shape, &leads));
        }
        found
    }

    /// [`Board::path_hits`] for Track `t`'s Lead-in `path`, and what it comes too near of
    /// the other Nets' copper this stretch has placed: a Lead-in leaving the run where it
    /// came back past itself must not cross it.
    fn lead_hits(&self, t: usize, path: &[Point]) -> Obstacles {
        let mut found = self.path_hits(t, path);
        if self.own.is_empty() {
            return found;
        }
        for w in path.windows(2) {
            let shape = Shape::track(
                &TrackGeometry::Line {
                    from: w[0],
                    to: w[1],
                },
                self.r.widths[t],
            );
            found.copper.extend(self.breaches(t, &shape, self.own));
        }
        found
    }

    /// Whether Track `a`'s `pa` and Track `b`'s `pb` keep the clearance between their
    /// Nets: every segment of one from every segment of the other, centre to centre. The
    /// two Tracks of a pair riding inside the Bundle never run beside each other inside
    /// the gaps the pair counts as coupled (`coupling::window`) but off its own gap: that
    /// would read as a coupled stretch at the wrong gap.
    fn apart(&self, a: usize, pa: &[Point], b: usize, pb: &[Point]) -> bool {
        if !self.pair_apart(a, pa, b, pb) {
            return false;
        }
        let r = self.r;
        // The clearance inside the stretch's Rule Areas, and inside any other a piece runs
        // into: a Lead-in that leaves the run near an edge the run doesn't stop at (its
        // widths and gaps the same both sides) runs on in the area past it.
        let mut sets: Vec<Vec<Uuid>> = vec![r.areas.clone()];
        let areas = edges::areas(self.pcb);
        if !areas.is_empty() {
            for p in [pa, pb] {
                for w in p.windows(2) {
                    for (on, _, _) in areas.split_segment(w[0], w[1]) {
                        if !sets.contains(&on) {
                            sets.push(on);
                        }
                    }
                }
            }
        }
        let required = (sets.iter())
            .filter_map(|on| {
                crate::rules::clearance_between_in(
                    self.pcb,
                    Some(r.starts[a].net),
                    Some(r.starts[b].net),
                    Some(r.layer),
                    on,
                )
            })
            .max()
            .unwrap_or(Nm::ZERO);
        let least = (r.widths[a].0 + r.widths[b].0) as f64 / 2.0 + required.0 as f64;
        let segments = |p: &[Point]| -> Vec<(Point, Point)> {
            if p.len() == 1 {
                vec![(p[0], p[0])]
            } else {
                p.windows(2).map(|w| (w[0], w[1])).collect()
            }
        };
        segments(pa).iter().all(|&(p, q)| {
            segments(pb)
                .iter()
                .all(|&(s, t)| rails::segment_distance(p, q, s, t) >= least)
        })
    }
}

impl Board<'_> {
    /// For Tracks `a` and `b` of one pair in the Bundle: whether no piece of `pa` runs
    /// beside a piece of `pb`, parallel and overlapping along, at an edge-to-edge gap
    /// inside the pair's coupling window but more than a nanometre off its gap. Any other
    /// two Tracks: true.
    fn pair_apart(&self, a: usize, pa: &[Point], b: usize, pb: &[Point]) -> bool {
        let r = self.r;
        let Some(pair) = r.pair_of(a, b).and_then(|p| self.pcb.diff_pair(p.pair)) else {
            return true;
        };
        let (lo, hi) = crate::diff_pair::coupling::window(self.pcb, pair, r.place());
        let gap = r.gap_in(self.pcb, (a, b), r.spacing, &r.areas).0 as f64;
        let half = (r.widths[a].0 + r.widths[b].0) as f64 / 2.0;
        let xy = |p: Point| (p.x.0 as f64, p.y.0 as f64);
        pa.windows(2).all(|u| {
            pb.windows(2).all(|w| {
                let ((x0, y0), (x1, y1)) = (xy(u[0]), xy(u[1]));
                let ((s0, t0), (s1, t1)) = (xy(w[0]), xy(w[1]));
                let (dx, dy) = (x1 - x0, y1 - y0);
                let length = dx.hypot(dy);
                let (ex, ey) = (s1 - s0, t1 - t0);
                if length < 1.0 || ex.hypot(ey) < 1.0 {
                    return true;
                }
                let (ux, uy) = (dx / length, dy / length);
                // Parallel, to within a nanometre over the other piece's length.
                if (ux * ey - uy * ex).abs() > 1.0 {
                    return true;
                }
                // Overlapping along.
                let along = |x: f64, y: f64| (x - x0) * ux + (y - y0) * uy;
                let (m0, m1) = (along(s0, t0), along(s1, t1));
                let overlap = m0.max(m1).min(length) - m0.min(m1).max(0.0);
                if overlap <= 1.0 {
                    return true;
                }
                let beside = ((s0 - x0) * -uy + (t0 - y0) * ux).abs() - half;
                !(beside > lo + 1.0 && beside < hi - 1.0 && (beside - gap).abs() > 1.0)
            })
        })
    }
}

impl parallel::Lanes for Board<'_> {
    fn count(&self) -> usize {
        self.r.starts.len()
    }

    fn ends(&self, c: [Point; 2]) -> Vec<Point> {
        lanes(&c, delta(c[0], c[1]), self.order, self.offsets)
            .into_iter()
            .map(|lane| lane.get(1).copied().unwrap_or(c[1]))
            .collect()
    }

    fn hits(&self, n: usize, a: Point, b: Point) -> Obstacles {
        self.run_hits(n, a, b)
    }

    fn least(&self, n: usize, m: usize) -> f64 {
        (self.offsets[n] - self.offsets[m]).abs() - PITCH_SLACK as f64
    }

    fn poor(&self, n: usize, rail: &[Point], end: Point) -> bool {
        let r = self.r;
        let chain = |w: &[Point]| Shape::chain(w, r.widths[n].0 / 2);
        let own: Vec<Shape> = (self.leads[n].windows(2).map(chain))
            .chain(rail.windows(2).map(chain))
            .collect();
        let net = (r.layer, Some(r.starts[n].net));
        super::clipped::poor_end(self.copper, net, &self.moved.hidden, &own, end, r.widths[n])
    }
}

/// How the route's run goes on: from where it is placed, or from fresh Lead-ins.
struct Run {
    order: Vec<usize>,
    offsets: Vec<f64>,
    left_out: Vec<usize>,
    /// The centreline from the run's end (or its fresh start) onward.
    ahead: Vec<Point>,
    lead_ins: Option<Vec<Vec<Point>>>,
    /// The fresh Lead-ins don't keep the rules: the click places nothing.
    blocked: bool,
    end_lead_ins: Option<Vec<Vec<Point>>>,
}

/// The middle of `points`, rounded to the nanometre.
fn middle(points: &[Point]) -> Point {
    let n = points.len().max(1) as f64;
    let (x, y) = points
        .iter()
        .fold((0.0, 0.0), |(x, y), p| (x + p.x.0 as f64, y + p.y.0 as f64));
    Point::new(Nm((x / n).round() as i64), Nm((y / n).round() as i64))
}

/// The gap between two Tracks of `r` side by side: the rule's least, or the route's
/// spacing where that is more.
fn gap_of(pcb: &PcbDocument, r: &BundleRoute) -> impl Fn(usize, usize) -> Nm {
    // Narrowed, each gap is the least the clearance allows.
    let spacing = r.spacing.filter(|_| !r.shrunk);
    move |a, b| r.gap_in(pcb, (a, b), spacing, &r.areas)
}

/// Fresh Lead-ins from the starts for a run that heads for `aim` (onto `targets` when
/// given): the first of the two postures' first directions whose Lead-ins fit, else the
/// first that gathers at all.
fn fresh(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    (aim, targets): (Point, Option<&[Point]>),
    s: &BundleSettings,
) -> Option<(gather::Gathered, (i64, i64))> {
    let starts: Vec<Option<Point>> = r.starts.iter().map(|st| Some(st.at)).collect();
    let from = middle(&r.starts.iter().map(|st| st.at).collect::<Vec<_>>());
    if r.placed() {
        return match r.left.last() {
            Some(before) if !before.vias.is_empty() => past_vias(copper, pcb, r, (aim, targets), s),
            _ => past_edge(copper, pcb, r, s),
        };
    }
    let headings = toward(from, aim, s);
    // A 45° arc's centre is no whole nanometre, and the board measures the gap between
    // two such arcs about one centre a hair either side of exact: a nanometre more than
    // the rule keeps the spacing in `45_arc` ([`round`]).
    let slack = slack(s);
    let rule = gap_of(pcb, r);
    let gap = |a: usize, b: usize| rule(a, b) + r.slack_between(a, b, slack);
    let layout = gather::Layout::Free {
        widths: &r.widths,
        gap: &gap,
    };
    let mut first: Option<(gather::Gathered, (i64, i64))> = None;
    for heading in headings {
        let found = with_board(copper, pcb, r, |board| {
            gather::gather(
                &starts,
                heading,
                (s.corner(), r.micro),
                &layout,
                &|t, p| board.sound(t, p),
                &|a, pa, b, pb| board.apart(a, pa, b, pb),
            )
        });
        if found.fits.is_some() {
            return Some((found, heading));
        }
        if first.is_none() && found.shortest.is_some() {
            first = Some((found, heading));
        }
    }
    first
}

/// The first directions of the corner paths from `from` to `aim`, in the posture and the
/// other.
fn toward(from: Point, aim: Point, s: &BundleSettings) -> Vec<(i64, i64)> {
    let mut headings: Vec<(i64, i64)> = Vec::new();
    for posture in [s.posture, s.posture.flipped()] {
        let path = corner_path(from, aim, s.corner(), posture);
        if let [a, b, ..] = path[..]
            && !headings.contains(&delta(a, b))
        {
            headings.push(delta(a, b));
        }
    }
    headings
}

/// The directions of the straight lines to `aim` that pass `from` at 0, `step`, 2 × `step`
/// and so on up to `far` nm, on either side, the nearest first.
fn past(from: Point, aim: Point, (step, far): (f64, f64)) -> Vec<(i64, i64)> {
    let d = delta(from, aim);
    let (x, y) = (d.0 as f64, d.1 as f64);
    let length = x.hypot(y);
    let mut out = vec![d];
    let mut aside = step.max(1.0);
    while aside < (far + step).min(length) {
        for off in [aside, -aside] {
            // The line leaves `aim` turned by the angle whose sine is `off` over `length`.
            let (sin, cos) = (off / length, (1.0 - (off / length).powi(2)).sqrt());
            out.push((
                (x * cos - y * sin).round() as i64,
                (x * sin + y * cos).round() as i64,
            ));
        }
        aside += step.max(1.0);
    }
    out
}

/// The Lead-ins of the stretch past a Layer change, from the Vias:
/// the Tracks gather again in the route's order.
/// On the way the run came in, as past an edge, where the run gets to `aim` (ends on
/// `targets`) from there; else toward `aim`, the run beside the Vias as far as the
/// Lead-ins need ([`gather::Layout::Aside`]): the Vias stand square across the way the
/// run came, so a run going on at 45° or 90° to it can't pass between them. In Any Angle,
/// where the run is one straight piece to `aim`, it turns as it moves aside ([`past`]).
/// Failing
/// that, the first way that gets to `aim` short of `targets`, else the first way toward
/// `aim` that gathers at all, whose Lead-ins say what is in the way.
fn past_vias(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    (aim, targets): (Point, Option<&[Point]>),
    s: &BundleSettings,
) -> Option<(gather::Gathered, (i64, i64))> {
    // A way whose last piece is too short for its corner's mitres folds the inner Tracks
    // where the run ends.
    let towards = |g: &gather::Gathering, heading: (i64, i64)| {
        let reach = g.offsets.iter().fold(0.0f64, |m, o| m.max(o.abs()));
        g.centre == aim
            || path_between(g.centre, aim, (s.corner(), s.posture), Some(heading), None)
                .map(|p| rails::dedup(&p))
                .is_some_and(|p| {
                    p.len() > 1 && !propose::cramped_to_its_end(&p, reach, r.micro.0 as f64)
                })
    };
    let ends = |g: &gather::Gathering, heading: (i64, i64)| match targets {
        Some(targets) => {
            let way = (g.centre, Some(heading));
            ending(copper, pcb, r, (&g.order, &g.offsets), way, targets, s).is_some()
        }
        None => towards(g, heading),
    };
    // The first way that gets there, and the first that only gets toward it.
    let mut near: Option<(gather::Gathered, (i64, i64))> = None;
    let mut judge = |found: gather::Gathered, heading: (i64, i64)| {
        let g = found.fits.as_ref()?;
        if ends(g, heading) {
            return Some((found, heading));
        }
        if near.is_none() && towards(g, heading) {
            near = Some((found, heading));
        }
        None
    };
    let straight = past_edge(copper, pcb, r, s);
    if let Some((found, heading)) = straight.clone()
        && let Some(done) = judge(found, heading)
    {
        return Some(done);
    }
    let before = r.left.last()?;
    let land = (before.vias.iter())
        .flat_map(|c| &c.centres)
        .flat_map(|(_, members)| members.iter())
        .filter(|m| super::pair::change::spans(pcb, m.span, r.layer))
        .map(|m| m.diameter.on(m.span, r.layer).0)
        .max()
        .unwrap_or(0);
    let pitch = (r.order.windows(2))
        .map(|w| r.pitch(w[0], w[1]))
        .fold(0.0f64, f64::max);
    let starts: Vec<Option<Point>> = r.starts.iter().map(|st| Some(st.at)).collect();
    let from = middle(&r.starts.iter().map(|st| st.at).collect::<Vec<_>>());
    let room = land as f64 / 2.0 + pitch;
    let any = s.corner().straight() == CornerMode::Any;
    let headings = if any {
        let reach = (r.starts.iter()).map(|st| start_distance(from, st.at));
        let half = r.offsets.iter().fold(0.0f64, |m, o| m.max(o.abs()));
        let far = reach.fold(0.0, f64::max) + half + room;
        past(from, aim, (pitch / 2.0, far))
    } else {
        toward(from, aim, s)
    };
    let mut first = None;
    for heading in headings {
        let layout = gather::Layout::Aside {
            order: &r.order,
            offsets: &r.offsets,
            room,
            through: any.then_some(aim),
            goes: &|g| ends(g, heading),
        };
        let found = with_board(copper, pcb, r, |board| {
            gather::gather(
                &starts,
                heading,
                (s.corner(), r.micro),
                &layout,
                &|t, p| board.sound(t, p),
                &|a, pa, b, pb| board.apart(a, pa, b, pb),
            )
        });
        if first.is_none() && found.shortest.is_some() {
            let blocked = gather::Gathered {
                fits: None,
                shortest: found.shortest.clone(),
                left_out: found.left_out.clone(),
            };
            first = Some((blocked, heading));
        }
        if let Some(done) = judge(found, heading) {
            return Some(done);
        }
    }
    near.or(first).or(straight)
}

/// The Lead-ins of the stretch past a Rule Area's edge, from the Tracks' points on it, in
/// the route's order at its offsets there, leaving the way the stretch before arrived.
fn past_edge(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    s: &BundleSettings,
) -> Option<(gather::Gathered, (i64, i64))> {
    let before = &r.left.last()?.centre;
    let [.., a, b] = before[..] else {
        return None;
    };
    let heading = delta(a, b);
    let starts: Vec<Option<Point>> = r.starts.iter().map(|st| Some(st.at)).collect();
    let layout = gather::Layout::Fixed {
        order: &r.order,
        offsets: &r.offsets,
        laid: true,
        through: None,
    };
    let found = with_board(copper, pcb, r, |board| {
        gather::gather(
            &starts,
            heading,
            (s.corner(), r.micro),
            &layout,
            &|t, p| board.sound(t, p),
            &|a, pa, b, pb| board.apart(a, pa, b, pb),
        )
    });
    // Past an edge no Track is left out.
    let found = if found.left_out.is_empty() {
        found
    } else {
        gather::Gathered {
            fits: None,
            ..found
        }
    };
    Some((found, heading))
}

/// Runs `f` on a [`Board`] for `r` that checks Tracks on their own (no order yet), with
/// the neighbours it pushed so far in their new places.
fn with_board<T>(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    f: impl FnOnce(&Board<'_>) -> T,
) -> T {
    let moved = Moved::of(&r.pushed);
    let board = Board {
        copper,
        pcb,
        r,
        order: &r.order,
        offsets: &r.offsets,
        leads: &r.lead_ins,
        moved: &moved,
        left: &left_copper(pcb, r),
        own: &own_copper(r),
    };
    f(&board)
}

/// `end` moved onto the 0°, 45° or 90° line from `from` it lies beside by no more than
/// `micro` (a few nanometres at least): the middle of targets set out about that line
/// rounds off it, and the corner path there would turn for a piece too short to lay. The
/// end Lead-ins take up the step.
fn level(from: Point, end: Point, micro: Nm) -> Point {
    let d = delta(from, end);
    let (x, y) = (d.0.abs(), d.1.abs());
    let off = x.min(y).min((x - y).abs());
    if off == 0 || off > micro.0.max(4) || x.max(y) <= off {
        return end;
    }
    let to = if off == x {
        (0, d.1)
    } else if off == y {
        (d.0, 0)
    } else {
        // Half the step from each, rounded to stay on the line.
        let k = (x + y) / 2;
        (k * d.0.signum(), k * d.1.signum())
    };
    Point::new(Nm(from.x.0 + to.0), Nm(from.y.0 + to.1))
}

/// `centre` without the points it only runs out to and back from, as smoothing lays it.
fn unfolded(centre: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(centre.len());
    for &p in centre {
        while let [.., a, b] = out[..] {
            let (u, w) = (delta(a, b), delta(b, p));
            let cross = i128::from(u.0) * i128::from(w.1) - i128::from(u.1) * i128::from(w.0);
            if cross != 0 {
                break;
            }
            out.pop();
        }
        out.push(p);
    }
    rails::dedup(&out)
}

/// The end of a run from `from` (leaving in `leave`, when fresh) onto `targets` (by
/// Track), the Tracks in `order` at `offsets`: the centreline to where the end Lead-ins
/// meet it, and the end Lead-ins. `None` when no shape fits or the targets don't lie
/// across the run in the Bundle's order.
fn ending(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    (order, offsets): (&[usize], &[f64]),
    (from, leave): (Point, Option<(i64, i64)>),
    targets: &[Point],
    s: &BundleSettings,
) -> Option<(Vec<Point>, Vec<Vec<Point>>)> {
    let mean = middle(targets);
    let end = match s.corner().straight() {
        CornerMode::Any => mean,
        _ => level(from, mean, r.micro),
    };
    // Seen from the targets the run comes the other way: the order and the sides turn.
    let back: Vec<usize> = order.iter().rev().copied().collect();
    let mirrored: Vec<f64> = offsets.iter().map(|o| -o).collect();
    let at: Vec<Option<Point>> = targets.iter().map(|&p| Some(p)).collect();
    // Where the leg's two pieces can't step onto the targets' middle, the run goes straight
    // on in among them (a fresh one as it leaves), and the end Lead-ins take up the step.
    let way = leave.unwrap_or_else(|| {
        let d = delta(from, mean);
        if d.0.abs() >= d.1.abs() {
            (d.0.signum(), 0)
        } else {
            (0, d.1.signum())
        }
    });
    let straight = Some(way)
        .filter(|&d| {
            s.corner().straight() != CornerMode::Any && d != (0, 0) && rails::octilinear(d)
        })
        .map(|d| (change::along_line(from, d, mean), Some(from)))
        .filter(|&(p, _)| {
            let far = |q: Point| start_distance(mean, q);
            far(p) < targets.iter().map(|&q| far(q)).fold(0.0, f64::max)
        });
    [s.posture, s.posture.flipped()]
        .into_iter()
        .map(|posture| (posture, end, None))
        .chain(straight.map(|(p, through)| (s.posture, p, through)))
        .find_map(|(posture, end, through)| {
            let towards = corner_path(from, end, s.corner(), posture);
            let n = towards.len();
            if n < 2 || leave.is_some_and(|d| !same_direction(delta(towards[0], towards[1]), d)) {
                return None;
            }
            let arrive = delta(towards[n - 2], towards[n - 1]);
            let layout = gather::Layout::Fixed {
                order: &back,
                offsets: &mirrored,
                laid: false,
                through,
            };
            let found = with_board(copper, pcb, r, |board| {
                gather::gather(
                    &at,
                    (-arrive.0, -arrive.1),
                    (s.corner(), r.micro),
                    &layout,
                    &|t, p| board.sound(t, p),
                    &|a, pa, b, pb| board.apart(a, pa, b, pb),
                )
            });
            let fitted = found.fits?;
            let run = path_between(
                from,
                fitted.centre,
                (s.corner(), posture),
                leave,
                Some(arrive),
            )?;
            // A last piece shorter than its corner's mitres folds the inner Tracks.
            let reach = offsets.iter().fold(0.0f64, |m, o| m.max(o.abs()));
            if run.len() < 2
                || propose::cramped_to_its_end(&rails::dedup(&run), reach, r.micro.0 as f64)
            {
                return None;
            }
            // Fitted again onto where the run laid ends each Track: its lanes round
            // against each other from the first Track, the gathering's from the last,
            // and the end Lead-ins must meet the Tracks as they are, or a joint a
            // nanometre off brings two of them under their clearance. Either way round
            // the Bundle turns the same.
            let mut centre = r.centre.clone();
            centre.pop();
            centre.extend(&run);
            let centre = rails::dedup(&centre);
            // A step shorter than a pair's pitch puts one of its Tracks past it while the
            // other is still before it, beside each other off the pair's gap.
            if !r.pairs.is_empty() {
                let run_now = unfolded(&centre);
                let laid = lanes(&run_now, heading(&run_now), order, offsets);
                let level = with_board(copper, pcb, r, |board| {
                    (order.windows(2))
                        .all(|w| board.pair_apart(w[0], &laid[w[0]], w[1], &laid[w[1]]))
                });
                if !level {
                    return None;
                }
            }
            let laid = lanes(&centre, heading(&centre), order, offsets);
            let joints: Vec<Point> = laid
                .iter()
                .map(|lane| lane.last().copied().unwrap_or(fitted.centre))
                .collect();
            let joined = gather::Layout::Joined {
                order: &back,
                offsets: &mirrored,
                centre: fitted.centre,
                joints: &joints,
            };
            let found = with_board(copper, pcb, r, |board| {
                gather::gather(
                    &at,
                    (-arrive.0, -arrive.1),
                    (s.corner(), r.micro),
                    &joined,
                    &|t, p| board.sound(t, p),
                    &|a, pa, b, pb| board.apart(a, pa, b, pb),
                )
            });
            let lead = found.fits?;
            let ends = lead
                .paths
                .into_iter()
                .map(|mut p| {
                    p.reverse();
                    p
                })
                .collect();
            Some((run, ends))
        })
}

/// The run ahead of `r` towards `cursor`, onto `targets` when given.
fn run(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    cursor: Point,
    targets: Option<&[Point]>,
    s: &BundleSettings,
) -> Option<Run> {
    let aim = targets.map_or(cursor, middle);
    let (order, offsets, left_out, from, leave, lead_ins, blocked) = if r.running() {
        let from = *r.centre.last()?;
        (
            r.order.clone(),
            r.offsets.clone(),
            Vec::new(),
            from,
            None,
            None,
            false,
        )
    } else {
        let (found, heading) = fresh(copper, pcb, r, (aim, targets), s)?;
        let blocked = found.fits.is_none();
        let g = found.fits.or(found.shortest)?;
        (
            g.order,
            g.offsets,
            found.left_out,
            g.centre,
            Some(heading),
            Some(g.paths),
            blocked,
        )
    };
    if let Some(targets) = targets
        && !blocked
        && left_out.is_empty()
        && let Some((ahead, ends)) = ending(
            copper,
            pcb,
            r,
            (&order, &offsets),
            (from, leave),
            targets,
            s,
        )
    {
        return Some(Run {
            order,
            offsets,
            left_out,
            ahead,
            lead_ins,
            blocked,
            end_lead_ins: Some(ends),
        });
    }
    let ahead = match leave {
        // A fresh run leaves in the Lead-ins' direction, or waits at its start.
        Some(d) => path_between(from, cursor, (s.corner(), s.posture), Some(d), None)
            .filter(|p| p.len() > 1)
            .unwrap_or_else(|| vec![from]),
        None => corner_path(from, cursor, s.corner(), s.posture),
    };
    Some(Run {
        order,
        offsets,
        left_out,
        ahead,
        lead_ins,
        blocked,
        end_lead_ins: None,
    })
}

/// The fallback a blocked Bundle reports in `mode`: the pushing and walking modes stop.
fn fell_back(mode: ObstacleMode) -> Option<FellBack> {
    matches!(
        mode,
        ObstacleMode::Push | ObstacleMode::HugPush | ObstacleMode::Walkaround
    )
    .then_some(FellBack {
        to: ObstacleMode::Stop,
        reason: FallbackReason::Blocked,
    })
}

/// The targets an auto-terminate at `cursor` ends on for `r`, its Tracks in `order` at
/// `offsets`.
fn auto_targets(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    (order, offsets): (&[usize], &[f64]),
    cursor: Point,
) -> Option<Vec<Point>> {
    targets_at(copper, pcb, (&r.starts, order), r.layer, cursor, |a, b| {
        (offsets[a] - offsets[b]).abs()
    })
}

/// What loop removal takes when the route joins its starts to `ends` (by Track): each
/// Net's old path on its own. A Net whose old path must stay keeps it, with its note.
fn removal(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    (ends, end_layer): (&[Point], Uuid),
    options: &LoopOptions,
) -> (Removal, Option<Note>) {
    let mut out = Removal::default();
    let mut note = None;
    for (t, start) in r.starts.iter().enumerate() {
        let (removes, why) = loops::plan(
            pcb,
            copper,
            start.net,
            RouteEnd {
                layer: r.layer,
                at: start.at,
            },
            RouteEnd {
                layer: end_layer,
                at: ends[t],
            },
            r.widths[t],
            options,
        );
        if why.is_some() {
            note = note.or(why);
            continue;
        }
        out.objects.extend(removes.objects);
        out.keep.extend(removes.keep);
        out.removed.extend(removes.removed);
    }
    out.objects.sort();
    out.objects.dedup();
    (out, note)
}

/// `r` as [`commit`] lays it: sharp where a rounded corner's arcs would break the rules,
/// and a free end that would be a poor connection dropped back.
pub fn as_laid(copper: &Copper, pcb: &PcbDocument, r: &BundleRoute) -> BundleRoute {
    let mut r = arcs_kept(copper, pcb, r);
    // The stretches before a Rule Area's edge each end on it, as laid when they were.
    r.left = r
        .left
        .iter()
        .map(|stretch| {
            let stretch = BundleRoute {
                pushed: r.pushed.clone(),
                ..stretch.clone()
            };
            arcs_kept(copper, pcb, &stretch)
        })
        .collect();
    if r.end_lead_ins.is_some() || !r.running() {
        return r;
    }
    let changed = r.left.last().is_some_and(|l| !l.vias.is_empty());
    parallel::trim_free_end(
        r,
        |out: &mut BundleRoute| {
            // From a run of one leg after a Layer change, the route goes back to its Vias.
            if changed && (1..=2).contains(&out.centre.len()) {
                out.centre.clear();
                out.centre_arcs.clear();
                out.lead_ins = out.starts.iter().map(|st| vec![st.at]).collect();
                return true;
            }
            if out.centre.len() <= 2 {
                return false;
            }
            out.centre.pop();
            let n = out.centre.len();
            let inner = if n > 2 {
                out.centre[1..n - 1].to_vec()
            } else {
                Vec::new()
            };
            out.centre_arcs.retain(|a| inner.contains(&a.at));
            true
        },
        |r| poor_end(copper, r),
        |r| sound_end(copper, pcb, r),
    )
}

/// `r` with only the rounded corners whose arcs keep the rules with every neighbour
/// where the route leaves it, and with the Bundle's other Tracks: a later click may have
/// pushed one into the inside of an earlier bend, or brought the run back past it, which
/// then commits sharp, its spacing still exact.
fn arcs_kept(copper: &Copper, pcb: &PcbDocument, r: &BundleRoute) -> BundleRoute {
    let mut out = r.clone();
    if !r.running() || r.centre_arcs.is_empty() {
        return out;
    }
    let moved = Moved::of(&r.pushed);
    let board = Board {
        copper,
        pcb,
        r,
        order: &r.order,
        offsets: &r.offsets,
        leads: &r.lead_ins,
        moved: &moved,
        left: &left_copper(pcb, r),
        own: &own_copper(r),
    };
    out.centre_arcs = round::kept(
        pcb,
        r,
        (&r.order, &r.offsets),
        &r.centre,
        &r.centre_arcs,
        &|t, arc| !board.shape_hits(t, arc).is_empty(),
    );
    out
}

/// Whether any Track of `r` ends in a poor connection with its own copper, the lines it
/// pushed in their new places.
fn poor_end(copper: &Copper, r: &BundleRoute) -> bool {
    let hidden: Vec<Uuid> = r.pushed.iter().flat_map(|p| p.objects()).collect();
    r.laid().iter().enumerate().any(|(t, (points, fillets))| {
        let pieces = arcs::pieces(points, fillets);
        let Some(((_, last), before)) = pieces.split_last() else {
            return false;
        };
        let own: Vec<Shape> = before
            .iter()
            .map(|(_, g)| Shape::track(g, r.widths[t]))
            .collect();
        super::clipped::poor_end(
            copper,
            (r.layer, Some(r.starts[t].net)),
            &hidden,
            &own,
            last.ends().1,
            r.widths[t],
        )
    })
}

/// Whether every Track's last piece runs on in the run's last direction, longer than a
/// micro-segment, and keeps the rules with the board and what `r` pushed.
fn sound_end(copper: &Copper, pcb: &PcbDocument, r: &BundleRoute) -> bool {
    // With nothing after a Layer change, the route ends soundly at its Vias.
    if !r.running() {
        return r.left.last().is_some_and(|l| !l.vias.is_empty());
    }
    let n = r.centre.len();
    let way = delta(r.centre[n - 2], r.centre[n - 1]);
    with_board(copper, pcb, r, |board| {
        r.tracks().iter().enumerate().all(|(t, points)| {
            let [.., a, b] = points.as_slice() else {
                return false;
            };
            let along =
                (b.x.0 - a.x.0) as i128 * way.0 as i128 + (b.y.0 - a.y.0) as i128 * way.1 as i128;
            along > 0
                && start_distance(*a, *b) > r.micro.0 as f64
                && board.hits(t, *a, *b).is_empty()
        })
    })
}

fn start_distance(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64)
}

/// The route's own copper as `laid` ([`as_laid`]) commits it, stretch by stretch: one
/// Track per Net on the stretch's Layer at its width, then the Vias the route left it by
/// and the Tracks joining Staggered Vias.
pub fn laid_pieces(laid: &BundleRoute) -> Vec<LaidPiece> {
    let mut out = Vec::new();
    for stretch in laid.stretches() {
        for (t, (points, fillets)) in stretch.laid().into_iter().enumerate() {
            if points.len() < 2 {
                continue;
            }
            out.push(LaidPiece::Track {
                net: stretch.starts[t].net,
                layer: stretch.layer,
                width: stretch.widths[t],
                points,
                fillets,
            });
        }
        for (t, chain) in stretch.vias.iter().enumerate() {
            out.extend(chain_pieces(stretch.starts[t].net, chain));
        }
    }
    out
}

/// The steps that commit `r`, one `batch`: loop removal's deletes and kept pieces for each
/// Net, then one `pcb.track.add` per Track.
pub fn commit(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    options: &LoopOptions,
) -> Commit {
    commit_laid(copper, pcb, &as_laid(copper, pcb, r), options)
}

/// [`commit`] for a route already [laid](as_laid).
pub fn commit_laid(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    options: &LoopOptions,
) -> Commit {
    let mut out = Commit::default();
    let tracks = r.tracks();
    if tracks.iter().all(|t| t.len() < 2) {
        return out;
    }
    let ends: Vec<Point> = (0..r.starts.len())
        .map(|t| *tracks[t].last().unwrap_or(&r.starts[t].at))
        .collect();
    let (removes, note) = removal(copper, pcb, r.first(), (&ends, r.layer), options);
    out.removes = removes;
    out.note = note;
    out.steps.extend(out.removes.deletes(pcb));
    for piece in &out.removes.keep {
        let mut from = point(piece.from);
        if piece.sweep.0 != 0 {
            from["sweep"] = json!(piece.sweep.0);
        }
        out.steps.push(json!({"id": "pcb.track.add", "params": {
            "net": piece.net, "layer": piece.layer,
            "points": [from, point(piece.to)], "width": piece.width.0,
        }}));
    }
    for line in &r.pushed {
        out.steps.extend(super::push::commit_line(line));
    }
    out.route_start = out.steps.len();
    out.steps.extend(laid_pieces(r).iter().map(LaidPiece::step));
    out
}

/// The first click a Bundle route couldn't reach: its index, where the route stopped and
/// what was in the way.
pub type Unreached = (usize, Point, Obstacles);

/// A Bundle route through `clicks` (centreline points) and onto `end` (one target per
/// Net) when given, as the Tool places it with no cursor: [`route_changing`] with no
/// Layer change.
pub fn route_clicks(
    copper: &Copper,
    pcb: &PcbDocument,
    route: BundleRoute,
    clicks: &[Point],
    end: Option<&[(Uuid, Point)]>,
    settings: &BundleSettings,
) -> (BundleRoute, Vec<(usize, FellBack)>, Option<Unreached>) {
    let clicks: Vec<BundleClick> = clicks
        .iter()
        .map(|&at| BundleClick { at, change: None })
        .collect();
    route_changing(copper, pcb, route, &clicks, end, settings)
}

/// Where `route` has got to: the end of its centreline, or with none placed yet, the
/// middle of where its Tracks start (its starts, or the Vias or edge it goes on from).
fn reached_point(route: &BundleRoute) -> Point {
    route
        .centre
        .last()
        .copied()
        .unwrap_or_else(|| middle(&route.starts.iter().map(|s| s.at).collect::<Vec<_>>()))
}

/// One click of a Bundle route: a point of the centreline, and a Layer change there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleClick {
    pub at: Point,
    pub change: Option<BundleChange>,
}

/// A Bundle route through `clicks` and onto `end` (one target per Net) when given, as the
/// Tool places it with no cursor: one `propose` (or [`propose_change`]) per click,
/// look-ahead and auto-terminate off. Stops at the first click it can't reach.
pub fn route_changing(
    copper: &Copper,
    pcb: &PcbDocument,
    mut route: BundleRoute,
    clicks: &[BundleClick],
    end: Option<&[(Uuid, Point)]>,
    settings: &BundleSettings,
) -> (BundleRoute, Vec<(usize, FellBack)>, Option<Unreached>) {
    let s = BundleSettings {
        lookahead: false,
        auto_terminate: false,
        ..*settings
    };
    let mut fell = Vec::new();
    let aims: Vec<(Point, bool, Option<&BundleChange>)> = clicks
        .iter()
        .map(|c| (c.at, false, c.change.as_ref()))
        .chain(end.map(|e| {
            (
                middle(&e.iter().map(|x| x.1).collect::<Vec<_>>()),
                true,
                None,
            )
        }))
        .collect();
    for (index, (at, ending, change)) in aims.into_iter().enumerate() {
        // The targets by Track, for the Tracks the route has now.
        let targets: Option<Vec<Point>> = end.filter(|_| ending).and_then(|e| {
            route
                .starts
                .iter()
                .map(|st| e.iter().find(|x| x.0 == st.net).map(|x| x.1))
                .collect()
        });
        if ending && targets.is_none() {
            let to = reached_point(&route);
            return (route, fell, Some((index, to, Obstacles::default())));
        }
        if let Some(change) = change {
            let proposed = propose_change(copper, pcb, &route, at, change, &s);
            if let Some(f) = proposed.fell_back {
                fell.push((index, f));
            }
            if proposed.vias.is_none() || !proposed.places() {
                // The run as far as it goes, for `partial`.
                if proposed.places() {
                    place(&mut route, &proposed);
                }
                let to = reached_point(&route);
                return (route, fell, Some((index, to, proposed.obstacles)));
            }
            place_change(pcb, &mut route, &proposed);
            continue;
        }
        let proposed = propose(copper, pcb, &route, at, targets.as_deref(), &s);
        if let Some(f) = proposed.fell_back {
            fell.push((index, f));
        }
        let proposed = place_on(
            copper,
            pcb,
            &mut route,
            proposed,
            (at, targets.as_deref()),
            &s,
        );
        if let Some(f) = proposed.fell_back.filter(|_| proposed.places()) {
            fell.push((index, f));
        }
        fell.dedup();
        let reached =
            proposed.blocked.is_empty() && (!ending || proposed.ends_route) && proposed.places();
        if !reached {
            let to = reached_point(&route);
            return (route, fell, Some((index, to, proposed.obstacles)));
        }
    }
    (route, fell, None)
}
