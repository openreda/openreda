//! A footprint's 3D models: the `(model "<path>" …)` entries of a `.kicad_mod`, read as
//! KiCad reads them, and the two rules for finding their files that need no file system:
//! KiCad path variables ([`expand`]) and the VRML-to-STEP swap ([`candidates`]).
//!
//! What the numbers mean was checked against KiCad's source (the facts only, nothing
//! copied):
//!
//! - `pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp`, `parse3DModel`: `offset`
//!   is in mm; the older `at` is the same offset in inches; `scale` and `rotate` are kept
//!   as written, `rotate` in degrees; `hide` (bare or `(hide yes)`) and `opacity` sit
//!   beside them.
//! - `3d-viewer/3d_math.cpp`, `CalcModelMatrix`, and `pcbnew/exporters/step/
//!   step_pcb_model.cpp`, `getModelLocation`: a model point is scaled in the model's own
//!   axes, then turned about X by −x, about Y by −y and about Z by −z (fixed axes), then
//!   offset, in the footprint's Y-up frame. That is REDA's Model Body convention
//!   (`ModelBody::rotation_matrix`), so offset and rotation carry across with the same
//!   numbers; the scale has no place in a Model Body and is applied to the Model itself or
//!   reported by the caller.
//! - `step_pcb_model.cpp`, the VRML case of `getModelLabel`: for a `.wrl` or `.wrz` the
//!   STEP exporter looks for a file of the same base name with, in order, `stp`, `step`,
//!   `STP`, `STEP`, `Stp`, `Step`, `stpz`, `stpZ`, `STPZ`, `step.gz`, `stp.gz` (then IGES,
//!   which REDA does not read), and does not apply the VRML's scale to the file it finds.

use reda_model::geom::Nm;
use reda_model::{Offset3, Rotation3};

use crate::number;
use crate::sexpr::Sexp;

/// The path variables Import part resolves to the user's KiCad 3D models folder: each
/// KiCad version's own name for its library, and KiCad 5's.
pub const MODEL_DIR_VARS: &[&str] = &[
    "KICAD6_3DMODEL_DIR",
    "KICAD7_3DMODEL_DIR",
    "KICAD8_3DMODEL_DIR",
    "KICAD9_3DMODEL_DIR",
    "KICAD10_3DMODEL_DIR",
    "KISYS3DMOD",
];

/// The extensions KiCad's STEP exporter tries in place of a VRML model's, in its order,
/// leaving out IGES.
const STEP_FOR_VRML: &[&str] = &[
    "stp", "step", "STP", "STEP", "Stp", "Step", "stpz", "stpZ", "STPZ", "step.gz", "stp.gz",
];

/// One `(model …)` entry of a footprint, in REDA's units.
#[derive(Clone, Debug, PartialEq)]
pub struct FootprintModel {
    /// The file as written, path variables and all.
    pub path: String,
    /// Where the model's origin goes, in the footprint's Y-up frame: KiCad's numbers.
    pub offset: Offset3,
    /// KiCad's `(rotate (xyz …))`, which is REDA's Model Body rotation.
    pub rotation: Rotation3,
    /// The scale along the model's own x, y and z.
    pub scale: [f64; 3],
    /// Hidden in KiCad: not drawn and not exported.
    pub hidden: bool,
}

/// What a model's scale asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ModelScale {
    /// 1 on every axis.
    One,
    /// The same positive factor on every axis, other than 1: the Model can be scaled once.
    Uniform(f64),
    /// Different on some axis, or not positive: no rigid STEP placement can show it.
    Other,
}

impl FootprintModel {
    /// What the scale asks for. Factors within a millionth of each other count as equal.
    pub fn scale_kind(&self) -> ModelScale {
        let [x, y, z] = self.scale;
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-6 * a.abs().max(b.abs()).max(1.0);
        if close(x, 1.0) && close(y, 1.0) && close(z, 1.0) {
            ModelScale::One
        } else if x > 0.0 && close(x, y) && close(x, z) {
            ModelScale::Uniform(x)
        } else {
            ModelScale::Other
        }
    }

    /// Whether the path names a VRML model, which is looked for as a STEP file of the same
    /// name ([`candidates`]).
    pub fn is_vrml(&self) -> bool {
        vrml_stem(&self.path).is_some()
    }
}

/// `path` with its `.wrl` or `.wrz` cut off, when it ends in one (any case).
fn vrml_stem(path: &str) -> Option<&str> {
    let dot = path.rfind('.')?;
    let ext = &path[dot + 1..];
    if ext.contains(['/', '\\']) {
        return None;
    }
    (ext.eq_ignore_ascii_case("wrl") || ext.eq_ignore_ascii_case("wrz")).then(|| &path[..dot])
}

/// The paths to look for in place of `path`, in order: for a VRML model, the same name with
/// each STEP extension KiCad's exporter tries; otherwise `path` itself. It works on a whole
/// path or a bare file name alike.
pub fn candidates(path: &str) -> Vec<String> {
    match vrml_stem(path) {
        Some(stem) => STEP_FOR_VRML
            .iter()
            .map(|ext| format!("{stem}.{ext}"))
            .collect(),
        None => vec![path.to_owned()],
    }
}

/// `path` with its KiCad path variables (`${NAME}`, or the older `$(NAME)`) replaced by
/// `value(NAME)`. `Err` names the first variable `value` does not know.
pub fn expand(path: &str, value: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let close = match after.chars().next() {
            Some('{') => '}',
            Some('(') => ')',
            _ => {
                out.push('$');
                rest = after;
                continue;
            }
        };
        let Some(end) = after.find(close) else {
            out.push_str(&rest[at..]);
            return Ok(out);
        };
        let name = &after[1..end];
        out.push_str(&value(name).ok_or_else(|| name.to_owned())?);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The three numbers of `(name (xyz x y z))`, as text.
fn xyz<'a>(item: &'a Sexp, name: &str) -> Option<Option<[&'a str; 3]>> {
    let node = item.child(name)?;
    let xyz = node.child("xyz");
    Some(xyz.and_then(|n| Some([n.arg(0)?, n.arg(1)?, n.arg(2)?])))
}

/// Reads one `(model …)` entry. `Err` says what is wrong with it, for a warning.
pub(crate) fn read(item: &Sexp) -> Result<FootprintModel, String> {
    let path = item
        .arg(0)
        .filter(|p| !p.is_empty())
        .ok_or("a 3D model entry names no file")?
        .to_owned();
    let bad = |what: &str| format!("the 3D model {path:?} has an unreadable {what}");
    let mm = |t: &str| number::mm(t);
    // Micro-inches to nanometres: 1 µin = 25.4 nm.
    let inch = |t: &str| number::fixed(t, 6).map(|u| Nm((u as i128 * 254 / 10) as i64));
    let offset = match (xyz(item, "offset"), xyz(item, "at")) {
        (Some(Some([x, y, z])), _) => Some((mm(x), mm(y), mm(z))),
        (None, Some(Some([x, y, z]))) => Some((inch(x), inch(y), inch(z))),
        (Some(None), _) | (None, Some(None)) => return Err(bad("offset")),
        (None, None) => None,
    };
    let offset = match offset {
        None => Offset3::default(),
        Some((Some(x), Some(y), Some(z))) => Offset3 { x, y, z },
        Some(_) => return Err(bad("offset")),
    };
    let rotation = match xyz(item, "rotate") {
        None => Rotation3::default(),
        Some(Some([x, y, z])) => {
            let d = |t: &str| number::degrees(t);
            match (d(x), d(y), d(z)) {
                (Some(x), Some(y), Some(z)) => Rotation3 { x, y, z },
                _ => return Err(bad("rotation")),
            }
        }
        Some(None) => return Err(bad("rotation")),
    };
    let scale = match xyz(item, "scale") {
        None => [1.0; 3],
        Some(Some(s)) => {
            let mut out = [0.0; 3];
            for (o, t) in out.iter_mut().zip(s) {
                *o = t
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| bad("scale"))?;
            }
            out
        }
        Some(None) => return Err(bad("scale")),
    };
    Ok(FootprintModel {
        path,
        offset,
        rotation,
        scale,
        hidden: item.flag("hide"),
    })
}
