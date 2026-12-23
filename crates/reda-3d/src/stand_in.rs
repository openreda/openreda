//! Stand-in Bodies (bodies.md#no-body-the-stand-in), and where a Footprint's Bodies sit.

use reda_model::Side;
use reda_model::geom::{Bounds, Nm};
use reda_step::Transform;

use crate::input::{Placed, mm};
use crate::scene::Mesh;

/// The height a Footprint with no `height` gets a stand-in of: 1 mm. It is drawn only; no
/// check takes it as a height.
pub const DEFAULT_HEIGHT: f64 = 1.0;

/// A stand-in's height in mm: the Footprint's `height`, or [`DEFAULT_HEIGHT`].
pub fn height(height: Option<Nm>) -> f64 {
    height.filter(|h| h.0 > 0).map_or(DEFAULT_HEIGHT, mm)
}

/// Takes a Footprint's own frame (x and y as in the Footprint editor, z up from the board
/// surface on its side) to the board's. A bottom-side Footprint is turned over about its
/// y axis, which mirrors its x as a flipped Footprint does in 2D and points its z down,
/// so its Bodies are rotated, never mirrored.
pub fn placement(placed: &Placed, thickness: f64) -> Transform {
    let (s, c) = sin_cos(placed.rotation.normalized().0);
    let (rotation, z) = match placed.side {
        Side::Top => ([[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]], thickness),
        Side::Bottom => ([[-c, -s, 0.0], [-s, c, 0.0], [0.0, 0.0, -1.0]], 0.0),
    };
    Transform {
        rotation,
        translation: [mm(placed.at.x), mm(placed.at.y), z],
    }
}

/// Sine and cosine of an angle in millidegrees, exact for quarter turns.
fn sin_cos(millideg: i64) -> (f64, f64) {
    match millideg {
        0 => (0.0, 1.0),
        90_000 => (1.0, 0.0),
        180_000 => (0.0, -1.0),
        270_000 => (-1.0, 0.0),
        a => (a as f64 / 1000.0).to_radians().sin_cos(),
    }
}

/// The body box raised to `height` mm, in the Footprint's frame: a closed box, each face
/// flat.
pub fn mesh(body: Bounds, height: f64) -> Mesh {
    let (x0, y0) = (mm(body.min.x), mm(body.min.y));
    let (x1, y1) = (mm(body.max.x), mm(body.max.y));
    let corner = |i: usize| {
        [
            if i & 1 == 0 { x0 } else { x1 },
            if i & 2 == 0 { y0 } else { y1 },
            if i & 4 == 0 { 0.0 } else { height },
        ]
    };
    // Each face's corners, counter-clockwise seen from outside, and its normal.
    let faces: [([usize; 4], [f64; 3]); 6] = [
        ([4, 5, 7, 6], [0.0, 0.0, 1.0]),
        ([0, 2, 3, 1], [0.0, 0.0, -1.0]),
        ([0, 1, 5, 4], [0.0, -1.0, 0.0]),
        ([2, 6, 7, 3], [0.0, 1.0, 0.0]),
        ([0, 4, 6, 2], [-1.0, 0.0, 0.0]),
        ([1, 3, 7, 5], [1.0, 0.0, 0.0]),
    ];
    let mut mesh = Mesh::default();
    for (corners, normal) in faces {
        let [a, b, c, d] = corners.map(|i| mesh.vertex(corner(i), normal));
        mesh.triangle(a, b, c);
        mesh.triangle(a, c, d);
    }
    mesh
}
