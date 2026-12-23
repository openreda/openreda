//! Impedance Profiles: named impedance targets stored in the Stackup, each with one row
//! per copper Layer. A row's `solved` record
//! is written by REDA after each solve and is never read as an input.

use reda_geom::Nm;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Uuid;

/// A profile's tolerance when none is given: 10%, in hundredths of a percent.
pub const DEFAULT_TOLERANCE: u32 = 1_000;

/// The frequency a profile quotes impedance at when none is given: 1 GHz, in Hz.
pub const DEFAULT_FREQUENCY: u64 = 1_000_000_000;

/// A named impedance target with one row per copper Layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImpedanceProfile {
    pub uuid: Uuid,
    /// Unique in the board, such as `S50` or `D90`.
    pub name: String,
    /// Fixed once the profile is made.
    pub kind: ProfileKind,
    /// The target in mΩ; for the differential kinds, the differential impedance.
    pub target: u64,
    /// In hundredths of a percent; left out at the default, 10%.
    #[serde(
        default = "default_tolerance",
        skip_serializing_if = "is_default_tolerance"
    )]
    pub tolerance: u32,
    /// The frequency the impedance is quoted at, in Hz; left out at the default, 1 GHz.
    #[serde(
        default = "default_frequency",
        skip_serializing_if = "is_default_frequency"
    )]
    pub frequency: u64,
    /// Which dimension is solved; left out when `width`.
    #[serde(default, skip_serializing_if = "ProfileSolve::is_width")]
    pub solve: ProfileSolve,
    /// One per copper Layer, in Stackup order.
    pub rows: Vec<ProfileRow>,
}

fn default_tolerance() -> u32 {
    DEFAULT_TOLERANCE
}

fn is_default_tolerance(t: &u32) -> bool {
    *t == DEFAULT_TOLERANCE
}

fn default_frequency() -> u64 {
    DEFAULT_FREQUENCY
}

fn is_default_frequency(f: &u64) -> bool {
    *f == DEFAULT_FREQUENCY
}

/// What a profile's Tracks are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKind {
    Single,
    Differential,
    CoplanarSingle,
    CoplanarDifferential,
}

impl ProfileKind {
    /// An edge-coupled pair, with a gap between its Tracks.
    pub fn is_pair(self) -> bool {
        matches!(self, Self::Differential | Self::CoplanarDifferential)
    }

    /// Reference copper beside the Track on its own Layer, at the side gap.
    pub fn is_coplanar(self) -> bool {
        matches!(self, Self::CoplanarSingle | Self::CoplanarDifferential)
    }

    /// Whether a rule record of `rule` may take its values from a profile of this kind:
    /// `track_width` the single kinds, `diff_pair` the differential kinds.
    pub fn fits(self, rule: crate::RuleKind) -> bool {
        match rule {
            crate::RuleKind::TrackWidth => !self.is_pair(),
            crate::RuleKind::DiffPair => self.is_pair(),
            _ => false,
        }
    }

    /// Whether this kind has the dimension `solve` names: every kind has a width, the
    /// differential kinds a gap, the coplanar kinds a side gap.
    pub fn has(self, solve: ProfileSolve) -> bool {
        match solve {
            ProfileSolve::Width => true,
            ProfileSolve::Gap => self.is_pair(),
            ProfileSolve::SideGap => self.is_coplanar(),
        }
    }
}

/// Which dimension of a profile's rows is solved; the others are held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProfileSolve {
    #[default]
    Width,
    Gap,
    SideGap,
}

impl ProfileSolve {
    pub fn is_width(&self) -> bool {
        *self == Self::Width
    }
}

/// One copper Layer's row of a profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileRow {
    /// The copper Layer.
    pub layer: Uuid,
    /// Whether the profile covers this Layer.
    pub included: bool,
    /// The Reference Layer above, any copper Layer above this one; left out for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_reference: Option<Uuid>,
    /// The Reference Layer below, any copper Layer below this one; left out for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom_reference: Option<Uuid>,
    /// The Track width, typed and held; left out to be solved or taken from the rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<Nm>,
    /// The differential kinds' edge-to-edge gap, typed and held; left out when not typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<Nm>,
    /// The coplanar kinds' gap to same-Layer reference copper, typed and held; left out
    /// when not typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_gap: Option<Nm>,
    /// Outer Layers: the Track is under solder mask. Left out when on.
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub mask: bool,
    /// Outer Layers: the finish thickness adds to the copper. Left out when off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub finish: bool,
    /// The record of the last solve; left out for a row not included. Never an input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solved: Option<RowSolved>,
}

fn yes() -> bool {
    true
}

fn is_yes(b: &bool) -> bool {
    *b
}

impl ProfileRow {
    /// A row for `layer` that nothing has been typed into: mask on, finish off.
    pub fn new(
        layer: Uuid,
        included: bool,
        top_reference: Option<Uuid>,
        bottom_reference: Option<Uuid>,
    ) -> Self {
        Self {
            layer,
            included,
            top_reference,
            bottom_reference,
            width: None,
            gap: None,
            side_gap: None,
            mask: true,
            finish: false,
            solved: None,
        }
    }

    /// The typed value of `dimension`, if any.
    pub fn typed(&self, dimension: ProfileSolve) -> Option<Nm> {
        match dimension {
            ProfileSolve::Width => self.width,
            ProfileSolve::Gap => self.gap,
            ProfileSolve::SideGap => self.side_gap,
        }
    }
}

/// The stored record of a row's last solve.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum RowSolved {
    /// No value of the solved dimension reaches the target; the row counts as not
    /// included.
    NoSolution(NoSolution),
    /// The figures the row reports.
    Figures(RowFigures),
}

impl RowSolved {
    pub fn figures(&self) -> Option<&RowFigures> {
        match self {
            Self::Figures(f) => Some(f),
            Self::NoSolution(_) => None,
        }
    }
}

/// What a row reports after a solve. The dimensions are those the solve used, solved or
/// held: the width always, the gap for the differential kinds, the side gap for the
/// coplanar kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RowFigures {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_gap: Option<Nm>,
    /// mΩ; differential for the differential kinds.
    pub impedance: u64,
    /// mΩ; the differential kinds only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub common_mode: Option<u64>,
    /// fs per mm, of the odd mode for a pair.
    pub delay: u64,
    /// The width at `target` plus `tolerance`.
    pub width_min: Nm,
    /// The width at `target` minus `tolerance`.
    pub width_max: Nm,
}

/// A row whose solved dimension cannot reach the target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoSolution {
    /// Always true.
    pub no_solution: bool,
    /// The impedances the dimension's range reaches, in mΩ; left out when the row's
    /// cross-section cannot be solved at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reachable: Option<Reachable>,
    /// Why the cross-section cannot be solved, such as no Reference Layer; left out when
    /// it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// An impedance range, in mΩ.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reachable {
    pub min: u64,
    pub max: u64,
}

impl ImpedanceProfile {
    /// The solved dimension of `row`: `None` when the row holds it typed, so nothing is
    /// solved for that row.
    pub fn solves(&self, row: &ProfileRow) -> Option<ProfileSolve> {
        row.typed(self.solve).is_none().then_some(self.solve)
    }

    /// Why this profile cannot be stored on a board whose copper Layers are `copper`, top
    /// to bottom.
    pub fn problem(&self, copper: &[Uuid]) -> Option<String> {
        let name = &self.name;
        if name.trim().is_empty() {
            return Some(format!("Impedance Profile {} has no name", self.uuid));
        }
        let at = |why: &str| Some(format!("Impedance Profile {name:?}: {why}"));
        if self.target == 0 {
            return at("the target must be positive");
        }
        if self.tolerance == 0 || self.tolerance >= 10_000 {
            return at("the tolerance must be above 0% and below 100%");
        }
        if self.frequency == 0 {
            return at("the frequency must be positive");
        }
        if !self.kind.has(self.solve) {
            return at(
                "a gap is solved only for a differential kind, a side gap only for a coplanar kind",
            );
        }
        if !self.rows.iter().map(|r| r.layer).eq(copper.iter().copied()) {
            return at("it needs one row per copper Layer, in Stackup order");
        }
        for (i, row) in self.rows.iter().enumerate() {
            let index = |layer: Option<Uuid>| layer.map(|l| copper.iter().position(|c| *c == l));
            if index(row.top_reference).is_some_and(|j| j.is_none_or(|j| j >= i))
                || index(row.bottom_reference).is_some_and(|j| j.is_none_or(|j| j <= i))
            {
                return at(
                    "a top reference must be a copper Layer above the row's, a bottom reference one below",
                );
            }
            if [row.width, row.gap, row.side_gap]
                .into_iter()
                .flatten()
                .any(|v| v <= Nm::ZERO)
            {
                return at("a typed width, gap or side gap must be positive");
            }
            if row.gap.is_some() && !self.kind.is_pair() {
                return at("only a differential kind has a gap");
            }
            if row.side_gap.is_some() && !self.kind.is_coplanar() {
                return at("only a coplanar kind has a side gap");
            }
            if let Some(RowSolved::NoSolution(n)) = &row.solved
                && !n.no_solution
            {
                return at("a row's `no_solution` is always true");
            }
        }
        None
    }
}
