//! DXF export for MCAD: the ticked entries of a board as
//! an ASCII AC1015 DXF, one DXF layer per entry, written in-house ([`file`]).
//!
//! - **Board Outline:** the outline and each Board Cutout as one closed LWPOLYLINE, arcs
//!   as bulges, so an MCAD tool extrudes it directly.
//! - **Drilled holes:** Via, Pad and Free Pad holes, a round one as a CIRCLE and a slot as
//!   a closed LWPOLYLINE with two half-turn ends.
//! - **A Mechanical, Assembly or Courtyard Layer:** what the Layer draws, Footprint
//!   drawing and text first, then free drawing and text, then Dimensions as the lines and
//!   text they are laid out as. Lines, arcs and circles are LINE, ARC and CIRCLE at zero
//!   width; a rectangle or polygon is a closed LWPOLYLINE; text is TEXT, one per line.
//!
//! Coordinates are measured from the DXF origin point, the Output Origin when the board
//! has one, otherwise design zero, in mm or inch. Each DXF layer is named as the board
//! names the Layer ([`PcbDocument::layer_title`]), so DXF import maps it straight back.
//! Guides and Local Grids are editor aids and are never written.

mod file;

use reda_command::Fonts;
use reda_model::geom::{Millideg, Point, Vertex};
use reda_model::{
    DxfEntry, DxfOptions, DxfUnit, GraphicShape, LayerKind, PcbDocument, PcbText, Shape, Side,
    TextHJustify, TextVJustify, Uuid,
};
use reda_pcb::{board_layer, footprint_texts, placed, text_lines};

use file::{Drawing, Entity, Text, Xy};

/// The DXF layer the drilled holes are written on.
pub const HOLES_LAYER: &str = "Drilled Holes";

/// A written DXF file and what it holds.
#[derive(Clone, Debug)]
pub struct DxfFile {
    pub bytes: Vec<u8>,
    /// Each entry's DXF layer, in the order given.
    pub layers: Vec<DxfLayer>,
}

/// One DXF layer of an export.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct DxfLayer {
    /// Its name: the board Layer's, or `Drilled Holes`.
    pub name: String,
    /// The entities written on it.
    pub entities: usize,
}

/// Why `entries` can't be exported from a board: the entry at `index`, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryProblem {
    /// The entry's index in the list, or `None` when the list itself is the problem.
    pub index: Option<usize>,
    pub message: String,
}

/// Checks that each entry names something the board has, once: a Mechanical Layer by its
/// UUID, an Assembly or Courtyard side the board has a Layer for.
pub fn check_entries(pcb: &PcbDocument, entries: &[DxfEntry]) -> Result<(), EntryProblem> {
    if entries.is_empty() {
        return Err(EntryProblem {
            index: None,
            message: "tick at least one entry to export".into(),
        });
    }
    for (i, entry) in entries.iter().enumerate() {
        let problem = |message: String| EntryProblem {
            index: Some(i),
            message,
        };
        if entries[..i].contains(entry) {
            return Err(problem("this entry is already in the list".into()));
        }
        match *entry {
            DxfEntry::BoardOutline | DxfEntry::Holes => {}
            DxfEntry::Layer(uuid) => match pcb.layers().layer(uuid) {
                Some(layer) if layer.kind == LayerKind::Mechanical => {}
                Some(layer) => {
                    return Err(problem(format!(
                        "{} is not a Mechanical Layer; name the Assembly and Courtyard \
                         Layers as {{kind, side}}",
                        pcb.layer_title(layer)
                    )));
                }
                None => return Err(problem(format!("the board has no Layer {uuid}"))),
            },
            DxfEntry::Assembly(side) | DxfEntry::Courtyard(side) => {
                if entry_layer(pcb, *entry).is_none() {
                    return Err(problem(format!(
                        "the board has no {} {} Layer",
                        match side {
                            Side::Top => "Top",
                            Side::Bottom => "Bottom",
                        },
                        if matches!(entry, DxfEntry::Assembly(_)) {
                            "Assembly"
                        } else {
                            "Courtyard"
                        }
                    )));
                }
            }
        }
    }
    Ok(())
}

/// The board Layer an entry draws, for a Layer entry.
fn entry_layer(pcb: &PcbDocument, entry: DxfEntry) -> Option<Uuid> {
    let layers = pcb.layers();
    match entry {
        DxfEntry::BoardOutline | DxfEntry::Holes => None,
        DxfEntry::Layer(uuid) => layers.layer(uuid).map(|l| l.uuid),
        DxfEntry::Assembly(side) => layers.find(LayerKind::Assembly, Some(side)).map(|l| l.uuid),
        DxfEntry::Courtyard(side) => layers
            .find(LayerKind::Courtyard, Some(side))
            .map(|l| l.uuid),
    }
}

/// The DXF layer name of an entry: the board Layer's title, so import's same-name rule
/// maps it back, or [`HOLES_LAYER`].
pub fn entry_name(pcb: &PcbDocument, entry: DxfEntry) -> String {
    let title = match entry {
        DxfEntry::BoardOutline => pcb
            .layers()
            .find(LayerKind::BoardOutline, None)
            .map_or_else(|| "Board Outline".to_owned(), |l| pcb.layer_title(l)),
        DxfEntry::Holes => HOLES_LAYER.to_owned(),
        other => entry_layer(pcb, other)
            .and_then(|uuid| pcb.layers().layer(uuid))
            .map_or_else(String::new, |l| pcb.layer_title(l)),
    };
    file::layer_name(&title)
}

/// The DXF origin point: the Output Origin when the board has one, otherwise design zero.
/// DXF import measures from the same point.
pub fn dxf_origin(pcb: &PcbDocument) -> Point {
    pcb.output_origin().map_or_else(Point::default, |o| o.at)
}

/// Writes the DXF of `options.entries` from `pcb`, after [`check_entries`].
pub fn dxf_file(
    pcb: &PcbDocument,
    fonts: &Fonts,
    options: &DxfOptions,
) -> Result<DxfFile, EntryProblem> {
    check_entries(pcb, &options.entries)?;
    let to = To {
        origin: dxf_origin(pcb),
        per_unit: match options.unit {
            DxfUnit::Mm => 1e6,
            DxfUnit::Inch => 25.4e6,
        },
    };
    let mut drawing = Drawing {
        insunits: match options.unit {
            DxfUnit::Mm => 4,
            DxfUnit::Inch => 1,
        },
        layers: Vec::new(),
        entities: Vec::new(),
    };
    let mut layers = Vec::new();
    for &entry in &options.entries {
        let name = entry_name(pcb, entry);
        // Two Layers whose names clean up the same share one DXF layer.
        let index = match drawing.layers.iter().position(|l| *l == name) {
            Some(index) => index,
            None => {
                drawing.layers.push(name.clone());
                drawing.layers.len() - 1
            }
        };
        let entities = match entry {
            DxfEntry::BoardOutline => outline(pcb, &to),
            DxfEntry::Holes => holes(pcb, &to),
            other => layer_drawing(pcb, fonts, entry_layer(pcb, other).expect("checked"), &to),
        };
        layers.push(DxfLayer {
            name,
            entities: entities.len(),
        });
        drawing
            .entities
            .extend(entities.into_iter().map(|e| (index, e)));
    }
    Ok(DxfFile {
        bytes: file::write(&drawing),
        layers,
    })
}

/// Board nanometres to the file's unit, from the DXF origin point.
struct To {
    origin: Point,
    per_unit: f64,
}

impl To {
    fn xy(&self, p: Point) -> Xy {
        self.xy_f([p.x.0 as f64, p.y.0 as f64])
    }

    fn xy_f(&self, p: [f64; 2]) -> Xy {
        [
            (p[0] - self.origin.x.0 as f64) / self.per_unit,
            (p[1] - self.origin.y.0 as f64) / self.per_unit,
        ]
    }

    fn length(&self, nm: f64) -> f64 {
        nm / self.per_unit
    }
}

/// The bulge of an edge sweeping `sweep`: the tangent of a quarter of it.
fn bulge(sweep: Millideg) -> f64 {
    if sweep == Millideg::ZERO {
        return 0.0;
    }
    (sweep.0 as f64 / 1000.0 / 4.0).to_radians().tan()
}

fn contour(vertices: &[Vertex], to: &To) -> Entity {
    Entity::Polyline {
        vertices: vertices
            .iter()
            .map(|v| (to.xy(Point::new(v.x, v.y)), bulge(v.sweep)))
            .collect(),
        closed: true,
    }
}

/// The Board Outline and each Board Cutout.
fn outline(pcb: &PcbDocument, to: &To) -> Vec<Entity> {
    pcb.outline()
        .map(|o| o.vertices.as_slice())
        .into_iter()
        .chain(pcb.cutouts().map(|c| c.vertices.as_slice()))
        .filter(|v| v.len() >= 2)
        .map(|v| contour(v, to))
        .collect()
}

/// Every drilled hole: Vias, then Footprint Pads, then Free Pads.
fn holes(pcb: &PcbDocument, to: &To) -> Vec<Entity> {
    let mut out: Vec<Entity> = pcb
        .vias()
        .map(|via| Entity::Circle {
            centre: to.xy(via.at),
            radius: to.length(via.hole.0 as f64 / 2.0),
        })
        .collect();
    let mut pad = |pad: &placed::PlacedPad| {
        let (Some(hole), Some((a, b))) = (pad.hole, pad.hole_ends()) else {
            return;
        };
        let radius = hole.diameter().0 as f64 / 2.0;
        if a == b {
            out.push(Entity::Circle {
                centre: to.xy(pad.at),
                radius: to.length(radius),
            });
        } else {
            out.push(slot(a, b, radius, to));
        }
    };
    for instance in pcb.footprints() {
        for placed in placed::placed_pads(pcb, instance) {
            pad(&placed);
        }
    }
    for free in pcb.free_pads() {
        pad(&placed::placed_free_pad(free));
    }
    out
}

/// The slot whose centre line runs from `a` to `b`, `radius` either side: two straight
/// sides and two half-turn ends, counter-clockwise.
fn slot(a: Point, b: Point, radius: f64, to: &To) -> Entity {
    let (ax, ay, bx, by) = (a.x.0 as f64, a.y.0 as f64, b.x.0 as f64, b.y.0 as f64);
    let length = (bx - ax).hypot(by - ay);
    // The left of the centre line's direction, `radius` long.
    let (nx, ny) = (-(by - ay) / length * radius, (bx - ax) / length * radius);
    Entity::Polyline {
        vertices: vec![
            (to.xy_f([ax - nx, ay - ny]), 0.0),
            (to.xy_f([bx - nx, by - ny]), 1.0),
            (to.xy_f([bx + nx, by + ny]), 0.0),
            (to.xy_f([ax + nx, ay + ny]), 1.0),
        ],
        closed: true,
    }
}

/// The arc from `from` about `centre` sweeping `sweep`, or the circle on a full turn.
fn arc(centre: [f64; 2], from: Point, sweep: Millideg, to: &To) -> Option<Entity> {
    let (fx, fy) = (from.x.0 as f64 - centre[0], from.y.0 as f64 - centre[1]);
    let radius = fx.hypot(fy);
    if radius == 0.0 || sweep == Millideg::ZERO {
        return None;
    }
    if sweep.0.abs() >= Millideg::TURN.0 {
        return Some(Entity::Circle {
            centre: to.xy_f(centre),
            radius: to.length(radius),
        });
    }
    let start = fy.atan2(fx).to_degrees();
    let end = start + sweep.0 as f64 / 1000.0;
    // ARC runs counter-clockwise: a clockwise arc is written from its other end.
    let (start, end) = if sweep.0 > 0 {
        (start, end)
    } else {
        (end, start)
    };
    Some(Entity::Arc {
        centre: to.xy_f(centre),
        radius: to.length(radius),
        start: start.rem_euclid(360.0),
        end: end.rem_euclid(360.0),
    })
}

/// The centre of the arc from `from` to `to` sweeping `sweep` (non-zero, under a full
/// turn), unrounded.
fn arc_centre(from: Point, to: Point, sweep: Millideg) -> [f64; 2] {
    let (fx, fy, tx, ty) = (
        from.x.0 as f64,
        from.y.0 as f64,
        to.x.0 as f64,
        to.y.0 as f64,
    );
    let half = (sweep.0 as f64 / 1000.0).to_radians() / 2.0;
    let k = half.cos() / half.sin();
    [
        (fx + tx) / 2.0 - k * (ty - fy) / 2.0,
        (fy + ty) / 2.0 + k * (tx - fx) / 2.0,
    ]
}

fn line(from: Point, to_point: Point, to: &To) -> Option<Entity> {
    (from != to_point).then(|| Entity::Line {
        from: to.xy(from),
        to: to.xy(to_point),
    })
}

/// A closed LWPOLYLINE through `points`.
fn polygon(points: &[Point], to: &To) -> Entity {
    Entity::Polyline {
        vertices: points.iter().map(|p| (to.xy(*p), 0.0)).collect(),
        closed: true,
    }
}

/// The counter-clockwise corners of the axis-aligned rectangle between `a` and `b`.
fn rect(a: Point, b: Point) -> [Point; 4] {
    let (x0, x1) = (a.x.min(b.x), a.x.max(b.x));
    let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
    [
        Point::new(x0, y0),
        Point::new(x1, y0),
        Point::new(x1, y1),
        Point::new(x0, y1),
    ]
}

fn graphic(shape: GraphicShape, to: &To) -> Option<Entity> {
    match shape {
        GraphicShape::Line { from, to: end } => line(from, end, to),
        GraphicShape::Arc {
            from,
            to: end,
            sweep,
        } => {
            // A free arc sweeps less than a full turn (`pcb.graphic.add_arc` refuses
            // more), so its ends fix its centre.
            if sweep.0.abs() >= Millideg::TURN.0 || from == end {
                return None;
            }
            arc(arc_centre(from, end, sweep), from, sweep, to)
        }
        GraphicShape::Rect { from, to: end, .. } => Some(polygon(&rect(from, end), to)),
    }
}

fn footprint_shape(shape: &Shape, to: &To) -> Option<Entity> {
    match shape {
        Shape::Line { start, end } => line(*start, *end, to),
        Shape::Rect { start, end } => Some(polygon(&rect(*start, *end), to)),
        Shape::Polygon { points } if points.len() >= 2 => Some(polygon(points, to)),
        Shape::Polygon { .. } => None,
        Shape::Arc {
            center,
            start,
            sweep,
        } => arc([center.x.0 as f64, center.y.0 as f64], *start, *sweep, to),
        Shape::Circle { center, radius } => (radius.0 > 0).then(|| Entity::Circle {
            centre: to.xy(*center),
            radius: to.length(radius.0 as f64),
        }),
        // Footprint text is drawn by `footprint_texts`.
        Shape::Text { .. } => None,
    }
}

/// A text as TEXT entities. One line not in a Text Frame keeps its own justification;
/// otherwise each line is written on its baseline, justified across as the text is.
fn text(text: &PcbText, fonts: &Fonts, to: &To) -> Vec<Entity> {
    let lines = text_lines(text, fonts);
    let h = match text.justify.h {
        TextHJustify::Left => 0,
        TextHJustify::Center => 1,
        TextHJustify::Right => 2,
    };
    let rotation = (text.rotation.normalized().0 as f64 / 1000.0).rem_euclid(360.0);
    let height = to.length(text.height.0 as f64);
    let entity = |words: String, at: Point, v: i32| {
        Entity::Text(Text {
            text: words,
            at: to.xy(at),
            height,
            rotation,
            h,
            v,
            backward: text.mirrored,
        })
    };
    if lines.len() == 1 && text.frame.is_none() {
        let v = match text.justify.v {
            TextVJustify::Bottom => 0,
            TextVJustify::Center => 2,
            TextVJustify::Top => 3,
        };
        let line = lines.into_iter().next().expect("one line");
        if line.text.trim().is_empty() {
            return Vec::new();
        }
        return vec![entity(line.text, text.position, v)];
    }
    lines
        .into_iter()
        .filter(|l| !l.text.trim().is_empty())
        .map(|l| entity(l.text, l.at, 0))
        .collect()
}

/// What `layer` draws: Footprint drawing and text, free drawing and text, Dimensions.
fn layer_drawing(pcb: &PcbDocument, fonts: &Fonts, layer: Uuid, to: &To) -> Vec<Entity> {
    let mut out = Vec::new();
    for instance in pcb.footprints() {
        for g in placed::placed_graphics(pcb, instance) {
            if board_layer(pcb, g.layer) == Some(layer) {
                out.extend(footprint_shape(&g.shape, to));
            }
        }
        for t in footprint_texts(pcb, instance, fonts) {
            if t.layer == layer {
                out.extend(text(&t, fonts, to));
            }
        }
    }
    for g in pcb.graphics().filter(|g| g.layer == layer) {
        out.extend(graphic(g.shape, to));
    }
    for t in pcb.texts().filter(|t| t.layer == layer) {
        out.extend(text(t, fonts, to));
    }
    for d in pcb.dimensions().filter(|d| d.layer == layer) {
        let drawn = reda_pcb::dimension::drawing(d, fonts);
        out.extend(drawn.lines.iter().filter_map(|l| line(l.from, l.to, to)));
        if let Some(t) = &drawn.text {
            out.extend(text(t, fonts, to));
        }
    }
    out
}
