//! The DXF file itself, written from the published DXF Reference (R2000, AC1015): group code
//! and value pairs, one per two lines, in the sections HEADER, CLASSES, TABLES, BLOCKS,
//! ENTITIES and OBJECTS.
//!
//! Every object carries a handle (group 5, 105 for DIMSTYLE) and its owner's (330), and
//! each record its subclass markers (100), as an R2000 reader expects. The tables hold
//! what entities name: the LAYER table, the Standard text style, the three standard line
//! types, the ACAD application and the Standard dimension style, and the model and paper
//! space block records with their blocks. `$HANDSEED` is above every handle written.

use std::fmt::Write as _;

/// A point in the file's unit.
pub(crate) type Xy = [f64; 2];

/// One drawing entity, in the file's unit.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Entity {
    Line {
        from: Xy,
        to: Xy,
    },
    /// Counter-clockwise from `start` to `end`, in degrees.
    Arc {
        centre: Xy,
        radius: f64,
        start: f64,
        end: f64,
    },
    Circle {
        centre: Xy,
        radius: f64,
    },
    /// An LWPOLYLINE: each vertex with the bulge of the segment leaving it, the tangent of
    /// a quarter of its sweep, counter-clockwise when positive.
    Polyline {
        vertices: Vec<(Xy, f64)>,
        closed: bool,
    },
    /// A one-line TEXT.
    Text(Text),
}

/// A TEXT entity.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Text {
    pub text: String,
    /// The justification point.
    pub at: Xy,
    pub height: f64,
    /// Counter-clockwise, in degrees.
    pub rotation: f64,
    /// Group 72: 0 left, 1 centre, 2 right.
    pub h: i32,
    /// Group 73: 0 baseline, 2 middle, 3 top.
    pub v: i32,
    /// Written backward (group 71 bit 2): mirrored along its baseline, reading from below.
    pub backward: bool,
}

/// A whole drawing: its layers in table order, and its entities, each on one of them.
pub(crate) struct Drawing {
    /// `$INSUNITS`: 4 for mm, 1 for inch.
    pub insunits: i32,
    pub layers: Vec<String>,
    /// Each entity with its layer's index in `layers`.
    pub entities: Vec<(usize, Entity)>,
}

/// ACI colours the layers take in turn, so each reads apart in a viewer.
const COLOURS: [i32; 7] = [7, 1, 3, 5, 6, 4, 2];

/// Writes group code and value pairs, and hands out handles.
struct Writer {
    out: String,
    next: u64,
}

impl Writer {
    fn handle(&mut self) -> u64 {
        let h = self.next;
        self.next += 1;
        h
    }

    fn pair(&mut self, code: i32, value: impl std::fmt::Display) {
        let _ = write!(self.out, "{code:>3}\n{value}\n");
    }

    fn hex(&mut self, code: i32, handle: u64) {
        self.pair(code, format_args!("{handle:X}"));
    }

    fn real(&mut self, code: i32, value: f64) {
        self.pair(code, real(value));
    }

    /// A point's X and Y on `code` and `code + 10`, with Z 0 on `code + 20`.
    fn point(&mut self, code: i32, p: Xy) {
        self.real(code, p[0]);
        self.real(code + 10, p[1]);
        self.real(code + 20, 0.0);
    }

    fn section(&mut self, name: &str) {
        self.pair(0, "SECTION");
        self.pair(2, name);
    }

    fn end_section(&mut self) {
        self.pair(0, "ENDSEC");
    }
}

/// A real number as the shortest decimal that reads back as the same `f64`, never in
/// exponent form, and with no negative zero.
pub(crate) fn real(value: f64) -> String {
    let value = if value == 0.0 { 0.0 } else { value };
    let text = format!("{value}");
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// A layer name a DXF symbol table takes: the characters it forbids
/// (`<>/\":;?*|=`` ` and control characters) become `_`, and an empty name `_`.
pub(crate) fn layer_name(name: &str) -> String {
    let clean: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || "<>/\\\":;?*|=`".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    if clean.is_empty() { "_".into() } else { clean }
}

/// A TEXT value: `%` as `%%%`, `^` as `^ ` and `\` as `\U+005C`, so no control code is
/// read in them, and everything outside printable ASCII as `\U+XXXX`.
fn text_value(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '%' => out.push_str("%%%"),
            '^' => out.push_str("^ "),
            '\\' => out.push_str("\\U+005C"),
            ' '..='~' => out.push(c),
            c if (c as u32) <= 0xFFFF => {
                let _ = write!(out, "\\U+{:04X}", c as u32);
            }
            // Beyond 16 bits: its UTF-16 surrogate pair.
            c => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\U+{unit:04X}");
                }
            }
        }
    }
    out
}

/// The box around every entity, for `$EXTMIN`, `$EXTMAX` and the initial view.
fn extents(entities: &[(usize, Entity)]) -> Option<(Xy, Xy)> {
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    let mut take = |p: Xy, r: f64| {
        for i in 0..2 {
            min[i] = min[i].min(p[i] - r);
            max[i] = max[i].max(p[i] + r);
        }
    };
    for (_, entity) in entities {
        match entity {
            Entity::Line { from, to } => {
                take(*from, 0.0);
                take(*to, 0.0);
            }
            Entity::Arc { centre, radius, .. } | Entity::Circle { centre, radius } => {
                take(*centre, *radius);
            }
            Entity::Polyline { vertices, closed } => {
                for (i, (p, bulge)) in vertices.iter().enumerate() {
                    take(*p, 0.0);
                    let next = match vertices.get(i + 1) {
                        Some(next) => next.0,
                        None if *closed => vertices[0].0,
                        None => continue,
                    };
                    // A bulged edge's middle: off the chord's middle by the bulge times
                    // half the chord, to the right of the edge's direction.
                    let half = [(next[0] - p[0]) / 2.0, (next[1] - p[1]) / 2.0];
                    let middle = [
                        p[0] + half[0] + bulge * half[1],
                        p[1] + half[1] - bulge * half[0],
                    ];
                    take(middle, 0.0);
                }
            }
            Entity::Text(text) => take(text.at, text.height),
        }
    }
    (min[0] <= max[0]).then_some((min, max))
}

/// The drawing as an ASCII DXF file.
pub(crate) fn write(drawing: &Drawing) -> Vec<u8> {
    let mut w = Writer {
        out: String::new(),
        next: 1,
    };
    // Handles of everything another record points at, handed out first.
    let root = w.handle();
    let groups = w.handle();
    let vport_table = w.handle();
    let ltype_table = w.handle();
    let layer_table = w.handle();
    let style_table = w.handle();
    let view_table = w.handle();
    let ucs_table = w.handle();
    let appid_table = w.handle();
    let dimstyle_table = w.handle();
    let block_table = w.handle();
    let model_record = w.handle();
    let paper_record = w.handle();

    let mut body = Writer {
        out: String::new(),
        next: w.next,
    };
    tables(
        &mut body,
        drawing,
        &Tables {
            vport: vport_table,
            ltype: ltype_table,
            layer: layer_table,
            style: style_table,
            view: view_table,
            ucs: ucs_table,
            appid: appid_table,
            dimstyle: dimstyle_table,
            block: block_table,
            model: model_record,
            paper: paper_record,
        },
    );
    blocks(&mut body, model_record, paper_record);
    body.section("ENTITIES");
    for (layer, entity) in &drawing.entities {
        let name = &drawing.layers[*layer];
        write_entity(&mut body, model_record, name, entity);
    }
    body.end_section();
    body.section("OBJECTS");
    body.pair(0, "DICTIONARY");
    body.hex(5, root);
    body.pair(330, 0);
    body.pair(100, "AcDbDictionary");
    body.pair(281, 1);
    body.pair(3, "ACAD_GROUP");
    body.hex(350, groups);
    body.pair(0, "DICTIONARY");
    body.hex(5, groups);
    body.hex(330, root);
    body.pair(100, "AcDbDictionary");
    body.pair(281, 1);
    body.end_section();
    body.pair(0, "EOF");

    let seed = body.next;
    header(&mut w, drawing, seed);
    w.section("CLASSES");
    w.end_section();
    w.out.push_str(&body.out);
    w.out.into_bytes()
}

fn header(w: &mut Writer, drawing: &Drawing, seed: u64) {
    let (min, max) = extents(&drawing.entities).unwrap_or(([0.0; 2], [0.0; 2]));
    w.section("HEADER");
    w.pair(9, "$ACADVER");
    w.pair(1, "AC1015");
    w.pair(9, "$DWGCODEPAGE");
    w.pair(3, "ANSI_1252");
    w.pair(9, "$INSBASE");
    w.point(10, [0.0, 0.0]);
    w.pair(9, "$EXTMIN");
    w.point(10, min);
    w.pair(9, "$EXTMAX");
    w.point(10, max);
    w.pair(9, "$INSUNITS");
    w.pair(70, drawing.insunits);
    w.pair(9, "$MEASUREMENT");
    w.pair(70, if drawing.insunits == 1 { 0 } else { 1 });
    w.pair(9, "$HANDSEED");
    w.hex(5, seed);
    w.end_section();
}

struct Tables {
    vport: u64,
    ltype: u64,
    layer: u64,
    style: u64,
    view: u64,
    ucs: u64,
    appid: u64,
    dimstyle: u64,
    block: u64,
    model: u64,
    paper: u64,
}

fn table(w: &mut Writer, name: &str, handle: u64, count: usize) {
    w.pair(0, "TABLE");
    w.pair(2, name);
    w.hex(5, handle);
    w.pair(330, 0);
    w.pair(100, "AcDbSymbolTable");
    w.pair(70, count);
}

/// A table record's start: its type, handle, owner and the two subclass markers.
fn record(w: &mut Writer, kind: &str, owner: u64, subclass: &str, name: &str) -> u64 {
    let handle = w.handle();
    w.pair(0, kind);
    w.hex(if kind == "DIMSTYLE" { 105 } else { 5 }, handle);
    w.hex(330, owner);
    w.pair(100, "AcDbSymbolTableRecord");
    w.pair(100, subclass);
    w.pair(2, name);
    w.pair(70, 0);
    handle
}

fn end_table(w: &mut Writer) {
    w.pair(0, "ENDTAB");
}

fn tables(w: &mut Writer, drawing: &Drawing, t: &Tables) {
    w.section("TABLES");

    table(w, "VPORT", t.vport, 1);
    record(w, "VPORT", t.vport, "AcDbViewportTableRecord", "*ACTIVE");
    let (min, max) = extents(&drawing.entities).unwrap_or(([0.0; 2], [1.0; 2]));
    let centre = [(min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0];
    let height = ((max[1] - min[1]).max(max[0] - min[0]) * 1.1).max(1.0);
    w.real(10, 0.0);
    w.real(20, 0.0);
    w.real(11, 1.0);
    w.real(21, 1.0);
    w.real(12, centre[0]);
    w.real(22, centre[1]);
    w.real(40, height);
    w.real(41, 1.0);
    end_table(w);

    table(w, "LTYPE", t.ltype, 3);
    for name in ["ByBlock", "ByLayer", "Continuous"] {
        record(w, "LTYPE", t.ltype, "AcDbLinetypeTableRecord", name);
        w.pair(
            3,
            if name == "Continuous" {
                "Solid line"
            } else {
                ""
            },
        );
        w.pair(72, 65);
        w.pair(73, 0);
        w.real(40, 0.0);
    }
    end_table(w);

    let layers: Vec<&str> = std::iter::once("0")
        .chain(drawing.layers.iter().map(String::as_str))
        .collect();
    table(w, "LAYER", t.layer, layers.len());
    for (i, name) in layers.iter().enumerate() {
        record(w, "LAYER", t.layer, "AcDbLayerTableRecord", name);
        w.pair(
            62,
            if i == 0 {
                7
            } else {
                COLOURS[(i - 1) % COLOURS.len()]
            },
        );
        w.pair(6, "Continuous");
        // The default lineweight: entities are drawn at zero width.
        w.pair(370, -3);
    }
    end_table(w);

    table(w, "STYLE", t.style, 1);
    record(w, "STYLE", t.style, "AcDbTextStyleTableRecord", "Standard");
    w.real(40, 0.0);
    w.real(41, 1.0);
    w.real(50, 0.0);
    w.pair(71, 0);
    w.real(42, 2.5);
    w.pair(3, "txt");
    w.pair(4, "");
    end_table(w);

    table(w, "VIEW", t.view, 0);
    end_table(w);
    table(w, "UCS", t.ucs, 0);
    end_table(w);

    table(w, "APPID", t.appid, 1);
    record(w, "APPID", t.appid, "AcDbRegAppTableRecord", "ACAD");
    end_table(w);

    table(w, "DIMSTYLE", t.dimstyle, 1);
    w.pair(100, "AcDbDimStyleTable");
    record(
        w,
        "DIMSTYLE",
        t.dimstyle,
        "AcDbDimStyleTableRecord",
        "Standard",
    );
    end_table(w);

    // The block records' handles were handed out before the tables, so the blocks and
    // entities can name their owners.
    table(w, "BLOCK_RECORD", t.block, 2);
    for (handle, name) in [(t.model, "*Model_Space"), (t.paper, "*Paper_Space")] {
        w.pair(0, "BLOCK_RECORD");
        w.hex(5, handle);
        w.hex(330, t.block);
        w.pair(100, "AcDbSymbolTableRecord");
        w.pair(100, "AcDbBlockTableRecord");
        w.pair(2, name);
    }
    end_table(w);

    w.end_section();
}

fn blocks(w: &mut Writer, model: u64, paper: u64) {
    w.section("BLOCKS");
    for (owner, name, paper_space) in [
        (model, "*Model_Space", false),
        (paper, "*Paper_Space", true),
    ] {
        let begin = w.handle();
        w.pair(0, "BLOCK");
        w.hex(5, begin);
        w.hex(330, owner);
        w.pair(100, "AcDbEntity");
        if paper_space {
            w.pair(67, 1);
        }
        w.pair(8, "0");
        w.pair(100, "AcDbBlockBegin");
        w.pair(2, name);
        w.pair(70, 0);
        w.point(10, [0.0, 0.0]);
        w.pair(3, name);
        w.pair(1, "");
        let end = w.handle();
        w.pair(0, "ENDBLK");
        w.hex(5, end);
        w.hex(330, owner);
        w.pair(100, "AcDbEntity");
        if paper_space {
            w.pair(67, 1);
        }
        w.pair(8, "0");
        w.pair(100, "AcDbBlockEnd");
    }
    w.end_section();
}

fn write_entity(w: &mut Writer, owner: u64, layer: &str, entity: &Entity) {
    let kind = match entity {
        Entity::Line { .. } => "LINE",
        Entity::Arc { .. } => "ARC",
        Entity::Circle { .. } => "CIRCLE",
        Entity::Polyline { .. } => "LWPOLYLINE",
        Entity::Text(_) => "TEXT",
    };
    let handle = w.handle();
    w.pair(0, kind);
    w.hex(5, handle);
    w.hex(330, owner);
    w.pair(100, "AcDbEntity");
    w.pair(8, layer);
    match entity {
        Entity::Line { from, to } => {
            w.pair(100, "AcDbLine");
            w.point(10, *from);
            w.point(11, *to);
        }
        Entity::Arc {
            centre,
            radius,
            start,
            end,
        } => {
            w.pair(100, "AcDbCircle");
            w.point(10, *centre);
            w.real(40, *radius);
            w.pair(100, "AcDbArc");
            w.real(50, *start);
            w.real(51, *end);
        }
        Entity::Circle { centre, radius } => {
            w.pair(100, "AcDbCircle");
            w.point(10, *centre);
            w.real(40, *radius);
        }
        Entity::Polyline { vertices, closed } => {
            w.pair(100, "AcDbPolyline");
            w.pair(90, vertices.len());
            w.pair(70, i32::from(*closed));
            w.real(43, 0.0);
            for (p, bulge) in vertices {
                w.real(10, p[0]);
                w.real(20, p[1]);
                if *bulge != 0.0 {
                    w.real(42, *bulge);
                }
            }
        }
        Entity::Text(text) => {
            w.pair(100, "AcDbText");
            w.point(10, text.at);
            w.real(40, text.height);
            w.pair(1, text_value(&text.text));
            if text.rotation != 0.0 {
                w.real(50, text.rotation);
            }
            w.pair(7, "Standard");
            if text.backward {
                w.pair(71, 2);
            }
            if text.h != 0 {
                w.pair(72, text.h);
            }
            // The justification point: the second alignment point, unless the text is
            // left-justified on its baseline, where the first is.
            if (text.h, text.v) != (0, 0) {
                w.point(11, text.at);
            }
            w.pair(100, "AcDbText");
            if text.v != 0 {
                w.pair(73, text.v);
            }
        }
    }
}
