//! A board's Local Grids on its canvas: each
//! draws its own dots or lines inside a faint boundary, and the everyday grid is not drawn
//! inside it. Where two overlap, the one higher in the list is drawn there. The grids
//! follow the visible-grid switch and coarsen and hide as the everyday grid does; the
//! boundaries follow Show Grids & Guides. They are editor aids, drawn over the canvas and
//! never part of the Scene.

use egui::{Color32, Shape, Stroke, Ui};
use reda_engine::model::{LocalGrid, LocalGridShape, PolarGrid};
use reda_engine::render::gpu::{GridArea, GridQuad, GridSector, GridSpec, MAX_HOLES, PolarSpec};
use reda_engine::render::{BoardColor, ColorKey, Palette};

use super::camera::{MIN_GRID_PX, grid_pitch, grid_pitch_xy};
use super::widget::CanvasInputs;
use crate::shell::DocumentTab;

/// The Local Grids of `grids` whose grid is drawn: shown and enabled (a disabled one does
/// not snap, so the everyday grid stays in force there), while Show Grids & Guides
/// (`aids_shown`) is on.
fn drawn(grids: &[LocalGrid], aids_shown: bool) -> impl Iterator<Item = &LocalGrid> {
    (grids.iter()).filter(move |g| aids_shown && g.shown && g.enabled)
}

/// Millidegrees in radians.
fn radians(millideg: f64) -> f64 {
    (millideg / 1000.0).to_radians()
}

/// A Local Grid's area as the grid shader takes it: a Cartesian grid's rectangle, a
/// polar grid's annulus sector.
pub(super) fn area(grid: &LocalGrid) -> GridArea {
    match &grid.shape {
        LocalGridShape::Cartesian(c) => {
            let (u, v) = c.axes();
            let (w, h) = (c.width.0 as f64, c.height.0 as f64);
            GridArea::Quad(GridQuad {
                corner: (c.origin.x.0 as f64, c.origin.y.0 as f64),
                a: (u.0 * w, u.1 * w),
                b: (v.0 * h, v.1 * h),
            })
        }
        LocalGridShape::Polar(p) => GridArea::Sector(GridSector {
            centre: (p.centre.x.0 as f64, p.centre.y.0 as f64),
            radii: (p.min_radius.0 as f64, p.max_radius.0 as f64),
            start: radians(p.start_angle.0 as f64),
            sweep: radians(p.sweep() as f64),
        }),
    }
}

/// The areas the everyday grid leaves out.
pub(super) fn holes(grids: &[LocalGrid], aids_shown: bool) -> Vec<GridArea> {
    drawn(grids, aids_shown).take(MAX_HOLES).map(area).collect()
}

/// A polar grid's rings and spokes at `nm_per_px`: the ring spacing and the spokes'
/// spacing along the outer edge coarsen together by the everyday rules, as far as the
/// closer one needs; `None` hides it.
fn polar_spec(p: &PolarGrid, nm_per_px: f64) -> Option<PolarSpec> {
    let radial = p.radial_step.nm().0.max(1) as f64;
    let step = radians(p.angle_step.0.max(1) as f64);
    let (lo, hi) = (p.min_radius.0 as f64, p.max_radius.0 as f64);
    let closer = radial.min(hi * step);
    let factor = grid_pitch(closer, nm_per_px)? / closer;
    let (pitch, step) = (radial * factor, step * factor);
    let sweep = radians(p.sweep() as f64);
    let spokes = match p.full() {
        true => (std::f64::consts::TAU / step - 1e-9).ceil(),
        false => (sweep / step + 1e-9).floor() + 1.0,
    };
    Some(PolarSpec {
        centre: (p.centre.x.0 as f64, p.centre.y.0 as f64),
        first: lo,
        pitch,
        rings: ((hi - lo) / pitch).floor() as u32,
        start: radians(p.start_angle.0 as f64),
        step,
        spokes: spokes.max(1.0) as u32,
        full: p.full(),
        min_px: MIN_GRID_PX as f32,
    })
}

/// One grid per drawn Local Grid, inside its area and out of those above it, styled as
/// `everyday` (dots or lines, coarse ones, colour) and coarsened at `nm_per_px`.
pub(super) fn specs(
    grids: &[LocalGrid],
    aids_shown: bool,
    everyday: &GridSpec,
    nm_per_px: f64,
) -> Vec<GridSpec> {
    let grids: Vec<&LocalGrid> = drawn(grids, aids_shown).collect();
    grids
        .iter()
        .enumerate()
        .filter_map(|(i, g)| {
            let mut spec = GridSpec {
                inside: Some(area(g)),
                outside: grids[..i].iter().take(MAX_HOLES).map(|g| area(g)).collect(),
                paper: None,
                ..everyday.clone()
            };
            match &g.shape {
                LocalGridShape::Cartesian(c) => {
                    let base = (c.step_x.nm().0 as f64, c.step_y.nm().0 as f64);
                    spec.pitch = grid_pitch_xy(base, nm_per_px)?;
                    spec.origin = (c.origin.x.0 as f64, c.origin.y.0 as f64);
                    spec.angle = radians(c.rotation.0 as f64);
                }
                LocalGridShape::Polar(p) => spec.polar = Some(polar_spec(p, nm_per_px)?),
            }
            Some(spec)
        })
        .collect()
}

/// Draws the boundary of each shown Local Grid, faint, or stronger when selected, with
/// its name by its first corner; nothing while Show Grids & Guides is off.
pub(super) fn draw(ui: &Ui, input: &CanvasInputs, tab: &DocumentTab, palette: &Palette) {
    if !tab.aids_shown || tab.scene.local_grids.is_empty() {
        return;
    }
    let painter = ui.painter_at(input.rect);
    let [r, g, b, _] = palette.color(ColorKey::Board(BoardColor::Guide)).0;
    for grid in tab.scene.local_grids.iter().filter(|g| g.shown) {
        let selected = tab.selection.objects.contains(&grid.uuid);
        let (alpha, width) = if selected { (255, 2.0) } else { (110, 1.0) };
        let color = Color32::from_rgba_unmultiplied(r, g, b, alpha);
        let loops: Vec<Vec<egui::Pos2>> = (grid.outlines().into_iter())
            .map(|corners| {
                (corners.iter())
                    .map(|p| input.screen_point((p.x.0 as f64, p.y.0 as f64)))
                    .collect()
            })
            .collect();
        let Some(&first) = loops.first().and_then(|l| l.first()) else {
            continue;
        };
        for corners in loops {
            painter.add(Shape::closed_line(corners, Stroke::new(width, color)));
        }
        painter.text(
            first + egui::vec2(3.0, -3.0),
            egui::Align2::LEFT_BOTTOM,
            &grid.name,
            egui::FontId::proportional(10.0),
            color,
        );
    }
}
