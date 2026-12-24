//! The orientation gizmo: under the 3D view
//! chip, the board's X, Y and Z axes drawn as the view sees them, with a labelled end for
//! each direction. A click on an end looks along that axis from it (+Z Top, −Z Bottom,
//! −Y Front, +Y Back, −X Left, +X Right); a drag on the gizmo turns the board.

use egui::{Align2, Color32, Id, Order, Pos2, Rect, Role, Sense, Stroke, Ui, Vec2, WidgetInfo};
use egui::{pos2, vec2};

use super::{FaceView, Orbit};
use crate::theme::TokensExt as _;
use crate::tr;

/// The gizmo's side, in points.
pub const SIZE: f32 = 88.0;
/// An end's radius.
const END: f32 = 9.0;
/// How far an end is from the middle.
const REACH: f32 = SIZE / 2.0 - END - 2.0;
/// Under the chip, by this much.
const GAP: f32 = 6.0;
/// The axes' colours, in the way of 3D tools: X red, Y green, Z blue.
// theme-exempt: the axis colours name the axes, the same in every theme
const X: Color32 = Color32::from_rgb(0xe5, 0x48, 0x4d);
// theme-exempt: the axis colours name the axes, the same in every theme
const Y: Color32 = Color32::from_rgb(0x46, 0xa7, 0x58);
// theme-exempt: the axis colours name the axes, the same in every theme
const Z: Color32 = Color32::from_rgb(0x3e, 0x83, 0xf8);

/// One end: the face a click on it looks from, its direction, label and colour.
struct End {
    face: FaceView,
    axis: [f64; 3],
    label: &'static str,
    colour: Color32,
    positive: bool,
}

const ENDS: [End; 6] = [
    End {
        face: FaceView::Right,
        axis: [1.0, 0.0, 0.0],
        label: "X",
        colour: X,
        positive: true,
    },
    End {
        face: FaceView::Left,
        axis: [-1.0, 0.0, 0.0],
        label: "−X",
        colour: X,
        positive: false,
    },
    End {
        face: FaceView::Back,
        axis: [0.0, 1.0, 0.0],
        label: "Y",
        colour: Y,
        positive: true,
    },
    End {
        face: FaceView::Front,
        axis: [0.0, -1.0, 0.0],
        label: "−Y",
        colour: Y,
        positive: false,
    },
    End {
        face: FaceView::Top,
        axis: [0.0, 0.0, 1.0],
        label: "Z",
        colour: Z,
        positive: true,
    },
    End {
        face: FaceView::Bottom,
        axis: [0.0, 0.0, -1.0],
        label: "−Z",
        colour: Z,
        positive: false,
    },
];

/// What the gizmo did this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gizmo {
    /// A click on an end: look from it.
    pub look: Option<FaceView>,
    /// A drag across it, in points: turn the board by it.
    pub turn: Vec2,
    /// A drag on it starts this frame: Alt+← comes back to the view before it.
    pub started: bool,
    /// A drag is on it.
    pub held: bool,
}

/// Where an end shows: from the middle, as the view sees the axis (screen y down), and
/// how near the viewer it points (positive towards the viewer).
fn place(orbit: &Orbit, axis: [f64; 3]) -> (Vec2, f64) {
    let b = orbit.basis();
    let dot = |v: [f64; 3]| v[0] * axis[0] + v[1] * axis[1] + v[2] * axis[2];
    (
        vec2(dot(b.right) as f32, -dot(b.up) as f32) * REACH,
        -dot(b.forward),
    )
}

/// The rect the gizmo takes over a canvas `canvas`: under the chip at `chip`, or where
/// the chip would be when it has not shown yet.
pub(crate) fn rect(canvas: Rect, chip: Option<Rect>) -> Rect {
    let top = chip.map_or(canvas.top() + 48.0, |c| c.bottom() + GAP);
    let right = chip.map_or(canvas.right() - 8.0, |c| c.right());
    Rect::from_min_size(pos2(right - SIZE, top), Vec2::splat(SIZE))
}

/// Shows the gizmo of the view `orbit` at `at` over a canvas (id `id`).
pub(crate) fn show(ui: &Ui, id: Id, at: Rect, orbit: &Orbit) -> Gizmo {
    let mut out = Gizmo::default();
    let t = ui.tokens();
    egui::Area::new(id.with("view3d-gizmo"))
        .order(Order::Middle)
        .fixed_pos(at.min)
        .pivot(Align2::LEFT_TOP)
        .show(ui.ctx(), |ui| {
            let (rect, drag) = ui.allocate_exact_size(at.size(), Sense::drag());
            drag.widget_info(|| WidgetInfo::labeled(Role::Group, true, tr!("view3d-gizmo")));
            out.turn = drag.drag_delta();
            out.started = drag.drag_started();
            out.held = drag.dragged();
            let middle = rect.center();
            let painter = ui.painter();
            painter.circle_filled(middle, SIZE / 2.0, t.color.surface.scrim);
            // Farthest first, so the ends towards the viewer are drawn over the rest.
            let mut ends: Vec<(&End, Vec2, f64)> = ENDS
                .iter()
                .map(|e| {
                    let (offset, near) = place(orbit, e.axis);
                    (e, offset, near)
                })
                .collect();
            ends.sort_by(|a, b| a.2.total_cmp(&b.2));
            for (end, offset, _) in &ends {
                if end.positive {
                    painter.line_segment(
                        [middle, middle + *offset],
                        Stroke::new(t.stroke.accent_line, end.colour),
                    );
                }
            }
            for (end, offset, near) in ends {
                let centre: Pos2 = middle + offset;
                let hit = Rect::from_center_size(centre, Vec2::splat(2.0 * END));
                let response = ui.interact(hit, id.with(("gizmo-end", end.label)), Sense::click());
                let name = tr!(
                    "view3d-gizmo-end",
                    end = end.label,
                    face = super::menu::face_title(end.face)
                );
                response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name.as_str()));
                if response.clicked() {
                    out.look = Some(end.face);
                }
                let colour = end.colour;
                let hovered = response.hovered();
                let mut painter = ui.painter().clone();
                // An end pointing away is drawn fainter.
                if near < -0.05 {
                    painter.multiply_opacity(t.opacity.disabled);
                }
                if end.positive {
                    painter.circle_filled(centre, END, colour);
                } else {
                    painter.circle_filled(centre, END, t.color.surface.floating);
                    painter.circle_stroke(
                        centre,
                        END - 1.0,
                        Stroke::new(t.stroke.focus_ring, colour),
                    );
                }
                if hovered {
                    painter.circle_stroke(
                        centre,
                        END + 1.5,
                        Stroke::new(t.stroke.focus_ring, t.color.text.primary),
                    );
                }
                let text = if end.positive {
                    t.color.accent.on_solid
                } else {
                    colour
                };
                painter.text(
                    centre,
                    Align2::CENTER_CENTER,
                    end.label,
                    t.ty.small.font_id(),
                    text,
                );
            }
        });
    out
}
