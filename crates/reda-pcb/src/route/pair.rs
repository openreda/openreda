//! The Differential Pair Tool's brain: both
//! Tracks of a pair routed at once from one centreline.
//!
//! - [`start_at`] finds what a click starts on: a Pad, Via or free Track end of either
//!   Net, a Ratsnest line, or the middle of a straight coupled stretch, with the nearest
//!   partner of the same kind on the other Net.
//! - [`propose`] is one pure function from the route placed so far and the cursor to what
//!   the next click places: the two Lead-ins (until the first click), the centreline ahead
//!   routed as one body two Tracks wide in the obstacle mode ([`body`]: pushed, walked
//!   round, clipped or let through, then smoothed), each Track offset half the pitch to its
//!   side, mitred at every sharp corner and concentric at every arc, both Tracks checked
//!   against the board per Net with the pushed neighbours in their new places, and at a
//!   target pair the end Lead-ins and what loop removal takes per Net.
//! - [`commit`] turns the placed route into the steps of one `batch`: the split Tracks,
//!   loop removal for both Nets (an old path goes only when both can go), the pushed
//!   neighbours, then one `pcb.track.add` per Net. Nothing is stored on the Tracks.
//!
//! `auto` and `auto_multilayer` act as `push`. Where the body won't fit, the Track Tool's
//! fallback chain applies (`push` to `walkaround` to `stop`); where a Track the body
//! stands for still breaks a rule, the pair stops at its last clear point and says it
//! fell back to `stop`.

use reda_model::geom::{Nm, Point};
use reda_model::{DiffPair, PcbDocument, TrackGeometry, Uuid};
use serde_json::json;

use super::arcs::{self, ArcCorner, Fillet, Part};
use super::loops::{self, LoopOptions, Removal};
use super::parallel;
use super::push::Moved;
use super::tally::Tally;
use super::{
    ARC_RADIUS, Commit, CornerMode, FallbackReason, FellBack, Note, ObstacleMode, Obstacles,
    Posture, Pushed, RouteEnd, Smoothing, SmoothingOptions, Status, corner_path, point,
};
use crate::copper::shape::{BoardShape as _, Shape};
use crate::copper::{ClearanceHit, Copper};
use crate::diff_pair::coupling;
use crate::rules::place::Place;

mod body;
pub(super) mod centre;
pub(super) mod change;
mod commit;
pub(super) mod edges;
mod leads;
mod propose;
pub mod rails;
mod shrink;
mod sizing;
mod split;
pub(super) mod start;
mod tight;

use self::rails::Pitch;
use centre::*;
use commit::removal;
use leads::*;

pub use change::{
    ChangeRefused, LeftLayer, OWN, PairChange, PairViaPattern, PairVias, places, propose_change,
};
pub use commit::{as_laid, commit, commit_laid, laid_pieces};
pub use edges::{MAX_STRETCHES, is_edge};
pub use propose::propose;
pub use rails::Side;
pub use sizing::{
    PairLimits, PairSizing, clip, least_gap, limits_in, mode_in_force, mode_value, next_mode,
    picked, resize, sized_in,
};
pub use start::{PairStart, Refusal, StartKind, beside, start_at, targets_at};

/// The Rule Areas a pair starting at `start` runs in, whose width and gap it takes.
pub fn stretch_areas(pcb: &PcbDocument, start: &PairStart) -> Vec<Uuid> {
    edges::areas(pcb).at(rails::midpoint(start.at))
}

/// [`stretch_areas`] at a point.
pub fn areas_at(pcb: &PcbDocument, at: Point) -> Vec<Uuid> {
    edges::areas(pcb).at(at)
}

/// A pair route as placed so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairRoute {
    pub pair: Uuid,
    /// The positive and negative Nets; every per-Net array is in this order.
    pub nets: [Uuid; 2],
    pub layer: Uuid,
    pub width: Nm,
    /// The edge-to-edge gap between the two Tracks.
    pub gap: Nm,
    pub starts: [Point; 2],
    /// The copper started on, which no target may be.
    pub objects: Vec<Uuid>,
    /// For a start in a coupled stretch, each Net's Track split at its start.
    pub split: Option<[Uuid; 2]>,
    /// The side the positive Net's Track runs on, once the first click placed the
    /// Lead-ins.
    pub first: Option<Side>,
    /// Each Net's Lead-in, from its start to where its Track joins the coupled run.
    pub lead_ins: [Vec<Point>; 2],
    /// The placed centreline of the coupled run: none before the first click, then at
    /// least one segment.
    pub centre: Vec<Point>,
    /// Each Net's Lead-in at the far end, from the run to its target, once the route
    /// ended on a target pair.
    pub end_lead_ins: Option<[Vec<Point>; 2]>,
    /// The placed centreline's rounded corners in `45_arc` and `90_arc`, each with the
    /// radius it fitted when placed. Only a corner between two placed segments is here.
    pub centre_arcs: Vec<ArcCorner>,
    /// Every neighbour the placed clicks pushed, in its new place: the board plus every
    /// click's pushes, which the next move works from and the commit writes.
    pub pushed: Vec<Pushed>,
    /// The longer of the two Nets' `micro_segment` lengths: no straight piece an arc leaves
    /// is that short.
    pub micro: Nm,
    /// The Layers the route has left at Layer changes, in order, each with what it placed
    /// there and the Vias it changed Layer by. The fields above are the Layer it is on.
    /// A Rule Area's edge where the width or gap changes is left the same way, with no
    /// Vias.
    pub left: Vec<LeftLayer>,
    /// What the width and gap follow, so each side of a Rule Area's edge takes its own:
    /// `preferred` the side's preferred, a chosen value clipped into the side's range.
    pub sizing: PairSizing,
    /// Past a Rule Area's edge: the side the positive Net's Track stays on, so the fresh
    /// Lead-ins from the edge never cross.
    pub keep: Option<Side>,
    /// The Rule Areas the stretch on this Layer runs in, highest rank first, whose values
    /// its width and gap are: where it started, or the side of the edge it went on past.
    pub areas: Vec<Uuid>,
    /// Past a split or a change of the pair's size: a point of the line the centreline was
    /// on, which it goes on along.
    pub line: Option<Point>,
    /// The least gap the rules allow where the stretch in hand runs ([`sizing::least_gap`]).
    pub floor: Nm,
    /// This stretch is narrowed through a tight spot (`pcb.route.auto_shrink`): its width
    /// and gap are the rule's `min`, not what `sizing` gives.
    pub shrunk: bool,
}

impl PairRoute {
    /// Where the stretch in hand runs: its Layer and Rule Areas.
    pub fn place(&self) -> Place<'_> {
        Place {
            layer: self.layer,
            areas: &self.areas,
        }
    }

    /// A route from `start` at `width` and `gap`, with nothing placed.
    pub fn new(pcb: &PcbDocument, start: &PairStart, width: Nm, gap: Nm) -> PairRoute {
        let micro = start
            .nets
            .map(|net| super::smoothing::micro_segment(pcb, Some(net)))
            .into_iter()
            .max()
            .unwrap_or(Nm::ZERO);
        let areas = edges::areas(pcb).at(rails::midpoint(start.at));
        let floor = least_gap(pcb, start.pair, start.layer, &areas);
        PairRoute {
            pair: start.pair,
            nets: start.nets,
            layer: start.layer,
            width,
            gap,
            starts: start.at,
            objects: start.objects.clone(),
            split: start.split,
            first: None,
            lead_ins: [Vec::new(), Vec::new()],
            centre: Vec::new(),
            end_lead_ins: None,
            centre_arcs: Vec::new(),
            pushed: Vec::new(),
            micro,
            left: Vec::new(),
            sizing: PairSizing::default(),
            keep: None,
            areas,
            floor,
            line: None,
            shrunk: false,
        }
    }

    /// Centre to centre: the width plus the gap.
    pub fn pitch(&self) -> Nm {
        Nm(self.width.0 + self.gap.0)
    }

    /// [`Self::pitch`] as the two Tracks are laid at it.
    pub fn spacing(&self) -> Pitch {
        Pitch::of(self.width, self.gap, self.floor)
    }

    /// Whether a click placed anything yet.
    pub fn placed(&self) -> bool {
        self.first.is_some()
    }

    /// Each Net's Track as it commits, by its corners: its Lead-in, its side of the run,
    /// and the end Lead-in, with corners in line taken out. Both ends of the run are
    /// level. In `45_arc` and `90_arc` a rounded corner is an arc ([`Self::laid`]).
    pub fn tracks(&self) -> [Vec<Point>; 2] {
        let Some(first) = self.first else {
            return [Vec::new(), Vec::new()];
        };
        let ends = self.end_lead_ins.clone();
        [0, 1].map(|i| {
            let rail = self.rail(i, first, &self.centre);
            let mut out = self.lead_ins[i].clone();
            out.pop();
            out.extend(&rail);
            if let Some(ends) = &ends {
                out.extend(ends[i].iter().skip(1));
            }
            in_line(simplify(&out), self.micro)
        })
    }

    fn rail(&self, net: usize, first: Side, centre: &[Point]) -> Vec<Point> {
        if let Some(ends) = self.lead_ends(centre) {
            return vec![ends[net]];
        }
        let side = if net == 0 { first } else { first.other() };
        rails::rail(centre, heading(centre), side, first, self.spacing())
    }

    /// Where each Net's Lead-in meets a run of one point, a run with no length (a free
    /// end trimmed back to its Lead-ins, [`commit::free_end_kept`]): the Tracks' side of
    /// it, which carries no heading to lay them square across.
    fn lead_ends(&self, centre: &[Point]) -> Option<[Point; 2]> {
        let [_] = centre else {
            return None;
        };
        let [a, b] = &self.lead_ins;
        Some([*a.last()?, *b.last()?]).filter(|_| a.len() >= 2 && b.len() >= 2)
    }

    /// Each Net's Track as it commits, with its arcs: [`Self::tracks`]'s corners and the
    /// arc at each rounded one.
    pub fn laid(&self) -> [(Vec<Point>, Vec<Fillet>); 2] {
        let Some(first) = self.first else {
            return [(Vec::new(), Vec::new()), (Vec::new(), Vec::new())];
        };
        let rails = Rails::of(self, first, &self.centre, &self.centre_arcs);
        let ends = self.end_lead_ins.clone();
        [0, 1].map(|i| {
            let mut out = self.lead_ins[i].clone();
            out.pop();
            out.extend(&rails.points[i]);
            if let Some(ends) = &ends {
                out.extend(ends[i].iter().skip(1));
            }
            let mut points = in_line(simplify(&out), self.micro);
            let fillets: Vec<Fillet> = rails.fillets[i]
                .iter()
                .filter_map(|f| {
                    let at = rails.points[i][f.vertex];
                    let vertex = points.iter().position(|p| *p == at)?;
                    (vertex > 0 && vertex + 1 < points.len()).then_some(Fillet { vertex, ..*f })
                })
                .collect();
            close_up(&mut points, &fillets, ends.is_none());
            (points, fillets)
        })
    }

    /// Each Net's copper as it commits: straight pieces and arcs, in order.
    pub fn geometry(&self) -> [Vec<TrackGeometry>; 2] {
        self.laid().map(|(points, fillets)| {
            arcs::pieces(&points, &fillets)
                .into_iter()
                .map(|(_, g)| g)
                .collect()
        })
    }
}

/// How near, in nm, an arc's whole-nanometre end may land to the corner before or after
/// it for the straight piece between them to be closed up: an end rounds up to
/// [`rails::REACH`] off its ideal place, the corner by half a nanometre.
pub(in crate::route) const CLOSE_UP: i64 = 2 * rails::REACH;

/// `points` with each sharp corner that lies within [`CLOSE_UP`] of the end of an arc
/// beside it moved onto that end. An arc that takes a whole leg ends on the corner at
/// its far end, and rounding its ends to the nanometre can leave it a nanometre or two
/// short of it or past it: a piece that short is a micro-segment, and one that runs back
/// is a hairpin. The line's start stays, and so does its end unless it is `free` (the
/// route ending on no targets), where the arc may take the whole last leg.
pub(in crate::route) fn close_up(points: &mut [Point], fillets: &[Fillet], free: bool) {
    let rounded = |v: usize| fillets.iter().any(|f| f.vertex == v);
    let near = |a: Point, b: Point| (a.x.0 - b.x.0).abs().max((a.y.0 - b.y.0).abs()) <= CLOSE_UP;
    for f in fillets {
        for (v, end) in [(f.vertex - 1, f.from), (f.vertex + 1, f.to)] {
            let movable = v + 1 < points.len() || (free && v + 1 == points.len());
            if v > 0 && movable && !rounded(v) && near(points[v], end) {
                points[v] = end;
            }
        }
    }
}

/// Both Tracks of a centreline: each Net's corners (positive first) and the arcs at its
/// rounded ones, concentric with the centreline's.
struct Rails {
    points: [Vec<Point>; 2],
    fillets: [Vec<Fillet>; 2],
}

impl Rails {
    /// The Tracks of `centre` on route `r`, the positive one on side `first`, with an arc
    /// at each corner `arcs` rounds.
    fn of(r: &PairRoute, first: Side, centre: &[Point], arcs: &[ArcCorner]) -> Rails {
        Rails::fitted(r, first, centre, &centre_fillets(r, centre, arcs))
    }

    /// The Tracks of `centre` with an arc at each of the centreline's `fillets`.
    fn fitted(r: &PairRoute, first: Side, centre: &[Point], fillets: &[Fillet]) -> Rails {
        if let Some([a, b]) = r.lead_ends(centre) {
            return Rails {
                points: [vec![a], vec![b]],
                fillets: [Vec::new(), Vec::new()],
            };
        }
        let (points, fillets) =
            rails::rounded(centre, heading(centre), first, r.spacing(), fillets);
        Rails { points, fillets }
    }
}

/// How much nearer than the pitch, in nm, the two Tracks may come where the rails round
/// their corners to the nanometre.
pub(super) const PITCH_SLACK: i64 = 2;

/// How finely an arc is drawn in the preview: a chord every 5°.
const CHORD_STEP: f64 = std::f64::consts::PI / 36.0;

/// `pieces` end to end as one line of points, each arc as its chords.
pub(super) fn curve(pieces: &[TrackGeometry]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::new();
    for piece in pieces {
        for p in arcs::chords(piece, CHORD_STEP) {
            if out.last() != Some(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The direction a centreline leaves its first point in.
pub(super) fn heading(centre: &[Point]) -> (i64, i64) {
    centre
        .windows(2)
        .map(|w| (w[1].x.0 - w[0].x.0, w[1].y.0 - w[0].y.0))
        .find(|d| *d != (0, 0))
        .unwrap_or((1, 0))
}

/// `points` with repeated points and corners in a straight line taken out.
pub(super) fn simplify(points: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for &p in points {
        if out.last() == Some(&p) {
            continue;
        }
        if let [.., a, b] = out[..] {
            let u = (i128::from(b.x.0 - a.x.0), i128::from(b.y.0 - a.y.0));
            let v = (i128::from(p.x.0 - b.x.0), i128::from(p.y.0 - b.y.0));
            if u.0 * v.1 == u.1 * v.0 && u.0 * v.0 + u.1 * v.1 > 0 {
                out.pop();
            }
        }
        out.push(p);
    }
    out
}

/// `points` with a first or last piece no longer than `micro` joined to the piece beside
/// it where they lie in a line to within a nanometre, the rounding of points worked out
/// apart: an end Lead-in in line with its run onto a point on a Rule Area's edge a few µm
/// on, at a slanted crossing. Left as it is, such a piece is a Track of its own, a
/// micro-segment. A longer piece stays: joining it would move the coupled run off its
/// line by the rounding.
fn in_line(points: Vec<Point>, micro: Nm) -> Vec<Point> {
    let short = |a: Point, b: Point| {
        let (dx, dy) = (i128::from(b.x.0 - a.x.0), i128::from(b.y.0 - a.y.0));
        dx * dx + dy * dy <= i128::from(micro.0) * i128::from(micro.0)
    };
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for (i, &p) in points.iter().enumerate() {
        if let [.., a, b] = out[..] {
            let u = (i128::from(b.x.0 - a.x.0), i128::from(b.y.0 - a.y.0));
            let v = (i128::from(p.x.0 - b.x.0), i128::from(p.y.0 - b.y.0));
            // `b`'s distance from the line `a`–`p`, squared, against a nanometre's.
            let w = (u.0 + v.0, u.1 + v.1);
            let cross = w.0 * u.1 - w.1 * u.0;
            let tiny = short(a, b) && out.len() == 2 || short(b, p) && i + 1 == points.len();
            if tiny && cross * cross <= w.0 * w.0 + w.1 * w.1 && u.0 * v.0 + u.1 * v.1 > 0 {
                out.pop();
            }
        }
        out.push(p);
    }
    out
}

/// The pair Tool's settings that [`propose`] reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PairSettings {
    pub mode: ObstacleMode,
    pub corner: CornerMode,
    /// The largest centreline radius of a bend's arc in `45_arc` and `90_arc`
    /// (`pcb.route.arc_radius`).
    pub arc_radius: Nm,
    pub posture: Posture,
    /// Look-ahead: a click places all but the last centreline segment.
    pub lookahead: bool,
    /// Reaching a target pair ends the route.
    pub auto_terminate: bool,
    pub loops: LoopOptions,
    /// How the body and the neighbours it pushes are smoothed.
    pub smoothing: SmoothingOptions,
    /// The two Tracks may pass on either side of an obstacle a push can't move
    /// (`pcb.route.pair_split`).
    pub split: bool,
    /// Auto-shrink (`pcb.route.auto_shrink`): where the pair won't fit a tight spot, it
    /// narrows to its rule's `width.min` and `gap.min` through it.
    pub auto_shrink: bool,
}

impl Default for PairSettings {
    fn default() -> PairSettings {
        PairSettings {
            mode: ObstacleMode::default(),
            corner: CornerMode::default(),
            arc_radius: ARC_RADIUS,
            posture: Posture::default(),
            lookahead: true,
            auto_terminate: true,
            loops: LoopOptions::default(),
            smoothing: SmoothingOptions::default(),
            split: false,
            auto_shrink: false,
        }
    }
}

impl PairSettings {
    /// The mode the pair acts in: `auto` and `auto_multilayer` act as `push`.
    pub fn mode(&self) -> ObstacleMode {
        acting(self.mode)
    }

    /// Whether the mode moves what is in the way or goes round it, where a pair may split
    /// or narrow.
    fn goes_round(&self) -> bool {
        matches!(
            self.mode(),
            ObstacleMode::Push | ObstacleMode::HugPush | ObstacleMode::Walkaround
        )
    }
}

/// The obstacle mode the pair Tool acts in for `pcb.route.obstacle_mode` = `mode`: `auto`
/// and `auto_multilayer` act as `push`.
pub fn acting(mode: ObstacleMode) -> ObstacleMode {
    match mode {
        ObstacleMode::Auto | ObstacleMode::AutoMultilayer => ObstacleMode::Push,
        mode => mode,
    }
}

/// The modes the pair Tool offers, in the order `Shift+R` cycles them.
pub const MODES: [ObstacleMode; 5] = [
    ObstacleMode::Push,
    ObstacleMode::HugPush,
    ObstacleMode::Walkaround,
    ObstacleMode::Stop,
    ObstacleMode::Ignore,
];

/// The mode `Shift+R` goes to next in the pair Tool from `mode`, among the `enabled` ones:
/// from the mode it acts in, through the five it offers.
pub fn next_obstacle_mode(mode: ObstacleMode, enabled: &[ObstacleMode]) -> ObstacleMode {
    let offered: Vec<ObstacleMode> = MODES.into_iter().filter(|m| enabled.contains(m)).collect();
    acting(mode).next_in(if offered.is_empty() { &MODES } else { &offered })
}

/// One Net's Track in the preview.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PairTrack {
    /// Placed: its Lead-in and the run placed so far (solid).
    pub placed: Vec<Point>,
    /// What the next click places, from the end of `placed` (translucent), end Lead-in
    /// included.
    pub place: Vec<Point>,
    /// The look-ahead tail the click doesn't place (hollow).
    pub look_ahead: Vec<Point>,
}

/// What the pair Tool's next click does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PairProposed {
    /// The side the positive Net's Track takes; `None` when the click places nothing.
    pub first: Option<Side>,
    /// The Lead-ins the first click places, per Net.
    pub lead_ins: Option<[Vec<Point>; 2]>,
    /// The centreline the click places, from where the run ends now (or starts).
    pub place: Vec<Point>,
    /// The look-ahead tail of the centreline.
    pub look_ahead: Vec<Point>,
    /// The centreline out of reach in `stop`, from where the route stops to the cursor.
    pub blocked: Vec<Point>,
    /// At a target pair: each Net's Lead-in from the run to its target.
    pub end_lead_ins: Option<[Vec<Point>; 2]>,
    pub status: Status,
    /// The click ends the route on a target pair.
    pub ends_route: bool,
    /// What loop removal deletes for both Nets if the route ends here.
    pub removes: Removal,
    pub note: Option<Note>,
    pub obstacles: Obstacles,
    pub fell_back: Option<FellBack>,
    /// Each Net's Track as the canvas draws it, positive first, an arc as its chords.
    pub tracks: [PairTrack; 2],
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
    /// At a Layer change: the two Vias the click places, and where the route goes on.
    pub vias: Option<PairVias>,
    /// At a Layer change that places nothing: why.
    pub refused: Option<ChangeRefused>,
    /// The width and gap the click narrows the pair to from its starts on
    /// (`pcb.route.auto_shrink`).
    pub narrow: Option<(Nm, Nm)>,
}

impl PairProposed {
    /// Whether the next click places anything.
    pub fn places(&self) -> bool {
        self.first.is_some() && (self.place.len() > 1 || self.end_lead_ins.is_some())
    }
}

/// Places what the click places on `route`.
pub fn place(route: &mut PairRoute, proposed: &PairProposed) {
    let Some(first) = proposed.first else {
        return;
    };
    if let Some((width, gap)) = proposed.narrow {
        (route.width, route.gap) = (width, gap);
        route.shrunk = true;
    }
    if let Some(leads) = &proposed.lead_ins {
        route.first = Some(first);
        route.lead_ins = leads.clone();
        route.centre.clear();
        route.centre_arcs.clear();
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
    if let Some(vias) = &proposed.vias {
        route.change_layer(vias);
    }
}

pub(super) fn delta(a: Point, b: Point) -> (i64, i64) {
    (b.x.0 - a.x.0, b.y.0 - a.y.0)
}

fn mid(a: [Point; 2]) -> Point {
    rails::midpoint(a)
}

/// Whether two directions are the same, within a rounding.
pub(super) fn same_direction(a: (i64, i64), b: (i64, i64)) -> bool {
    let (ax, ay, bx, by) = (a.0 as f64, a.1 as f64, b.0 as f64, b.1 as f64);
    let (la, lb) = (ax.hypot(ay), bx.hypot(by));
    la > 0.0 && lb > 0.0 && (ax * by - ay * bx).abs() <= 1e-4 * la * lb && ax * bx + ay * by > 0.0
}

/// The corner path from `from` to `to` that leaves in direction `leave` (when given) and
/// arrives in direction `arrive` (when given), either posture; `None` when neither does.
pub(super) fn path_between(
    from: Point,
    to: Point,
    (corner, posture): (CornerMode, Posture),
    leave: Option<(i64, i64)>,
    arrive: Option<(i64, i64)>,
) -> Option<Vec<Point>> {
    if from == to {
        return Some(vec![from]);
    }
    [posture, posture.flipped()]
        .into_iter()
        .map(|posture| corner_path(from, to, corner, posture))
        .find(|p| {
            let n = p.len();
            leave.is_none_or(|d| same_direction(delta(p[0], p[1]), d))
                && arrive.is_none_or(|d| same_direction(delta(p[n - 2], p[n - 1]), d))
        })
}

/// What a segment `from`-`to` of `net`'s Track breaks the rules with on the board, with
/// the neighbours pushed so far where `moved` has them.
fn hits(
    (copper, pcb, moved): (&Copper, &PcbDocument, &Moved),
    r: &PairRoute,
    net: usize,
    from: Point,
    to: Point,
) -> Obstacles {
    shape_hits(
        (copper, pcb, moved),
        r,
        net,
        &TrackGeometry::Line { from, to },
    )
}

/// [`hits`] for a piece of any geometry, an arc's included.
fn shape_hits(
    (copper, pcb, moved): (&Copper, &PcbDocument, &Moved),
    r: &PairRoute,
    net: usize,
    geometry: &TrackGeometry,
) -> Obstacles {
    let track = (r.layer, r.width, Some(r.nets[net]));
    let tally = Tally::default();
    let mut found = super::check_geometry(copper, pcb, track, &moved.hidden, geometry, &tally);
    let shape = Shape::track(geometry, r.width);
    let mut copper = moved.shape_hits(pcb, track, &shape, &tally);
    // The route's own copper of the other Net: on Layers it left, and its Vias.
    copper.extend(change::own_hits(pcb, r, net, r.layer, &shape));
    found.extend(Obstacles {
        copper,
        ..Obstacles::default()
    });
    found
}

fn path_hits(
    board: (&Copper, &PcbDocument, &Moved),
    r: &PairRoute,
    net: usize,
    path: &[Point],
) -> Obstacles {
    let mut found = Obstacles::default();
    for w in path.windows(2) {
        found.extend(hits(board, r, net, w[0], w[1]));
    }
    found
}

/// How `copper`, a piece of each of the route's Nets `nets` (0 or 1) `gap` apart, comes
/// nearer than the rules between them allow where they are, by more than the nanometre the
/// rounding of their corners takes: the gap and the clearance.
fn near_miss(
    pcb: &PcbDocument,
    r: &PairRoute,
    nets: [usize; 2],
    copper: [&Shape; 2],
    gap: f64,
) -> Option<(f64, Nm)> {
    let [a, b] = [0, 1].map(|i| (copper[i], Some(r.nets[nets[i]])));
    crate::copper::breach_between(pcb, a, b, r.layer, gap)
        .filter(|(gap, required)| *gap < required.0 as f64 - 1.0)
}

/// Whether the two Nets' copper keeps the gap between them: every segment of `a` from
/// every segment of `b`, centre to centre at least the width plus the gap the rules
/// require.
fn apart(pcb: &PcbDocument, r: &PairRoute, a: &[Point], b: &[Point]) -> bool {
    // Rules only measure where the two come nearer than any clearance asks.
    let far = crate::route::board::reach(pcb).0 as f64;
    let segments = |p: &[Point]| -> Vec<(Point, Point)> {
        if p.len() == 1 {
            vec![(p[0], p[0])]
        } else {
            p.windows(2).map(|w| (w[0], w[1])).collect()
        }
    };
    segments(a).iter().all(|&(p, q)| {
        segments(b).iter().all(|&(s, t)| {
            let gap = rails::segment_distance(p, q, s, t) - r.width.0 as f64;
            gap >= far || {
                let copper = [(p, q), (s, t)].map(|(a, b)| super::push::segment(a, b, r.width));
                near_miss(pcb, r, [0, 1], [&copper[0], &copper[1]], gap).is_none()
            }
        })
    })
}

/// The rounded corners (by centreline vertex) whose arc on either Track comes nearer the
/// other Net's Track than the rules between the two Nets allow. In a U the inner Track's
/// arc cuts its corner towards a leg of the run that comes back past it, which the sharp
/// Tracks, kept the pitch apart, don't show. A concentric partner arc, and the legs beside
/// it, are the pair's gap away, so they never count.
fn crowded(pcb: &PcbDocument, r: &PairRoute, rails: &Rails) -> Vec<usize> {
    let pieces = [0, 1].map(|n| {
        arcs::pieces(&rails.points[n], &rails.fillets[n])
            .into_iter()
            .map(|(_, g)| Shape::track(&g, r.width))
            .collect::<Vec<_>>()
    });
    (0..2)
        .flat_map(|n| {
            let other = &pieces[1 - n];
            rails.fillets[n]
                .iter()
                .filter(move |f| {
                    let arc = Shape::track(&f.geometry(), r.width);
                    other.iter().any(|piece| {
                        near_miss(pcb, r, [n, 1 - n], [&arc, piece], arc.distance(piece)).is_some()
                    })
                })
                .map(|f| f.vertex)
        })
        .collect()
}

/// The pair's two Tracks as [`parallel::check_run`] sees them.
struct PairLanes<'a> {
    board: (&'a Copper, &'a PcbDocument, &'a Moved),
    r: &'a PairRoute,
    first: Side,
    leads: &'a [Vec<Point>; 2],
}

impl PairLanes<'_> {
    /// What Track `n`'s piece of the run comes nearer than the clearance between the two
    /// Nets to on the other Net's Lead-in: a run turning back past its own start.
    fn lead_hit(&self, n: usize, a: Point, b: Point) -> Option<ClearanceHit> {
        let (r, pcb) = (self.r, self.board.1);
        let other = Some(r.nets[1 - n]);
        let far = crate::route::board::reach(pcb).0 as f64;
        let own = super::push::segment(a, b, r.width);
        let breach = (self.leads[1 - n].windows(2))
            .filter_map(|w| {
                let gap = rails::segment_distance(a, b, w[0], w[1]) - r.width.0 as f64;
                if gap >= far {
                    return None;
                }
                let lead = super::push::segment(w[0], w[1], r.width);
                near_miss(pcb, r, [n, 1 - n], [&own, &lead], gap)
            })
            .min_by(|x, y| x.0.total_cmp(&y.0));
        breach.map(|(gap, required)| ClearanceHit {
            item: crate::copper::Item::Track { uuid: OWN },
            layer: r.layer,
            net: other,
            required,
            actual: Nm(gap.max(0.0).floor() as i64),
        })
    }
}

impl parallel::Lanes for PairLanes<'_> {
    fn count(&self) -> usize {
        2
    }

    fn ends(&self, c: [Point; 2]) -> Vec<Point> {
        rails::rails(&c, delta(c[0], c[1]), self.first, self.r.spacing())
            .iter()
            .map(|rail| rail[1])
            .collect()
    }

    /// The pair's Tracks are laid along the whole centreline, so the run clipped at `x`
    /// is laid the same way here: each Track's corners round to the nanometre against
    /// the pieces before them, a nanometre or so off a lone square end.
    fn last_pieces(
        &self,
        centre: &[Point],
        _: &[Vec<Point>],
        seg: usize,
        x: Point,
    ) -> Vec<[Point; 2]> {
        let mut run = centre[..=seg].to_vec();
        if x != centre[seg] {
            run.push(x);
        }
        rails::rails(&run, heading(&run), self.first, self.r.spacing())
            .iter()
            .map(|rail| {
                let n = rail.len();
                if x == centre[seg] {
                    [rail[n - 1], rail[n - 1]]
                } else {
                    [rail[n - 2], rail[n - 1]]
                }
            })
            .collect()
    }

    fn hits(&self, n: usize, a: Point, b: Point) -> Obstacles {
        let mut found = hits(self.board, self.r, n, a, b);
        found.copper.extend(self.lead_hit(n, a, b));
        found
    }

    fn least(&self, _: usize, _: usize) -> f64 {
        (self.r.pitch().0 - PITCH_SLACK) as f64
    }

    fn poor(&self, n: usize, rail: &[Point], end: Point) -> bool {
        let (copper, pcb, moved) = self.board;
        let r = self.r;
        let chain = |w: &[Point]| Shape::chain(w, r.width.0 / 2);
        let mut own: Vec<Shape> = (self.leads[n].windows(2).map(chain))
            .chain(rail.windows(2).map(chain))
            .collect();
        // Its Vias and its Tracks on this Layer before them are its own copper too.
        own.extend(change::own_copper(pcb, r, n, r.layer));
        let net = (r.layer, Some(r.nets[n]));
        super::clipped::poor_end(copper, net, &moved.hidden, &own, end, r.width)
    }
}

/// Each Net's placed Track as the canvas draws it: an arc as its chords.
fn drawn_placed(r: &PairRoute) -> [Vec<Point>; 2] {
    r.geometry().map(|pieces| curve(&pieces))
}

/// The fallback a blocked pair reports in `mode`: the pushing and walking modes stop.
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

/// Where a Layer change at `at` can't be reached as the route is: the click towards it that
/// ends at an edge, a split round what is in the way or a tight spot's, to place first and
/// ask for the change again. `None` where no such click goes on to `at`.
pub fn before_change(
    copper: &Copper,
    pcb: &PcbDocument,
    route: &PairRoute,
    at: Point,
    s: &PairSettings,
) -> Option<PairProposed> {
    if !(s.split || s.auto_shrink) || route.left.len() > MAX_LEFT {
        return None;
    }
    let s = PairSettings {
        lookahead: false,
        auto_terminate: false,
        ..*s
    };
    let cut = propose(copper, pcb, route, at, None, &s);
    (cut.places() && is_edge(&cut) && cut.blocked.is_empty()).then_some(cut)
}

/// How many stretches a route may have left for [`before_change`] to add another.
const MAX_LEFT: usize = 64;

/// The first click a pair route couldn't reach: its index, where the route stopped and
/// what was in the way.
pub type Unreached = (usize, Point, Obstacles);

/// One click of a pair route with no cursor: a point of the centreline, and the Layer
/// change made there, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairClick {
    pub at: Point,
    pub change: Option<PairChange>,
}

impl From<Point> for PairClick {
    /// A click at `at` with no Layer change.
    fn from(at: Point) -> PairClick {
        PairClick { at, change: None }
    }
}

/// A pair route through `clicks` and onto `end` when given, as the Tool places it with no
/// cursor: one `propose` per click (`propose_change` at a click that changes Layer),
/// look-ahead and auto-terminate off. Stops at the first click it can't reach, and says
/// which: a click whose Vias can't be placed is not reached.
pub fn route_clicks(
    copper: &Copper,
    pcb: &PcbDocument,
    mut route: PairRoute,
    clicks: &[PairClick],
    end: Option<[Point; 2]>,
    settings: &PairSettings,
) -> (PairRoute, Vec<(usize, FellBack)>, Option<Unreached>) {
    let s = PairSettings {
        lookahead: false,
        auto_terminate: false,
        ..*settings
    };
    let mut fell = Vec::new();
    let aims = clicks
        .iter()
        .map(|c| (c.at, None, c.change.as_ref()))
        .chain(end.map(|e| (mid(e), Some(e), None)));
    for (index, (at, targets, change)) in aims.enumerate() {
        let mut changed = change.map(|change| propose_change(copper, pcb, &route, at, change, &s));
        // Past a split or a tight spot on the way to the Vias, then the change from there.
        while let (Some(change), Some(p)) = (change, &changed)
            && (p.vias.is_none() || !p.places())
            && let Some(cut) = before_change(copper, pcb, &route, at, &s)
        {
            place(&mut route, &cut);
            changed = Some(propose_change(copper, pcb, &route, at, change, &s));
        }
        let missed = changed
            .as_ref()
            .filter(|p| p.vias.is_none() || !p.places())
            .map(|p| p.obstacles.clone());
        let proposed = match changed.filter(|_| missed.is_none()) {
            Some(proposed) => proposed,
            // A click whose Vias can't be placed is run to all the same, on the Layer the
            // route is on: where it gets is what `partial` commits.
            None => {
                // Past each edge (a Rule Area's, or a split's end) the click crosses, on
                // from it.
                let mut proposed = propose(copper, pcb, &route, at, targets, &s);
                for _ in 0..edges::MAX_STRETCHES {
                    if !(proposed.places() && is_edge(&proposed)) {
                        break;
                    }
                    place(&mut route, &proposed);
                    proposed = propose(copper, pcb, &route, at, targets, &s);
                }
                proposed
            }
        };
        if let Some(f) = proposed.fell_back {
            fell.push((index, f));
        }
        let reached = missed.is_none()
            && proposed.blocked.is_empty()
            && (targets.is_none() || proposed.ends_route)
            && proposed.places();
        place(&mut route, &proposed);
        if !reached {
            let to = route.centre.last().copied().unwrap_or(mid(route.starts));
            let obstacles = missed.unwrap_or(proposed.obstacles);
            return (route, fell, Some((index, to, obstacles)));
        }
    }
    (route, fell, None)
}
