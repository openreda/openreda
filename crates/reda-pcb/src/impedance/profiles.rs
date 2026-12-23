//! Impedance Profiles on a board: their rows'
//! defaults, keeping one row per copper Layer as the Stackup changes, the values the
//! rules give a row's untyped dimensions, live solving, the stored records, and what
//! `pcb.stackup.info` reports.

use reda_impedance::mm;
use reda_impedance::profile::{Held, RowResult, solve_rows};
use reda_impedance::stackup::Row;
use reda_model::geom::Nm;
use reda_model::{
    CopperRole, ImpedanceProfile, PcbDocument, ProfileKind, ProfileRow, ProfileSolve, RowSolved,
    RuleField, RuleKind, Stackup, StackupInfo, Uuid,
};
use schemars::JsonSchema;
use serde::Serialize;

use crate::rules;

/// A new row for `layer`: the nearest plane or mixed Layer each way as references,
/// included for a signal or mixed Layer that has a reference, nothing typed, mask on,
/// finish off.
pub fn default_row(pcb: &PcbDocument, layer: Uuid) -> ProfileRow {
    let defaults = Row::defaults(pcb, layer);
    let role = pcb.layers().layer(layer).map(|l| l.role);
    let carries = matches!(role, Some(CopperRole::Signal | CopperRole::Mixed));
    let referenced = defaults.top_reference.is_some() || defaults.bottom_reference.is_some();
    ProfileRow::new(
        layer,
        carries && referenced,
        defaults.top_reference,
        defaults.bottom_reference,
    )
}

/// `stack`'s profiles with one row per copper Layer in Stackup order: a row whose Layer
/// is gone is dropped, a new Layer gets a [default row](default_row), and a reference
/// that is no longer a copper Layer on its side of the row's Layer, after a Layer is
/// removed or moved, goes back to the default for that side. `pcb` gives the Layer roles.
pub fn fit(pcb: &PcbDocument, stack: &mut Stackup) {
    let copper: Vec<Uuid> = stack.copper().map(|c| c.layer).collect();
    for profile in &mut stack.impedance_profiles {
        let mut old = std::mem::take(&mut profile.rows);
        for (i, layer) in copper.iter().enumerate() {
            let Some(at) = old.iter().position(|r| r.layer == *layer) else {
                profile.rows.push(default_row(pcb, *layer));
                continue;
            };
            let mut row = old.swap_remove(at);
            let position = |l: Uuid| copper.iter().position(|c| *c == l);
            let defaults = || Row::defaults(pcb, *layer);
            if row
                .top_reference
                .is_some_and(|r| position(r).is_none_or(|j| j >= i))
            {
                row.top_reference = defaults().top_reference;
            }
            if row
                .bottom_reference
                .is_some_and(|r| position(r).is_none_or(|j| j <= i))
            {
                row.bottom_reference = defaults().bottom_reference;
            }
            profile.rows.push(row);
        }
    }
}

/// The board-wide typed value of `kind`'s `field` on `layer`, as a length: never what a
/// record's Impedance Profile supplies, so a board-wide record naming a profile cannot
/// feed that profile's own rows.
fn board_wide(pcb: &PcbDocument, layer: Uuid, kind: RuleKind, field: RuleField) -> Option<Nm> {
    rules::first_typed(rules::candidates(pcb, &[], Some(layer), kind), field)
        .and_then(|s| s.value.length())
}

/// The values the rules give a row of a `kind` profile on `layer` for a dimension that
/// is neither typed nor solved, from typed values only: the width from the board-wide `diff_pair` `width.preferred`
/// (the differential kinds) or else `track_width` `preferred`; the gap from the
/// board-wide `diff_pair` `gap.preferred` or else the clearance; the side gap from the
/// clearance.
pub fn held(pcb: &PcbDocument, kind: ProfileKind, layer: Uuid) -> Held {
    let clearance =
        || board_wide(pcb, layer, RuleKind::Clearance, RuleField::Value).unwrap_or(Nm::ZERO);
    let pair = |field| {
        kind.is_pair()
            .then(|| board_wide(pcb, layer, RuleKind::DiffPair, field))
            .flatten()
    };
    let width = pair(RuleField::WidthPreferred)
        .or_else(|| board_wide(pcb, layer, RuleKind::TrackWidth, RuleField::Preferred))
        .unwrap_or(Nm::ZERO);
    let gap = pair(RuleField::GapPreferred).unwrap_or_else(clearance);
    Held {
        width: mm(width),
        gap: mm(gap),
        side_gap: mm(clearance()),
    }
}

/// Solves `profile`'s rows on `pcb`, live, in row order.
pub fn solve(pcb: &PcbDocument, info: &StackupInfo, profile: &ImpedanceProfile) -> Vec<RowResult> {
    solve_rows(pcb, info, profile, |layer| held(pcb, profile.kind, layer))
}

/// `pcb`'s Stackup with its profiles fitted to the copper Layers and every row's `solved`
/// record written from a fresh solve, or `None` when that is the Stackup as it is.
pub fn settled(pcb: &PcbDocument) -> Option<Stackup> {
    let stack = pcb.stackup();
    if stack.impedance_profiles.is_empty() || stack.checked_totals().is_none() {
        return None;
    }
    let mut next = stack.clone();
    fit(pcb, &mut next);
    let info = stack.info();
    for profile in &mut next.impedance_profiles {
        let results = solve(pcb, &info, profile);
        for (row, result) in profile.rows.iter_mut().zip(results) {
            row.solved = result.record();
        }
    }
    (next != *stack).then_some(next)
}

/// A row whose stored record differs from what a solve gives now.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Moved {
    pub profile: Uuid,
    pub name: String,
    pub layer: Uuid,
    /// The record in the file; left out when it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stored: Option<RowSolved>,
    /// What the solver gives now; left out for a row not included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now: Option<RowSolved>,
}

/// Every row whose stored record has moved from what a solve gives now, as after a
/// solver refinement: a row that gained or lost a solution, or a figure more than one
/// unit (nm, mΩ, fs per mm) away, so the last digit of a value rounded on another machine
/// is not a move.
pub fn moved(pcb: &PcbDocument) -> Vec<Moved> {
    let stack = pcb.stackup();
    if stack.impedance_profiles.is_empty() || stack.checked_totals().is_none() {
        return Vec::new();
    }
    let info = stack.info();
    let mut out = Vec::new();
    for profile in &stack.impedance_profiles {
        for (row, result) in profile.rows.iter().zip(solve(pcb, &info, profile)) {
            let now = result.record();
            if !same(row.solved.as_ref(), now.as_ref()) {
                out.push(Moved {
                    profile: profile.uuid,
                    name: profile.name.clone(),
                    layer: row.layer,
                    stored: row.solved.clone(),
                    now,
                });
            }
        }
    }
    out
}

fn same(a: Option<&RowSolved>, b: Option<&RowSolved>) -> bool {
    let near = |a: u64, b: u64| a.abs_diff(b) <= 1;
    let near_nm = |a: Nm, b: Nm| (a.0 - b.0).abs() <= 1;
    let near_opt_nm = |a: Option<Nm>, b: Option<Nm>| match (a, b) {
        (Some(a), Some(b)) => near_nm(a, b),
        (a, b) => a == b,
    };
    match (a, b) {
        (Some(RowSolved::Figures(a)), Some(RowSolved::Figures(b))) => {
            near_opt_nm(a.width, b.width)
                && near_opt_nm(a.gap, b.gap)
                && near_opt_nm(a.side_gap, b.side_gap)
                && near(a.impedance, b.impedance)
                && match (a.common_mode, b.common_mode) {
                    (Some(x), Some(y)) => near(x, y),
                    (x, y) => x == y,
                }
                && near(a.delay, b.delay)
                && near_nm(a.width_min, b.width_min)
                && near_nm(a.width_max, b.width_max)
        }
        (Some(RowSolved::NoSolution(a)), Some(RowSolved::NoSolution(b))) => {
            a.reason == b.reason
                && match (a.reachable, b.reachable) {
                    (Some(x), Some(y)) => near(x.min, y.min) && near(x.max, y.max),
                    (x, y) => x == y,
                }
        }
        (a, b) => a == b,
    }
}

/// A profile as `pcb.stackup.info` reports it, with each row's live figures.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct ProfileInfo {
    pub uuid: Uuid,
    pub name: String,
    pub kind: ProfileKind,
    /// Ω.
    pub target: f64,
    /// Percent.
    pub tolerance: f64,
    /// Hz.
    pub frequency: u64,
    pub solve: ProfileSolve,
    /// A row has no solution: the profile's card carries a warning mark.
    pub unsolved: bool,
    pub rows: Vec<RowInfo>,
}

/// One row of a [`ProfileInfo`].
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RowInfo {
    pub layer: Uuid,
    /// As set on the row.
    pub included: bool,
    /// Included and solved: the profile covers this Layer. A row with no solution counts
    /// as not included.
    pub covered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_reference: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom_reference: Option<Uuid>,
    /// The typed width, gap and side gap; each left out when not typed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<Nm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<Nm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side_gap: Option<Nm>,
    pub mask: bool,
    pub finish: bool,
    /// The figures; left out for a row not included or with no solution.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub figures: Option<FiguresInfo>,
    /// Why there are no figures for an included row; left out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_solution: Option<NoSolutionInfo>,
}

/// What an included row reports.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct FiguresInfo {
    /// The dimension the search found; left out for a row held by a typed value, where
    /// nothing is solved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub solved: Option<ProfileSolve>,
    /// The width, solved or held.
    pub width: Nm,
    /// The differential kinds' gap, solved or held.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<Nm>,
    /// The coplanar kinds' side gap, solved or held.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side_gap: Option<Nm>,
    /// Ω; differential for the differential kinds.
    pub impedance: f64,
    /// Percent from the target.
    pub deviation: f64,
    /// Ω; the differential kinds only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub common_mode: Option<f64>,
    /// fs per mm.
    pub delay: u64,
    /// The width at the target plus the tolerance.
    pub width_min: Nm,
    /// The width at the target minus the tolerance.
    pub width_max: Nm,
}

/// An included row that has no solution.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct NoSolutionInfo {
    /// The impedances, Ω, the solved dimension's range reaches; left out when the
    /// cross-section cannot be solved at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reachable: Option<[f64; 2]>,
    /// Why the cross-section cannot be solved; left out when it can.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `profile` as [`ProfileInfo`], solved live.
pub fn profile_info(
    pcb: &PcbDocument,
    info: &StackupInfo,
    profile: &ImpedanceProfile,
) -> ProfileInfo {
    let target = profile.target as f64 / 1e3;
    let results = solve(pcb, info, profile);
    let rows: Vec<RowInfo> = profile
        .rows
        .iter()
        .zip(&results)
        .map(|(row, result)| {
            let (figures, no_solution) = match result {
                RowResult::Excluded => (None, None),
                RowResult::Figures(f) => (
                    Some(FiguresInfo {
                        solved: f.solved,
                        width: reda_impedance::profile::nm(f.width),
                        gap: f.gap.map(reda_impedance::profile::nm),
                        side_gap: f.side_gap.map(reda_impedance::profile::nm),
                        impedance: f.solution.impedance,
                        deviation: (f.solution.impedance - target) / target * 100.0,
                        common_mode: f.solution.common_mode,
                        delay: reda_impedance::profile::femtoseconds(f.solution.delay),
                        width_min: reda_impedance::profile::nm(f.width_min),
                        width_max: reda_impedance::profile::nm(f.width_max),
                    }),
                    None,
                ),
                RowResult::NoSolution { reachable, reason } => (
                    None,
                    Some(NoSolutionInfo {
                        reachable: reachable.map(|(a, b)| [a, b]),
                        reason: reason.map(|r| r.to_string()),
                    }),
                ),
            };
            RowInfo {
                layer: row.layer,
                included: row.included,
                covered: result.covers(),
                top_reference: row.top_reference,
                bottom_reference: row.bottom_reference,
                width: row.width,
                gap: row.gap,
                side_gap: row.side_gap,
                mask: row.mask,
                finish: row.finish,
                figures,
                no_solution,
            }
        })
        .collect();
    ProfileInfo {
        uuid: profile.uuid,
        name: profile.name.clone(),
        kind: profile.kind,
        target,
        tolerance: f64::from(profile.tolerance) / 100.0,
        frequency: profile.frequency,
        solve: profile.solve,
        unsolved: rows.iter().any(|r| r.no_solution.is_some()),
        rows,
    }
}

/// Every profile of `pcb` as [`ProfileInfo`].
pub fn infos(pcb: &PcbDocument, info: &StackupInfo) -> Vec<ProfileInfo> {
    pcb.stackup()
        .impedance_profiles
        .iter()
        .map(|p| profile_info(pcb, info, p))
        .collect()
}
