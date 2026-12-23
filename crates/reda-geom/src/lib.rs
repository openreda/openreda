//! Geometry primitives: nanometre and millidegree types, unit strings, shapes.
//!
//! Stored design data is integer only: lengths are `i64` nanometres and angles are `i64`
//! millidegrees. Rounding happens only when geometry is computed, never in stored data.

mod angle;
mod bounds;
mod contour;
mod corner_rect;
pub mod expr;
pub mod grown;
mod length;
mod length_or_time;
mod polygon;
mod units;

pub use angle::{Millideg, rotate};
pub use bounds::Bounds;
pub use contour::{
    ContourError, Segment, Vertex, arc_centre, chain, chain_within, check_contour, contour_bounds,
    rounded_rect,
};
pub use corner_rect::{CornerCut, CornerRect};
pub use length::{Nm, Point, exact_decimal};
pub use length_or_time::LengthOrTime;
pub use polygon::{CornerError, chamfer, crossing, fillet};
pub use units::{NM_PER_OZ, UnitError};
