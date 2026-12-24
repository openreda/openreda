//! A trimmed face of any surface, cut into cells: rectangles of its parameters over
//! which its points and directions are bounded, and which know how the face's edges run
//! through them.

use std::cell::{Ref, RefCell};

use super::curve::Curve;
use super::spans::Gauss;
use super::surface::{Jet, Surface};
use super::{Edge, Rect};
use crate::brep::curve::{V, add, length, sub, times};
use crate::rigid::dot;

/// How many pieces an integral takes at least between two breaks: a rational surface is no
/// polynomial, and one piece leaves eight digits.
const PIECES: usize = 2;

/// A use of an edge in a loop, with its curve in the surface's parameters.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Side {
    pub edge: usize,
    pub forward: bool,
    pub flat: Curve<2>,
    pub from: f64,
    pub to: f64,
}

impl Side {
    /// Where the loop comes onto this side, and where it leaves it.
    pub fn corners(&self) -> [[f64; 2]; 2] {
        let ends = [self.from, self.to].map(|t| self.flat.point(t));
        if self.forward {
            ends
        } else {
            [ends[1], ends[0]]
        }
    }
}

/// How a cell lies to the face.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum State {
    Out,
    In,
    /// Only this side, by its place in [`Face::sides`], comes near it.
    Edge(usize),
    /// Several sides do.
    Many,
}

/// A stretch of a side that comes near a cell.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Near {
    side: usize,
    from: f64,
    to: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Cell {
    pub part: Rect,
    /// Its middle.
    pub mid: Jet,
    /// Half its size in each parameter.
    pub h: [f64; 2],
    /// How far a point can be from the flat piece round the middle.
    pub stray: V,
    pub state: State,
    near: Vec<Near>,
    kids: Option<[usize; 2]>,
}

impl Cell {
    /// How far it can reach either way from its middle along `n`.
    pub fn half(&self, n: V) -> f64 {
        dot(self.mid.u, n).abs() * self.h[0]
            + dot(self.mid.v, n).abs() * self.h[1]
            + (0..3).map(|i| self.stray[i] * n[i].abs()).sum::<f64>()
    }

    /// No part of it is further than this from its middle.
    pub fn radius(&self) -> f64 {
        length(self.mid.u) * self.h[0] + length(self.mid.v) * self.h[1] + length(self.stray)
    }

    pub fn middle(&self) -> [f64; 2] {
        [0, 1].map(|i| (self.part[0][i] + self.part[1][i]) / 2.0)
    }

    /// Whether every two points of it and of `o` are more than `gap` apart.
    pub fn is_apart(&self, o: &Cell, gap: f64) -> bool {
        let between = sub(self.mid.at, o.mid.at);
        if length(between) > self.radius() + o.radius() + gap {
            return true;
        }
        let splits = |n: V| {
            let long = length(n);
            long > 0.0 && dot(between, n).abs() > self.half(n) + o.half(n) + gap * long
        };
        let across = |a: V, b: V| crate::rigid::cross(a, b);
        splits(between)
            || splits(self.mid.normal())
            || splits(o.mid.normal())
            || [self.mid.u, self.mid.v, o.mid.u, o.mid.v]
                .into_iter()
                .any(&splits)
            || splits(across(self.mid.u, o.mid.u))
            || splits(across(self.mid.u, o.mid.v))
            || splits(across(self.mid.v, o.mid.u))
            || splits(across(self.mid.v, o.mid.v))
    }
}

/// The middle of the derivatives over a part of a surface, and how far each component
/// strays from it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Slopes {
    pub u: V,
    pub v: V,
    pub off: [V; 2],
}

impl Slopes {
    /// The direction of a step `w` of the parameters, and how far it can turn.
    pub fn along(&self, w: [f64; 2]) -> (V, V) {
        (
            add(times(self.u, w[0]), times(self.v, w[1])),
            [0, 1, 2].map(|i| self.off[0][i] * w[0].abs() + self.off[1][i] * w[1].abs()),
        )
    }

    /// Whether no two points of a convex part with these can be one: every step moves
    /// its point the way the middle's would.
    pub fn is_single(&self) -> bool {
        let (u, v) = (length(self.u), length(self.v));
        if u == 0.0 || v == 0.0 {
            return false;
        }
        let sine = length(crate::rigid::cross(self.u, self.v)) / (u * v);
        length(self.off[0]) / u + length(self.off[1]) / v < 0.95 * sine
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Face {
    pub surface: Surface,
    /// +1 when the solid's outside is where [`Jet::normal`] points.
    pub sign: f64,
    pub shell: usize,
    pub sides: Vec<Side>,
    /// Where each loop's sides start in `sides`, and their count.
    pub loops: Vec<[usize; 2]>,
    /// A box that holds the loops.
    pub chart: Rect,
    /// The most a step of each parameter moves a point.
    pub scale: [f64; 2],
}

/// A face cut into cells, as finely as it was asked to be so far.
#[derive(Debug)]
pub(super) struct Cut<'a> {
    pub face: &'a Face,
    cells: RefCell<Vec<Cell>>,
}

/// How many cells a face may be cut into for all the questions asked of it.
const CELLS: usize = 1_500_000;

fn cross2(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

pub(super) fn hull(a: &Rect, b: &Rect) -> Rect {
    [
        [0, 1].map(|i| a[0][i].min(b[0][i])),
        [0, 1].map(|i| a[1][i].max(b[1][i])),
    ]
}

fn meets(a: &Rect, b: &Rect) -> bool {
    (0..2).all(|i| a[0][i] <= b[1][i] && b[0][i] <= a[1][i])
}

impl Face {
    pub fn new(
        surface: Surface,
        sign: f64,
        shell: usize,
        loops: Vec<Vec<Side>>,
        chart: Rect,
    ) -> Face {
        let limits = surface.limits(&chart);
        let mut spans = Vec::new();
        let mut sides = Vec::new();
        for list in loops {
            spans.push([sides.len(), list.len()]);
            sides.extend(list);
        }
        Face {
            surface,
            sign,
            shell,
            sides,
            loops: spans,
            chart,
            scale: [length(limits.u), length(limits.v)],
        }
    }

    /// How often its loops go round `p`; `None` when `p` is on one.
    pub fn winding(&self, p: [f64; 2]) -> Option<i64> {
        let mut turned = 0.0;
        for side in &self.sides {
            let mut sum = 0.0;
            for (piece, from, to) in side.flat.within(side.from, side.to) {
                let mut open = vec![(from, to, 0)];
                while let Some((a, b, depth)) = open.pop() {
                    let fat = piece.fat(a, b, 0.0);
                    // Seen from `p`, a stretch that keeps to one side of some line
                    // through `p` turns as its chord does.
                    let to_mid = [0, 1].map(|i| (fat.at[i] - p[i]) * self.scale[i]);
                    let step = [0, 1].map(|i| fat.step[i] * self.scale[i]);
                    let stray = [0, 1].map(|i| fat.stray[i] * self.scale[i]);
                    let clear = |n: [f64; 2]| {
                        let off = (to_mid[0] * n[0] + to_mid[1] * n[1]).abs();
                        off > (step[0] * n[0] + step[1] * n[1]).abs()
                            + stray[0] * n[0].abs()
                            + stray[1] * n[1].abs()
                    };
                    if clear(to_mid) || clear([-step[1], step[0]]) {
                        let ends = [a, b].map(|t| {
                            let q = piece.at(t).0;
                            [0, 1].map(|i| (q[i] - p[i]) * self.scale[i])
                        });
                        let flat = ends[0][0] * ends[1][0] + ends[0][1] * ends[1][1];
                        sum += cross2(ends[0], ends[1]).atan2(flat);
                        continue;
                    }
                    if depth == 48 {
                        return None;
                    }
                    let middle = (a + b) / 2.0;
                    open.extend([(a, middle, depth + 1), (middle, b, depth + 1)]);
                }
            }
            turned += if side.forward { sum } else { -sum };
        }
        Some((turned / std::f64::consts::TAU).round() as i64)
    }

    /// Whether `p` is inside its loops, or on one to within rounding.
    pub fn holds(&self, p: [f64; 2]) -> bool {
        self.winding(p).is_none_or(|w| w > 0)
    }

    /// The derivatives over `part`, across the places its pieces meet; `None` when that
    /// is too many pieces to be of use.
    pub fn slopes(&self, part: &Rect) -> Option<Slopes> {
        let stops = [0, 1].map(|k| {
            let mut stops = vec![part[0][k]];
            stops.extend(self.surface.breaks(k, part[0][k], part[1][k]));
            stops.push(part[1][k]);
            stops.sort_by(f64::total_cmp);
            stops
        });
        if (stops[0].len() - 1) * (stops[1].len() - 1) > 12 {
            return None;
        }
        let mut parts = Vec::new();
        for u in stops[0].windows(2) {
            for v in stops[1].windows(2) {
                let own = [[u[0], v[0]], [u[1], v[1]]];
                let h = [(u[1] - u[0]) / 2.0, (v[1] - v[0]) / 2.0];
                let limits = self.surface.limits(&own);
                let mid = self.surface.jet((u[0] + u[1]) / 2.0, (v[0] + v[1]) / 2.0);
                parts.push((
                    mid,
                    [limits.sway(h, [1.0, 0.0]), limits.sway(h, [0.0, 1.0])],
                ));
            }
        }
        let share = 1.0 / parts.len() as f64;
        let mean =
            |f: fn(&Jet) -> V| times((parts.iter()).fold([0.0; 3], |s, p| add(s, f(&p.0))), share);
        let (u, v) = (mean(|j| j.u), mean(|j| j.v));
        let off = |k: usize, f: fn(&Jet) -> V, middle: V| {
            [0, 1, 2].map(|i| {
                (parts.iter()).fold(0.0f64, |m, p| {
                    m.max((f(&p.0)[i] - middle[i]).abs() + p.1[k][i])
                })
            })
        };
        Some(Slopes {
            off: [off(0, |j| j.u, u), off(1, |j| j.v, v)],
            u,
            v,
        })
    }

    /// Its share of the solid's volume: a third of the integral over the face of the
    /// point against the outward normal, as one along the loops.
    pub fn volume(&self) -> f64 {
        let from = self.chart[0][0];
        let density = |u: f64, v: f64| {
            let j = self.surface.jet(u, v);
            dot(j.at, j.normal())
        };
        let wide = |i: usize| self.surface.period()[i].map_or(f64::INFINITY, |p| p / 8.0);
        let breaks = self.surface.breaks(0, self.chart[0][0], self.chart[1][0]);
        let across = |u: f64, v: f64| {
            let mut stops = vec![from];
            stops.extend(breaks.iter().filter(|b| **b < u));
            stops.push(u);
            (stops.windows(2))
                .map(|w| {
                    let pieces = ((w[1] - w[0]).abs() / wide(0)).ceil().max(PIECES as f64) as usize;
                    Gauss::over(w[0], w[1], pieces, |u| density(u, v))
                })
                .sum::<f64>()
        };
        self.along_loops(|side, t| {
            let (p, d) = side.flat.at(t);
            if d[1] == 0.0 {
                0.0
            } else {
                across(p[0], p[1]) * d[1]
            }
        }) * self.sign
            / 3.0
    }

    /// The integral of `f` along every loop.
    fn along_loops(&self, f: impl Fn(&Side, f64) -> f64) -> f64 {
        (self.sides.iter())
            .map(|side| {
                let mut stops = side.flat.stops(side.from, side.to);
                // Where it runs from one of the surface's pieces to the next, or far.
                let (a, b) = (side.flat.point(side.from), side.flat.point(side.to));
                if side.flat.is_straight() {
                    for k in 0..2 {
                        let (low, high) = (a[k].min(b[k]), a[k].max(b[k]));
                        let on = |at: f64| {
                            side.from + (side.to - side.from) * (at - a[k]) / (b[k] - a[k])
                        };
                        stops.extend(self.surface.breaks(k, low, high).into_iter().map(on));
                        if let Some(period) = self.surface.period()[k] {
                            let count = ((high - low) / (period / 8.0)).ceil() as usize;
                            let step = (side.to - side.from) / count.max(1) as f64;
                            stops.extend((1..count).map(|i| side.from + step * i as f64));
                        }
                    }
                    stops.sort_by(f64::total_cmp);
                }
                let sum: f64 = (stops.windows(2))
                    .map(|w| Gauss::over(w[0], w[1], PIECES, |t| f(side, t)))
                    .sum();
                if side.forward { sum } else { -sum }
            })
            .sum()
    }

    /// The signed area a loop encloses in the parameters.
    pub fn area(&self, list: usize) -> f64 {
        let [first, count] = self.loops[list];
        (self.sides[first..first + count].iter())
            .map(|side| {
                let stops = side.flat.stops(side.from, side.to);
                let sum: f64 = (stops.windows(2))
                    .map(|w| {
                        Gauss::over(w[0], w[1], 1, |t| {
                            let (p, d) = side.flat.at(t);
                            // Measured from the chart's corner, for rounding's sake.
                            cross2([0, 1].map(|i| p[i] - self.chart[0][i]), d) / 2.0
                        })
                    })
                    .sum();
                if side.forward { sum } else { -sum }
            })
            .sum()
    }

    /// The solid's outward normal at a point of the surface.
    pub fn outward(&self, j: &Jet) -> V {
        times(j.normal(), self.sign)
    }

    /// Its edges, each once.
    pub fn edges(&self) -> Vec<usize> {
        let mut out: Vec<usize> = self.sides.iter().map(|s| s.edge).collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Its corners, each once.
    pub fn vertices(&self, edges: &[Edge]) -> Vec<usize> {
        let mut out: Vec<usize> = (self.sides.iter())
            .flat_map(|s| edges[s.edge].ends)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}

impl<'a> Cut<'a> {
    pub fn new(face: &'a Face) -> Cut<'a> {
        let cut = Cut {
            face,
            cells: RefCell::new(Vec::new()),
        };
        let near: Vec<Near> = (face.sides.iter().enumerate())
            .map(|(side, s)| Near {
                side,
                from: s.from,
                to: s.to,
            })
            .collect();
        let root = cut.cell_of(face.chart, near);
        cut.cells.borrow_mut().push(root);
        cut
    }

    pub fn cell(&self, i: usize) -> Ref<'_, Cell> {
        Ref::map(self.cells.borrow(), |c| &c[i])
    }

    /// Whether so many cells were made that no more may be.
    pub fn is_spent(&self) -> bool {
        self.cells.borrow().len() > CELLS
    }

    /// The two halves of cell `i`, cut across its longer way.
    pub fn halves(&self, i: usize) -> [usize; 2] {
        self.halves_by(i, |cell, k| {
            let way = if k == 0 { cell.mid.u } else { cell.mid.v };
            length(way) * cell.h[k] + length(cell.stray_by(k, &self.face.surface))
        })
    }

    /// The two halves of cell `i`, cut across the way that leaves more open how far it
    /// reaches along `n`.
    pub fn halves_seen(&self, i: usize, n: V) -> [usize; 2] {
        self.halves_by(i, |cell, k| {
            let way = if k == 0 { cell.mid.u } else { cell.mid.v };
            let stray = cell.stray_by(k, &self.face.surface);
            dot(way, n).abs() * cell.h[k] + (0..3).map(|i| stray[i] * n[i].abs()).sum::<f64>()
        })
    }

    fn halves_by(&self, i: usize, long: impl Fn(&Cell, usize) -> f64) -> [usize; 2] {
        let (part, near, longer) = {
            let cell = self.cell(i);
            if let Some(kids) = cell.kids {
                return kids;
            }
            let long = [long(&cell, 0), long(&cell, 1)];
            (cell.part, cell.near.clone(), usize::from(long[1] > long[0]))
        };
        // Where two of the surface's pieces meet, before anywhere else.
        let at = [longer, 1 - longer].into_iter().find_map(|k| {
            let breaks = self.face.surface.breaks(k, part[0][k], part[1][k]);
            let middle = (part[0][k] + part[1][k]) / 2.0;
            (breaks.into_iter())
                .min_by(|a, b| (a - middle).abs().total_cmp(&(b - middle).abs()))
                .map(|b| (k, b))
        });
        let (k, at) = at.unwrap_or((longer, (part[0][longer] + part[1][longer]) / 2.0));
        let (mut low, mut high) = (part, part);
        low[1][k] = at;
        high[0][k] = at;
        let made = [low, high].map(|p| self.cell_of(p, near.clone()));
        let mut cells = self.cells.borrow_mut();
        let kids = [cells.len(), cells.len() + 1];
        cells.extend(made);
        cells[i].kids = Some(kids);
        kids
    }

    fn cell_of(&self, part: Rect, near: Vec<Near>) -> Cell {
        let h = [0, 1].map(|i| (part[1][i] - part[0][i]) / 2.0);
        let middle = [0, 1].map(|i| (part[0][i] + part[1][i]) / 2.0);
        // Half as large again: what lies just outside matters as much.
        let wide = [
            [0, 1].map(|i| middle[i] - 1.5 * h[i]),
            [0, 1].map(|i| middle[i] + 1.5 * h[i]),
        ];
        let near: Vec<Near> = (near.into_iter())
            .filter_map(|n| self.nearer(n, &wide, &h))
            .collect();
        let state = match near[..] {
            [] => match self.face.winding(middle) {
                Some(around) if around > 0 => State::In,
                Some(_) => State::Out,
                None => State::Many,
            },
            [one] => State::Edge(one.side),
            _ => State::Many,
        };
        Cell {
            mid: self.face.surface.jet(middle[0], middle[1]),
            stray: self.face.surface.limits(&part).stray(h),
            part,
            h,
            state,
            near,
            kids: None,
        }
    }

    /// The stretch of `n` that may pass through `wide`.
    fn nearer(&self, n: Near, wide: &Rect, h: &[f64; 2]) -> Option<Near> {
        let flat = &self.face.sides[n.side].flat;
        let mut open = vec![(n.from, n.to, 0)];
        let (mut from, mut to) = (f64::INFINITY, f64::NEG_INFINITY);
        while let Some((a, b, depth)) = open.pop() {
            // What lies inside what is already kept adds nothing.
            if a >= from && b <= to {
                continue;
            }
            let on = flat.boxed(a, b);
            if !meets(&on, wide) {
                continue;
            }
            let small = (0..2).all(|i| on[1][i] - on[0][i] <= h[i]);
            if small || depth == 8 {
                (from, to) = (from.min(a), to.max(b));
                continue;
            }
            let middle = (a + b) / 2.0;
            open.extend([(a, middle, depth + 1), (middle, b, depth + 1)]);
        }
        (from < to).then_some(Near { from, to, ..n })
    }

    /// The stretch of its one side that may come near a cell.
    pub fn stretch(&self, i: usize) -> Option<[f64; 2]> {
        let cell = self.cell(i);
        match cell.near[..] {
            [n] => Some([n.from, n.to]),
            _ => None,
        }
    }
}

impl Cell {
    /// How much of what it strays comes from its size in parameter `k`.
    fn stray_by(&self, k: usize, surface: &Surface) -> V {
        let limits = surface.limits(&self.part);
        let bend = if k == 0 { limits.uu } else { limits.vv };
        bend.map(|b| b * self.h[k] * self.h[k] / 2.0)
    }
}
