//! The tile picker: a short set of exclusive choices, each shown as a small drawing of
//! what it does (prototype `props-*` variants B
//! and C): the Via pattern, the tuning shape, the corner style.
//!
//! The segmented control's recipe with a drawing in each segment: a filled track at the
//! control radius, segments 2 px inside it, the chosen one on the accent's subtle fill
//! with an accent hairline ring. The chosen drawing is in primary ink, the others muted.
//! With captions, each name sits under its drawing; without, the name is the tooltip.
//!
//! To assistive technology each tile is a radio button named by its choice.

use egui::{Align2, Color32, Painter, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, Widget};
use egui::{WidgetInfo, pos2, vec2};

use super::paint::{self, State};
use super::picture_tile::TileInk;
use super::tooltip::Tooltip as _;
use crate::theme::TokensExt as _;

/// How far inside the track its tiles sit.
const INSET: f32 = 2.0;
/// The drawing's height at least and at most.
const ART_MIN: f32 = 18.0;
const ART_MAX: f32 = 30.0;
/// The drawing's height as a share of a tile's width.
const ART_SHARE: f32 = 0.62;
/// Room above and below the drawing inside a tile.
const ART_PAD: f32 = 3.0;

/// Draws a choice in `rect`, in the inks given.
pub type TilePaint = fn(&Painter, Rect, &TileInk);

/// A tile picker over `options` (value, name, drawing), showing and setting `value`.
pub fn tile_picker<'a, T: PartialEq + Clone, S: AsRef<str>>(
    value: &'a mut T,
    options: &'a [(T, S, TilePaint)],
) -> TilePicker<'a, T, S> {
    TilePicker {
        value,
        options,
        width: None,
        captions: false,
        state: State::Live,
    }
}

#[must_use = "add it with ui.add"]
pub struct TilePicker<'a, T, S> {
    value: &'a mut T,
    options: &'a [(T, S, TilePaint)],
    width: Option<f32>,
    captions: bool,
    state: State,
}

impl<T, S> TilePicker<'_, T, S> {
    /// The track's width; all there is when not given.
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Writes each choice's name under its drawing.
    pub fn captions(mut self, captions: bool) -> Self {
        self.captions = captions;
        self
    }

    /// Forces a state for the gallery: hover and press show on the tile after the chosen
    /// one, focus on the chosen one.
    pub fn forced(mut self, state: State) -> Self {
        self.state = state;
        self
    }
}

impl<T: PartialEq + Clone, S: AsRef<str>> Widget for TilePicker<'_, T, S> {
    fn ui(self, ui: &mut Ui) -> Response {
        let t = ui.tokens();
        paint::stated(ui, self.state, |ui| {
            let c = &t.color;
            let count = self.options.len().max(1);
            let w = self.width.unwrap_or_else(|| ui.available_width());
            let segment = (w - 2.0 * INSET) / count as f32;
            let art = (segment * ART_SHARE).clamp(ART_MIN, ART_MAX);
            let caption = if self.captions { t.ty.small.line } else { 0.0 };
            let size = vec2(w, art + caption + 2.0 * (INSET + ART_PAD));
            let (rect, mut response) = ui.allocate_exact_size(size, Sense::hover());
            let chosen = self.options.iter().position(|(v, _, _)| v == self.value);
            let enabled = ui.is_enabled();
            let visible = ui.is_rect_visible(rect);
            if visible {
                ui.painter()
                    .rect_filled(rect, t.radius.control, c.fill.control);
            }
            let radius = t.radius.control - INSET;
            let mut picked = None;
            for (i, (value, name, draw)) in self.options.iter().enumerate() {
                let name = name.as_ref();
                let left = rect.left() + INSET + segment * i as f32;
                let at = Rect::from_min_max(
                    pos2(left, rect.top() + INSET),
                    pos2(left + segment, rect.bottom() - INSET),
                );
                let on = chosen == Some(i);
                let mut part = ui.interact(at, response.id.with(i), Sense::click());
                if !self.captions {
                    part = part.tooltip(name);
                }
                part.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, on, name));
                if part.clicked() && !on {
                    picked = Some(value.clone());
                }
                if !visible {
                    continue;
                }
                let forced = match self.state {
                    State::Live => State::Live,
                    State::Hover | State::Press
                        if Some(i) == chosen.map(|chosen| (chosen + 1) % count) =>
                    {
                        self.state
                    }
                    State::Focus if on => State::Focus,
                    _ => State::Rest,
                };
                let s = paint::seen(&part, forced);
                let under = if on {
                    c.accent.subtle
                } else {
                    Color32::TRANSPARENT
                };
                let fill = paint::state_fill(&t, under, s);
                let p = ui.painter();
                p.rect_filled(at, radius, fill);
                if on {
                    let ring = Stroke::new(t.stroke.hairline, c.accent.solid);
                    p.rect_stroke(at, radius, ring, StrokeKind::Inside);
                }
                let ink = if on { c.text.primary } else { c.text.muted };
                let mut inks = TileInk::of(&t, if on { c.accent.subtle } else { c.fill.control });
                inks.pad = ink;
                inks.fan = ink;
                let box_ = Rect::from_center_size(
                    pos2(at.center().x, at.top() + ART_PAD + art / 2.0),
                    vec2((segment - 2.0 * ART_PAD).min(art * 1.6), art),
                );
                draw(p, box_, &inks);
                if self.captions {
                    let bottom = at.with_min_y(at.bottom() - caption - ART_PAD / 2.0);
                    paint::text_in(ui, bottom, Align2::CENTER_CENTER, &t.ty.small, name, ink);
                }
                if s.focus {
                    ui.painter().rect_stroke(
                        at,
                        radius,
                        Stroke::new(t.stroke.focus_ring, c.stroke.focus_ring),
                        StrokeKind::Outside,
                    );
                }
            }
            if let Some(value) = picked {
                *self.value = value;
                response.mark_changed();
            }
            response
        })
    }
}
