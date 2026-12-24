//! A made-up device and a can beside it with places for print, for tests of lettering.

use serde_json::{Value, json};

use super::{BLACK, Draft, STATE, TIN, all, cad, id, package};
use crate::files::{Document, Rows};

/// The device: a box 4 × 3 × 0.9 mm.
pub const DEVICE: u32 = 0x200;
/// The regions of [`DEVICE`]: all of it, and what is less than 0.1 mm from its underside.
pub const DEVICE_REGIONS: [u32; 2] = [0x202, 0x203];
/// The can: a cylinder 4 mm across and 5 mm high, 6 mm to the right.
pub const CAN: u32 = 0x210;
/// The region of [`CAN`].
pub const CAN_REGION: u32 = 0x212;

/// The layouts: role, row, region, and the lower left corner, box and letter height in nm.
pub const LAYOUTS: [(&str, u32, u32, [i64; 5]); 5] = [
    (
        "device",
        0x220,
        0x202,
        [-1_800_000, 100_000, 3_600_000, 900_000, 700_000],
    ),
    (
        "date",
        0x221,
        0x202,
        [-1_800_000, -1_100_000, 3_600_000, 400_000, 300_000],
    ),
    (
        "underside",
        0x222,
        0x203,
        [-1_500_000, -500_000, 3_000_000, 1_000_000, 500_000],
    ),
    (
        "value",
        0x223,
        0x212,
        [-1_400_000, 100_000, 2_800_000, 1_200_000, 1_000_000],
    ),
    (
        "voltage",
        0x224,
        0x212,
        [-1_400_000, -1_100_000, 2_800_000, 900_000, 700_000],
    ),
];

/// A black device whose underside is tin, and a tin can, format 2. Every text is centred in
/// its layout except the `date`, which starts at the lower left corner.
pub fn printed() -> Rows {
    let [body, under] = DEVICE_REGIONS;
    let placed = |n: u32, target: u32, x: i64| {
        json!({
            "id": id(n), "type": "instance", "nm": [x, 0, 0], "target": id(target), "turn": 0,
        })
    };
    let layout = |(role, n, anchor, [x, y, width, height, letter]): (&str, u32, u32, [i64; 5])| {
        let solid = if anchor == CAN_REGION { CAN } else { DEVICE };
        let align = match role {
            "date" => ["left", "bottom"],
            _ => ["center", "middle"],
        };
        json!({
            "id": id(n), "solid": id(solid), "scope": "layout", "role": role,
            "anchor": id(anchor), "origin": [x, y], "angle": 0, "size": [width, height],
            "letter": letter, "align": align, "layer": 1,
        })
    };
    let mut surfaces: Vec<Value> = vec![
        all(body, DEVICE, BLACK),
        json!({
            "id": id(under), "solid": id(DEVICE), "scope": "halfspace", "material": id(TIN),
            "plane": [0, 0, 1, 100_000],
        }),
        all(CAN_REGION, CAN, TIN),
    ];
    surfaces.extend(LAYOUTS.into_iter().map(layout));
    let (x, y) = (2_000_000, 1_500_000);
    package(
        2,
        [
            (
                Document::Geometry,
                vec![
                    json!({
                        "id": id(DEVICE), "type": "prism", "depth": 900_000,
                        "profile": [[-x, -y], [x, -y], [x, y], [-x, y]],
                    }),
                    placed(0x201, DEVICE, 0),
                    json!({
                        "id": id(CAN), "type": "cylinder", "radius": 2_000_000,
                        "depth": 5_000_000,
                    }),
                    placed(0x211, CAN, 6_000_000),
                ],
            ),
            (Document::Contacts, Vec::new()),
            (
                Document::Configurations,
                vec![json!({
                    "id": id(STATE), "name": "Default", "roots": [id(0x201), id(0x211)],
                })],
            ),
            (Document::Surfaces, surfaces),
        ],
        json!([]),
    )
}

/// The body of [`diode`].
pub const DIODE: u32 = 0x240;
/// The region of [`DIODE`].
pub const DIODE_REGION: u32 = 0x242;
/// The cathode band of [`diode`].
pub const CATHODE: u32 = 0x243;
/// The two lines of [`diode`]'s code, which read along the body from its other end: `type`
/// above `date`.
pub const CODE: [u32; 2] = [0x244, 0x245];
/// The radius of [`diode`]'s body, and how long it is, in nm.
pub const DIODE_SIZE: [i64; 2] = [1_350_000, 5_200_000];

/// The body of [`diode`] while it is drawn, standing on its end: a cylinder between rounded
/// ends.
pub fn diode_draft() -> Draft {
    let mut draft = Draft::new(0x200);
    draft.turned(&[
        ([1.15, 0.0], Some(([1.15, 0.2], true))),
        ([1.35, 0.2], None),
        ([1.35, 5.0], Some(([1.15, 5.0], true))),
        ([1.15, 5.2], None),
    ]);
    draft.shell();
    draft
}

/// A made-up DO-41 diode, format 2: a black body 2.7 mm across and 5.2 mm long that lies
/// along x between two leads, with a cathode band of metal at its right end and places for
/// two lines of white code on top.
pub fn diode() -> Rows {
    let mut rows = cad(diode_draft().brep(DIODE));
    // Lying down, its way out at angle zero up and its axis to the right.
    let lying = |n: u32, target: u32, x: i64| {
        json!({
            "id": id(n), "type": "placement", "target": id(target),
            "frame": {"origin": [x, 0, 1_350_000], "x": [0, 0, 1], "y": [0, -1, 0]},
        })
    };
    let geometry = rows.table(Document::Geometry);
    geometry.retain(|r| r["id"] == id(DIODE));
    geometry.extend([
        lying(0x241, DIODE, -2_600_000),
        json!({"id": id(0x250), "type": "cylinder", "radius": 400_000, "depth": 3_000_000}),
        lying(0x251, 0x250, -5_600_000),
        lying(0x252, 0x250, 2_600_000),
    ]);
    rows.row(Document::Configurations, STATE)["roots"] = json!([id(0x241), id(0x251), id(0x252)]);
    let wall = json!({"origin": [0, 0, 0], "axis": [0, 0, 1], "start": 0});
    let line = |n: u32, role: &str, round: i64| {
        json!({
            "id": id(n), "solid": id(DIODE), "scope": "layout", "role": role,
            "anchor": id(DIODE_REGION), "wall": wall, "origin": [round, 400_000],
            "angle": 90_000, "size": [3_500_000, 700_000], "letter": 600_000,
            "align": ["center", "middle"], "layer": 1,
        })
    };
    *rows.table(Document::Surfaces) = vec![
        all(DIODE_REGION, DIODE, BLACK),
        all(0x253, 0x250, TIN),
        json!({
            "id": id(CATHODE), "solid": id(DIODE), "scope": "ring", "material": id(TIN),
            "anchor": id(DIODE_REGION), "origin": [0, 0, 0], "axis": [0, 0, 1],
            "offset": 4_100_000, "length": 700_000, "layer": 2,
        }),
        // Turned by a quarter, a line's top is the way back round the wall.
        line(CODE[0], "type", -50_000),
        line(CODE[1], "date", 750_000),
    ];
    rows
}
