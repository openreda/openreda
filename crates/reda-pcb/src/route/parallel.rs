//! Tracks that run side by side from one centreline: a Differential Pair's two
//! ([`super::pair`]) and a Bundle's several ([`super::bundle`]). Both Tools lay each Track
//! at its offset from the centreline ([`super::pair::rails::lanes`]) and then check them
//! here the same way before a click places anything:
//!
//! - [`check_run`] walks the run ahead segment by segment, every Track against the board
//!   per Net and against every other Track so far: a Track folded over in a bend too tight
//!   for it (it comes nearer another than their offsets allow, runs back against the
//!   centreline, or leaves a piece no longer than a micro-segment) counts as a hit. In the
//!   modes that let copper through it only marks the run violating; otherwise the run ends
//!   at the last point where every Track ends square and clean, stepping back a corner at
//!   a time where a Track's end there would be a poor connection.
//! - [`trim_free_end`] drops the last corners of a route that ends free while a Track's end
//!   is a poor connection.

use reda_model::geom::{Nm, Point};

use super::pair::rails;
use super::{ObstacleMode, Obstacles};

/// The Tracks of one run, as [`check_run`] sees them.
pub(super) trait Lanes {
    /// How many Tracks run side by side.
    fn count(&self) -> usize;
    /// Each Track's point at the end of a run along `c`, square across it.
    fn ends(&self, c: [Point; 2]) -> Vec<Point>;
    /// Each Track's last piece where the run along `centre` ends at `x` on segment `seg`
    /// (`rails` are its Tracks along the whole of `centre`): by default from its corner at
    /// `seg` to its square end at `x`. A run that lays its Tracks along the whole
    /// centreline gives them as laid there, so that what is checked is what is placed, to
    /// the nanometre.
    fn last_pieces(
        &self,
        centre: &[Point],
        rails: &[Vec<Point>],
        seg: usize,
        x: Point,
    ) -> Vec<[Point; 2]> {
        let square = self.ends([centre[seg], x]);
        (0..self.count())
            .map(|n| [rails[n][seg], square[n]])
            .collect()
    }
    /// What Track `n`'s piece from `a` to `b` breaks the rules with on the board.
    fn hits(&self, n: usize, a: Point, b: Point) -> Obstacles;
    /// How near, centre to centre, Tracks `n` and `m` may come in the run.
    fn least(&self, n: usize, m: usize) -> f64;
    /// Whether Track `n` ending at `end` would be a poor connection, its own copper being
    /// what it placed before the run and `rail`, its corners in the run so far.
    fn poor(&self, n: usize, rail: &[Point], end: Point) -> bool;
}

/// What [`check_run`] found.
#[derive(Debug, Default)]
pub(super) struct Checked {
    /// What the run ahead breaks the rules with: what stopped it, or in `highlight`
    /// everything it passes.
    pub obstacles: Obstacles,
    /// The run breaks a rule and goes on anyway (`ignore`, `highlight`).
    pub violating: bool,
    /// Where the run ends short: the centreline segment and the point on it.
    pub blocked_at: Option<(usize, Point)>,
}

/// Checks the run along `centre` from point `k` on (the points before are placed), its
/// Tracks laid as `rails` (one point per centreline point each). `micro` is the shortest
/// piece a Track may have; `rounded` says which corners (by centreline point) are arcs,
/// which fit their legs, so a Track's piece running back between two of them is no fold.
pub(super) fn check_run(
    lanes: &impl Lanes,
    centre: &[Point],
    rails: &[Vec<Point>],
    k: usize,
    (micro, rounded): (Nm, &dyn Fn(usize) -> bool),
    mode: ObstacleMode,
) -> Checked {
    let mut out = Checked::default();
    let count = lanes.count();
    let violates = matches!(mode, ObstacleMode::Ignore | ObstacleMode::Highlight);
    // Whether a Track's piece `ends[n]` comes nearer another Track's laid so far, up to
    // segment `i`, than the two may.
    let near = |i: usize, ends: &[[Point; 2]]| {
        (0..count).any(|n| {
            (0..count).filter(|&m| m != n).any(|m| {
                let other = &rails[m];
                let least = lanes.least(n, m);
                (0..=i).any(|j| {
                    rails::segment_distance(ends[n][0], ends[n][1], other[j], other[j + 1]) < least
                })
            })
        })
    };
    // A Track's piece no longer than a micro-segment: the inner Track of a U as wide as
    // the pitch and a hair more.
    let tiny = |ends: &[[Point; 2]]| {
        ends.iter().any(|[a, b]| {
            let l = ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64);
            l > 0.0 && l <= micro.0 as f64
        })
    };
    // Whether every corner at the ends of a stretch of centreline is rounded: a stretch
    // from point `a` to point `b`, or to a square end where `b` is `None`.
    let arcs_at = |a: usize, b: Option<usize>| {
        let corner = |v: usize| v > 0 && v + 1 < centre.len();
        [Some(a), b]
            .into_iter()
            .flatten()
            .all(|v| !corner(v) || rounded(v))
    };
    // A Track's piece running back against its stretch of centreline: the inner Track of
    // a sharp bend whose leg is shorter than its mitre, folded over itself. Rounded
    // corners' arcs fit their legs instead.
    let reversed = |c: [Point; 2], ends: &[[Point; 2]], rounds: bool| {
        let (cx, cy) = (c[1].x.0 - c[0].x.0, c[1].y.0 - c[0].y.0);
        !rounds
            && ends.iter().any(|[a, b]| {
                let (x, y) = (b.x.0 - a.x.0, b.y.0 - a.y.0);
                (x as i128) * (cx as i128) + (y as i128) * (cy as i128) < 0
            })
    };
    // A Track's piece of no length between two corners that together turn it back on
    // itself: the inner Track of a U exactly as wide as the pitch (or of a sharp turn
    // onto a leg exactly its mitre long) folds into a hairpin there.
    let pinched = |i: usize| {
        !arcs_at(i, Some(i + 1))
            && i > 0
            && rails.iter().take(count).any(|rail| {
                i + 2 < rail.len() && rail[i] == rail[i + 1] && {
                    let before = rail[..i].iter().rev().find(|&&p| p != rail[i]);
                    let after = rail[i + 2..].iter().find(|&&p| p != rail[i]);
                    before.zip(after).is_some_and(|(&a, &b)| {
                        let p = rail[i];
                        let (u, v) = (
                            (i128::from(p.x.0 - a.x.0), i128::from(p.y.0 - a.y.0)),
                            (i128::from(b.x.0 - p.x.0), i128::from(b.y.0 - p.y.0)),
                        );
                        u.0 * v.0 + u.1 * v.1 < 0
                    })
                }
            })
    };
    for i in k.saturating_sub(1)..centre.len().saturating_sub(1) {
        let mut found = Obstacles::default();
        for (n, rail) in rails.iter().enumerate().take(count) {
            found.extend(lanes.hits(n, rail[i], rail[i + 1]));
        }
        let whole: Vec<[Point; 2]> = (0..count).map(|n| [rails[n][i], rails[n][i + 1]]).collect();
        let folded = near(i, &whole)
            || tiny(&whole)
            || reversed([centre[i], centre[i + 1]], &whole, arcs_at(i, Some(i + 1)))
            || pinched(i);
        if found.is_empty() && !folded {
            continue;
        }
        // `ignore` and `highlight` place what breaks a rule with the board, but no Track
        // folds onto its neighbours: the run still ends where it would.
        if violates {
            out.violating |= !found.is_empty();
            if mode == ObstacleMode::Highlight {
                out.obstacles.extend(found);
            }
            if !folded {
                continue;
            }
        } else {
            out.obstacles.extend(found);
        }
        // The run ending at `x` on segment `seg`: every Track to its square end there.
        let ends_at = |seg: usize, x: Point| {
            let c = [centre[seg], x];
            let ends = lanes.last_pieces(centre, rails, seg, x);
            (violates || (0..count).all(|n| lanes.hits(n, ends[n][0], ends[n][1]).is_empty()))
                && !near(seg, &ends)
                && !tiny(&ends)
                && !reversed(c, &ends, arcs_at(seg, None))
        };
        // Where nothing of a segment fits, the run ends where it starts, and the segment
        // before then ends square there: too short a leg for every Track folds one, so
        // that one is checked too, and so on back to what is placed.
        let mut seg = i.max(k);
        let clip = if i < k {
            centre[k]
        } else {
            loop {
                let (from, to) = (centre[seg], centre[seg + 1]);
                if seg < i && ends_at(seg, to) {
                    break to;
                }
                let x = super::last_where(|x| x == from || ends_at(seg, x), from, to);
                if x != from || seg <= k {
                    break x;
                }
                seg -= 1;
            }
        };
        // A Track whose square end there would be a poor connection (its cap on its own
        // copper before the last corner, its centre off it) ends at that corner instead,
        // judged the same way, and so on back to what is placed, as the Track router
        // pulls its end back.
        let poor = |seg: usize, x: Point| {
            let ends = lanes.last_pieces(centre, rails, seg, x);
            (0..count).any(|n| lanes.poor(n, &rails[n][..=seg], ends[n][1]))
        };
        let mut clip = clip;
        while clip != centre[seg] && poor(seg, clip) {
            clip = centre[seg];
            while seg > k {
                seg -= 1;
                if ends_at(seg, clip) {
                    break;
                }
                clip = centre[seg];
            }
        }
        out.blocked_at = Some((seg, clip));
        break;
    }
    out
}

/// `route` ending free with no Track's end a poor connection: while `poor` says one is,
/// `pop` takes the run's last corner off (it says `false` when only the first leg is
/// left), and the first shorter run that `poor` passes and `sound` keeps is the answer;
/// where none is, `route` stays as it is.
pub(super) fn trim_free_end<R: Clone>(
    route: R,
    pop: impl Fn(&mut R) -> bool,
    poor: impl Fn(&R) -> bool,
    sound: impl Fn(&R) -> bool,
) -> R {
    if !poor(&route) {
        return route;
    }
    let mut out = route.clone();
    while pop(&mut out) {
        if !poor(&out) && sound(&out) {
            return out;
        }
    }
    route
}
