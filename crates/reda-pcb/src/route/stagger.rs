//! Staggered Vias: a Layer change built from Vias with
//! offset centres joined by short Tracks, in place of a Via Stack.
//!
//! Nothing is stored. A [`Chain`] is the Vias and joining Tracks a Layer change places, as
//! the route's ordinary [`Step`]s, so it commits in the route's one batch as a Via Stack
//! does. [`set_out`] decides where they go:
//!
//! - **Which Vias share a centre** follows `pcb.route.via_stagger` ([`ViaStagger`]):
//!   `off` keeps them all at the click (a Via Stack), `always` gives each its own centre,
//!   and `auto` starts a new centre only where the next Via would put more Micro Vias at
//!   the current one than the `microvia_size` rule's `max_stack` there.
//! - **Where the centres go:** a straight line from the click, ahead in the arriving
//!   segment's direction, each centre the smallest distance from the one before that puts
//!   the two holes that meet at their shared Layer `hole_to_hole` apart. Where that line is
//!   blocked, the other seven 45° directions are tried in turn: 45° either side (left
//!   first), then 90°, 135° and straight back. The chain never comes back to an earlier
//!   centre.
//! - **A joining Track** runs between each two centres on the Layer they share, at the
//!   route's width there.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, RuleField, RuleKind, RuleValue, TrackGeometry, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Leg, Obstacles, Pushed, RouteVia, Step, push};
use crate::copper::Copper;

/// How the router sets out a Layer change that needs several Vias. Kept in
/// `pcb.route.via_stagger`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ViaStagger {
    /// Every Via of a multi-Via Layer change at the click: a Via Stack.
    Off,
    /// A Via Stack, split into groups at offset centres only where it would hold more
    /// Micro Vias than the `microvia_size` rule's `max_stack`.
    #[default]
    Auto,
    /// Every Via at a centre of its own, offset from the one before.
    Always,
}

impl ViaStagger {
    /// The three values, in the order `Shift+5` steps them.
    pub const ALL: [ViaStagger; 3] = [ViaStagger::Off, ViaStagger::Auto, ViaStagger::Always];

    /// The value `Shift+5` goes to next: `off`, `auto`, `always`.
    pub fn next(self) -> ViaStagger {
        match self {
            ViaStagger::Off => ViaStagger::Auto,
            ViaStagger::Auto => ViaStagger::Always,
            ViaStagger::Always => ViaStagger::Off,
        }
    }
}

/// The Vias of one Layer change and the Tracks joining them, as placed: one centre (a Via
/// or a Via Stack) or several (Staggered Vias).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chain {
    /// Each centre, from the click on, with the Vias there.
    pub centres: Vec<(Point, Vec<RouteVia>)>,
    /// One joining Track per two centres, in order: from a centre to the next, on the
    /// Layer they share, at the route's width there.
    pub joins: Vec<Leg>,
}

impl Chain {
    /// `members` all at `at`: a single Via or a Via Stack.
    pub fn stack(at: Point, members: Vec<RouteVia>) -> Chain {
        Chain {
            centres: vec![(at, members)],
            joins: Vec::new(),
        }
    }

    /// Whether the Vias sit at more than one centre.
    pub fn is_staggered(&self) -> bool {
        self.centres.len() > 1
    }

    /// The click, where the first centre is.
    pub fn start(&self) -> Point {
        self.centres[0].0
    }

    /// The last centre, where the route goes on.
    pub fn end(&self) -> Point {
        self.centres.last().expect("a chain has a centre").0
    }

    /// Every Via, centre by centre.
    pub fn members(&self) -> impl Iterator<Item = &RouteVia> {
        self.centres.iter().flat_map(|(_, m)| m)
    }

    /// The route's steps for the chain: each centre's Vias, with the joining Track to the
    /// next between them.
    pub fn steps(&self) -> Vec<Step> {
        let mut out = Vec::new();
        for (i, (at, members)) in self.centres.iter().enumerate() {
            if i > 0 {
                out.push(Step::Leg(self.joins[i - 1].clone()));
            }
            out.push(Step::Via(*at, members.clone()));
        }
        out
    }

    /// The joining Tracks' ends, by Layer: where the Vias keep a land.
    pub fn join_ends(&self) -> Vec<(Uuid, Point)> {
        self.joins
            .iter()
            .flat_map(|j| j.points.iter().map(move |p| (j.layer, *p)))
            .collect()
    }

    /// Whether a Via of the chain (past its first centre with `from_first` false) has its
    /// hole nearer than `hole_to_hole` to a Via the route placed `earlier`, where their
    /// spans share a Layer: DRC's `hole_to_hole` against the route's own Vias, which are
    /// not on the board for the clearance check to see. Two Vias of one centre that meet
    /// end to end at one Layer are a stack, as DRC has it.
    pub fn crowds(
        &self,
        pcb: &PcbDocument,
        net: Option<Uuid>,
        earlier: &[Step],
        from_first: bool,
    ) -> bool {
        let Some(required) = crate::rules::hole_to_hole_between(pcb, net, net) else {
            return false;
        };
        let span = |v: &RouteVia| {
            let a = pcb.copper_number(v.span.from)?;
            let b = pcb.copper_number(v.span.to)?;
            Some((a.min(b), a.max(b)))
        };
        let placed: Vec<(Point, &RouteVia)> = earlier
            .iter()
            .filter_map(|s| match s {
                Step::Via(at, members) => Some(members.iter().map(move |m| (*at, m))),
                Step::Leg(_) => None,
            })
            .flatten()
            .collect();
        let near = |(a, va): (Point, &RouteVia), (b, vb): (Point, &RouteVia)| {
            let (Some(sa), Some(sb)) = (span(va), span(vb)) else {
                return false;
            };
            let (first, last) = (sa.0.max(sb.0), sa.1.min(sb.1));
            let stacked = first == last && a == b && net.is_some();
            if first > last || stacked {
                return false;
            }
            let centres = ((a.x.0 - b.x.0) as f64).hypot((a.y.0 - b.y.0) as f64);
            let radii = (va.hole.0 / 2 + vb.hole.0 / 2) as f64;
            centres - radii < required.0 as f64
        };
        self.centres
            .iter()
            .skip(usize::from(!from_first))
            .flat_map(|(at, members)| members.iter().map(move |m| (*at, m)))
            .any(|via| placed.iter().any(|&old| near(via, old)))
    }

    /// Whether a centre past the click puts a Via on an SMD Pad's copper, on a Layer the
    /// Via joins: DRC's `via_under_smd`. The click is the user's to put on a Pad; the
    /// chain's other centres are the router's, so they go elsewhere.
    fn on_smd(&self, copper: &Copper, pcb: &PcbDocument) -> bool {
        self.centres.iter().skip(1).any(|(at, members)| {
            members.iter().any(|m| {
                pcb.span_layers(m.span).into_iter().any(|layer| {
                    (copper.items_at(layer, *at).into_iter()).any(|i| crate::drc::is_smd(pcb, i))
                })
            })
        })
    }

    /// What the chain breaks the rules with on the board with the pushed neighbours
    /// `moved` laid over it: each Via (as [`super::via_obstacles`]) and each joining
    /// Track, against other-Net copper, Keepouts and board edges. `ends` are the route's
    /// Track ends, where the Vias keep their lands; the joining Tracks' are added. With
    /// `from_first` false the first centre is left out.
    pub fn obstacles(
        &self,
        copper: &Copper,
        pcb: &PcbDocument,
        net: Option<Uuid>,
        around: (&[Uuid], &[Pushed]),
        ends: &[(Uuid, Point)],
        from_first: bool,
    ) -> Obstacles {
        let (ignore, moved) = around;
        let mut ends = ends.to_vec();
        ends.extend(self.join_ends());
        let mut found = Obstacles::default();
        for (at, members) in self.centres.iter().skip(usize::from(!from_first)) {
            for member in members {
                let proposal = copper.propose_via(pcb, *at, net, *member, &ends);
                found.extend(super::via_obstacles(copper, pcb, &proposal, ignore, moved));
            }
        }
        if self.joins.is_empty() {
            return found;
        }
        let laid = push::Moved::of(moved);
        let hidden: Vec<Uuid> = ignore.iter().chain(&laid.hidden).copied().collect();
        let tally = super::Tally::default();
        for join in &self.joins {
            let (from, to) = (join.points[0], join.points[1]);
            let track = (join.layer, join.width, net);
            let geometry = TrackGeometry::Line { from, to };
            found.extend(super::obstacles(copper, pcb, track, &hidden, &geometry));
            found.extend(Obstacles {
                copper: laid.hits(pcb, track, from, to, &tally),
                ..Obstacles::default()
            });
        }
        found
    }
}

/// A Layer change to set out.
#[derive(Clone, Copy, Debug)]
pub struct Change<'a> {
    /// The click: the first centre.
    pub at: Point,
    /// The Layer the route arrives on.
    pub from: Uuid,
    /// The arriving segment, as `(from, to)`; `None` where the route has no segment yet.
    pub arriving: Option<(Point, Point)>,
    pub net: Option<Uuid>,
    /// The single Via or stack, in any order.
    pub members: &'a [RouteVia],
    pub stagger: ViaStagger,
    /// Objects left out of the check.
    pub ignore: &'a [Uuid],
    /// The neighbours the route pushed, where they are now.
    pub moved: &'a [Pushed],
    /// The route's Track ends, by Layer.
    pub ends: &'a [(Uuid, Point)],
    /// What the route has placed before the click: its Vias, which the chain's keep
    /// `hole_to_hole` from.
    pub earlier: &'a [Step],
    /// The obstacle mode lays copper through what is in the way (`ignore`, `highlight`).
    pub violates: bool,
}

/// Where a Layer change that must be split found no room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoRoom {
    /// What the chain straight ahead breaks the rules with, past its first centre.
    pub ahead: Obstacles,
}

/// How `change` is placed: a Via Stack at the click where `pcb.route.via_stagger` keeps
/// it whole (a single Via always is), else Staggered Vias in the first of the eight
/// directions whose centres past the click and joining Tracks keep the rules. `width`
/// gives the route's width on each Layer. Only the parts past the click are checked here:
/// the caller checks the click's Vias as it checks a Via Stack, against the board and the
/// route's own earlier Vias ([`Chain::crowds`]). With no direction clear,
/// [`NoRoom`]; except that a mode that lays copper through obstacles takes the line
/// straight ahead.
pub fn set_out(
    copper: &Copper,
    pcb: &PcbDocument,
    change: &Change<'_>,
    width: &dyn Fn(Uuid) -> Nm,
) -> Result<Chain, NoRoom> {
    let whole = || Chain::stack(change.at, change.members.to_vec());
    if change.members.len() < 2 || change.stagger == ViaStagger::Off {
        return Ok(whole());
    }
    let Some(ordered) = in_order(pcb, change.from, change.members) else {
        return Ok(whole());
    };
    let limits = Limits::new(pcb, change.net);
    let ahead = heading(change.arriving);
    let mut first = None;
    for turn in TURNS {
        let chain = lay(pcb, change, &ordered, &limits, rotate(ahead, turn), width);
        if !chain.is_staggered() {
            return Ok(whole());
        }
        let hits = chain.obstacles(
            copper,
            pcb,
            change.net,
            (change.ignore, change.moved),
            change.ends,
            false,
        );
        if hits.is_empty()
            && !chain.crowds(pcb, change.net, change.earlier, false)
            && !chain.on_smd(copper, pcb)
        {
            return Ok(chain);
        }
        if first.is_none() {
            first = Some((chain, hits));
        }
    }
    let (chain, hits) = first.expect("eight directions tried");
    if change.violates {
        return Ok(chain);
    }
    Err(NoRoom { ahead: hits })
}

/// [`set_out`] for a Differential Pair's two Layer changes, one per Net, made together:
/// [`set_out_all`] for two.
pub fn set_out_pair(
    copper: &Copper,
    pcb: &PcbDocument,
    changes: [&Change<'_>; 2],
    width: &dyn Fn(Uuid) -> Nm,
    apart: &dyn Fn([&Chain; 2]) -> bool,
) -> Result<[Chain; 2], NoRoom> {
    let all = set_out_all(copper, pcb, &changes, &|_, layer| width(layer), &|chains| {
        apart([&chains[0], &chains[1]])
    })?;
    let [a, b]: [Chain; 2] = all.try_into().expect("two chains");
    Ok([a, b])
}

/// [`set_out`] for several Layer changes made together, one per Net: a pair's two or a
/// Bundle's one per Track. Each
/// chain runs along the direction of travel from where the Via pattern puts its first
/// centre, and all take the same turn, so they run parallel and never cross. A turn is
/// taken where every chain keeps the rules on the board and with the route's earlier
/// Vias, and `apart` says the chains keep the rules between them. `width(i, layer)` is
/// change `i`'s route width on a Layer. With no turn clear, [`NoRoom`]; except that a mode
/// that lays copper through obstacles takes them all straight ahead.
pub fn set_out_all(
    copper: &Copper,
    pcb: &PcbDocument,
    changes: &[&Change<'_>],
    width: &dyn Fn(usize, Uuid) -> Nm,
    apart: &dyn Fn(&[Chain]) -> bool,
) -> Result<Vec<Chain>, NoRoom> {
    let whole = || -> Vec<Chain> {
        changes
            .iter()
            .map(|c| Chain::stack(c.at, c.members.to_vec()))
            .collect()
    };
    let Some(a) = changes.first() else {
        return Ok(Vec::new());
    };
    if a.members.len() < 2 || a.stagger == ViaStagger::Off {
        return Ok(whole());
    }
    let Some(ordered) = changes
        .iter()
        .map(|c| in_order(pcb, c.from, c.members))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(whole());
    };
    let limits: Vec<Limits> = changes.iter().map(|c| Limits::new(pcb, c.net)).collect();
    let ahead = heading(a.arriving);
    let mut straight = None;
    for turn in TURNS {
        let dir = rotate(ahead, turn);
        let chains: Vec<Chain> = (0..changes.len())
            .map(|i| {
                lay(pcb, changes[i], &ordered[i], &limits[i], dir, &|l| {
                    width(i, l)
                })
            })
            .collect();
        if chains.iter().all(|c| !c.is_staggered()) {
            return Ok(whole());
        }
        let mut hits = Obstacles::default();
        let mut clear = apart(&chains);
        for (chain, change) in chains.iter().zip(changes) {
            let found = chain.obstacles(
                copper,
                pcb,
                change.net,
                (change.ignore, change.moved),
                change.ends,
                false,
            );
            clear &= found.is_empty()
                && !chain.crowds(pcb, change.net, change.earlier, false)
                && !chain.on_smd(copper, pcb);
            hits.extend(found);
        }
        if clear {
            return Ok(chains);
        }
        straight.get_or_insert((chains, hits));
    }
    let (chains, hits) = straight.expect("eight directions tried");
    if a.violates {
        return Ok(chains);
    }
    Err(NoRoom { ahead: hits })
}

/// How far `change`'s chain reaches from its first centre to its last when laid straight
/// ahead: zero for a single Via or stack. A staggered pair sets its leading Net's chain
/// out this far beyond the trailing Net's start.
pub fn reach(pcb: &PcbDocument, change: &Change<'_>, width: &dyn Fn(Uuid) -> Nm) -> Nm {
    if change.members.len() < 2 || change.stagger == ViaStagger::Off {
        return Nm::ZERO;
    }
    let Some(ordered) = in_order(pcb, change.from, change.members) else {
        return Nm::ZERO;
    };
    let limits = Limits::new(pcb, change.net);
    let chain = lay(
        pcb,
        change,
        &ordered,
        &limits,
        heading(change.arriving),
        width,
    );
    let (a, b) = (change.at, chain.end());
    // A nanometre more for each step and each end, each rounded to whole nanometres.
    let rounding = chain.centres.len() as i64 + 1;
    Nm(((b.x.0 - a.x.0) as f64)
        .hypot((b.y.0 - a.y.0) as f64)
        .ceil() as i64
        + rounding)
}

/// The turns from straight ahead, in eighths counter-clockwise, in the order they are
/// tried.
const TURNS: [i32; 8] = [0, 1, -1, 2, -2, 3, -3, 4];

/// The unit vector of the arriving segment; along +x with none.
fn heading(arriving: Option<(Point, Point)>) -> (f64, f64) {
    arriving
        .map(|(a, b)| ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64))
        .filter(|(x, y)| *x != 0.0 || *y != 0.0)
        .map_or((1.0, 0.0), |(x, y)| {
            let n = x.hypot(y);
            (x / n, y / n)
        })
}

/// `v` turned `eighths` × 45° counter-clockwise. Quarter turns are exact.
fn rotate(v: (f64, f64), eighths: i32) -> (f64, f64) {
    let quarter = |(x, y): (f64, f64)| (-y, x);
    let mut out = v;
    for _ in 0..eighths.rem_euclid(8) / 2 {
        out = quarter(out);
    }
    if eighths.rem_euclid(2) == 1 {
        let c = std::f64::consts::FRAC_1_SQRT_2;
        out = ((out.0 - out.1) * c, (out.0 + out.1) * c);
    }
    out
}

/// The offset of length at least `distance` along the unit vector `dir`, in whole
/// nanometres: rounding never brings two centres closer than `distance`.
fn offset(dir: (f64, f64), distance: Nm) -> (i64, i64) {
    let mut k = distance.0 as f64;
    loop {
        let step = ((dir.0 * k).round() as i64, (dir.1 * k).round() as i64);
        if (step.0 as f64).hypot(step.1 as f64) >= distance.0 as f64 {
            return step;
        }
        k += 1.0;
    }
}

/// Each Via with the Layer it reaches, in order from `from`: the route's way through the
/// stack. `None` when the members don't run end to end from `from`.
fn in_order(pcb: &PcbDocument, from: Uuid, members: &[RouteVia]) -> Option<Vec<(RouteVia, Uuid)>> {
    let mut left: Vec<RouteVia> = members.to_vec();
    let mut at = from;
    let mut out = Vec::new();
    while !left.is_empty() {
        let i = left
            .iter()
            .position(|v| v.span.from == at || v.span.to == at)?;
        let via = left.remove(i);
        let far = if via.span.from == at {
            via.span.to
        } else {
            via.span.from
        };
        pcb.copper_number(far)?;
        out.push((via, far));
        at = far;
    }
    Some(out)
}

/// The rules a chain is set out by.
struct Limits {
    /// `hole_to_hole` between two holes of the Net.
    hole_to_hole: Nm,
    /// The places of the Rule Areas that set `microvia_size`.
    areas: crate::rules::place::Areas,
    net: Option<Uuid>,
}

impl Limits {
    fn new(pcb: &PcbDocument, net: Option<Uuid>) -> Limits {
        Limits {
            hole_to_hole: crate::rules::resolve(pcb, net, RuleKind::HoleToHole, RuleField::Min)
                .and_then(|s| s.value.length())
                .unwrap_or(Nm::ZERO),
            areas: crate::rules::place::Areas::named_by(pcb, &[RuleKind::MicroviaSize]),
            net,
        }
    }

    /// The `max_stack` of the `microvia_size` rule at `at`, as DRC judges a stack there.
    fn max_stack(&self, pcb: &PcbDocument, at: Point) -> Option<u8> {
        let place = self.areas.at(at);
        match crate::rules::resolve_in(
            pcb,
            self.net,
            None,
            &place,
            RuleKind::MicroviaSize,
            RuleField::MaxStack,
        )?
        .value
        {
            RuleValue::Count(max) => Some(max),
            _ => None,
        }
    }

    /// The least centre distance between two Vias whose holes meet at a Layer: their
    /// bores `hole_to_hole` apart.
    fn apart(&self, a: &RouteVia, b: &RouteVia) -> Nm {
        Nm(self.hole_to_hole.0 + a.hole.0 / 2 + b.hole.0 / 2)
    }
}

/// The chain `change` makes heading along `dir`: the Vias grouped at centres as
/// `pcb.route.via_stagger` says, each centre past the last.
fn lay(
    pcb: &PcbDocument,
    change: &Change<'_>,
    ordered: &[(RouteVia, Uuid)],
    limits: &Limits,
    dir: (f64, f64),
    width: &dyn Fn(Uuid) -> Nm,
) -> Chain {
    let micro = |v: &RouteVia| pcb.stackup().type_for_span(v.span).is_some_and(|t| t.micro);
    let mut chain = Chain::stack(change.at, vec![ordered[0].0]);
    let mut lasers = u8::from(micro(&ordered[0].0));
    let mut max = (change.stagger == ViaStagger::Auto)
        .then(|| limits.max_stack(pcb, change.at))
        .flatten();
    for pair in ordered.windows(2) {
        let ((last, shared), (via, _)) = (pair[0], pair[1]);
        let joins = match change.stagger {
            ViaStagger::Off => true,
            ViaStagger::Always => false,
            ViaStagger::Auto => max.is_none_or(|max| lasers + u8::from(micro(&via)) <= max),
        };
        if joins {
            chain.centres.last_mut().expect("a centre").1.push(via);
            lasers += u8::from(micro(&via));
            continue;
        }
        let from = chain.end();
        let (dx, dy) = offset(dir, limits.apart(&last, &via));
        let at = Point::new(Nm(from.x.0 + dx), Nm(from.y.0 + dy));
        chain
            .joins
            .push(Leg::new(shared, width(shared), vec![from, at]));
        chain.centres.push((at, vec![via]));
        lasers = u8::from(micro(&via));
        if change.stagger == ViaStagger::Auto {
            max = limits.max_stack(pcb, at);
        }
    }
    chain
}
