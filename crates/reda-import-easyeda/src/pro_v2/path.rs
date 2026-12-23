//! Pro's polygon paths (PCB format V2.2, "polygon system") and its arcs.
//!
//! A **single polygon** is one of:
//!
//! - `[x, y, "L", x, y, x, y, …]`: lines from point to point (numbers right after the
//!   start are lines too);
//! - `… "ARC", angle, x, y` (or `"CARC"`): an arc from the current point to (x, y)
//!   sweeping `angle` degrees, counter-clockwise positive;
//! - `… "C", x1, y1, x2, y2, x3, y3`: a cubic Bézier, drawn as a line to its end and
//!   counted, since REDA's shapes have no curves;
//! - `["R", x, y, width, height, rotation, isCCW?, round?]`: a rectangle from its top-left
//!   corner, turned about it;
//! - `["CIRCLE", cx, cy, r, isCCW?]`.
//!
//! A **complex polygon** is a list of single polygons, combined by the nonzero rule.

use reda_model::Shape;
use reda_model::geom::{Millideg, Nm, Point};
use serde_json::Value;

use crate::number::{Frame, value};

type Xy = (f64, f64);

/// One piece of a single polygon, in REDA's frame (nm as floats, y up).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Piece {
    Line(Xy, Xy),
    /// From, to and the sweep in degrees, counter-clockwise positive.
    Arc(Xy, Xy, f64),
}

/// A single polygon as read.
#[derive(Clone, Debug, PartialEq)]
pub enum Single {
    Path(Vec<Piece>),
    /// A rectangle's four corners, in order.
    Rect([Xy; 4], bool),
    Circle(Xy, f64),
}

/// What a path held beyond its shape: curves drawn as lines and rounded corners drawn
/// square.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lost {
    pub curves: usize,
    pub rounded: usize,
}

/// Reads one single polygon; `None` when it is not one.
pub fn single(items: &[Value], frame: &Frame, lost: &mut Lost) -> Option<Single> {
    let n = |i: usize| items.get(i).and_then(value);
    match items.first().and_then(Value::as_str) {
        Some("R") => {
            if n(7).is_some_and(|r| r > 0.0) {
                lost.rounded += 1;
            }
            let rotation = n(5).unwrap_or(0.0);
            return Some(rect(frame, (n(1)?, n(2)?), (n(3)?, n(4)?), rotation));
        }
        Some("CIRCLE") => {
            let r = frame.unit * n(3)?.abs();
            return Some(Single::Circle(frame.point_f(n(1)?, n(2)?), r));
        }
        _ => {}
    }
    let mut at = frame.point_f(n(0)?, n(1)?);
    let mut pieces = Vec::new();
    let mut i = 2;
    let mut mode = "L";
    while i < items.len() {
        if let Some(command) = items[i].as_str() {
            mode = match command {
                "L" | "ARC" | "CARC" | "C" => command,
                _ => return None,
            };
            i += 1;
            continue;
        }
        match mode {
            "ARC" | "CARC" => {
                let (angle, x, y) = (n(i)?, n(i + 1)?, n(i + 2)?);
                let to = frame.point_f(x, y);
                pieces.push(Piece::Arc(at, to, angle));
                at = to;
                i += 3;
            }
            "C" => {
                let to = frame.point_f(n(i + 4)?, n(i + 5)?);
                n(i + 3)?;
                lost.curves += 1;
                pieces.push(Piece::Line(at, to));
                at = to;
                i += 6;
            }
            _ => {
                let to = frame.point_f(n(i)?, n(i + 1)?);
                pieces.push(Piece::Line(at, to));
                at = to;
                i += 2;
            }
        }
    }
    Some(Single::Path(pieces))
}

/// The rectangle from corner `at` (file units) `size` wide and high, turned `rotation`
/// degrees about that corner.
pub fn rect(frame: &Frame, at: Xy, size: Xy, rotation: f64) -> Single {
    let ((x, y), (w, h)) = (at, size);
    let corners =
        [(x, y), (x + w, y), (x + w, y + h), (x, y + h)].map(|(cx, cy)| frame.point_f(cx, cy));
    let origin = frame.point_f(x, y);
    let turned = corners.map(|c| turn(c, origin, rotation));
    let square = (rotation / 90.0 - (rotation / 90.0).round()).abs() < 1e-9;
    Single::Rect(turned, square)
}

/// A complex polygon's single polygons: a list of them, or one alone.
pub fn complex(items: &[Value], frame: &Frame, lost: &mut Lost) -> Option<Vec<Single>> {
    if items.first().is_some_and(Value::is_array) {
        items
            .iter()
            .map(|p| single(p.as_array()?, frame, lost))
            .collect()
    } else {
        Some(vec![single(items, frame, lost)?])
    }
}

fn turn(p: Xy, about: Xy, degrees: f64) -> Xy {
    let (s, c) = degrees.to_radians().sin_cos();
    let (dx, dy) = (p.0 - about.0, p.1 - about.1);
    (about.0 + dx * c - dy * s, about.1 + dx * s + dy * c)
}

fn point(p: Xy) -> Point {
    Point::new(Nm(p.0.round() as i64), Nm(p.1.round() as i64))
}

/// The arc from `from` to `to` sweeping `degrees` (counter-clockwise positive), or a line
/// when it sweeps nothing.
pub fn arc(from: Xy, to: Xy, degrees: f64) -> Shape {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let chord = dx.hypot(dy);
    let sweep = degrees.clamp(-360.0, 360.0);
    if chord < 1.0 || sweep.abs() < 1e-6 || sweep.abs() > 360.0 - 1e-6 {
        return Shape::Line {
            start: point(from),
            end: point(to),
        };
    }
    // The centre is off the chord's middle along its left normal, by half the chord over
    // tan(sweep / 2): left for a counter-clockwise arc, right for a clockwise one.
    let d = chord / 2.0 / (sweep / 2.0).to_radians().tan();
    let normal = (-dy / chord, dx / chord);
    let centre = (
        (from.0 + to.0) / 2.0 + d * normal.0,
        (from.1 + to.1) / 2.0 + d * normal.1,
    );
    Shape::Arc {
        center: point(centre),
        start: point(from),
        sweep: Millideg((sweep * 1000.0).round() as i64),
    }
}

/// The arc from `from` through `via` to `to`, or a line when the three are in a row.
pub fn arc_through(from: Xy, via: Xy, to: Xy) -> Shape {
    let (ax, ay) = from;
    let (bx, by) = via;
    let (cx, cy) = to;
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    let span = (bx - ax).hypot(by - ay).max((cx - ax).hypot(cy - ay));
    if d.abs() < 1e-9 * span * span.max(1.0) {
        return Shape::Line {
            start: point(from),
            end: point(to),
        };
    }
    let (a2, b2, c2) = (ax * ax + ay * ay, bx * bx + by * by, cx * cx + cy * cy);
    let centre = (
        (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d,
        (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d,
    );
    let angle = |p: Xy| (p.1 - centre.1).atan2(p.0 - centre.0).to_degrees();
    let start = angle(from);
    let to_end = (angle(to) - start).rem_euclid(360.0);
    let to_via = (angle(via) - start).rem_euclid(360.0);
    let sweep = if to_via < to_end {
        to_end
    } else {
        to_end - 360.0
    };
    Shape::Arc {
        center: point(centre),
        start: point(from),
        sweep: Millideg((sweep * 1000.0).round() as i64),
    }
}

/// The shapes a single polygon draws as an outline (`fill` false) or a filled region.
/// A filled path is one Polygon, its arcs flattened.
pub fn shapes(single: &Single, fill: bool) -> Vec<Shape> {
    match single {
        Single::Circle(centre, r) => vec![Shape::Circle {
            center: point(*centre),
            radius: Nm(r.round() as i64),
        }],
        Single::Rect(corners, true) => {
            let xs = corners.map(|c| c.0);
            let ys = corners.map(|c| c.1);
            let min = |v: [f64; 4]| v.iter().copied().fold(f64::INFINITY, f64::min);
            let max = |v: [f64; 4]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            vec![Shape::Rect {
                start: point((min(xs), max(ys))),
                end: point((max(xs), min(ys))),
            }]
        }
        Single::Rect(corners, false) => {
            let points: Vec<Point> = corners.iter().map(|c| point(*c)).collect();
            outline_or_fill(points, fill)
        }
        Single::Path(pieces) if fill => {
            let mut points = Vec::new();
            for piece in pieces {
                match *piece {
                    Piece::Line(a, b) => {
                        points.push(point(a));
                        points.push(point(b));
                    }
                    Piece::Arc(a, b, degrees) => points.extend(flatten(a, b, degrees)),
                }
            }
            outline_or_fill(points, true)
        }
        Single::Path(pieces) => pieces
            .iter()
            .map(|piece| match *piece {
                Piece::Line(a, b) => Shape::Line {
                    start: point(a),
                    end: point(b),
                },
                Piece::Arc(a, b, degrees) => arc(a, b, degrees),
            })
            .filter(|s| !matches!(s, Shape::Line { start, end } if start == end))
            .collect(),
    }
}

fn outline_or_fill(mut points: Vec<Point>, fill: bool) -> Vec<Shape> {
    points.dedup();
    if points.len() > 2 && points.first() == points.last() {
        points.pop();
    }
    if points.len() < 3 {
        return Vec::new();
    }
    if fill {
        return vec![Shape::Polygon { points }];
    }
    points.push(points[0]);
    points
        .windows(2)
        .map(|w| Shape::Line {
            start: w[0],
            end: w[1],
        })
        .collect()
}

/// An arc's points at most 10 degrees apart, both ends included.
fn flatten(from: Xy, to: Xy, degrees: f64) -> Vec<Point> {
    let Shape::Arc { center, sweep, .. } = arc(from, to, degrees) else {
        return vec![point(from), point(to)];
    };
    let c = (center.x.0 as f64, center.y.0 as f64);
    let r = (from.0 - c.0).hypot(from.1 - c.1);
    let a0 = (from.1 - c.1).atan2(from.0 - c.0);
    let sweep = (sweep.0 as f64 / 1000.0).to_radians();
    let steps = ((sweep.abs().to_degrees() / 10.0).ceil() as usize).max(1);
    let mut out: Vec<Point> = (0..steps)
        .map(|k| {
            let a = a0 + sweep * k as f64 / steps as f64;
            point((c.0 + r * a.cos(), c.1 + r * a.sin()))
        })
        .collect();
    out.push(point(to));
    out
}
