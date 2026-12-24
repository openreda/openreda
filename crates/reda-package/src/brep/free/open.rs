//! Splines as other formats want them: over one interval, from pole to pole, with no
//! period. The knots inside stay, so it is the same curve or surface, to the last few
//! bits of a binary64.

use super::spline::{Axis, Pole};
use crate::geometry::Point;
use crate::geometry::{Spline, SplineAxis};
use crate::real::Real;

/// A spline curve over its whole domain. Each pole has its weight.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenCurve {
    pub degree: usize,
    pub knots: Vec<(f64, u32)>,
    pub poles: Vec<([f64; 3], f64)>,
}

/// A spline surface over its whole domain, with a row of poles for each step of U.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenSurface {
    pub degrees: [usize; 2],
    pub knots: [Vec<(f64, u32)>; 2],
    pub poles: Vec<Vec<([f64; 3], f64)>>,
}

fn weighted((p, w): &(Point<3>, Real)) -> Pole<3> {
    let w = w.f64();
    Pole {
        at: p.f64().map(|v| v * w),
        weight: w,
    }
}

fn plain(p: &Pole<3>) -> ([f64; 3], f64) {
    (p.at.map(|v| v / p.weight), p.weight)
}

fn as_written(knots: &[(Real, u32)]) -> Vec<(f64, u32)> {
    knots.iter().map(|(t, count)| (t.f64(), *count)).collect()
}

/// Whether the knots run from pole to pole already, just over `ends`.
fn is_open(degree: u32, periodic: bool, knots: &[(Real, u32)], ends: Option<[f64; 2]>) -> bool {
    let (Some(first), Some(last)) = (knots.first(), knots.last()) else {
        return false;
    };
    !periodic
        && [first, last].iter().all(|k| k.1 == degree + 1)
        && ends.is_none_or(|e| e == [first.0.f64(), last.0.f64()])
}

impl OpenCurve {
    /// `s` from `ends[0]` to `ends[1]`, or all of it.
    pub fn of(s: &Spline<3>, ends: Option<[f64; 2]>) -> Option<OpenCurve> {
        let axis = Axis::new(s.degree, s.periodic, &s.knots, s.poles.len()).ok()?;
        let degree = axis.degree;
        if is_open(s.degree, s.periodic, &s.knots, ends) {
            return Some(OpenCurve {
                degree,
                knots: as_written(&s.knots),
                poles: s.poles.iter().map(|(p, w)| (p.f64(), w.f64())).collect(),
            });
        }
        let [from, to] = ends.unwrap_or([axis.knots[0], axis.knots[axis.knots.len() - 1]]);
        let (knots, poles) = axis.opened(from, to, |i| weighted(&s.poles[i]));
        Some(OpenCurve {
            degree,
            knots,
            poles: poles.iter().map(plain).collect(),
        })
    }
}

impl OpenSurface {
    pub fn of(
        u: &SplineAxis,
        v: &SplineAxis,
        poles: &[Vec<(Point<3>, Real)>],
    ) -> Option<OpenSurface> {
        let columns = poles.first()?.len();
        let own = [
            Axis::new(u.degree, u.periodic, &u.knots, poles.len()).ok()?,
            Axis::new(v.degree, v.periodic, &v.knots, columns).ok()?,
        ];
        let whole = |a: &Axis| [a.knots[0], a.knots[a.knots.len() - 1]];
        let mut rows: Vec<Vec<Pole<3>>> = (poles.iter())
            .map(|row| row.iter().map(weighted).collect())
            .collect();
        let mut knots = [as_written(&u.knots), as_written(&v.knots)];
        if is_open(u.degree, u.periodic, &u.knots, None)
            && is_open(v.degree, v.periodic, &v.knots, None)
        {
            return Some(OpenSurface {
                degrees: [own[0].degree, own[1].degree],
                knots,
                poles: (poles.iter())
                    .map(|row| row.iter().map(|(p, w)| (p.f64(), w.f64())).collect())
                    .collect(),
            });
        }
        if !is_open(u.degree, u.periodic, &u.knots, None) {
            let [from, to] = whole(&own[0]);
            let across: Vec<_> = (0..columns)
                .map(|c| own[0].opened(from, to, |r| rows[r][c]))
                .collect();
            knots[0] = across[0].0.clone();
            rows = (0..across[0].1.len())
                .map(|r| across.iter().map(|(_, poles)| poles[r]).collect())
                .collect();
        }
        if !is_open(v.degree, v.periodic, &v.knots, None) {
            let [from, to] = whole(&own[1]);
            let along: Vec<_> = (rows.iter())
                .map(|row| own[1].opened(from, to, |c| row[c]))
                .collect();
            knots[1] = along[0].0.clone();
            rows = along.into_iter().map(|(_, poles)| poles).collect();
        }
        Some(OpenSurface {
            degrees: [own[0].degree, own[1].degree],
            knots,
            poles: rows
                .iter()
                .map(|row| row.iter().map(plain).collect())
                .collect(),
        })
    }
}
