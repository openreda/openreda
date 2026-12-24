//! Solids where they are placed, to be measured against each other.

use std::collections::BinaryHeap;

use super::Free;
use super::measure::{Bit, FINE, Gap, Open, PARTS, Parts, Source, nearest};
use crate::brep::curve::{V, sub};
use crate::rigid::{Rigid, cross, dot};

/// A move that may also stretch: a point goes to `matrix` times it plus `translation`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Affine {
    /// Rows. It can be undone.
    pub matrix: [[f64; 3]; 3],
    pub translation: V,
}

impl From<&Rigid> for Affine {
    fn from(by: &Rigid) -> Affine {
        Affine {
            matrix: by.rotation,
            translation: by.translation,
        }
    }
}

impl Affine {
    pub fn apply(&self, p: V) -> V {
        let turned = self.apply_vector(p);
        [0, 1, 2].map(|i| turned[i] + self.translation[i])
    }

    pub fn apply_vector(&self, v: V) -> V {
        self.matrix.map(|row| dot(row, v))
    }

    /// Where it brings what `first` has already moved.
    pub fn after(&self, first: &Affine) -> Affine {
        let columns = [0, 1, 2].map(|k| first.matrix.map(|row| row[k]));
        Affine {
            matrix: self.matrix.map(|row| columns.map(|c| dot(row, c))),
            translation: self.apply(first.translation),
        }
    }

    /// The direction in which something looks before the move as `v` does after it: how far
    /// a point reaches along `v` afterwards is how far it reaches along this.
    pub fn seen(&self, v: V) -> V {
        [0, 1, 2].map(|k| (0..3).map(|i| self.matrix[i][k] * v[i]).sum())
    }

    /// The move back.
    pub fn inverse(&self) -> Affine {
        let translation = self.undo([0.0; 3]);
        let columns = [0, 1, 2].map(|k| {
            let mut axis = [0.0; 3];
            axis[k] = 1.0;
            sub(self.undo(axis), translation)
        });
        Affine {
            matrix: [0, 1, 2].map(|i| columns.map(|c| c[i])),
            translation,
        }
    }

    /// The point it brings to `p`.
    pub fn undo(&self, p: V) -> V {
        let [a, b, c] = self.matrix;
        let p = sub(p, self.translation);
        let across = [cross(b, c), cross(c, a), cross(a, b)];
        let size = dot(a, across[0]);
        [0, 1, 2].map(|i| (0..3).map(|k| across[k][i] * p[k]).sum::<f64>() / size)
    }
}

/// Something with a closed surface.
#[derive(Clone, Debug)]
pub(crate) enum Body {
    Solid(Free),
    /// Triangles wound counter-clockwise seen from outside.
    Facets(Vec<[V; 3]>),
}

/// Its parts, ready to be cut.
struct Ready<'a> {
    parts: Parts<'a>,
    bits: Vec<Bit<'a>>,
}

impl Body {
    /// The empty solid a set of triangles goes with.
    const NOTHING: Free = Free {
        vertices: Vec::new(),
        edges: Vec::new(),
        faces: Vec::new(),
        shells: 0,
        tolerance: 0.0,
        fine: 0.0,
        span: [[0.0; 3]; 2],
    };

    /// The box around it where `at` places it: around that of a solid, so mostly larger than
    /// need be. `None` when it has no surface.
    pub fn span(&self, at: &Affine) -> Option<[V; 2]> {
        let corners: Vec<V> = match self {
            Body::Solid(free) => (0..8)
                .map(|c| [0, 1, 2].map(|i| free.span[c >> i & 1][i]))
                .collect(),
            Body::Facets(list) => list.iter().flatten().copied().collect(),
        };
        let placed = corners.into_iter().map(|p| at.apply(p));
        placed.map(|p| [p, p]).reduce(|a, b| {
            [
                [0, 1, 2].map(|i| a[0][i].min(b[0][i])),
                [0, 1, 2].map(|i| a[1][i].max(b[1][i])),
            ]
        })
    }

    fn ready<'a>(&'a self, nothing: &'a Free, at: &'a Affine) -> Ready<'a> {
        let (parts, all) = match self {
            Body::Solid(free) => {
                let parts = Parts::new(free);
                let all = parts.all();
                (parts, all)
            }
            Body::Facets(list) => (
                Parts::new(nothing),
                list.iter().map(|t| Parts::facet(*t)).collect(),
            ),
        };
        Ready {
            parts,
            bits: all.iter().map(|b| b.placed(Some(at))).collect(),
        }
    }

    /// A point of its surface.
    fn first(&self) -> Option<V> {
        match self {
            Body::Solid(free) => free.vertices.first().copied(),
            Body::Facets(list) => list.first().map(|t| t[0]),
        }
    }

    /// Whether `p` is in its material; `None` when that can't be told.
    fn contains(&self, p: V) -> Option<bool> {
        match self {
            Body::Solid(free) => free.contains(p),
            Body::Facets(list) => {
                // The part of the whole view from `p` that it takes: all of it, or none.
                let seen: f64 = (list.iter())
                    .map(|t| {
                        let [a, b, c] = t.map(|q| sub(q, p));
                        let [x, y, z] = [a, b, c].map(|v| dot(v, v).sqrt());
                        let volume = dot(a, cross(b, c));
                        let rest = x * y * z + dot(a, b) * z + dot(b, c) * x + dot(c, a) * y;
                        2.0 * volume.atan2(rest)
                    })
                    .sum();
                let turns = seen / (4.0 * std::f64::consts::PI);
                ((turns - turns.round()).abs() < 1e-3).then_some(turns.round() != 0.0)
            }
        }
    }

    /// The least distance between two of them, to within `fine` nm, or until it is surely
    /// over `enough`. Zero when one is inside the other.
    pub fn gap(a: (&Body, &Affine), b: (&Body, &Affine), fine: f64, enough: f64) -> Gap {
        let nothing = Body::NOTHING;
        let (x, y) = (a.0.ready(&nothing, a.1), b.0.ready(&nothing, b.1));
        let gap = nearest(
            &x.parts,
            Some(a.1),
            (&x.bits, &y.bits),
            Some((&y.parts, b.1)),
            fine,
            enough,
        );
        if gap.low >= enough {
            return gap;
        }
        // Apart, or one wholly within the other: then so is any point of it.
        let inside = |a: (&Body, &Affine), b: (&Body, &Affine)| match b.0.first() {
            Some(p) => a.0.contains(a.1.undo(b.1.apply(p))),
            None => Some(false),
        };
        let within = [inside(a, b), inside(b, a)];
        let high = match within.contains(&Some(true)) {
            true => 0.0,
            false => gap.high,
        };
        match within {
            [Some(false), Some(false)] => gap,
            // Too near a surface to say which side it is on.
            _ => Gap {
                low: 0.0,
                high,
                ..gap
            },
        }
    }

    /// No less and no more than it reaches along the unit vector `n`.
    pub fn reach(&self, at: &Affine, n: V) -> [f64; 2] {
        let nothing = Body::NOTHING;
        let still = Affine::from(&Rigid::IDENTITY);
        let along = at.seen(n);
        let from = dot(at.translation, n);
        let own = match self {
            Body::Solid(_) => {
                let ready = self.ready(&nothing, &still);
                Free::furthest(&ready.parts, ready.bits, along)
            }
            Body::Facets(list) => {
                let far = (list.iter().flatten())
                    .map(|p| dot(*p, along))
                    .fold(f64::NEG_INFINITY, f64::max);
                [far; 2]
            }
        };
        own.map(|v| v + from)
    }

    /// How far the cut of its surface by the plane `dot(n, p) = level` reaches along the
    /// unit vector `way` in that plane: surely at least the first and at most the second.
    /// `None` when the plane surely misses it, by more than `off` nm. The first is −∞ when
    /// it can't be told whether they meet.
    pub fn cut_reach(
        &self,
        at: &Affine,
        (n, level): (V, f64),
        off: f64,
        way: V,
    ) -> Option<[f64; 2]> {
        self.cut(&Body::NOTHING, at, (n, level), off, way)
    }

    fn cut<'a>(
        &'a self,
        nothing: &'a Free,
        at: &'a Affine,
        (n, level): (V, f64),
        off: f64,
        way: V,
    ) -> Option<[f64; 2]> {
        let Ready { parts, bits } = self.ready(nothing, at);
        let mut best = f64::NEG_INFINITY;
        let mut heap: BinaryHeap<Open<Bit<'a>>> = BinaryHeap::new();
        let offer = |bits: Vec<Bit<'a>>, best: &mut f64, heap: &mut BinaryHeap<_>| {
            for bit in bits {
                let from = dot(bit.at, n) - level;
                if from.abs() > bit.half(n) + off {
                    continue;
                }
                let (middle, half) = (dot(bit.at, way), bit.half(way));
                if middle + half <= *best {
                    continue;
                }
                // It has points on both sides, and so one in the plane.
                let across = match bit.source {
                    Source::Corner => false,
                    Source::Facet(corners) => {
                        let level = corners.map(|p| dot(at.apply(p), n) - level);
                        level.iter().any(|v| *v > off) && level.iter().any(|v| *v < -off)
                    }
                    Source::Edge(..) | Source::Cell(..) => {
                        let sure = bit.half(n) - 2.0 * bit.sway(n);
                        parts.is_whole(&bit) && from.abs() + off < sure
                    }
                };
                if across {
                    *best = best.max(middle - half);
                }
                heap.push(Open {
                    rank: middle + half,
                    of: bit,
                });
            }
        };
        offer(bits, &mut best, &mut heap);
        let mut steps = 0;
        let mut most = f64::NEG_INFINITY;
        while let Some(top) = heap.pop() {
            steps += 1;
            most = most.max(best);
            if top.rank <= best + 10.0 * FINE || steps > PARTS || parts.is_spent() {
                most = top.rank.max(best);
                break;
            }
            // By turns along the plane and across it.
            let seen = at.seen(if steps % 2 == 0 { n } else { way });
            let halves = parts.halves(&top.of, Some(seen));
            // A corner, or a triangle's place, is as small as it gets.
            if halves.is_empty() {
                most = most.max(top.rank);
                continue;
            }
            let halves = halves.iter().map(|b| b.placed(Some(at))).collect();
            offer(halves, &mut best, &mut heap);
        }
        (most > f64::NEG_INFINITY || best > f64::NEG_INFINITY).then_some([best, most.max(best)])
    }
}
