//! Footprints' Bodies as meshes, in the Footprint's own
//! frame: x and y as in the Footprint editor, z up from the board surface on its side.
//! [`stand_in::placement`](crate::stand_in::placement) puts them on the board, turning a
//! bottom-side Footprint's over with it.

use reda_model::{BodyOutline, ExtrudedBody};

use crate::flat::{self, Area};
use crate::scene::Mesh;

/// An Extruded Body: its outline as a closed prism from `bottom` to `top`.
pub(crate) fn extruded(body: &ExtrudedBody) -> Mesh {
    let contour = match &body.outline {
        BodyOutline::Polygon { points } => points
            .iter()
            .map(|p| flat::int_point([p.x.0, p.y.0]))
            .collect(),
        BodyOutline::Circle { center, radius } => {
            flat::circle_contour([center.x.0 as f64, center.y.0 as f64], radius.0 as f64)
        }
    };
    // Through the overlay, so either winding and a self-touching outline both fill.
    let area: Area = flat::difference(&vec![vec![contour]], &Area::new());
    crate::build::prism(&area, mm(body.bottom.0), mm(body.top.0))
}

fn mm(nm: i64) -> f64 {
    nm as f64 / 1e6
}
