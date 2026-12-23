//! Where the Title bar's parts go across the window's width:
//! the quick strip and the window
//! controls never move, a drag gap is kept beside the controls, and as the window
//! narrows the command field shrinks to its minimum, then becomes an Icon button, then
//! the menus collapse into one menu button and the field comes back if that frees the
//! room.

use crate::widgets::{COMMAND_FIELD_MAX, COMMAND_FIELD_MIN};

/// The widths the arrangement is worked out from, in points, from the bar's leading
/// edge at zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Widths {
    /// The whole bar: the window's width.
    pub bar: f32,
    /// Where the menus may start: past any platform inset, the quick strip and the gap
    /// after it.
    pub menus_from: f32,
    /// The menu titles side by side.
    pub menus: f32,
    /// An Icon button: the collapsed menus' button, the command field as an icon, and
    /// the Preferences gear.
    pub button: f32,
    /// The window controls at the trailing end; zero where REDA draws none.
    pub controls: f32,
    /// The drag gap kept beside the window controls; zero where the bar does not drag.
    pub drag_gap: f32,
    /// The bar's own padding at the trailing end, and the gap between neighbours.
    pub gap: f32,
}

/// The command field's form.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    /// The field itself, `left` to `left + width`.
    Full { left: f32, width: f32 },
    /// An Icon button at `left`.
    Icon { left: f32 },
}

/// Where the parts go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arrangement {
    /// The menus are one menu button instead of a row of titles.
    pub menus_collapsed: bool,
    pub field: Field,
    /// The Preferences gear's leading edge.
    pub gear: f32,
}

/// Places the menus, the command field and the gear on a bar of `w`.
pub fn arrange(w: &Widths) -> Arrangement {
    let trailing = if w.controls > 0.0 || w.drag_gap > 0.0 {
        w.controls + w.drag_gap
    } else {
        w.gap
    };
    let gear = w.bar - trailing - w.button;
    // The menus and the field share what is left between the quick strip and the gear.
    let end = gear - w.gap;
    let room = end - w.menus_from;
    let full = |menus: f32| room - menus - w.gap >= COMMAND_FIELD_MIN;
    let (menus_collapsed, menus) = if full(w.menus) || room - w.menus - w.gap >= w.button {
        (false, w.menus)
    } else {
        (true, w.button)
    };
    let lo = w.menus_from + menus + w.gap;
    let field = if full(menus) {
        let width = (end - lo).min(COMMAND_FIELD_MAX);
        // Centred in the window where it fits, else pushed aside by its neighbours.
        let left = (w.bar / 2.0 - width / 2.0).clamp(lo, end - width);
        Field::Full { left, width }
    } else {
        Field::Icon { left: lo }
    };
    Arrangement {
        menus_collapsed,
        field,
        gear,
    }
}
