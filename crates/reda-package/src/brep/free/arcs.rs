//! Curves that must not meet but at an end they share, in space or in a face's
//! parameters.

use super::curve::{Curve, Piece, inner, size};

/// A stretch of one of a curve's pieces.
#[derive(Clone, Copy)]
struct Arc<'a, const D: usize> {
    piece: &'a Piece<D>,
    from: f64,
    to: f64,
    /// Whether it holds the curve's own start, and its end.
    ends: [bool; 2],
}

fn arcs<const D: usize>(c: &Curve<D>, from: f64, to: f64) -> Vec<Arc<'_, D>> {
    (c.within(from, to))
        .map(|(piece, low, high)| Arc {
            piece,
            from: low,
            to: high,
            ends: [low == from, high == to],
        })
        .collect()
}

impl<const D: usize> Arc<'_, D> {
    fn halves(self) -> [Self; 2] {
        let middle = (self.from + self.to) / 2.0;
        [
            Arc {
                to: middle,
                ends: [self.ends[0], false],
                ..self
            },
            Arc {
                from: middle,
                ends: [false, self.ends[1]],
                ..self
            },
        ]
    }

    /// The derivative at its middle, and how far that turns over it.
    fn slope(&self) -> ([f64; D], [f64; D]) {
        let h = (self.to - self.from) / 2.0;
        let d = self.piece.at((self.from + self.to) / 2.0).1;
        (d, self.piece.bend.map(|b| b * h))
    }

    /// The least its derivative, turned to lead away from `end`, moves along `n` for each
    /// step of its length.
    fn leads(&self, end: usize, n: [f64; D]) -> f64 {
        let (d, off) = self.slope();
        let sign = if end == 0 { 1.0 } else { -1.0 };
        let least = sign * inner(d, n) - (0..D).map(|i| off[i] * n[i].abs()).sum::<f64>();
        least / (size(d) + size(off))
    }

    fn away(&self, end: usize) -> [f64; D] {
        let d = self.slope().0;
        let long = size(d).copysign(if end == 0 { 1.0 } else { -1.0 });
        d.map(|v| v / long)
    }
}

/// What is known of two curves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Apart<const D: usize> {
    Yes,
    /// It can't be told here.
    Unknown([f64; D]),
}

/// How near counts as meeting, and how far from a shared end that is allowed.
#[derive(Clone, Copy, Debug)]
pub(super) struct Room {
    pub gap: f64,
    /// The gap, and how far off the two may be where they join.
    pub slack: f64,
    pub room: f64,
}

/// The least share of a step along which two things leaving one place must part.
fn least(room: Room) -> f64 {
    room.slack / room.room
}

/// Rounding of coordinates in nm.
const HAIR: f64 = 1e-7;

const STEPS: usize = 40_000;

/// Whether two arcs that both hold the ends given leave them so differently that they
/// come near each other nowhere but there.
fn part<const D: usize>(a: &Arc<'_, D>, ea: usize, b: &Arc<'_, D>, eb: usize, room: Room) -> bool {
    let (ua, ub) = (a.away(ea), b.away(eb));
    let n: [f64; D] = std::array::from_fn(|i| ua[i] - ub[i]);
    let long = size(n);
    if long < 1e-9 {
        return false;
    }
    let n = n.map(|v| v / long);
    a.leads(ea, n) >= least(room) && b.leads(eb, n.map(|v| -v)) >= least(room)
}

fn separate<const D: usize>(a: &Arc<'_, D>, b: &Arc<'_, D>, gap: f64) -> bool {
    let (fa, fb) = (
        a.piece.fat(a.from, a.to, HAIR),
        b.piece.fat(b.from, b.to, HAIR),
    );
    let between: [f64; D] = std::array::from_fn(|i| fa.at[i] - fb.at[i]);
    if size(between) > fa.radius() + fb.radius() + gap {
        return true;
    }
    let without = |v: [f64; D], w: [f64; D]| -> [f64; D] {
        let square = inner(w, w);
        if square == 0.0 {
            return v;
        }
        let by = inner(v, w) / square;
        std::array::from_fn(|i| v[i] - by * w[i])
    };
    let first = without(between, fa.step);
    let ways = [
        between,
        first,
        without(between, fb.step),
        without(first, without(fb.step, fa.step)),
    ];
    ways.iter().any(|n| {
        let long = size(*n);
        long > 0.0 && inner(between, *n).abs() > fa.half(*n) + fb.half(*n) + gap * long
    })
}

/// Whether the two curves, over their intervals, meet only at the ends in `joined`: which
/// end of `a`, and which of `b`.
pub(super) fn apart<const D: usize>(
    (a, a_ends): (&Curve<D>, [f64; 2]),
    (b, b_ends): (&Curve<D>, [f64; 2]),
    joined: &[(usize, usize)],
    room: Room,
) -> Apart<D> {
    let others = arcs(b, b_ends[0], b_ends[1]);
    let open = (arcs(a, a_ends[0], a_ends[1]).into_iter())
        .flat_map(|x| others.iter().map(move |y| (x, *y)))
        .collect();
    settle(open, joined, room)
}

/// Whether the curve doesn't cross itself; `closed` when it ends where it starts.
pub(super) fn simple<const D: usize>(
    c: &Curve<D>,
    ends: [f64; 2],
    closed: bool,
    room: Room,
) -> Apart<D> {
    let all = arcs(c, ends[0], ends[1]);
    let mut open: Vec<(Arc<'_, D>, Arc<'_, D>)> = Vec::new();
    for (i, x) in all.iter().enumerate() {
        open.extend(all[i..].iter().map(|y| (*x, *y)));
    }
    let joined: &[(usize, usize)] = if closed { &[(0, 1), (1, 0)] } else { &[] };
    settle(open, joined, room)
}

fn settle<'a, const D: usize>(
    mut open: Vec<(Arc<'a, D>, Arc<'a, D>)>,
    joined: &[(usize, usize)],
    room: Room,
) -> Apart<D> {
    let mut steps = 0;
    while let Some((a, b)) = open.pop() {
        let same = std::ptr::eq(a.piece, b.piece) && (a.from, a.to) == (b.from, b.to);
        if same {
            // Turning by less than a right angle, it can't come back to itself.
            if a.leads(0, a.away(0)) <= 0.05 {
                let [l, r] = a.halves();
                open.extend([(l, l), (r, r), (l, r)]);
            }
            continue;
        }
        if separate(&a, &b, room.gap) {
            continue;
        }
        // One runs on into the other, within a curve or from piece to piece.
        let follows = std::ptr::eq(a.piece, b.piece) || a.piece.to == b.piece.from;
        if follows && a.to == b.from && !a.ends[1] && part(&a, 1, &b, 0, room) {
            continue;
        }
        let held = |&&(ea, eb): &&(usize, usize)| a.ends[ea] && b.ends[eb];
        if let Some((ea, eb)) = joined.iter().find(held) {
            let corner = a.piece.at([a.from, a.to][*ea]).0;
            let within = |x: &Arc<'_, D>| {
                let fat = x.piece.fat(x.from, x.to, HAIR);
                let off: [f64; D] = std::array::from_fn(|i| fat.at[i] - corner[i]);
                size(off) + fat.radius() <= room.room
            };
            if part(&a, *ea, &b, *eb, room) || within(&a) && within(&b) {
                continue;
            }
        }
        steps += 1;
        let (fa, fb) = (
            a.piece.fat(a.from, a.to, HAIR),
            b.piece.fat(b.from, b.to, HAIR),
        );
        if steps > STEPS || fa.radius().max(fb.radius()) < room.gap / 4.0 {
            return Apart::Unknown(a.piece.at((a.from + a.to) / 2.0).0);
        }
        if fa.radius() >= fb.radius() {
            open.extend(a.halves().map(|x| (x, b)));
        } else {
            open.extend(b.halves().map(|y| (a, y)));
        }
    }
    Apart::Yes
}
