//! What a key does on a canvas in 3D. The 3D view
//! context stands in the Tool's place, so its own bindings (the face views, `*`, F, Mod+M,
//! Esc) come first, and global keys work as anywhere. A key the active Document's
//! context binds is sorted, as no Tool runs and nothing is edited in 3D:
//!
//! - a **Tool key** (`tool.activate` of a Tool other than Select, Move and Drag) tilts
//!   back to 2D first and then starts its Tool;
//! - an **editing key** runs nothing, and the status bar says "Editing is in 2D: press 2".
//!   It binds an edit Command, Move or Drag (which pick up the selection), a Command for
//!   the Tool in flight (`tool.rotate` and the rest), or a click of the Tool at the edit
//!   cursor (`view.cursor.click`). The editing keys the spec names (Del, M, D, Space, X
//!   and Y, `Mod`+arrows, with Shift too) are editing keys whatever the Document binds
//!   to them, or where it binds nothing;
//! - every other key is a view key and runs as in 2D: zoom to the selection, previous
//!   view, units, the Layer keys.
//!
//! Keypad digits are the digits here, so keypad `3` is `view.3d` where in 2D it jumps to
//! L3.

use egui::Key;

use super::{Bound, Chord, Context, KeyName};
use crate::bars::{Action, Binding};

/// A key press the Keymap took.
#[derive(Clone, Debug, PartialEq)]
pub enum Press {
    /// Runs its binding.
    Run(Action),
    /// A Tool key in 3D: tilts back to 2D (`view.2d`), then runs its binding.
    Tool(Action),
    /// An editing key in 3D: runs nothing, and the status bar says editing is in 2D.
    Editing,
}

/// The editing keys the spec names, which say editing is in 2D even where nothing binds
/// them.
const EDITING: [&str; 14] = [
    "Del",
    "M",
    "D",
    "Space",
    "X",
    "Y",
    "Mod+Left",
    "Mod+Right",
    "Mod+Up",
    "Mod+Down",
    "Shift+Mod+Left",
    "Shift+Mod+Right",
    "Shift+Mod+Up",
    "Shift+Mod+Down",
];

/// The chords a key event stands for in 3D: a keypad digit is first the digit, so it
/// fires a binding on the digit (`3` is `view.3d`) before the 2D Layer jump on the keypad
/// key, which the pcb context still binds below the 3D view's.
pub(super) fn chords(chords: Vec<Chord>) -> Vec<Chord> {
    const DIGITS: [Key; 10] = [
        Key::Num0,
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ];
    let mut out = Vec::with_capacity(chords.len() + 1);
    for chord in chords {
        if let KeyName::Keypad(d) = chord.key
            && let Some(digit) = DIGITS.get(usize::from(d))
        {
            out.push(Chord {
                key: KeyName::Key(*digit),
                ..chord
            });
        }
        out.push(chord);
    }
    out
}

/// What the key `chord` does in 3D, given the binding it found (`None` when nothing
/// binds it) and `edits`, which tells an edit Command by its id. `None` leaves the key
/// to the widgets.
pub(super) fn sort(
    chord: &Chord,
    found: Option<&Bound>,
    edits: &dyn Fn(&str) -> bool,
) -> Option<Press> {
    let named = || {
        EDITING
            .iter()
            .any(|key| Chord::parse(key).is_ok_and(|c| &c == chord))
    };
    let Some(bound) = found else {
        return named().then_some(Press::Editing);
    };
    let action = bound.action.clone();
    if matches!(bound.context, Context::View3d | Context::Global) {
        return Some(Press::Run(action));
    }
    // `pcb.nudge` is a view Command that runs the move, so the named keys go by name.
    if named() {
        return Some(Press::Editing);
    }
    let (command, tool) = match &bound.action.binding {
        Binding::Command(id) => (id.as_str(), None),
        Binding::Preset(id) => match id.split_once(':') {
            Some((command, name)) => (command, Some(name)),
            None => (id.as_str(), None),
        },
        Binding::Raw { command, params } => (command.as_str(), params["tool"].as_str()),
    };
    Some(match (command, tool) {
        ("tool.activate", Some("move" | "drag")) => Press::Editing,
        ("tool.activate", None | Some("select")) => Press::Run(action),
        ("tool.activate", Some(_)) => Press::Tool(action),
        ("view.cursor.click", _) => Press::Editing,
        (command, _) if command.starts_with("tool.") || edits(command) => Press::Editing,
        _ => Press::Run(action),
    })
}
