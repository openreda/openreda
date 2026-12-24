//! An Extruded Body as one of REDA's own Models: the native single-extrusion construction.
//! A Footprint stores only what was drawn, so
//! this follows from the outline, the two heights and the look alone, and is never stored.
//! The outline's points and the circle keep their exact coordinates.

use reda_model::geom::Point;
use reda_model::{BodyOutline, ExtrudedBody, Uuid};
use serde_json::{Value, json};

use crate::files::{Document, Rows};
use crate::{Package, sha256_hex};

/// How the Body's Material looks: the terms a package's `materials` are written in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Linear light, 0 to 1.
    pub base: [f64; 3],
    pub roughness: f64,
    pub metallic: f64,
    pub opacity: f64,
}

/// The UUID of the object with `role` in the construction of the Body `body`. It doesn't
/// depend on the Body's values, so an edit keeps it.
pub fn id(body: Uuid, role: &str) -> Uuid {
    body.named(&format!("reda/format5/extrusion/{role}"))
}

/// The construction of `body`: a prism or a cylinder from 0 up to its height, placed at its
/// bottom. `Err` says why its outline makes no exact solid, such as one that crosses itself.
pub fn package(body: &ExtrudedBody, look: &Look) -> Result<Package, String> {
    if let Some(problem) = body.no_solid() {
        return Err(problem);
    }
    let reading = crate::read(rows(body, look).seal());
    let refusal = reading.refusals().next().map(|issue| issue.message.clone());
    (reading.package).ok_or_else(|| refusal.unwrap_or_else(|| "its outline makes no solid".into()))
}

/// Where the construction lies in the Footprint: its bottom, and a circle's centre, in nm.
pub fn offset(body: &ExtrudedBody) -> [i64; 3] {
    let at = match &body.outline {
        BodyOutline::Polygon { .. } => Point::default(),
        BodyOutline::Circle { center, .. } => *center,
    };
    [at.x.0, at.y.0, body.bottom.0]
}

fn rows(body: &ExtrudedBody, look: &Look) -> Rows {
    let id = |role| id(body.uuid, role).to_string();
    let depth = body.top.0 - body.bottom.0;
    let shape = match &body.outline {
        BodyOutline::Polygon { points } => {
            json!({"id": id("solid"), "type": "prism", "depth": depth, "profile": profile(points)})
        }
        BodyOutline::Circle { radius, .. } => {
            json!({"id": id("solid"), "type": "cylinder", "depth": depth, "radius": radius.0})
        }
    };
    let occurrence = json!({
        "id": id("occurrence"), "type": "instance", "target": id("solid"), "turn": 0,
        "nm": offset(body),
    });
    let percent = |v: f64| number(v * 100.0);
    let mut material = json!({
        "id": id("material"), "base": look.base.map(percent), "rough": percent(look.roughness),
        "metal": percent(look.metallic),
    });
    if look.opacity < 1.0 {
        material["opacity"] = percent(look.opacity);
    }
    let manifest = json!({
        "id": id("model"), "units": "nm", "tolerance": 1,
        "required": ["exact1", "layers2", "states1", "texture1"],
        "inputs": sha256_hex(body.uuid.to_string().as_bytes()),
    });
    let evidence = json!({
        "id": id("evidence"), "maker": "REDA", "document": "none", "revision": "1",
        "title": "An outline drawn in a Footprint", "url": "none", "drawing": "none",
        "claims": ["the outline, the heights and the Material are as drawn"],
    });
    let mut rows = Rows::default();
    for (document, format, table) in [
        (Document::Package, 2, vec![manifest]),
        (Document::Geometry, 1, vec![shape, occurrence]),
        (Document::Contacts, 1, Vec::new()),
        (
            Document::Configurations,
            1,
            vec![json!({
                "id": id("configuration"), "name": "Default", "roots": [id("occurrence")],
            })],
        ),
        (
            Document::Surfaces,
            2,
            vec![json!({
                "id": id("region"), "solid": id("solid"), "scope": "all",
                "material": id("material"),
            })],
        ),
        (Document::Materials, 2, vec![material]),
        (Document::Evidence, 2, vec![evidence]),
    ] {
        rows.documents.insert(document, (format, table));
    }
    rows
}

/// The outline's corners counter-clockwise, without a corner that repeats the one before it.
fn profile(points: &[Point]) -> Vec<[i64; 2]> {
    let mut corners: Vec<[i64; 2]> = points.iter().map(|p| [p.x.0, p.y.0]).collect();
    corners.dedup();
    while corners.len() > 1 && corners.first() == corners.last() {
        corners.pop();
    }
    let n = corners.len();
    let twice_area: i128 = (0..n)
        .map(|i| {
            (
                corners[i].map(i128::from),
                corners[(i + 1) % n].map(i128::from),
            )
        })
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum();
    if twice_area < 0 {
        corners.reverse();
    }
    corners
}

/// `v` to a thousandth, as a package writes a number: whole when it is.
fn number(v: f64) -> Value {
    let v = (v * 1e3).round() / 1e3;
    match v.fract() == 0.0 {
        true => json!(v as i64),
        false => json!(format!("f:{:016x}", v.to_bits())),
    }
}
