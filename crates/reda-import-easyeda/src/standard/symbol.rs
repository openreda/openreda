//! Std symbol primitives: Pins (`P`, seven `^^` segments) and the drawing (`R`, `PL`,
//! `PG`, `PT`, `A`, `C`, `E`, `L`, `T`). Each document is one Unit.
//!
//! A Pin's first segment is `P~show~type~spice~x~y~rotation~id~locked`, then the pin
//! dot (`x~y`, the connection end), its line as path data (from the dot towards the
//! body), the name and the number (`visible~x~y~rotation~text~…`), the inversion dot
//! (`visible~x~y`) and the clock wedge (`visible~path`).

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{InsideEdge, OutsideEdge, PinType, Shape};

use super::Doc;
use crate::number::{Frame, list, num};
use crate::source::{Drops, Graphic, PinSource, SymbolSource, UnitSource};
use crate::svg_path;

/// A line given width 0: 1 unit (10 mil).
const DEFAULT_WIDTH: f64 = 1.0;

/// Text without a size: 7 pt, drawn 7 units high as EasyEDA's canvas does.
const DEFAULT_TEXT: f64 = 7.0;

pub(super) fn read(units: &[Doc], dropped: &mut Drops, warnings: &mut Vec<String>) -> SymbolSource {
    SymbolSource {
        units: units
            .iter()
            .map(|doc| read_unit(doc, dropped, warnings))
            .collect(),
    }
}

fn read_unit(doc: &Doc, dropped: &mut Drops, warnings: &mut Vec<String>) -> UnitSource {
    let mut unit = UnitSource::default();
    let frame = &doc.frame;
    for shape in &doc.shapes {
        let fields: Vec<&str> = shape.split('~').collect();
        let read = match fields[0] {
            "P" => read_pin(shape, frame, warnings).map(|p| unit.pins.push(p)),
            "R" | "PL" | "PG" | "PT" | "A" | "C" | "E" | "L" | "T" => {
                read_graphic(&fields, frame, &mut unit.graphics, dropped, warnings)
            }
            "I" => {
                dropped.add("symbol image");
                Some(())
            }
            other => {
                dropped.add(format!("symbol {other}"));
                Some(())
            }
        };
        if read.is_none() {
            dropped.add(format!("unreadable symbol {}", fields[0]));
        }
    }
    unit
}

fn visible(flag: Option<&&str>) -> bool {
    !matches!(flag.map(|f| f.trim()), None | Some("" | "0" | "none"))
}

fn pin_type(code: &str, number: &str, warnings: &mut Vec<String>) -> PinType {
    match code.trim() {
        "1" => PinType::Input,
        "2" => PinType::Output,
        "3" => PinType::Bidirectional,
        // 0 is unspecified; readers disagree on 4 (power or passive), which is Passive.
        "0" | "" | "4" => PinType::Passive,
        other => {
            warnings.push(format!(
                "pin {number:?}: unknown electrical type {other:?}, imported as Passive"
            ));
            PinType::Passive
        }
    }
}

fn read_pin(shape: &str, frame: &Frame, warnings: &mut Vec<String>) -> Option<PinSource> {
    let segments: Vec<Vec<&str>> = shape.split("^^").map(|s| s.split('~').collect()).collect();
    let config = segments.first()?;
    let field = |segment: usize, index: usize| -> Option<&str> {
        segments.get(segment).and_then(|s| s.get(index)).copied()
    };
    let number = field(4, 4).unwrap_or("").trim().to_owned();
    let name = field(3, 4).unwrap_or("").trim().to_owned();
    let dot = match (field(1, 0).and_then(num), field(1, 1).and_then(num)) {
        (Some(x), Some(y)) => (x, y),
        _ => (num(config.get(4)?)?, num(config.get(5)?)?),
    };
    let at = frame.point(dot.0, dot.1);
    let end = field(2, 0)
        .and_then(svg_path::parse)
        .and_then(|path| path.points().last().copied())
        .filter(|end| *end != dot);
    let (length, rotation) = match end {
        Some((x, y)) => {
            let end = frame.point_f(x, y);
            let start = frame.point_f(dot.0, dot.1);
            let (dx, dy) = (end.0 - start.0, end.1 - start.1);
            let degrees = dy.atan2(dx).to_degrees().rem_euclid(360.0);
            (
                Nm(dx.hypot(dy).round() as i64),
                Millideg(((degrees * 1000.0).round() as i64).rem_euclid(360_000)),
            )
        }
        None => {
            warnings.push(format!(
                "pin {number:?} has no line to read its length and direction from; it was \
                 imported 10 units (100 mil) long, pointing right"
            ));
            (frame.length(10.0), Millideg(0))
        }
    };
    Some(PinSource {
        electrical_type: pin_type(config.get(2).copied().unwrap_or(""), &number, warnings),
        name,
        number,
        at,
        rotation,
        length,
        name_visible: visible(segments.get(3).and_then(|s| s.first())),
        number_visible: visible(segments.get(4).and_then(|s| s.first())),
        outside_edge: visible(segments.get(5).and_then(|s| s.first())).then_some(OutsideEdge::Dot),
        inside_edge: visible(segments.get(6).and_then(|s| s.first())).then_some(InsideEdge::Clock),
    })
}

/// Whether a fill colour fills: anything but `none` or empty.
fn fills(colour: Option<&&str>) -> bool {
    !matches!(
        colour.map(|c| c.trim().to_ascii_lowercase()).as_deref(),
        None | Some("" | "none")
    )
}

fn width(frame: &Frame, field: Option<&&str>) -> Nm {
    let w = field.and_then(|f| num(f)).filter(|w| *w > 0.0);
    frame.length(w.unwrap_or(DEFAULT_WIDTH))
}

/// Lines through `points`, or a Polygon when it is closed or filled.
pub(crate) fn polyline(mut points: Vec<Point>, closed: bool, fill: bool) -> Vec<Shape> {
    points.dedup();
    let closes = points.len() > 2 && points.first() == points.last();
    if (closed || closes || fill) && points.len() > 2 {
        if closes {
            points.pop();
        }
        if fill {
            return vec![Shape::Polygon { points }];
        }
        points.push(points[0]);
    }
    points
        .windows(2)
        .map(|w| Shape::Line {
            start: w[0],
            end: w[1],
        })
        .collect()
}

fn read_graphic(
    fields: &[&str],
    frame: &Frame,
    out: &mut Vec<Graphic>,
    dropped: &mut Drops,
    warnings: &mut Vec<String>,
) -> Option<()> {
    let get = |i: usize| fields.get(i).copied().unwrap_or("");
    let n = |i: usize| num(get(i));
    let mut push = |shapes: Vec<Shape>, width: Nm, fill: bool| {
        out.extend(
            shapes
                .into_iter()
                .map(|shape| Graphic { shape, width, fill }),
        );
    };
    match fields[0] {
        // R~x~y~rx~ry~width~height~stroke~strokeWidth~style~fill~id~locked
        "R" => {
            let (x, y, w, h) = (n(1)?, n(2)?, n(5)?, n(6)?);
            if n(3).is_some_and(|r| r > 0.0) || n(4).is_some_and(|r| r > 0.0) {
                warnings.push("a rectangle's rounded corners were drawn square".into());
            }
            let shape = Shape::Rect {
                start: frame.point(x, y),
                end: frame.point(x + w, y + h),
            };
            push(
                vec![shape],
                width(frame, fields.get(8)),
                fills(fields.get(10)),
            );
        }
        // PL / PG~points~stroke~strokeWidth~style~fill~id~locked
        "PL" | "PG" => {
            let points = frame.points(&list(get(1))?)?;
            let fill = fills(fields.get(5));
            push(
                polyline(points, fields[0] == "PG", fill),
                width(frame, fields.get(3)),
                fill,
            );
        }
        // PT~path~stroke~strokeWidth~style~fill~id~locked
        // A~path~helperDots~stroke~strokeWidth~style~fill~id~locked
        "PT" | "A" => {
            let (d, w, f) = if fields[0] == "PT" {
                (1, 3, 5)
            } else {
                (1, 4, 6)
            };
            let path = svg_path::parse(get(d))?;
            let fill = fills(fields.get(f));
            let drawn = svg_path::shapes(&path, frame, fill);
            for _ in 0..path.curves {
                dropped.add("symbol curve, drawn as a line");
            }
            for _ in 0..drawn.elliptical {
                dropped.add("symbol elliptical arc");
            }
            push(drawn.shapes, width(frame, fields.get(w)), fill);
        }
        // C~cx~cy~r~stroke~strokeWidth~style~fill~id~locked
        "C" => {
            let shape = Shape::Circle {
                center: frame.point(n(1)?, n(2)?),
                radius: frame.length(n(3)?.abs()),
            };
            push(
                vec![shape],
                width(frame, fields.get(5)),
                fills(fields.get(7)),
            );
        }
        // E~cx~cy~rx~ry~stroke~strokeWidth~style~fill~id~locked
        "E" => {
            let (rx, ry) = (n(3)?.abs(), n(4)?.abs());
            if (rx - ry).abs() > 1e-9 {
                dropped.add("symbol ellipse");
                return Some(());
            }
            let shape = Shape::Circle {
                center: frame.point(n(1)?, n(2)?),
                radius: frame.length(rx),
            };
            push(
                vec![shape],
                width(frame, fields.get(6)),
                fills(fields.get(8)),
            );
        }
        // L~x1~y1~x2~y2~stroke~strokeWidth~style~fill~id~locked
        "L" => {
            let shape = Shape::Line {
                start: frame.point(n(1)?, n(2)?),
                end: frame.point(n(3)?, n(4)?),
            };
            push(vec![shape], width(frame, fields.get(6)), false);
        }
        // T~mark~x~y~rotation~color~font~size~weight~style~baseline~type~text~visible~…
        "T" => {
            // The name, prefix and package marks show the Part's fields, which REDA's
            // Symbols place for themselves.
            if get(1) != "L" || !visible(fields.get(13)) {
                return Some(());
            }
            let text = get(12);
            if text.is_empty() {
                return Some(());
            }
            let size = n(7).filter(|s| *s > 0.0).unwrap_or(DEFAULT_TEXT);
            let shape = Shape::Text {
                at: frame.point(n(2)?, n(3)?),
                text: reda_model::text::escape(text).into_owned(),
                size: frame.length(size),
                rotation: crate::number::degrees(n(4).unwrap_or(0.0)).normalized(),
            };
            push(vec![shape], frame.length(DEFAULT_WIDTH), false);
        }
        _ => {}
    }
    Some(())
}
