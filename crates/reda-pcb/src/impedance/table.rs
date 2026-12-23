//! The impedance table an Output Job prints in the Fab Notes, and the run warnings that
//! read the same rows.
//!
//! - A row is printed only where the board uses it: a Track of a Net whose width follows
//!   the profile ([`control`]) lies on the row's Layer, and the row is included. A profile
//!   no record names is followed by no Net, so it prints nothing.
//! - Rows come by profile name, ignoring case, then by Layer from the top.
//! - The width is the row's width, the wide face, which is what the Gerbers carry. A row
//!   with no solution has no value for the dimension it solves.
//!
//! [`warnings`] gives the four run warnings, one of each at most per printed row:
//! `impedance_width_shared`, `impedance_width_differs`, `impedance_no_solution` and
//! `impedance_off_target`. None blocks a run and none is a DRC check.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::geom::Nm;
use reda_model::{
    ImpedanceProfile, PcbDocument, ProfileRow, ProfileSolve, RowFigures, RowSolved, RuleKind,
    Severity, Side, Track, Uuid, Violation,
};

use super::profiles::held;
use super::rules::control;
use crate::diff_pair::gap_beside;
use crate::rules::net_rules_in;
use crate::rules::pair::pair_of;
use crate::rules::place::Areas;

/// A pair's Tracks are at the row's gap when the measured edge-to-edge gap is within
/// this of it, in nm: a 45° Track's ends sit on the nanometre grid, so its gap is not
/// exact.
const GAP_MATCH: f64 = 1_000.0;

/// One line of the impedance table.
#[derive(Clone, Debug)]
pub struct TableRow<'a> {
    pub profile: &'a ImpedanceProfile,
    pub row: &'a ProfileRow,
    /// The row's stored figures; `None` for a row with no solution.
    pub figures: Option<&'a RowFigures>,
    /// The width, gap (pair kinds) and side gap (coplanar kinds) the row orders: the
    /// solved or typed value, or for a row with no solution the value the solve held.
    /// `None` for a dimension the kind does not have, and for the dimension a row with no
    /// solution was solving.
    pub width: Option<Nm>,
    pub gap: Option<Nm>,
    pub side_gap: Option<Nm>,
    /// The Tracks whose width follows the profile on the row's Layer, each with the Rule
    /// Areas (highest rank first) of the place where it does.
    under: Vec<Following<'a>>,
}

/// A Track whose width follows a profile, and the Rule Areas (highest rank first) of the
/// place where it does.
type Following<'a> = (&'a Track, Vec<Uuid>);

impl TableRow<'_> {
    /// For a row with no solution, the dimension the profile solves, which is where the
    /// table says so: it has no value there, unless the row holds it typed. `None` for a
    /// row with figures.
    pub fn unsolved(&self) -> Option<ProfileSolve> {
        if self.figures.is_some() {
            return None;
        }
        Some(self.profile.solve)
    }
}

/// The impedance table's lines for `pcb`, in print order; empty when nothing is to be
/// printed, so the section, and the job file's `ImpedanceControlled`, are left out.
pub fn rows(pcb: &PcbDocument) -> Vec<TableRow<'_>> {
    let stack = pcb.stackup();
    let named = pcb
        .rules()
        .any(|r| r.kind.accepts_profile() && r.values.profile.is_some());
    if !named || stack.impedance_profiles.is_empty() {
        return Vec::new();
    }
    let areas = Areas::named_by(pcb, &[RuleKind::TrackWidth, RuleKind::DiffPair]);
    let mut used: BTreeMap<(Uuid, Uuid), Vec<Following<'_>>> = BTreeMap::new();
    for track in pcb.tracks().filter(|t| t.net.is_some()) {
        let places: Vec<Vec<Uuid>> = if areas.is_empty() {
            vec![Vec::new()]
        } else {
            areas
                .split_path(&crate::drc::track_points(&track.geometry))
                .into_iter()
                .map(|p| p.areas)
                .collect()
        };
        let mut seen = Vec::new();
        for place in places {
            let Some(profile) = control(pcb, track.net, track.layer, &place).map(|c| c.profile())
            else {
                continue;
            };
            let included = (profile.rows.iter()).any(|r| r.layer == track.layer && r.included);
            if !included || seen.contains(&profile.uuid) {
                continue;
            }
            seen.push(profile.uuid);
            used.entry((profile.uuid, track.layer))
                .or_default()
                .push((track, place));
        }
    }
    let mut profiles: Vec<&ImpedanceProfile> = stack.impedance_profiles.iter().collect();
    profiles.sort_by(|a, b| {
        crate::natural_cmp(&a.name.to_lowercase(), &b.name.to_lowercase())
            .then_with(|| crate::natural_cmp(&a.name, &b.name))
            .then(a.uuid.cmp(&b.uuid))
    });
    let mut lines = Vec::new();
    for profile in profiles {
        for row in &profile.rows {
            if let Some(under) = used.remove(&(profile.uuid, row.layer)) {
                lines.push(line(pcb, profile, row, under));
            }
        }
    }
    lines
}

fn line<'a>(
    pcb: &PcbDocument,
    profile: &'a ImpedanceProfile,
    row: &'a ProfileRow,
    under: Vec<Following<'a>>,
) -> TableRow<'a> {
    let kind = profile.kind;
    let figures = row.solved.as_ref().and_then(RowSolved::figures);
    let (width, gap, side_gap) = match figures {
        Some(f) => (f.width, f.gap, f.side_gap),
        None => {
            let held = held(pcb, kind, row.layer);
            let solving = profile.solves(row);
            let value = |dimension: ProfileSolve, default: f64| {
                (solving != Some(dimension)).then(|| {
                    row.typed(dimension)
                        .unwrap_or(Nm((default * 1e6).round() as i64))
                })
            };
            (
                value(ProfileSolve::Width, held.width),
                value(ProfileSolve::Gap, held.gap),
                value(ProfileSolve::SideGap, held.side_gap),
            )
        }
    };
    TableRow {
        profile,
        row,
        figures,
        width,
        gap: gap.filter(|_| kind.is_pair()),
        side_gap: side_gap.filter(|_| kind.is_coplanar()),
        under,
    }
}

/// A copper Layer as the Fab Notes name it: `L1 (top)`, `L4 (bottom)`, an inner Layer by
/// number and name (`L2 GND`).
pub fn layer_label(pcb: &PcbDocument, layer: Uuid) -> String {
    let side = pcb.layers().layer(layer).and_then(|l| l.side);
    match side {
        Some(Side::Top) => String::from("L1 (top)"),
        Some(Side::Bottom) => format!("L{} (bottom)", pcb.copper_layers().count()),
        None => pcb
            .inner_layer_label(layer)
            .unwrap_or_else(|| String::from("?")),
    }
}

/// The run warnings of the impedance table's rows, row by row in print order: for each,
/// `impedance_width_shared`, `impedance_width_differs`, then `impedance_no_solution` or
/// `impedance_off_target`. Each has args `profile` and `layer` (as [`layer_label`]
/// names it) and the row's Layer in `layers`.
///
/// - `impedance_width_shared {width, nets}`: Tracks on the row's Layer at exactly the
///   row's width whose width does not follow the profile; objects are those Tracks.
/// - `impedance_width_differs {width?, gap?, count}`: Tracks that follow the profile
///   there, inside their `track_width` limits, but not at the row's width, or for a pair
///   not at its gap; objects are those Tracks.
/// - `impedance_no_solution {reason?}`: the row has no solution; objects are the Tracks
///   that follow it.
/// - `impedance_off_target {width, impedance, target, tolerance}`: the row has a typed
///   width whose impedance (mΩ) is outside the target's (mΩ) tolerance (`10%`); objects
///   are the Tracks that follow it.
pub fn warnings(pcb: &PcbDocument) -> Vec<Violation> {
    let mut found = Vec::new();
    for line in rows(pcb) {
        let layer = layer_label(pcb, line.row.layer);
        let warning = |check: &str| {
            Violation::new(check, Severity::Warning)
                .arg("profile", line.profile.name.as_str())
                .arg("layer", layer.as_str())
                .on_layers([line.row.layer])
        };
        let following: BTreeSet<Uuid> = line.under.iter().map(|(t, _)| t.uuid).collect();
        if let Some(width) = line.width {
            let shared: Vec<&Track> = pcb
                .tracks()
                .filter(|t| t.layer == line.row.layer && t.width == width)
                .filter(|t| !following.contains(&t.uuid))
                .collect();
            if !shared.is_empty() {
                found.push(
                    warning("impedance_width_shared")
                        .arg("width", width)
                        .arg("nets", nets(pcb, &shared))
                        .objects(shared.iter().map(|t| t.uuid)),
                );
            }
        }
        let differs: Vec<Uuid> = line
            .under
            .iter()
            .filter(|(track, place)| differs(pcb, &line, track, place))
            .map(|(track, _)| track.uuid)
            .collect();
        if !differs.is_empty() {
            let mut v = warning("impedance_width_differs")
                .arg("count", i64::try_from(differs.len()).unwrap_or(i64::MAX));
            if let Some(width) = line.width {
                v = v.arg("width", width);
            }
            if let Some(gap) = line.gap {
                v = v.arg("gap", gap);
            }
            found.push(v.objects(differs));
        }
        match (line.figures, line.row.width) {
            (None, _) => {
                let reason = match &line.row.solved {
                    Some(RowSolved::NoSolution(none)) => none.reason.clone(),
                    _ => None,
                };
                let mut v = warning("impedance_no_solution");
                if let Some(reason) = reason {
                    v = v.arg("reason", reason);
                }
                found.push(v.objects(following.iter().copied()));
            }
            (Some(figures), Some(typed))
                if off_target(
                    figures.impedance,
                    line.profile.target,
                    line.profile.tolerance,
                ) =>
            {
                found.push(
                    warning("impedance_off_target")
                        .arg("width", typed)
                        .arg("impedance", clamp(figures.impedance))
                        .arg("target", clamp(line.profile.target))
                        .arg(
                            "tolerance",
                            format!(
                                "{}%",
                                reda_model::geom::exact_decimal(
                                    i64::from(line.profile.tolerance),
                                    100
                                )
                            ),
                        )
                        .objects(following.iter().copied()),
                );
            }
            _ => {}
        }
    }
    found
}

/// Whether a Track that follows `line`'s profile is inside its `track_width` limits at
/// `place` but not at the row's width, or, for a pair, coupled at a gap other than the
/// row's.
fn differs(pcb: &PcbDocument, line: &TableRow<'_>, track: &Track, place: &[Uuid]) -> bool {
    let limits = net_rules_in(pcb, track.net, Some(track.layer), place).track_width;
    if limits.breach(track.width).is_some() {
        return false;
    }
    if line.width.is_some_and(|w| track.width != w) {
        return true;
    }
    line.gap.is_some_and(|gap| {
        pair_of(pcb, track.net)
            .and_then(|pair| gap_beside(pcb, pair, track))
            .is_some_and(|measured| (measured - gap.0 as f64).abs() > GAP_MATCH)
    })
}

/// Whether `impedance` is outside `target` ± `tolerance` (hundredths of a percent).
fn off_target(impedance: u64, target: u64, tolerance: u32) -> bool {
    u128::from(impedance.abs_diff(target)) * 10_000 > u128::from(target) * u128::from(tolerance)
}

fn clamp(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// The Nets of `tracks` by name in natural order, `no Net` for copper on none.
fn nets(pcb: &PcbDocument, tracks: &[&Track]) -> String {
    let mut names: Vec<&str> = tracks
        .iter()
        .map(|t| {
            t.net
                .and_then(|n| pcb.net(n))
                .map_or("no Net", |n| n.name.as_str())
        })
        .collect();
    names.sort_by(|a, b| crate::natural_cmp(a, b));
    names.dedup();
    names.join(", ")
}
