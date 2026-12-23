//! The length gauge:
//! a member's figure against its window, docked at the right end of a Tool's bar
//! ([`gauge_docked`]), narrow on a routing Tool's card in Properties ([`gauge_panel`]),
//! and the small tag at the cursor ([`gauge_tag`]).
//!
//! The bar is an outline from the lowest minimum to the highest maximum of the limits in
//! play, the window filled inside it with a mark at each end, a pointer at the aim, and a
//! slider at the figure, in the pass colour inside the window and the error colour
//! outside. An estimated figure has a hollow slider and a leading `≈`. A second rule in
//! the other unit is a thinner line under the first. What it shows is worked out by the
//! caller; this module only lays it out.

use std::sync::Arc;

use egui::{
    Align, Color32, Galley, Layout, Painter, Pos2, Rect, Response, Role, Sense, Shape, Stroke,
    StrokeKind, Ui, pos2, vec2,
};

use super::paint;
use crate::theme::{Text, Tokens, TokensExt as _};

/// The least width of the docked gauge.
const DOCKED_WIDTH: f32 = 280.0;
/// The main line's band, and its outline's thickness.
const MAIN_HEIGHT: f32 = 24.0;
const MAIN_THICK: f32 = 10.0;
/// A second rule's thinner line.
const SECOND_HEIGHT: f32 = 14.0;
const SECOND_THICK: f32 = 6.0;
/// Between the parts of a run of text.
const PART_GAP: f32 = 4.0;
/// Between the lines of the gauge.
const LINE_GAP: f32 = 2.0;
/// The narrowest a window is drawn, so its two marks never meet.
const LEAST_WINDOW: f32 = 4.0;
/// How far a window mark reaches past the outline.
const MARK_REACH: f32 = 3.0;
/// The aim's pointer: half its base and its height.
const AIM_HALF: f32 = 4.0;
const AIM_HEIGHT: f32 = 6.0;
/// The share of the axis left free at each end.
const AXIS_MARGIN: f64 = 0.07;

/// One line of the gauge, in one unit. Values are in any one unit; only their order and
/// spacing matter.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GaugeLine {
    /// The outline: the lowest minimum and the highest maximum.
    pub lowest: Option<f64>,
    pub highest: Option<f64>,
    /// The window: the highest minimum and the lowest maximum.
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub aim: Option<f64>,
    pub current: Option<f64>,
    pub estimated: bool,
}

impl GaugeLine {
    /// Whether the figure is inside the window.
    pub fn passes(&self) -> bool {
        self.current
            .is_some_and(|f| self.min.is_none_or(|lo| f >= lo) && self.max.is_none_or(|hi| f <= hi))
    }

    /// The axis's ends: the outline, stretched to hold the window, the aim and the figure.
    fn axis(&self) -> (f64, f64) {
        let values = [
            self.lowest,
            self.highest,
            self.min,
            self.max,
            self.aim,
            self.current,
        ];
        let (lo, hi) = values
            .into_iter()
            .flatten()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            });
        if !lo.is_finite() {
            return (0.0, 1.0);
        }
        let span = (hi - lo).max(hi.abs().max(1.0) * 1e-3);
        (lo - span * AXIS_MARGIN, hi + span * AXIS_MARGIN)
    }

    /// Where `v` sits along the line, 0 to 1.
    fn along(&self, v: f64) -> f32 {
        let (lo, hi) = self.axis();
        ((v - lo) / (hi - lo)) as f32
    }

    /// Paints the line across `rect`, its outline `thick` thick.
    fn paint(&self, painter: &Painter, t: &Tokens, rect: Rect, thick: f32) {
        let c = &t.color;
        let half = thick / 2.0;
        let at = |k: f32, off: f32| pos2(rect.left() + k * rect.width(), rect.center().y + off);
        let span = |a: f64, b: f64, grow: f32| {
            let (mut ka, mut kb) = (self.along(a), self.along(b));
            let least = LEAST_WINDOW / rect.width();
            if kb - ka < least {
                let mid = (ka + kb) / 2.0;
                (ka, kb) = (mid - least / 2.0, mid + least / 2.0);
            }
            Rect::from_two_pos(at(ka, -half - grow), at(kb, half + grow))
        };
        painter.line_segment(
            [at(0.0, 0.0), at(1.0, 0.0)],
            Stroke::new(t.stroke.hairline, c.stroke.strong),
        );
        let (axis_lo, axis_hi) = self.axis();
        let outline = (
            self.lowest.or(self.min).unwrap_or(axis_lo),
            self.highest.or(self.max).unwrap_or(axis_hi),
        );
        painter.rect(
            span(outline.0, outline.1, 0.0),
            t.radius.mark,
            c.surface.well,
            Stroke::new(t.stroke.hairline, c.text.muted),
            StrokeKind::Inside,
        );
        if self.min.is_some() || self.max.is_some() {
            let (lo, hi) = (self.min.unwrap_or(outline.0), self.max.unwrap_or(outline.1));
            painter.rect_filled(span(lo, hi, -t.stroke.hairline), 0.0, c.success.subtle);
            let mark = Stroke::new(2.0 * t.stroke.hairline, c.text.primary);
            for v in [self.min, self.max].into_iter().flatten() {
                let k = self.along(v);
                painter.line_segment([at(k, -half - MARK_REACH), at(k, half + MARK_REACH)], mark);
            }
        }
        if let Some(aim) = self.aim {
            let tip = at(self.along(aim), -half - t.stroke.hairline);
            let (a, b) = (
                tip + vec2(-AIM_HALF, -AIM_HEIGHT),
                tip + vec2(AIM_HALF, -AIM_HEIGHT),
            );
            painter.add(Shape::convex_polygon(
                vec![tip, a, b],
                c.accent.solid,
                Stroke::NONE,
            ));
        }
        if let Some(current) = self.current {
            let ink = if self.passes() {
                c.success.solid
            } else {
                c.error.solid
            };
            let knob = at(self.along(current), 0.0);
            let r = half + 2.0 * t.stroke.hairline;
            if self.estimated {
                painter.circle(
                    knob,
                    r - t.stroke.hairline,
                    c.surface.floating,
                    Stroke::new(2.0 * t.stroke.hairline, ink),
                );
            } else {
                painter.circle(
                    knob,
                    r,
                    ink,
                    Stroke::new(t.stroke.hairline, c.surface.floating),
                );
            }
        }
    }
}

/// One end of the window as the gauge names it under that end: "min", its value, and the
/// member or rule that sets it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GaugeEnd {
    pub word: String,
    pub value: String,
    pub source: String,
}

/// The second rule's line: which rule it is, its figure and its window, as text.
#[derive(Clone, Debug, PartialEq)]
pub struct GaugeSecond {
    pub rule: String,
    pub figure: String,
    pub window: String,
    pub line: GaugeLine,
}

/// What the docked gauge shows, worked out and worded by the caller.
#[derive(Clone, Debug, PartialEq)]
pub struct GaugeView {
    /// Its accessible name, such as "Length gauge".
    pub name: String,
    /// The figure with its unit, `≈` first when estimated.
    pub figure: String,
    /// The word after an estimated figure: "estimated".
    pub estimated: Option<String>,
    /// "aim" and the aim with its unit.
    pub aim: Option<(String, String)>,
    pub line: GaugeLine,
    pub min: Option<GaugeEnd>,
    pub max: Option<GaugeEnd>,
    pub second: Option<GaugeSecond>,
}

/// A run of text parts laid out on one line, each in its style and colour.
struct Run {
    galleys: Vec<Arc<Galley>>,
    size: egui::Vec2,
}

fn run(ui: &Ui, parts: &[(&str, &Text, Color32)]) -> Run {
    let galleys: Vec<_> = parts
        .iter()
        .filter(|(text, _, _)| !text.is_empty())
        .map(|(text, style, color)| paint::galley(ui, style, text, *color))
        .collect();
    let width = galleys.iter().map(|g| g.size().x).sum::<f32>()
        + PART_GAP * galleys.len().saturating_sub(1) as f32;
    let height = galleys.iter().map(|g| g.size().y).fold(0.0, f32::max);
    Run {
        galleys,
        size: vec2(width.ceil(), height),
    }
}

/// Paints `run` from `left`, its parts sharing a bottom so smaller text sits on the line.
fn paint_run(painter: &Painter, left: Pos2, run: Run) {
    let mut x = left.x;
    for g in run.galleys {
        let y = left.y + (run.size.y - g.size().y) * 0.62;
        let width = g.size().x;
        painter.galley(pos2(x.round(), y.round()), g, Color32::PLACEHOLDER);
        x += width + PART_GAP;
    }
}

/// Allocates and paints a run of text.
fn text(ui: &mut Ui, parts: &[(&str, &Text, Color32)]) -> Response {
    let run = run(ui, parts);
    let (rect, response) = ui.allocate_exact_size(run.size, Sense::hover());
    paint_run(ui.painter(), rect.min, run);
    response
}

/// The ink of a figure: the pass colour inside its window, the error colour outside.
fn verdict(t: &Tokens, passes: bool) -> Color32 {
    if passes {
        t.color.success.text
    } else {
        t.color.error.text
    }
}

/// The parts of one window end: "min 42.12 DDR_BYTE0 · DQ3 − 0.5".
fn end_parts<'a>(t: &'a Tokens, end: &'a GaugeEnd) -> [(&'a str, &'a Text, Color32); 3] {
    [
        (end.word.as_str(), &t.ty.small, t.color.text.muted),
        (
            end.value.as_str(),
            &t.ty.numeric_small,
            t.color.text.primary,
        ),
        (end.source.as_str(), &t.ty.small, t.color.text.muted),
    ]
}

/// The gauge docked in a bar: the figure and the aim, the line, the member or rule that
/// sets each end of the window under that end, and a second rule's thinner line under it.
pub fn gauge_docked(ui: &mut Ui, view: &GaugeView) -> Response {
    let t = ui.tokens();
    let ends: f32 = [&view.min, &view.max]
        .into_iter()
        .flatten()
        .map(|e| run(ui, &end_parts(&t, e)).size.x + 2.0 * PART_GAP)
        .sum();
    let width = (ends + 4.0 * PART_GAP).max(DOCKED_WIDTH).ceil();
    let inner = ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = LINE_GAP;
        ui.set_width(width);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0 * PART_GAP;
            let ink = verdict(&t, view.line.passes());
            text(ui, &[(view.figure.as_str(), &t.ty.body_strong, ink)]);
            if let Some(word) = &view.estimated {
                ui.add(super::badge(word.as_str()));
            }
            if let Some((word, aim)) = &view.aim {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    text(
                        ui,
                        &[
                            (word.as_str(), &t.ty.small, t.color.text.muted),
                            (aim.as_str(), &t.ty.numeric_small, t.color.text.primary),
                        ],
                    );
                });
            }
        });
        let (rect, _) = ui.allocate_exact_size(vec2(width, MAIN_HEIGHT), Sense::hover());
        view.line.paint(ui.painter(), &t, rect, MAIN_THICK);
        if view.min.is_some() || view.max.is_some() {
            ui.horizontal(|ui| {
                if let Some(min) = &view.min {
                    text(ui, &end_parts(&t, min));
                }
                if let Some(max) = &view.max {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        text(ui, &end_parts(&t, max));
                    });
                }
            });
        }
        if let Some(second) = &view.second {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0 * PART_GAP;
                let ink = verdict(&t, second.line.passes());
                text(
                    ui,
                    &[
                        (second.rule.as_str(), &t.ty.small, t.color.text.muted),
                        (second.figure.as_str(), &t.ty.numeric_small, ink),
                        (
                            second.window.as_str(),
                            &t.ty.numeric_small,
                            t.color.text.muted,
                        ),
                    ],
                );
                let size = vec2(ui.available_width(), SECOND_HEIGHT);
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                second.line.paint(ui.painter(), &t, rect, SECOND_THICK);
            });
        }
    });
    let response = inner.response;
    crate::a11y::name(&response, Role::Meter, true, &accessible(view), None, None);
    response
}

/// The docked gauge read out as one line, for its accessible name.
fn accessible(view: &GaugeView) -> String {
    let mut out = format!("{}: {}", view.name, view.figure);
    if let Some(word) = &view.estimated {
        out += &format!(" {word}");
    }
    if let Some((word, aim)) = &view.aim {
        out += &format!(", {word} {aim}");
    }
    for end in [&view.min, &view.max].into_iter().flatten() {
        out += &format!(", {} {} {}", end.word, end.value, end.source);
    }
    if let Some(second) = &view.second {
        out += &format!(", {} {} {}", second.rule, second.figure, second.window);
    }
    out
}

/// The narrowest the panel's gauge is drawn.
const PANEL_LEAST: f32 = 120.0;
/// The panel's line: its band and its outline's thickness.
const PANEL_HEIGHT: f32 = 18.0;
const PANEL_THICK: f32 = 8.0;

/// The gauge on a routing Tool's card in Properties (prototype `props-tool-*`, variant B),
/// as narrow as the panel: the aim above its pointer, the line across the width given,
/// and the window's two ends under their marks, one left of its mark and one right, as
/// numbers only. The figure and who sets each end are said in words beside it.
pub fn gauge_panel(ui: &mut Ui, view: &GaugeView) -> Response {
    let t = ui.tokens();
    let small = &t.ty.numeric_small;
    let width = ui.available_width().max(PANEL_LEAST);
    let line_h = small.line;
    let above = if view.aim.is_some() {
        line_h + 2.0
    } else {
        4.0
    };
    let below = if view.min.is_some() || view.max.is_some() {
        line_h + 2.0
    } else {
        2.0
    };
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, above + PANEL_HEIGHT + below), Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let band = Rect::from_min_size(
            pos2(rect.left(), rect.top() + above),
            vec2(width, PANEL_HEIGHT),
        );
        view.line.paint(painter, &t, band, PANEL_THICK);
        let x = |v: f64| band.left() + view.line.along(v) * band.width();
        let muted = t.color.text.muted;
        if let (Some((word, aim)), Some(at)) = (&view.aim, view.line.aim) {
            let text = format!("{word} {aim}");
            let g = paint::galley(ui, small, &text, t.color.accent.text);
            let half = g.size().x / 2.0;
            let left =
                (x(at) - half).clamp(rect.left(), (rect.right() - 2.0 * half).max(rect.left()));
            painter.galley(pos2(left.round(), rect.top()), g, Color32::PLACEHOLDER);
        }
        let y = band.bottom() + 2.0;
        if let (Some(end), Some(at)) = (&view.min, view.line.min) {
            let g = paint::galley(ui, small, &end.value, muted);
            let left = (x(at) - 2.0 - g.size().x).max(rect.left());
            painter.galley(pos2(left.round(), y), g, Color32::PLACEHOLDER);
        }
        if let (Some(end), Some(at)) = (&view.max, view.line.max) {
            let g = paint::galley(ui, small, &end.value, muted);
            let left = (x(at) + 2.0).min(rect.right() - g.size().x);
            painter.galley(pos2(left.round(), y), g, Color32::PLACEHOLDER);
        }
    }
    crate::a11y::name(&response, Role::Meter, true, &accessible(view), None, None);
    response
}

/// The tag at the cursor: the figure in its verdict's colour and how far it is from the
/// aim ("−3.63 to aim"). `name` is its accessible name.
pub fn gauge_tag(
    ui: &mut Ui,
    name: &str,
    figure: &str,
    passes: bool,
    to_aim: Option<&str>,
) -> Response {
    let t = ui.tokens();
    let ink = verdict(&t, passes);
    let mut parts = vec![(figure, &t.ty.body_strong, ink)];
    if let Some(to_aim) = to_aim {
        parts.push((to_aim, &t.ty.numeric_small, t.color.text.muted));
    }
    let response = text(ui, &parts);
    let label = match to_aim {
        Some(to_aim) => format!("{name}: {figure} {to_aim}"),
        None => format!("{name}: {figure}"),
    };
    crate::a11y::name(&response, Role::Label, true, &label, None, None);
    response
}
