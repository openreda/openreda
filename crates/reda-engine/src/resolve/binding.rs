//! The Symbol, Pins and Pads of a Part that a family makes,
//! and such a Part as the
//! ordinary one the rest of REDA works with.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use reda_library::{FamilyPart, unmatched_pins, work};
use reda_model::{
    Body, ComponentType, ContactPads, Fields, Footprint, ModelBody, ModelHash, Native, Offset3,
    Part, Pin, PinMap, PinPads, Rotation3, Symbol, Uuid,
};
use reda_package::{Document, Known, read_known, sha256_hex};
use reda_schematic::natural_cmp;
use serde::Deserialize;
use serde_json::{Value, json};

use super::snapshot::{Entry, Pin as Pinned, RESOLVED, RecordKind, Snapshot, Source};
use super::{files, look, tables};
use crate::contacts::{numbered_pads, own_body};
use crate::library::{footprint_in, part_in, symbol_in};
use crate::part_print::property;

/// How many Pins, Pads or contacts one fault names.
const NAMED: usize = 8;

/// The pinout a row takes: the one it names, else the one its size names, else the only
/// one the family has. A Mechanical Part may do without.
pub(super) fn pinout<'a>(
    family: &'a Value,
    size: &Value,
    row: &Value,
) -> Result<Option<&'a Value>, String> {
    let all = family["pinouts"].as_array().map_or(&[][..], Vec::as_slice);
    let named = [row, size].into_iter().find_map(|v| v["pinout"].as_str());
    if let Some(name) = named {
        let found = all.iter().find(|p| p["name"] == *name);
        return match found {
            Some(found) => Ok(Some(found)),
            None => Err(format!("the family has no pinout {name:?}")),
        };
    }
    match all {
        [only] => Ok(Some(only)),
        [] if family["component_type"] == "mechanical" => Ok(None),
        [] => Err("the family names no Symbol; give it a pinout".into()),
        _ => Err(format!(
            "the family has {} pinouts, and neither the row nor its size says which",
            all.len()
        )),
    }
}

/// The Pin map of a pinout, in canonical order. `Err` when it says something twice.
pub(super) fn pin_map(pinout: &Value) -> Result<PinMap, String> {
    let list = |name: &str| pinout.get(name).cloned().unwrap_or_else(|| json!([]));
    let read = |e: serde_json::Error| format!("its pinout can't be read: {e}");
    let mut pins: Vec<PinPads> = serde_json::from_value(list("pins")).map_err(read)?;
    let mut unconnected: Vec<String> = serde_json::from_value(list("unconnected")).map_err(read)?;
    pins.retain(|p| !p.is_empty());
    for pads in pins.iter_mut().filter_map(|p| p.pads.as_mut()) {
        pads.sort();
        if pads.windows(2).any(|w| w[0] == w[1]) {
            return Err("its pinout gives a Pin the same Pad twice".into());
        }
    }
    pins.sort_by(|a, b| a.pin.cmp(&b.pin));
    if let Some(twice) = pins.windows(2).find(|w| w[0].pin == w[1].pin) {
        return Err(format!("its pinout maps Pin {} twice", twice[0].pin));
    }
    unconnected.sort();
    unconnected.dedup();
    Ok(PinMap { pins, unconnected })
}

/// What a pinout says about Pins its Symbol hasn't, and Pins that can't be told apart.
pub(super) fn symbol_faults(map: &PinMap, symbol: &Symbol) -> Vec<String> {
    let mut out = Vec::new();
    let mut numbers = BTreeSet::new();
    let (mut blank, mut twice) = (Vec::new(), BTreeSet::new());
    for pin in &symbol.pins {
        if pin.number.trim().is_empty() {
            blank.push(format!("{:?}", pin.name));
        } else if !numbers.insert(pin.number.as_str()) {
            twice.insert(pin.number.clone());
        }
    }
    let said = &symbol.name;
    if !blank.is_empty() {
        out.push(format!(
            "Symbol {said} has Pins without a number: {}",
            listed(blank)
        ));
    }
    if !twice.is_empty() {
        out.push(format!(
            "Symbol {said} has several Pins with the number {}",
            listed(twice)
        ));
    }
    let unknown = (map.pins.iter()).filter(|p| !numbers.contains(p.pin.as_str()));
    let unknown: Vec<String> = unknown.map(|p| p.pin.clone()).collect();
    if !unknown.is_empty() {
        out.push(format!(
            "the pinout maps Pin {}, which Symbol {said} hasn't",
            listed(unknown)
        ));
    }
    out
}

/// The Pads the pinout names that none of the Part's Footprints has.
pub(super) fn unknown_pads(map: &PinMap, footprints: &[Footprint]) -> Option<String> {
    let there: BTreeSet<&str> = (footprints.iter())
        .flat_map(|f| f.pads.iter().map(|p| p.number.as_str()))
        .collect();
    let named = map.pins.iter().filter_map(|p| p.pads.as_ref()).flatten();
    let unknown: BTreeSet<String> = (named.chain(&map.unconnected))
        .filter(|pad| !there.contains(pad.as_str()))
        .cloned()
        .collect();
    (!unknown.is_empty()).then(|| {
        format!(
            "the pinout names Pad {}, which no Footprint of the Part has",
            listed(unknown)
        )
    })
}

/// Why the Pins of `symbol` and the Pads of `footprint` don't match under `map`.
pub(super) fn pad_faults(map: &PinMap, symbol: &Symbol, footprint: &Footprint) -> Vec<String> {
    let unmatched = unmatched_pins(map, symbol, footprint);
    let mut out = Vec::new();
    // A Pin without a number is the Symbol's own fault.
    let pins = unmatched
        .pins
        .iter()
        .filter(|p| !p.number.trim().is_empty());
    let pins: Vec<&&Pin> = pins.collect();
    if !pins.is_empty() {
        let pin = |p: &&Pin| match p.name.trim() {
            name if name.is_empty() || name == "~" || name == p.number => p.number.clone(),
            name => format!("{} ({name})", p.number),
        };
        out.push(format!(
            "Footprint {} has no Pad for Pin {} of Symbol {}",
            footprint.name,
            listed(pins.into_iter().map(pin)),
            symbol.name
        ));
    }
    if !unmatched.pads.is_empty() {
        out.push(format!(
            "no Pin of Symbol {} reaches Pad {} of Footprint {}; map it, or list it as \
             unconnected",
            symbol.name,
            listed(unmatched.pads.keys().map(|n| (*n).to_owned())),
            footprint.name
        ));
    }
    out
}

/// Names one after the other as people count them, and how many more there are.
pub(crate) fn listed(names: impl IntoIterator<Item = String>) -> String {
    let mut names: Vec<String> = names.into_iter().collect();
    names.sort_by(|a, b| natural_cmp(a, b));
    let more = names.len().saturating_sub(NAMED);
    names.truncate(NAMED);
    match more {
        0 => names.join(", "),
        n => format!("{} and {n} more", names.join(", ")),
    }
}

/// The fields of a Part from its properties: one with a built-in field's name, in any
/// case, fills that field, and every other is a field of its own.
fn fields(properties: &BTreeMap<String, Value>) -> Fields {
    let mut out = Fields::default();
    for (name, value) in properties {
        let value = property(value);
        let value = reda_model::text::escape(&value);
        let built_in = Fields::BUILT_IN
            .into_iter()
            .find(|b| b.eq_ignore_ascii_case(name));
        match built_in {
            Some(field) => out.set(field, &value),
            // The one property every family has is written as REDA's, not as the maker's.
            None if name == "size" => out.set("Size", &value),
            None => out.set(name, &value),
        }
    }
    out
}

/// What a `family-part` record holds that a Part takes.
#[derive(Deserialize)]
struct Row {
    id: Uuid,
    family: Uuid,
    component_type: ComponentType,
    in_bom: bool,
    in_cpl: bool,
    symbol: Option<Uuid>,
    footprints: Vec<Uuid>,
    pin_map: PinMap,
    properties: BTreeMap<String, Value>,
    #[serde(default)]
    generic: bool,
    /// The Pads of the shape's contacts on the Footprints where their numbers don't say it.
    #[serde(default)]
    contacts: Links,
}

/// The Pads of a shape's contacts by the Footprint they are on.
type Links = BTreeMap<Uuid, Vec<ContactPads>>;

/// What a `family-part` record's `part` says: its family, the Part and its links.
fn part(content: Value) -> Result<(Uuid, Part, Links), String> {
    let mut row: Row = serde_json::from_value(content).map_err(|e| e.to_string())?;
    let name = crate::part_print::name(&row.properties, row.generic);
    if row.generic {
        row.properties.remove("Name");
    }
    let fields = fields(&row.properties);
    let part = Part {
        uuid: row.id,
        name,
        component_type: row.component_type,
        in_bom: row.in_bom,
        in_cpl: row.in_cpl,
        symbol: row.symbol,
        footprints: row.footprints,
        fields,
        pin_map: row.pin_map,
        provenance: None,
        appearance: None,
    };
    Ok((row.family, part, row.contacts))
}

/// The Part in the main file of a `part` or `family-part` record, as a Library lists it but
/// for how it looks, and the family that makes it.
pub(crate) fn part_of(entry: &Entry, bytes: &[u8]) -> Result<(Option<Uuid>, Part), String> {
    if entry.kind == RecordKind::Part {
        let path = std::path::PathBuf::from(entry.path());
        let part = crate::format::library::read_part(&path, bytes).map_err(|e| e.to_string())?;
        return Ok((None, part));
    }
    let (family, part, _) = part(tables::parse(bytes)?["part"].take())?;
    Ok((Some(family), part))
}

/// What placing the shape of a family's size on a Footprint takes of it.
#[derive(Debug)]
struct Shape {
    pin: Pinned,
    configuration: Uuid,
    contacts: Vec<(Uuid, String)>,
    /// About where it is, in nm: read when a Footprint has a Body that may stand for it.
    bounds: OnceLock<Option<[[f64; 3]; 2]>>,
}

/// How far an Extruded Body reaches into a shape before it stands for it, in nm: one that
/// lies on the shape touches it.
const INTO: f64 = 100_000.0;

impl Shape {
    fn read(from: &dyn Source, pin: &Pinned) -> Result<Shape, String> {
        let manifest = tables::parse(&from.main(RecordKind::Shape, pin)?)?;
        let listed = &manifest["package"][0]["files"];
        let rows = |document: Document| -> Result<Vec<Value>, String> {
            let name = document.file_name();
            let bytes = from.of_shape(pin, name)?;
            if listed[document.table()] != sha256_hex(&bytes) {
                return Err(format!("{name} of the shape {} was changed", pin.id));
            }
            let mut content = tables::parse(&bytes)?;
            match content[document.table()].take() {
                Value::Array(rows) => Ok(rows),
                _ => Err(format!("{name} of the shape {} has no rows", pin.id)),
            }
        };
        let id = |row: &Value| -> Option<Uuid> { row["id"].as_str()?.parse().ok() };
        Ok(Shape {
            pin: pin.clone(),
            configuration: (rows(Document::Configurations)?.iter())
                .filter_map(id)
                .min()
                .ok_or("a shape has no configuration")?,
            contacts: (rows(Document::Contacts)?.iter())
                .filter_map(|row| Some((id(row)?, row["number"].as_str()?.to_owned())))
                .collect(),
            bounds: OnceLock::new(),
        })
    }

    /// About where the shape is. The Library was accepted with it, so it isn't proved again.
    fn bounds(&self, from: &dyn Source) -> Option<[[f64; 3]; 2]> {
        *self.bounds.get_or_init(|| {
            let package = read_known(from.shape(&self.pin)?, &|_| Some(Known::default())).package?;
            package.rough_bounds(package.configuration(Some(self.configuration)).ok()?)
        })
    }

    /// Whether `body` only stands for the part, as a plain box does until the real Model is
    /// there: an Extruded Body in the shape's place. One above or beside the shape is a part
    /// of its own, such as a heatsink, and so is every Model somebody placed.
    fn is_stand_in(&self, from: &dyn Source, body: &Body) -> bool {
        let Body::Extruded(body) = body else {
            return false;
        };
        let (Some([min, max]), Some(own)) = (self.bounds(from), body.outline.bounds()) else {
            return true;
        };
        let own = [
            [own.min.x, own.max.x],
            [own.min.y, own.max.y],
            [body.bottom, body.top],
        ];
        (own.into_iter().enumerate()).all(|(i, [from, to])| {
            max[i].min(to.0 as f64) - min[i].max(from.0 as f64)
                > INTO.min((to - from).0 as f64 / 2.0)
        })
    }

    /// `footprint` with this shape as its Body: what the Part looks like, held against the
    /// Pads by the family's checks. It comes first and takes the place of the Bodies that only
    /// stand for it ([`Shape::is_stand_in`]); the others stay. A Footprint that places this
    /// shape itself is left as it is. Its contacts have the Pads of `links`, or those with
    /// their numbers.
    fn on(
        &self,
        from: &dyn Source,
        footprint: &Footprint,
        links: Option<&Vec<ContactPads>>,
    ) -> Footprint {
        let mut footprint = footprint.clone();
        if own_body(&footprint, self.pin.id).is_some() {
            return footprint;
        }
        let contacts = (self.contacts.iter()).map(|(id, number)| (*id, number.as_str()));
        let contacts = links
            .cloned()
            .unwrap_or_else(|| numbered_pads(contacts, &footprint));
        let body = ModelBody {
            uuid: footprint
                .uuid
                .named(&format!("reda/format5/family-body/{}", self.pin.id)),
            model: (*self.pin.revision).into(),
            file_name: footprint.name.clone(),
            offset: Offset3::default(),
            rotation: Rotation3::default(),
            material: None,
            native: Some(Native {
                id: self.pin.id,
                configuration: self.configuration,
                variants: Vec::new(),
                finish: None,
                contacts,
            }),
        };
        footprint.bodies.retain(|b| !self.is_stand_in(from, b));
        footprint.bodies.insert(0, Body::Model(body));
        footprint
    }
}

/// Parts made from accepted records, with what several of them share read and held once.
#[derive(Debug, Default)]
pub(crate) struct Maker {
    symbols: BTreeMap<Pinned, Arc<Symbol>>,
    footprints: BTreeMap<Pinned, Arc<Footprint>>,
    shapes: BTreeMap<Pinned, Arc<Shape>>,
    /// Footprints with a shape on them, and the Pads its contacts have there.
    placed: BTreeMap<(Pinned, Pinned, Option<String>), Arc<Footprint>>,
    rules: look::Rules,
}

impl Maker {
    /// The Symbol `pin`.
    pub fn symbol(&mut self, from: &dyn Source, pin: &Pinned) -> Result<Arc<Symbol>, String> {
        if let Some(symbol) = self.symbols.get(pin) {
            return Ok(symbol.clone());
        }
        let bytes = from.main(RecordKind::Symbol, pin)?;
        let symbol = symbol_in(&from.place(RecordKind::Symbol, pin), &bytes)?;
        let symbol = Arc::new(symbol);
        self.symbols.insert(pin.clone(), symbol.clone());
        Ok(symbol)
    }

    /// The Footprint `pin`.
    pub fn footprint(&mut self, from: &dyn Source, pin: &Pinned) -> Result<Arc<Footprint>, String> {
        if let Some(footprint) = self.footprints.get(pin) {
            return Ok(footprint.clone());
        }
        let bytes = from.main(RecordKind::Footprint, pin)?;
        let footprint = footprint_in(&from.place(RecordKind::Footprint, pin), &bytes)?;
        let footprint = Arc::new(footprint);
        self.footprints.insert(pin.clone(), footprint.clone());
        Ok(footprint)
    }

    /// The Part of the `part` or `family-part` record `pin`, with its Symbol and its
    /// Footprints, which have the shape of its size on them.
    pub fn part(
        &mut self,
        from: &dyn Source,
        kind: RecordKind,
        pin: &Pinned,
    ) -> Result<FamilyPart, String> {
        let needs = from.needs(kind, pin)?;
        let bytes = from.main(kind, pin)?;
        let path = from.place(kind, pin);
        let (family, part, plain, shape, links) = match kind {
            RecordKind::FamilyPart => {
                let mut content = tables::parse(&bytes)?;
                let said = &content["part"];
                let shape: Option<Uuid> = said["shape"].as_str().and_then(|id| id.parse().ok());
                let look = look::record(from, pin, &needs, said, &mut self.rules)?;
                let (family, mut part, links) = part(content["part"].take())
                    .map_err(|why| format!("{} {why}", super::snapshot::path(kind, pin)))?;
                let digest = |record: Option<Vec<u8>>| record.map(|r| sha256_hex(&r).into());
                let plain: Option<ModelHash> = digest(look.plain);
                part.appearance = digest(look.whole);
                (Some(family), part, plain, shape, links)
            }
            _ => {
                let part = part_in(&path, &bytes)?;
                let plain = part.appearance.clone();
                (None, part, plain, None, Links::new())
            }
        };
        let shape = (needs.iter())
            .find(|(kind, pin)| *kind == RecordKind::Shape && Some(pin.id) == shape)
            .map(|(_, pin)| self.shape(from, pin))
            .transpose()?;
        let mut symbol = None;
        let mut found: BTreeMap<Uuid, Arc<Footprint>> = BTreeMap::new();
        for (kind, pin) in &needs {
            match kind {
                RecordKind::Symbol => symbol = Some(self.symbol(from, pin)?),
                RecordKind::Footprint => {
                    let plain = self.footprint(from, pin)?;
                    let own = match &shape {
                        Some(shape) => self.on(from, shape, pin, &plain, links.get(&pin.id)),
                        None => plain,
                    };
                    found.insert(pin.id, own);
                }
                _ => {}
            }
        }
        let order = part.footprints.iter();
        let footprints = order.filter_map(|id| found.get(id).cloned()).collect();
        Ok(FamilyPart {
            path,
            family,
            part,
            plain,
            symbol,
            footprints,
        })
    }

    fn shape(&mut self, from: &dyn Source, pin: &Pinned) -> Result<Arc<Shape>, String> {
        if let Some(shape) = self.shapes.get(pin) {
            return Ok(shape.clone());
        }
        let shape = Arc::new(Shape::read(from, pin)?);
        self.shapes.insert(pin.clone(), shape.clone());
        Ok(shape)
    }

    /// The Footprint `plain`, which is `pin`, with `shape` on it.
    fn on(
        &mut self,
        from: &dyn Source,
        shape: &Shape,
        pin: &Pinned,
        plain: &Footprint,
        links: Option<&Vec<ContactPads>>,
    ) -> Arc<Footprint> {
        let said = links.map(|links| json!(links).to_string());
        let key = (pin.clone(), shape.pin.clone(), said);
        let placed = self.placed.entry(key);
        placed
            .or_insert_with(|| Arc::new(shape.on(from, plain, links)))
            .clone()
    }
}

/// What a scan says of a Library whose families' Parts can't be listed yet.
pub(crate) const UNRESOLVED: &str = "it has families whose Parts aren't listed, because the \
     Library was never resolved here; run Resolve Library (`library.resolve`)";

/// Whether the Library at `root` holds a family.
fn has_families(root: &Path) -> bool {
    let names = files::names(root, "families").unwrap_or_default();
    (names.iter()).any(|name| {
        root.join("families")
            .join(name)
            .join("family.json")
            .is_file()
    })
}

/// How many runs of Parts are made at once.
const RUNS: usize = 6;

/// The Parts of the Library at `root` that its families make, as they were last accepted:
/// what a scan lists beside the Parts with a file each. Only what they need is read and
/// held against its digest; `library.resolve` checks the rest.
pub(crate) fn family_parts(root: &Path) -> Result<Vec<FamilyPart>, String> {
    let damaged = |why: String| format!("{RESOLVED} is damaged; resolve the Library again: {why}");
    let Some(state) = Snapshot::index(root).map_err(damaged)? else {
        // Git and most copies leave `.reda/` behind.
        return match has_families(root) {
            true => Err(UNRESOLVED.into()),
            false => Ok(Vec::new()),
        };
    };
    let kind = RecordKind::FamilyPart;
    let of_family = state.entries.values().filter(|e| e.kind == kind);
    let entries: Vec<&Entry> = of_family.collect();
    // Some at once in a large Library. Each run makes what its Parts share for itself, so
    // there are only a few.
    let runs: Vec<&[&Entry]> = entries
        .chunks(entries.len().div_ceil(RUNS).max(500))
        .collect();
    let made = work::each(&runs, |run| {
        let mut maker = Maker::default();
        let made = run.iter().map(|e| maker.part(&state, kind, &e.pin));
        made.collect::<Result<Vec<FamilyPart>, String>>()
    });
    let made: Result<Vec<Vec<FamilyPart>>, String> = made.into_iter().collect();
    Ok(made.map_err(damaged)?.into_iter().flatten().collect())
}
