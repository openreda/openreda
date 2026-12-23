//! Std footprint primitives: `PAD`, `HOLE`, `TRACK`, `ARC`, `CIRCLE`, `RECT`,
//! `SOLIDREGION`, `TEXT` and the 3D model's `SVGNODE`. Silkscreen goes to the Silkscreen
//! Layers, Component Shape and Assembly to the Assembly Layers; every other Layer and
//! primitive is dropped and counted.
//!
//! `PAD~shape~x~y~width~height~layer~net~number~holeR~points~rotation~id~holeLength~
//! holePoints~plated~locked~pasteExpansion~solderExpansion~holeCenter`: `holeR` is the
//! hole's radius, `holeLength` a slot's whole length, `holePoints` its centre line's ends.

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{
    FootprintLayer, FootprintText, Hole, Mask, MaskSide, Pad, PadKind, PadShape, Paste, Shape,
    Side, TextStyle, UnusedLayers, Uuid,
};

use super::Doc;
use super::symbol::polyline;
use crate::number::{Frame, degrees, list, num};
use crate::source::{Drops, FootprintSource, Graphic, ModelRef};
use crate::svg_path;

/// The largest expansion taken as meant, in units (10 mm): EasyEDA writes far larger
/// placeholder values for "not set".
const MAX_EXPANSION: f64 = 39.37;

/// Where a Std layer's drawing goes.
enum Target {
    Layer(FootprintLayer),
    /// The Component Shape layer (99): the Assembly Layer, and the Courtyard's outline.
    ComponentShape,
    Dropped(&'static str),
}

fn target(layer: &str) -> Target {
    match layer.trim() {
        "3" => Target::Layer(FootprintLayer::SilkscreenTop),
        "4" => Target::Layer(FootprintLayer::SilkscreenBottom),
        "13" => Target::Layer(FootprintLayer::AssemblyTop),
        "14" => Target::Layer(FootprintLayer::AssemblyBottom),
        "99" => Target::ComponentShape,
        other => Target::Dropped(match other {
            "1" => "the top copper layer",
            "2" => "the bottom copper layer",
            "5" => "the top paste layer",
            "6" => "the bottom paste layer",
            "7" => "the top solder mask layer",
            "8" => "the bottom solder mask layer",
            "9" => "the ratlines layer",
            "10" => "the board outline layer",
            "11" => "the multi-layer",
            "12" => "the Document layer",
            "15" => "the Mechanical layer",
            "19" => "the 3D model layer",
            "100" => "the lead shape layer",
            _ => "another layer",
        }),
    }
}

struct Reader<'a> {
    frame: Frame,
    out: FootprintSource,
    dropped: &'a mut Drops,
    warnings: &'a mut Vec<String>,
    model: Option<ModelRef>,
}

pub(super) fn read(
    doc: &Doc,
    dropped: &mut Drops,
    warnings: &mut Vec<String>,
) -> (FootprintSource, Option<ModelRef>) {
    let mut r = Reader {
        frame: doc.frame,
        out: FootprintSource::default(),
        dropped,
        warnings,
        model: None,
    };
    for shape in &doc.shapes {
        let fields: Vec<&str> = shape.split('~').collect();
        let kind = fields[0];
        let read = match kind {
            "PAD" => r.pad(&fields),
            "HOLE" => r.hole(&fields),
            "TRACK" | "ARC" | "CIRCLE" | "RECT" | "SOLIDREGION" => r.graphic(&fields),
            "TEXT" => r.text(&fields),
            "SVGNODE" => r.svg_node(shape.split_once('~').map_or("", |(_, j)| j)),
            other => {
                r.dropped.add(other.to_owned());
                Some(())
            }
        };
        if read.is_none() {
            r.dropped.add(format!("unreadable {kind}"));
        }
    }
    // The footprint's own attribute names the model when no SVGNODE titles it.
    if let (Some(model), Some(title)) = (r.model.as_mut(), doc.attribute("3DModel"))
        && model.title.is_empty()
    {
        model.title = title.to_owned();
    }
    (r.out, r.model)
}

impl Reader<'_> {
    fn drop_on(&mut self, kind: &str, layer: &'static str) {
        self.dropped.add(format!("{kind} on {layer}"));
    }

    fn pad(&mut self, f: &[&str]) -> Option<()> {
        let get = |i: usize| f.get(i).copied().unwrap_or("");
        let n = |i: usize| num(get(i));
        let (x, y) = (n(2)?, n(3)?);
        let number = get(8).trim().to_owned();
        let layer = get(6).trim();
        let hole_radius = n(9).filter(|r| *r > 0.0);
        let (kind, side) = match layer {
            "1" => (PadKind::Smd, None),
            "2" => (PadKind::Smd, Some(Side::Bottom)),
            "11" => match hole_radius {
                Some(_) if get(15).trim().eq_ignore_ascii_case("N") => (PadKind::NonPlated, None),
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
        let rotation = degrees(n(11).unwrap_or(0.0)).normalized();
        let (mut width, mut height) = (n(4)?.abs(), n(5)?.abs());
        let shape = match get(1).trim() {
            "ELLIPSE" if (width - height).abs() < 1e-9 => PadShape::Circle,
            "ELLIPSE" | "OVAL" => PadShape::Oval,
            "RECT" => PadShape::Rect,
            "POLYGON" => {
                // Until Polygon Pads arrive: the anchor Pad, as the KiCad path does.
                if width <= 0.0 || height <= 0.0 {
                    let points = list(get(10)).unwrap_or_default();
                    let xs = points.iter().step_by(2);
                    let ys = points.iter().skip(1).step_by(2);
                    let span = |v: Vec<&f64>| {
                        let lo = v.iter().copied().copied().fold(f64::INFINITY, f64::min);
                        let hi = v.iter().copied().copied().fold(f64::NEG_INFINITY, f64::max);
                        (hi - lo).max(0.0)
                    };
                    width = span(xs.collect());
                    height = span(ys.collect());
                }
                self.warnings.push(format!(
                    "pad {number:?}: a polygon Pad was imported as its anchor Pad"
                ));
                self.out.anchor_pads.push(number.clone());
                PadShape::Rect
            }
            other => {
                self.warnings.push(format!(
                    "pad {number:?}: unknown shape {other:?}, imported as a rectangle"
                ));
                PadShape::Rect
            }
        };
        if width <= 0.0 || height <= 0.0 {
            self.dropped.add("PAD without a size");
            return Some(());
        }
        let (width, height) = (self.frame.length(width), self.frame.length(height));
        let hole = match kind {
            PadKind::Smd => None,
            _ => {
                let diameter = 2.0 * hole_radius?;
                let length = n(13).filter(|l| *l > diameter);
                Some(match length {
                    None => Hole::new(self.frame.length(diameter), self.frame.length(diameter)),
                    Some(length) => self.slot(f, diameter, length, rotation),
                })
            }
        };
        let expansion = |i: usize| {
            n(i).filter(|e| e.abs() <= MAX_EXPANSION)
                .map(|e| self.frame.length(e))
        };
        let (paste_expansion, mask_expansion) = (expansion(17), expansion(18));
        let mask = mask_expansion.map(|expansion| {
            let own = Some(MaskSide::Expansion { expansion });
            Mask {
                top: (kind != PadKind::Smd || side.is_none())
                    .then_some(own)
                    .flatten(),
                bottom: (kind != PadKind::Smd || side.is_some())
                    .then_some(own)
                    .flatten(),
                from_hole_edge: None,
            }
        });
        let paste = match kind {
            PadKind::Smd => paste_expansion.map(|expansion| Paste::Expansion { expansion }),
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
            at: self.frame.point(x, y),
            rotation,
            width,
            height,
            corner_ratio: None,
            chamfer_ratio: None,
            corners: None,
            offset: None,
            hole,
            side,
            mask,
            paste,
            zone_connection: None,
        });
        Some(())
    }

    /// A slot `length` long with a `diameter` cutter, along its centre line's ends
    /// (`holePoints`) turned into the Pad's frame, or along the Pad's y without them.
    fn slot(&self, f: &[&str], diameter: f64, length: f64, rotation: Millideg) -> Hole {
        let ends = f.get(14).and_then(|s| list(s)).filter(|v| v.len() == 4);
        let along = match ends {
            Some(v) => {
                let a = self.frame.point_f(v[0], v[1]);
                let b = self.frame.point_f(v[2], v[3]);
                let angle = (b.1 - a.1).atan2(b.0 - a.0).to_degrees();
                (degrees(angle) - rotation).normalized()
            }
            None => Millideg(90_000),
        };
        let (d, l) = (self.frame.length(diameter), self.frame.length(length));
        // The slot's axis in the Pad's frame, folded to [0, 180).
        let axis = Millideg(along.0.rem_euclid(180_000));
        match axis.0 {
            0 => Hole::new(l, d),
            90_000 => Hole::new(d, l),
            _ => Hole {
                rotation: axis,
                ..Hole::new(l, d)
            },
        }
    }

    fn hole(&mut self, f: &[&str]) -> Option<()> {
        // HOLE~x~y~holeR~id~locked
        let (x, y, r) = (num(f.get(1)?)?, num(f.get(2)?)?, num(f.get(3)?)?.abs());
        if r <= 0.0 {
            self.dropped.add("HOLE without a size");
            return Some(());
        }
        let d = self.frame.length(2.0 * r);
        self.out.pads.push(Pad {
            kind: PadKind::NonPlated,
            shape: PadShape::Circle,
            at: self.frame.point(x, y),
            width: d,
            height: d,
            hole: Some(Hole::new(d, d)),
            number: String::new(),
            ..blank_pad()
        });
        Some(())
    }

    fn layer_of(&mut self, kind: &str, layer: &str) -> Option<(FootprintLayer, bool)> {
        match target(layer) {
            Target::Layer(l) => Some((l, false)),
            Target::ComponentShape => Some((FootprintLayer::AssemblyTop, true)),
            Target::Dropped(name) => {
                self.drop_on(kind, name);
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

    fn graphic(&mut self, f: &[&str]) -> Option<()> {
        let get = |i: usize| f.get(i).copied().unwrap_or("");
        let n = |i: usize| num(get(i));
        let kind = f[0];
        let frame = self.frame;
        let width = |v: Option<f64>| frame.length(v.filter(|w| *w > 0.0).unwrap_or(0.0));
        match kind {
            // TRACK~width~layer~net~points~id~locked
            "TRACK" => {
                let points = frame.points(&list(get(4))?)?;
                let Some(layer) = self.layer_of(kind, get(2)) else {
                    return Some(());
                };
                self.push(layer, polyline(points, false, false), width(n(1)), false);
            }
            // ARC~width~layer~net~path~helperDots~id~locked
            "ARC" => {
                let path = svg_path::parse(get(4))?;
                let Some(layer) = self.layer_of(kind, get(2)) else {
                    return Some(());
                };
                let drawn = svg_path::shapes(&path, &frame, false);
                for _ in 0..drawn.elliptical {
                    self.dropped.add("elliptical ARC");
                }
                self.push(layer, drawn.shapes, width(n(1)), false);
            }
            // CIRCLE~cx~cy~r~width~layer~id~locked
            "CIRCLE" => {
                let shape = Shape::Circle {
                    center: frame.point(n(1)?, n(2)?),
                    radius: frame.length(n(3)?.abs()),
                };
                let Some(layer) = self.layer_of(kind, get(5)) else {
                    return Some(());
                };
                self.push(layer, vec![shape], width(n(4)), false);
            }
            // RECT~x~y~width~height~layer~id~locked~strokeWidth~fill…: without a stroke
            // width the rectangle is solid.
            "RECT" => {
                let (x, y, w, h) = (n(1)?, n(2)?, n(3)?, n(4)?);
                let shape = Shape::Rect {
                    start: frame.point(x, y),
                    end: frame.point(x + w, y + h),
                };
                let Some(layer) = self.layer_of(kind, get(5)) else {
                    return Some(());
                };
                let stroke = n(8).filter(|w| *w > 0.0);
                let fill = stroke.is_none() || matches!(get(9).trim(), "1" | "true" | "Y");
                self.push(layer, vec![shape], width(stroke), fill);
            }
            // SOLIDREGION~layer~net~path~type~id~locked
            "SOLIDREGION" => {
                let kind_of = get(4).trim();
                if kind_of != "solid" && !kind_of.is_empty() {
                    self.dropped.add(format!("SOLIDREGION ({kind_of})"));
                    return Some(());
                }
                let d = get(3);
                // The region is path data, or a bare list of points.
                let path = match list(d) {
                    Some(points) => {
                        let shape = polyline(frame.points(&points)?, true, true);
                        let Some(layer) = self.layer_of(kind, get(1)) else {
                            return Some(());
                        };
                        self.push(layer, shape, Nm(0), true);
                        return Some(());
                    }
                    None => svg_path::parse(d)?,
                };
                let Some(layer) = self.layer_of(kind, get(1)) else {
                    return Some(());
                };
                let drawn = svg_path::shapes(&path, &frame, true);
                self.push(layer, drawn.shapes, Nm(0), true);
            }
            _ => {}
        }
        Some(())
    }

    fn text(&mut self, f: &[&str]) -> Option<()> {
        // TEXT~type~x~y~strokeWidth~rotation~mirror~layer~net~fontSize~text~path~display
        let get = |i: usize| f.get(i).copied().unwrap_or("");
        let n = |i: usize| num(get(i));
        let frame = self.frame;
        let at = frame.point(n(2)?, n(3)?);
        let rotation = degrees(n(5).unwrap_or(0.0)).normalized();
        let size = frame.length(n(9).filter(|s| *s > 0.0).unwrap_or(4.0));
        let shown = get(12).trim() != "none";
        let Some((layer, _)) = self.layer_of("TEXT", get(7)) else {
            return Some(());
        };
        let field = |default: FootprintText| FootprintText {
            at,
            rotation,
            style: TextStyle::of_height(size),
            layer,
            visible: shown,
            ..default
        };
        match get(1).trim() {
            "P" => self.out.designator = Some(field(FootprintText::designator(Uuid::NIL))),
            "N" => self.out.value = Some(field(FootprintText::value(Uuid::NIL))),
            _ => {
                let text = get(10);
                if shown && !text.is_empty() {
                    let shape = Shape::Text {
                        at,
                        text: reda_model::text::escape(text).into_owned(),
                        size,
                        rotation,
                    };
                    let width = frame.length(n(4).filter(|w| *w > 0.0).unwrap_or(0.6));
                    self.push((layer, false), vec![shape], width, false);
                }
            }
        }
        Some(())
    }

    fn svg_node(&mut self, json: &str) -> Option<()> {
        let node: serde_json::Value = serde_json::from_str(json).ok()?;
        let attrs = node.get("attrs")?;
        if attrs.get("c_etype").and_then(|v| v.as_str()) != Some("outline3D") {
            self.dropped.add("SVGNODE");
            return Some(());
        }
        if self.model.is_some() {
            self.dropped.add("second 3D model");
            return Some(());
        }
        self.model = Some(super::model::read(attrs, &self.frame)?);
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

fn blank_pad() -> Pad {
    Pad {
        uuid: Uuid::NIL,
        number: String::new(),
        teardrop: true,
        kind: PadKind::Smd,
        role: None,
        castellated: false,
        shape: PadShape::Rect,
        middle: None,
        bottom: None,
        unused_layers: UnusedLayers::Keep,
        at: Point::default(),
        rotation: Millideg(0),
        width: Nm(0),
        height: Nm(0),
        corner_ratio: None,
        chamfer_ratio: None,
        corners: None,
        offset: None,
        hole: None,
        side: None,
        mask: None,
        paste: None,
        zone_connection: None,
    }
}
