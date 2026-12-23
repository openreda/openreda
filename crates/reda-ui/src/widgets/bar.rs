//! Bars of Icon buttons: the
//! Active Bar and a Tool's bar float over the canvas in a [`bar_frame`], holding 20 px
//! Icon buttons of the control height [`BAR_GAP`] apart; the Title bar's quick strip is
//! the same row on the base.
//!
//! ```ignore
//! let t = ui.tokens();
//! widgets::bar_frame(&t).show(ui, |ui| {
//!     widgets::bar_row(ui, |ui| {
//!         ui.add(widgets::icon_button("wire").bar().on(active));
//!         widgets::bar_separator(ui);
//!         ui.add(widgets::glyph_button(widgets::Glyph::Funnel));
//!     });
//! });
//! ```

use egui::{Frame, InnerResponse, Role, Sense, Stroke, Ui, vec2};

use crate::a11y;

use crate::theme::{Tokens, TokensExt as _};

/// Between the buttons of a bar.
pub const BAR_GAP: f32 = 2.0;
/// The width a bar separator takes.
pub const BAR_SEPARATOR: f32 = 7.0;

/// The floating surface a bar on the canvas sits in: the [`super::floating_frame`], so
/// every bar over the canvas has one margin and one radius.
pub fn bar_frame(t: &Tokens) -> Frame {
    super::floating_frame(t)
}

/// What a [`bar_frame`] adds on each side of its row: the `menu` padding and the rim.
pub fn bar_frame_inset(t: &Tokens) -> f32 {
    t.space.menu + t.stroke.hairline
}

/// The side of a bar's Icon button: the control height.
pub fn bar_button_side(t: &Tokens) -> f32 {
    t.control_height()
}

/// A row of bar items, [`BAR_GAP`] apart.
pub fn bar_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = BAR_GAP;
        add(ui)
    })
}

/// A thin vertical hairline between groups of bar buttons, as tall as they are.
pub fn bar_separator(ui: &mut Ui) {
    let height = bar_button_side(&ui.tokens());
    bar_separator_sized(ui, height);
}

/// [`bar_separator`] beside buttons `height` points tall (the quick strip's).
pub fn bar_separator_sized(ui: &mut Ui, height: f32) {
    let t = ui.tokens();
    let (rect, _) = ui.allocate_exact_size(vec2(BAR_SEPARATOR, height), Sense::hover());
    let stroke = Stroke::new(t.stroke.hairline, t.color.stroke.hairline);
    let x = rect.center().x.round() + stroke.width / 2.0;
    let y = rect.y_range().shrink(height * 0.15);
    ui.painter().vline(x, y, stroke);
}

/// Between the two tiers of a routing Tool's bar and their hairline.
const TIER_GAP: f32 = 2.0;
/// Between a note's warning mark and its text.
const NOTE_MARK_GAP: f32 = 4.0;

/// A bar of two tiers (the Routing Bar): `upper` (the readout strip)
/// over a hairline as wide as the wider tier, over `lower` (the mode row).
pub fn bar_tiers<A, B>(
    ui: &mut Ui,
    upper: impl FnOnce(&mut Ui) -> A,
    lower: impl FnOnce(&mut Ui) -> B,
) -> (A, B) {
    let t = ui.tokens();
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = TIER_GAP;
        let a = upper(ui);
        let (rule, _) = ui.allocate_exact_size(vec2(0.0, 1.0), Sense::hover());
        let b = lower(ui);
        let line = Stroke::new(t.stroke.hairline, t.color.stroke.hairline);
        let across = ui.min_rect().x_range();
        ui.painter()
            .hline(across, rule.center().y.round() + 0.5, line);
        (a, b)
    })
    .inner
}

/// The one line of a Tool's note above its bar, with a warning mark when it warns (a
/// fallback's reason). A line of text: no taller than the text.
pub fn bar_note(ui: &mut Ui, text: &str, warning: bool) {
    let t = ui.tokens();
    ui.spacing_mut().interact_size.y = 0.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = NOTE_MARK_GAP;
        if warning {
            ui.add(super::status_mark(super::Status::Warning));
        }
        let response = ui.label(t.ty.body.rich(text).color(t.color.text.primary));
        a11y::name(&response, Role::Label, true, text, None, None);
    });
}
