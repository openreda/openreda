//! A Bundle's arc corners: in `45_arc` and
//! `90_arc` each rounded corner of the centreline is one arc per Track, all about one
//! centre, the spacing exact.
//!
//! - **The centreline's arc** ([`centre_fillets`]) is fitted to its legs at the body's
//!   width: `pcb.route.arc_radius` is the middle's radius, and the floor is half the
//!   body's width, so the innermost Track's radius is at least half its width. A leg
//!   beside a sharp corner keeps what the outermost Track's mitre there needs of it.
//! - **Each Track's arc** ([`lane_fillets`]) is concentric with it, its radius less its
//!   offset on the inside of the turn and more on the outside. The ends are whole
//!   nanometres, so each arc is laid against the one before it across the Bundle: of the
//!   points within [`REACH`] of its ideal ends that lie on its legs, the pair nearest its
//!   radius whose arc, as the board measures it, keeps at least the spacing from that
//!   one. Rounding never takes from the spacing, as on the straight pieces, and never
//!   turns a straight: one a nanometre off its leg would come nearer its neighbour's
//!   where both leave a shared corner.
//! - **A nanometre to spare in `45_arc`.** A 45° arc's centre is no whole nanometre, and
//!   with its ends on whole nanometres it is a hair off tangent to its legs: two such arcs
//!   at exactly the pitch measure a few millionths of a nanometre under it, which DRC
//!   reports. A Bundle that gathers from its starts in `45_arc` so lays each gap a
//!   nanometre over the rule ([`super::BundleRoute::slack`]), and its arcs keep the rule.
//! - **An arc that breaks a rule stays sharp** ([`kept`]): one that comes nearer the
//!   board's copper than the rules allow, or nearer a neighbouring Track of the Bundle
//!   than their spacing ([`crowded`]), turns that corner sharp for every Track, where
//!   the mitres keep the spacing exact.

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{PcbDocument, TrackGeometry};

use super::super::arcs::{self, ArcCorner, Fillet};
use super::super::pair::centre::{leg_room, tangent};
use super::BundleRoute;
use crate::copper::shape::{BoardShape as _, Shape};

/// How far, in nm each way, an arc's end may move off its ideal place to land on a whole
/// nanometre that keeps it at least the spacing from its neighbour.
const REACH: i64 = 2;

/// The slack (nm) the gap between two Tracks (by index) keeps over the rule
/// ([`super::BundleRoute::slack_between`]).
pub(super) type Slack<'a> = dyn Fn(usize, usize) -> Nm + 'a;

/// The centreline's arcs at the corners `corners` rounds, fitted to its legs at the
/// body's width `width`, the floor half of it. `reach` is how far the outermost Track lies
/// off the centreline: beside a sharp corner its mitre reaches along the shared leg by
/// that times the tangent of half the turn.
pub(super) fn centre_fillets(
    centre: &[Point],
    corners: &[ArcCorner],
    (width, reach, micro): (Nm, f64, Nm),
) -> Vec<Fillet> {
    if corners.is_empty() {
        return Vec::new();
    }
    let want = arcs::recorded(corners, width);
    let floor = width.0 as f64 / 2.0;
    // More than a micro-segment on each Track too: its arc ends round to the nanometre,
    // up to `REACH` off, at either end of the straight.
    let least = micro.0 as f64 + 2.0 * REACH as f64;
    let mut fillets = arcs::fit(centre, &|i| want(centre[i]), micro, &mut |_, _| true);
    // Each pass only shrinks or drops arcs, and a dropped one leaves its neighbours less.
    loop {
        let next: Vec<Fillet> = fillets
            .iter()
            .filter_map(|&f| {
                let room = [(f.vertex - 1, f.from), (f.vertex + 1, f.to)].map(|(v, end)| {
                    let room = leg_room(centre, &fillets, f.vertex, v, reach);
                    // The arc at the leg's far corner takes its own end of it.
                    let (other, met) = match fillets.iter().find(|g| g.vertex == v) {
                        Some(g) => {
                            let near = if v < f.vertex { g.to } else { g.from };
                            (distance(centre[v], near), near == end)
                        }
                        None => (0.0, false),
                    };
                    // What the two leave straight is none, or more than a micro-segment.
                    let left = room - other - distance(centre[f.vertex], end);
                    if !met && left > 0.5 && left <= least {
                        room - other - least - 1.0
                    } else {
                        room
                    }
                });
                tangent(centre, f, floor, room)
            })
            .collect();
        if next == fillets {
            return fillets;
        }
        fillets = next;
    }
}

fn distance(a: Point, b: Point) -> f64 {
    ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64)
}

fn f(p: Point) -> (f64, f64) {
    (p.x.0 as f64, p.y.0 as f64)
}

/// The circle an Arc Track from `s` to `e` sweeping `sweep` lies on, exactly as the board
/// works it out: its centre and radius.
fn circle(s: Point, e: Point, sweep: Millideg) -> Option<((f64, f64), f64)> {
    let core = TrackGeometry::Arc {
        from: s,
        to: e,
        sweep,
    }
    .arc()?;
    Some(((core.centre[0], core.centre[1]), core.radius))
}

/// One Track's arc at a corner, as laid: its ends, its radius as the board works it out
/// and its copper.
#[derive(Clone, Debug)]
struct Laid {
    fillet: Fillet,
    radius: f64,
    shape: Shape,
}

/// Each Track's arcs (by Track) along `centre`, whose Tracks are `rails` (by Track, one
/// point per centreline point), one at each of the centreline's `fillets`, concentric with
/// it: laid across the Bundle in `sequence` (Track indices), each at its offset in
/// `offsets` (nm to the left), held at least `pitch(a, b)` from the one laid before it.
pub(super) fn lane_fillets(
    centre: &[Point],
    rails: &[Vec<Point>],
    (sequence, offsets, widths, slack): (&[usize], &[f64], &[Nm], &Slack<'_>),
    fillets: &[Fillet],
) -> Vec<Vec<Fillet>> {
    let mut out: Vec<Vec<Fillet>> = vec![Vec::new(); rails.len()];
    for c in fillets {
        let i = c.vertex;
        if i == 0 || i + 1 >= centre.len() {
            continue;
        }
        let Some(ideal) = Ideal::of(centre, c) else {
            continue;
        };
        let rounded = |v: usize| fillets.iter().any(|g| g.vertex == v);
        let mut before: Option<(usize, Laid)> = None;
        let mut lanes: Vec<(usize, Fillet)> = Vec::new();
        for &t in sequence {
            let o = offsets[t];
            let points = &rails[t];
            if i >= points.len() {
                continue;
            }
            // Arcs that meet on the centreline meet on the Track too.
            let shared = out[t]
                .last()
                .filter(|p: &&Fillet| p.vertex < i)
                .and_then(|p| {
                    fillets
                        .iter()
                        .find(|g| g.vertex == p.vertex)
                        .filter(|g| g.to == c.from)
                        .map(|_| p.to)
                });
            // Where an end closes up onto the corner beside it (`close_up`), the straight
            // on past that corner ends at the arc's end: off that straight's line is off
            // the spacing as much as off the radius is.
            let closing = |v: usize, at: (f64, f64)| {
                let p = points[v];
                let near = (p.x.0 as f64 - at.0).abs().max((p.y.0 as f64 - at.1).abs())
                    <= super::super::pair::CLOSE_UP as f64;
                near && !rounded(v)
            };
            let (from, to) = ideal.ends(o);
            // The straight each end is the end of: its leg, or past the corner it closes
            // up onto.
            let lines = (
                if i >= 2 && closing(i - 1, from) {
                    (points[i - 2], points[i - 1])
                } else {
                    (points[i - 1], points[i])
                },
                if i + 2 < points.len() && closing(i + 1, to) {
                    (points[i + 1], points[i + 2])
                } else {
                    (points[i], points[i + 1])
                },
            );
            // The edge-to-edge spacing the rule wants from the Track laid before: what the
            // offsets keep, less the slack that is there for the rounding.
            let held = before.as_ref().map(|(b, laid)| {
                let pitch = (offsets[*b] - o).abs();
                let edges = pitch - (widths[*b].0 + widths[t].0) as f64 / 2.0;
                (laid, offsets[*b] - o, edges - slack(*b, t).0 as f64)
            });
            let Some(laid) = choose(&ideal, (o, widths[t]), c.sweep, lines, shared, held) else {
                // No whole-nanometre arc keeps the spacing: the corner stays sharp.
                lanes.clear();
                break;
            };
            lanes.push((t, laid.fillet));
            before = Some((t, laid));
        }
        for (t, fillet) in lanes {
            out[t].push(Fillet {
                vertex: i,
                ..fillet
            });
        }
    }
    out
}

/// The exact arc of the centreline at a corner: its centre, radius, turn and the legs'
/// directions.
struct Ideal {
    centre: (f64, f64),
    radius: f64,
    /// Positive for a turn to the left.
    theta: f64,
    /// Towards the centre from the leg in and the leg out.
    normals: ((f64, f64), (f64, f64)),
}

impl Ideal {
    fn of(centre: &[Point], c: &Fillet) -> Option<Ideal> {
        let i = c.vertex;
        let (a, v, b) = (f(centre[i - 1]), f(centre[i]), f(centre[i + 1]));
        let unit = |p: (f64, f64), q: (f64, f64)| {
            let (dx, dy) = (q.0 - p.0, q.1 - p.1);
            let l = dx.hypot(dy);
            (dx / l, dy / l)
        };
        let (u_in, u_out) = (unit(a, v), unit(v, b));
        let theta =
            (u_in.0 * u_out.1 - u_in.1 * u_out.0).atan2(u_in.0 * u_out.0 + u_in.1 * u_out.1);
        let tan = (theta.abs() / 2.0).tan();
        if tan.is_nan() || tan <= 0.0 {
            return None;
        }
        let along = |p: Point| (f(p).0 - v.0).hypot(f(p).1 - v.1);
        let radius = (along(c.from) + along(c.to)) / 2.0 / tan;
        let towards = |u: (f64, f64)| {
            if theta > 0.0 {
                (-u.1, u.0)
            } else {
                (u.1, -u.0)
            }
        };
        let (n_in, n_out) = (towards(u_in), towards(u_out));
        let t = radius * tan;
        let centre = (
            v.0 - u_in.0 * t + n_in.0 * radius,
            v.1 - u_in.1 * t + n_in.1 * radius,
        );
        Some(Ideal {
            centre,
            radius,
            theta,
            normals: (n_in, n_out),
        })
    }

    /// The radius of the Track at offset `o` (nm to the left).
    fn radius_at(&self, o: f64) -> f64 {
        self.radius - o * self.theta.signum()
    }

    /// The ideal ends of the Track at offset `o`: where the centreline arc's radii to its
    /// ends cross the Track.
    fn ends(&self, o: f64) -> ((f64, f64), (f64, f64)) {
        let r = self.radius_at(o);
        let (c, (n_in, n_out)) = (self.centre, self.normals);
        (
            (c.0 - n_in.0 * r, c.1 - n_in.1 * r),
            (c.0 - n_out.0 * r, c.1 - n_out.1 * r),
        )
    }
}

/// The whole-nanometre ends of the arc of the Track at offset `o`, `width` wide, near its
/// ideal ends: of the points within [`REACH`] of each that lie on the straights they end
/// (`lines`), the pair whose circle is nearest the ideal one. When `held` names the arc
/// laid before it, that Track's offset less this one's and the edge-to-edge spacing
/// How a candidate arc ranks, least first: its cost (to the micrometre), then how far
/// out each end lies, to break ties the same way every time.
type Rank = (i64, (i64, i64), (i64, i64));

/// between them, the arc keeps at least that spacing from it. `shared` fixes the start.
fn choose(
    ideal: &Ideal,
    (o, width): (f64, Nm),
    sweep: Millideg,
    lines: ((Point, Point), (Point, Point)),
    shared: Option<Point>,
    held: Option<(&Laid, f64, f64)>,
) -> Option<Laid> {
    let r = ideal.radius_at(o);
    if r <= 0.0 {
        return None;
    }
    let (from, to) = ideal.ends(o);
    let around = |p: (f64, f64)| -> Vec<Point> {
        let (x, y) = (p.0.round() as i64, p.1.round() as i64);
        let mut out = Vec::with_capacity(25);
        for dx in -REACH..=REACH {
            for dy in -REACH..=REACH {
                out.push(Point::new(Nm(x + dx), Nm(y + dy)));
            }
        }
        out
    };
    let starts = match shared {
        Some(p) => vec![p],
        None => around(from),
    };
    let ends = around(to);
    let (n_in, n_out) = ideal.normals;
    // How far `p` lies off the straight `line`, away from the turn's centre (`n` points
    // towards it): the legs are square to `n`, and a closed-up end's straight nearly so.
    let off = |p: Point, (a, b): (Point, Point), n: (f64, f64)| {
        let (dx, dy) = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
        let l = dx.hypot(dy);
        if l == 0.0 {
            return 0.0;
        }
        let across = ((p.x.0 - a.x.0) as f64 * dy - (p.y.0 - a.y.0) as f64 * dx) / l;
        // `across` is to the right of the straight; away from the centre is to the right
        // where the centre lies to the left.
        let left = (-dy / l, dx / l);
        if left.0 * n.0 + left.1 * n.1 > 0.0 {
            across
        } else {
            -across
        }
    };
    let fine = |v: f64| (v * 1e6).round() as i64;
    let mut best: Option<(Laid, Rank)> = None;
    for &s in &starts {
        for &e in &ends {
            if s == e {
                continue;
            }
            if off(s, lines.0, n_in).abs() > 1e-9 || off(e, lines.1, n_out).abs() > 1e-9 {
                continue;
            }
            let Some((centre, radius)) = circle(s, e, sweep) else {
                continue;
            };
            let geometry = TrackGeometry::Arc {
                from: s,
                to: e,
                sweep,
            };
            let shape = Shape::track(&geometry, width);
            if let Some((other, apart, gap)) = held {
                // This Track lies `apart` to the right of the other: further from the
                // centre than it on a left turn.
                let outside = apart * ideal.theta.signum() > 0.0;
                if (radius > other.radius) != outside || shape.distance(&other.shape) < gap {
                    continue;
                }
            }
            let drift = (centre.0 - ideal.centre.0).hypot(centre.1 - ideal.centre.1);
            let along = |p: Point, ideal: (f64, f64)| {
                1e-3 * (p.x.0 as f64 - ideal.0).hypot(p.y.0 as f64 - ideal.1)
            };
            let cost = 4.0 * (radius - r).abs() + drift + along(s, from) + along(e, to);
            let key = (fine(cost), outward(s), outward(e));
            if best.as_ref().is_none_or(|(_, k)| key < *k) {
                best = Some((
                    Laid {
                        fillet: Fillet {
                            vertex: 0,
                            from: s,
                            to: e,
                            sweep,
                            radius: Nm(r.round() as i64),
                        },
                        radius,
                        shape: shape.clone(),
                    },
                    key,
                ));
            }
        }
    }
    best.map(|(laid, _)| laid)
}

/// A tie-break between whole-nanometre points that a mirror or quarter turn about the
/// origin keeps: the point nearer the origin, by `|x| + |y|` then the larger of the two.
fn outward(p: Point) -> (i64, i64) {
    let (x, y) = (p.x.0.abs(), p.y.0.abs());
    (x + y, x.max(y))
}

/// The rounded corners (by centreline vertex) where a Track's arc, or the straight pieces
/// beside it, comes nearer a neighbouring Track's copper than their spacing: in a U the
/// inner Track's arc cuts its corner towards a leg of the run that comes back past it,
/// and whole-nanometre ends may tilt a short straight. Each Track is laid as `laid` gives
/// it (by Track: its corners and arcs), `order` across, `gap(a, b)` the edge-to-edge
/// spacing two neighbours keep. The corners are by vertex of `laid`'s points.
pub(super) fn crowded(
    laid: &[(Vec<Point>, Vec<Fillet>)],
    widths: &[Nm],
    order: &[usize],
    gap: &dyn Fn(usize, usize) -> f64,
) -> Vec<usize> {
    let pieces: Vec<Vec<(Option<usize>, Shape)>> = laid
        .iter()
        .enumerate()
        .map(|(t, (points, fillets))| {
            arcs::pieces(points, fillets)
                .into_iter()
                .map(|(part, g)| {
                    let corner = match (part, &g) {
                        (arcs::Part::Corner(v), TrackGeometry::Arc { .. }) => Some(v),
                        _ => None,
                    };
                    (corner, Shape::track(&g, widths[t]))
                })
                .collect()
        })
        .collect();
    let mut out = Vec::new();
    for w in order.windows(2) {
        let (a, b) = (w[0], w[1]);
        let least = gap(a, b) - 1e-6;
        for (x, y) in [(a, b), (b, a)] {
            for (corner, piece) in &pieces[x] {
                let Some(v) = corner else {
                    continue;
                };
                if pieces[y]
                    .iter()
                    .any(|(_, other)| piece.distance(other) < least)
                {
                    out.push(*v);
                }
            }
        }
    }
    out
}

/// The arcs of `r` along `centre` that keep the rules: `bad(t, arc)` says whether Track
/// `t`'s `arc` breaks one with the board; such a corner, and one [`crowded`] names, stays
/// sharp. Returns the corners kept.
pub(super) fn kept(
    pcb: &PcbDocument,
    r: &BundleRoute,
    (order, offsets): (&[usize], &[f64]),
    centre: &[Point],
    corners: &[ArcCorner],
    bad: &dyn Fn(usize, &TrackGeometry) -> bool,
) -> Vec<ArcCorner> {
    let mut corners = corners.to_vec();
    let fitted = super::Fitted::of(r, (order, offsets), centre, &corners);
    let wrong: Vec<Point> = order
        .iter()
        .flat_map(|&t| {
            fitted.fillets[t]
                .iter()
                .filter(move |g| bad(t, &g.geometry()))
                .map(|g| centre[g.vertex])
        })
        .collect();
    corners.retain(|a| !wrong.contains(&a.at));
    let gap = super::gap_of(pcb, r);
    loop {
        let fitted = super::Fitted::of(r, (order, offsets), centre, &corners);
        let laid: Vec<(Vec<Point>, Vec<Fillet>)> = (0..r.widths.len())
            .map(|t| (fitted.points[t].clone(), fitted.fillets[t].clone()))
            .collect();
        let gaps = |a: usize, b: usize| gap(a, b).0 as f64;
        let wrong: Vec<Point> = crowded(&laid, &r.widths, order, &gaps)
            .into_iter()
            .map(|v| centre[v])
            .collect();
        if wrong.is_empty() {
            return corners;
        }
        corners.retain(|a| !wrong.contains(&a.at));
    }
}
