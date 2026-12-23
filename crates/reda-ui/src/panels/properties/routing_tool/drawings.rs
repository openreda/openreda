//! The routing Tools' small drawings in Properties (prototype `props-*`, variants B and C):
//! a cross-section of the Tracks being routed with their width and spacing marked, and the
//! Via patterns as tiles. Not to scale where that would hide a gap: the Tracks share the
//! width by their own sizes, and the marks say the figures.

use egui::{Align2, Painter, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};

use crate::theme::{Tokens, TokensExt as _};
use crate::widgets::TileInk;

/// The cross-section's height.
pub const SECTION_HEIGHT: f32 = 62.0;
/// Room on each side of the Tracks.
const SIDE: f32 = 12.0;
/// The largest scale, in points per millimetre, so a lone narrow pair is not drawn huge.
const MAX_SCALE: f64 = 260.0;
/// A dimension line's end ticks, from the line.
const TICK: f32 = 3.0;

/// One Track of a cross-section: its width in mm, and whether the gap after it is a
/// pair's own gap rather than the spacing to the next Track.
#[derive(Clone, Copy, Debug)]
pub struct XTrack {
    pub width: f64,
    pub pair_with_next: bool,
}

/// What the marks of a cross-section say: the first Track's width, the first spacing and
/// the first pair gap. Empty marks are left out.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    pub width: String,
    pub spacing: String,
    pub gap: String,
}

/// Tracks side by side over their Reference Layer, `SECTION_HEIGHT` tall across the `Ui`,
/// on the well's fill with `well`. `spacing` and `gap` are in mm.
pub fn cross_section(
    ui: &mut Ui,
    well: bool,
    tracks: &[XTrack],
    spacing: f64,
    gap: f64,
    marks: &Marks,
) {
    let t = ui.tokens();
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), SECTION_HEIGHT), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter();
    if well {
        p.rect_filled(rect, t.radius.control, t.color.surface.well);
    }
    let r = rect.shrink(t.space.gap / 2.0);
    let copper = t.color.icon.copper;
    let between = |k: &XTrack| if k.pair_with_next { gap } else { spacing };
    let total: f64 = tracks.iter().map(|k| k.width).sum::<f64>()
        + tracks
            .iter()
            .take(tracks.len().saturating_sub(1))
            .map(between)
            .sum::<f64>();
    let room = (r.width() - 2.0 * SIDE) as f64;
    let scale = (room / total.max(1e-3)).min(MAX_SCALE) as f32;
    let small = t.ty.small.line;
    let top = r.top() + small + 2.0 * TICK;
    let h = (r.height() - 2.0 * small - 4.0 * TICK - t.stroke.accent_line).clamp(8.0, 16.0);
    let mut x = r.center().x - total as f32 * scale / 2.0;
    let (mut width_done, mut spacing_done, mut gap_done) = (false, false, false);
    for (i, k) in tracks.iter().enumerate() {
        let w = k.width as f32 * scale;
        let body = Rect::from_min_size(pos2(x, top), vec2(w, h));
        p.rect_filled(body, t.radius.mark, copper);
        if !width_done && !marks.width.is_empty() {
            dimension(p, &t, top - TICK - 2.0, x, x + w, &marks.width, false);
            width_done = true;
        }
        x += w;
        if i + 1 == tracks.len() {
            break;
        }
        let (tag, done) = if k.pair_with_next {
            (&marks.gap, &mut gap_done)
        } else {
            (&marks.spacing, &mut spacing_done)
        };
        let s = between(k) as f32 * scale;
        if !*done && !tag.is_empty() {
            dimension(p, &t, top + h + TICK + 2.0, x, x + s, tag, true);
            *done = true;
        }
        x += s;
    }
    // The dielectric's face and the Reference Layer under it.
    let across = r.left() + t.space.gap / 2.0..=r.right() - t.space.gap / 2.0;
    p.hline(
        across.clone(),
        top + h,
        Stroke::new(t.stroke.hairline, t.color.stroke.strong),
    );
    p.hline(
        across,
        r.bottom() - t.stroke.accent_line,
        Stroke::new(t.stroke.accent_line, t.color.stroke.strong),
    );
}

/// A horizontal dimension from `x0` to `x1` at `y`, its tag over it (or under, `below`).
fn dimension(p: &Painter, t: &Tokens, y: f32, x0: f32, x1: f32, tag: &str, below: bool) {
    let ink = t.color.accent.text;
    let s = Stroke::new(t.stroke.hairline, ink);
    p.hline(x0..=x1, y, s);
    p.vline(x0, y - TICK..=y + TICK, s);
    p.vline(x1, y - TICK..=y + TICK, s);
    let mid = pos2((x0 + x1) / 2.0, y);
    let font = t.ty.small.font_id();
    if below {
        p.text(mid + vec2(0.0, TICK), Align2::CENTER_TOP, tag, font, ink);
    } else {
        p.text(
            mid - vec2(0.0, TICK / 2.0),
            Align2::CENTER_BOTTOM,
            tag,
            font,
            ink,
        );
    }
}

/// How a tile's Vias lie along the Tracks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rows {
    /// One row across.
    Across,
    /// Every other Via ahead, the first among them.
    Staggered,
    /// A row leaning left going ahead: the left Track's Via furthest.
    Left,
    /// A row leaning right going ahead: the right Track's Via furthest.
    Right,
}

/// `n` Tracks running up the tile, each through a Via set out by `rows`. Below a Via the
/// Track is drawn on its first Layer, above it dashed on the next.
fn vias(p: &Painter, r: Rect, ink: &TileInk, n: usize, rows: Rows) {
    let pitch = r.width() / n as f32;
    let radius = (pitch * 0.3).min(r.height() * 0.16).max(2.0);
    let (ahead, behind) = (r.top() + r.height() * 0.3, r.top() + r.height() * 0.7);
    let line = Stroke::new(ink.line.max(1.5), ink.fan);
    for i in 0..n {
        let x = r.left() + pitch * (i as f32 + 0.5);
        let s = if n > 1 {
            i as f32 / (n - 1) as f32
        } else {
            0.5
        };
        let y = match (rows, i % 2) {
            (Rows::Across, _) => r.center().y,
            (Rows::Staggered, 0) => ahead,
            (Rows::Staggered, _) => behind,
            (Rows::Left, _) => ahead + (behind - ahead) * s,
            (Rows::Right, _) => behind + (ahead - behind) * s,
        };
        p.line_segment([pos2(x, r.bottom()), pos2(x, y)], line);
        p.extend(Shape::dashed_line(
            &[pos2(x, y), pos2(x, r.top())],
            line,
            radius,
            radius * 0.75,
        ));
        p.circle(pos2(x, y), radius, ink.hole, line);
    }
}

/// The pair's two Vias across its direction.
pub fn pair_side_by_side(p: &Painter, r: Rect, ink: &TileInk) {
    vias(p, r, ink, 2, Rows::Across);
}

/// The pair's two Vias, one ahead of the other.
pub fn pair_staggered(p: &Painter, r: Rect, ink: &TileInk) {
    vias(p, r, ink, 2, Rows::Staggered);
}

/// A Bundle's four Vias in a row across it.
pub fn bundle_side_by_side(p: &Painter, r: Rect, ink: &TileInk) {
    vias(p, r, ink, 4, Rows::Across);
}

/// A Bundle's four Vias, every other one ahead.
pub fn bundle_staggered(p: &Painter, r: Rect, ink: &TileInk) {
    vias(p, r, ink, 4, Rows::Staggered);
}

/// A Bundle's four Vias in a row leaning left going ahead.
pub fn bundle_diagonal_left(p: &Painter, r: Rect, ink: &TileInk) {
    vias(p, r, ink, 4, Rows::Left);
}

/// A Bundle's four Vias in a row leaning right going ahead.
pub fn bundle_diagonal_right(p: &Painter, r: Rect, ink: &TileInk) {
    vias(p, r, ink, 4, Rows::Right);
}
