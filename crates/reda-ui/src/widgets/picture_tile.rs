//! A picture tile: one choice of a drawn picker, a small diagram of what the choice does
//! with its name under it (the prototype's "Form +
//! thumbnails"). A row of tiles picks one; the one picked has the accent fill and ring.
//!
//! - **Picked:** the accent's subtle fill and an accent ring; its name in primary ink.
//! - **Auto:** not picked by the user but by an automatic choice: a thin accent ring.
//! - **Refused:** cannot be picked: no fill, a ring and its name in the error colour. It
//!   only answers hover, so its tooltip can say why.
//!
//! To assistive technology a tile is a radio button named by its label (or by `name`
//! when the tile shows none), checked when picked and disabled when refused.

use egui::{
    Align2, Color32, Painter, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2,
};

use crate::theme::{Tokens, TokensExt as _};

/// How a tile stands among its siblings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TilePick {
    No,
    /// The chosen one.
    Yes,
    /// Not chosen by the user: what an automatic choice picked.
    Auto,
    /// Cannot be chosen.
    Refused,
}

/// The colours and line widths a tile's diagram is drawn in.
pub struct TileInk {
    /// Pads and other fixed parts.
    pub pad: Color32,
    /// A body's outline.
    pub body: Color32,
    /// What the choice adds.
    pub fan: Color32,
    /// Guides and background lines.
    pub faint: Color32,
    /// The colour under the diagram, for holes.
    pub hole: Color32,
    /// What a refused choice adds.
    pub error: Color32,
    /// A thin line.
    pub line: f32,
    /// A heavy line.
    pub bold: f32,
    /// The corner of a small rectangle.
    pub corner: f32,
}

impl TileInk {
    /// The ink on a tile filled with `on`.
    pub fn of(t: &Tokens, on: Color32) -> TileInk {
        TileInk {
            pad: t.color.text.muted,
            body: t.color.stroke.strong,
            fan: t.color.accent.text,
            faint: t.color.stroke.hairline,
            hole: on,
            error: t.color.error.text,
            line: t.stroke.hairline.max(1.0),
            bold: t.stroke.accent_line.max(2.0),
            corner: t.radius.mark.min(1.0),
        }
    }
}

/// The inset of a tile's diagram: less on a small tile.
fn inset(size: Vec2, t: &Tokens) -> f32 {
    if size.x < 40.0 {
        t.space.gap / 2.0
    } else {
        t.space.gap
    }
}

/// A tile `size` big: `paint` draws the diagram in the rect left above the label.
pub fn picture_tile(
    ui: &mut Ui,
    size: Vec2,
    pick: TilePick,
    label: Option<&str>,
    name: &str,
    paint: impl FnOnce(&Painter, Rect, &TileInk),
) -> Response {
    let t = ui.tokens();
    let sense = if pick == TilePick::Refused {
        Sense::hover()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let enabled = ui.is_enabled() && pick != TilePick::Refused;
    let name = label.unwrap_or(name).to_owned();
    response.widget_info(|| {
        WidgetInfo::selected(
            egui::Role::RadioButton,
            enabled,
            pick == TilePick::Yes,
            &name,
        )
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let c = &t.color;
    let hovered = response.hovered() && pick != TilePick::Refused;
    let fill = match pick {
        TilePick::Yes => c.accent.subtle,
        _ if hovered => c.fill.hover,
        TilePick::Refused => Color32::TRANSPARENT,
        _ => c.fill.control,
    };
    let p = ui.painter();
    p.rect_filled(rect, t.radius.control, fill);
    let ring = match pick {
        TilePick::Yes => Some(Stroke::new(t.stroke.accent_line, c.accent.solid)),
        TilePick::Auto => Some(Stroke::new(t.stroke.hairline, c.accent.text)),
        TilePick::Refused => Some(Stroke::new(t.stroke.hairline, c.error.text)),
        TilePick::No => None,
    };
    if let Some(ring) = ring {
        p.rect_stroke(rect, t.radius.control, ring, StrokeKind::Inside);
    }
    let on = if fill == Color32::TRANSPARENT {
        c.surface.base
    } else {
        fill
    };
    let ink = TileInk::of(&t, on);
    let mut art = rect.shrink(inset(size, &t));
    if let Some(label) = label {
        art.max.y -= t.ty.small.line;
        let color = match pick {
            TilePick::Yes => c.text.primary,
            TilePick::Refused => c.error.text,
            _ => c.text.muted,
        };
        p.text(
            pos2(rect.center().x, rect.bottom() - t.space.gap / 2.0),
            Align2::CENTER_BOTTOM,
            label,
            t.ty.small.font_id(),
            color,
        );
    }
    paint(p, art, &ink);
    response
}

/// A picture on a tile, beside a control it illustrates: the control names it, so the
/// picture itself is hidden from assistive technology and takes no input.
pub fn picture(ui: &mut Ui, size: Vec2, paint: impl FnOnce(&Painter, Rect, &TileInk)) -> Response {
    let t = ui.tokens();
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let fill = t.color.fill.control;
        ui.painter().rect_filled(rect, t.radius.control, fill);
        let ink = TileInk::of(&t, fill);
        paint(ui.painter(), rect.shrink(inset(size, &t)), &ink);
    }
    response
}

/// The gap between the tiles of a row.
pub const TILE_GAP: f32 = 4.0;

/// A row of tiles, [`TILE_GAP`] apart.
pub fn tile_row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = TILE_GAP;
        add(ui)
    })
    .inner
}

/// The size of each of `count` tiles `height` tall that fill `width` in a [`tile_row`].
pub fn tile_size(width: f32, count: usize, height: f32) -> Vec2 {
    let gaps = TILE_GAP * (count.max(1) - 1) as f32;
    Vec2::new(((width - gaps) / count.max(1) as f32).floor(), height)
}
