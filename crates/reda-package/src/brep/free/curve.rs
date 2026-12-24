//! Curves in space (nm) or in a face's parameters, as smooth pieces that know how far
//! they can bend. A piece's point and direction are worked out where they are asked for;
//! what holds between two such places follows from the bound on its second derivative.

use std::f64::consts::TAU;

use super::spline::{Axis, Pole, Quotient, bernstein, less_line};
use crate::geometry::{Basis, CadCurve, Spline};

/// The shape of one piece.
#[derive(Clone, Debug, PartialEq)]
enum Form<const D: usize> {
    Line {
        at: [f64; D],
        rate: [f64; D],
    },
    /// `centre + x·cos t + y·sin t`.
    Round {
        centre: [f64; D],
        x: [f64; D],
        y: [f64; D],
    },
    /// `centre + x·cosh t + y·sinh t`.
    Hyperbola {
        centre: [f64; D],
        x: [f64; D],
        y: [f64; D],
    },
    /// `centre + x·t² + y·t`.
    Parabola {
        centre: [f64; D],
        x: [f64; D],
        y: [f64; D],
    },
    /// Control points measured from `origin`, over the piece's own length.
    Bezier {
        origin: [f64; D],
        poles: Vec<Pole<D>>,
    },
}

/// A smooth piece from `from` to `to`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Piece<const D: usize> {
    pub from: f64,
    pub to: f64,
    form: Form<D>,
    /// No component of its first derivative gets above this, either way.
    pub speed: [f64; D],
    /// Nor of its second derivative.
    pub bend: [f64; D],
}

/// What holds all of a stretch of a curve: see [`Piece::fat`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Fat<const D: usize> {
    pub at: [f64; D],
    pub step: [f64; D],
    pub stray: [f64; D],
}

impl<const D: usize> Fat<D> {
    /// How far it can reach either way from its middle along `n`.
    pub fn half(&self, n: [f64; D]) -> f64 {
        inner(self.step, n).abs() + (0..D).map(|i| self.stray[i] * n[i].abs()).sum::<f64>()
    }

    /// No part of it is further than this from its middle.
    pub fn radius(&self) -> f64 {
        size(self.step) + size(self.stray)
    }
}

pub(super) fn inner<const D: usize>(a: [f64; D], b: [f64; D]) -> f64 {
    a.iter().zip(&b).map(|(a, b)| a * b).sum()
}

pub(super) fn size<const D: usize>(a: [f64; D]) -> f64 {
    inner(a, a).sqrt()
}

/// A curve over one interval of its parameter.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Curve<const D: usize> {
    pub pieces: Vec<Piece<D>>,
}

fn each<const D: usize>(f: impl Fn(usize) -> f64) -> [f64; D] {
    std::array::from_fn(f)
}

fn largest<const D: usize>(list: impl Iterator<Item = [f64; D]>) -> [f64; D] {
    list.fold([0.0; D], |m, v| each(|i| m[i].max(v[i].abs())))
}

/// The quotient the control points stand for, a share of its way along, and how it
/// moves with that.
fn quotient_at<const D: usize>(poles: &[Pole<D>], share: f64) -> ([f64; D], [f64; D]) {
    let (b, d) = bernstein(poles.len() - 1, share);
    let (mut p, mut w) = ([0.0; D], 0.0);
    let (mut dp, mut dw) = ([0.0; D], 0.0);
    for (pole, (b, d)) in poles.iter().zip(b.iter().zip(&d)) {
        for i in 0..D {
            p[i] += pole.at[i] * b;
            dp[i] += pole.at[i] * d;
        }
        w += pole.weight * b;
        dw += pole.weight * d;
    }
    let at: [f64; D] = each(|i| p[i] / w);
    (at, each(|i| (dp[i] - at[i] * dw) / w))
}

impl<const D: usize> Piece<D> {
    fn new(from: f64, to: f64, form: Form<D>) -> Piece<D> {
        let far = from.abs().max(to.abs());
        let (speed, bend) = match &form {
            Form::Line { rate, .. } => (rate.map(f64::abs), [0.0; D]),
            Form::Round { x, y, .. } => {
                let most = each(|i| x[i].hypot(y[i]));
                (most, most)
            }
            Form::Hyperbola { x, y, .. } => {
                let most = each(|i| (x[i].abs() + y[i].abs()) * far.cosh());
                (most, most)
            }
            Form::Parabola { x, y, .. } => (
                each(|i| 2.0 * far * x[i].abs() + y[i].abs()),
                each(|i| 2.0 * x[i].abs()),
            ),
            Form::Bezier { poles, .. } => {
                let long = to - from;
                let (at, step) = quotient_at(poles, 0.5);
                let start = each(|i| at[i] - step[i] / 2.0);
                let poles = &less_line(poles, start, step);
                let p = poles.len() - 1;
                let first = p as f64 / long;
                let second = first * p.saturating_sub(1) as f64 / long;
                let steps = |list: &[Pole<D>]| -> Vec<Pole<D>> {
                    (list.windows(2))
                        .map(|w| Pole {
                            at: each(|i| w[1].at[i] - w[0].at[i]),
                            weight: w[1].weight - w[0].weight,
                        })
                        .collect()
                };
                let once = steps(poles);
                let twice = steps(&once);
                let most = |list: &[Pole<D>], by: f64| {
                    let at = largest(list.iter().map(|p| p.at)).map(|v| v * by);
                    let w = list.iter().fold(0.0f64, |m, p| m.max(p.weight.abs())) * by;
                    (at, w)
                };
                let quotient = Quotient {
                    reach: largest(poles.iter().map(|p| p.at.map(|v| v / p.weight))),
                    least: poles.iter().fold(f64::INFINITY, |m, p| m.min(p.weight)),
                };
                let ((a, wa), (b, wb)) = (most(&once, first), most(&twice, second));
                let speed = quotient.first(a, wa);
                let bend = quotient.second(b, wb, (speed, wa), (speed, wa));
                (each(|i| speed[i] + step[i].abs() / long), bend)
            }
        };
        Piece {
            from,
            to,
            form,
            speed,
            bend,
        }
    }

    /// Its point and first derivative at `t`.
    pub fn at(&self, t: f64) -> ([f64; D], [f64; D]) {
        match &self.form {
            Form::Line { at, rate } => (each(|i| at[i] + rate[i] * t), *rate),
            Form::Round { centre, x, y } => {
                let (s, c) = t.sin_cos();
                (
                    each(|i| centre[i] + x[i] * c + y[i] * s),
                    each(|i| y[i] * c - x[i] * s),
                )
            }
            Form::Hyperbola { centre, x, y } => {
                let (s, c) = (t.sinh(), t.cosh());
                (
                    each(|i| centre[i] + x[i] * c + y[i] * s),
                    each(|i| x[i] * s + y[i] * c),
                )
            }
            Form::Parabola { centre, x, y } => (
                each(|i| centre[i] + (x[i] * t + y[i]) * t),
                each(|i| 2.0 * x[i] * t + y[i]),
            ),
            Form::Bezier { origin, poles } => {
                let long = self.to - self.from;
                let (at, step) = quotient_at(poles, (t - self.from) / long);
                (each(|i| origin[i] + at[i]), step.map(|v| v / long))
            }
        }
    }

    /// All of it from `from` to `to`: a straight step either way from its middle, and how
    /// far off that it may be, with `rounding` for what the numbers lose.
    pub fn fat(&self, from: f64, to: f64, rounding: f64) -> Fat<D> {
        let h = (to - from) / 2.0;
        let (at, d) = self.at((from + to) / 2.0);
        Fat {
            at,
            step: d.map(|v| v * h),
            stray: self.bend.map(|b| b * h * h / 2.0 + rounding),
        }
    }

    /// Cut into halves while a half's own bound is much tighter.
    fn refined(self, depth: usize, out: &mut Vec<Piece<D>>) {
        let Form::Bezier { origin, poles } = &self.form else {
            return out.push(self);
        };
        let size = |v: &[f64; D]| v.iter().map(|v| v * v).sum::<f64>().sqrt();
        let middle = (self.from + self.to) / 2.0;
        let mut row = poles.clone();
        let (mut low, mut high) = (vec![row[0]], vec![row[row.len() - 1]]);
        while row.len() > 1 {
            row = (row.windows(2))
                .map(|w| Pole {
                    at: each(|i| (w[0].at[i] + w[1].at[i]) / 2.0),
                    weight: (w[0].weight + w[1].weight) / 2.0,
                })
                .collect();
            low.push(row[0]);
            high.push(row[row.len() - 1]);
        }
        high.reverse();
        let half = |from, to, poles| {
            Piece::new(
                from,
                to,
                Form::Bezier {
                    origin: *origin,
                    poles,
                },
            )
        };
        let halves = [half(self.from, middle, low), half(middle, self.to, high)];
        let tighter = (halves.iter()).all(|h| size(&h.bend) < 0.6 * size(&self.bend));
        if depth == 0 || !tighter {
            return out.push(self);
        }
        for h in halves {
            h.refined(depth - 1, out);
        }
    }
}

impl<const D: usize> Curve<D> {
    fn one(from: f64, to: f64, form: Form<D>) -> Curve<D> {
        Curve {
            pieces: vec![Piece::new(from, to, form)],
        }
    }

    /// `c` from `from` to `to`, its coordinates times `units`.
    pub fn of(
        c: &CadCurve<D>,
        units: [f64; D],
        from: f64,
        to: f64,
    ) -> Result<Curve<D>, &'static str> {
        let point = |p: [f64; D]| each(|i| p[i] * units[i]);
        let axes = |b: &Basis<D>, rx: f64, ry: f64| {
            let (x, y) = (b.1.f64(), b.2.f64());
            let dot = |a: &[f64; D], b: &[f64; D]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
            let square = [dot(&x, &x) - 1.0, dot(&y, &y) - 1.0, dot(&x, &y)];
            if square.iter().any(|v| v.abs() > 1e-11) {
                return Err("the axes are not square and of unit length");
            }
            if !(rx > 0.0 && ry > 0.0) {
                return Err("a radius must be above zero");
            }
            Ok((
                point(b.0.f64()),
                point(x.map(|v| v * rx)),
                point(y.map(|v| v * ry)),
            ))
        };
        Ok(match c {
            CadCurve::Line { origin, direction } => {
                let rate = point(direction.f64());
                if rate == [0.0; D] {
                    return Err("the direction has no length");
                }
                let at = point(origin.f64());
                Curve::one(from, to, Form::Line { at, rate })
            }
            CadCurve::Circle { basis, radius } => {
                let r = radius.f64();
                let (centre, x, y) = axes(basis, r, r)?;
                Curve::one(from, to, Form::Round { centre, x, y })
            }
            CadCurve::Ellipse {
                basis,
                major,
                minor,
            } => {
                let (centre, x, y) = axes(basis, major.f64(), minor.f64())?;
                Curve::one(from, to, Form::Round { centre, x, y })
            }
            CadCurve::Hyperbola {
                basis,
                major,
                minor,
            } => {
                let (centre, x, y) = axes(basis, major.f64(), minor.f64())?;
                Curve::one(from, to, Form::Hyperbola { centre, x, y })
            }
            CadCurve::Parabola { basis, focal } => {
                let (centre, x, y) = axes(basis, 1.0 / (4.0 * focal.f64()), 1.0)?;
                Curve::one(from, to, Form::Parabola { centre, x, y })
            }
            CadCurve::Spline(s) => Curve::spline(s, units, from, to)?,
        })
    }

    fn spline(
        s: &Spline<D>,
        units: [f64; D],
        from: f64,
        to: f64,
    ) -> Result<Curve<D>, &'static str> {
        let axis = Axis::new(s.degree, s.periodic, &s.knots, s.poles.len())?;
        let poles: Vec<([f64; D], f64)> = (s.poles.iter())
            .map(|(p, w)| (each(|i| p.0[i].f64() * units[i]), w.f64()))
            .collect();
        if poles.iter().any(|(_, w)| *w <= 0.0) {
            return Err("a weight must be above zero");
        }
        let breaks = &axis.breaks;
        let (first, last) = (breaks[0], breaks[breaks.len() - 1]);
        let hair = 1e-9 * (last - first);
        let mut pieces = Vec::new();
        let turns = match axis.period() {
            Some(p) => (
                ((from - first) / p).floor() as i64,
                ((to - first) / p).ceil() as i64,
            ),
            None if from < first - hair || to > last + hair => {
                return Err("the interval leaves the spline's domain");
            }
            None => (0, 1),
        };
        if turns.1 - turns.0 > 64 {
            return Err("the interval goes round a periodic spline too often");
        }
        for turn in turns.0..turns.1 {
            let by = turn as f64 * axis.period().unwrap_or(0.0);
            for i in 0..breaks.len() - 1 {
                let (a, b) = (breaks[i] + by, breaks[i + 1] + by);
                if b <= from + hair || a >= to - hair {
                    continue;
                }
                let origin = poles[i % poles.len()].0;
                let piece = axis.piece(i, |k| {
                    let (p, weight) = poles[k];
                    Pole {
                        at: each(|i| (p[i] - origin[i]) * weight),
                        weight,
                    }
                });
                let form = Form::Bezier {
                    origin,
                    poles: piece,
                };
                Piece::new(a, b, form).refined(3, &mut pieces);
            }
        }
        // A piece keeps its own ends, so the interval may start inside the first.
        pieces.retain(|p| p.to > from + hair && p.from < to - hair);
        if pieces.is_empty() {
            return Err("the interval is empty");
        }
        Ok(Curve { pieces })
    }

    /// It with each coordinate times `by`.
    pub fn scaled(&self, by: [f64; D]) -> Curve<D> {
        let to = |p: &[f64; D]| each(|i| p[i] * by[i]);
        let pieces = (self.pieces.iter())
            .map(|p| {
                let form = match &p.form {
                    Form::Line { at, rate } => Form::Line {
                        at: to(at),
                        rate: to(rate),
                    },
                    Form::Round { centre, x, y } => Form::Round {
                        centre: to(centre),
                        x: to(x),
                        y: to(y),
                    },
                    Form::Hyperbola { centre, x, y } => Form::Hyperbola {
                        centre: to(centre),
                        x: to(x),
                        y: to(y),
                    },
                    Form::Parabola { centre, x, y } => Form::Parabola {
                        centre: to(centre),
                        x: to(x),
                        y: to(y),
                    },
                    Form::Bezier { origin, poles } => Form::Bezier {
                        origin: to(origin),
                        poles: (poles.iter())
                            .map(|q| Pole {
                                at: to(&q.at),
                                weight: q.weight,
                            })
                            .collect(),
                    },
                };
                Piece {
                    from: p.from,
                    to: p.to,
                    form,
                    speed: each(|i| p.speed[i] * by[i].abs()),
                    bend: each(|i| p.bend[i] * by[i].abs()),
                }
            })
            .collect();
        Curve { pieces }
    }

    /// A box around it from `from` to `to`.
    pub fn boxed(&self, from: f64, to: f64) -> [[f64; D]; 2] {
        let [mut least, mut most] = [[f64::INFINITY; D], [f64::NEG_INFINITY; D]];
        for (piece, low, high) in self.within(from, to) {
            let fat = piece.fat(low, high, 0.0);
            let half: [f64; D] = std::array::from_fn(|i| fat.step[i].abs() + fat.stray[i]);
            least = std::array::from_fn(|i| least[i].min(fat.at[i] - half[i]));
            most = std::array::from_fn(|i| most[i].max(fat.at[i] + half[i]));
        }
        [least, most]
    }

    /// One direction of its first derivative over `from` to `to`, and how far each
    /// component strays from it.
    pub fn slope(&self, from: f64, to: f64) -> ([f64; D], [f64; D]) {
        let parts: Vec<([f64; D], [f64; D])> = (self.within(from, to))
            .map(|(piece, low, high)| {
                let h = (high - low) / 2.0;
                (piece.at((low + high) / 2.0).1, piece.bend.map(|b| b * h))
            })
            .collect();
        let count = parts.len().max(1) as f64;
        let mean = each(|i| parts.iter().map(|p| p.0[i]).sum::<f64>() / count);
        let off =
            each(|i| (parts.iter()).fold(0.0f64, |m, (d, e)| m.max((d[i] - mean[i]).abs() + e[i])));
        (mean, off)
    }

    /// The piece at `t`, or the nearest one.
    pub fn piece(&self, t: f64) -> &Piece<D> {
        let i = self.pieces.partition_point(|p| p.to < t);
        &self.pieces[i.min(self.pieces.len() - 1)]
    }

    pub fn at(&self, t: f64) -> ([f64; D], [f64; D]) {
        self.piece(t).at(t)
    }

    pub fn point(&self, t: f64) -> [f64; D] {
        self.at(t).0
    }

    /// Its smooth pieces between `from` and `to`, each with its part of that.
    pub fn within(&self, from: f64, to: f64) -> impl Iterator<Item = (&Piece<D>, f64, f64)> {
        let last = self.pieces.len() - 1;
        (self.pieces.iter().enumerate()).filter_map(move |(i, p)| {
            // The first and the last piece go on past their ends by rounding only.
            let low = if i == 0 { from } else { from.max(p.from) };
            let high = if i == last { to } else { to.min(p.to) };
            (low < high).then_some((p, low, high))
        })
    }

    /// Whether it is one straight line.
    pub fn is_straight(&self) -> bool {
        matches!(
            &self.pieces[..],
            [Piece {
                form: Form::Line { .. },
                ..
            }]
        )
    }

    /// How finely to step along it so that nothing turns far in one step.
    pub fn stops(&self, from: f64, to: f64) -> Vec<f64> {
        let mut out = vec![from];
        for (piece, low, high) in self.within(from, to) {
            let count = match &piece.form {
                Form::Line { .. } => 1,
                Form::Round { .. } => ((high - low) / (TAU / 16.0)).ceil().max(1.0) as usize,
                _ => 4,
            };
            let step = (high - low) / count as f64;
            out.extend((1..=count).map(|i| low + step * i as f64));
        }
        out
    }
}
