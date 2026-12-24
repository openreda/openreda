//! Solids swept along a trace on a surface, and trimmed surfaces pushed along a vector,
//! with the numbers of the format's own trials. None is a real part.

use std::f64::consts::TAU;

use serde_json::{Value, json};

use super::{BLACK, STATE, TIN, all, cad, id, number};
use crate::files::{Document, Rows};

/// The surface a trace or a trim lies on.
pub const SUPPORT: u32 = 0x400;
/// The solid, or the wire of [`winding`].
pub const SWEPT: u32 = 0x401;
/// The insulation of [`winding`], and where it is placed.
pub const JACKET: u32 = 0x402;
pub const JACKET_AT: u32 = 0x403;

/// How far a winding climbs for each turn, in nm.
pub const PITCH: i64 = 500_000;

fn row(solid: Value, surface: Value) -> Rows {
    let mut rows = cad(solid);
    let support = json!({"id": id(SUPPORT), "type": "support", "surface": surface});
    rows.table(Document::Geometry).push(support);
    rows
}

/// A round section of these radii along `uv` on `surface`, over 0 to 1.
pub fn round(surface: Value, uv: Value, radii: [i64; 2], tails: [i64; 2]) -> Rows {
    row(sweep(SWEPT, uv, radii, tails), surface)
}

fn sweep(n: u32, uv: Value, radii: [i64; 2], tails: [i64; 2]) -> Value {
    json!({
        "id": id(n), "type": "roundSweep", "radii": radii, "tails": tails,
        "frame": "normal", "caps": "planar",
        "trace": {"type": "trace", "support": id(SUPPORT), "uv": uv, "interval": [0, 1]},
    })
}

/// The frame of the Model itself.
pub fn upright() -> Value {
    json!({"origin": [0, 0, 0], "x": [1, 0, 0], "y": [0, 1, 0]})
}

pub fn drum(radius: i64) -> Value {
    json!({"type": "cylinder", "frame": upright(), "radius": radius})
}

/// So many turns round [`drum`], each [`PITCH`] above the last.
pub fn turns(count: i64) -> Value {
    json!({
        "type": "line", "origin": [0, 0],
        "direction": [number(TAU * count as f64), PITCH * count],
    })
}

/// A wire 0.2 mm across, wound four times round a 1 mm drum, in insulation 20 µm thick.
pub fn winding() -> Rows {
    let mut rows = round(drum(1_000_000), turns(4), [0, 100_000], [0, 0]);
    rows.table(Document::Geometry).extend([
        sweep(JACKET, turns(4), [100_000, 120_000], [0, 0]),
        json!({
            "id": id(JACKET_AT), "type": "instance", "nm": [0, 0, 0], "target": id(JACKET),
            "turn": 0,
        }),
    ]);
    rows.table(Document::Surfaces)[0]["material"] = id(TIN).into();
    rows.table(Document::Surfaces)
        .push(all(0x404, JACKET, BLACK));
    rows.row(Document::Configurations, STATE)["roots"] = json!([id(0x101), id(JACKET_AT)]);
    rows
}

/// A rational surface over 0 to 4 both ways: X goes from 0 to 4 mm, Y is the second
/// parameter, and Z leaves zero by some 0.3 mm. At the inner knot X is 5/3 mm.
pub fn sheet() -> Value {
    let pole = |x: i64, y: i64, z: i64, w: i64| json!([x * 1_000_000, y * 1_000_000, z, w]);
    json!({
        "type": "spline",
        "u": {"degree": 2, "knots": [[0, 3], [2, 1], [4, 3]], "periodic": false},
        "v": {"degree": 1, "knots": [[0, 2], [4, 2]], "periodic": false},
        "poles": [
            [pole(0, 0, 0, 1), pole(0, 4, 0, 1)],
            [pole(1, 0, 0, 2), pole(1, 4, 400_000, 2)],
            [pole(3, 0, 200_000, 1), pole(3, 4, 0, 1)],
            [pole(4, 0, 0, 1), pole(4, 4, 0, 1)],
        ],
    })
}

fn span(origin: [i64; 2], direction: [i64; 2]) -> Value {
    json!({
        "uv": {"type": "line", "origin": origin, "direction": direction}, "interval": [0, 1],
    })
}

/// A trimmed surface pushed along `vector` (nm).
pub fn pushed(surface: Value, loops: Value, vector: [i64; 3], allowance: i64) -> Rows {
    let solid = json!({
        "id": id(SWEPT), "type": "traceExtrusion", "support": id(SUPPORT), "loops": loops,
        "vector": vector, "allowanceNm": allowance,
    });
    row(solid, surface)
}

/// A piece of [`sheet`] with four sides, one of them aslant, 1 mm thick; with a round hole
/// in its parameters when `hole` is set.
pub fn trimmed(hole: bool, allowance: i64) -> Rows {
    let mut loops = vec![json!([
        span([0, 0], [4, 0]),
        span([4, 0], [0, 2]),
        span([4, 2], [-4, 2]),
        span([0, 4], [0, -4]),
    ])];
    if hole {
        loops.push(json!([{
            "uv": {
                "type": "conic", "kind": "ellipse", "center": [2, 1], "x": ["1/4", 0],
                "y": [0, "-1/4"],
            },
            "interval": [0, number(TAU)],
        }]));
    }
    pushed(sheet(), loops.into(), [0, 0, 1_000_000], allowance)
}
