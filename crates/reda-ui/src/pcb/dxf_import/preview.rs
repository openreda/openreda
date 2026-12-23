//! The import dialog's preview: what it draws ([`Scene`]), and drawing it fitted into a
//! rectangle on the board canvas's background.
//!
//! Each imported line, arc and text is drawn in the colour of its row's target, as the
//! board draws that Layer (a Layer the import adds takes the Mechanical colour, the Board
//! Outline row the Board Outline's). The board's own Board Outline and Board Cutouts are
//! drawn faintly behind, so a replaced outline shows under the new one. Each gap and
//! crossing of the Board Outline row is marked with a ring, a gap with its size.

use egui::{Color32, Pos2, Rect, Shape as Paint, Stroke, Ui, pos2};
use reda_engine::import_dxf::import::{DrawnText, LayerRow, Sketch};
use reda_engine::import_dxf::outline::{Problem, ProblemKind};
use reda_engine::model::geom::{Millideg, Nm, Point, Segment, Vertex, arc_centre};
use reda_engine::model::{GraphicShape, LayerKind, PcbDocument};
use reda_engine::render::{BoardColor, ColorKey};

use crate::shell::Shell;
use crate::theme::TokensExt as _;

/// Whose colour a stroke takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    /// The Board Outline row.
    BoardOutline,
    /// A board Layer, as the board draws it.
    Layer(BoardColor),
    /// The board's own outline and cutouts, faintly.
    Faint,
}

impl Ink {
    /// The ink of a row's target: the Board Outline's, or its Layer's (the Mechanical
    /// colour for a Layer the import adds).
    pub fn of(pcb: &PcbDocument, row: &LayerRow) -> Ink {
        if row.target == "board_outline" {
            return Ink::BoardOutline;
        }
        let layer = super::row_layer(row).and_then(|l| pcb.layers().layer(l));
        Ink::Layer(
            layer.map_or(BoardColor::layer(LayerKind::Mechanical, None), |l| {
                BoardColor::for_layer(pcb, l)
            }),
        )
    }
}

/// What the preview draws, in board nanometres.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    /// The board's own Board Outline and Board Cutouts, drawn faintly behind.
    pub faint: Vec<Segment>,
    /// Each imported line and arc, with its row's ink.
    pub strokes: Vec<(Ink, Segment)>,
    pub texts: Vec<(Ink, DrawnText)>,
    /// The Board Outline row's gaps and crossings.
    pub marks: Vec<Problem>,
}

impl Scene {
    /// The preview of `sketch` on `pcb`.
    pub fn of(pcb: &PcbDocument, sketch: &Sketch) -> Scene {
        let ink = |row: usize| Ink::of(pcb, &sketch.report.layers[row]);
        let mut faint = Vec::new();
        let contours = (pcb.outline().map(|o| &o.vertices[..]).into_iter())
            .chain(pcb.cutouts().map(|c| &c.vertices[..]));
        for vertices in contours {
            faint.extend(edges(vertices));
        }
        Scene {
            faint,
            strokes: (sketch.shapes.iter())
                .filter_map(|d| Some((ink(d.row), segment(d.shape)?)))
                .collect(),
            texts: (sketch.texts.iter())
                .map(|t| (ink(t.row), t.clone()))
                .collect(),
            marks: (sketch.report.outline.as_ref())
                .map(|o| o.problems.clone())
                .unwrap_or_default(),
        }
    }

    /// The smallest box around everything drawn, as (min, max).
    fn bounds(&self) -> Option<(Point, Point)> {
        let points = (self.faint.iter().chain(self.strokes.iter().map(|(_, s)| s)))
            .flat_map(|s| [s.from, s.to])
            .chain(self.texts.iter().map(|(_, t)| t.at))
            .chain(self.marks.iter().map(|m| m.at));
        points.fold(None, |b, p| {
            let (lo, hi) = b.unwrap_or((p, p));
            Some((
                Point::new(lo.x.min(p.x), lo.y.min(p.y)),
                Point::new(hi.x.max(p.x), hi.y.max(p.y)),
            ))
        })
    }
}

/// A contour's edges.
fn edges(vertices: &[Vertex]) -> impl Iterator<Item = Segment> + '_ {
    let n = vertices.len();
    (0..n).map(move |i| {
        let (a, b) = (vertices[i], vertices[(i + 1) % n]);
        Segment::arc(a.point(), b.point(), a.sweep)
    })
}

fn segment(shape: GraphicShape) -> Option<Segment> {
    match shape {
        GraphicShape::Line { from, to } => Some(Segment::line(from, to)),
        GraphicShape::Arc { from, to, sweep } => Some(Segment::arc(from, to, sweep)),
        GraphicShape::Rect { .. } => None,
    }
}

/// Board nanometres to points in a rectangle, Y up.
struct Fit {
    rect: Rect,
    centre: (f64, f64),
    scale: f64,
}

impl Fit {
    fn new(rect: Rect, (lo, hi): (Point, Point)) -> Fit {
        let inner = rect.shrink(16.0);
        let w = ((hi.x.0 - lo.x.0) as f64).max(1.0);
        let h = ((hi.y.0 - lo.y.0) as f64).max(1.0);
        Fit {
            rect,
            centre: (
                (lo.x.0 as f64 + hi.x.0 as f64) / 2.0,
                (lo.y.0 as f64 + hi.y.0 as f64) / 2.0,
            ),
            scale: (f64::from(inner.width()) / w).min(f64::from(inner.height()) / h),
        }
    }

    fn pos(&self, x: f64, y: f64) -> Pos2 {
        let c = self.rect.center();
        pos2(
            c.x + ((x - self.centre.0) * self.scale) as f32,
            c.y - ((y - self.centre.1) * self.scale) as f32,
        )
    }

    fn at(&self, p: Point) -> Pos2 {
        self.pos(p.x.0 as f64, p.y.0 as f64)
    }

    fn len(&self, n: Nm) -> f32 {
        (n.0 as f64 * self.scale) as f32
    }

    /// The points along a segment, an arc in steps of about 4 points.
    fn path(&self, s: &Segment) -> Vec<Pos2> {
        if s.sweep == Millideg::ZERO {
            return vec![self.at(s.from), self.at(s.to)];
        }
        let c = arc_centre(s.from, s.to, s.sweep);
        let (cx, cy) = (c.x.0 as f64, c.y.0 as f64);
        let (dx, dy) = (s.from.x.0 as f64 - cx, s.from.y.0 as f64 - cy);
        let radius = dx.hypot(dy);
        let start = dy.atan2(dx);
        let sweep = (s.sweep.0 as f64 / 1000.0).to_radians();
        let steps = ((radius * self.scale * sweep.abs() / 4.0).ceil() as usize).clamp(2, 256);
        (0..=steps)
            .map(|i| {
                let a = start + sweep * i as f64 / steps as f64;
                self.pos(cx + radius * a.cos(), cy + radius * a.sin())
            })
            .collect()
    }
}

/// The colour `ink` is drawn in.
pub(super) fn colour(ui: &Ui, shell: &Shell, ink: Ink) -> Color32 {
    let theme = crate::theme::canvas_theme(ui.ctx().theme());
    let palette = shell.palette().palette(theme);
    let key = match ink {
        Ink::BoardOutline => BoardColor::layer(LayerKind::BoardOutline, None),
        Ink::Layer(color) => color,
        Ink::Faint => BoardColor::layer(LayerKind::BoardOutline, None),
    };
    let [r, g, b, _] = palette.color(ColorKey::Board(key)).0;
    let colour = Color32::from_rgb(r, g, b);
    match ink {
        Ink::Faint => colour.gamma_multiply(0.3),
        _ => colour,
    }
}

/// The background the preview is drawn on: the board canvas's.
fn background(ui: &Ui, shell: &Shell) -> Color32 {
    let theme = crate::theme::canvas_theme(ui.ctx().theme());
    let [r, g, b, _] = shell.palette().palette(theme).background().0;
    Color32::from_rgb(r, g, b)
}

/// Draws `scene` fitted into `rect`.
pub fn paint(ui: &Ui, shell: &Shell, rect: Rect, scene: &Scene) {
    let painter = ui.painter_at(rect);
    let t = ui.tokens();
    painter.rect_filled(rect, t.radius.mark, background(ui, shell));
    let Some(bounds) = scene.bounds() else {
        return;
    };
    let fit = Fit::new(rect, bounds);
    let line = |ink: Ink| Stroke::new(1.5, colour(ui, shell, ink));
    for s in &scene.faint {
        painter.add(Paint::line(fit.path(s), line(Ink::Faint)));
    }
    for (ink, s) in &scene.strokes {
        painter.add(Paint::line(fit.path(s), line(*ink)));
    }
    for (ink, text) in &scene.texts {
        let size = fit.len(text.height) * 1.4;
        if size < 4.0 {
            continue;
        }
        let galley = painter.layout_no_wrap(
            reda_engine::model::text::display(&text.text).into_owned(),
            egui::FontId::proportional(size.min(64.0)),
            colour(ui, shell, *ink),
        );
        // The anchor is the text's lower-left corner, near enough for a preview.
        let at = fit.at(text.at) - egui::vec2(0.0, galley.size().y);
        let angle = -(text.rotation.0 as f32 / 1000.0).to_radians();
        painter
            .add(egui::epaint::TextShape::new(at, galley, Color32::PLACEHOLDER).with_angle(angle));
    }
    let mark = Stroke::new(2.0, t.color.error.text);
    for problem in &scene.marks {
        let at = fit.at(problem.at);
        painter.circle_stroke(at, 7.0, mark);
        if problem.kind == ProblemKind::Gap
            && let Some(size) = problem.size
        {
            painter.text(
                at + egui::vec2(10.0, -10.0),
                egui::Align2::LEFT_BOTTOM,
                crate::tr!("dxf-import-gap", size = size.mm_exact().to_string()),
                t.ty.small.font_id(),
                t.color.error.text,
            );
        }
    }
}
