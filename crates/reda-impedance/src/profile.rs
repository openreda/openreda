//! Solving an Impedance Profile's rows: one
//! dimension is solved and the others are held, a typed value of the solved dimension
//! holds the whole row, and each row reports its figures and the widths at the
//! tolerance's ends.

use reda_model::geom::Nm;
use reda_model::{
    ImpedanceProfile, NoSolution, PcbDocument, ProfileRow, ProfileSolve, Reachable, RowFigures,
    RowSolved, StackupInfo, Uuid,
};

use crate::cache::{solve_cached, solve_dimension_cached};
use crate::solve::Solution;
use crate::stackup::{Row, section};
use crate::structure::{Invalid, Structure, Tracks, mm};
use crate::target::{Dimension, Solved};

/// The values a row takes, in mm, for a dimension that is neither typed nor solved. The
/// board's rules give them: the width from the board-wide `diff_pair` or `track_width`
/// preferred value, the gap from the board-wide `diff_pair` `gap.preferred` or else the
/// clearance, the side gap from the clearance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Held {
    pub width: f64,
    pub gap: f64,
    pub side_gap: f64,
}

/// What solving one row found.
#[derive(Clone, Debug, PartialEq)]
pub enum RowResult {
    /// The row is not included, so nothing is solved.
    Excluded,
    /// The row's figures.
    Figures(Figures),
    /// No value of the solved dimension reaches the target: `reachable` is the impedance
    /// range, Ω, that the dimension's range gives. With `reason`, the row's cross-section
    /// cannot be solved at all.
    NoSolution {
        reachable: Option<(f64, f64)>,
        reason: Option<Invalid>,
    },
}

/// A row's figures, live.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Figures {
    /// The dimension the search found, or `None` for a row held by a typed value.
    pub solved: Option<ProfileSolve>,
    /// mm, as solved or held.
    pub width: f64,
    /// mm; the differential kinds only.
    pub gap: Option<f64>,
    /// mm; the coplanar kinds only.
    pub side_gap: Option<f64>,
    /// The forward solve at these dimensions.
    pub solution: Solution,
    /// mm: the widths at `target` plus and minus `tolerance`, the other dimensions held.
    pub width_min: f64,
    pub width_max: f64,
}

impl RowResult {
    /// Whether the profile covers the row's Layer: included and solved.
    pub fn covers(&self) -> bool {
        matches!(self, Self::Figures(_))
    }

    /// The record written beside the row: lengths to the nanometre, impedance in mΩ and
    /// delay in fs per mm. `None` for a row not included.
    pub fn record(&self) -> Option<RowSolved> {
        match self {
            Self::Excluded => None,
            Self::Figures(f) => Some(RowSolved::Figures(RowFigures {
                width: Some(nm(f.width)),
                gap: f.gap.map(nm),
                side_gap: f.side_gap.map(nm),
                impedance: milliohms(f.solution.impedance),
                common_mode: f.solution.common_mode.map(milliohms),
                delay: femtoseconds(f.solution.delay),
                width_min: nm(f.width_min),
                width_max: nm(f.width_max),
            })),
            Self::NoSolution { reachable, reason } => Some(RowSolved::NoSolution(NoSolution {
                no_solution: true,
                reachable: reachable.map(|(min, max)| Reachable {
                    min: milliohms(min),
                    max: milliohms(max),
                }),
                reason: reason.map(|r| r.to_string()),
            })),
        }
    }
}

/// mm to the nearest nanometre.
pub fn nm(mm: f64) -> Nm {
    Nm((mm * 1e6).round() as i64)
}

/// Ω to the nearest mΩ.
pub fn milliohms(ohms: f64) -> u64 {
    (ohms * 1e3).round().max(0.0) as u64
}

/// ps to the nearest fs.
pub fn femtoseconds(ps: f64) -> u64 {
    (ps * 1e3).round().max(0.0) as u64
}

fn dimension(solve: ProfileSolve) -> Dimension {
    match solve {
        ProfileSolve::Width => Dimension::Width,
        ProfileSolve::Gap => Dimension::Gap,
        ProfileSolve::SideGap => Dimension::SideGap,
    }
}

/// Solves `row` of `profile`. `held` gives the values of the dimensions that are neither
/// typed nor solved on this row's Layer.
pub fn solve_row(
    pcb: &PcbDocument,
    info: &StackupInfo,
    profile: &ImpedanceProfile,
    row: &ProfileRow,
    held: Held,
) -> RowResult {
    if !row.included {
        return RowResult::Excluded;
    }
    let kind = profile.kind;
    let typed = |value: Option<Nm>, otherwise: f64| value.map(mm).unwrap_or(otherwise);
    let width = typed(row.width, held.width);
    let gap = kind.is_pair().then(|| typed(row.gap, held.gap));
    let side_gap = kind
        .is_coplanar()
        .then(|| typed(row.side_gap, held.side_gap));
    let tracks = match gap {
        Some(gap) => Tracks::Pair { width, gap },
        None => Tracks::Single { width },
    };
    let setup = Row {
        top_reference: row.top_reference,
        bottom_reference: row.bottom_reference,
        mask: row.mask,
        finish: row.finish,
        frequency: profile.frequency as f64,
    };
    let Some(section) = section(pcb, info, row.layer, &setup, tracks) else {
        return RowResult::NoSolution {
            reachable: None,
            reason: Some(Invalid::NoReference),
        };
    };
    let mut st = section.structure;
    if let Some(side_gap) = side_gap {
        st = st.with_coplanar(side_gap);
    }
    let target = profile.target as f64 / 1e3;
    let solved = profile.solves(row);
    let (st, solution) = match solved {
        None => match solve_cached(&st) {
            Ok(solution) => (st, solution),
            Err(reason) => return unsolvable(reason),
        },
        Some(solve) => {
            let dimension = dimension(solve);
            match solve_dimension_cached(&st, dimension, target, dimension.range(&st)) {
                Ok(Solved::Reached {
                    value, solution, ..
                }) => (
                    dimension
                        .set(&st, value)
                        .expect("the kind has the dimension"),
                    solution,
                ),
                Ok(Solved::OutOfReach {
                    lowest, highest, ..
                }) => {
                    return RowResult::NoSolution {
                        reachable: Some((lowest, highest)),
                        reason: None,
                    };
                }
                Err(reason) => return unsolvable(reason),
            }
        }
    };
    let tolerance = f64::from(profile.tolerance) / 1e4;
    let at_width = solved == Some(ProfileSolve::Width);
    let width_min = width_at(&st, target * (1.0 + tolerance), at_width, true);
    let width_max = width_at(&st, target * (1.0 - tolerance), at_width, false);
    RowResult::Figures(Figures {
        solved,
        width: st.tracks.width(),
        gap: match st.tracks {
            Tracks::Pair { gap, .. } => Some(gap),
            Tracks::Single { .. } => None,
        },
        side_gap: st.coplanar,
        solution,
        width_min,
        width_max,
    })
}

fn unsolvable(reason: Invalid) -> RowResult {
    RowResult::NoSolution {
        reachable: None,
        reason: Some(reason),
    }
}

/// The width at which `st` gives `target`, the other dimensions held, searched over the
/// width's range. Where `solved` says `st`'s width was solved for the profile's target,
/// the search for the narrower (`narrower`) or wider limit only covers that side of it. A
/// target the range cannot reach gives the range's end nearer to it: impedance falls as
/// the width grows, so a target above every impedance gives the narrowest width.
fn width_at(st: &Structure, target: f64, solved: bool, narrower: bool) -> f64 {
    let (min, max) = Dimension::Width.range(st);
    let w0 = st.tracks.width();
    let (lo, hi) = match (solved, narrower) {
        (true, true) if w0 > min => (min, w0),
        (true, false) if w0 < max => (w0, max),
        _ => (min, max),
    };
    match solve_dimension_cached(st, Dimension::Width, target, (lo, hi)) {
        Ok(Solved::Reached { value, .. }) => value,
        Ok(Solved::OutOfReach { highest, .. }) if target > highest => lo,
        Ok(Solved::OutOfReach { .. }) => hi,
        Err(_) => w0,
    }
}

/// Solves every row of `profile`, rows in parallel, in row order. `held` gives each
/// Layer's held values.
pub fn solve_rows(
    pcb: &PcbDocument,
    info: &StackupInfo,
    profile: &ImpedanceProfile,
    held: impl Fn(Uuid) -> Held,
) -> Vec<RowResult> {
    let helds: Vec<Held> = profile.rows.iter().map(|r| held(r.layer)).collect();
    std::thread::scope(|scope| {
        let handles: Vec<_> = profile
            .rows
            .iter()
            .zip(helds)
            .map(|(row, held)| {
                // An excluded row costs nothing, so it needs no thread.
                (row.included)
                    .then(|| scope.spawn(move || solve_row(pcb, info, profile, row, held)))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| match h {
                Some(h) => h.join().expect("a row's solve does not panic"),
                None => RowResult::Excluded,
            })
            .collect()
    })
}
