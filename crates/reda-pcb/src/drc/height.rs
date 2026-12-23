//! The Component height checks: `component_height`, a fitted Component taller than a
//! limit on it, and `height_unknown`, one whose Footprint has no `height` while a limit
//! applies. Each limit broken gives its own Violation ([`crate::height::limits`]); an
//! unknown height gives one per Component.

use reda_model::{DrcCheck, Limit, Measurement};

use super::{Board, Report};
use crate::height::{self, component_layers, side_name};

pub(super) fn check(board: &Board<'_>, report: &mut Report) {
    if report.is_off(DrcCheck::ComponentHeight) && report.is_off(DrcCheck::HeightUnknown) {
        return;
    }
    let pcb = board.pcb;
    for instance in pcb.footprints().filter(|f| height::is_checked(f)) {
        let measured = height::height(pcb, instance);
        let limits = height::limits(pcb, instance);
        let broken: Vec<_> = match measured {
            // One per limit broken.
            Some(h) => limits.into_iter().filter(|l| h > l.max).collect(),
            // One per Component, naming the tightest limit (the first of equals).
            None => limits
                .into_iter()
                .reduce(|a, b| if b.max < a.max { b } else { a })
                .into_iter()
                .collect(),
        };
        let check = match measured {
            None => DrcCheck::HeightUnknown,
            Some(_) => DrcCheck::ComponentHeight,
        };
        for limit in broken {
            report.add(check, |mut v| {
                // A Height Area's Violation names its Keepout instead of a rule record.
                v.rule = limit.rule;
                if let Some(h) = measured {
                    v.measured = Some(Measurement::Length(h));
                    v.required = Some(Measurement::Length(limit.max));
                    v.limit = Some(Limit::Max);
                    v = v.arg("actual", h);
                }
                v = v
                    .arg("designator", instance.designator.clone())
                    .arg("side", side_name(instance.side))
                    .arg("required", limit.max)
                    .located(pcb.uuid, instance.at)
                    .on_layers(component_layers(pcb, instance))
                    .object(instance.uuid);
                match limit.keepout {
                    Some(keepout) => v.object(keepout).arg("keepout", keepout.to_string()),
                    None => v,
                }
            });
        }
    }
}
