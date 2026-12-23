//! The Signal Path check `broken_signal_path`:
//! one Violation per path whose end Pad or hop Component is gone, whose end Via was
//! deleted, or whose hop has both Pads on one Net. The path is kept; this says it needs
//! repair.

use reda_model::{DrcCheck, PathEnd};

use super::{Board, Report};
use crate::signal_path::breaks;

pub(super) fn check(board: &Board<'_>, report: &mut Report) {
    if report.is_off(DrcCheck::BrokenSignalPath) {
        return;
    }
    let pcb = board.pcb;
    for path in pcb.signal_paths() {
        let found = breaks(pcb, path);
        if found.is_empty() {
            continue;
        }
        let reasons: Vec<String> = found.iter().map(|b| b.describe(pcb, path)).collect();
        // What is left of the path to show: its Components and Vias still on the board.
        let left = [&path.start, &path.end]
            .into_iter()
            .map(|end| match end {
                PathEnd::Pad(p) => p.component,
                PathEnd::Via(v) => v.via,
            })
            .chain(path.hops.iter().map(|h| h.component))
            .filter(|uuid| pcb.footprint(*uuid).is_some() || pcb.via(*uuid).is_some());
        report.add(DrcCheck::BrokenSignalPath, |v| {
            v.arg("path", path.name.as_str())
                .arg("reason", reasons.join("; "))
                .object(path.uuid)
                .objects(left)
        });
    }
}
