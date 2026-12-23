//! Smoothing a pushed pair as one body:
//! where two pushed lines of a pair's Nets run coupled, neighbour smoothing and the
//! clean-up work on each coupled stretch's centreline, two Tracks and the gap wide, and lay
//! both Tracks again from it at the stretch's pitch. Smoothing one Track alone would take
//! the pair apart.
//!
//! - **The centreline** is smoothed as a pushed line is ([`reda_router::smooth`]): in the
//!   directions it has, its ends where they are, and each new segment clear as the body,
//!   with the clearance of both Nets, of the board, the route and the other pushed lines.
//! - **What it lays** is then checked Track by Track with the Track Tool's rules, as a
//!   push is: a stretch that would break one, gain a poor or dangling end, a
//!   micro-segment or a sharp join, stays as the push left it.
//! - **`strong`** first tries both Tracks back in their board places, as a pushed line is
//!   pulled back; it does not walk the body round what is in the way.
//! - The rest of each line, its Lead-ins and other uncoupled stretches, stays as pushed.
//! - **`pcb.track.smooth`** ([`on_board`]) smooths a body as `strong` smooths a line on
//!   the board: every corner of the centreline may move, and what it lays is checked as
//!   above against the board as it was.

use reda_model::geom::grown::Shape;
use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Uuid};
use reda_router::{Angles, Budget, smooth};

use super::{Stretch, find, relay};
use crate::copper::Copper;
use crate::diff_pair::coupling::Windows;
use crate::route::push::{self, Moved};
use crate::route::smoothing::{self, Smoothing};
use crate::route::tally::Tally;
use crate::route::{Pushed, Request, check};

/// How far a pass over a body goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::route) enum Pass {
    /// Only the clean-up: micro-segments out, corners where the push left them.
    Clean,
    /// Neighbour smoothing at `weak` or `strong`.
    Neighbours(Smoothing),
    /// `pcb.track.smooth`: lines on the board, at `strong`.
    Board,
}

/// The pairs of `pushed` lines, by index, that run coupled: of a pair's two Nets, on one
/// Layer, one width, with a coupled stretch.
pub(in crate::route) fn pairs(pcb: &PcbDocument, pushed: &[Pushed]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for i in 0..pushed.len() {
        for j in i + 1..pushed.len() {
            let (a, b) = (&pushed[i], &pushed[j]);
            let via = a.via.is_some() || b.via.is_some();
            if via || a.layer != b.layer || a.width != b.width {
                continue;
            }
            let Some(fit) = fit(pcb, a, b) else {
                continue;
            };
            let (mut x, mut y) = (a.points.clone(), b.points.clone());
            if !find(&mut x, &mut y, a.width, &|p| fit.at(p)).is_empty() {
                out.push((i, j));
            }
        }
    }
    out
}

/// The coupling window of the pair whose two Nets `a` and `b` are on, if they are.
fn fit<'a>(pcb: &'a PcbDocument, a: &Pushed, b: &Pushed) -> Option<Windows<'a>> {
    let pair = pcb.diff_pair_of_net(a.net?)?;
    (b.net == Some(pair.other(a.net?))).then(|| Windows::new(pcb, pair, a.layer))
}

/// Whether line `i` of `pushed` is one of the `pairs`.
pub(in crate::route) fn paired(pairs: &[(usize, usize)], i: usize) -> bool {
    pairs.iter().any(|&(a, b)| a == i || b == i)
}

/// `points` with corners `range` (either way round) replaced by `with`, in order.
fn splice(points: &[Point], [x, y]: [usize; 2], with: &[Point]) -> Vec<Point> {
    let (lo, hi) = (x.min(y), x.max(y));
    let mut out = points[..lo].to_vec();
    out.extend(with);
    out.extend(&points[hi + 1..]);
    out
}

/// Each of the `pairs` of `pushed` smoothed as one body per coupled stretch, at `pass`,
/// against the route's copper `route` (`(layer, net, shape)`) and the other pushed lines,
/// with the board objects `hidden` left out of every check.
#[allow(clippy::too_many_arguments, reason = "one pass's whole setting")]
pub(in crate::route) fn bodies(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    route: &[(Uuid, Option<Uuid>, Shape)],
    hidden: &[Uuid],
    pushed: &mut [Pushed],
    pairs: &[(usize, usize)],
    pass: Pass,
    budget: &mut Budget,
) {
    for &(i, j) in pairs {
        if pass == Pass::Neighbours(Smoothing::Weak)
            && r.moved.contains(&pushed[i])
            && r.moved.contains(&pushed[j])
        {
            continue;
        }
        let Some(fit) = fit(pcb, &pushed[i], &pushed[j]) else {
            continue;
        };
        let line = Body {
            copper,
            pcb,
            r: Some(r),
            route,
            hidden,
            fit,
        };
        if pass == Pass::Neighbours(Smoothing::Strong) && line.back(pushed, i, j) {
            continue;
        }
        let (mut a, mut b) = (pushed[i].points.clone(), pushed[j].points.clone());
        let count = find(&mut a, &mut b, pushed[i].width, &|p| line.fit.at(p)).len();
        for k in 0..count {
            line.stretch(pushed, (i, j), k, pass, budget);
        }
    }
}

/// Each of the `pairs` of `lines`, Tracks on the board, smoothed as one body per coupled
/// stretch (`pcb.track.smooth`), with one work budget per pair: whether each line
/// changed.
pub(in crate::route) fn on_board(
    copper: &Copper,
    pcb: &PcbDocument,
    lines: &mut [Pushed],
    pairs: &[(usize, usize)],
) -> Vec<bool> {
    let before: Vec<Vec<Point>> = lines.iter().map(|l| l.points.clone()).collect();
    for &(i, j) in pairs {
        let Some(fit) = fit(pcb, &lines[i], &lines[j]) else {
            continue;
        };
        let body = Body {
            copper,
            pcb,
            r: None,
            route: &[],
            hidden: &[],
            fit,
        };
        let mut budget = Budget::for_lines(1);
        let (mut a, mut b) = (lines[i].points.clone(), lines[j].points.clone());
        let count = find(&mut a, &mut b, lines[i].width, &|p| body.fit.at(p)).len();
        for k in 0..count {
            body.stretch(lines, (i, j), k, Pass::Board, &mut budget);
        }
    }
    lines
        .iter()
        .zip(&before)
        .map(|(l, b)| l.points != *b)
        .collect()
}

/// Whether the body from `p` to `q` on `layer`, `wide` and of both `nets`, keeps clear of
/// the board (all but `hidden`), the `others` pushed lines and the route's copper `route`:
/// against each, with the clearance of whichever Net needs more, its own two Nets apart.
#[allow(clippy::too_many_arguments, reason = "one test's whole setting")]
pub(in crate::route) fn clear(
    copper: &Copper,
    pcb: &PcbDocument,
    route: &[(Uuid, Option<Uuid>, Shape)],
    hidden: &[Uuid],
    others: &Moved,
    (layer, wide, nets): (Uuid, Nm, [Option<Uuid>; 2]),
    (p, q): (Point, Point),
    tally: &Tally,
) -> bool {
    [(nets[0], nets[1]), (nets[1], nets[0])]
        .iter()
        .all(|&(net, other)| {
            let body = (layer, wide, net);
            check(copper, pcb, body, hidden, p, q, tally)
                .without_nets(other.as_slice())
                .is_empty()
                && others.hits(pcb, body, p, q, tally).is_empty()
                && !push::too_close(pcb, body, push::segment(p, q, wide), route, tally)
        })
}

/// What smoothing a body is checked against.
struct Body<'a> {
    copper: &'a Copper,
    pcb: &'a PcbDocument,
    /// The route whose push this smooths; `None` for Tracks on the board.
    r: Option<&'a Request>,
    route: &'a [(Uuid, Option<Uuid>, Shape)],
    hidden: &'a [Uuid],
    fit: Windows<'a>,
}

impl Body<'_> {
    /// Lines `i` and `j` of `pushed` back in their board places, where both keep the rules
    /// there: whether they went back.
    fn back(&self, pushed: &mut [Pushed], i: usize, j: usize) -> bool {
        let (Some(a), Some(b)) = (
            smoothing::board_points(self.pcb, &pushed[i]),
            smoothing::board_points(self.pcb, &pushed[j]),
        ) else {
            return false;
        };
        let mut tmp = pushed.to_vec();
        tmp[i].points = a;
        tmp[j].points = b;
        let tally = Tally::default();
        let keeps = [i, j].into_iter().all(|x| {
            let clear = push::line_clear(
                self.copper,
                self.pcb,
                self.route,
                self.hidden,
                &tmp,
                x,
                &tally,
            );
            tmp[x].points.windows(2).all(|w| clear(w[0], w[1]))
        });
        if keeps {
            pushed[i].points = tmp[i].points.clone();
            pushed[j].points = tmp[j].points.clone();
        }
        keeps
    }

    /// Coupled stretch `k` of lines `i` and `j` of `pushed` smoothed as one body.
    fn stretch(
        &self,
        pushed: &mut [Pushed],
        (i, j): (usize, usize),
        k: usize,
        pass: Pass,
        budget: &mut Budget,
    ) {
        let width = pushed[i].width;
        let (mut a, mut b) = (pushed[i].points.clone(), pushed[j].points.clone());
        let mut found = find(&mut a, &mut b, width, &|p| self.fit.at(p));
        super::at_rule(self.pcb, pushed[i].net, pushed[i].layer, width, &mut found);
        let Some(s) = found.get(k) else {
            return;
        };
        let (shorten, fixed) = match pass {
            Pass::Clean => (false, self.centres(&pushed[i], &pushed[j], false)),
            Pass::Neighbours(Smoothing::Strong) => {
                (true, self.centres(&pushed[i], &pushed[j], true))
            }
            Pass::Neighbours(_) => (true, self.centres(&pushed[i], &pushed[j], false)),
            Pass::Board => (true, Vec::new()),
        };
        let settings = reda_router::Smoothing {
            shorten,
            from: 0,
            fixed,
            angles: Angles::of(&s.centre),
            micro: smoothing::micro_segment(self.pcb, pushed[i].net),
            entries: [None, None],
        };
        let tally = Tally::default();
        let others: Vec<Pushed> = (pushed.iter().enumerate())
            .filter(|(x, _)| *x != i && *x != j)
            .map(|(_, p)| p.clone())
            .collect();
        let others = Moved::of(&others);
        let hidden: Vec<Uuid> = (pushed.iter().flat_map(|p| p.objects()))
            .chain(self.hidden.iter().copied())
            .collect();
        let (layer, nets) = (pushed[i].layer, [pushed[i].net, pushed[j].net]);
        let wide = s.width(width);
        let clear = |p: Point, q: Point, budget: &mut Budget| {
            let clear = clear(
                self.copper,
                self.pcb,
                self.route,
                &hidden,
                &others,
                (layer, wide, nets),
                (p, q),
                &tally,
            );
            tally.pay(budget).is_ok() && clear
        };
        let centre = if shorten {
            smooth(&s.centre, &settings, &clear, budget)
        } else {
            smooth(&s.centre, &settings, &clear, &mut Budget::new(0))
        };
        if centre == s.centre {
            return;
        }
        let Some([ra, rb]) = relay(s, &centre, &a, &b) else {
            return;
        };
        let mut tmp = pushed.to_vec();
        tmp[i].points = push::tidy(splice(&a, s.a, &ra));
        tmp[j].points = push::tidy(splice(&b, s.b, &rb));
        if self.keeps(&tmp, [i, j], &tally) {
            pushed[i].points = tmp[i].points.clone();
            pushed[j].points = tmp[j].points.clone();
        }
        // Paid like any test; the stretch is decided either way.
        tally.pay(budget).ok();
    }

    /// Whether lines `lines` of `pushed` keep the Track Tool's rules, as a push's are
    /// checked, and gain no bad end, micro-segment or sharp join.
    fn keeps(&self, pushed: &[Pushed], lines: [usize; 2], tally: &Tally) -> bool {
        lines.into_iter().all(|x| {
            let line = &pushed[x];
            let clear = push::line_clear(
                self.copper,
                self.pcb,
                self.route,
                self.hidden,
                pushed,
                x,
                tally,
            );
            line.points.windows(2).all(|w| clear(w[0], w[1]))
                && !push::gains_bad_end(self.copper, pushed, x, self.hidden, tally)
                && !push::gains_micro_segment(self.pcb, line, tally)
                && !smoothing::gains_sharp_join(self.pcb, line, &self.before(line))
        })
    }

    /// The centreline corners that stay where they are: those of the two lines' coupled
    /// stretches before this click (or on the board, with `board`).
    fn centres(&self, a: &Pushed, b: &Pushed, board: bool) -> Vec<Point> {
        let shape = |line: &Pushed| {
            if board {
                smoothing::board_points(self.pcb, line).unwrap_or_default()
            } else {
                self.before(line)
            }
        };
        let (mut x, mut y) = (shape(a), shape(b));
        if x.len() < 2 || y.len() < 2 {
            return Vec::new();
        }
        find(&mut x, &mut y, a.width, &|p| self.fit.at(p))
            .into_iter()
            .flat_map(|s: Stretch| s.centre)
            .collect()
    }

    /// `line`'s shape before this click; on the board, as it is there.
    fn before(&self, line: &Pushed) -> Vec<Point> {
        match self.r {
            Some(r) => smoothing::before(self.pcb, r, line),
            None => smoothing::board_points(self.pcb, line).unwrap_or_else(|| line.points.clone()),
        }
    }
}
