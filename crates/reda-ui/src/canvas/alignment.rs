//! The Alignment Guides a snap lies on,
//! over any editor's canvas: a dashed line across the canvas in the accent colour, for as
//! long as the Edit Cursor stays on it. They are transient and stored nowhere.

use egui::{Stroke, Ui, pos2};

use super::widget::CanvasInputs;
use crate::snap::Guide;

/// The dash and gap, in points.
const DASH: (f32, f32) = (6.0, 4.0);

/// Draws `lines` over `input`'s canvas.
pub fn draw(ui: &Ui, input: &CanvasInputs, lines: &[Guide]) {
    if lines.is_empty() {
        return;
    }
    let painter = ui.painter_at(input.rect);
    let color = crate::theme::canvas_inks(ui).accent.gamma_multiply(0.8);
    let r = input.rect;
    for line in lines {
        let ends = match *line {
            Guide::X(x) => {
                let sx = input.screen_point((x.0 as f64, 0.0)).x;
                [pos2(sx, r.top()), pos2(sx, r.bottom())]
            }
            Guide::Y(y) => {
                let sy = input.screen_point((0.0, y.0 as f64)).y;
                [pos2(r.left(), sy), pos2(r.right(), sy)]
            }
        };
        painter.add(egui::Shape::dashed_line(
            &ends,
            Stroke::new(1.0, color),
            DASH.0,
            DASH.1,
        ));
    }
}
