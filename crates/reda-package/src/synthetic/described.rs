//! Made-up Model descriptions, as a script writes them: a chip, a QFN and a connector.
//! They describe no real part.

use serde_json::{Map, Value, json};

use super::Draft;

/// The shape UUID of every description here.
pub const SHAPE: &str = "5a0f2f43-3c0f-5f0e-9d3f-0d0c5b8f1a11";

/// `draft` as a described solid, its faces named in the order they were drawn.
pub fn named(draft: &Draft, names: &[String]) -> Value {
    let mut solid = draft.brep(0);
    let mut names = names.iter();
    let shells = solid["shells"].as_array_mut().into_iter().flatten();
    for face in shells.flat_map(|s| s[1].as_array_mut().into_iter().flatten()) {
        face[0] = names.next().expect("a name for every face").as_str().into();
    }
    assert!(names.next().is_none(), "a face for every name");
    let fields = solid.as_object_mut().expect("a row");
    fields.remove("id");
    fields.remove("unitNm");
    solid
}

/// A block about the origin in X and Y, with round holes through it by name.
pub(super) fn block(size: [f64; 2], z: [f64; 2], holes: &[(&str, [f64; 2], f64)]) -> Value {
    let [x, y] = size.map(|v| v / 2.0);
    let mut draft = Draft::new(0);
    let outline = [[-x, -y], [x, -y], [x, y], [-x, y]];
    let bores: Vec<_> = holes.iter().map(|(_, at, r)| (*at, *r)).collect();
    draft.block(&outline, z, &bores, None);
    draft.shell();
    let mut names: Vec<String> = ["front", "right", "back", "left"].map(String::from).into();
    names.extend(holes.iter().map(|(name, ..)| (*name).to_owned()));
    names.extend(["bottom", "top"].map(String::from));
    named(&draft, &names)
}

pub(super) fn description(tables: Value) -> Value {
    let mut out = json!({
        "format": 1, "shape": SHAPE, "tolerance": 100, "inputs": "0".repeat(64),
        "materials": {
            "material/body": {"base": [2, 2, 2], "rough": 60, "metal": 0},
            "material/tin": {"base": [70, 70, 68], "rough": 30, "metal": 100},
        },
        "evidence": {"evidence/drawing": {
            "maker": "Example", "document": "EXAMPLE", "title": "A made-up part",
            "revision": "A", "url": "urn:example", "drawing": "Figure 1",
            "claims": ["Made-up sizes"],
        }},
    });
    for (table, rows) in tables.as_object().into_iter().flatten() {
        out[table] = rows.clone();
    }
    out
}

pub(super) fn all(solid: &str, material: &str) -> Value {
    json!({"solid": solid, "scope": "all", "material": material})
}

/// A disc 1 mm across and as high as the body of [`chip`], a solid to put in its place.
pub fn disc() -> Value {
    let mut draft = Draft::new(0);
    draft.turned(&[([0.5, 0.0], None), ([0.5, 0.45], None)]);
    draft.shell();
    named(&draft, &["bottom", "top", "wall"].map(String::from))
}

/// A ring round [`disc`] from 0.1 mm up, `length` nm high.
pub fn ring(length: i64) -> Value {
    json!({
        "solid": "solid/body", "scope": "ring", "anchor": "region/body",
        "material": "material/tin", "origin": [0, 0, 0], "axis": [0, 0, 1],
        "offset": 100_000, "length": length,
    })
}

/// A 1.6 × 0.8 × 0.45 mm chip: a body between two metal ends, one solid placed twice.
pub fn chip() -> Value {
    let end = |x: i64, turn: i64| json!({"places": "solid/end", "nm": [x, 0, 0], "turn": turn});
    let contact = |number: &str, end: &str| {
        json!({"number": number, "seats": [
            {"path": [end], "seat": [0, 0, 0], "region": "region/end"},
        ]})
    };
    description(json!({
        "solids": {
            "solid/body": block([1.0, 0.8], [0.0, 0.45], &[]),
            "solid/end": block([0.3, 0.8], [0.0, 0.45], &[]),
        },
        "occurrences": {
            "body": {"places": "solid/body"},
            "end/1": end(-650_000, 0),
            "end/2": end(650_000, 2),
        },
        "configurations": {
            "state": {"name": "Seated", "roots": ["body", "end/1", "end/2"]},
        },
        "regions": {
            "region/body": all("solid/body", "material/body"),
            "region/end": all("solid/end", "material/tin"),
        },
        "contacts": {"contact/1": contact("1", "end/1"), "contact/2": contact("2", "end/2")},
    }))
}

/// The chip with a lever on it that stands up when `Open`, 1.05 mm high, and lies flat when
/// `Closed`, 0.65 mm high. Its finish `Tinned` gives the body the metal of its ends.
pub fn latch() -> Value {
    let mut out = chip();
    out["solids"]["solid/lever"] = block([1.0, 0.2], [0.0, 0.6], &[]);
    out["regions"]["region/lever"] = all("solid/lever", "material/tin");
    out["occurrences"]["lever/open"] =
        json!({"places": "solid/lever", "nm": [0, -300_000, 450_000]});
    out["occurrences"]["lever/closed"] = json!({"places": "solid/lever", "frame": {
        "origin": [0, 300_000, 550_000], "x": [1, 0, 0], "y": [0, 0, 1],
    }});
    let state =
        |name: &str, lever: &str| json!({"name": name, "roots": ["body", "end/1", "end/2", lever]});
    out["configurations"] = json!({
        "state/open": state("Open", "lever/open"),
        "state/closed": state("Closed", "lever/closed"),
    });
    let states = ["state/open", "state/closed"];
    for contact in ["contact/1", "contact/2"] {
        let seat = out["contacts"][contact]["seats"][0].clone();
        let seats = states.map(|state| {
            let mut seat = seat.clone();
            seat["configuration"] = state.into();
            seat
        });
        out["contacts"][contact]["seats"] = json!(seats);
    }
    let bindings = states.map(|state| {
        json!({"path": ["body"], "region": "region/body", "material": "material/tin",
               "configuration": state})
    });
    out["variants"] = json!({"finish/tinned": {
        "name": "Tinned", "part": SHAPE, "evidence": ["evidence/drawing"], "markings": [],
        "bindings": bindings,
    }});
    out
}

/// A 3 × 3 × 0.85 mm QFN with 16 leads on a 0.5 mm pitch and a thermal pad, which is
/// contact 17. The leads and the pad stand 20 µm out of the body's underside.
pub fn qfn() -> Value {
    let mut occurrences = Map::new();
    let mut contacts = Map::new();
    let mut roots = vec!["body".to_owned(), "pad".to_owned()];
    occurrences.insert("body".into(), json!({"places": "solid/body"}));
    occurrences.insert("pad".into(), json!({"places": "solid/pad"}));
    let mut contact = |number: i64, on: &str, region: &str| {
        let seats = json!([{"path": [on], "seat": [0, 0, 0], "region": region}]);
        let row = json!({"number": number.to_string(), "seats": seats});
        contacts.insert(format!("contact/{number}"), row);
    };
    contact(17, "pad", "region/pad");
    for n in 0..16 {
        // Down the left side, and on counter-clockwise.
        let along = 750_000 - 500_000 * (n % 4);
        let (at, turn) = match n / 4 {
            0 => ([-1_300_000, along], 0),
            1 => ([-along, -1_300_000], 1),
            2 => ([1_300_000, -along], 2),
            _ => ([along, 1_300_000], 3),
        };
        let name = format!("lead/{}", n + 1);
        let nm = [at[0], at[1], 0];
        occurrences.insert(
            name.clone(),
            json!({"places": "solid/lead", "nm": nm, "turn": turn}),
        );
        contact(n + 1, &name, "region/lead");
        roots.push(name);
    }
    description(json!({
        "solids": {
            "solid/body": block([3.0, 3.0], [0.02, 0.85], &[]),
            "solid/lead": {"type": "prism", "depth": 20_000, "profile": [
                [-200_000, -125_000], [75_000, -125_000, 1, 75_000, 0], [75_000, 125_000],
                [-200_000, 125_000],
            ]},
            "solid/pad": {"type": "prism", "depth": 20_000, "profile": [
                [-850_000, -850_000], [850_000, -850_000], [850_000, 850_000],
                [-550_000, 850_000], [-850_000, 550_000],
            ]},
        },
        "occurrences": occurrences,
        "configurations": {"state": {
            "name": "Seated", "roots": roots, "maximum": {"height": 900_000},
        }},
        "regions": {
            "region/body": all("solid/body", "material/body"),
            "region/lead": all("solid/lead", "material/tin"),
            "region/pad": all("solid/pad", "material/tin"),
            "layout/device": {
                "solid": "solid/body", "scope": "layout", "role": "device",
                "anchor": "region/body", "origin": [-1_200_000, -200_000], "angle": 0,
                "size": [2_400_000, 500_000], "letter": 450_000,
                "align": ["center", "middle"], "layer": 1,
            },
        },
        "contacts": contacts,
    }))
}

/// A header of three round pins 2.54 mm apart, each filling a hole through the housing.
/// With `pegged` the housing has one more feature, a hole for a peg, and its top is
/// finished on its own.
pub fn connector(pegged: bool) -> Value {
    let pitch = 2.54;
    let mut holes = vec![
        ("hole/1", [-pitch, 0.0], 0.32),
        ("hole/2", [0.0, 0.0], 0.32),
        ("hole/3", [pitch, 0.0], 0.32),
    ];
    if pegged {
        holes.insert(0, ("hole/peg", [1.27, 0.8], 0.2));
    }
    let pin = |x: i64| json!({"places": "solid/pin", "nm": [x, 0, 0]});
    let contact = |n: i64| {
        json!({"number": n.to_string(), "seats": [{
            "path": ["pins", format!("pin/{n}")], "seat": [0, 0, 0], "region": "region/pin",
        }]})
    };
    let mut out = description(json!({
        "solids": {
            "solid/housing": block([3.0 * pitch, pitch], [0.0, 2.5], &holes),
            "solid/pin": {"type": "cylinder", "radius": 320_000, "depth": 11_600_000},
        },
        "groups": {"group/pins": {"children": ["pin/1", "pin/2", "pin/3"]}},
        "occurrences": {
            "housing": {"places": "solid/housing"},
            "pins": {"places": "group/pins", "nm": [0, 0, -3_000_000]},
            "pin/1": pin(-2_540_000),
            "pin/2": pin(0),
            "pin/3": pin(2_540_000),
        },
        "configurations": {"state": {"name": "Seated", "roots": ["housing", "pins"]}},
        "regions": {
            "region/housing": all("solid/housing", "material/body"),
            "region/pin": all("solid/pin", "material/tin"),
        },
        "contacts": {
            "contact/1": contact(1), "contact/2": contact(2), "contact/3": contact(3),
        },
    }));
    if pegged {
        out["regions"]["region/top"] = json!({
            "solid": "solid/housing", "faces": ["top"], "material": "material/tin",
        });
    }
    out
}
