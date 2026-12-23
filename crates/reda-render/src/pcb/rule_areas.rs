//! Rule Areas: a dashed outline with the area's name
//! inside its top-left corner, on [`SceneLayer::Annotation`] since a Rule Area has no
//! Layer. They are view-only: no output plots them and the 3D view leaves them out.

use reda_model::RuleArea;
use reda_model::geom::{Millideg, Nm, Point};

use super::{Builder, capsule};
use crate::arc;
use crate::color::BoardColor;
use crate::scene::{Align, HAlign, Primitive, SceneLayer, VAlign};
use crate::text::{TextStyle, glyph_run};

/// The width of the dashes.
pub(super) const DASH_WIDTH: Nm = Nm(100_000);
/// How long each dash is, and the gap after it.
pub(super) const DASH: (f64, f64) = (800_000.0, 500_000.0);
/// The capital height of an area's name.
pub(super) const NAME_HEIGHT: Nm = Nm(1_000_000);
/// How far the name sits in from the outline's top-left corner.
const NAME_INSET: Nm = Nm(400_000);

pub(super) fn build(b: &mut Builder) {
    let pcb = b.pcb;
    for area in pcb.rule_areas() {
        let points = arc::contour(&area.vertices);
        for (a, z) in dashes(&points, DASH) {
            b.push(
                area.uuid,
                SceneLayer::Annotation,
                BoardColor::RuleArea,
                capsule(a, z, DASH_WIDTH),
            );
        }
        name(b, area, &points);
    }
}

/// The area's name, left-aligned just inside the top-left corner of its box.
fn name(b: &mut Builder, area: &RuleArea, points: &[Point]) {
    let (Some(left), Some(top)) = (
        points.iter().map(|p| p.x).min(),
        points.iter().map(|p| p.y).max(),
    ) else {
        return;
    };
    let style = TextStyle {
        height: NAME_HEIGHT,
        rotation: Millideg(0),
        align: Align::new(HAlign::Left, VAlign::Top),
        view_label: true,
    };
    let at = Point::new(left + NAME_INSET, top - NAME_INSET);
    b.push(
        area.uuid,
        SceneLayer::Annotation,
        BoardColor::RuleArea,
        Primitive::Glyphs(glyph_run(&area.name, at, style)),
    );
}

/// The dashes along the closed outline through `points`: `(dash, gap)` long each, the
/// pattern running on round corners so it never restarts.
pub(super) fn dashes(points: &[Point], (dash, gap): (f64, f64)) -> Vec<(Point, Point)> {
    let mut out = Vec::new();
    if points.len() < 2 {
        return out;
    }
    let period = dash + gap;
    // Where in the pattern the start of the next edge falls.
    let mut phase = 0.0_f64;
    let closing = [points[points.len() - 1], points[0]];
    for w in points.windows(2).chain(std::iter::once(&closing[..])) {
        let (a, z) = (w[0], w[1]);
        let (dx, dy) = ((z.x.0 - a.x.0) as f64, (z.y.0 - a.y.0) as f64);
        let len = dx.hypot(dy);
        if len == 0.0 {
            continue;
        }
        let at = |t: f64| {
            let t = t.clamp(0.0, len) / len;
            Point::new(
                Nm(a.x.0 + (dx * t).round() as i64),
                Nm(a.y.0 + (dy * t).round() as i64),
            )
        };
        // The dash this edge starts inside, if any, then whole periods.
        let mut start = -phase;
        while start < len {
            let (from, to) = (start.max(0.0), (start + dash).min(len));
            if to > from {
                out.push((at(from), at(to)));
            }
            start += period;
        }
        phase = (phase + len) % period;
    }
    out
}
