//! One trimmed face in nm: its surface, its loops in the surface's chart, and where a
//! point lies to it.

use std::f64::consts::{PI, TAU};

use super::curve::{Curve, V, add, distance, span, times};
use super::surface::{Surface, Track};
use crate::rigid::{cross, dot};

/// A piece of a loop in the chart, in the direction the loop runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Flat {
    Straight {
        from: [f64; 2],
        to: [f64; 2],
    },
    Round {
        centre: [f64; 2],
        radius: f64,
        /// The angle it starts at, counter-clockwise from the chart's first axis.
        start: f64,
        /// How far it turns, counter-clockwise positive.
        sweep: f64,
    },
}

impl Flat {
    /// `track` over an edge's interval, scaled to the chart and backwards when the loop
    /// uses the edge so.
    pub fn of(track: &Track, interval: [f64; 2], scale: [f64; 2], forward: bool) -> Flat {
        let [t0, t1] = match forward {
            true => interval,
            false => [interval[1], interval[0]],
        };
        match *track {
            Track::Straight { .. } => {
                let at = |t: f64| {
                    let p = track.at(t);
                    [p[0] * scale[0], p[1] * scale[1]]
                };
                Flat::Straight {
                    from: at(t0),
                    to: at(t1),
                }
            }
            // Only a plane has these, and its chart isn't scaled.
            Track::Round {
                centre,
                x,
                y,
                radius,
            } => {
                let hand = (x[0] * y[1] - x[1] * y[0]).signum();
                Flat::Round {
                    centre,
                    radius,
                    start: x[1].atan2(x[0]) + hand * t0,
                    sweep: hand * (t1 - t0),
                }
            }
        }
    }

    pub fn at(&self, share: f64) -> [f64; 2] {
        match *self {
            Flat::Straight { from, to } => [0, 1].map(|i| from[i] + (to[i] - from[i]) * share),
            Flat::Round {
                centre,
                radius,
                start,
                sweep,
            } => {
                let (sin, cos) = (start + sweep * share).sin_cos();
                [centre[0] + radius * cos, centre[1] + radius * sin]
            }
        }
    }

    /// How fast its second coordinate changes over its share.
    fn climb(&self, share: f64) -> f64 {
        match *self {
            Flat::Straight { from, to } => to[1] - from[1],
            Flat::Round {
                radius,
                start,
                sweep,
                ..
            } => radius * sweep * (start + sweep * share).cos(),
        }
    }

    /// Twice the signed area between it and the chart's origin.
    fn twice_area(&self) -> f64 {
        let (a, b) = (self.at(0.0), self.at(1.0));
        let chord = a[0] * b[1] - a[1] * b[0];
        match *self {
            Flat::Straight { .. } => chord,
            Flat::Round { radius, sweep, .. } => chord + radius * radius * (sweep - sweep.sin()),
        }
    }

    /// The angle it turns through seen from `p`, which must not be on it.
    fn turn(&self, p: [f64; 2]) -> f64 {
        let pieces = match self {
            Flat::Straight { .. } => 1,
            // Under half a turn each, so what lies between piece and chord is a cap.
            Flat::Round { sweep, .. } => (sweep.abs() / 2.0).ceil().max(1.0) as usize,
        };
        let mut sum = 0.0;
        for i in 0..pieces {
            let [a, b] = [i, i + 1].map(|k| self.at(k as f64 / pieces as f64));
            let (u, v) = ([a[0] - p[0], a[1] - p[1]], [b[0] - p[0], b[1] - p[1]]);
            sum += (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1]);
            if let Flat::Round {
                centre,
                radius,
                sweep,
                ..
            } = *self
            {
                // Between the piece and its chord, the chord turned the other way round.
                let side = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
                let within = (p[0] - centre[0]).hypot(p[1] - centre[1]) < radius;
                if within && side * sweep < 0.0 {
                    sum += TAU.copysign(sweep);
                }
            }
        }
        sum
    }
}

/// The signed area of a closed loop: positive counter-clockwise.
pub(crate) fn area(list: &[Flat]) -> f64 {
    list.iter().map(Flat::twice_area).sum::<f64>() / 2.0
}

/// How often the loop goes round `p`, counter-clockwise positive.
pub(crate) fn winding(list: &[Flat], p: [f64; 2]) -> i64 {
    let turned: f64 = list.iter().map(|f| f.turn(p)).sum();
    (turned / TAU).round() as i64
}

/// The integral of `f` from `a` to `b` by Gauss's rule of five points on each piece.
fn gauss(a: f64, b: f64, pieces: usize, f: impl Fn(f64) -> f64) -> f64 {
    let far = (5.0 + 2.0 * (10.0f64 / 7.0).sqrt()).sqrt() / 3.0;
    let near = (5.0 - 2.0 * (10.0f64 / 7.0).sqrt()).sqrt() / 3.0;
    let weigh = |s: f64| (322.0 + s * 13.0 * 70f64.sqrt()) / 900.0;
    let half = (b - a) / pieces as f64 / 2.0;
    let mut sum = 0.0;
    for i in 0..pieces {
        let middle = a + half * (2 * i + 1) as f64;
        sum += 128.0 / 225.0 * f(middle);
        for (at, weight) in [(near, weigh(1.0)), (far, weigh(-1.0))] {
            sum += weight * (f(middle - half * at) + f(middle + half * at));
        }
    }
    sum * half
}

/// A use of an edge in a loop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Use {
    pub edge: usize,
    pub forward: bool,
}

/// An edge as its faces share it: its curve, or the point it collapsed to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Side {
    Curve(Curve),
    Point(V),
}

impl Side {
    pub fn nearest(&self, p: V) -> f64 {
        match self {
            Side::Curve(c) => c.nearest(p).1,
            Side::Point(at) => distance(*at, p),
        }
    }

    pub fn curve(&self) -> Option<&Curve> {
        match self {
            Side::Curve(c) => Some(c),
            Side::Point(_) => None,
        }
    }

    pub fn reach(&self, n: V) -> f64 {
        match self {
            Side::Curve(c) => c.reach(n),
            Side::Point(at) => dot(*at, n),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Face {
    pub surface: Surface,
    /// +1 when the solid's outside is the surface's, −1 when it is the other side.
    pub sign: f64,
    pub shell: usize,
    pub uses: Vec<Vec<Use>>,
    pub loops: Vec<Vec<Flat>>,
    /// The nm of one step of each parameter in `loops`.
    pub scale: [f64; 2],
    /// The box of `loops`.
    pub chart: [[f64; 2]; 2],
    /// Its edges, each once.
    pub edges: Vec<usize>,
    /// The box around it.
    pub span: [V; 2],
}

/// Where a point of a face's surface lies to the face.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pub inside: bool,
    /// How far the nearest edge is.
    pub edge: f64,
}

impl Place {
    /// Inside, and more than `gap` from every edge.
    pub fn is_well_inside(&self, gap: f64) -> bool {
        self.inside && self.edge > gap
    }

    pub fn is_on(&self, gap: f64) -> bool {
        self.inside || self.edge <= gap
    }
}

impl Face {
    /// The box of loops in a chart.
    pub fn chart_of(loops: &[Vec<Flat>]) -> [[f64; 2]; 2] {
        let mut out = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
        for flat in loops.iter().flatten() {
            // The quarters of a circle are close enough: only charts that repeat are
            // measured by this, and those have no circles.
            for share in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let p = flat.at(share);
                for i in 0..2 {
                    out[0][i] = out[0][i].min(p[i]);
                    out[1][i] = out[1][i].max(p[i]);
                }
            }
        }
        out
    }

    /// Where `p`, a point of the surface, lies to the face.
    pub fn place(&self, sides: &[Side], p: V) -> Place {
        let edge = (self.edges.iter())
            .map(|e| sides[*e].nearest(p))
            .fold(f64::INFINITY, f64::min);
        let chart = self.surface.chart(p);
        // Every turn that may bring it into the loops.
        let turns = |i: usize| -> Vec<f64> {
            let at = chart[i] * self.scale[i];
            let Some(period) = self.surface.period()[i].map(|p| p * self.scale[i]) else {
                return vec![at];
            };
            let first = ((self.chart[0][i] - at) / period).ceil() as i64;
            let last = ((self.chart[1][i] - at) / period).floor() as i64;
            (first..=last).map(|k| at + k as f64 * period).collect()
        };
        let (us, vs) = (turns(0), turns(1));
        let inside = us.iter().any(|u| {
            vs.iter().any(|v| {
                let around: i64 = self.loops.iter().map(|l| winding(l, [*u, *v])).sum();
                around > 0
            })
        });
        Place { inside, edge }
    }

    /// The solid's outward normal at a point of the face.
    pub fn outward(&self, p: V) -> V {
        times(self.surface.normal(p), self.sign)
    }

    /// How far it reaches along the unit vector `n`.
    pub fn reach(&self, sides: &[Side], n: V) -> f64 {
        let edges = (self.edges.iter())
            .map(|e| sides[*e].reach(n))
            .fold(f64::NEG_INFINITY, f64::max);
        (self.surface.crests(n).into_iter())
            .filter(|p| self.place(sides, *p).inside)
            .map(|p| dot(p, n))
            .fold(edges, f64::max)
    }

    pub fn span_of(&self, sides: &[Side]) -> [V; 2] {
        span(|n| self.reach(sides, n))
    }

    /// Points of the face well inside it, one beside the middle of each of its edges.
    pub fn inner(&self, sides: &[Side], gap: f64) -> Vec<V> {
        let mut out = Vec::new();
        for used in self.uses.iter().flatten() {
            let Side::Curve(curve) = &sides[used.edge] else {
                continue;
            };
            let s = curve.middle();
            let p = curve.point(s);
            // A loop keeps the face on its left, seen from the chart's own side.
            let left = cross(
                times(self.surface.normal(p), self.surface.hand()),
                curve.tangent(s),
            );
            let left = times(left, if used.forward { 1.0 } else { -1.0 });
            let mut step = curve.long() / 4.0;
            if let Some(bend) = self.surface.bend(p) {
                step = step.min(bend * PI / 8.0);
            }
            while step > 4.0 * gap {
                let near = add(p, times(left, step));
                let on = self.surface.point(self.surface.chart(near));
                if self.place(sides, on).is_well_inside(2.0 * gap) {
                    out.push(on);
                    break;
                }
                step /= 2.0;
            }
        }
        out
    }

    /// Its share of the solid's volume: a third of the integral over the face of the
    /// point against the outward normal. The integral over the chart is turned into one
    /// along the loops, and both are summed by Gauss's rule over short pieces of smooth
    /// functions, so the result is right to about ten digits.
    pub fn volume(&self) -> f64 {
        let from = self.chart[0][0];
        let [su, sv] = self.scale;
        let density = |u: f64, v: f64| {
            let p = self.surface.point([u / su, v / sv]);
            dot(p, self.surface.normal(p)) * self.surface.spread(p) / (su * sv)
        };
        // An eighth of a turn at most, where the surface turns at all.
        let longest = |i: usize| {
            let turns = self.surface.turns()[i];
            let piece = if turns { TAU / 8.0 } else { f64::INFINITY };
            piece * self.scale[i]
        };
        let across = |u: f64, v: f64| {
            let pieces = ((u - from).abs() / longest(0)).ceil().max(1.0) as usize;
            gauss(from, u, pieces, |u| density(u, v))
        };
        let mut sum = 0.0;
        for flat in self.loops.iter().flatten() {
            let (a, b) = (flat.at(0.0), flat.at(1.0));
            let pieces = match flat {
                Flat::Straight { .. } => (0..2)
                    .map(|i| ((b[i] - a[i]).abs() / longest(i)).ceil())
                    .fold(1.0, f64::max),
                Flat::Round { sweep, .. } => (sweep.abs() / (PI / 8.0)).ceil().max(1.0),
            };
            sum += gauss(0.0, 1.0, pieces as usize, |share| {
                let ([u, v], climb) = (flat.at(share), flat.climb(share));
                if climb == 0.0 {
                    0.0
                } else {
                    across(u, v) * climb
                }
            });
        }
        self.sign * sum / 3.0
    }

    /// Whether the chart covers no point of the surface twice, and none that isn't there.
    pub fn is_single(&self, tolerance: f64) -> bool {
        let once = (0..2).all(|i| {
            let wide = self.chart[1][i] - self.chart[0][i];
            (self.surface.period()[i]).is_none_or(|p| wide <= p * self.scale[i] + tolerance)
        });
        let heights = [self.chart[0][1], self.chart[1][1]].map(|v| v / self.scale[1]);
        once && heights
            .iter()
            .all(|v| self.surface.has_height(*v, tolerance))
    }
}
