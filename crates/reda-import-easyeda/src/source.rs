//! A device as read, in REDA's units and frame but before UUIDs are handed out. Every
//! family's reader produces these, so building the elements ([`crate::build`]) and placing
//! the Model ([`crate::placement`]) are shared.

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{FootprintLayer, FootprintText, InsideEdge, OutsideEdge, Pad, PinType, Shape};

use crate::placement::EasyedaTransform;

/// One device: a symbol, a footprint and its attributes, which become one Part.
#[derive(Clone, Debug)]
pub struct Device {
    /// What the caller picks this device by, and keys its Model by: its LCSC number (`C…`)
    /// when the file gives one, otherwise its title; unique within the input, a repeat
    /// taking ` (2)`, ` (3)`, … after it.
    pub key: String,
    /// The device's name, which the Part takes by default.
    pub title: String,
    /// The LCSC part number, when the file gives one.
    pub lcsc: Option<String>,
    /// The footprint's name.
    pub footprint: String,
    /// The 3D model the device names, if any. The STEP itself is never in the file.
    pub model: Option<ModelRef>,
    pub(crate) part: PartSource,
}

/// The 3D model a device names: EasyEDA's UUID and title for it, and how EasyEDA places it.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRef {
    pub title: String,
    pub uuid: String,
    pub transform: EasyedaTransform,
}

impl ModelRef {
    /// Whether a file called `name` (no folders) is this model: `<title>` or `<uuid>` with a
    /// Model extension, the extension in any case.
    pub fn matches_file_name(&self, name: &str) -> bool {
        let Some((stem, extension)) = name.rsplit_once('.') else {
            return false;
        };
        let extension = extension.to_ascii_lowercase();
        crate::MODEL_EXTENSIONS.contains(&extension.as_str())
            && ((!self.title.is_empty() && stem == self.title)
                || (!self.uuid.is_empty() && stem == self.uuid))
    }

    /// The file names that would match, in the order they are looked for.
    pub fn file_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for stem in [&self.title, &self.uuid] {
            if stem.is_empty() || stem.contains(['/', '\\']) {
                continue;
            }
            for extension in crate::MODEL_EXTENSIONS {
                out.push(format!("{stem}.{extension}"));
            }
        }
        out
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PartSource {
    /// Every attribute the device carries, in file order.
    pub attributes: Vec<(String, String)>,
    /// The designator prefix as written, such as `U?`.
    pub prefix: String,
    pub symbol: SymbolSource,
    pub footprint: FootprintSource,
    /// Things dropped while reading, in the order first met, with counts.
    pub dropped: Drops,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SymbolSource {
    /// One per Unit, in order.
    pub units: Vec<UnitSource>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct UnitSource {
    pub pins: Vec<PinSource>,
    pub graphics: Vec<Graphic>,
}

#[derive(Clone, Debug)]
pub(crate) struct PinSource {
    pub name: String,
    pub number: String,
    pub electrical_type: PinType,
    pub at: Point,
    pub rotation: Millideg,
    pub length: Nm,
    pub name_visible: bool,
    pub number_visible: bool,
    pub inside_edge: Option<InsideEdge>,
    pub outside_edge: Option<OutsideEdge>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Graphic {
    pub shape: Shape,
    pub width: Nm,
    pub fill: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FootprintSource {
    pub name: String,
    pub pads: Vec<Pad>,
    pub graphics: Vec<(FootprintLayer, Graphic)>,
    pub designator: Option<FootprintText>,
    pub value: Option<FootprintText>,
    /// The points of the Component Shape outline, which the Courtyard encloses.
    pub component_shape: Vec<Point>,
    /// The numbers of POLYGON Pads brought in as their anchor Pad.
    pub anchor_pads: Vec<String>,
}

/// Counts of what was dropped, by description, in the order first met.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Drops(pub Vec<(String, u32)>);

impl Drops {
    pub fn add(&mut self, what: impl Into<String>) {
        let what = what.into();
        match self.0.iter_mut().find(|(w, _)| *w == what) {
            Some((_, n)) => *n += 1,
            None => self.0.push((what, 1)),
        }
    }
}

/// Makes every device's key unique: a key met before takes ` (2)`, ` (3)`, … after it, the
/// first suffix no device has.
pub(crate) fn unique_keys(devices: &mut [Device]) {
    let mut taken = std::collections::HashSet::new();
    for i in 0..devices.len() {
        let key = devices[i].key.clone();
        if taken.insert(key.clone()) {
            continue;
        }
        let unique = (2..)
            .map(|n| format!("{key} ({n})"))
            .find(|k| !taken.contains(k) && devices.iter().all(|d| &d.key != k))
            .expect("a free suffix");
        taken.insert(unique.clone());
        devices[i].key = unique;
    }
}
