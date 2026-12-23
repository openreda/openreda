//! Solving a dimension: the width, gap or side gap at which a structure reaches a target
//! impedance.
//!
//! It is a bracketing root find on the forward solve. Impedance falls as the width grows
//! and rises as a gap grows, and is close to straight against the dimension's logarithm,
//! so the search runs on ln(dimension) by Anderson–Björck's false position: each step
//! keeps a sign change inside the bracket, and the end that stays put has its residual
//! scaled down so the bracket closes from both sides. The two ends of the dimension's
//! range are solved first; a target outside the impedances they give cannot be reached,
//! and that is known after those two solves.

use crate::solve::{Solution, solve};
use crate::structure::{Invalid, Structure, Tracks};

/// How close to the target a solved dimension's impedance is, Ω.
pub const STOP: f64 = 0.005;

/// The most forward solves one search may take after the range's two ends. False
/// position on a smooth, monotonic impedance stops in well under this; the cap only ends
/// a search the mesh's small steps keep from settling.
const MAX_STEPS: usize = 60;

/// The narrowest width, gap or side gap a search tries, and the narrow face an etched
/// Track keeps at least, mm: 25 µm, an HDI fab's finest line.
pub const FINEST: f64 = 0.025;

/// The widest Track a search tries, mm.
pub const WIDEST_TRACK: f64 = 10.0;

/// The widest gap or side gap a search tries, mm.
pub const WIDEST_GAP: f64 = 5.0;

/// A search also stops at this many heights to the nearer Reference Layer. A Track that
/// wide is below 10 Ω, and a pair or side copper that far away no longer couples, so a
/// wider range only costs unknowns.
pub const HEIGHTS: f64 = 20.0;

/// Which dimension of a [`Structure`] is solved; the others are held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dimension {
    /// The Track width, W1, of a single Track or of each Track of a pair.
    Width,
    /// A pair's edge-to-edge gap.
    Gap,
    /// The gap from each outer Track edge to coplanar copper.
    SideGap,
}

impl Dimension {
    /// The range a search covers for `st`, mm: from [`FINEST`] to [`HEIGHTS`] heights to
    /// the nearer Reference Layer (the whole stack's height with none), at most
    /// [`WIDEST_TRACK`] or [`WIDEST_GAP`], and at least four times the start. An etched
    /// Track starts wide enough to keep a narrow face of [`FINEST`].
    pub fn range(self, st: &Structure) -> (f64, f64) {
        let referenced = [&st.below, &st.above]
            .into_iter()
            .filter(|side| side.reference)
            .map(|side| side.height())
            .fold(f64::INFINITY, f64::min);
        let height = if referenced.is_finite() {
            referenced
        } else {
            st.below.height() + st.above.height()
        };
        let (min, widest) = match self {
            Self::Width => (FINEST + 2.0 * st.run(), WIDEST_TRACK),
            Self::Gap | Self::SideGap => (FINEST, WIDEST_GAP),
        };
        let max = (HEIGHTS * height).min(widest).max(4.0 * min);
        (min, max)
    }

    /// `st` with this dimension set to `value`, or `None` when `st` has no such
    /// dimension: a gap needs a pair, a side gap coplanar copper.
    pub fn set(self, st: &Structure, value: f64) -> Option<Structure> {
        let mut st = st.clone();
        match (self, &mut st.tracks) {
            (Self::Width, Tracks::Single { width } | Tracks::Pair { width, .. }) => {
                *width = value;
            }
            (Self::Gap, Tracks::Pair { gap, .. }) => *gap = value,
            (Self::SideGap, _) if st.coplanar.is_some() => st.coplanar = Some(value),
            _ => return None,
        }
        Some(st)
    }
}

/// What solving a dimension found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Solved {
    /// `value`, mm, gives the target within [`STOP`]; `solution` is the forward solve
    /// there.
    Reached {
        value: f64,
        solution: Solution,
        solves: usize,
    },
    /// No value in the dimension's range reaches the target. The range gives impedances
    /// from `lowest` to `highest`, Ω.
    OutOfReach {
        lowest: f64,
        highest: f64,
        solves: usize,
    },
}

impl Solved {
    /// How many forward solves the search took.
    pub fn solves(&self) -> usize {
        match *self {
            Self::Reached { solves, .. } | Self::OutOfReach { solves, .. } => solves,
        }
    }
}

/// Finds the value of `dimension` at which `st` reaches `target`, Ω, holding every other
/// dimension, over the dimension's whole [range](Dimension::range).
pub fn solve_dimension(
    st: &Structure,
    dimension: Dimension,
    target: f64,
) -> Result<Solved, Invalid> {
    solve_dimension_within(st, dimension, target, dimension.range(st))
}

/// As [`solve_dimension`], over `(min, max)`, mm.
pub fn solve_dimension_within(
    st: &Structure,
    dimension: Dimension,
    target: f64,
    (min, max): (f64, f64),
) -> Result<Solved, Invalid> {
    let valid = |x: f64| x.is_finite() && x > 0.0;
    if !(valid(min) && valid(max) && min < max && target.is_finite() && target > 0.0) {
        return Err(Invalid::Dimension);
    }
    let mut solves = 0;
    let mut at = |x: f64| -> Result<(f64, Solution), Invalid> {
        let st = dimension.set(st, x).ok_or(Invalid::NoDimension)?;
        solves += 1;
        let solution = solve(&st)?;
        Ok((solution.impedance - target, solution))
    };

    // The ends are solved at exactly `min` and `max`; the steps between on their logarithm.
    let (mut fa, low) = at(min)?;
    let (mut fb, high) = at(max)?;
    let (mut a, mut b) = (min.ln(), max.ln());
    let mut best = if fa.abs() <= fb.abs() {
        (min, fa, low)
    } else {
        (max, fb, high)
    };
    if best.1.abs() > STOP && fa.signum() == fb.signum() {
        let (lowest, highest) = if low.impedance <= high.impedance {
            (low.impedance, high.impedance)
        } else {
            (high.impedance, low.impedance)
        };
        return Ok(Solved::OutOfReach {
            lowest,
            highest,
            solves: 2,
        });
    }
    for _ in 0..MAX_STEPS {
        if best.1.abs() <= STOP {
            break;
        }
        let c = (a * fb - b * fa) / (fb - fa);
        // A residual that does not change sign, or a step that lands on an end, leaves
        // nothing to gain from false position: halve the bracket instead.
        let c = if c.is_finite() && c > a.min(b) && c < a.max(b) {
            c
        } else {
            0.5 * (a + b)
        };
        let x = c.exp();
        let (fc, solution) = at(x)?;
        if fc.abs() < best.1.abs() {
            best = (x, fc, solution);
        }
        if fc.signum() != fb.signum() {
            (a, fa) = (b, fb);
        } else {
            let m = 1.0 - fc / fb;
            fa *= if m > 0.0 { m } else { 0.5 };
        }
        (b, fb) = (c, fc);
        if (b - a).abs() <= 1e-12 {
            break;
        }
    }
    Ok(Solved::Reached {
        value: best.0,
        solution: best.2,
        solves,
    })
}
