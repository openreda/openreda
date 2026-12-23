//! Numbers in EasyEDA files and the frame they are turned into REDA's by.

use reda_model::geom::{Millideg, Nm, Point};

/// One EasyEDA Std unit, 10 mil, in nm.
pub const STD_UNIT: f64 = 254_000.0;

/// One unit of an EasyEDA Pro footprint and of its 3D transform, 1 mil, in nm.
pub const PRO_FOOTPRINT_UNIT: f64 = 25_400.0;

/// One unit of an EasyEDA Pro symbol, 0.01 inch, in nm.
pub const PRO_SYMBOL_UNIT: f64 = 254_000.0;

/// The largest magnitude a coordinate may have, in file units: anything larger is a broken
/// or hostile file, and would overflow nm arithmetic.
const LIMIT: f64 = 1.0e7;

/// A decimal number as EasyEDA writes them, if it is one and in range. Surrounding space
/// and a trailing unit (`7pt`, `2px`) are ignored.
pub fn num(text: &str) -> Option<f64> {
    let text = text.trim();
    let text = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let v: f64 = text.parse().ok()?;
    (v.is_finite() && v.abs() <= LIMIT).then_some(v)
}

/// A JSON number, or a string holding one, if it is in range.
pub fn value(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64().filter(|v| v.is_finite() && v.abs() <= LIMIT),
        serde_json::Value::String(s) => num(s),
        _ => None,
    }
}

/// `v` units as nm, at `unit` nm per unit.
pub fn length(v: f64, unit: f64) -> Nm {
    Nm((v * unit).round() as i64)
}

/// `degrees` as millidegrees.
pub fn degrees(degrees: f64) -> Millideg {
    Millideg((degrees * 1000.0).round() as i64)
}

/// Every number in a list such as `"10 20 30,40"`, or `None` if any is not one.
pub fn list(text: &str) -> Option<Vec<f64>> {
    text.split([' ', ','])
        .filter(|s| !s.is_empty())
        .map(num)
        .collect()
}

/// A document's frame: its origin on the canvas and its unit. Canvas y points down;
/// REDA's points up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub origin: (f64, f64),
    /// nm per file unit.
    pub unit: f64,
}

impl Frame {
    /// Canvas point (`x`, `y`) in REDA's frame.
    pub fn point(&self, x: f64, y: f64) -> Point {
        Point::new(
            length(x - self.origin.0, self.unit),
            length(-(y - self.origin.1), self.unit),
        )
    }

    /// Canvas point (`x`, `y`) in REDA's frame, in nm as floats (for arc centres).
    pub fn point_f(&self, x: f64, y: f64) -> (f64, f64) {
        (
            (x - self.origin.0) * self.unit,
            -(y - self.origin.1) * self.unit,
        )
    }

    /// A length in file units.
    pub fn length(&self, v: f64) -> Nm {
        length(v, self.unit)
    }

    /// Canvas points from a flat list of x, y pairs; `None` for an odd count.
    pub fn points(&self, values: &[f64]) -> Option<Vec<Point>> {
        if !values.len().is_multiple_of(2) {
            return None;
        }
        Some(
            values
                .chunks(2)
                .map(|xy| self.point(xy[0], xy[1]))
                .collect(),
        )
    }
}
