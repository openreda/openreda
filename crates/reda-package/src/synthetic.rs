//! Small made-up packages for tests, as rows a test can change before it seals them. They
//! describe no real part. Every UUID is [`id`] of a small number, so a test can name one.

pub mod described;
mod draft;
pub mod grids;
pub mod printed;
pub mod shapes;
pub mod sweeps;

use serde_json::{Value, json};

use crate::canonical;
use crate::files::{Document, Rows};
use crate::resource::{PNG, RECIPE, crc32};
use crate::sha256_hex;

pub use draft::{Draft, Turn, number};

/// The UUID numbered `n`.
pub fn id(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

impl Rows {
    /// The rows of `document`, to change.
    pub fn table(&mut self, document: Document) -> &mut Vec<Value> {
        &mut self
            .documents
            .entry(document)
            .or_insert_with(|| (1, Vec::new()))
            .1
    }

    /// The row numbered `n` of `document`, to change.
    pub fn row(&mut self, document: Document, n: u32) -> &mut Value {
        let id = id(n);
        (self.table(document).iter_mut())
            .find(|r| r["id"] == *id)
            .expect("the row is in the package")
    }
}

pub const PACKAGE: u32 = 1;
const EVIDENCE: u32 = 2;
/// The first configuration of every package here.
pub const STATE: u32 = 3;
/// The variant of every package here.
pub const VARIANT: u32 = 4;
/// Black plastic.
pub const BLACK: u32 = 5;
/// Bare metal.
pub const TIN: u32 = 6;
/// The finish the variant binds.
pub const GOLD: u32 = 7;

fn package(format: u8, tables: [(Document, Vec<Value>); 4], bindings: Value) -> Rows {
    let mut rows = Rows::default();
    let old = |document| match document {
        Document::Geometry | Document::Contacts | Document::Configurations => 1,
        _ => format,
    };
    for (document, table) in tables {
        rows.documents.insert(document, (old(document), table));
    }
    let required = match format {
        1 => json!(["exact1", "layers1", "states1"]),
        _ => json!(["exact1", "layers2", "states1", "texture1"]),
    };
    let manifest = json!({
        "id": id(PACKAGE), "units": "nm", "tolerance": 1, "required": required,
        "inputs": sha256_hex(b"made up"),
    });
    rows.documents
        .insert(Document::Package, (format, vec![manifest]));
    let mut evidence = json!({
        "id": id(EVIDENCE), "maker": "Nobody", "document": "none", "title": "A made-up part",
        "revision": "1", "url": "https://example.invalid", "drawing": "none",
        "claims": ["every dimension is made up"],
    });
    let mut variant = json!({
        "id": id(VARIANT), "evidence": [id(EVIDENCE)], "bindings": bindings,
    });
    match format {
        1 => {
            evidence["orders"] = json!(["MADE-UP"]);
            variant["order"] = "MADE-UP".into();
        }
        _ => {
            variant["part"] = id(0x900).into();
            variant["markings"] = json!([]);
        }
    }
    rows.documents
        .insert(Document::Evidence, (format, vec![evidence]));
    let paint = |n: u32, base: [i64; 3], rough: i64, metal: i64| json!({"id": id(n), "base": base, "rough": rough, "metal": metal});
    let materials = vec![
        paint(BLACK, [2, 2, 2], 70, 0),
        paint(TIN, [60, 60, 58], 30, 100),
        paint(GOLD, [90, 60, 20], 20, 100),
    ];
    rows.documents
        .insert(Document::Materials, (format, materials));
    rows.variants.push((format, variant));
    rows
}

fn all(n: u32, solid: u32, material: u32) -> Value {
    json!({"id": id(n), "solid": id(solid), "scope": "all", "material": id(material)})
}

fn seat(number: &str, n: u32, path: &[u32], seat: [i64; 3], region: u32) -> Value {
    let path: Vec<String> = path.iter().map(|n| id(*n)).collect();
    json!({
        "id": id(n), "number": number,
        "seats": [{"state": id(STATE), "path": path, "seat": seat, "region": id(region)}],
    })
}

/// The solid of [`chip`].
pub const CHIP: u32 = 0x10;
/// Where [`chip`]'s solid is placed.
pub const CHIP_AT: u32 = 0x11;
/// The regions of [`chip`]: its middle, its left end and its right end.
pub const CHIP_REGIONS: [u32; 3] = [0x12, 0x13, 0x14];

/// A 2 × 1.2 × 0.5 mm box, format 1, its ends 0.4 mm of tin and one corner cut off so it
/// isn't symmetric. The variant makes the left end gold.
pub fn chip() -> Rows {
    let [middle, left, right] = CHIP_REGIONS;
    let end = |n: u32, x: i64| {
        json!({
            "id": id(n), "solid": id(CHIP), "scope": "halfspace", "material": id(TIN),
            "plane": [x, 0, 0, -600_000],
        })
    };
    package(
        1,
        [
            (
                Document::Geometry,
                vec![
                    json!({
                        "id": id(CHIP), "type": "prism", "depth": 500_000,
                        "profile": [
                            [-1_000_000, -600_000], [1_000_000, -600_000], [1_000_000, 400_000],
                            [800_000, 600_000], [-1_000_000, 600_000],
                        ],
                    }),
                    json!({
                        "id": id(CHIP_AT), "type": "instance", "nm": [0, 0, 0],
                        "target": id(CHIP), "turn": 0,
                    }),
                ],
            ),
            (
                Document::Contacts,
                vec![
                    seat("1", 0x15, &[CHIP_AT], [-800_000, 0, 0], left),
                    seat("2", 0x16, &[CHIP_AT], [800_000, 0, 0], right),
                ],
            ),
            (
                Document::Configurations,
                vec![json!({"id": id(STATE), "name": "Default", "roots": [id(CHIP_AT)]})],
            ),
            (
                Document::Surfaces,
                vec![all(middle, CHIP, BLACK), end(left, 1), end(right, -1)],
            ),
        ],
        json!([{
            "state": id(STATE), "path": [id(CHIP_AT)], "region": id(left), "material": id(GOLD),
        }]),
    )
}

/// The pin's solid in [`header`].
pub const PIN: u32 = 0x20;
/// The region of [`PIN`].
pub const PIN_REGION: u32 = 0x24;
/// The pins' occurrences in [`header`], in contact order.
pub const PINS: [u32; 3] = [0x31, 0x32, 0x33];
/// The occurrence of [`header`]'s row of pins, an assembly.
pub const PIN_ROW: u32 = 0x30;

/// A body with three round pins under it, format 1: one cylinder of radius 0.25 mm and
/// 3 mm long placed three times by an assembly, 1 mm below the seating plane, and once
/// more lying along −Y as a key.
pub fn header() -> Rows {
    let (body, body_at, row, key) = (0x21, 0x22, 0x23, 0x34);
    let pin = |n: u32, x: i64| {
        json!({
            "id": id(n), "type": "instance", "nm": [x, 0, 0], "target": id(PIN), "turn": 0,
        })
    };
    let mut geometry = vec![
        json!({"id": id(PIN), "type": "cylinder", "radius": 250_000, "depth": 3_000_000}),
        json!({
            "id": id(body), "type": "prism", "depth": 1_500_000,
            "profile": [
                [-3_810_000, -1_270_000], [3_810_000, -1_270_000], [3_810_000, 1_270_000],
                [-3_810_000, 1_270_000],
            ],
        }),
        json!({
            "id": id(body_at), "type": "instance", "nm": [0, 0, 0], "target": id(body), "turn": 0,
        }),
        json!({"id": id(row), "type": "assembly", "children": PINS.map(id)}),
        json!({
            "id": id(PIN_ROW), "type": "instance", "nm": [0, 0, -1_000_000], "target": id(row),
            "turn": 0,
        }),
        json!({
            "id": id(key), "type": "instance", "nm": [2_540_000, 0, 2_000_000],
            "target": id(PIN), "turn": 0, "upright": true,
        }),
    ];
    geometry.extend([
        pin(PINS[0], -2_540_000),
        pin(PINS[1], 0),
        pin(PINS[2], 2_540_000),
    ]);
    let contacts = (PINS.iter().zip(["1", "2", "3"]).zip(0x41..))
        .map(|((at, number), n)| seat(number, n, &[PIN_ROW, *at], [0, 0, 0], PIN_REGION))
        .collect();
    package(
        1,
        [
            (Document::Geometry, geometry),
            (Document::Contacts, contacts),
            (
                Document::Configurations,
                vec![json!({
                    "id": id(STATE), "name": "Default", "roots": [id(body_at), id(PIN_ROW), id(key)],
                })],
            ),
            (
                Document::Surfaces,
                vec![all(PIN_REGION, PIN, TIN), all(0x25, body, BLACK)],
            ),
        ],
        json!([{
            "state": id(STATE), "path": [id(PIN_ROW), id(PINS[1])], "region": id(PIN_REGION),
            "material": id(GOLD),
        }]),
    )
}

/// The solid of [`resistor`].
pub const ROD: u32 = 0x50;
/// The bands of [`resistor`], in reading order.
pub const BANDS: [u32; 3] = [0x61, 0x62, 0x63];
/// The sequence [`BANDS`] are in.
pub const SEQUENCE: u32 = 0x60;
/// Where [`resistor`]'s text goes.
pub const LAYOUT: u32 = 0x64;
/// The material of [`resistor`] with a height image and a recipe.
pub const TEXTURED: u32 = 0x70;

/// A lying rod with three colour bands, format 2: a cylinder of radius 1 mm and 4 mm
/// long, its material with a height image and a recipe, a sequence, a layout and a ring.
pub fn resistor() -> Rows {
    let at = 0x51;
    let source = json!({"kind": "illustrative", "evidence": id(EVIDENCE)});
    let band = |(i, n): (usize, &u32)| {
        json!({
            "id": id(*n), "solid": id(ROD), "scope": "wrap", "material": id(GOLD),
            "size": [6_283_185, 250_000], "start": 0, "offset": 500_000 + 600_000 * i as i64,
            "band": {"sequence": id(SEQUENCE), "index": i, "palette": [
                {"colour": "gold", "material": id(GOLD)}, {"colour": "red", "material": id(BLACK)},
            ]},
        })
    };
    let mut surfaces = vec![
        {
            let mut region = all(0x52, ROD, TEXTURED);
            region["role"] = "body".into();
            region
        },
        json!({"id": id(SEQUENCE), "solid": id(ROD), "scope": "sequence", "role": "value-bands"}),
        json!({
            "id": id(LAYOUT), "solid": id(ROD), "scope": "layout", "role": "series",
            "anchor": id(0x52), "origin": [0, 3_000_000], "angle": 0,
            "size": [2_000_000, 400_000], "letter": 300_000, "align": ["center", "middle"],
            "layer": 1,
        }),
        json!({
            "id": id(0x65), "solid": id(ROD), "scope": "ring", "material": id(GOLD),
            "anchor": id(0x52), "origin": [0, 0, 0], "axis": [0, 0, 1], "offset": 3_500_000,
            "length": 250_000,
            "profile": {
                "mode": "levelling", "thickness": 3000, "edge": 8000, "smoothing": 80,
                "source": source,
            },
        }),
    ];
    surfaces.extend(BANDS.iter().enumerate().map(band));
    let mut rows = package(
        2,
        [
            (
                Document::Geometry,
                vec![
                    json!({
                        "id": id(ROD), "type": "cylinder", "radius": 1_000_000, "depth": 4_000_000,
                    }),
                    json!({
                        "id": id(at), "type": "instance", "nm": [0, 2_000_000, 1_000_000],
                        "target": id(ROD), "turn": 0, "upright": true,
                    }),
                ],
            ),
            // Lying down, the rod touches the board along its −Y line.
            (
                Document::Contacts,
                vec![seat("1", 0x53, &[at], [0, -1_000_000, 100_000], 0x52)],
            ),
            (
                Document::Configurations,
                vec![json!({"id": id(STATE), "name": "Default", "roots": [id(at)]})],
            ),
            (Document::Surfaces, surfaces),
        ],
        json!([]),
    );
    let (height, recipe) = (height_image(), recipe());
    let listed = |mime: &str, bytes: &[u8]| {
        json!({
            "hash": sha256_hex(bytes), "mime": mime, "license": "CC0-1.0",
            "evidence": id(EVIDENCE), "bytes": bytes.len(),
        })
    };
    rows.table(Document::Materials).push(json!({
        "id": id(TEXTURED), "base": [70, 60, 40], "rough": 60, "metal": 0,
        "height": {
            "resource": sha256_hex(&height), "low": -2000, "high": 2000, "source": source,
            "wrap": "repeat", "transform": ["1/100000", 0, 0, 0, "1/100000", 0],
        },
        "texture": {"resource": sha256_hex(&recipe), "source": source},
    }));
    let mut resources = vec![listed(PNG, &height), listed(RECIPE, &recipe)];
    resources.sort_by_key(|r| r["hash"].to_string());
    rows.row(Document::Package, PACKAGE)["resources"] = resources.into();
    rows.resources = vec![height, recipe];
    rows
}

/// The body of [`axial`].
pub const AXIAL: u32 = 0x120;
/// The bands of [`axial`], in reading order: on a thick end, over the slope beside it, and
/// on the waist.
pub const AXIAL_BANDS: [u32; 3] = [0x122, 0x123, 0x124];
/// The stripe along the waist of [`axial`], over a quarter of a turn.
pub const STRIPE: u32 = 0x125;
/// The red paint of [`axial`], 10 µm thick with edges 40 µm wide.
pub const RED: u32 = 0x126;

/// The body of an axial resistor standing on its end, format 2: 2 mm across at its ends and
/// 1.6 mm between them, 6 mm long, with three bands of a sequence and a stripe, all rings.
pub fn axial() -> Rows {
    let mut draft = Draft::new(0x200);
    draft.turned(&[
        ([0.8, 0.0], Some(([0.8, 0.2], true))),
        ([1.0, 0.2], None),
        ([1.0, 1.2], None),
        ([0.8, 1.7], None),
        ([0.8, 4.3], None),
        ([1.0, 4.8], None),
        ([1.0, 5.8], Some(([0.8, 5.8], true))),
        ([0.8, 6.0], None),
    ]);
    draft.shell();
    let mut rows = cad(draft.brep(AXIAL));
    let ring = |n: u32, offset: i64, length: i64| {
        json!({
            "id": id(n), "solid": id(AXIAL), "scope": "ring", "material": id(RED),
            "anchor": id(0x102), "origin": [0, 0, 0], "axis": [0, 0, 1], "offset": offset,
            "length": length,
        })
    };
    let places = [
        (400_000, 500_000),
        (1_300_000, 300_000),
        (2_000_000, 400_000),
    ];
    for (i, (n, (offset, length))) in AXIAL_BANDS.into_iter().zip(places).enumerate() {
        let mut row = ring(n, offset, length);
        row["band"] = json!({"sequence": id(SEQUENCE), "index": i, "palette": [
            {"colour": "gold", "material": id(GOLD)}, {"colour": "red", "material": id(RED)},
        ]});
        rows.table(Document::Surfaces).push(row);
    }
    let mut stripe = ring(STRIPE, 2_800_000, 1_200_000);
    stripe["start"] = 0.into();
    stripe["sweep"] = 90_000.into();
    rows.table(Document::Surfaces).extend([
        stripe,
        json!({"id": id(SEQUENCE), "solid": id(AXIAL), "scope": "sequence", "role": "value-bands"}),
    ]);
    rows.table(Document::Materials).push(json!({
        "id": id(RED), "base": [40, 2, 1], "rough": 45, "metal": 0,
        "profile": {
            "mode": "conformal", "thickness": 10_000, "edge": 40_000, "smoothing": 0,
            "source": {"kind": "illustrative", "evidence": id(EVIDENCE)},
        },
    }));
    rows
}

/// A one-pixel 16-bit gray PNG.
pub fn height_image() -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], body: &[u8]| {
        out.extend((body.len() as u32).to_be_bytes());
        let both = [kind, body].concat();
        out.extend(&both);
        out.extend(crc32(&both).to_be_bytes());
    };
    chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 16, 0, 0, 0, 0]);
    // One stored block: the filter byte and the sample 0x8000, then its Adler-32.
    chunk(
        b"IDAT",
        &[0x78, 1, 1, 3, 0, 0xfc, 0xff, 0, 0x80, 0, 1, 3, 0, 0x81],
    );
    chunk(b"IEND", &[]);
    out
}

/// A small moulded-surface recipe.
pub fn recipe() -> Vec<u8> {
    let value = json!({
        "format": 1, "algorithm": "field1", "space": "object", "origin": [0, 0, 0],
        "axes": [[1_000_000, 0, 0], [0, 1_000_000, 0], [0, 0, 1_000_000]],
        "nodes": [
            {"op": "axis", "axis": 0}, {"op": "axis", "axis": 1}, {"op": "axis", "axis": 2},
            {"op": "noise1", "xyz": [0, 1, 2], "spacing": [40_000, 40_000, 40_000], "seed": 23},
        ],
        "outputs": {"rough": 3},
    });
    canonical::recipe(&value).expect("every key is there")
}

/// The solid of [`cad_box`].
pub const CAD_BOX: u32 = 0x80;

/// A 1 mm cube given as explicit topology, format 1: what a CAD script exports.
pub fn cad_box() -> Rows {
    let (at, region) = (0x81, 0x82);
    // Corner i of the cube is at its three bits.
    let bit = |i: usize, k: usize| i64::from(i >> k & 1 == 1);
    let vertices: Vec<Value> = (0..8)
        .map(|i| json!([i + 1, [bit(i, 0), bit(i, 1), bit(i, 2)], 0]))
        .collect();
    let mut pairs = Vec::new();
    for k in 0..3 {
        pairs.extend((0..8).filter(|i| i >> k & 1 == 0).map(|i| (i, i | 1 << k)));
    }
    let edges: Vec<Value> = (pairs.iter().enumerate())
        .map(|(n, (a, b))| {
            let from: Vec<i64> = (0..3).map(|k| bit(*a, k)).collect();
            let along: Vec<i64> = (0..3).map(|k| bit(*b, k) - bit(*a, k)).collect();
            json!([
                n + 1,
                [a + 1, -(*b as i64 + 1)],
                [0, 1],
                ["line", from, along],
                0
            ])
        })
        .collect();
    // Each face: its corners in turn, counter-clockwise seen from outside.
    let faces = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    let faces: Vec<Value> = (faces.iter().enumerate())
        .map(|(n, corners)| {
            let point = |i: usize| [0, 1, 2].map(|k| bit(corners[i % 4], k));
            let less = |a: [i64; 3], b: [i64; 3]| [0, 1, 2].map(|k| a[k] - b[k]);
            let (x, y) = (less(point(1), point(0)), less(point(3), point(0)));
            let z = [
                x[1] * y[2] - x[2] * y[1],
                x[2] * y[0] - x[0] * y[2],
                x[0] * y[1] - x[1] * y[0],
            ];
            let square = [[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]];
            let uses: Vec<Value> = (0..4)
                .map(|i| {
                    let (a, b) = (corners[i], corners[(i + 1) % 4]);
                    let edge = pairs.iter().position(|p| *p == (a.min(b), a.max(b)));
                    let edge = edge.expect("neighbouring corners share an edge") as i64 + 1;
                    // The curve runs the edge's way, whichever way the loop does.
                    let (sign, from, to) = match a < b {
                        true => (1, square[i], square[i + 1]),
                        false => (-1, square[i + 1], square[i]),
                    };
                    json!([
                        edge * sign,
                        ["line", from, [to[0] - from[0], to[1] - from[1]]]
                    ])
                })
                .collect();
            json!([
                id(0x90 + n as u32),
                1,
                ["Plane", [point(0), x, y, z]],
                [uses],
                0
            ])
        })
        .collect();
    package(
        1,
        [
            (
                Document::Geometry,
                vec![
                    json!({
                        "id": id(CAD_BOX), "type": "brep", "unitNm": 1_000_000,
                        "vertices": vertices, "edges": edges, "shells": [[1, faces]],
                    }),
                    json!({
                        "id": id(at), "type": "instance", "nm": [0, 0, 0], "target": id(CAD_BOX),
                        "turn": 0,
                    }),
                ],
            ),
            (Document::Contacts, Vec::new()),
            (
                Document::Configurations,
                vec![json!({"id": id(STATE), "name": "Default", "roots": [id(at)]})],
            ),
            (Document::Surfaces, vec![all(region, CAD_BOX, BLACK)]),
        ],
        json!([]),
    )
}

/// A format 2 package of `solid`, a row of `geometry.json`, placed once at the origin
/// with a tolerance of 100 nm, as CAD solids have.
pub fn cad(solid: Value) -> Rows {
    let (at, region) = (0x101, 0x102);
    let row = solid["id"].clone();
    let mut rows = package(
        2,
        [
            (
                Document::Geometry,
                vec![
                    solid,
                    json!({
                        "id": id(at), "type": "instance", "nm": [0, 0, 0], "target": row,
                        "turn": 0,
                    }),
                ],
            ),
            (Document::Contacts, Vec::new()),
            (
                Document::Configurations,
                vec![json!({"id": id(STATE), "name": "Default", "roots": [id(at)]})],
            ),
            (
                Document::Surfaces,
                vec![json!({
                    "id": id(region), "solid": row, "scope": "all", "material": id(BLACK),
                })],
            ),
        ],
        json!([]),
    );
    rows.row(Document::Package, PACKAGE)["tolerance"] = 100.into();
    rows
}

/// The case of [`hollow`].
pub const CASE: u32 = 0x100;
/// The pin of [`hollow`].
pub const CASE_PIN: u32 = 0x110;
/// Where the pin of [`hollow`] is placed.
pub const CASE_PIN_AT: u32 = 0x111;

/// The case of [`hollow`] while it is drawn: a 10 × 6 × 4 mm block standing on z = 0,
/// its east side split at half height, a 1 mm hole right through at x = −3, and shut
/// inside it a 3 × 4 × 2 mm void.
pub fn case_draft() -> Draft {
    let mut draft = Draft::new(0x200);
    let outline = [[-5.0, -3.0], [5.0, -3.0], [5.0, 3.0], [-5.0, 3.0]];
    draft.block(&outline, [0.0, 4.0], &[([-3.0, 0.0], 0.5)], Some((1, 2.0)));
    draft.shell();
    let outline = [[0.5, -2.0], [3.5, -2.0], [3.5, 2.0], [0.5, 2.0]];
    draft.block(&outline, [1.0, 3.0], &[], None);
    draft.shell();
    draft
}

/// A hollow case with a pin through it, format 2: two shells, inner loops, a side in two
/// faces, and the wall of the hole shared by the case and the pin, each facing the other.
pub fn hollow() -> Rows {
    let mut pin = Draft::new(0x300);
    pin.turned(&[([0.5, 0.0], None), ([0.5, 5.0], None)]);
    pin.shell();
    let region = 0x112;
    let mut rows = cad(case_draft().brep(CASE));
    rows.table(Document::Geometry).extend([
        pin.brep(CASE_PIN),
        json!({
            "id": id(CASE_PIN_AT), "type": "instance", "nm": [-3_000_000, 0, -1_000_000],
            "target": id(CASE_PIN), "turn": 0,
        }),
    ]);
    rows.table(Document::Surfaces)
        .push(all(region, CASE_PIN, TIN));
    rows.table(Document::Contacts)
        .push(seat("1", 0x113, &[CASE_PIN_AT], [0, 0, 0], region));
    rows.row(Document::Configurations, STATE)["roots"] = json!([id(0x101), id(CASE_PIN_AT)]);
    rows
}

/// The body of an aluminium capacitor while it is drawn: 8 mm across and 9.5 mm high,
/// with a rolled groove of radius 0.5 mm and its top edge cut off at 45°.
pub fn can_draft() -> Draft {
    let mut draft = Draft::new(0x200);
    draft.turned(&[
        ([4.0, 0.0], None),
        ([4.0, 1.0], Some(([4.0, 1.5], false))),
        ([4.0, 2.0], None),
        ([4.0, 9.0], None),
        ([3.5, 9.5], None),
    ]);
    draft.shell();
    draft
}

/// A 4 × 3 × 2 mm block about the origin with every edge rounded to 0.25 mm, while it
/// is drawn.
pub fn rounded_draft() -> Draft {
    let mut draft = Draft::new(0x200);
    draft.rounded([2.0, 1.5, 1.0], 0.25);
    draft.shell();
    draft
}

/// [`cad_box`] with its first edge written as a spline.
pub fn splined_box() -> Rows {
    let mut rows = cad_box();
    rows.row(Document::Geometry, CAD_BOX)["edges"][0][3] = json!([
        "spline",
        1,
        false,
        [[0, 2], [1, 2]],
        [[[0, 0, 0], 1], [[1, 0, 0], 1]]
    ]);
    rows
}

/// A 5/3 × 1 × 1 mm block: a length no decimal writes. The solid is [`CASE`].
pub fn thirds() -> Rows {
    let long = 5.0 / 3.0;
    let mut draft = Draft::new(0x200);
    let outline = [[0.0, 0.0], [long, 0.0], [long, 1.0], [0.0, 1.0]];
    draft.block(&outline, [0.0, 1.0], &[], None);
    draft.shell();
    let text = draft.brep(CASE).to_string();
    let bits = number(long).to_string();
    let solid = serde_json::from_str(&text.replace(&bits, "\"5/3\""));
    cad(solid.expect("only a number changed"))
}
