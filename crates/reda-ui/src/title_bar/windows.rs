//! The Title bar on Windows.
//!
//! The window is undecorated: winit removes the frame the documented way (`WM_NCCALCSIZE`)
//! and keeps the caption, sizing and maximise styles, so the system's move and size loops,
//! Aero snap, Win+Arrow and the work-area clamp of a maximised window all still work. REDA
//! draws the window controls, the bar's empty space drags the window, and an invisible
//! strip inside the edge resizes it ([`super::resize`]), because winit answers no
//! `WM_NCHITTEST` and an undecorated window has no resize borders of its own.
//!
//! The window is not made transparent, as it is on Wayland: wgpu's Direct3D 12 surface on
//! a window handle presents opaque only, so corners REDA cut itself would show black, and
//! Windows 11 does not round a per-pixel-alpha window. Windows 11 rounds the corners of a
//! window that keeps its caption and sizing styles itself and squares them while it is
//! maximised or snapped, so REDA draws no corners here ([`Chrome::corner`] is 0).
//!
//! What winit cannot give without `unsafe` code or a fork is an accepted gap:
//! no snap-layouts flyout on the maximise button (winit#3884), whose answer would be
//! `HTMAXBUTTON` from [`super::hit`].
//!
//! Everything here is a pure function, compiled on every platform so it is tested
//! anywhere. The window menu is [`super::show_window_menu`].

use egui::{ViewportBuilder, ViewportInfo};

use super::{Chrome, Platform, Startup};

/// Windows' decoration of REDA's windows, for drawing it on another platform (the window
/// tests). On Windows it is what [`Platform::NATIVE`] does.
pub const PLATFORM: Platform = Platform::new(
    chrome_in,
    viewport,
    crate::theme::Tokens::floating_bar_height,
    super::maximise_or_restore,
);

/// What the window around the Title bar provides in a window with the state `viewport`:
/// REDA's window controls, a bar that drags and the edge-resize strip, unless the system
/// title bar is in force. Maximised, the strip is off; in full screen the controls hide
/// and the bar neither drags nor resizes.
pub fn chrome(startup: Startup, viewport: &ViewportInfo) -> Chrome {
    if startup.system_title_bar() {
        return Chrome::SYSTEM;
    }
    let maximised = viewport.maximized == Some(true);
    let fullscreen = viewport.fullscreen == Some(true);
    Chrome {
        leading_inset: 0.0,
        controls: !fullscreen,
        drags: !fullscreen,
        maximised,
        // Windows 11 rounds the window and squares it maximised; see the module docs.
        corner: 0.0,
        resizes: !(maximised || fullscreen),
    }
}

/// [`chrome`] for the window `ctx` draws.
pub fn chrome_in(ctx: &egui::Context, startup: Startup) -> Chrome {
    ctx.input(|i| chrome(startup, i.viewport()))
}

/// The window's options before it is created: undecorated, and opaque, unless the system
/// title bar is in force.
pub fn viewport(startup: Startup, builder: ViewportBuilder) -> ViewportBuilder {
    if startup.system_title_bar() {
        return builder;
    }
    builder.with_decorations(false)
}
