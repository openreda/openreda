//! The Courtyard of an EasyEDA footprint. EasyEDA has no dependable courtyard layer, so
//! it is the Rect around the Pads and the Component Shape outline, grown by 0.25 mm, the
//! IPC-7351 nominal courtyard excess.

use reda_model::geom::{Bounds, Nm, Point};
use reda_model::{Pad, Shape};

/// How far the Courtyard reaches beyond the Pads and Component Shape.
pub const EXCESS: Nm = Nm(250_000);

/// The Courtyard's line width, the generators' default.
pub const WIDTH: Nm = Nm(50_000);

/// The Courtyard Rect, or `None` when there are no Pads and no Component Shape.
pub fn rect(pads: &[Pad], component_shape: &[Point]) -> Option<Shape> {
    let pads = pads.iter().map(Pad::bounds);
    let shape = Bounds::of_points(component_shape.iter().copied());
    let all = pads.chain(shape).reduce(Bounds::union)?;
    Some(Shape::Rect {
        start: Point::new(all.min.x - EXCESS, all.min.y - EXCESS),
        end: Point::new(all.max.x + EXCESS, all.max.y + EXCESS),
    })
}
