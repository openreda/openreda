//! The Std footprint's 3D model: an `SVGNODE` on layer 19 whose `attrs` carry
//! `c_etype: "outline3D"`, the model's `uuid` and `title`, and its placement:
//! `c_origin` ("x,y", the canvas point the model's XY centre goes to), `z` (its height
//! offset), `c_rotation` ("x,y,z" degrees) and `c_width` / `c_height` (its fitted size in
//! x and y), all in Std units.

use serde_json::Value;

use crate::number::{Frame, list, num};
use crate::placement::EasyedaTransform;
use crate::source::ModelRef;

fn text(attrs: &Value, key: &str) -> String {
    match attrs.get(key) {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub(super) fn read(attrs: &Value, frame: &Frame) -> Option<ModelRef> {
    let mm = |units: f64| units * frame.unit / 1e6;
    let value = |key: &str| num(&text(attrs, key));
    let origin = list(&text(attrs, "c_origin"))
        .filter(|v| v.len() == 2)
        .map_or(frame.origin, |v| (v[0], v[1]));
    let (x, y) = frame.point_f(origin.0, origin.1);
    let rotation = list(&text(attrs, "c_rotation"))
        .filter(|v| v.len() == 3)
        .unwrap_or_else(|| vec![0.0; 3]);
    Some(ModelRef {
        title: text(attrs, "title"),
        uuid: text(attrs, "uuid"),
        transform: EasyedaTransform {
            size: [
                mm(value("c_width").unwrap_or(0.0).abs()),
                mm(value("c_height").unwrap_or(0.0).abs()),
                0.0,
            ],
            rotation: [rotation[0], rotation[1], rotation[2]],
            offset: [x / 1e6, y / 1e6, mm(value("z").unwrap_or(0.0))],
        },
    })
}
