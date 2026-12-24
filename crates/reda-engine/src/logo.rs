//! Manufacturers' logos: drawings that lie on
//! Models of their owners' parts and are no part of them. They are kept apart from
//! everything else, so a Library built without them is the one it would be if there were
//! none, and one can be removed without a trace.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use reda_3d::PrintLogo;
use reda_model::Uuid;
use reda_package::geometry::Corner;
use reda_package::records::Material;
use reda_package::sha256_hex;
use serde::Deserialize;
use serde_json::Value;

use crate::part_print;
use crate::resolve::{Pin, parse_strict};

/// The format of a logo's file and of the list of removed ones.
const FORMAT: u32 = 1;

/// The most corners a drawing has.
const CORNERS: usize = 20_000;

/// The largest file, and the furthest a corner may be from the origin, in nm.
const FILE_LIMIT: usize = 1 << 20;
const FAR: i64 = 1_000_000_000;

/// One logo: a `logo.json`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Logo {
    pub id: Uuid,
    pub name: String,
    /// Whose it is.
    owner: String,
    /// On whose Parts it goes: their Manufacturer, exactly.
    manufacturers: Vec<String>,
    source: Source,
    /// The drawing, in nm: shapes of ink, each an outline and the holes in it, of lines and
    /// arcs like a `mark`.
    shapes: Vec<Vec<Vec<Corner>>>,
    /// The Material of its ink, as in a Library's Material; off-white without one.
    #[serde(default)]
    ink: Option<Value>,
    places: Vec<Place>,
}

/// Where a drawing comes from.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    title: String,
    #[serde(default)]
    #[allow(dead_code, reason = "for people who read the file")]
    page: Option<String>,
    #[serde(default)]
    #[allow(dead_code, reason = "for people who read the file")]
    url: Option<String>,
}

/// Where it lies on one shape.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    /// The persistent UUID of the shape.
    shape: Uuid,
    /// Only on Parts of these families; on all without any.
    #[serde(default)]
    families: Vec<Uuid>,
    /// The region of the shape it is printed on.
    region: Uuid,
    /// Where the drawing's origin is in the region's chart, in nm.
    at: [i64; 2],
    /// How large it is, in thousandths of the drawing.
    scale: i64,
    /// How far it is turned, in thousandths of a degree.
    angle: i64,
    /// What lies over what, counted with the shape's marks and layouts.
    layer: i64,
}

/// Which Part a logo is asked for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Of<'a> {
    pub manufacturer: &'a str,
    pub family: Uuid,
    pub shape: Uuid,
}

impl Logo {
    /// The logo in `bytes`, checked.
    pub fn read(bytes: &[u8]) -> Result<Logo, String> {
        if bytes.len() > FILE_LIMIT {
            return Err("it is too large".into());
        }
        let mut value = parse_strict(bytes)?;
        if value["format"] != FORMAT {
            return Err(format!("it is format {}", value["format"]));
        }
        if value.as_object().is_none_or(|fields| fields.len() != 2) {
            return Err("it has other fields than `format` and `logo`".into());
        }
        let logo: Logo = serde_json::from_value(value["logo"].take()).map_err(|e| e.to_string())?;
        let named = |text: &str| !text.trim().is_empty();
        if !named(&logo.name) || !named(&logo.owner) || !named(&logo.source.title) {
            return Err("it doesn't say what it is, whose, or where it comes from".into());
        }
        if logo.manufacturers.is_empty() || !logo.manufacturers.iter().all(|m| named(m)) {
            return Err("it doesn't say on whose Parts it goes".into());
        }
        let loops = || logo.shapes.iter().flatten();
        let near = |at: [i64; 2]| at.iter().all(|v| (-FAR..=FAR).contains(v));
        let sound = |c: &Corner| near(c.at) && c.arc.is_none_or(|arc| near(arc.centre));
        if logo.shapes.is_empty()
            || logo.shapes.iter().any(Vec::is_empty)
            || loops().any(|l| l.len() < 2)
            || loops().map(Vec::len).sum::<usize>() > CORNERS
            || !loops().flatten().all(sound)
        {
            return Err("its drawing makes no sense".into());
        }
        for place in &logo.places {
            let turned = (0..360_000).contains(&place.angle);
            if !turned || !(1..=1_000_000).contains(&place.scale) || !near(place.at) {
                return Err(format!("its place on {} makes no sense", place.shape));
            }
        }
        logo.material()?;
        Ok(logo)
    }

    fn material(&self) -> Result<Option<Material>, String> {
        let material = self.ink.as_ref().map(part_print::material).transpose()?;
        match &material {
            // It would need files of its own.
            Some(m) if !m.maps.is_empty() || m.height.is_some() || m.texture.is_some() => {
                Err("its ink has a picture, which a logo can't have".into())
            }
            _ => Ok(material),
        }
    }

    fn places(&self, of: Of<'_>) -> impl Iterator<Item = &Place> {
        let own = self.manufacturers.iter().any(|m| m == of.manufacturer);
        (self.places.iter())
            .filter(move |p| own && p.shape == of.shape)
            .filter(move |p| p.families.is_empty() || p.families.contains(&of.family))
    }

    /// Whether the Part `of` has it.
    pub fn is_on(&self, of: Of<'_>) -> bool {
        self.places(of).next().is_some()
    }

    /// The shapes it lies on.
    pub fn shapes(&self) -> impl Iterator<Item = Uuid> {
        self.places.iter().map(|p| p.shape)
    }

    /// It on the Part `of`, for the Model.
    pub fn prints(&self, of: Of<'_>) -> Vec<PrintLogo> {
        let ink = self.material().ok().flatten();
        self.places(of)
            .map(|place| PrintLogo {
                id: self.id,
                name: self.name.clone(),
                region: place.region,
                shapes: self.shapes.clone(),
                at: place.at,
                scale: place.scale,
                angle: place.angle,
                layer: place.layer,
                ink: ink.clone(),
            })
            .collect()
    }
}

/// A logo with the bytes of its file.
#[derive(Clone, Debug)]
pub(crate) struct LogoFile {
    pub pin: Pin,
    pub bytes: Vec<u8>,
    pub logo: Logo,
}

impl LogoFile {
    pub fn read(bytes: Vec<u8>) -> Result<LogoFile, String> {
        let logo = Logo::read(&bytes)?;
        let pin = Pin {
            id: logo.id,
            revision: sha256_hex(&bytes).into(),
        };
        Ok(LogoFile { pin, bytes, logo })
    }
}

/// The logos of the store in `folder`, by UUID, without the removed ones. `Err` for a store
/// without its list of those.
pub(crate) fn artwork(folder: &Path) -> Result<Vec<LogoFile>, String> {
    let read = |path: &Path| {
        std::fs::read(path).map_err(|e| format!("{} can't be read: {e}", path.display()))
    };
    let list = folder.join("removed.json");
    let removed = removed(&read(&list)?).map_err(|why| format!("{}: {why}", list.display()))?;
    let entries = std::fs::read_dir(folder)
        .map_err(|e| format!("{} can't be read: {e}", folder.display()))?;
    let mut out = BTreeMap::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.parse::<Uuid>().ok()) else {
            continue;
        };
        if removed.contains(&id) {
            continue;
        }
        let path = entry.path().join("logo.json");
        let file = LogoFile::read(read(&path)?);
        let file = file.map_err(|why| format!("{}: {why}", path.display()))?;
        if file.pin.id != id {
            return Err(format!("{} calls itself {}", path.display(), file.pin.id));
        }
        out.insert(id, file);
    }
    Ok(out.into_values().collect())
}

/// The UUIDs in a `removed.json`.
fn removed(bytes: &[u8]) -> Result<BTreeSet<Uuid>, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Removed {
        format: u32,
        removed: BTreeSet<Uuid>,
    }
    let list: Removed = serde_json::from_value(parse_strict(bytes)?).map_err(|e| e.to_string())?;
    match list.format {
        FORMAT => Ok(list.removed),
        other => Err(format!("it is format {other}")),
    }
}
