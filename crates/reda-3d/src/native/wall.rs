//! Print on the wall of a cylinder: the
//! part of a region a layout or a mark goes round, and how a line lies on it. Lengths round
//! the wall are along its surface, so letters are as wide there as on a flat face.
//!
//! The wall is found in the mesh by the way it lies, never by the order or number of its
//! triangles or where its seam is.

use std::f64::consts::{PI, TAU};

use reda_package::records;
use reda_render::Round;

use crate::flat;
use crate::scene::Mesh;
use crate::vec3::{dot, unit};

use super::Unprintable;
use super::bands::{angle, frame};
use super::print::{Place, PrintFace, Support, pieces};

/// How far (mm) the radius of one wall may vary, and how far its normals may pass the axis by.
/// Facets that lie evenly either side of an axis beside the wall's own have one radius from it
/// too, but look past it.
const EVEN: f64 = 1e-4;
/// How far a wall's normals may lean along its axis: what rounding leaves of a cylinder's.
const LEAN: f64 = 1e-3;

/// A cylindrical wall and where its chart starts.
#[derive(Clone, Debug, PartialEq)]
pub struct RoundWall {
    /// Take a point (mm, and 1) of the solid to the way out where the chart starts, the way
    /// round from there, and along the axis.
    pub rows: [[f64; 4]; 3],
    /// In nm.
    pub radius: f64,
}

impl RoundWall {
    /// Once round it, to the nearest nm.
    pub fn girth(&self) -> i64 {
        (self.radius * TAU).round() as i64
    }

    /// The rows and the [`Round`] of the line at `place`, the middle of its ink `middle` nm
    /// round the chart.
    pub(super) fn round(&self, place: &Place, middle: f64) -> ([[f32; 4]; 3], Round) {
        let [x, y, axis] = turned(self.rows, middle / self.radius);
        let ([u, v], [c, s]) = (place.origin, place.along);
        // From millimetres.
        let k = 1e6 / place.letter;
        let from = [middle - u, -v];
        let row = |a: f64, b: f64| {
            [a * k, b * k, (a * from[0] + b * from[1]) / place.letter].map(|v| v as f32)
        };
        let round = Round {
            radius: (self.radius / 1e6) as f32,
            rows: [row(c, s), row(-s, c)],
        };
        ([x, y, axis].map(|r| r.map(|v| v as f32)), round)
    }
}

/// `rows` turned about their third, counter-clockwise by `by` radians.
fn turned([x, y, axis]: [[f64; 4]; 3], by: f64) -> [[f64; 4]; 3] {
    let (s, c) = by.sin_cos();
    let mix = |a: f64, b: f64| [0, 1, 2, 3].map(|i| a * x[i] + b * y[i]);
    [mix(c, s), mix(-s, c), axis]
}

/// The wall `wall` names in the region `mesh`: the outermost cylinder there about its axis,
/// `along` nm along it.
pub(super) fn find(
    mesh: &Mesh,
    wall: &records::Wall,
    along: f64,
) -> Result<PrintFace, Unprintable> {
    let axis = unit(wall.axis.f64()).ok_or(Unprintable::NotRound)?;
    let rows = turned(frame(wall.origin.f64(), axis), angle(wall.start));
    let ways = rows.map(|r| [r[0], r[1], r[2]]);
    let corner = |i: &u32| {
        let p = mesh.positions[*i as usize].map(f64::from);
        let n = mesh.normals[*i as usize].map(f64::from);
        let at: [f64; 3] = std::array::from_fn(|k| dot(ways[k], p) + rows[k][3]);
        (at, ways.map(|w| dot(w, n)))
    };
    // Each triangle that lies on a cylinder about the axis and looks away from it, with the
    // radius of its corners.
    let mut found: Vec<([[f64; 3]; 3], f64)> = Vec::new();
    for t in mesh.indices.chunks_exact(3) {
        let corners = [corner(&t[0]), corner(&t[1]), corner(&t[2])];
        let radius = corners[0].0[0].hypot(corners[0].0[1]);
        let on = corners.iter().all(|(p, n)| {
            let own = p[0].hypot(p[1]);
            // How far from the axis the line along the normal passes.
            let aside = (p[0] * n[1] - p[1] * n[0]).abs();
            own > EVEN
                && (own - radius).abs() < EVEN
                && n[2].abs() < LEAN
                && p[0] * n[0] + p[1] * n[1] > 0.0
                && aside < EVEN
        });
        if on {
            found.push((corners.map(|(p, _)| p), radius));
        }
    }
    let here = |t: &[[f64; 3]; 3]| {
        let ends = t.map(|p| p[2] * 1e6);
        let low = ends.into_iter().fold(f64::MAX, f64::min);
        let high = ends.into_iter().fold(f64::MIN, f64::max);
        low <= along && along <= high
    };
    let radius = (found.iter())
        .filter(|(t, _)| here(t))
        .map(|(_, r)| *r)
        .max_by(f64::total_cmp)
        .ok_or(Unprintable::NotRound)?;
    let cylinder = RoundWall {
        rows,
        radius: (radius * 1e6).round(),
    };
    let girth = cylinder.girth();
    let triangles = (found.iter())
        .filter(|(_, own)| (own - radius).abs() < EVEN)
        .map(|(t, _)| {
            let mut points = t.map(|[x, y, z]| {
                let round = y.atan2(x) * cylinder.radius;
                [round.round() as i64, (z * 1e6).round() as i64]
            });
            // All three on one side of the chart's cut.
            let first = points[0][0];
            for p in &mut points {
                let turns = (p[0] - first) as f64 / girth as f64;
                p[0] -= turns.round() as i64 * girth;
            }
            points
        });
    Ok(PrintFace {
        area: pieces(triangles.collect()),
        support: Support::Wall(cylinder),
    })
}

/// How far to shift ink that reaches from `low` to `high` nm round a chart so that it lies
/// within one turn either way of the chart's start; an error when it goes round more than
/// once.
pub(super) fn shift(cylinder: &RoundWall, low: f64, high: f64) -> Result<f64, Unprintable> {
    let girth = cylinder.radius * TAU;
    if high - low > girth {
        return Err(Unprintable::Wrapped {
            print: high - low,
            girth,
        });
    }
    let turns = (((low + high) / 2.0 + PI * cylinder.radius) / girth).floor();
    Ok(-turns * cylinder.girth() as f64)
}

/// `area` of a chart that goes round, and once more on either side.
pub(super) fn repeated(area: flat::Area, girth: i64) -> flat::Area {
    let moved = |by: i64| {
        let ring = move |r: &flat::Contour| {
            (r.iter().map(|p| flat::int_point([p.x + by, p.y]))).collect::<flat::Contour>()
        };
        area.iter()
            .map(move |piece| piece.iter().map(ring).collect())
    };
    [-girth, 0, girth].into_iter().flat_map(moved).collect()
}
