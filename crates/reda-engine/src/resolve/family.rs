//! A family's rows as Parts of their own: defaults, inputs and exceptions applied, and
//! everything a row takes from its family checked for that row alone.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use reda_3d::{ContactShapes, PrintBands, PrintText, band_inks};
use reda_library::{LibraryFiles as _, OrderCode};
use reda_model::{ContactPads, Footprint, PinMap, Symbol, Uuid};
use reda_package::PackageFiles;
use reda_package::records::{Material, Region, Scope};
use reda_render::LetterFont;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::fault::{Fault, step};
use super::proofs::{Phase, Proofs, Proved};
use super::snapshot::{Entry, Pin, RecordKind, Snapshot};
use super::sources::{Candidate, Family, Link, Sources};
use super::{binding, sizes, tables};
use crate::contacts::{
    contact_pads, linked_faults, numbered_faults, numbered_pads, numbers, own_body,
};
use crate::library::DiskLibraryFiles;
use crate::part_print::{self, Given, Printed, Whose};

/// A record that rules name: its UUID, its kind, and the revision where one is pinned.
type Named = (Uuid, RecordKind, Option<String>);

/// What a row's checks look things up in: the Library's own records, then those of the
/// Libraries it is pinned to. What many rows ask for is worked out once.
pub(super) struct Facts<'a> {
    pub own: &'a Sources,
    others: &'a [Snapshot],
    proofs: &'a Proofs,
    /// Whether what takes proving, measuring or laying out is left out.
    pub quick: bool,
    /// How many Parts there are to check, to say how far it is.
    pub all: usize,
    shapes: RefCell<BTreeMap<Uuid, Option<Arc<Proved>>>>,
    rows: RefCell<BTreeMap<Named, Option<Arc<Value>>>>,
    fonts: RefCell<BTreeMap<Pin, Option<Arc<LetterFont>>>>,
    /// How a shape's contacts sit on the Pads of a Footprint.
    contacts: RefCell<BTreeMap<(Uuid, Uuid), OnPads>>,
    /// Why the Pins and Pads of a family's pinout and a Footprint don't match.
    pins: RefCell<BTreeMap<(Uuid, String, Uuid), Vec<String>>>,
    /// What is wrong with a family's pinout itself, with the Footprints of one size.
    pinouts: RefCell<BTreeMap<(Uuid, String, String), Vec<String>>>,
    /// Why a text of a print rule can't be laid out on a shape.
    laid: RefCell<BTreeMap<(Uuid, Uuid, String), Option<String>>>,
    /// Each family's print rules.
    rules: RefCell<BTreeMap<Uuid, Arc<FamilyRules>>>,
}

/// What is in `cache` under `key`, worked out the first time.
fn once<K: Ord, V: Clone>(cache: &RefCell<BTreeMap<K, V>>, key: K, find: impl FnOnce() -> V) -> V {
    if let Some(found) = cache.borrow().get(&key) {
        return found.clone();
    }
    // `find` may ask the same cache for something else.
    let found = find();
    cache.borrow_mut().insert(key, found.clone());
    found
}

/// A print rule a family names: where in its list, the name, and the rule when it is there.
type NamedRule = (usize, Value, Option<Arc<Value>>);

/// The print rules a family names. It may have one for each of its Parts, so those are found
/// by their Part.
#[derive(Default)]
struct FamilyRules {
    shared: Vec<NamedRule>,
    own: BTreeMap<Uuid, Vec<NamedRule>>,
}

impl FamilyRules {
    /// Those for `part`, in the order of the family's list.
    fn of(&self, part: Uuid) -> Vec<&NamedRule> {
        let own = self.own.get(&part).into_iter().flatten();
        let mut out: Vec<&NamedRule> = self.shared.iter().chain(own).collect();
        out.sort_by_key(|(at, ..)| *at);
        out
    }
}

/// The contacts of a shape on a Footprint.
#[derive(Clone, Default)]
struct OnPads {
    /// Why they don't sit on its Pads.
    faults: Vec<Fault>,
    /// Which Pads each has, where the numbers alone don't say it.
    links: Option<Vec<ContactPads>>,
}

impl OnPads {
    /// The links of a Footprint that places the shape itself are its own.
    fn of(shape: &Proved, footprint: &Footprint) -> OnPads {
        let on = |footprint: &Footprint, said: Vec<String>| {
            let at = format!("/footprints/{}", footprint.uuid);
            (Fault::all("contact.pads", said).map(|f| f.at(&at))).collect::<Vec<_>>()
        };
        if let Some(body) = own_body(footprint, shape.package.manifest.id) {
            let shapes = ContactShapes::of(&shape.package);
            return OnPads {
                faults: on(footprint, linked_faults(&shapes, body, footprint)),
                links: None,
            };
        }
        let links = contact_pads(&shape.footings, footprint);
        let plain = numbered_pads(numbers(&shape.footings), footprint);
        OnPads {
            faults: on(footprint, numbered_faults(&shape.footings, footprint)),
            links: (links != plain).then_some(links),
        }
    }
}

impl<'a> Facts<'a> {
    pub fn new(own: &'a Sources, others: &'a [Snapshot], proofs: &'a Proofs) -> Facts<'a> {
        Facts {
            own,
            others,
            proofs,
            quick: false,
            all: 0,
            shapes: RefCell::default(),
            rows: RefCell::default(),
            fonts: RefCell::default(),
            contacts: RefCell::default(),
            pins: RefCell::default(),
            pinouts: RefCell::default(),
            laid: RefCell::default(),
            rules: RefCell::default(),
        }
    }

    /// The record in a pinned Library, at `revision` where that is said.
    fn elsewhere(
        &self,
        id: Uuid,
        kind: RecordKind,
        revision: Option<&str>,
    ) -> Option<(&'a Snapshot, &'a Entry)> {
        self.others.iter().find_map(|s| {
            let mut found = s.revisions(id).filter(|e| e.kind == kind);
            let entry = found.find(|e| revision.is_none_or(|r| e.pin.revision == *r))?;
            Some((s, entry))
        })
    }

    /// A shape. One that is missing or broken is said where it is linked.
    fn shape(&self, id: Uuid) -> Option<Arc<Proved>> {
        if let Some(own) = self.own.shapes.get(&id) {
            return Some(own.clone());
        }
        once(&self.shapes, id, || {
            let (snapshot, entry) = self.elsewhere(id, RecordKind::Shape, None)?;
            let (files, _) = PackageFiles::from_dir(&snapshot.root.join(entry.folder()));
            self.proofs.read(files).0.map(Arc::new)
        })
    }

    /// Whether there is a record of this kind, without reading it.
    fn has(&self, kind: RecordKind, id: Uuid) -> bool {
        self.own.only(id, kind).is_some() || self.elsewhere(id, kind, None).is_some()
    }

    pub fn symbol(&self, id: Uuid) -> Option<Symbol> {
        if let Some(own) = self.own.symbols.get(&id) {
            return Some(own.clone());
        }
        let (snapshot, entry) = self.elsewhere(id, RecordKind::Symbol, None)?;
        DiskLibraryFiles
            .read_symbol(&snapshot.root.join(entry.path()))
            .ok()
    }

    pub fn footprint(&self, id: Uuid) -> Option<Footprint> {
        if let Some(own) = self.own.footprints.get(&id) {
            return Some(own.clone());
        }
        let (snapshot, entry) = self.elsewhere(id, RecordKind::Footprint, None)?;
        DiskLibraryFiles
            .read_footprint(&snapshot.root.join(entry.path()))
            .ok()
    }

    /// What a marking, code table, Material or font record holds, wherever it is. One with a
    /// fault is said where it is linked.
    fn row(&self, id: Uuid, kind: RecordKind, revision: Option<&str>) -> Option<Arc<Value>> {
        once(&self.rows, (id, kind, revision.map(str::to_owned)), || {
            let mut whole = match self.own.only(id, kind) {
                Some(own) if own.faults.is_empty() => tables::parse(&own.files[0].1).ok()?,
                Some(_) => return None,
                None => {
                    let (snapshot, entry) = self.elsewhere(id, kind, revision)?;
                    snapshot.json(entry)?
                }
            };
            Some(Arc::new(match kind {
                RecordKind::Codes => whole["codes"][0].take(),
                RecordKind::Marking => whole["markings"][0].take(),
                _ => whole[kind.name()].take(),
            }))
        })
    }

    /// The rules the family `own` names, sorted once for all its Parts.
    fn rules(&self, own: &Family) -> Arc<FamilyRules> {
        once(&self.rules, own.id, || {
            let mut out = FamilyRules::default();
            let names = own.value["markings"].as_array().into_iter().flatten();
            for (at, name) in names.enumerate() {
                let rule = uuid(name).and_then(|id| self.row(id, RecordKind::Marking, None));
                let part = (rule.as_ref())
                    .filter(|rule| rule["scope"] == "part")
                    .and_then(|rule| uuid(&rule["owner"]));
                let there = match part {
                    Some(part) => out.own.entry(part).or_default(),
                    None => &mut out.shared,
                };
                there.push((at, name.clone(), rule));
            }
            Arc::new(out)
        })
    }

    /// The font a rule pins: the very file its record names, or none.
    fn font(&self, pin: &Value) -> Option<Arc<LetterFont>> {
        let id = uuid(&pin["id"])?;
        let revision = pin["revision"].as_str()?.to_owned();
        let find = || {
            let record = self.row(id, RecordKind::Font, Some(&revision))?;
            let digest = record["resource"].as_str()?;
            let file = Uuid::NIL.named(digest);
            let bytes = match self.own.only(file, RecordKind::Resource) {
                Some(own) => own.files[0].1.clone(),
                None => {
                    let found = self.elsewhere(file, RecordKind::Resource, Some(digest));
                    let (snapshot, entry) = found?;
                    snapshot.bytes(entry).ok()?
                }
            };
            part_print::font(&record, &bytes).ok().map(Arc::new)
        };
        let revision = revision.clone();
        once(
            &self.fonts,
            Pin {
                id,
                revision: revision.into(),
            },
            find,
        )
    }

    fn material(&self, id: Uuid, revision: Option<&str>) -> Option<Material> {
        let record = self.row(id, RecordKind::Material, revision)?;
        part_print::material(&record).ok()
    }
}

fn uuid(value: &Value) -> Option<Uuid> {
    value.as_str().and_then(|id| id.parse().ok())
}

use part_print::property as text;

/// Where a property is in a row.
fn property(name: &str) -> String {
    format!("/properties{}", step(name))
}

/// How a Part looks on its shape.
#[derive(Clone, Debug, Default)]
pub(super) struct Look {
    /// The name of its size.
    pub size: String,
    pub shape: Option<Uuid>,
    /// The finishes it chooses, by role.
    pub finishes: BTreeMap<String, Material>,
    /// What it prints, in the order of the family's rules.
    pub texts: Vec<PrintText>,
    /// The colours of its bands, the same way.
    pub bands: Vec<PrintBands>,
    /// The checks it took, and those that couldn't be made.
    pub ran: Vec<Ran>,
}

/// One check of a Part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ran {
    pub check: Cow<'static, str>,
    /// The alternate Footprint it is about, when it is about one.
    pub alternate: Option<Uuid>,
    pub how: RanHow,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RanHow {
    Done,
    /// It was left out, and why.
    Skipped(Cow<'static, str>),
    /// It needs something that isn't there or has a fault.
    Blocked(String),
}

/// Why a quick check leaves something out.
const QUICK: &str = "a quick check leaves it out; validate at level full";

/// Every row of `family` as a Part; `lost` gets the rows nobody can tell apart.
pub(super) fn parts(
    family: &Family,
    facts: &Facts<'_>,
    lost: &mut Vec<String>,
) -> Vec<(Candidate, Look)> {
    let mut out = Vec::new();
    for (i, row) in family.rows.iter().enumerate() {
        if facts.proofs.is_stopped() {
            break;
        }
        facts.proofs.step(Phase::Parts, facts.all);
        let Some(id) = uuid(&row.value["id"]) else {
            lost.push(format!(
                "row {} has no UUID, so nobody can tell which Part it is",
                i + 1
            ));
            continue;
        };
        let mut part = Part {
            family,
            row: &row.value,
            properties: BTreeMap::new(),
            faults: row.faults.iter().map(|f| Fault::schema(f)).collect(),
            links: Vec::new(),
            look: Look::default(),
        };
        let mut content = Value::Null;
        if part.faults.is_empty() {
            content = part.resolve(id, facts);
        }
        let named = part_print::name(&part.properties, family.value["generic"] == true);
        let name = Some(named).filter(|n| !n.is_empty());
        let source = format!("{}/parts.json", family.folder);
        let bytes = tables::single("part", &content);
        let mut own = Candidate::new(id, RecordKind::FamilyPart, &source, bytes);
        own.name = name
            .or_else(|| row.value["properties"]["MPN"].as_str().map(str::to_owned))
            .unwrap_or(own.name);
        own.faults = part.faults;
        own.links = part.links;
        out.push((own, part.look));
    }
    out
}

struct Part<'a> {
    family: &'a Family,
    row: &'a Value,
    properties: BTreeMap<String, Value>,
    faults: Vec<Fault>,
    links: Vec<Link>,
    look: Look,
}

impl Part<'_> {
    fn wrong(&mut self, code: &'static str, at: &str, why: impl Into<String>) {
        self.faults.push(Fault::new(code, why).at(at));
    }

    fn ran(&mut self, check: &'static str, alternate: Option<Uuid>, how: RanHow) {
        self.look.ran.push(Ran {
            check: check.into(),
            alternate,
            how,
        });
    }

    fn link(&mut self, kind: RecordKind, target: Option<Uuid>) {
        self.links.extend(target.map(|target| Link {
            target,
            kind,
            revision: None,
        }));
    }

    /// The record of the Part: what a row says once its family's share is filled in.
    fn resolve(&mut self, id: Uuid, facts: &Facts<'_>) -> Value {
        let family = &self.family.value;
        self.link(RecordKind::Family, Some(self.family.id));
        self.fill();
        self.ran("properties", None, RanHow::Done);
        let size = self.properties.get("size").map(text).unwrap_or_default();
        let sizes = family["sizes"].as_array().into_iter().flatten();
        let Some(size) = sizes.into_iter().find(|s| s["name"] == *size) else {
            let why = format!("the family has no size {size:?}");
            self.wrong("property.size", "/properties/size", why);
            for check in ["contacts", "mapping", "finishes", "markings", "print_fit"] {
                let why = "the Part has no size, so nothing says which shape it is";
                self.ran(check, None, RanHow::Blocked(why.into()));
            }
            return Value::Null;
        };
        let shape = uuid(&size["shape"]);
        self.link(RecordKind::Shape, shape);
        self.look.size = text(&size["name"]);
        self.look.shape = shape;
        let shape = shape.and_then(|shape| facts.shape(shape));
        let dimensions = size["dimensions"].as_array().map_or(&[][..], Vec::as_slice);
        let derived = sizes::derived_faults(dimensions);
        self.faults.extend(Fault::all("evidence.derived", derived));
        for dimension in dimensions {
            let package = shape.as_ref().map(|s| &s.package);
            self.faults
                .extend(facts.own.dimension(dimension, package).err());
        }
        let footprints: Vec<Option<Uuid>> = (size["footprints"].as_array().into_iter().flatten())
            .map(|f| uuid(&f["id"]))
            .collect();
        let mut links = Map::new();
        for footprint in &footprints {
            self.link(RecordKind::Footprint, *footprint);
            let there = footprint.is_some_and(|f| facts.has(RecordKind::Footprint, f));
            let how = match &shape {
                None => RanHow::Blocked("its shape is missing or has a fault".into()),
                Some(_) if !there => RanHow::Blocked("the Footprint is missing".into()),
                Some(shape) if !shape.whole => RanHow::Skipped(QUICK.into()),
                Some(_) => RanHow::Done,
            };
            let whole = matches!(how, RanHow::Done);
            self.ran("contacts", *footprint, how);
            if let (Some(shape), Some(footprint)) = (&shape, *footprint)
                && whole
            {
                let key = (shape.package.manifest.id, footprint);
                let on = once(&facts.contacts, key, || {
                    let footprint = facts.footprint(footprint);
                    footprint.map_or_else(OnPads::default, |f| OnPads::of(shape, &f))
                });
                self.faults.extend(on.faults);
                if let Some(on) = on.links {
                    links.insert(key.1.to_string(), json!(on));
                }
            }
        }
        let (symbol, pin_map) = self.pins(size, &footprints, facts);
        self.finishes(shape.as_deref(), facts);
        let looks = match &shape {
            Some(_) => RanHow::Done,
            None => RanHow::Blocked("its shape is missing or has a fault".into()),
        };
        self.ran("finishes", None, looks.clone());
        // What a Part prints is worked out in either case; whether it fits needs the faces.
        let fits = match &shape {
            Some(shape) if !shape.whole => RanHow::Skipped(QUICK.into()),
            _ => looks.clone(),
        };
        self.ran("markings", None, looks);
        self.ran("print_fit", None, fits);
        let markings = self.markings(id, shape.as_deref(), facts);
        let mut fields = Map::new();
        for (key, value) in [
            ("id", json!(id)),
            ("family", json!(self.family.id)),
            ("size", size["name"].clone()),
            ("shape", size["shape"].clone()),
            ("component_type", family["component_type"].clone()),
            ("in_bom", family["in_bom"].clone()),
            ("in_cpl", family["in_cpl"].clone()),
            ("symbol", symbol),
            ("pin_map", json!(pin_map)),
            ("footprints", json!(footprints)),
            ("markings", json!(markings)),
            ("properties", json!(self.properties)),
        ] {
            fields.insert(key.into(), value);
        }
        if let Some(finishes) = self.row.get("finishes") {
            fields.insert("finishes".into(), finishes.clone());
        }
        if !links.is_empty() {
            fields.insert("contacts".into(), links.into());
        }
        if family["generic"] == true {
            fields.insert("generic".into(), true.into());
        }
        fields.into()
    }

    /// The Symbol and the Pin map this Part takes from its pinout, held against each of its
    /// Footprints.
    fn pins(
        &mut self,
        size: &Value,
        footprints: &[Option<Uuid>],
        facts: &Facts<'_>,
    ) -> (Value, PinMap) {
        let nothing = (Value::Null, PinMap::default());
        let pinout = match binding::pinout(&self.family.value, size, self.row) {
            Ok(Some(pinout)) => pinout,
            Ok(None) => return nothing,
            Err(why) => {
                self.wrong("mapping.pinout", "/pinout", why);
                return nothing;
            }
        };
        let symbol = uuid(&pinout["symbol"]);
        // A Symbol that is missing is said by the link.
        self.link(RecordKind::Symbol, symbol);
        let map = match binding::pin_map(pinout) {
            Ok(map) => map,
            Err(why) => {
                self.wrong("mapping.pinout", "/pinout", why);
                return nothing;
            }
        };
        let name = pinout["name"].as_str().unwrap_or_default();
        let has_symbol = symbol.is_some_and(|s| facts.has(RecordKind::Symbol, s));
        for footprint in footprints.iter().flatten() {
            let how = match (has_symbol, facts.has(RecordKind::Footprint, *footprint)) {
                (true, true) => RanHow::Done,
                (false, _) => RanHow::Blocked("the Symbol is missing".into()),
                (_, false) => RanHow::Blocked("the Footprint is missing".into()),
            };
            self.ran("mapping", Some(*footprint), how);
            let key = (self.family.id, name.to_owned(), *footprint);
            let faults = once(&facts.pins, key, || {
                let (Some(symbol), Some(footprint)) = (
                    symbol.and_then(|s| facts.symbol(s)),
                    facts.footprint(*footprint),
                ) else {
                    return Vec::new();
                };
                binding::pad_faults(&map, &symbol, &footprint)
            });
            let at = format!("/footprints/{footprint}");
            self.faults
                .extend(Fault::all("mapping.pads", faults).map(|f| f.at(&at)));
        }
        let key = (self.family.id, name.to_owned(), text(&size["name"]));
        let faults = once(&facts.pinouts, key, || {
            let mut out = symbol
                .and_then(|s| facts.symbol(s))
                .map(|s| binding::symbol_faults(&map, &s))
                .unwrap_or_default();
            let there: Option<Vec<Footprint>> = (footprints.iter())
                .map(|f| facts.footprint((*f)?))
                .collect();
            out.extend(there.and_then(|there| binding::unknown_pads(&map, &there)));
            out
        });
        self.faults.extend(Fault::all("mapping.pins", faults));
        (pinout["symbol"].clone(), map)
    }

    /// The properties: the family's defaults, then the row's inputs, then its exceptions.
    fn fill(&mut self) {
        let family = &self.family.value;
        let row = self.row;
        let none = Map::new();
        let defaults = family["defaults"].as_object().unwrap_or(&none);
        let given = row["properties"].as_object().unwrap_or(&none);
        let exceptions = row["exceptions"].as_object().unwrap_or(&none);
        let inputs: BTreeSet<&str> = (family["inputs"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .collect();
        for name in given.keys() {
            if defaults.contains_key(name) {
                let why = format!("it replaces the default {name} silently; make it an exception");
                self.wrong("property.silent_override", &property(name), why);
            } else if !inputs.contains(name.as_str()) {
                let why = format!("{name} isn't an input of the family");
                self.wrong("property.undeclared", &property(name), why);
            }
        }
        for (name, exception) in exceptions {
            if !defaults.contains_key(name) && !inputs.contains(name.as_str()) {
                let why = format!("it makes an exception for {name}, which the family hasn't");
                self.wrong(
                    "property.undeclared",
                    &format!("/exceptions{}", step(name)),
                    why,
                );
            }
            for id in exception["evidence"].as_array().into_iter().flatten() {
                self.link(RecordKind::Evidence, uuid(id));
            }
        }
        for name in &inputs {
            if !given.contains_key(*name) && !exceptions.contains_key(*name) {
                let why = format!("the input {name} is missing");
                self.wrong("property.missing", &property(name), why);
            }
        }
        self.properties = (defaults.iter().chain(given))
            .map(|(name, value)| (name.clone(), value.clone()))
            .chain(
                exceptions
                    .iter()
                    .map(|(name, e)| (name.clone(), e["value"].clone())),
            )
            .collect();
        // A Generic Part is nobody's in particular, and one that names a maker isn't Generic.
        let generic = family["generic"] == true;
        for name in ["Manufacturer", "MPN"] {
            let given = self.properties.get(name);
            let given = given.is_some_and(|v| !text(v).trim().is_empty());
            match (given, generic) {
                (false, false) => self.wrong(
                    "property.missing",
                    &property(name),
                    format!("it has no {name}"),
                ),
                (true, true) => self.wrong(
                    "identity.generic",
                    &property(name),
                    format!("it is Generic and has a {name}"),
                ),
                _ => {}
            }
        }
        if generic && part_print::name(&self.properties, true).is_empty() {
            self.wrong(
                "property.missing",
                &property("Name"),
                "it is Generic and has no Name",
            );
        }
        // Every property says where it was read. An exception and a row can say it
        // themselves.
        let own = row.get("source").is_some();
        self.link(RecordKind::Evidence, uuid(&row["source"]["evidence"]));
        let unsaid: Vec<String> = (self.properties.keys())
            .filter(|name| *name != "size" && !own && !exceptions.contains_key(*name))
            .filter(|name| family["sources"].get(name.as_str()).is_none())
            .cloned()
            .collect();
        for name in unsaid {
            let why = format!("nothing says where {name} was read");
            self.wrong("evidence.source_missing", &property(&name), why);
        }
    }

    /// The finishes this Part chooses by role.
    fn finishes(&mut self, shape: Option<&Proved>, facts: &Facts<'_>) {
        let finishes = self.row["finishes"].as_object().into_iter().flatten();
        for (role, material) in finishes {
            let material = uuid(material);
            self.link(RecordKind::Material, material);
            let finish = material.and_then(|m| facts.material(m, None));
            (self.look.finishes).extend(finish.map(|finish| (role.clone(), finish)));
            let Some(shape) = shape else {
                continue;
            };
            let takes = |r: &&Region| r.is_surface() || matches!(r.scope, Scope::Mark { .. });
            let found = with_role(shape, role).filter(takes).count();
            if found != 1 {
                let why = format!(
                    "its shape has {found} surfaces or marks with the role {role:?}, not one"
                );
                let at = format!("/finishes{}", step(role));
                self.wrong("material.role", &at, why);
            }
        }
    }

    /// The family's rules: what each that speaks for this Part prints, and whether that has a
    /// place on its shape and fits there. Returns the rules the Part's record names: all but
    /// those of another Part, or a family with a rule per Part would grow with its square.
    fn markings(&mut self, id: Uuid, shape: Option<&Proved>, facts: &Facts<'_>) -> Vec<Value> {
        let family = &self.family.value;
        let whose = Whose {
            part: id,
            family: self.family.id,
            generic: family["generic"] == true,
        };
        let mut rules = Vec::new();
        let mut names = Vec::new();
        for (_, name, rule) in facts.rules(self.family).of(id) {
            names.push(name.clone());
            self.link(RecordKind::Marking, uuid(name));
            let Some(rule) = rule.clone() else {
                continue;
            };
            let foreign = uuid(&rule["owner"]) != Some(self.family.id);
            match rule["scope"].as_str() {
                Some("family" | "generic") if foreign => {
                    let why = format!("{} belongs to another family", said(&rule));
                    self.wrong("marking.owner", "", why);
                }
                Some("generic") if !whose.generic => {
                    let why = format!(
                        "{} is for Generic Parts, and the family isn't `generic`",
                        said(&rule)
                    );
                    self.wrong("marking.owner", "", why);
                }
                _ => rules.push(rule),
            }
        }
        let chosen = part_print::choose(&rules, Some(whose));
        for role in chosen.contested {
            let why = format!("two print rules are for the role {role:?}");
            self.wrong("marking.contested", "", why);
        }
        for rule in chosen.rules {
            self.marking(&rule, whose, shape, facts);
        }
        names
    }

    /// What `rule` prints, and whether that has a place and fits there.
    fn marking(&mut self, rule: &Value, whose: Whose, shape: Option<&Proved>, facts: &Facts<'_>) {
        let content = &rule["content"];
        let said = said(rule);
        // What a Generic Part prints until its Component says otherwise.
        let field = |name: &str| {
            let given = self.properties.get(name).map(text);
            given.filter(|v| !v.trim().is_empty())
        };
        let unsaid =
            whose.generic && part_print::reads(content, "field").any(|f| field(f).is_none());
        let given = Given {
            properties: &self.properties,
            fields: whose.generic.then_some(&field),
        };
        let codes = |id| facts.row(id, RecordKind::Codes, None);
        let printed = part_print::printed(content, given, &codes);
        let place =
            (rule["role"].as_str().zip(shape)).map(|(role, s)| part_print::place(&s.package, role));
        let place = match place.transpose() {
            Ok(place) => place,
            Err(why) => {
                self.wrong("marking.place", "", why);
                None
            }
        };
        match printed {
            // Its Components say it.
            Err(_) if unsaid => {}
            Err(why) => self.wrong("marking.value", "", format!("{said}: {why}")),
            Ok(Printed::Nothing) => {}
            Ok(printed) => {
                let bands = matches!(printed, Printed::Bands(_));
                if place.is_some_and(|p| bands != matches!(p.scope, Scope::Sequence {})) {
                    let why = format!(
                        "{said} needs a place for bands if it is bands, and a layout if it isn't"
                    );
                    self.wrong("marking.place", "", why);
                } else if let Err(why) = self.print(rule, printed, shape.zip(place), facts) {
                    self.wrong("marking.fit", "", format!("{said} prints {why}"));
                }
            }
        }
    }

    /// Checks what `rule` prints against its place, and keeps a text for whoever draws it.
    /// `Err` says what it prints and why that can't be there.
    fn print(
        &mut self,
        rule: &Value,
        printed: Printed,
        place: Option<(&Proved, &Region)>,
        facts: &Facts<'_>,
    ) -> Result<(), String> {
        let text = match printed {
            Printed::Text(text) => text,
            Printed::Bands(colours) => {
                let check = |(shape, place): (&Proved, &Region)| {
                    band_inks(&shape.package, place.id, &colours)
                        .map(drop)
                        .map_err(|why| why.to_string())
                };
                let why = place.map_or(Ok(()), check);
                why.map_err(|why| format!("{}: {why}", colours.join(" ")))?;
                self.look.bands.push(PrintBands {
                    role: rule["role"].as_str().unwrap_or_default().to_owned(),
                    colours,
                });
                return Ok(());
            }
            _ => return Ok(()),
        };
        // A font or an ink that can't be used is said where it is linked.
        let Some(font) = facts.font(&rule["content"]["font"]) else {
            return Ok(());
        };
        let ink = &rule["style"]["material"];
        let ink = uuid(&ink["id"]).and_then(|id| facts.material(id, ink["revision"].as_str()));
        let text = part_print::text(rule, text, font, ink);
        let mut why = None;
        if let (Some((shape, layout)), Some(id)) = (place, uuid(&rule["id"]))
            && let Scope::Layout { .. } = &layout.scope
            // A face REDA can't print on yet is said once, about the shape.
            && let Some(Ok(face)) =
                reda_3d::face_key(layout).and_then(|key| shape.faces.get(&key))
        {
            let key = (shape.package.manifest.id, id, text.text.clone());
            why = once(&facts.laid, key, || {
                let laid = reda_3d::lay(layout, face, &text);
                laid.err().map(|why| format!("{:?}: {why}", text.text))
            });
        }
        self.look.texts.push(text);
        why.map_or(Ok(()), Err)
    }
}

/// What a fault calls a print rule.
fn said(rule: &Value) -> String {
    match rule["role"].as_str() {
        Some(role) => format!("the print rule {role:?}"),
        None => format!("the print rule {}", rule["id"]),
    }
}

fn with_role<'p>(shape: &'p Proved, role: &'p str) -> impl Iterator<Item = &'p Region> {
    (shape.package.surfaces.values()).filter(move |r| r.role.as_deref() == Some(role))
}

/// The Manufacturer and MPN of a Part that has both; the Library is in `root`.
pub(super) fn order_code(own: &Candidate, root: &Path) -> Option<(String, String)> {
    let code = match own.kind {
        RecordKind::FamilyPart => tables::parse(&own.files[0].1).ok().map(|v| {
            let property = |name: &str| text(&v["part"]["properties"][name]);
            (property("Manufacturer"), property("MPN"))
        }),
        RecordKind::Part => (DiskLibraryFiles.read_part(&root.join(&own.source)).ok())
            .map(|p| (p.fields.manufacturer, p.fields.mpn)),
        _ => None,
    };
    code.filter(|(maker, mpn)| {
        maker != "null" && mpn != "null" && OrderCode::new(maker, mpn).is_whole()
    })
}

/// Marks every Part that shares its Manufacturer and MPN with another.
pub(super) fn order_codes(sources: &mut Sources, root: &Path) {
    let mut codes: BTreeMap<OrderCode, Vec<(Uuid, String, String)>> = BTreeMap::new();
    for own in sources.candidates.values().flatten() {
        if let Some((maker, mpn)) = order_code(own, root) {
            let named = format!("{maker} {mpn}");
            (codes.entry(OrderCode::new(&maker, &mpn)).or_default()).push((
                own.id,
                own.source.clone(),
                named,
            ));
        }
    }
    for parts in codes.into_values().filter(|parts| parts.len() > 1) {
        for (i, (id, _, named)) in parts.iter().enumerate() {
            let (other, source, _) = &parts[usize::from(i == 0)];
            let why = format!("{named} is also Part {other} in {source}");
            for own in sources.candidates.get_mut(id).into_iter().flatten() {
                (own.faults)
                    .push(Fault::new("identity.order_code", why.clone()).at(property("MPN")));
            }
        }
    }
}
