//! `impedance_uncovered`: a Track of a Net whose
//! `track_width` or `diff_pair` record names an Impedance Profile, on a Layer where that
//! profile's row is not included or has no solution. The width there falls through to
//! the next record, so the Track is not impedance-controlled. One Violation per Track;
//! a Track that crosses a Rule Area's edge is judged part by part, at the first part
//! that is uncovered.

use reda_model::{DrcCheck, RuleKind};

use super::{Board, Report};
use crate::impedance::rules::{Control, control};
use crate::rules::place::Areas;

pub(super) fn check(board: &Board<'_>, report: &mut Report) {
    if report.is_off(DrcCheck::ImpedanceUncovered) {
        return;
    }
    let pcb = board.pcb;
    let named = pcb
        .rules()
        .any(|r| r.kind.accepts_profile() && r.values.profile.is_some());
    if !named || pcb.stackup().impedance_profiles.is_empty() {
        return;
    }
    let areas = Areas::named_by(pcb, &[RuleKind::TrackWidth, RuleKind::DiffPair]);
    for track in pcb.tracks().filter(|t| t.net.is_some()) {
        let places: Vec<Vec<reda_model::Uuid>> = if areas.is_empty() {
            vec![Vec::new()]
        } else {
            areas
                .split_path(&super::copper::track_points(&track.geometry))
                .into_iter()
                .map(|p| p.areas)
                .collect()
        };
        let Some(Control::Uncovered { rule, profile }) = places
            .iter()
            .filter_map(|place| control(pcb, track.net, track.layer, place))
            .find(|c| matches!(c, Control::Uncovered { .. }))
        else {
            continue;
        };
        let net = track
            .net
            .and_then(|n| pcb.net(n))
            .map(|n| n.name.as_str())
            .unwrap_or_default();
        report.add(DrcCheck::ImpedanceUncovered, |v| {
            v.arg("profile", profile.name.as_str())
                .arg("net", net)
                .object(track.uuid)
                .on_layers([track.layer])
                .with_rule(rule)
        });
    }
}
