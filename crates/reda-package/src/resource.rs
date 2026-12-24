//! The resources a package carries: PNG pictures and texture recipes. A picture's
//! structure is checked here; its pixels are decoded where they are drawn.

use serde_json::Value;

use crate::canonical;
use crate::issue::Code;
use crate::schema;

/// The media type of a PNG picture.
pub const PNG: &str = "image/png";
/// The media type of a texture recipe.
pub const RECIPE: &str = "application/vnd.reda.texture+json";

/// The most pixels along either side of a picture.
const MAX_PIXELS: u32 = 8192;
/// The most nodes on a path through a recipe, both ends counted.
const MAX_RECIPE_DEPTH: usize = 32;

/// What is wrong with a resource: the rule, the JSON pointer when it has one, and why.
pub(crate) type Fault = (Code, String, String);

/// What a PNG's header says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Bits per channel.
    pub depth: u8,
    /// PNG's colour type: 0 gray, 2 RGB, 3 palette, 4 gray with alpha, 6 RGBA.
    pub colour: u8,
    /// Whether it has a `tRNS` chunk.
    pub transparent: bool,
}

impl Picture {
    /// Whether it can be a height image: one 16-bit gray channel and no transparency.
    pub fn is_height(&self) -> bool {
        self.depth == 16 && self.colour == 0 && !self.transparent
    }
}

/// Reads a PNG's structure: its signature, every chunk's checksum, and its header.
pub(crate) fn png(bytes: &[u8]) -> Result<Picture, String> {
    let mut rest = (bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")).ok_or("it isn't a PNG")?;
    let mut picture: Option<Picture> = None;
    let mut data = false;
    loop {
        let (head, after) = rest.split_at_checked(8).ok_or("the PNG is cut short")?;
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let kind = &head[4..8];
        let (body, after) = after
            .split_at_checked(length)
            .ok_or("the PNG is cut short")?;
        let (sum, after) = after.split_at_checked(4).ok_or("the PNG is cut short")?;
        if crc32(&rest[4..8 + length]).to_be_bytes() != sum {
            return Err("a PNG chunk's checksum is wrong".into());
        }
        match (kind, &mut picture) {
            (b"IHDR", None) if length == 13 => {
                let number =
                    |i: usize| u32::from_be_bytes([body[i], body[i + 1], body[i + 2], body[i + 3]]);
                let (width, height, depth, colour) = (number(0), number(4), body[8], body[9]);
                let known = match colour {
                    0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
                    3 => matches!(depth, 1 | 2 | 4 | 8),
                    2 | 4 | 6 => matches!(depth, 8 | 16),
                    _ => false,
                };
                if !known || body[10] != 0 || body[11] != 0 || body[12] > 1 {
                    return Err("the PNG's header is not a valid one".into());
                }
                if width == 0 || height == 0 || width > MAX_PIXELS || height > MAX_PIXELS {
                    return Err(format!(
                        "the picture is {width} × {height}; 8192 is the most"
                    ));
                }
                picture = Some(Picture {
                    width,
                    height,
                    depth,
                    colour,
                    transparent: false,
                });
            }
            (b"IHDR", _) | (_, None) => return Err("the PNG has no valid header first".into()),
            (b"tRNS", Some(p)) => p.transparent = true,
            (b"IDAT", _) => data = true,
            (b"IEND", Some(p)) => {
                return match (data, after.is_empty()) {
                    (false, _) => Err("the PNG has no picture data".into()),
                    (_, false) => Err("there is data after the PNG's end".into()),
                    _ => Ok(*p),
                };
            }
            _ => {}
        }
        rest = after;
    }
}

/// CRC-32 as PNG uses it.
pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for b in bytes {
        crc ^= u32::from(*b);
        for _ in 0..8 {
            crc = crc >> 1 ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// Everything wrong with a texture recipe.
/// `value` is its JSON.
pub(crate) fn recipe(bytes: &[u8], value: &Value) -> Vec<Fault> {
    let known = value["format"].as_i64().is_none_or(|f| f == 1);
    let algorithm = value["algorithm"].as_str().unwrap_or("field1");
    if !known || algorithm != "field1" {
        let what = if known {
            format!("the algorithm `{algorithm:.64}`")
        } else {
            "this recipe format".into()
        };
        let path = if known { "/algorithm" } else { "/format" };
        let why = format!("this version of REDA doesn't know {what}");
        return vec![(Code::FormatUnsupported, path.into(), why)];
    }
    let faults = schema::check_recipe(value);
    if !faults.is_empty() {
        return faults;
    }
    if canonical::recipe(value).as_deref() != Some(bytes) {
        return vec![(
            Code::JsonNotCanonical,
            String::new(),
            "its bytes are not canonical".into(),
        )];
    }
    let mut faults = Vec::new();
    let mut graph =
        |path: String, why: &str| faults.push((Code::RecipeGraph, path, why.to_owned()));
    let axes: Vec<Vec<i64>> = (value["axes"].as_array().into_iter().flatten())
        .map(|row| {
            row.as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_i64)
                .collect()
        })
        .collect();
    if !orthonormal(&axes) {
        graph(
            "/axes".into(),
            "the axes are not right-handed, square and of unit length",
        );
    }
    let nodes = value["nodes"].as_array().map_or(&[][..], Vec::as_slice);
    let mut depth = vec![1usize; nodes.len()];
    let mut used = vec![false; nodes.len()];
    for (i, node) in nodes.iter().enumerate() {
        for (key, at) in inputs(node) {
            if at >= i {
                graph(
                    format!("/nodes/{i}/{key}"),
                    "a node can only refer to earlier ones",
                );
                continue;
            }
            used[at] = true;
            depth[i] = depth[i].max(depth[at] + 1);
        }
        if depth[i] == MAX_RECIPE_DEPTH + 1 {
            graph(
                format!("/nodes/{i}"),
                "the path to this node is over 32 nodes long",
            );
        }
        let spacing = |k: usize| node["spacing"][k].as_i64().unwrap_or(0);
        if node["op"] == "grain1" && spacing(0) <= spacing(1).max(spacing(2)) {
            let why = "the grain's first spacing must be the largest";
            graph(format!("/nodes/{i}/spacing"), why);
        }
        if node["op"] == "gradient" && node["low"].as_i64() >= node["high"].as_i64() {
            graph(format!("/nodes/{i}/low"), "low must be below high");
        }
    }
    for (name, output) in value["outputs"].as_object().into_iter().flatten() {
        let list = output
            .as_array()
            .map_or(std::slice::from_ref(output), Vec::as_slice);
        for at in list.iter().filter_map(Value::as_u64) {
            match used.get_mut(at as usize) {
                Some(used) => *used = true,
                None => graph(format!("/outputs/{name}"), "there is no such node"),
            }
        }
    }
    if let Some(i) = used.iter().position(|u| !u) {
        graph(format!("/nodes/{i}"), "no output uses this node");
    }
    faults
}

/// The nodes a node reads, and under which key.
fn inputs(node: &Value) -> Vec<(String, usize)> {
    let one = |key: &str| Some((key.to_owned(), node[key].as_u64()? as usize));
    let mut out: Vec<_> = ["a", "b", "mask"].into_iter().filter_map(one).collect();
    for (k, at) in node["xyz"].as_array().into_iter().flatten().enumerate() {
        out.extend(at.as_u64().map(|at| (format!("xyz/{k}"), at as usize)));
    }
    out
}

/// Whether three rows in millionths are a right-handed frame, each dot product within
/// 0.000005.
fn orthonormal(axes: &[Vec<i64>]) -> bool {
    const UNIT: i64 = 1_000_000_000_000;
    let [a, b, c] = axes else {
        return false;
    };
    let dot = |u: &[i64], v: &[i64]| -> i64 { u.iter().zip(v).map(|(x, y)| x * y).sum() };
    let near = |v: i64, to: i64| (v - to).abs() <= 5_000_000;
    let cross = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let handed = (cross.iter().zip(c))
        .map(|(x, y)| i128::from(*x) * i128::from(*y))
        .sum::<i128>();
    [a, b, c].iter().all(|v| near(dot(v, v), UNIT))
        && [(a, b), (b, c), (a, c)]
            .iter()
            .all(|(u, v)| near(dot(u, v), 0))
        && handed > 0
}
