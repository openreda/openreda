//! The marks the board's Tools draw over the painted canvas: the shape a drawing Tool has
//! in progress, measurements, the snap marker, and a Footprint move's live overlap. (The
//! Alignment Guides a snap lies on are drawn for every editor, by
//! [`crate::canvas::alignment`].) On-canvas drawing only, in the canvas's own colours, so the source
//! scan leaves this file alone; the chrome over the canvas is in [`super::canvas`].

use egui::{Align2, FontId, Stroke, Ui, vec2};
use reda_engine::model::geom::{Nm, Point};

use super::route::Look;
use super::tool::Broken;
use super::view::format_length;
use crate::canvas::CanvasInputs;
use crate::shell::Shell;
use crate::tools::Tool;
use crate::tr;

/// What the drawing Tools show over the canvas: the shape in progress, a measurement,
/// and the Mechanical Part being placed. (The Output Origin is in the Scene.)
pub fn drawing(ui: &Ui, shell: &Shell, shown: &CanvasInputs) {
    let painter = ui.painter_at(shown.rect);
    let accent = crate::theme::canvas_inks(ui).accent;
    let stroke = Stroke::new(1.5, accent);
    let screen = |p: Point| shown.screen_point((p.x.0 as f64, p.y.0 as f64));
    let draw = shell.pcb_draw();
    if let Some(preview) = draw.preview() {
        let mut points: Vec<_> = preview.points.iter().map(|p| screen(*p)).collect();
        if preview.closed
            && let Some(first) = points.first().copied()
        {
            points.push(first);
        }
        if points.len() > 1 {
            painter.add(egui::Shape::line(points.clone(), stroke));
        }
        for p in &points {
            painter.circle_stroke(*p, 3.0, Stroke::new(1.0, accent));
        }
    }
    let units = shell.board_view().units;
    let kept = super::measure::shown(shell);
    for m in kept.iter().chain(draw.measurement().as_ref()) {
        let (a, b) = (screen(m.from), screen(m.to));
        painter.line_segment([a, b], stroke);
        painter.circle_stroke(a, 3.0, Stroke::new(1.0, accent));
        painter.circle_stroke(b, 3.0, Stroke::new(1.0, accent));
        let label = tr!(
            "pcb-measure",
            dx = format_length(m.to.x - m.from.x, units),
            dy = format_length(m.to.y - m.from.y, units),
            distance = format_length(m.distance(), units)
        );
        painter.text(
            b + vec2(8.0, -8.0),
            Align2::LEFT_BOTTOM,
            label,
            FontId::proportional(12.0),
            accent,
        );
    }
}

/// Whether the cursor's snap shows now: over the canvas, or while a move, a polygon edit
/// or a drawing Tool is under way.
pub fn snap_shown(shell: &Shell, shown: &CanvasInputs) -> bool {
    shown.response.hovered()
        || shell.pcb_tool().moving()
        || shell.pcb_tool().polygon_edit().is_some()
        || shell.pcb_draw().preview().is_some()
}

/// Where the cursor snaps now, by the active Tool.
pub fn snapped(shell: &Shell) -> Option<crate::snap::Snapped> {
    match shell.tool() {
        Tool::Route | Tool::DiffPair | Tool::MultiTrack | Tool::Via => shell.router().snap(),
        _ => shell.pcb_snap(),
    }
}

/// The snap marker, while the snap shows.
pub fn snap_marker(ui: &Ui, shell: &Shell, shown: &CanvasInputs) {
    let painter = ui.painter_at(shown.rect);
    let accent = crate::theme::canvas_inks(ui).accent;
    if snap_shown(shell, shown)
        && let Some(snapped) = snapped(shell)
    {
        let at = shown.screen_point((snapped.at.x.0 as f64, snapped.at.y.0 as f64));
        crate::snap::marker(&painter, at, snapped.hit, accent);
    }
}

/// Draws the live overlap, the Height Areas broken and the carried copper that breaks a
/// rule in the Footprint move in flight.
pub fn move_marks(ui: &Ui, shell: &Shell, input: &CanvasInputs) {
    let tool = shell.pcb_tool();
    let (_, outlines) = tool.overlaps();
    let broken = tool.broken_copper().filter(|b| **b != Broken::default());
    if outlines.is_empty() && broken.is_none() {
        return;
    }
    let painter = ui.painter_at(input.rect);
    let screen = |p: Point| input.screen_point((p.x.0 as f64, p.y.0 as f64));
    let refused = crate::theme::canvas_inks(ui).refused;
    // Carried copper that breaks a rule, as a route that does.
    let color = Look::Violating.color(refused, refused, refused);
    let points = |n: Nm| (n.0 as f64 / input.camera.nm_per_point).max(1.0) as f32;
    for (path, width) in broken.iter().flat_map(|b| &b.tracks) {
        for pair in path.windows(2) {
            let stroke = Stroke::new(points(*width), color);
            painter.line_segment([screen(pair[0]), screen(pair[1])], stroke);
        }
    }
    for (at, diameter) in broken.iter().flat_map(|b| &b.vias) {
        let stroke = Stroke::new(2.0, color);
        painter.circle_stroke(screen(*at), points(*diameter) / 2.0, stroke);
    }
    for outline in outlines {
        let mut points: Vec<egui::Pos2> = outline.iter().map(|p| screen(*p)).collect();
        if let Some(first) = points.first().copied() {
            points.push(first);
        }
        painter.add(egui::Shape::convex_polygon(
            points[..points.len().saturating_sub(1)].to_vec(),
            refused.gamma_multiply(0.25),
            Stroke::NONE,
        ));
        painter.add(egui::Shape::line(points, Stroke::new(2.0, refused)));
    }
}
