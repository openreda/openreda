//! The diagrams on the Fanout window's tiles, each a small drawing of what the choice
//! does (prototype scene `fanout-dialog`, variant A), and the mark each skip reason has
//! on the canvas and beside its count. Diagrams are drawn in a unit square, in the tile's
//! ink ([`TileInk`]).

use egui::{Painter, Pos2, Rect, Stroke, StrokeKind, Vec2, pos2, vec2};
use reda_engine::pcb::fanout::{BgaDirection, Direction, Reason, Style};

use crate::theme::Tokens;
use crate::widgets::TileInk;

/// A unit square centred in a rect.
struct Unit {
    min: Pos2,
    side: f32,
}

impl Unit {
    fn of(rect: Rect) -> Unit {
        let side = rect.width().min(rect.height());
        Unit {
            min: rect.center() - Vec2::splat(side / 2.0),
            side,
        }
    }

    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.min + vec2(x, y) * self.side
    }

    fn len(&self, v: f32) -> f32 {
        v * self.side
    }
}

fn via(p: &Painter, c: Pos2, r: f32, ink: &TileInk) {
    let r = r.max(2.0);
    p.circle_filled(c, r, ink.fan);
    p.circle_filled(c, (r * 0.42).max(0.8), ink.hole);
}

fn track(p: &Painter, a: Pos2, b: Pos2, u: &Unit, ink: &TileInk) {
    let width = u.len(0.028).max(ink.line);
    p.line_segment([a, b], Stroke::new(width, ink.fan));
}

fn rect_pad(p: &Painter, c: Pos2, size: Vec2, ink: &TileInk) {
    p.rect_filled(Rect::from_center_size(c, size), ink.corner, ink.pad);
}

/// +1 out, -1 in, for Pad `i` of a row of `len` going `direction`.
pub fn way(direction: Direction, i: usize, len: usize) -> f32 {
    let first_half = i < len.div_ceil(2);
    let out = match direction {
        Direction::Out => true,
        Direction::In => false,
        Direction::OutThenIn => first_half,
        Direction::InThenOut => !first_half,
        Direction::Alternating => i.is_multiple_of(2),
    };
    if out { 1.0 } else { -1.0 }
}

/// The diagonal a `bga` direction takes from a Pad in `quadrant` (each axis ±1, y down).
fn diagonal(direction: BgaDirection, quadrant: Vec2) -> Vec2 {
    match direction {
        BgaDirection::AwayFromCenter => quadrant,
        BgaDirection::TowardCenter => -quadrant,
        BgaDirection::NorthEast => vec2(1.0, -1.0),
        BgaDirection::SouthEast => vec2(1.0, 1.0),
        BgaDirection::SouthWest => vec2(-1.0, 1.0),
        BgaDirection::NorthWest => vec2(-1.0, -1.0),
    }
}

/// A style's tile.
pub fn style(style: Style) -> impl FnOnce(&Painter, Rect, &TileInk) {
    move |p, rect, ink| match style {
        Style::Auto => {
            let u = Unit::of(rect);
            // A grid above left, a row part below right: `auto` reads the Pad layout.
            for (i, j) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let c = u.at(0.14 + 0.2 * i as f32, 0.14 + 0.2 * j as f32);
                let v = c + Vec2::splat(u.len(0.1));
                track(p, c, v, &u, ink);
                p.circle_filled(c, u.len(0.05).max(1.5), ink.pad);
                via(p, v, u.len(0.045), ink);
            }
            p.line_segment(
                [u.at(0.9, 0.1), u.at(0.1, 0.9)],
                Stroke::new(ink.line, ink.faint),
            );
            let body = Rect::from_min_max(u.at(0.56, 0.62), u.at(0.92, 0.94));
            p.rect_stroke(
                body,
                ink.corner,
                Stroke::new(ink.line, ink.body),
                StrokeKind::Inside,
            );
            for (k, x) in [0.63_f32, 0.74, 0.85].into_iter().enumerate() {
                let c = u.at(x, 0.62);
                let v = u.at(x, if k % 2 == 0 { 0.44 } else { 0.78 });
                track(p, c, v, &u, ink);
                rect_pad(p, c, vec2(u.len(0.06), u.len(0.1)), ink);
                via(p, v, u.len(0.04), ink);
            }
        }
        Style::Rows => {
            let u = Unit::of(rect);
            let body = Rect::from_min_max(u.at(0.36, 0.12), u.at(0.64, 0.88));
            p.rect_stroke(
                body,
                ink.corner,
                Stroke::new(ink.line, ink.body),
                StrokeKind::Inside,
            );
            for y in [0.26_f32, 0.42, 0.58, 0.74] {
                for (x, vx) in [(0.33_f32, 0.1_f32), (0.67, 0.9)] {
                    track(p, u.at(x, y), u.at(vx, y), &u, ink);
                    rect_pad(p, u.at(x, y), vec2(u.len(0.14), u.len(0.08)), ink);
                    via(p, u.at(vx, y), u.len(0.05), ink);
                }
            }
        }
        Style::Bga => bga(BgaDirection::AwayFromCenter)(p, rect, ink),
        Style::UnderPad => {
            let u = Unit::of(rect);
            for y in [0.32_f32, 0.68] {
                for x in [0.2_f32, 0.5, 0.8] {
                    rect_pad(p, u.at(x, y), vec2(u.len(0.2), u.len(0.26)), ink);
                    via(p, u.at(x, y), u.len(0.065), ink);
                }
            }
        }
    }
}

/// A `rows` direction's tile: four Pads on the body's edge, each going out or in.
pub fn rows(direction: Direction) -> impl FnOnce(&Painter, Rect, &TileInk) {
    move |p, rect, ink| {
        let u = Unit::of(rect);
        // The body is below the row of Pads.
        let body = Rect::from_min_max(u.at(0.04, 0.5), u.at(0.96, 1.0));
        p.rect_filled(body, egui::CornerRadius::ZERO, ink.faint);
        p.line_segment(
            [u.at(0.04, 0.5), u.at(0.96, 0.5)],
            Stroke::new(ink.line, ink.body),
        );
        for i in 0..4 {
            let x = 0.2 + 0.2 * i as f32;
            let out = way(direction, i, 4) > 0.0;
            let v = u.at(x, if out { 0.14 } else { 0.84 });
            track(p, u.at(x, 0.5), v, &u, ink);
            rect_pad(p, u.at(x, 0.47), vec2(u.len(0.09), u.len(0.2)), ink);
            via(p, v, u.len(0.06), ink);
        }
    }
}

/// A `bga` direction's tile: a 4 × 4 grid, each Pad's dog-bone going that way.
pub fn bga(direction: BgaDirection) -> impl FnOnce(&Painter, Rect, &TileInk) {
    move |p, rect, ink| {
        let u = Unit::of(rect);
        if matches!(
            direction,
            BgaDirection::AwayFromCenter | BgaDirection::TowardCenter
        ) {
            let line = Stroke::new(ink.line, ink.faint);
            p.line_segment([u.at(0.5, 0.04), u.at(0.5, 0.96)], line);
            p.line_segment([u.at(0.04, 0.5), u.at(0.96, 0.5)], line);
        }
        for i in 0..4 {
            for j in 0..4 {
                let (x, y) = (0.17 + 0.22 * i as f32, 0.17 + 0.22 * j as f32);
                let quadrant = vec2(
                    if i < 2 { -1.0 } else { 1.0 },
                    if j < 2 { -1.0 } else { 1.0 },
                );
                let c = u.at(x, y);
                let v = c + diagonal(direction, quadrant) * u.len(0.11);
                track(p, c, v, &u, ink);
                via(p, v, u.len(0.04), ink);
                p.circle_filled(c, u.len(0.052).max(1.5), ink.pad);
            }
        }
    }
}

/// `stagger`: a row of Vias side by side, or every other one further out.
pub fn stagger(on: bool) -> impl FnOnce(&Painter, Rect, &TileInk) {
    move |p, rect, ink| {
        let u = Unit::of(rect);
        p.line_segment(
            [u.at(0.02, 0.86), u.at(0.98, 0.86)],
            Stroke::new(ink.line, ink.body),
        );
        for i in 0..5_u32 {
            let x = 0.14 + 0.18 * i as f32;
            let y = if on && !i.is_multiple_of(2) {
                0.16
            } else {
                0.44
            };
            track(p, u.at(x, 0.8), u.at(x, y), &u, ink);
            rect_pad(p, u.at(x, 0.8), vec2(u.len(0.08), u.len(0.2)), ink);
            via(p, u.at(x, y), u.len(0.085), ink);
        }
    }
}

/// The Pad-to-Via distance: as close as the rules allow, or further.
pub fn distance(minimum: bool) -> impl FnOnce(&Painter, Rect, &TileInk) {
    move |p, rect, ink| {
        let u = Unit::of(rect);
        let x = if minimum { 0.52 } else { 0.84 };
        track(p, u.at(0.2, 0.42), u.at(x, 0.42), &u, ink);
        rect_pad(p, u.at(0.2, 0.42), vec2(u.len(0.26), u.len(0.3)), ink);
        via(p, u.at(x, 0.42), u.len(0.1), ink);
        // The dimension from the end of the Pad to the Via.
        let line = Stroke::new(ink.line, ink.body);
        p.line_segment([u.at(0.33, 0.78), u.at(x, 0.78)], line);
        p.line_segment([u.at(0.33, 0.68), u.at(0.33, 0.88)], line);
        p.line_segment([u.at(x, 0.68), u.at(x, 0.88)], line);
    }
}

/// A 6 × 6 grid with its outer two rows left bare, or all fanned out.
pub fn outer_rows(skip: bool) -> impl FnOnce(&Painter, Rect, &TileInk) {
    move |p, rect, ink| {
        let u = Unit::of(rect);
        for i in 0..6 {
            for j in 0..6 {
                let c = u.at(0.125 + 0.15 * i as f32, 0.125 + 0.15 * j as f32);
                let ring = i.min(j).min(5 - i).min(5 - j);
                let r = u.len(0.045).max(1.5);
                if skip && ring < 2 {
                    p.circle_stroke(c, r, Stroke::new(ink.line, ink.pad));
                } else {
                    p.circle_filled(c, r + 0.5, ink.fan);
                }
            }
        }
    }
}

/// A Via Type as its span through the Stackup's `layers` copper Layers, from a Pad on
/// copper Layer `pad` (both counted from 0 at the top). `None` is the Track Tool's, per
/// Net: drawn from the Pad's Layer to the far side, with an ellipsis.
pub fn via_span(
    layers: usize,
    pad: usize,
    span: Option<(usize, usize)>,
) -> impl FnOnce(&Painter, Rect, &TileInk) {
    move |p, rect, ink| {
        let n = layers.max(2);
        let y = |i: usize| rect.top() + rect.height() * (0.1 + 0.8 * i as f32 / (n - 1) as f32);
        let x = |k: f32| rect.left() + rect.width() * k;
        for i in 0..n {
            let stroke = Stroke::new(ink.line, ink.faint);
            p.line_segment([pos2(x(0.06), y(i)), pos2(x(0.94), y(i))], stroke);
        }
        let far = if pad == 0 { n - 1 } else { 0 };
        let (from, to) = span.unwrap_or((pad.min(far), pad.max(far)));
        let starts = from == pad || to == pad;
        let color = if starts { ink.fan } else { ink.error };
        // The Pad on its Layer and its Track towards the Via.
        let thick = ink.bold + ink.line;
        p.line_segment(
            [pos2(x(0.14), y(pad)), pos2(x(0.36), y(pad))],
            Stroke::new(thick, ink.pad),
        );
        if starts {
            p.line_segment(
                [pos2(x(0.36), y(pad)), pos2(x(0.6), y(pad))],
                Stroke::new(ink.bold, color),
            );
        }
        let barrel = Stroke::new(thick, color);
        p.line_segment([pos2(x(0.66), y(from)), pos2(x(0.66), y(to))], barrel);
        for end in [from, to] {
            p.line_segment([pos2(x(0.54), y(end)), pos2(x(0.78), y(end))], barrel);
        }
        if span.is_none() {
            for k in 0..3 {
                let c = pos2(x(0.84 + 0.05 * k as f32), rect.center().y);
                p.circle_filled(c, ink.line, ink.pad);
            }
        }
    }
}

/// The mark of a skip reason round a Pad of radius `r` at `c`, the same on the canvas
/// and beside a count: a warning ring for no room, a cross for no Net, a ring for copper
/// attached, a bar for filtered out, and none for the outer rows (their Pads are dimmed).
pub fn reason_mark(p: &Painter, c: Pos2, r: f32, reason: Reason, ink: egui::Color32, t: &Tokens) {
    let thin = t.stroke.hairline.max(1.0);
    let heavy = t.stroke.accent_line.max(2.0);
    let cross = thin * 1.5;
    match reason {
        Reason::NoRoom => {
            p.circle_stroke(
                c,
                r + heavy + thin,
                Stroke::new(heavy, t.color.warning.solid),
            );
        }
        Reason::NoNet => {
            let d = Vec2::splat(r + thin);
            let stroke = Stroke::new(cross, ink);
            p.line_segment([c - d, c + d], stroke);
            p.line_segment([c + vec2(d.x, -d.y), c + vec2(-d.x, d.y)], stroke);
        }
        Reason::CopperAttached => {
            p.circle_stroke(c, r + heavy, Stroke::new(thin, ink));
        }
        Reason::FilteredOut => {
            let d = vec2(r + heavy, 0.0);
            p.line_segment([c - d, c + d], Stroke::new(cross, ink));
        }
        Reason::OuterRows => {}
    }
}

/// A reason's mark on a small Pad, as a legend entry's lead, centred at `c`.
pub fn reason_glyph(p: &Painter, c: Pos2, reason: Reason, t: &Tokens) {
    let r = t.ty.small.size / 3.5;
    let pad = match reason {
        Reason::OuterRows | Reason::FilteredOut => t.color.stroke.strong,
        _ => t.color.text.muted,
    };
    p.circle_filled(c, r, pad);
    reason_mark(p, c, r, reason, t.color.text.primary, t);
}
