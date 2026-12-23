//! Retrace: placed copper back at its rule's values (`pcb.track.retrace` and
//! `pcb.diff_pair.retrace`).
//!
//! - **Tracks** ([`net`]): each unlocked Track of a Net takes the `preferred` width for its
//!   Layer. Its centreline stays. A straight one is cut where a Rule Area's edge changes
//!   the width, each side at its own; an Arc Track
//!   takes the width at its middle, as `pcb.track.add` gives it. A Track that runs coupled
//!   with its pair's other Net is left to the pair's retrace: its width alone would change
//!   the gap.
//! - **Pairs** ([`pair`]): each coupled stretch is laid again about its own centreline.
//! - **Through the router** ([`push`]): the copper in its new shape is the head of a push,
//!   as dragged copper is ([`push_drag`]), so it moves unlocked neighbours aside and never
//!   breaks a rule. Copper with no room for its new shape stays as it is. What only gets
//!   narrower needs no room, so it always takes its width.

pub mod pair;

use std::collections::BTreeSet;

use reda_model::geom::grown::Shape;
use reda_model::geom::{Nm, Point};
use reda_model::{ImpedanceProfile, PcbDocument, RuleField, Track, TrackGeometry, Uuid};

use super::areas::{Follow, tracks_along, width_areas};
use super::push::too_close;
use super::tally::Tally;
use super::{FallbackReason, Pushed, Smoothing, SmoothingOptions, push_drag};
use crate::copper::Copper;
use crate::copper::shape::BoardShape as _;
use crate::drag::Plan;
use crate::impedance::rules::profile_of;
use crate::rules::pair::track_width_in;

/// One Track of a Net and what it becomes: the first piece keeps its UUID, the others are
/// new.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub track: Uuid,
    pub pieces: Vec<Track>,
    /// Some of it gets wider, so it needs the router.
    pub grows: bool,
}

/// What retracing a Net's Tracks would do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetRetrace {
    /// The Tracks that change, in board order.
    pub targets: Vec<Target>,
    /// Locked Tracks that would change, sorted.
    pub locked: Vec<Uuid>,
    /// Tracks that would change but run coupled in a pair, sorted.
    pub coupled: Vec<Uuid>,
}

/// The Tracks of `net` that are not at the `preferred` width for where they are, but
/// Tuning Patterns' segments, which change with their pattern.
pub fn net(copper: &Copper, pcb: &PcbDocument, net: Uuid) -> NetRetrace {
    let mut out = NetRetrace::default();
    let owned = patterned(pcb);
    let mut coupled: Option<BTreeSet<Uuid>> = None;
    for t in pcb.tracks().filter(|t| t.net == Some(net)) {
        if owned.contains(&t.uuid) {
            continue;
        }
        let pieces = pieces(pcb, t);
        if let [one] = &pieces[..]
            && one == t
        {
            continue;
        }
        let runs_coupled = || {
            pcb.diff_pair_of_net(net)
                .map(|p| pair::coupled_tracks(copper, pcb, p))
                .unwrap_or_default()
        };
        if t.locked {
            out.locked.push(t.uuid);
        } else if coupled.get_or_insert_with(runs_coupled).contains(&t.uuid) {
            out.coupled.push(t.uuid);
        } else {
            out.targets.push(Target {
                track: t.uuid,
                grows: pieces.iter().any(|p| p.width > t.width),
                pieces,
            });
        }
    }
    out.locked.sort();
    out.coupled.sort();
    out
}

/// The Nets and Differential Pairs whose placed copper is not at the width, or gap, that
/// `profile` gives them now, each sorted: what a solve that moved a figure leaves behind.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Moved {
    /// The Nets in no pair.
    pub nets: Vec<Uuid>,
    pub pairs: Vec<Uuid>,
}

impl Moved {
    pub fn is_empty(&self) -> bool {
        self.nets.is_empty() && self.pairs.is_empty()
    }
}

/// What copper a retrace would bring back to `profile`'s figures: unlocked Tracks whose
/// width comes from a record that names it. One at its Net's remembered width was typed,
/// and is not counted.
pub fn moved(copper: &Copper, pcb: &PcbDocument, profile: &ImpedanceProfile) -> Moved {
    let named: BTreeSet<Uuid> = (pcb.rules())
        .filter(|r| profile_of(pcb, r).is_some_and(|p| p.uuid == profile.uuid))
        .map(|r| r.uuid)
        .collect();
    let mut out = Moved::default();
    if named.is_empty() {
        return out;
    }
    let owned = patterned(pcb);
    let areas = width_areas(pcb);
    let (mut nets, mut pairs, mut covered) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for t in pcb
        .tracks()
        .filter(|t| !t.locked && !owned.contains(&t.uuid))
    {
        let Some(net) = t.net.and_then(|n| pcb.net(n)) else {
            continue;
        };
        let pair = pcb.diff_pair_of_net(net.uuid).map(|p| p.uuid);
        let on = areas.at(middle(&t.geometry));
        let from = track_width_in(pcb, t.net, Some(t.layer), &on, RuleField::Preferred);
        if !from.is_some_and(|s| named.contains(&s.rule)) {
            continue;
        }
        covered.extend(pair);
        if net.routing.width == Some(t.width) || pieces(pcb, t).iter().all(|p| p.width == t.width) {
            continue;
        }
        match pair {
            Some(pair) => pairs.insert(pair),
            None => nets.insert(net.uuid),
        };
    }
    // A gap may have moved with every width where it was.
    for pair in covered.difference(&pairs.clone()) {
        let found = pcb.diff_pair(*pair).expect("a pair of the board");
        if pair::coupled(copper, pcb, found)
            .iter()
            .any(|c| c.off_gap(pcb))
        {
            pairs.insert(*pair);
        }
    }
    out.nets = nets.into_iter().collect();
    out.pairs = pairs.into_iter().collect();
    out
}

/// The point half way along `g`.
fn middle(g: &TrackGeometry) -> Point {
    let (from, to) = g.ends();
    match g.arc() {
        Some(arc) => {
            let q = arc.at(0.5);
            Point::new(Nm(q[0].round() as i64), Nm(q[1].round() as i64))
        }
        None => Point::new(Nm((from.x.0 + to.x.0) / 2), Nm((from.y.0 + to.y.0) / 2)),
    }
}

/// Every Tuning Pattern's segments.
fn patterned(pcb: &PcbDocument) -> BTreeSet<Uuid> {
    pcb.tuning_patterns()
        .flat_map(|p| p.all_segments().copied())
        .collect()
}

/// `t` at the `preferred` width for where it is, cut where a Rule Area's edge changes it.
fn pieces(pcb: &PcbDocument, t: &Track) -> Vec<Track> {
    let at = |geometry: TrackGeometry, width: Nm| Track {
        geometry,
        width,
        ..t.clone()
    };
    match t.geometry {
        TrackGeometry::Line { from, to } => {
            tracks_along(pcb, t.net, t.layer, &[from, to], Follow::Preferred)
                .into_iter()
                .map(|(from, to, width)| at(TrackGeometry::Line { from, to }, width))
                .collect()
        }
        TrackGeometry::Arc { .. } => {
            let areas = width_areas(pcb).at(middle(&t.geometry));
            let width = Follow::Preferred.width(pcb, t.net, t.layer, &areas);
            vec![at(t.geometry, width)]
        }
    }
}

/// Whether `t` is at another width than its rule's for where it is.
pub fn off_rule(pcb: &PcbDocument, t: &Track) -> bool {
    pieces(pcb, t).iter().any(|p| p.width != t.width)
}

/// The plan that gives `targets` their pieces.
pub fn plan(targets: &[Target]) -> Plan {
    let mut plan = Plan::default();
    for t in targets {
        let (first, rest) = t.pieces.split_first().expect("a Track has a piece");
        plan.modified.push(first.clone());
        for piece in rest {
            let uuid = placeholder(plan.created.len());
            plan.created.push(Track {
                uuid,
                ..piece.clone()
            });
        }
    }
    plan
}

/// A name for the plan's `n`th new Track, until the Command gives it one.
fn placeholder(n: usize) -> Uuid {
    Uuid::v4_from_bits(u128::MAX - n as u128)
}

/// Pushes the neighbours of `plan`'s copper aside: each in its new shape, or why the
/// copper has no room there. The copper itself stays where the plan puts it.
pub fn push(
    copper: &Copper,
    pcb: &PcbDocument,
    plan: &Plan,
) -> Result<Vec<Pushed>, FallbackReason> {
    // The router keeps its head clear of the board, not of itself, and a pair is two Nets.
    let own: Vec<(Uuid, Option<Uuid>, Shape)> = (plan.modified.iter())
        .chain(&plan.created)
        .map(|t| (t.layer, t.net, Shape::track(&t.geometry, t.width)))
        .collect();
    let tally = Tally::default();
    let clear = (own.iter().enumerate()).all(|(i, (layer, net, shape))| {
        let track = (*layer, Nm::ZERO, *net);
        !too_close(pcb, track, shape.clone(), &own[i + 1..], &tally)
    });
    if !clear {
        return Err(FallbackReason::Blocked);
    }
    let smoothing = SmoothingOptions {
        route: Smoothing::Off,
        ..SmoothingOptions::default()
    };
    push_drag(copper, pcb, plan, &[], smoothing, &[]).pushed
}
