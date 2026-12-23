//! What a point in a window REDA decorates itself is, for the window around it
//! (design-language.md#title-bar): the edge-resize strip
//! with its corners, a window control, the Title bar's empty space that drags the window,
//! something on the bar, or the window's content.
//!
//! This is the answer a native frame gives the OS for each point (Windows'
//! `WM_NCHITTEST`: `HTLEFT` to `HTBOTTOMRIGHT`, `HTMINBUTTON`, `HTMAXBUTTON`, `HTCLOSE`,
//! `HTCAPTION`, `HTCLIENT`). winit answers none of it, so REDA's widgets carry each part
//! out ([`super::resize`], the window controls, [`super::drive`]); this function says what
//! they must add up to, and the window tests check the drawn bar against it.

use egui::viewport::ResizeDirection;
use egui::{Pos2, Rect};

use super::{Chrome, resize};
use crate::widgets::{WindowAction, window_control_rects};

/// What a point in the window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// The edge-resize strip: a press resizes the window towards this direction.
    Resize(ResizeDirection),
    /// A window control.
    Control(WindowAction),
    /// The Title bar's empty space: a drag moves the window, a double-click maximises or
    /// restores it.
    Drag,
    /// Something on the Title bar that takes its own clicks: the quick strip, a menu, the
    /// command field, the gear. Under the system title bar, the whole bar.
    Item,
    /// The window's content below the bar.
    Client,
}

/// What `pointer` is in `window`, whose Title bar is drawn at `bar` with `chrome`, and
/// whose bar holds clickable `items` (the quick strip's buttons, the menus, the command
/// field, the gear). The resize strip wins over everything at the edge, the close button
/// included; then the window controls; then the bar's items; the rest of the bar drags.
pub fn hit(window: Rect, bar: Rect, chrome: Chrome, items: &[Rect], pointer: Pos2) -> Hit {
    if chrome.resizes
        && let Some(direction) = resize::hit(window, pointer)
    {
        return Hit::Resize(direction);
    }
    if !bar.contains(pointer) {
        return Hit::Client;
    }
    if chrome.controls {
        let control = window_control_rects(bar, chrome.maximised)
            .into_iter()
            .find(|(_, rect)| rect.contains(pointer));
        if let Some((action, _)) = control {
            return Hit::Control(action);
        }
    }
    if chrome.drags && !items.iter().any(|item| item.contains(pointer)) {
        Hit::Drag
    } else {
        Hit::Item
    }
}
