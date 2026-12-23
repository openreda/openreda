//! The Differential Pair check `diff_pair_uncoupled`: one Violation per pair whose longer
//! uncoupled Net runs uncoupled further than the `diff_pair` `uncoupled_length` maximum.
//! A gap above `gap.max` has no Violation of its own: that stretch is uncoupled and counts
//! here. Silent while no record sets the maximum.

use reda_model::geom::Nm;
use reda_model::{DrcCheck, Limit, RuleField};

use super::{Board, Report};
use crate::diff_pair::coupling;
use crate::rules::pair::pair_value;

pub(super) fn check(board: &Board<'_>, report: &mut Report) {
    if report.is_off(DrcCheck::DiffPairUncoupled) {
        return;
    }
    let pcb = board.pcb;
    for pair in pcb.diff_pairs() {
        let Some(limit) = pair_value(pcb, pair, None, RuleField::UncoupledLengthMax) else {
            continue;
        };
        let max = limit
            .value
            .length()
            .expect("uncoupled_length.max is a length");
        let [positive, negative] = coupling(pcb, pair);
        let worst = if negative.uncoupled > positive.uncoupled {
            negative
        } else {
            positive
        };
        let actual = Nm(worst.uncoupled.round() as i64);
        if actual <= max {
            continue;
        }
        let net = pcb.net(worst.net).map_or("", |n| n.name.as_str());
        report.add(DrcCheck::DiffPairUncoupled, |v| {
            v.length(actual, max, Limit::Max, limit.rule)
                .arg("pair", pair.name.as_str())
                .arg("net", net)
                .arg("actual", actual)
                .arg("maximum", max)
                .object(pair.uuid)
                .objects(worst.uncoupled_tracks.iter().copied())
        });
    }
}
