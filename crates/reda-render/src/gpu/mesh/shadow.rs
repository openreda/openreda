//! The shadow map of the PCF and PCSS treatments: where it looks and how fine it is
//! ([`MapFit`]), worked out for each frame, since the key light turns with the view.

use crate::tree::Box3;

use super::MeshView;

/// The shadow map's sides, in texels.
pub(super) const MAP_SIDE: u32 = 2048;

/// How far past what is seen the map goes, in mm: the widest a soft edge looks for what
/// blocks it (`LIGHT * 4 mm` in `shadow.wgsl`), and a little.
const MARGIN: f32 = 0.85;

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(v: [f32; 3]) -> Option<[f32; 3]> {
    let len = dot(v, v).sqrt();
    (len > 1e-6).then(|| v.map(|c| c / len))
}

/// The key light's own axes on the board: its long side, which lies along the picture's
/// width, the side across it, and the direction towards it, all of unit length.
pub(super) fn light_axes(view: &MeshView) -> [[f32; 3]; 3] {
    let towards = unit(view.light).unwrap_or([0.0, 0.0, 1.0]);
    let m = &view.view_proj;
    // The picture's right and up on the board; a light along one leaves the other.
    let sideways = [0, 1].map(|row| [m[0][row], m[1][row], m[2][row]]);
    let across = (sideways.into_iter())
        .chain([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]])
        .filter_map(unit)
        .find_map(|side| {
            let off = dot(side, towards);
            unit([0, 1, 2].map(|i| side[i] - towards[i] * off))
        })
        .expect("a direction is along one axis at most");
    [across, cross(towards, across), towards]
}

/// How the board is laid over the shadow map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MapFit {
    /// Rows taking board millimetres to the map: x and y −1..1, z 0 at the top to 1.
    pub rows: [[f32; 4]; 3],
    /// How much of the board a texel covers, across and along, in mm.
    pub texel: [f32; 2],
    /// How far down 1 is, in mm.
    pub depth: f32,
}

impl MapFit {
    /// The map over the part of `casters` (the box around everything that casts) `view`
    /// shows; one with nothing on it when it shows none.
    pub fn new(view: &MeshView, casters: Box3) -> MapFit {
        let [u, v, l] = light_axes(view);
        let seen = seen(view, casters);
        let span = |points: &[[f32; 3]], axis| {
            (points.iter()).fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), p| {
                let at = dot(*p, axis);
                (lo.min(at), hi.max(at))
            })
        };
        if seen.is_empty() {
            return MapFit {
                rows: [[0.0; 4]; 3],
                texel: [1.0; 2],
                depth: 1.0,
            };
        }
        let over = |axis: [f32; 3]| {
            let (lo, hi) = span(&seen, axis);
            let half = 0.5 * (hi - lo) + MARGIN;
            let centre = 0.5 * (hi + lo);
            let [x, y, z] = axis.map(|c| c / half);
            ([x, y, z, -centre / half], 2.0 * half / MAP_SIDE as f32)
        };
        // Down the light everything counts: what is out of the picture casts into it.
        let (lo, hi) = span(&casters.corners(), l);
        let (top, depth) = (hi + 0.05, hi - lo + 0.1);
        let down = l.map(|c| -c / depth);
        let ((x, across), (y, along)) = (over(u), over(v));
        MapFit {
            rows: [x, y, [down[0], down[1], down[2], top / depth]],
            texel: [across, along],
            depth,
        }
    }
}

/// The corners of the part of `bounds` inside the picture's four sides.
fn seen(view: &MeshView, bounds: Box3) -> Vec<[f32; 3]> {
    if bounds.is_empty() {
        return Vec::new();
    }
    let m = &view.view_proj;
    let row = |r: usize| [m[0][r], m[1][r], m[2][r], m[3][r]];
    let (x, y, w) = (row(0), row(1), row(3));
    let sum = |sign: f32, a: [f32; 4]| [0, 1, 2, 3].map(|i| w[i] + sign * a[i]);
    // In front of the eye, and between the sides.
    let mut front = w;
    front[3] -= 1e-6;
    let planes = [front, sum(1.0, x), sum(-1.0, x), sum(1.0, y), sum(-1.0, y)];
    let c = bounds.corners();
    let faces = [
        [0, 1, 3, 2],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 3, 7, 6],
        [0, 2, 6, 4],
        [1, 3, 7, 5],
    ];
    faces
        .into_iter()
        .flat_map(|face| {
            (planes.iter()).fold(face.map(|i| c[i]).to_vec(), |polygon, plane| {
                clipped(&polygon, *plane)
            })
        })
        .collect()
}

/// The part of `polygon` where `plane` is not negative.
fn clipped(polygon: &[[f32; 3]], plane: [f32; 4]) -> Vec<[f32; 3]> {
    let side = |p: [f32; 3]| dot([plane[0], plane[1], plane[2]], p) + plane[3];
    let mut out = Vec::with_capacity(polygon.len() + 1);
    for (i, &a) in polygon.iter().enumerate() {
        let b = polygon[(i + 1) % polygon.len()];
        let (sa, sb) = (side(a), side(b));
        if sa >= 0.0 {
            out.push(a);
        }
        if (sa >= 0.0) != (sb >= 0.0) {
            let t = sa / (sa - sb);
            out.push([0, 1, 2].map(|k| a[k] + t * (b[k] - a[k])));
        }
    }
    out
}
