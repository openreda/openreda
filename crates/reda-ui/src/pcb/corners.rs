//! The status note after `pcb.track.set_corners` (Round Corners and Straighten Corners): how many corners it
//! converted, and how many it left alone and why.

use serde_json::Value;

use crate::shell::Shell;
use crate::tr;

/// The Command whose result the note reports.
pub const COMMAND: &str = "pcb.track.set_corners";

/// The note for a `pcb.track.set_corners` result, such as "Rounded 2 corners. Left 2
/// alone: 1 at a T-junction, 1 with a locked Track."
pub fn note(result: &Value) -> String {
    let count = |v: &Value| v.as_u64().unwrap_or(0) as i64;
    let converted = count(&result["converted"]);
    let mut text = if result["style"] == "straight" {
        tr!("corners-straightened", count = converted)
    } else {
        tr!("corners-rounded", count = converted)
    };
    let left = &result["left_alone"];
    let reasons: Vec<String> = [
        ("t_junctions", "corners-t-junctions"),
        ("pads_and_vias", "corners-pads-and-vias"),
        ("width_changes", "corners-width-changes"),
        ("locked", "corners-locked"),
        ("clearance", "corners-clearance"),
        ("no_room", "corners-no-room"),
    ]
    .into_iter()
    .filter(|(field, _)| count(&left[*field]) > 0)
    .map(|(field, key)| {
        let n = count(&left[field]);
        crate::i18n::translate(key, &[("count", crate::i18n::arg(n))])
    })
    .collect();
    let total: i64 = [
        "t_junctions",
        "pads_and_vias",
        "width_changes",
        "locked",
        "clearance",
        "no_room",
    ]
    .iter()
    .map(|f| count(&left[*f]))
    .sum();
    if total > 0 {
        text.push(' ');
        text.push_str(&tr!(
            "corners-left",
            count = total,
            reasons = reasons.join(", ")
        ));
    }
    text
}

/// Shows the note for a run's envelope `out`.
pub(crate) fn after_run(shell: &mut Shell, out: &Value) {
    shell.set_note(note(&out["result"]));
}
