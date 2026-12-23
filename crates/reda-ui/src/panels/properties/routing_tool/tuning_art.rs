//! The Tuning Tool's drawings in Properties (prototype `props-tool-tuning`, variants B and
//! C): the chosen shape with its settings tagged on it (A amplitude, a its minimum, S
//! space or the radius, M miter; W tooth width, H height, α angle, J joint), following
//! the fields; and the shape and corner style tiles. Not to scale where that would hide a
//! fold: the tags say the figures.

use egui::{Align2, Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use reda_engine::model::{CornerStyle, TuningSettings};

use crate::theme::{Tokens, TokensExt as _};
use crate::widgets::TileInk;

/// The drawing's height in the card and in the Shape tab.
pub const HEIGHT: f32 = 104.0;

/// What the drawing follows, in mm, degrees and percent.
#[derive(Clone, Copy, Debug)]
struct Art {
    /// 0 accordion, 1 trombone, 2 sawtooth.
    shape: usize,
    corner_style: CornerStyle,
    amplitude: f64,
    amplitude_min: f64,
    /// `space`, or a sawtooth's `tooth_width`.
    space: f64,
    miter: f64,
    angle: f64,
    joint: f64,
    single_side: bool,
}

impl Art {
    fn of(settings: &TuningSettings) -> Art {
        let mm = |n: reda_engine::model::geom::Nm| n.0 as f64 / 1e6;
        match settings {
            TuningSettings::Accordion(s) => Art {
                shape: 0,
                corner_style: s.corner_style,
                amplitude: mm(s.amplitude.max),
                amplitude_min: mm(s.amplitude.min),
                space: mm(s.space),
                miter: f64::from(s.miter),
                angle: 0.0,
                joint: 0.0,
                single_side: s.single_side,
            },
            TuningSettings::Trombone(s) => Art {
                shape: 1,
                corner_style: s.corner_style,
                amplitude: 2.0,
                amplitude_min: 0.5,
                space: mm(s.space),
                miter: f64::from(s.miter),
                angle: 0.0,
                joint: 0.0,
                single_side: s.single_side,
            },
            TuningSettings::Sawtooth(s) => Art {
                shape: 2,
                corner_style: CornerStyle::Mitered,
                amplitude: mm(s.height.max),
                amplitude_min: mm(s.height.min),
                space: mm(s.tooth_width),
                miter: 0.0,
                angle: s.angle.0 as f64 / 1000.0,
                joint: mm(s.min_joint),
                single_side: s.single_side,
            },
        }
    }
}

/// The chosen shape with its settings tagged on it, across the `Ui`, on the well's fill
/// with `well`.
pub fn drawing(ui: &mut Ui, settings: &TuningSettings, well: bool) {
    let t = ui.tokens();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter();
    if well {
        p.rect_filled(rect, t.radius.control, t.color.surface.well);
    }
    let r = rect.shrink2(vec2(6.0 + t.space.gap / 2.0, 4.0 + t.space.gap / 2.0));
    paint(p, r, Some(&t), t.color.icon.copper, &Art::of(settings));
}

fn line(p: &Painter, points: Vec<Pos2>, width: f32, ink: Color32) {
    p.add(Shape::line(points, Stroke::new(width, ink)));
}

/// Cuts each corner of an orthogonal path by `cut` along both legs, joining the cuts
/// with a straight chamfer or, with `round`, a curve.
fn soften(points: &[Pos2], cut: f32, round: bool) -> Vec<Pos2> {
    if cut <= 0.0 || points.len() < 3 {
        return points.to_vec();
    }
    let mut out = vec![points[0]];
    for i in 1..points.len() - 1 {
        let (a, b, c) = (points[i - 1], points[i], points[i + 1]);
        let (into, away) = (b - a, c - b);
        let d1 = cut.min(into.length() / 2.0);
        let d2 = cut.min(away.length() / 2.0);
        let from = b - into.normalized() * d1;
        let to = b + away.normalized() * d2;
        out.push(from);
        if round {
            for k in 1..6 {
                let s = k as f32 / 6.0;
                out.push(from.lerp(b, s).lerp(b.lerp(to, s), s));
            }
        }
        out.push(to);
    }
    out.push(*points.last().unwrap_or(&points[0]));
    out
}

fn tag(p: &Painter, t: &Tokens, at: Pos2, align: Align2, text: &str) {
    p.text(at, align, text, t.ty.small.font_id(), t.color.accent.text);
}

/// A horizontal dimension from `x0` to `x1` at `y`, its tag over the middle (or under).
fn dim_h(p: &Painter, t: &Tokens, y: f32, x0: f32, x1: f32, text: &str, below: bool) {
    let s = Stroke::new(t.stroke.hairline, t.color.accent.text);
    p.hline(x0..=x1, y, s);
    p.vline(x0, y - 3.0..=y + 3.0, s);
    p.vline(x1, y - 3.0..=y + 3.0, s);
    let mid = pos2((x0 + x1) / 2.0, y);
    if below {
        tag(p, t, mid + vec2(0.0, 3.0), Align2::CENTER_TOP, text);
    } else {
        tag(p, t, mid - vec2(0.0, 2.0), Align2::CENTER_BOTTOM, text);
    }
}

/// A vertical dimension from `y0` to `y1` at `x`, its tag to the left (or right).
fn dim_v(p: &Painter, t: &Tokens, x: f32, y0: f32, y1: f32, text: &str, right: bool) {
    let s = Stroke::new(t.stroke.hairline, t.color.accent.text);
    p.vline(x, y0..=y1, s);
    p.hline(x - 3.0..=x + 3.0, y0, s);
    p.hline(x - 3.0..=x + 3.0, y1, s);
    let mid = pos2(x, (y0 + y1) / 2.0);
    if right {
        tag(p, t, mid + vec2(5.0, 0.0), Align2::LEFT_CENTER, text);
    } else {
        tag(p, t, mid - vec2(5.0, 0.0), Align2::RIGHT_CENTER, text);
    }
}

fn accordion_path(r: Rect, y: f32, a: f32, s: f32, single: bool, folds: usize) -> Vec<Pos2> {
    let lead = (r.width() - s * (folds as f32 * 2.0 - 1.0)).max(8.0) / 2.0;
    let mut x = r.left() + lead;
    let mut pts = vec![pos2(r.left(), y), pos2(x, y)];
    for _ in 0..folds {
        let low = if single { y } else { y + a };
        pts.push(pos2(x, y - a));
        pts.push(pos2(x + s, y - a));
        pts.push(pos2(x + s, low));
        pts.push(pos2(x + 2.0 * s, if single { y } else { low }));
        x += 2.0 * s;
    }
    if !single {
        pts.push(pos2(x, y));
    }
    pts.push(pos2(r.right(), y));
    pts
}

/// How far a corner is cut, from the corner style and the miter.
fn cut(k: &Art, pitch: f32) -> f32 {
    match k.corner_style {
        CornerStyle::Rounded => pitch / 2.0,
        _ => pitch / 2.0 * (k.miter as f32 / 100.0).clamp(0.0, 1.0),
    }
}

/// A pattern in `r`: the route, the folds and, given the tokens, the settings as tagged
/// dimensions over the route dashed where it ran straight.
fn paint(p: &Painter, r: Rect, marked: Option<&Tokens>, ink: Color32, k: &Art) {
    let marks = marked.is_some();
    let y = r.center().y
        + if k.single_side {
            r.height() * 0.22
        } else {
            0.0
        };
    let reach = if k.single_side {
        r.height() * 0.62
    } else {
        r.height() / 2.0 - if marks { 4.0 } else { 2.0 }
    };
    let width = if marks { 2.0 } else { 1.5 };
    let round = k.corner_style != CornerStyle::Mitered;
    let rounded = k.corner_style == CornerStyle::Rounded;
    if let Some(t) = marked {
        let guide = Stroke::new(t.stroke.hairline, t.color.stroke.strong);
        p.extend(Shape::dashed_line(
            &[pos2(r.left(), y), pos2(r.right(), y)],
            guide,
            3.0,
            3.0,
        ));
    }
    match k.shape {
        0 => {
            let unit = reach / k.amplitude.clamp(0.5, 6.0) as f32 * if marks { 0.92 } else { 1.0 };
            let a = (k.amplitude as f32 * unit).clamp(6.0, reach);
            let s = if marks {
                (k.space as f32 * unit).clamp(4.0, r.width() / 5.0)
            } else {
                r.width() / 7.0
            };
            let lead = if marks { 30.0 } else { 6.0 };
            let most = if marks { 3 } else { 2 };
            let folds = (((r.width() - lead) / (2.0 * s)) as usize).clamp(1, most);
            let raw = accordion_path(r, y, a, s, k.single_side, folds);
            line(p, soften(&raw, cut(k, s), round), width, ink);
            let Some(t) = marked else { return };
            let x0 = raw[2].x;
            dim_v(p, t, x0 - 9.0, y - a, y, "A", false);
            let amin = (k.amplitude_min as f32 * unit).clamp(3.0, a);
            let last = raw[raw.len() - 2].x;
            dim_v(p, t, last + 9.0, y - amin, y, "a", true);
            dim_h(p, t, y - a - 5.0, x0, x0 + s, "S", false);
            if !rounded && cut(k, s) > 1.0 {
                let corner = raw[3];
                let at = corner + vec2(4.0, if k.single_side { -9.0 } else { 4.0 });
                tag(p, t, at, Align2::LEFT_TOP, "M");
            }
        }
        1 => {
            let s = (k.space as f32 * 14.0).clamp(6.0, reach * 0.8);
            let (l, rr) = (r.left() + r.width() * 0.16, r.right() - r.width() * 0.16);
            let back = if k.single_side { y - s } else { y + s };
            let mut raw = vec![
                pos2(r.left(), y),
                pos2(rr, y),
                pos2(rr, y - s),
                pos2(l, y - s),
                pos2(l, back),
                pos2(rr + 8.0, back),
            ];
            let end = raw[raw.len() - 1];
            raw.push(pos2(end.x, y));
            raw.push(pos2(r.right(), y));
            line(p, soften(&raw, cut(k, s), round), width, ink);
            let Some(t) = marked else { return };
            dim_v(p, t, l - 9.0, y - s, y, "S", false);
            if !rounded && cut(k, s) > 1.0 {
                tag(p, t, pos2(rr + 4.0, y - s - 2.0), Align2::LEFT_BOTTOM, "M");
            }
            // The outline it fills: a trombone's extent.
            let outline = Rect::from_min_max(
                pos2(l - 3.0, y - s - 4.0),
                pos2(rr + 12.0, back.max(y) + 4.0),
            );
            p.extend(Shape::dashed_line(
                &[
                    outline.left_top(),
                    outline.right_top(),
                    outline.right_bottom(),
                    outline.left_bottom(),
                    outline.left_top(),
                ],
                Stroke::new(t.stroke.hairline, t.color.text.muted),
                2.0,
                3.0,
            ));
        }
        _ => {
            let unit = reach / k.amplitude.clamp(0.2, 3.0) as f32 * 0.7;
            let h = (k.amplitude as f32 * unit).clamp(5.0, reach);
            let (w, j) = if marks {
                (
                    (k.space as f32 * unit).clamp(6.0, r.width() / 4.0),
                    (k.joint as f32 * unit).clamp(3.0, r.width() / 6.0),
                )
            } else {
                (r.width() / 7.0, r.width() / 12.0)
            };
            let slope = if marks {
                h / (k.angle.clamp(20.0, 85.0) as f32).to_radians().tan()
            } else {
                h * 0.5
            };
            let tooth = w + 2.0 * slope + j;
            let teeth = (((r.width() - 8.0) / tooth) as usize).clamp(1, 3);
            let mut x = r.center().x - tooth * teeth as f32 / 2.0 + j / 2.0;
            let first = x;
            let mut pts = vec![pos2(r.left(), y), pos2(x, y)];
            for i in 0..teeth {
                let side = if k.single_side || i % 2 == 0 {
                    -1.0
                } else {
                    1.0
                };
                pts.push(pos2(x + slope, y + side * h));
                pts.push(pos2(x + slope + w, y + side * h));
                pts.push(pos2(x + 2.0 * slope + w, y));
                x += tooth;
                pts.push(pos2(x, y));
            }
            pts.push(pos2(r.right(), y));
            line(p, pts, width, ink);
            let Some(t) = marked else { return };
            dim_h(
                p,
                t,
                y - h - 5.0,
                first + slope,
                first + slope + w,
                "W",
                false,
            );
            dim_v(p, t, first - 7.0, y - h, y, "H", false);
            let joint = first + 2.0 * slope + w;
            dim_h(p, t, y + 6.0, joint, joint + j, "J", true);
            tag(p, t, pos2(first + 2.0, y - 2.0), Align2::LEFT_BOTTOM, "α");
        }
    }
}

fn thumb(p: &Painter, r: Rect, ink: &TileInk, shape: usize) {
    let k = Art {
        shape,
        corner_style: CornerStyle::Mitered,
        amplitude: 2.0,
        amplitude_min: 0.5,
        space: if shape == 2 { 0.5 } else { 0.9 },
        miter: 60.0,
        angle: 60.0,
        joint: 0.3,
        single_side: false,
    };
    paint(p, r.shrink2(vec2(0.0, 1.0)), None, ink.fan, &k);
}

pub fn shape_accordion(p: &Painter, r: Rect, ink: &TileInk) {
    thumb(p, r, ink, 0);
}

pub fn shape_trombone(p: &Painter, r: Rect, ink: &TileInk) {
    thumb(p, r, ink, 1);
}

pub fn shape_sawtooth(p: &Painter, r: Rect, ink: &TileInk) {
    thumb(p, r, ink, 2);
}

fn style_thumb(p: &Painter, r: Rect, ink: &TileInk, cut: f32, round: bool) {
    let r = r.shrink(2.0);
    let w = r.width().min(r.height() * 1.2);
    let l = r.center().x - w / 2.0;
    let raw = [
        pos2(l, r.bottom()),
        pos2(l, r.top()),
        pos2(l + w, r.top()),
        pos2(l + w, r.bottom()),
    ];
    line(p, soften(&raw, w * cut, round), 2.0, ink.fan);
}

pub fn style_mitered(p: &Painter, r: Rect, ink: &TileInk) {
    style_thumb(p, r, ink, 0.3, false);
}

pub fn style_mitered_arcs(p: &Painter, r: Rect, ink: &TileInk) {
    style_thumb(p, r, ink, 0.3, true);
}

pub fn style_rounded(p: &Painter, r: Rect, ink: &TileInk) {
    style_thumb(p, r, ink, 0.5, true);
}
