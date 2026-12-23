//! A Pro v2 symbol (`.esym`, schematic format V2.2), in 0.01 inch.
//!
//! Each `["PART", id, {BBOX}]` opens a Unit; everything up to the next `PART` belongs to
//! it. A Pin is `["PIN", id, display, electric, x, y, length, rotation, colour, shape,
//! locked]`: (x, y) is the end away from the body, the Pin runs `length` from it along
//! `rotation` (0, 90, 180 or 270), `electric` is 0 unknown, 1 input, 2 output, 3
//! bidirectional, and `shape` has bit 1 for a clock and bit 2 for a dot. Its name, number
//! and (in newer files) type are `["ATTR", id, pinId, "NAME" | "NUMBER" | "Pin Type",
//! value, showKey, showValue, x, y, rotation, fontStyle, locked]` records.
//!
//! Drawing: `RECT` (two corners, corner radii, rotation about the first), `POLY` (points,
//! closed), `CIRCLE`, `ARC` (start, a point on it, end) and `TEXT`, each naming a
//! `LINESTYLE` (colour, dash, fill colour, width) or `FONTSTYLE`.

use std::collections::HashMap;

use reda_model::{InsideEdge, OutsideEdge, PinType, Shape};
use serde_json::Value;

use super::doc::{Doc, Record};
use super::path;
use crate::number::{Frame, PRO_SYMBOL_UNIT, degrees, value};
use crate::source::{Drops, Graphic, PinSource, SymbolSource, UnitSource};

/// A line whose style gives no width: 1 unit (10 mil).
const DEFAULT_WIDTH: f64 = 1.0;

/// Text whose style gives no size: 7 units, as EasyEDA's default font style.
const DEFAULT_TEXT: f64 = 7.0;

/// A symbol as read.
#[derive(Clone, Debug, Default)]
pub struct Read {
    pub source: SymbolSource,
    /// The attributes the symbol itself carries (`ATTR`s owned by no primitive).
    pub attributes: Vec<(String, String)>,
    /// Each `PART`'s id, in order.
    pub parts: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
struct LineStyle {
    width: Option<f64>,
    fill: bool,
}

/// One `ATTR`: its key, value and whether the value shows.
struct Attr {
    key: String,
    value: String,
    shown: bool,
}

pub fn read(doc: &Doc, dropped: &mut Drops, warnings: &mut Vec<String>) -> Read {
    let origin = (
        doc.head_num(&["ORIGIN_X", "originX"]).unwrap_or(0.0),
        doc.head_num(&["ORIGIN_Y", "originY"]).unwrap_or(0.0),
    );
    let frame = Frame {
        origin,
        unit: PRO_SYMBOL_UNIT,
    };
    // Styles and attributes first: a style is file-wide, and a pin's ATTRs may follow it.
    let mut lines: HashMap<String, LineStyle> = HashMap::new();
    let mut fonts: HashMap<String, f64> = HashMap::new();
    let mut attrs: HashMap<String, Vec<Attr>> = HashMap::new();
    let mut out = Read::default();
    for r in &doc.records {
        match r.kind() {
            "LINESTYLE" => {
                let fill = r
                    .text(4)
                    .is_some_and(|c| !c.trim().is_empty() && !c.eq_ignore_ascii_case("none"));
                let width = r.num(5).filter(|w| *w > 0.0);
                lines.insert(r.text(1).unwrap_or_default(), LineStyle { width, fill });
            }
            "FONTSTYLE" => {
                // Two layouts are published (with and without a background colour); the
                // size is the first number after the colours and font name.
                if let Some(size) = r.0.iter().skip(3).find_map(|v| match v {
                    Value::Number(_) => value(v),
                    _ => None,
                }) {
                    fonts.insert(r.text(1).unwrap_or_default(), size);
                }
            }
            "ATTR" => {
                let parent = r.text(2).unwrap_or_default();
                let attr = Attr {
                    key: r.text(3).unwrap_or_default(),
                    value: r.text(4).unwrap_or_default(),
                    shown: r.flag(6).unwrap_or(true),
                };
                if parent.is_empty() {
                    if !attr.key.is_empty() {
                        out.attributes.push((attr.key, attr.value));
                    }
                } else {
                    attrs.entry(parent).or_default().push(attr);
                }
            }
            _ => {}
        }
    }
    let style = |r: &Record, i: usize| -> LineStyle {
        r.text(i)
            .and_then(|id| lines.get(&id).copied())
            .unwrap_or_default()
    };
    let width = |s: LineStyle| frame.length(s.width.unwrap_or(DEFAULT_WIDTH));
    let mut units: Vec<UnitSource> = Vec::new();
    for r in &doc.records {
        let kind = r.kind();
        if kind == "PART" {
            out.parts.push(r.text(1).unwrap_or_default());
            units.push(UnitSource::default());
            continue;
        }
        if matches!(
            kind,
            "LINESTYLE" | "FONTSTYLE" | "ATTR" | "GROUP" | "DOCTYPE" | "HEAD"
        ) {
            continue;
        }
        if units.is_empty() {
            units.push(UnitSource::default());
        }
        let unit = units.last_mut().expect("a unit");
        let mut push = |shapes: Vec<Shape>, s: LineStyle, fill: bool| {
            let w = width(s);
            unit.graphics
                .extend(shapes.into_iter().map(|shape| Graphic {
                    shape,
                    width: w,
                    fill,
                }));
        };
        let read = match kind {
            "PIN" => pin(r, &frame, &attrs, warnings).map(|p| match p {
                Some(p) => unit.pins.push(p),
                None => dropped.add("symbol PIN without a number"),
            }),
            "RECT" => (|| {
                let (x1, y1, x2, y2) = (r.num(2)?, r.num(3)?, r.num(4)?, r.num(5)?);
                if r.num(6).is_some_and(|v| v > 0.0) || r.num(7).is_some_and(|v| v > 0.0) {
                    warnings.push("a rectangle's rounded corners were drawn square".into());
                }
                let rotation = r.num(8).unwrap_or(0.0);
                let s = style(r, 9);
                let single = path::rect(&frame, (x1, y1), (x2 - x1, y2 - y1), rotation);
                push(path::shapes(&single, s.fill), s, s.fill);
                Some(())
            })(),
            "POLY" => (|| {
                let values = r.array(2)?;
                let closed = r.flag(3).unwrap_or(false);
                let s = style(r, 4);
                let points =
                    frame.points(&values.iter().map(value).collect::<Option<Vec<_>>>()?)?;
                push(
                    crate::standard::symbol::polyline(points, closed, s.fill),
                    s,
                    s.fill,
                );
                Some(())
            })(),
            "CIRCLE" => (|| {
                let s = style(r, 5);
                let shape = Shape::Circle {
                    center: frame.point(r.num(2)?, r.num(3)?),
                    radius: frame.length(r.num(4)?.abs()),
                };
                push(vec![shape], s, s.fill);
                Some(())
            })(),
            "ARC" => (|| {
                let f = |i: usize, j: usize| Some(frame.point_f(r.num(i)?, r.num(j)?));
                let shape = path::arc_through(f(2, 3)?, f(4, 5)?, f(6, 7)?);
                push(vec![shape], style(r, 8), false);
                Some(())
            })(),
            "TEXT" => (|| {
                let text = r.text(5).unwrap_or_default();
                if text.is_empty() {
                    return Some(());
                }
                let size = r
                    .text(6)
                    .and_then(|id| fonts.get(&id).copied())
                    .filter(|s| *s > 0.0)
                    .unwrap_or(DEFAULT_TEXT);
                let shape = Shape::Text {
                    at: frame.point(r.num(2)?, r.num(3)?),
                    text: reda_model::text::escape(&text).into_owned(),
                    size: frame.length(size),
                    rotation: degrees(r.num(4).unwrap_or(0.0)).normalized(),
                };
                push(vec![shape], LineStyle::default(), false);
                Some(())
            })(),
            "OBJ" => {
                dropped.add("symbol image");
                Some(())
            }
            other => {
                dropped.add(format!("symbol {other}"));
                Some(())
            }
        };
        if read.is_none() {
            dropped.add(format!("unreadable symbol {kind}"));
        }
    }
    out.source = SymbolSource { units };
    out
}

/// `name` with EasyEDA's overbar marks (`~` turns it on, the next `~` off) in REDA's form,
/// a backslash after each negated character: `~CS~` becomes `C\S\`.
fn overbar(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut on = false;
    for c in name.chars() {
        if c == '~' {
            on = !on;
            continue;
        }
        out.push(c);
        if on {
            out.push('\\');
        }
    }
    out
}

fn pin_type(
    code: Option<f64>,
    named: Option<&str>,
    number: &str,
    warnings: &mut Vec<String>,
) -> PinType {
    if let Some(name) = named.map(|n| n.trim().to_ascii_lowercase()) {
        let known = match name.as_str() {
            "in" | "input" => Some(PinType::Input),
            "out" | "output" => Some(PinType::Output),
            "bi" | "bidirectional" | "io" | "i/o" => Some(PinType::Bidirectional),
            "" | "passive" | "unknown" | "unspecified" | "undefined" => Some(PinType::Passive),
            "power" | "pwr" | "power in" | "power input" => Some(PinType::PowerIn),
            "power out" | "power output" => Some(PinType::PowerOut),
            "open collector" | "open drain" => Some(PinType::OpenCollector),
            "open emitter" | "open source" => Some(PinType::OpenEmitter),
            "tri-state" | "tristate" | "3-state" | "three-state" => Some(PinType::TriState),
            "nc" | "not connected" | "no connect" => Some(PinType::NotConnected),
            _ => None,
        };
        return known.unwrap_or_else(|| {
            warnings.push(format!(
                "pin {number:?}: unknown pin type {name:?}, imported as Passive"
            ));
            PinType::Passive
        });
    }
    match code.map(|c| c.round() as i64) {
        None | Some(0) => PinType::Passive,
        Some(1) => PinType::Input,
        Some(2) => PinType::Output,
        Some(3) => PinType::Bidirectional,
        Some(other) => {
            warnings.push(format!(
                "pin {number:?}: unknown electrical type {other}, imported as Passive"
            ));
            PinType::Passive
        }
    }
}

/// A Pin, `Some(None)` for one without a number, `None` when unreadable.
fn pin(
    r: &Record,
    frame: &Frame,
    attrs: &HashMap<String, Vec<Attr>>,
    warnings: &mut Vec<String>,
) -> Option<Option<PinSource>> {
    let id = r.text(1).unwrap_or_default();
    let own = attrs.get(&id).map(Vec::as_slice).unwrap_or_default();
    let attr = |key: &str| own.iter().find(|a| a.key.eq_ignore_ascii_case(key));
    let Some(number) = attr("NUMBER").map(|a| a.value.trim().to_owned()) else {
        return Some(None);
    };
    if number.is_empty() {
        return Some(None);
    }
    let (x, y, length) = (r.num(4)?, r.num(5)?, r.num(6)?.abs());
    if r.flag(2) == Some(false) {
        warnings.push(format!(
            "pin {number:?} was hidden; REDA has no hidden Pins, so it shows"
        ));
    }
    let shape = r.num(9).map_or(0, |s| s.round() as i64);
    let name = attr("NAME");
    Some(Some(PinSource {
        electrical_type: pin_type(
            r.num(3),
            attr("Pin Type").map(|a| a.value.as_str()),
            &number,
            warnings,
        ),
        name: name.map(|a| overbar(a.value.trim())).unwrap_or_default(),
        name_visible: name.is_some_and(|a| a.shown),
        number_visible: attr("NUMBER").is_some_and(|a| a.shown),
        number,
        at: frame.point(x, y),
        rotation: degrees(r.num(7).unwrap_or(0.0)).normalized(),
        length: frame.length(length),
        inside_edge: (shape & 1 != 0).then_some(InsideEdge::Clock),
        outside_edge: (shape & 2 != 0).then_some(OutsideEdge::Dot),
    }))
}
