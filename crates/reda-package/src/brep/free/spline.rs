//! Splines cut into Bézier pieces: each span of the knots becomes one polynomial (or a
//! quotient of two) with control points of its own, whose hull bounds its derivatives
//! over the whole span.

use crate::real::Real;

/// The highest degree the format allows.
pub(in crate::brep) const DEGREE: usize = 25;

/// A weighted control point: the coordinates times the weight, and the weight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::brep) struct Pole<const D: usize> {
    pub at: [f64; D],
    pub weight: f64,
}

impl<const D: usize> Pole<D> {
    fn plus(&self, o: &Pole<D>, share: f64) -> Pole<D> {
        Pole {
            at: std::array::from_fn(|i| self.at[i] + o.at[i] * share),
            weight: self.weight + o.weight * share,
        }
    }

    fn mix(&self, o: &Pole<D>, share: f64) -> Pole<D> {
        Pole {
            at: std::array::from_fn(|i| self.at[i] + (o.at[i] - self.at[i]) * share),
            weight: self.weight + (o.weight - self.weight) * share,
        }
    }
}

/// One direction of a spline: its spans, and which poles each is made from.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::brep) struct Axis {
    pub degree: usize,
    /// Every knot as often as it counts, with those a period adds at both ends.
    flat: Vec<f64>,
    /// How many poles come before the first one written, for a periodic axis.
    shift: usize,
    poles: usize,
    periodic: bool,
    /// The ends of the spans, rising.
    pub knots: Vec<f64>,
    /// The ends of the pieces the spans are cut into.
    pub breaks: Vec<f64>,
}

impl Axis {
    /// `Err` says why the knots and `poles` make no spline.
    pub fn new(
        degree: u32,
        periodic: bool,
        knots: &[(Real, u32)],
        poles: usize,
    ) -> Result<Axis, &'static str> {
        let degree = degree as usize;
        if !(1..=DEGREE).contains(&degree) {
            return Err("a spline's degree is from 1 to 25");
        }
        let knots: Vec<(f64, usize)> = knots.iter().map(|k| (k.0.f64(), k.1 as usize)).collect();
        if knots.len() < 2 || knots.windows(2).any(|w| w[0].0 >= w[1].0) {
            return Err("a spline's knots must rise");
        }
        let total: usize = knots.iter().map(|k| k.1).sum();
        let inner = knots[1..knots.len() - 1].iter().map(|k| k.1).max();
        if inner.is_some_and(|m| m > degree) {
            return Err("a spline is torn where a knot counts more than its degree");
        }
        let breaks: Vec<f64> = knots.iter().map(|k| k.0).collect();
        let expand = |list: &[(f64, usize)]| -> Vec<f64> {
            (list.iter())
                .flat_map(|(at, count)| std::iter::repeat_n(*at, *count))
                .collect()
        };
        if !periodic {
            if total != poles + degree + 1 {
                return Err(
                    "a spline's knots, with their multiplicities, must number its poles plus \
                     its degree plus one",
                );
            }
            let flat = expand(&knots);
            let ends = [flat[degree], flat[poles]];
            let breaks: Vec<f64> = (breaks.into_iter())
                .filter(|b| (ends[0]..=ends[1]).contains(b))
                .collect();
            if breaks.len() < 2 {
                return Err("a spline's domain is empty");
            }
            return Ok(Axis {
                degree,
                flat,
                shift: 0,
                poles,
                periodic,
                knots: breaks.clone(),
                breaks,
            });
        }
        let ends = (knots[0].1, knots[knots.len() - 1].1);
        if ends.0 != ends.1 || ends.0 > degree {
            return Err("a periodic spline's end knots need one multiplicity, up to its degree");
        }
        if total - ends.1 != poles {
            return Err("a periodic spline needs as many poles as knots before its last");
        }
        // The knots of one period, repeated far enough both ways for every span.
        let one = expand(&knots[..knots.len() - 1]);
        let period = knots[knots.len() - 1].0 - knots[0].0;
        let turns = degree.div_ceil(one.len()) + 1;
        let flat: Vec<f64> = (0..2 * turns + 1)
            .flat_map(|k| {
                let by = (k as f64 - turns as f64) * period;
                one.iter().map(move |t| t + by)
            })
            .collect();
        // The first pole written belongs to the basis function that starts `degree` knots
        // before the last of the first knot's own.
        let first = turns * one.len() + ends.0 - 1;
        Ok(Axis {
            degree,
            flat,
            shift: first - degree,
            poles,
            periodic,
            knots: breaks.clone(),
            breaks,
        })
    }

    /// It with every span cut in two. A piece is worked out from the knots whichever part
    /// of a span it covers, so nothing of the spline changes.
    pub fn halved(&self) -> Axis {
        let mut breaks: Vec<f64> = (self.breaks.windows(2))
            .flat_map(|w| [w[0], (w[0] + w[1]) / 2.0])
            .collect();
        breaks.extend(self.breaks.last());
        Axis {
            breaks,
            ..self.clone()
        }
    }

    pub fn period(&self) -> Option<f64> {
        self.periodic
            .then(|| self.breaks[self.breaks.len() - 1] - self.breaks[0])
    }

    /// Which pole basis function `i` of `flat` takes.
    fn pole(&self, i: usize) -> usize {
        match self.periodic {
            true => (i as i64 - self.shift as i64).rem_euclid(self.poles as i64) as usize,
            false => i,
        }
    }

    /// The spline's polynomial on the span that holds `middle`, as the one function that is
    /// linear in each of `degree` arguments and gives it where they are all the same.
    fn blossom<const D: usize>(
        &self,
        middle: f64,
        args: &[f64],
        pole: &impl Fn(usize) -> Pole<D>,
    ) -> Pole<D> {
        let p = self.degree;
        let k = self.flat.partition_point(|t| *t <= middle) - 1;
        let mut d: Vec<Pole<D>> = (0..=p).map(|j| pole(self.pole(k - p + j))).collect();
        for (r, x) in args.iter().enumerate() {
            let r = r + 1;
            for j in (r..=p).rev() {
                let (low, high) = (self.flat[k + j - p], self.flat[k + 1 + j - r]);
                d[j] = d[j - 1].mix(&d[j], (x - low) / (high - low));
            }
        }
        d[p]
    }

    /// The control points of the Bézier piece on piece `s`, from the poles `pole` gives.
    /// Each is the blossom at so many of the piece's start and so many of its end.
    pub fn piece<const D: usize>(&self, s: usize, pole: impl Fn(usize) -> Pole<D>) -> Vec<Pole<D>> {
        let p = self.degree;
        let (a, b) = (self.breaks[s], self.breaks[s + 1]);
        (0..=p)
            .map(|ends| {
                let mut args = vec![a; p];
                args[p - ends..].fill(b);
                self.blossom((a + b) / 2.0, &args, &pole)
            })
            .collect()
    }

    /// Knots and poles of the same spline from `from` to `to` alone, starting and ending on
    /// its first and last pole, with no period.
    pub fn opened<const D: usize>(
        &self,
        from: f64,
        to: f64,
        pole: impl Fn(usize) -> Pole<D>,
    ) -> (Vec<(f64, u32)>, Vec<Pole<D>>) {
        let p = self.degree;
        let hair = 1e-9 * (self.knots[self.knots.len() - 1] - self.knots[0]);
        // Whole turns that bring the start into the first period.
        let turn = self.period().map_or(0.0, |period| {
            ((from + hair - self.knots[0]) / period).floor() * period
        });
        let (a, b) = (from - turn, to - turn);
        let mut knots = vec![(a, p as u32 + 1)];
        for t in (self.flat.iter()).filter(|t| **t > a + hair && **t < b - hair) {
            match knots.last_mut() {
                Some((last, count)) if *last == *t => *count += 1,
                _ => knots.push((*t, 1)),
            }
        }
        knots.push((b, p as u32 + 1));
        let flat: Vec<f64> = (knots.iter())
            .flat_map(|(t, count)| std::iter::repeat_n(*t, *count as usize))
            .collect();
        let poles = (0..flat.len() - p - 1)
            .map(|i| {
                // Any span the pole acts on will do; the middle one loses the least.
                let spans: Vec<usize> = (i..=i + p).filter(|j| flat[*j] < flat[j + 1]).collect();
                let j = spans[spans.len() / 2];
                self.blossom((flat[j] + flat[j + 1]) / 2.0, &flat[i + 1..=i + p], &pole)
            })
            .collect();
        (knots, poles)
    }
}

/// The same polynomial with one control point more.
fn elevated<const D: usize>(list: &[Pole<D>]) -> Vec<Pole<D>> {
    let n = list.len();
    (0..=n)
        .map(|j| {
            let share = j as f64 / n as f64;
            match j {
                0 => list[0],
                _ if j == n => list[n - 1],
                _ => list[j].mix(&list[j - 1], share),
            }
        })
        .collect()
}

/// The polynomial times its parameter, which runs from 0 to 1.
fn times_share<const D: usize>(list: &[Pole<D>]) -> Vec<Pole<D>> {
    let n = list.len();
    let none = Pole {
        at: [0.0; D],
        weight: 0.0,
    };
    (0..=n)
        .map(|j| match j {
            0 => none,
            _ => none.plus(&list[j - 1], j as f64 / n as f64),
        })
        .collect()
}

/// A quotient of two polynomials less a linear function, over the same weights: `list`
/// less `at + step·s`. What is left bends as the whole does, and is small, so that its
/// parts say much more of how far it bends.
pub(super) fn less_line<const D: usize>(
    list: &[Pole<D>],
    at: [f64; D],
    step: [f64; D],
) -> Vec<Pole<D>> {
    let weights = |list: Vec<Pole<D>>| list.into_iter().map(|p| p.weight);
    let rising = weights(times_share(list));
    (elevated(list).into_iter().zip(rising))
        .map(|(p, r)| Pole {
            at: std::array::from_fn(|i| p.at[i] - at[i] * p.weight - step[i] * r),
            weight: p.weight,
        })
        .collect()
}

/// [`less_line`] for a patch whose rows of `columns` run along the second parameter, and
/// a step along each.
pub(super) fn less_plane<const D: usize>(
    list: &[Pole<D>],
    columns: usize,
    at: [f64; D],
    steps: [[f64; D]; 2],
) -> Vec<Pole<D>> {
    let transposed = |list: &[Pole<D>], columns: usize| -> Vec<Pole<D>> {
        (0..columns)
            .flat_map(|c| list.iter().skip(c).step_by(columns).copied())
            .collect()
    };
    let rows = list.len() / columns;
    let along = |list: &[Pole<D>], columns: usize, f: fn(&[Pole<D>]) -> Vec<Pole<D>>| {
        list.chunks(columns).flat_map(f).collect::<Vec<_>>()
    };
    let flipped = transposed(list, columns);
    // Elevated along the first, and there times it.
    let [first, risen] = [elevated, times_share].map(|f| {
        let done = along(&flipped, rows, f);
        transposed(&done, rows + 1)
    });
    let whole = along(&first, columns, elevated);
    let by_u = along(&risen, columns, elevated);
    let by_v = along(&first, columns, times_share);
    (whole.iter().zip(by_u.iter().zip(&by_v)))
        .map(|(p, (u, v))| Pole {
            at: std::array::from_fn(|i| {
                p.at[i] - at[i] * p.weight - steps[0][i] * u.weight - steps[1][i] * v.weight
            }),
            weight: p.weight,
        })
        .collect()
}

/// The values of the Bernstein polynomials of `degree` at `s`, and their derivatives.
pub(in crate::brep) fn bernstein(degree: usize, s: f64) -> ([f64; DEGREE + 1], [f64; DEGREE + 1]) {
    let mut b = [0.0; DEGREE + 1];
    let mut d = [0.0; DEGREE + 1];
    b[0] = 1.0;
    for n in 1..=degree {
        if n == degree {
            for i in 0..=degree {
                let left = if i > 0 { b[i - 1] } else { 0.0 };
                let right = if i < degree { b[i] } else { 0.0 };
                d[i] = degree as f64 * (left - right);
            }
        }
        for i in (0..=n).rev() {
            let left = if i > 0 { b[i - 1] } else { 0.0 };
            let right = if i < n { b[i] } else { 0.0 };
            b[i] = left * s + right * (1.0 - s);
        }
    }
    (b, d)
}

/// No less than each component of a quotient's derivatives gets, from bounds on the
/// numerator's, on the weight's, on how far the points are from the origin the numerator
/// is measured from, and on the least weight.
pub(super) struct Quotient<const D: usize> {
    pub reach: [f64; D],
    pub least: f64,
}

impl<const D: usize> Quotient<D> {
    pub fn first(&self, top: [f64; D], weight: f64) -> [f64; D] {
        std::array::from_fn(|i| (top[i] + self.reach[i] * weight) / self.least)
    }

    /// The second derivative along one parameter, or along both: `a` and `b` are the first
    /// derivatives along each, and `wa` and `wb` the weight's.
    pub fn second(
        &self,
        top: [f64; D],
        weight: f64,
        (a, wa): ([f64; D], f64),
        (b, wb): ([f64; D], f64),
    ) -> [f64; D] {
        std::array::from_fn(|i| {
            (top[i] + a[i] * wb + b[i] * wa + self.reach[i] * weight) / self.least
        })
    }
}
