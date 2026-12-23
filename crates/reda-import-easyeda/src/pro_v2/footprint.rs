//! A Pro v2 footprint (`.efoo`, PCB format V2.2), in mil.
//!
//! Layers are named by the file's `["LAYER", id, type, name, …]` records, since the format
//! does not fix the numbers; without them, Pro's usual numbering applies (1 top, 2 bottom,
//! 3/4 silkscreen, 5/6 solder mask, 7/8 paste, 9/10 assembly, 11 board outline, 12
//! multi-layer, 13 Document, 14 Mechanical, 48 Component Shape). Silkscreen goes to the
//! Silkscreen Layers, Component Shape and Assembly to the Assembly Layers; every other
//! Layer and primitive is dropped and counted.
//!
//! `["PAD", id, group, net, layer, number, x, y, rotation, hole, shape, layerShapes,
//! holeOffsetX, holeOffsetY, holeRotation, plated, function, maskTop, maskBottom,
//! pasteTop, pasteBottom, locked, …]`: `hole` is `["ROUND" | "RECT", w, h]` or null,
//! `shape` is `["ROUND", w, h]`, `["RECT", w, h, cornerRadius]`, `["NGON", diameter,
//! sides]` or `["POLY", polygon]`, and a null expansion follows the board's rule.
//!
//! Drawing: `LINE` (layer, ends, width), `ARC`/`CARC` (layer, ends, sweep, width), `POLY`
//! (layer, width, path), `FILL` (layer, width, fill mode, polygon), `STRING` (layer, x,
//! y, text, font, size, stroke, …, rotation) and the `ATTR` that places the Designator.

use std::collections::HashMap;

use reda_model::geom::{Nm, Point};
use reda_model::{
    FootprintLayer, FootprintText, Hole, Mask, MaskSide, Pad, PadKind, PadShape, Paste, Ratio,
    Shape, Side, TextStyle, UnusedLayers, Uuid,
};

use super::doc::{Doc, Record};
use super::path::{self, Lost};
use crate::number::{Frame, PRO_FOOTPRINT_UNIT, degrees};
use crate::source::{Drops, FootprintSource, Graphic};

/// The largest expansion taken as meant, in mil (10 mm).
const MAX_EXPANSION: f64 = 393.7;

/// A layer's type when the file has no `LAYER` record for it.
fn default_layer(id: i64) -> &'static str {
    match id {
        1 => "TOP",
        2 => "BOTTOM",
        3 => "TOP_SILK",
        4 => "BOT_SILK",
        5 => "TOP_SOLDER_MASK",
        6 => "BOT_SOLDER_MASK",
        7 => "TOP_PASTE_MASK",
        8 => "BOT_PASTE_MASK",
        9 => "TOP_ASSEMBLY",
        10 => "BOT_ASSEMBLY",
        11 => "OUTLINE",
        12 => "MULTI",
        13 => "DOCUMENT",
        14 => "MECHANICAL",
        15..=46 => "SIGNAL",
        47 => "HOLE",
        48 => "COMPONENT_SHAPE",
        49 => "COMPONENT_MARKING",
        _ => "",
    }
}

/// Where a layer's drawing goes.
enum Target {
    Layer(FootprintLayer),
    /// The Component Shape layer: the Assembly Layer, and the Courtyard's outline.
    ComponentShape,
    Dropped(&'static str),
}

fn target(layer_type: &str) -> Target {
    match layer_type {
        "TOP_SILK" => Target::Layer(FootprintLayer::SilkscreenTop),
        "BOT_SILK" | "BOTTOM_SILK" => Target::Layer(FootprintLayer::SilkscreenBottom),
        "TOP_ASSEMBLY" => Target::Layer(FootprintLayer::AssemblyTop),
        "BOT_ASSEMBLY" | "BOTTOM_ASSEMBLY" => Target::Layer(FootprintLayer::AssemblyBottom),
        "COMPONENT_SHAPE" => Target::ComponentShape,
        other => Target::Dropped(match other {
            "TOP" => "the top copper layer",
            "BOTTOM" => "the bottom copper layer",
            "TOP_SOLDER_MASK" => "the top solder mask layer",
            "BOT_SOLDER_MASK" | "BOTTOM_SOLDER_MASK" => "the bottom solder mask layer",
            "TOP_PASTE_MASK" => "the top paste layer",
            "BOT_PASTE_MASK" | "BOTTOM_PASTE_MASK" => "the bottom paste layer",
            "OUTLINE" => "the board outline layer",
            "MULTI" => "the multi-layer",
            "DOCUMENT" => "the Document layer",
            "MECHANICAL" => "the Mechanical layer",
            "SIGNAL" | "PLANE" => "an inner copper layer",
            "HOLE" => "the hole layer",
            "COMPONENT_MARKING" => "the component marking layer",
            "PIN_SOLDERING" => "the pin soldering layer",
            "PIN_FLOATING" => "the pin floating layer",
            _ => "another layer",
        }),
    }
}

/// Records that set up the document or the editor and draw nothing.
const SETUP: &[&str] = &[
    "DOCTYPE",
    "HEAD",
    "CANVAS",
    "LAYER",
    "LAYER_PHYS",
    "ACTIVE_LAYER",
    "NET",
    "PRIMITIVE",
    "GROUP",
    "SILK_OPTS",
    "PREFERENCE",
    "CONNECT",
    "ITEM_ORDER",
    "PROP",
    "FONT",
    "RULE_TEMPLATE",
    "RULE",
    "RULE_SELECTOR",
    "EQLEN_GRP",
    "EQLEN",
];

struct Reader<'a> {
    frame: Frame,
    layers: HashMap<i64, String>,
    out: FootprintSource,
    dropped: &'a mut Drops,
    warnings: &'a mut Vec<String>,
}

pub fn read(doc: &Doc, dropped: &mut Drops, warnings: &mut Vec<String>) -> FootprintSource {
    let layers = doc
        .records
        .iter()
        .filter(|r| r.kind() == "LAYER")
        .filter_map(|r| Some((r.num(1)?.round() as i64, r.text(2)?.to_ascii_uppercase())))
        .collect();
    let frame = Frame {
        origin: (
            doc.head_num(&["ORIGIN_X", "originX"]).unwrap_or(0.0),
            doc.head_num(&["ORIGIN_Y", "originY"]).unwrap_or(0.0),
        ),
        unit: PRO_FOOTPRINT_UNIT,
    };
    let mut r = Reader {
        frame,
        layers,
        out: FootprintSource::default(),
        dropped,
        warnings,
    };
    for record in &doc.records {
        let kind = record.kind();
        if SETUP.contains(&kind) {
            continue;
        }
        let read = match kind {
            "PAD" => r.pad(record),
            "LINE" | "ARC" | "CARC" | "POLY" | "FILL" => r.graphic(record),
            "STRING" => r.string(record),
            "ATTR" => r.attr(record),
            other => {
                r.dropped.add(other.to_owned());
                Some(())
            }
        };
        if read.is_none() {
            r.dropped.add(format!("unreadable {kind}"));
        }
    }
    r.out
}

fn pad_size(shape: &[serde_json::Value]) -> Option<(f64, f64)> {
    let n = |i: usize| shape.get(i).and_then(crate::number::value);
    Some((n(1)?.abs(), n(2)?.abs()))
}

impl Reader<'_> {
    fn layer_type(&self, record: &Record, i: usize) -> String {
        let id = record.num(i).map_or(-1, |v| v.round() as i64);
        self.layers
            .get(&id)
            .cloned()
            .unwrap_or_else(|| default_layer(id).to_owned())
    }

    /// Where field `i`'s layer draws, counting the primitive as dropped when nowhere.
    fn layer_of(&mut self, record: &Record, i: usize) -> Option<(FootprintLayer, bool)> {
        match target(&self.layer_type(record, i)) {
            Target::Layer(l) => Some((l, false)),
            Target::ComponentShape => Some((FootprintLayer::AssemblyTop, true)),
            Target::Dropped(name) => {
                self.dropped.add(format!("{} on {name}", record.kind()));
                None
            }
        }
    }

    fn push(&mut self, layer: (FootprintLayer, bool), shapes: Vec<Shape>, width: Nm, fill: bool) {
        for shape in shapes {
            if layer.1 {
                self.out.component_shape.extend(points_of(&shape));
            }
            self.out
                .graphics
                .push((layer.0, Graphic { shape, width, fill }));
        }
    }

    fn lost(&mut self, lost: Lost) {
        for _ in 0..lost.curves {
            self.dropped.add("curve, drawn as a line");
        }
        for _ in 0..lost.rounded {
            self.dropped.add("rounded rectangle corner, drawn square");
        }
    }

    fn pad(&mut self, r: &Record) -> Option<()> {
        let number = r.text(5).unwrap_or_default().trim().to_owned();
        let (x, y) = (r.num(6)?, r.num(7)?);
        let rotation = degrees(r.num(8).unwrap_or(0.0)).normalized();
        let hole = r.array(9);
        let plated = r.flag(15).unwrap_or(true);
        let (kind, side) = match self.layer_type(r, 4).as_str() {
            "TOP" => (PadKind::Smd, None),
            "BOTTOM" => (PadKind::Smd, Some(Side::Bottom)),
            "MULTI" => match hole {
                Some(_) if !plated => (PadKind::NonPlated, None),
                Some(_) => (PadKind::PlatedThroughHole, None),
                None => {
                    self.warnings.push(format!(
                        "pad {number:?} is on every layer but has no hole; it was imported \
                         as a top SMD Pad"
                    ));
                    (PadKind::Smd, None)
                }
            },
            _ => {
                self.dropped.add("PAD on a layer that is not copper");
                return Some(());
            }
        };
        let shape = r.array(10)?;
        let n = |i: usize| shape.get(i).and_then(crate::number::value);
        let mut corner_ratio = None;
        let (shape, width, height) = match shape.first().and_then(|v| v.as_str()) {
            Some("ROUND") | Some("ELLIPSE") | Some("OVAL") => {
                let (w, h) = pad_size(shape)?;
                let round = if (w - h).abs() < 1e-9 {
                    PadShape::Circle
                } else {
                    PadShape::Oval
                };
                (round, w, h)
            }
            Some("RECT") => {
                let (w, h) = pad_size(shape)?;
                match n(3).filter(|r| *r > 0.0) {
                    Some(radius) => {
                        let (wn, hn) = (self.frame.length(w), self.frame.length(h));
                        corner_ratio = Some(Ratio::from_length(self.frame.length(radius), wn, hn));
                        (PadShape::RoundedRect, w, h)
                    }
                    None => (PadShape::Rect, w, h),
                }
            }
            Some("NGON") => {
                // Until Polygon Pads arrive: the anchor Pad, as the KiCad path does.
                let d = n(1)?.abs();
                self.anchor(&number);
                (PadShape::Circle, d, d)
            }
            Some("POLY") => {
                let polygon = shape.get(1).and_then(|v| v.as_array())?;
                let mut lost = Lost::default();
                let singles = path::complex(polygon, &self.frame, &mut lost)?;
                let points: Vec<Point> = singles
                    .iter()
                    .flat_map(|s| path::shapes(s, true))
                    .flat_map(|s| points_of(&s))
                    .collect();
                let unit = self.frame.unit;
                let span = |f: fn(&Point) -> i64| {
                    let lo = points.iter().map(f).min().unwrap_or(0);
                    let hi = points.iter().map(f).max().unwrap_or(0);
                    (hi - lo) as f64 / unit
                };
                let (w, h) = (span(|p| p.x.0), span(|p| p.y.0));
                self.anchor(&number);
                (PadShape::Rect, w, h)
            }
            other => {
                self.warnings.push(format!(
                    "pad {number:?}: unknown shape {:?}, imported as a rectangle",
                    other.unwrap_or("")
                ));
                let (w, h) = pad_size(shape)?;
                (PadShape::Rect, w, h)
            }
        };
        if width <= 0.0 || height <= 0.0 {
            self.dropped.add("PAD without a size");
            return Some(());
        }
        if r.array(11).is_some_and(|special| !special.is_empty()) {
            self.dropped
                .add("PAD shape for a range of layers, the default shape kept");
        }
        match r.num(16).map(|f| f.round() as i64) {
            Some(1) => self.warnings.push(format!(
                "pad {number:?} is a test point in EasyEDA; it was imported as an ordinary Pad"
            )),
            Some(2) => self.warnings.push(format!(
                "pad {number:?} is a fiducial in EasyEDA; it was imported as an ordinary Pad"
            )),
            _ => {}
        }
        let hole = match kind {
            PadKind::Smd => None,
            _ => {
                let hole = hole?;
                if hole.first().and_then(|v| v.as_str()) == Some("RECT") {
                    self.warnings.push(format!(
                        "pad {number:?}: a square hole was imported as a round hole or slot"
                    ));
                }
                let (w, h) = pad_size(hole)?;
                if w <= 0.0 || h <= 0.0 {
                    self.dropped.add("PAD hole without a size");
                    return Some(());
                }
                let turn = degrees(r.num(14).unwrap_or(0.0)).normalized();
                let (w, h) = (self.frame.length(w), self.frame.length(h));
                Some(match turn.0 % 180_000 {
                    0 => Hole::new(w, h),
                    90_000 => Hole::new(h, w),
                    _ => Hole {
                        rotation: turn,
                        ..Hole::new(w, h)
                    },
                })
            }
        };
        // The hole, which REDA's Pad turns about, sits off the copper by the hole offset in
        // the Pad's frame.
        let centre = self.frame.point(x, y);
        let offset = match (r.num(12).unwrap_or(0.0), r.num(13).unwrap_or(0.0)) {
            (dx, dy) if hole.is_some() && (dx != 0.0 || dy != 0.0) => {
                Some(Point::new(self.frame.length(dx), self.frame.length(-dy)))
            }
            _ => None,
        };
        let at = match offset {
            Some(o) => {
                let (ox, oy) = reda_model::geom::rotate(o.x.0, o.y.0, rotation);
                Point::new(centre.x + Nm(ox), centre.y + Nm(oy))
            }
            None => centre,
        };
        let expansion = |i: usize| {
            r.num(i)
                .filter(|e| e.abs() <= MAX_EXPANSION)
                .map(|e| MaskSide::Expansion {
                    expansion: self.frame.length(e),
                })
        };
        let top_copper = kind != PadKind::Smd || side.is_none();
        let bottom_copper = kind != PadKind::Smd || side.is_some();
        let mask = Mask {
            top: expansion(17).filter(|_| top_copper),
            bottom: expansion(18).filter(|_| bottom_copper),
            from_hole_edge: None,
        };
        let paste_field = if side.is_some() { 20 } else { 19 };
        let paste = match kind {
            PadKind::Smd => r
                .num(paste_field)
                .filter(|e| e.abs() <= MAX_EXPANSION)
                .map(|e| Paste::Expansion {
                    expansion: self.frame.length(e),
                }),
            _ => None,
        };
        self.out.pads.push(Pad {
            uuid: Uuid::NIL,
            number,
            teardrop: true,
            kind,
            role: None,
            castellated: false,
            shape,
            middle: None,
            bottom: None,
            unused_layers: UnusedLayers::Keep,
            at,
            rotation,
            width: self.frame.length(width),
            height: self.frame.length(height),
            corner_ratio,
            chamfer_ratio: None,
            corners: None,
            offset: offset.map(|o| Point::new(-o.x, -o.y)),
            hole,
            side,
            mask: (mask.top.is_some() || mask.bottom.is_some()).then_some(mask),
            paste,
            zone_connection: None,
        });
        Some(())
    }

    fn anchor(&mut self, number: &str) {
        self.warnings.push(format!(
            "pad {number:?}: a polygon Pad was imported as its anchor Pad"
        ));
        self.out.anchor_pads.push(number.to_owned());
    }

    fn graphic(&mut self, r: &Record) -> Option<()> {
        let frame = self.frame;
        let width = |v: Option<f64>| frame.length(v.filter(|w| *w > 0.0).unwrap_or(0.0));
        let mut lost = Lost::default();
        let (layer_field, shapes, w, fill) = match r.kind() {
            "LINE" => {
                let shape = Shape::Line {
                    start: frame.point(r.num(5)?, r.num(6)?),
                    end: frame.point(r.num(7)?, r.num(8)?),
                };
                (4, vec![shape], width(r.num(9)), false)
            }
            "ARC" | "CARC" => {
                let from = frame.point_f(r.num(5)?, r.num(6)?);
                let to = frame.point_f(r.num(7)?, r.num(8)?);
                (
                    4,
                    vec![path::arc(from, to, r.num(9)?)],
                    width(r.num(10)),
                    false,
                )
            }
            "POLY" => {
                let single = path::single(r.array(6)?, &frame, &mut lost)?;
                (4, path::shapes(&single, false), width(r.num(5)), false)
            }
            // FILL: the polygon is the first list after the width (some files leave the
            // fill mode out).
            _ => {
                let polygon = (6..r.0.len()).find_map(|i| r.array(i))?;
                let singles = path::complex(polygon, &frame, &mut lost)?;
                if singles.len() > 1 {
                    self.dropped.add("FILL cut-out, drawn filled");
                }
                let shapes = singles.iter().flat_map(|s| path::shapes(s, true)).collect();
                (4, shapes, Nm(0), true)
            }
        };
        let Some(layer) = self.layer_of(r, layer_field) else {
            return Some(());
        };
        self.lost(lost);
        self.push(layer, shapes, w, fill);
        Some(())
    }

    fn string(&mut self, r: &Record) -> Option<()> {
        let at = self.frame.point(r.num(4)?, r.num(5)?);
        let text = r.text(6).unwrap_or_default();
        let size = self
            .frame
            .length(r.num(8).filter(|s| *s > 0.0).unwrap_or(40.0));
        let stroke = self
            .frame
            .length(r.num(9).filter(|s| *s > 0.0).unwrap_or(6.0));
        let rotation = degrees(r.num(13).unwrap_or(0.0)).normalized();
        let Some(layer) = self.layer_of(r, 3) else {
            return Some(());
        };
        if !text.is_empty() {
            let shape = Shape::Text {
                at,
                text: reda_model::text::escape(&text).into_owned(),
                size,
                rotation,
            };
            self.push(layer, vec![shape], stroke, false);
        }
        Some(())
    }

    /// An `ATTR` on the footprint places its Designator; others only describe it.
    fn attr(&mut self, r: &Record) -> Option<()> {
        let key = r.text(7).unwrap_or_default();
        if !key.eq_ignore_ascii_case("Designator") {
            return Some(());
        }
        let (Some(x), Some(y)) = (r.num(5), r.num(6)) else {
            return Some(());
        };
        let Some((layer, _)) = self.layer_of(r, 4) else {
            return Some(());
        };
        let size = self
            .frame
            .length(r.num(12).filter(|s| *s > 0.0).unwrap_or(40.0));
        self.out.designator = Some(FootprintText {
            at: self.frame.point(x, y),
            rotation: degrees(r.num(17).unwrap_or(0.0)).normalized(),
            style: TextStyle::of_height(size),
            layer,
            visible: r.flag(10).unwrap_or(true),
            ..FootprintText::designator(Uuid::NIL)
        });
        Some(())
    }
}

fn points_of(shape: &Shape) -> Vec<Point> {
    match shape {
        Shape::Line { start, end } | Shape::Rect { start, end } => vec![*start, *end],
        Shape::Polygon { points } => points.clone(),
        other => other
            .bounds()
            .map(|b| vec![b.min, b.max])
            .unwrap_or_default(),
    }
}
