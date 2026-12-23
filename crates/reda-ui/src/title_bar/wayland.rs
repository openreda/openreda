//! The Title bar on Linux and the BSDs.
//!
//! Under Wayland the window asks for no server-side decoration: REDA draws the window
//! controls, the bar drags the window, an invisible strip resizes it ([`super::resize`])
//! and the window is transparent so its corners can take the window radius. A compositor
//! that draws a title bar for every window whatever the client asks (sway, Hyprland) is
//! recognised from the environment before the window is created, and the system title
//! bar is then forced on.
//!
//! winit picks Wayland when `WAYLAND_DISPLAY` (or `WAYLAND_SOCKET`) is set and X11
//! otherwise. Under X11 the window manager decorates the window, so the system title bar
//! is forced there too: the custom bar is a Wayland slice.
//!
//! Everything here but [`env`] is a pure function of what it is given, compiled on every
//! platform so it is tested anywhere. The window menu is [`super::show_window_menu`].

use egui::{ViewportBuilder, ViewportInfo};

use super::{Chrome, Platform, Startup};

/// Wayland's decoration of REDA's windows. On Linux and the BSDs it is what
/// [`Platform::NATIVE`] does; elsewhere it draws Wayland's chrome in the window tests.
pub const PLATFORM: Platform = Platform::new(
    chrome_in,
    viewport,
    crate::theme::Tokens::floating_bar_height,
    super::maximise_or_restore,
);

/// The display server winit will open the window on, and the compositor where that
/// matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Session {
    Wayland(Compositor),
    /// X11, or no display at all.
    X11,
}

/// The Wayland compositors REDA tells apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compositor {
    /// Draws the title bar of every tiled window (wlroots' `server_side` answer).
    Sway,
    /// Answers `server_side` to every window.
    Hyprland,
    /// GNOME, KDE and the rest: they leave the decorations to a client that asks.
    Other,
}

/// The session described by the environment variable lookup `var` (unset and empty
/// variables alike are `None`), following winit's own choice of backend.
pub fn session(var: impl Fn(&str) -> Option<String>) -> Session {
    let set = |name: &str| var(name).filter(|v| !v.is_empty());
    if set("WAYLAND_DISPLAY")
        .or_else(|| set("WAYLAND_SOCKET"))
        .is_none()
    {
        return Session::X11;
    }
    let desktop = set("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let names = || desktop.split(':').map(str::trim);
    if set("HYPRLAND_INSTANCE_SIGNATURE").is_some()
        || names().any(|n| n.eq_ignore_ascii_case("hyprland"))
    {
        Session::Wayland(Compositor::Hyprland)
    } else if set("SWAYSOCK").is_some() || names().any(|n| n.eq_ignore_ascii_case("sway")) {
        Session::Wayland(Compositor::Sway)
    } else {
        Session::Wayland(Compositor::Other)
    }
}

/// Whether the desktop draws a title bar for every window, so the system title bar is
/// forced on whatever the Preference says.
pub fn forces_system_title_bar(session: Session) -> bool {
    !matches!(session, Session::Wayland(Compositor::Other))
}

/// The process environment, for [`session`].
pub fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// What the window around the Title bar provides in a window with the state `viewport`.
pub fn chrome(startup: Startup, viewport: &ViewportInfo, radius: f32) -> Chrome {
    if startup.system_title_bar() {
        return Chrome::SYSTEM;
    }
    let maximised = viewport.maximized.unwrap_or(false);
    let fullscreen = viewport.fullscreen.unwrap_or(false);
    let square = maximised || fullscreen;
    Chrome {
        leading_inset: 0.0,
        controls: !fullscreen,
        drags: !fullscreen,
        maximised,
        corner: if square { 0.0 } else { radius },
        resizes: !square,
    }
}

/// [`chrome`] for the window `ctx` draws, its corners at the window radius.
pub fn chrome_in(ctx: &egui::Context, startup: Startup) -> Chrome {
    use crate::theme::TokensExt as _;
    let radius = ctx.tokens().radius.window;
    ctx.input(|i| chrome(startup, i.viewport(), radius))
}

/// The window's options before it is created: no server-side decoration and a
/// transparent surface (for the round corners) unless the system title bar is in force.
pub fn viewport(startup: Startup, builder: ViewportBuilder) -> ViewportBuilder {
    if startup.system_title_bar() {
        return builder;
    }
    builder.with_decorations(false).with_transparent(true)
}
