//! A Bundle's Layer change: one Via
//! per Track, all of one size and one type, in the Via pattern.
//!
//! - **Where the Vias go** ([`places`]): about the cursor, in the Bundle's order across the
//!   direction the run arrives in, each as near its neighbour as the clearance and the
//!   `hole_to_hole` rule between their two Nets allow, and never nearer across than the
//!   neighbours' pitch. `side_by_side` is one row square across the run. `staggered`
//!   puts every other Via a row ahead, and the diagonals put each a row ahead of the one
//!   before, the row leaning that way going ahead (the prototype's tiles):
//!   `diagonal_left` from the right Track's Via, nearest, to the left one's, furthest;
//!   `diagonal_right` the other way. Where a Via is ahead of a neighbour, the two
//!   are only as far apart across as lets each Track pass the other's land.
//! - **The run spreads into them** as it spreads into a row of targets: the end Lead-ins
//!   from the run to each Via, the other Tracks keeping clear of each land
//!   ([`propose_change`]). The route then goes on from them on the new Layer as from a
//!   row of starts in the same order ([`change_layer`]), its widths and gaps resolved for
//!   that Layer.
//! - **A pair inside the Bundle** takes two neighbouring places in the pattern, like any
//!   two Tracks, and couples again after it. `pcb.route.pair_via_pattern` is not used.
//! - **Staggered Vias** (`pcb.route.via_stagger`): where each Track's change needs several
//!   Vias, the chains are set out together ([`super::super::stagger::set_out_all`]): along
//!   the direction of travel, all taking the same turn, parallel and never crossing. The
//!   pattern sets where each chain starts; a row ahead starts past the reach of the chains
//!   behind it.
//! - **What a change keeps clear of:** the board and the pushed neighbours, as a Track
//!   route's Vias do; the route's own Vias by `hole_to_hole`; and the other Nets' copper of
//!   the route itself.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::super::pair::ChangeRefused;
use super::super::pair::change::{OWN, chains_apart, least_apart, settled, slanted, spans};
use super::super::stagger::{self, Change, ViaStagger};
use super::*;

/// Where the Multi-Track Tool puts its Vias at a Layer change (`5`). Kept in
/// `pcb.route.bundle_via_pattern`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BundleViaPattern {
    /// A row across the Bundle.
    #[default]
    SideBySide,
    /// Every other Via a row ahead.
    Staggered,
    /// A row leaning left going ahead: the right Track's Via nearest, each next to its left
    /// a row further.
    DiagonalLeft,
    /// A row leaning right going ahead: the left Track's Via nearest, each next to its
    /// right a row further.
    DiagonalRight,
}

impl BundleViaPattern {
    /// The four patterns, in the order `5` steps them.
    pub const ALL: [BundleViaPattern; 4] = [
        BundleViaPattern::SideBySide,
        BundleViaPattern::Staggered,
        BundleViaPattern::DiagonalLeft,
        BundleViaPattern::DiagonalRight,
    ];

    /// The pattern `5` goes to next.
    pub fn next(self) -> BundleViaPattern {
        let at = Self::ALL
            .iter()
            .position(|p| *p == self)
            .expect("a pattern");
        Self::ALL[(at + 1) % Self::ALL.len()]
    }

    /// The row of the Via at `place` (0 the left) among `count`, rows counted from the
    /// nearest.
    fn row(self, place: usize, count: usize) -> usize {
        match self {
            BundleViaPattern::SideBySide => 0,
            BundleViaPattern::Staggered => place % 2,
            BundleViaPattern::DiagonalLeft => count - 1 - place,
            BundleViaPattern::DiagonalRight => place,
        }
    }
}

/// A Layer change the Multi-Track Tool (or `pcb.track.route_bundle`) asks for at the
/// cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleChange {
    /// The Layer the Vias take the route to.
    pub to_layer: Uuid,
    /// The single Via or stack every Track gets: one size and one type for all.
    pub members: Vec<RouteVia>,
    pub pattern: BundleViaPattern,
    pub stagger: ViaStagger,
    /// `2`: the Vias are placed and the route stays on its Layer, going on from them.
    pub stay: bool,
}

/// The Vias a Layer change places, and where the route goes on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundleVias {
    /// Each Track's Vias, by Track: its Via (or Via Stack) at the pattern's place, or
    /// Staggered Vias from there.
    pub chains: Vec<Chain>,
    /// The Layer the route goes on along.
    pub layer: Uuid,
    /// The route goes on from the Vias' first centres, on its own Layer.
    pub stay: bool,
}

/// The copper of `chain` on `layer`: each land of a Via that reaches it, and each Track
/// joining Staggered Vias there.
pub(super) fn chain_copper<'a>(
    pcb: &'a PcbDocument,
    chain: &'a Chain,
    layer: Uuid,
) -> impl Iterator<Item = Shape> + 'a {
    let lands = chain.centres.iter().flat_map(move |(at, members)| {
        members
            .iter()
            .filter(move |m| spans(pcb, m.span, layer))
            .map(move |m| Shape::disc(*at, m.diameter.on(m.span, layer)))
    });
    let joins = (chain.joins.iter())
        .filter(move |j| j.layer == layer)
        .map(|j| Shape::chain(&j.points, j.width.0 / 2));
    lands.chain(joins)
}

/// The Layers any member of `members` joins.
fn layers_of(pcb: &PcbDocument, members: &[RouteVia]) -> Vec<Uuid> {
    let mut out: Vec<Uuid> = Vec::new();
    for l in members.iter().flat_map(|m| pcb.span_layers(m.span)) {
        if !out.contains(&l) {
            out.push(l);
        }
    }
    out
}

/// Where the Vias go about `at` for a run arriving along `d` with its Tracks in `order` at
/// `offsets` (by Track), by Track. Across, neighbours are the farther of their pitch and
/// what their two Nets' Vias need apart; side by side, that is all. Where one Via is a row
/// ahead of its neighbour, they are only as far apart across as lets either Track (of
/// width up to `width`) pass the other's land, and the rows are as far apart along as
/// then puts every two neighbours' Vias far enough apart, plus `reach`, the length of the
/// chains of Staggered Vias, so a row ahead starts past the chains behind it. Staggered,
/// Vias two places apart in one row are far enough apart too. The pattern is centred on
/// `at` both ways.
pub fn places(
    pcb: &PcbDocument,
    r: &BundleRoute,
    (order, offsets): (&[usize], &[f64]),
    (at, d): (Point, (i64, i64)),
    change: &BundleChange,
    (width, reach): (Nm, Nm),
) -> Vec<Point> {
    settled(pcb, at, |on| {
        places_on(
            pcb,
            r,
            (order, offsets),
            (at, d),
            change,
            (width, reach),
            on,
        )
    })
}

/// [`places`], keeping the clearances inside each of the sets of Rule Areas `on`.
fn places_on(
    pcb: &PcbDocument,
    r: &BundleRoute,
    (order, offsets): (&[usize], &[f64]),
    (at, d): (Point, (i64, i64)),
    change: &BundleChange,
    (width, reach): (Nm, Nm),
    on: &[Vec<Uuid>],
) -> Vec<Point> {
    let n = order.len();
    let net = |place: usize| r.starts[order[place]].net;
    let apart = |i: usize, j: usize| least_apart(pcb, [net(i), net(j)], &change.members, on);
    let width = width.0 as f64;
    let rows: Vec<usize> = (0..n).map(|k| change.pattern.row(k, n)).collect();
    let mut across = Vec::with_capacity(n.saturating_sub(1));
    for i in 0..n.saturating_sub(1) {
        let pitch = (offsets[order[i]] - offsets[order[i + 1]]).abs();
        let (need, pass) = apart(i, i + 1);
        let step = if rows[i] == rows[i + 1] {
            need.max(pitch)
        } else {
            let mut step = pitch.max(pass + width / 2.0 + slanted(d));
            // Staggered: the next Via of the same row, two places on.
            if change.pattern == BundleViaPattern::Staggered && i + 2 < n {
                step = step.max(apart(i, i + 2).0 / 2.0);
            }
            step
        };
        across.push(step);
    }
    widen_pairs(pcb, r, (order, offsets), &mut across);
    let mut along: f64 = 0.0;
    for i in 0..n.saturating_sub(1) {
        if rows[i] != rows[i + 1] {
            let need = apart(i, i + 1).0;
            along = along.max((need * need - across[i] * across[i]).max(0.0).sqrt());
        }
    }
    // Whole and even nanometres, so rows centred on `at` lie on whole ones, never nearer.
    let row_step = (along + reach.0 as f64).ceil();
    let row_step = row_step + row_step % 2.0;
    let last_row = rows.iter().copied().max().unwrap_or(0) as f64;
    let width_across: f64 = across.iter().sum();
    let (dx, dy) = (d.0 as f64, d.1 as f64);
    let length = dx.hypot(dy).max(1.0);
    let u = (dx / length, dy / length);
    // Left of the run.
    let v = (-u.1, u.0);
    let lay = |k: f64| -> Vec<Point> {
        let mut x = 0.0;
        (0..n)
            .map(|place| {
                if place > 0 {
                    x += across[place - 1];
                }
                let left = (width_across / 2.0 - x) * k;
                let ahead = (rows[place] as f64 - last_row / 2.0) * row_step * k;
                Point::new(
                    Nm(at.x.0 + (v.0 * left + u.0 * ahead).round() as i64),
                    Nm(at.y.0 + (v.1 * left + u.1 * ahead).round() as i64),
                )
            })
            .collect()
    };
    // The smallest scale, from 1, that keeps the whole-nanometre places far enough apart.
    let smallest = across.iter().copied().fold(f64::MAX, f64::min).max(1.0);
    let mut k = 1.0;
    loop {
        let laid = lay(k);
        let lateral = |i: usize, j: usize| {
            ((laid[j].x.0 - laid[i].x.0) as f64 * v.0 + (laid[j].y.0 - laid[i].y.0) as f64 * v.1)
                .abs()
        };
        let far = (0..n).all(|i| {
            (i + 1..n).all(|j| super::start_distance(laid[i], laid[j]) >= apart(i, j).0)
                && (i + 1 >= n || lateral(i, i + 1) >= across[i] - 0.5)
        });
        if far || k > 2.0 {
            let mut out = vec![at; r.starts.len()];
            for (place, &t) in order.iter().enumerate() {
                out[t] = laid[place];
            }
            return out;
        }
        k += 1.0 / smallest;
    }
}

/// How a run arrives at a Layer change: its order, its offsets (by Track), its direction
/// and where the Vias centre.
type Arriving = (Vec<usize>, Vec<f64>, (i64, i64), Point);

/// The across steps between neighbouring Vias (`across`, by place), each pair's widened
/// so that its two Tracks, spreading from the run at `offsets` (by Track, about the run's
/// centreline, which passes through the Vias' middle) into their Vias, never run beside
/// each other inside the gaps the pair counts as coupled (`coupling::window`) but off its
/// gap: one Track in its lane beside the other on its way to or from its Via, or both on
/// their Vias' lines.
fn widen_pairs(
    pcb: &PcbDocument,
    r: &BundleRoute,
    (order, offsets): (&[usize], &[f64]),
    across: &mut [f64],
) {
    let n = order.len();
    for _ in 0..8 {
        // Each Via across the run, left positive, about the Vias' middle.
        let mut x = 0.0;
        let laid: Vec<f64> = (0..n)
            .map(|k| {
                if k > 0 {
                    x += across[k - 1];
                }
                -x
            })
            .collect();
        let mean = laid.iter().sum::<f64>() / n.max(1) as f64;
        let via = |k: usize| laid[k] - mean;
        let mut widened = false;
        for i in 0..n.saturating_sub(1) {
            let (a, b) = (order[i], order[i + 1]);
            let Some(pair) = r.pair_of(a, b).and_then(|p| pcb.diff_pair(p.pair)) else {
                continue;
            };
            let (_, hi) = crate::diff_pair::coupling::window(pcb, pair, r.place());
            let gap = r.gap_in(pcb, (a, b), r.spacing, &r.areas).0 as f64;
            let half = (r.widths[a].0 + r.widths[b].0) as f64 / 2.0;
            // Beside each other at `d` centre to centre: at the pair's gap, or past the
            // window by a nanometre.
            let short = |d: f64| {
                let g = d.abs() - half;
                if (g - gap).abs() <= 1.0 {
                    0.0
                } else {
                    (hi + 1.0 - g).max(0.0)
                }
            };
            let need = short(via(i) - offsets[b])
                .max(short(via(i + 1) - offsets[a]))
                .max(short(via(i) - via(i + 1)));
            if need > 0.0 {
                // Each of the three grows by at least half the step's growth.
                across[i] += 2.0 * need + 2.0;
                widened = true;
            }
        }
        if !widened {
            return;
        }
    }
}

/// The order, offsets (by Track) and the direction the run arrives at `cursor` in, and
/// where the Vias centre: from the end of the placed run (with nothing placed, from where
/// the fresh Lead-ins would gather it), the corner path's last piece no shorter than the
/// widest pitch (else its last, else the placed run's last), and the point on that piece's
/// line nearest the cursor, so the run arrives along it and not by a jog too short to
/// spread from. `None` with no run to arrive by.
fn heading_in(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    cursor: Point,
    s: &BundleSettings,
) -> Option<Arriving> {
    let run = run(copper, pcb, r, cursor, None, s)?;
    if run.order.is_empty() {
        return None;
    }
    let pitch = run
        .order
        .windows(2)
        .map(|w| (run.offsets[w[0]] - run.offsets[w[1]]).abs())
        .fold(0.0f64, f64::max);
    let last = |path: &[Point]| {
        let pieces = || {
            (path.windows(2).rev())
                .map(|w| (w[0], delta(w[0], w[1])))
                .filter(|(_, d)| *d != (0, 0))
        };
        pieces()
            .find(|(_, d)| (d.0 as f64).hypot(d.1 as f64) >= pitch)
            .or_else(|| pieces().next())
    };
    let ahead = last(&run.ahead);
    let (p, d) = ahead.or_else(|| last(&r.centre))?;
    let centre = if ahead.is_some() {
        along_line(p, d, cursor)
    } else {
        cursor
    };
    Some((run.order, run.offsets, d, centre))
}

/// The point on the line from `p` along `d` nearest `q`: on a diagonal, exactly on it.
pub(super) fn along_line(p: Point, d: (i64, i64), q: Point) -> Point {
    let (x, y) = (q.x.0 - p.x.0, q.y.0 - p.y.0);
    if d.0 == 0 || d.1 == 0 || d.0.abs() == d.1.abs() {
        let (sx, sy) = (d.0.signum(), d.1.signum());
        let t = if sx != 0 && sy != 0 {
            (x * sx + y * sy).div_euclid(2)
        } else {
            x * sx + y * sy
        };
        return Point::new(Nm(p.x.0 + t * sx), Nm(p.y.0 + t * sy));
    }
    let (dx, dy) = (d.0 as f64, d.1 as f64);
    let t = (x as f64 * dx + y as f64 * dy) / (dx * dx + dy * dy);
    Point::new(
        Nm(p.x.0 + (t * dx).round() as i64),
        Nm(p.y.0 + (t * dy).round() as i64),
    )
}

/// The Multi-Track Tool's Layer change at `cursor`: one Via per Track as `change` asks,
/// set out as [`places`] says, and the run spreading into them as it spreads into a row of
/// targets. What the click places is [`BundleProposed::vias`]; where nothing can be
/// placed, why ([`BundleProposed::refused`]), with the run as far as it goes.
pub fn propose_change(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &BundleRoute,
    cursor: Point,
    change: &BundleChange,
    s: &BundleSettings,
) -> BundleProposed {
    let s = &BundleSettings {
        auto_terminate: false,
        lookahead: false,
        ..*s
    };
    let refused = |why: ChangeRefused, mut out: BundleProposed| {
        out.refused = Some(why);
        out.vias = None;
        out.ends_route = false;
        out.end_lead_ins = None;
        out
    };
    let with_pairs = propose::paired(pcb, r, cursor, s);
    let r = with_pairs.as_ref().unwrap_or(r);
    let Some((order, offsets, d, centre)) = heading_in(copper, pcb, r, cursor, s) else {
        return refused(
            ChangeRefused::NotStarted,
            propose(copper, pcb, r, cursor, None, s),
        );
    };
    let cursor = centre;
    let violates = s.mode().violates();
    let moved = r.pushed.clone();
    let earlier = r.via_steps();
    let count = r.starts.len();
    let to = if change.stay {
        r.layer
    } else {
        change.to_layer
    };
    let areas = edges::areas(pcb).at(cursor);
    // Each Track's width on every Layer the Vias reach, for the Tracks joining Staggered
    // Vias, and on the Layer the route goes on along.
    let layers = layers_of(pcb, &change.members);
    let widths: Vec<(Uuid, Vec<Nm>)> = layers
        .iter()
        .chain(std::iter::once(&to))
        .map(|&l| (l, r.widths_in(pcb, (l, &areas))))
        .collect();
    let width_of = |t: usize, layer: Uuid| {
        (widths.iter())
            .find(|(l, _)| *l == layer)
            .map_or(r.widths[t], |(_, w)| w[t])
    };
    let widest = (widths.iter())
        .flat_map(|(_, w)| w.iter().copied())
        .chain(r.widths.iter().copied())
        .max()
        .unwrap_or(Nm::ZERO);
    let ends: Vec<(Uuid, Point)> = Vec::new();
    let laid = |at: &[Point]| -> Vec<Change<'_>> {
        (0..count)
            .map(|t| Change {
                at: at[t],
                from: r.layer,
                arriving: Some((Point::new(Nm(at[t].x.0 - d.0), Nm(at[t].y.0 - d.1)), at[t])),
                net: Some(r.starts[t].net),
                members: &change.members,
                stagger: change.stagger,
                ignore: &[],
                moved: &moved,
                ends: &ends,
                earlier: &earlier[t],
                violates,
            })
            .collect()
    };
    // A row ahead starts past the reach of the chains behind it.
    let reach = if change.pattern == BundleViaPattern::SideBySide {
        Nm::ZERO
    } else {
        let at = places(
            pcb,
            r,
            (&order, &offsets),
            (cursor, d),
            change,
            (widest, Nm::ZERO),
        );
        laid(&at)
            .iter()
            .enumerate()
            .map(|(t, c)| stagger::reach(pcb, c, &|l| width_of(t, l)))
            .max()
            .unwrap_or(Nm::ZERO)
    };
    let at = places(
        pcb,
        r,
        (&order, &offsets),
        (cursor, d),
        change,
        (widest, reach),
    );
    let changes = laid(&at);
    let nets: Vec<Uuid> = r.starts.iter().map(|st| st.net).collect();
    let all_apart = |chains: &[Chain]| {
        (0..chains.len()).all(|i| {
            (i + 1..chains.len())
                .all(|j| chains_apart(pcb, [nets[i], nets[j]], [&chains[i], &chains[j]]))
        })
    };
    let refs: Vec<&Change<'_>> = order.iter().map(|&t| &changes[t]).collect();
    let set_out = stagger::set_out_all(copper, pcb, &refs, &|i, l| width_of(order[i], l), &|c| {
        all_apart_in(pcb, &order, &nets, c)
    });
    let Ok(set) = set_out else {
        return refused(
            ChangeRefused::NoRoom,
            propose(copper, pcb, r, cursor, None, s),
        );
    };
    let mut chains = vec![Chain::stack(cursor, Vec::new()); count];
    for (i, chain) in set.into_iter().enumerate() {
        chains[order[i]] = chain;
    }
    // The run into the Vias: onto them as onto a row of targets, the other Tracks keeping
    // clear of each land on this Layer.
    let lands: Vec<(Uuid, Point, Nm)> = (0..count)
        .flat_map(|t| {
            let net = r.starts[t].net;
            let layer = r.layer;
            chains[t].centres.iter().flat_map(move |(c, members)| {
                members
                    .iter()
                    .filter(move |m| spans(pcb, m.span, layer))
                    .map(move |m| (net, *c, m.diameter.on(m.span, layer)))
            })
        })
        .collect();
    let at_vias = BundleRoute {
        edge_caps: lands,
        ..r.clone()
    };
    let mut out = edges::within(copper, pcb, &at_vias, (middle(&at), Some(&at)), s, 0);
    if with_pairs.is_some() && out.lead_ins.is_some() {
        out.pairs = Some((r.pairs.clone(), r.widths.clone()));
    }
    if !out.ends_route || out.edge.is_some() || out.narrow.is_some() || !out.places() {
        return refused(ChangeRefused::Blocked, out);
    }
    // The Vias themselves: the board and the pushed neighbours where this move leaves
    // them, the route's own earlier Vias, and the other Nets' copper of the route.
    let mut placed = r.clone();
    place(&mut placed, &out);
    let mut found = Obstacles::default();
    let mut crowded = !all_apart(&chains);
    let lands_none: Vec<(Uuid, Point)> = Vec::new();
    for t in 0..count {
        let net = r.starts[t].net;
        let chain = &chains[t];
        found.extend(chain.obstacles(
            copper,
            pcb,
            Some(net),
            (&[], &out.pushed),
            &lands_none,
            true,
        ));
        crowded |= chain.crowds(pcb, Some(net), &earlier[t], true);
        for stretch in &r.left {
            for (u, theirs) in stretch.vias.iter().enumerate() {
                let other = stretch.starts[u].net;
                crowded |= other != net && !chains_apart(pcb, [net, other], [chain, theirs]);
            }
        }
        for (centre, members) in &chain.centres {
            for m in members {
                for layer in pcb.span_layers(m.span) {
                    let land = Shape::disc(*centre, m.diameter.on(m.span, layer));
                    found
                        .copper
                        .extend(own_hits(pcb, &placed, net, layer, &land));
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
    out.removes = Removal::default();
    out.note = None;
    out.vias = Some(BundleVias {
        chains,
        layer: to,
        stay: change.stay,
    });
    out
}

/// Whether chains `c` (in `order`'s places) of the Nets `nets` (by Track) keep the rules
/// between every two of them.
fn all_apart_in(pcb: &PcbDocument, order: &[usize], nets: &[Uuid], c: &[Chain]) -> bool {
    (0..c.len()).all(|i| {
        (i + 1..c.len())
            .all(|j| chains_apart(pcb, [nets[order[i]], nets[order[j]]], [&c[i], &c[j]]))
    })
}

/// What `land`, copper of Net `net` on `layer`, comes nearer than the clearance to on the
/// other Nets' Tracks of the route `placed` there, every stretch's. A hit names no object:
/// the copper is not on the board yet.
fn own_hits(
    pcb: &PcbDocument,
    placed: &BundleRoute,
    net: Uuid,
    layer: Uuid,
    land: &Shape,
) -> Vec<ClearanceHit> {
    let mut out = Vec::new();
    for stretch in placed.stretches().filter(|st| st.layer == layer) {
        for (u, pieces) in stretch.geometry().iter().enumerate() {
            let other = stretch.starts[u].net;
            if other == net {
                continue;
            }
            for g in pieces {
                let track = Shape::track(g, stretch.widths[u]);
                let (a, b) = ((land, Some(net)), (&track, Some(other)));
                if let Some((gap, required)) =
                    crate::copper::breach_between(pcb, a, b, layer, land.distance(&track))
                {
                    out.push(ClearanceHit {
                        item: Item::Track { uuid: OWN },
                        layer,
                        net: Some(other),
                        required,
                        actual: Nm(gap.max(0.0).floor() as i64),
                    });
                    return out;
                }
            }
        }
    }
    out
}

/// Ends `route`'s stretch at `vias`: what is placed goes to [`BundleRoute::left`] with
/// its Vias, and the route goes on from the Vias on their Layer (or on this one) in the
/// same order, each Track at its width there and each gap the least there, with nothing
/// placed yet.
pub fn change_layer(pcb: &PcbDocument, route: &mut BundleRoute, vias: &BundleVias) {
    let mut done = route.clone();
    done.left.clear();
    done.edge_caps.clear();
    done.vias = vias.chains.clone();
    route.left.push(done);
    route.layer = vias.layer;
    for (start, chain) in route.starts.iter_mut().zip(&vias.chains) {
        start.at = if vias.stay {
            chain.start()
        } else {
            chain.end()
        };
        start.kind = StartKind::Via;
    }
    let points: Vec<Point> = route.starts.iter().map(|st| st.at).collect();
    route.areas = edges::areas(pcb).at(middle(&points));
    route.widths = route.widths_in(pcb, (route.layer, &route.areas));
    for p in &mut route.pairs {
        if let Some(pair) = pcb.diff_pair(p.pair) {
            p.exact = sizing::exact(pcb, pair, (route.layer, &route.areas));
        }
    }
    route.shrunk = false;
    let gaps: Vec<Nm> = {
        let gap = gap_of(pcb, route);
        (route.order.windows(2))
            .map(|w| gap(w[0], w[1]) + route.slack_between(w[0], w[1], route.slack))
            .collect()
    };
    let placed = gather::offsets(&route.order, &route.widths, &gaps);
    let mut offsets = vec![0.0; route.starts.len()];
    for (&t, o) in route.order.iter().zip(placed) {
        offsets[t] = o;
    }
    route.offsets = offsets;
    route.lead_ins = points.iter().map(|&p| vec![p]).collect();
    route.edge_caps.clear();
    route.centre.clear();
    route.centre_arcs.clear();
    route.end_lead_ins = None;
    route.vias.clear();
}
