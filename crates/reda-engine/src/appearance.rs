//! How the Parts on a board look: what each placed Component
//! prints, and in which finishes, from the record its Part came with
//! and its synced fields.
//!
//! [`dress`] is the one way a 3D view and a Board Image come to it, once the Models are
//! loaded. Everything it reads is in the Project's `models/`, so it needs no Library. What
//! it can't resolve it leaves out, and gives back as a [`Note`]: those are for the editor
//! alone, and never go in a picture, a Command's result or an Output Job's report. A record
//! that is lost is reported with the Models that are.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use reda_3d::{BodyShape, Input, Model, NativeModel, PrintBands, PrintLogo, PrintText};
use reda_model::{
    Appearance, Fields, FootprintInstance, ModelHash, ModelUse, PcbDocument, Uuid, field_text,
};
use reda_package::records::Material;
use reda_package::{Package, sha256_hex};
use reda_render::LetterFont;
use serde::Deserialize;
use serde_json::Value;

use crate::logo::{Logo, Of};
use crate::models::Find;
use crate::part_print::{self, Given, Printed, Whose};

/// Something a Component's fields ask for that it doesn't show, or shows otherwise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// A field says something else than the Part. The Part's print is kept.
    Conflict {
        field: String,
        /// What the Component says.
        said: String,
        /// What the Part is.
        part: String,
    },
    /// Its Manufacturer or MPN is not the Part's, so only what every use has in common is
    /// shown.
    OtherPart { manufacturer: String, mpn: String },
    /// The print for this role is left out, and why.
    Omitted { role: String, why: String },
}

/// How one Model looks for one Part.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    /// The Model with the Part's print, bands and finishes.
    pub model: Arc<NativeModel>,
    pub notes: Vec<Note>,
}

/// The fields that say which Part something is.
const MAKER: [&str; 2] = ["Manufacturer", "MPN"];

/// The digest and UUID of a record.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    #[allow(dead_code, reason = "for people who read the file")]
    id: Uuid,
    revision: String,
}

/// What a Project keeps of how a Part looks.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    part: Uuid,
    family: Uuid,
    /// The Model it is for: the persistent UUID of its shape.
    shape: Uuid,
    /// The family's rules that may speak for it, in the family's order.
    markings: Vec<Pin>,
    /// The finishes it chooses, by the role of a surface or mark.
    finishes: BTreeMap<String, Pin>,
    /// Those the rules read, with its Manufacturer, MPN and Value.
    properties: BTreeMap<String, Value>,
    /// Whether it is a Generic Part, whose rules read its Component's fields.
    #[serde(default)]
    generic: bool,
    /// Its manufacturer's logos on that Model, when its Library was built with them.
    #[serde(default)]
    logos: Vec<Pin>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: u32,
    appearance: Record,
}

/// A record with everything it names.
#[derive(Debug)]
struct Known {
    record: Record,
    rules: Vec<Arc<Value>>,
    codes: BTreeMap<Uuid, Arc<Value>>,
    /// By digest.
    materials: BTreeMap<String, Material>,
    fonts: BTreeMap<String, Arc<LetterFont>>,
    logos: Vec<Logo>,
}

/// The digests of the records and resources that a record of a Part's look names.
pub(crate) fn named_by(bytes: &[u8]) -> BTreeSet<String> {
    fn walk(value: &Value, out: &mut BTreeSet<String>) {
        match value {
            Value::Object(fields) => {
                for (key, value) in fields {
                    match value {
                        Value::String(digest)
                            if matches!(key.as_str(), "revision" | "resource")
                                && reda_model::is_digest(digest) =>
                        {
                            out.insert(digest.clone());
                        }
                        _ => walk(value, out),
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    if bytes.first() == Some(&b'{') {
        let value: Value = serde_json::from_slice(bytes).unwrap_or_default();
        walk(&value, &mut out);
    }
    out
}

/// Whether two records of how a Part looks say the same, its manufacturer's logos aside: a
/// Library may be built with them or without.
pub(crate) fn same_print(a: &str, b: &str, find: Find<'_>) -> bool {
    let plain = |digest: &str| {
        let what = "the record of how it looks";
        let mut whole = json(&checked(digest, what, find)?, what)?;
        if let Some(record) = whole["appearance"].as_object_mut() {
            record.remove("logos");
        }
        Ok::<_, String>(whole)
    };
    a == b || plain(a).is_ok_and(|a| plain(b).is_ok_and(|b| a == b))
}

/// The Part whose record of its look has the digest `look`.
pub(crate) fn part_of(look: &str, find: Find<'_>) -> Option<Uuid> {
    let whole = json(&checked(look, "it", find).ok()?, "it").ok()?;
    uuid(&whole["appearance"]["part"])
}

/// The record or resource with this digest, checked against it.
fn checked(digest: &str, what: &str, find: Find<'_>) -> Result<Arc<[u8]>, String> {
    let bytes = find(digest).ok_or_else(|| format!("{what} is not in the Project"))?;
    match sha256_hex(&bytes) == digest {
        true => Ok(bytes),
        false => Err(format!("{what} is damaged")),
    }
}

fn json(bytes: &[u8], what: &str) -> Result<Value, String> {
    serde_json::from_slice(bytes).map_err(|e| format!("{what} can't be read: {e}"))
}

impl Known {
    fn read(digest: &str, find: Find<'_>, cache: &LookCache) -> Result<Known, String> {
        let what = "the record of how its Part looks";
        let bytes = checked(digest, what, find)?;
        let whole: Envelope =
            serde_json::from_slice(&bytes).map_err(|e| format!("{what} can't be read: {e}"))?;
        if whole.format != 1 {
            return Err(format!("{what} is format {}, which is newer", whole.format));
        }
        let mut known = Known {
            record: whole.appearance,
            rules: Vec::new(),
            codes: BTreeMap::new(),
            materials: BTreeMap::new(),
            fonts: BTreeMap::new(),
            logos: Vec::new(),
        };
        for pin in &known.record.logos {
            let what = "one of its logos";
            let logo = Logo::read(&checked(&pin.revision, what, find)?);
            (known.logos).push(logo.map_err(|e| format!("{what} can't be read: {e}"))?);
        }
        let finishes: Vec<String> = (known.record.finishes.values())
            .map(|pin| pin.revision.clone())
            .collect();
        for revision in finishes {
            known.material(&revision, find)?;
        }
        for pin in known.record.markings.clone() {
            let what = "one of its print rules";
            let mut rule = json(&checked(&pin.revision, what, find)?, what)?;
            let rule = rule["markings"][0].take();
            let content = &rule["content"];
            let pieces = content["pieces"].as_array().into_iter().flatten();
            for piece in pieces.chain([content]) {
                let table = &piece["table"];
                if let (Some(id), Some(revision)) = (uuid(&table["id"]), table["revision"].as_str())
                {
                    let what = "one of its code tables";
                    let mut codes = json(&checked(revision, what, find)?, what)?;
                    known.codes.insert(id, Arc::new(codes["codes"][0].take()));
                }
            }
            if let Some(revision) = content["font"]["revision"].as_str() {
                let font = cache.font(revision, find)?;
                known.fonts.insert(revision.to_owned(), font);
            }
            if let Some(revision) = rule["style"]["material"]["revision"].as_str() {
                known.material(revision, find)?;
            }
            known.rules.push(Arc::new(rule));
        }
        Ok(known)
    }

    fn material(&mut self, revision: &str, find: Find<'_>) -> Result<(), String> {
        let what = "one of its Materials";
        let mut whole = json(&checked(revision, what, find)?, what)?;
        let material = part_print::material(&whole["material"].take())?;
        self.materials.insert(revision.to_owned(), material);
        Ok(())
    }

    /// The names of the fields of a Component that decide how it looks.
    fn fields(&self) -> BTreeSet<&str> {
        let read = (self.rules.iter())
            .filter(|_| self.record.generic)
            .flat_map(|rule| part_print::reads(&rule["content"], "field"));
        read.chain(self.record.properties.keys().map(String::as_str))
            .collect()
    }

    fn property(&self, name: &str) -> String {
        let property = self.record.properties.get(name);
        property.map_or_else(String::new, part_print::property)
    }

    /// Whether a Component with these `fields` still is this Part.
    fn is_still(&self, fields: &Said) -> bool {
        let said = |name: &str| fields.get(name).map_or("", String::as_str);
        self.record.generic || (MAKER.iter()).all(|n| said(n) == self.property(n).trim())
    }

    /// The finishes the Part chooses, by the role of a surface or mark.
    fn finishes(&self) -> BTreeMap<String, Material> {
        (self.record.finishes.iter())
            .map(|(role, pin)| (role.clone(), self.materials[&pin.revision].clone()))
            .collect()
    }

    /// `model`, whose package is `package`, for a Component with these `fields`. One that
    /// chose a finish for it (`chose`) shows that in place of its Part's. Its manufacturer's
    /// logos are drawn when `logos`.
    fn look(
        &self,
        model: &NativeModel,
        package: &Package,
        fields: &Said,
        chose: bool,
        logos: bool,
    ) -> Look {
        let record = &self.record;
        let field = |name: &str| fields.get(name).cloned();
        let property = |name: &str| self.property(name);
        let same = self.is_still(fields);
        let mut look = Look::default();
        if !same {
            let [manufacturer, mpn] = MAKER.map(|n| field(n).unwrap_or_default());
            look.notes.push(Note::OtherPart { manufacturer, mpn });
        } else if !record.generic {
            let conflicts = (record.properties.keys())
                .filter(|name| !MAKER.contains(&name.as_str()))
                .filter_map(|name| Some((name, field(name)?, property(name))))
                .filter(|(_, said, part)| !alike(said, part));
            look.notes
                .extend(conflicts.map(|(name, said, part)| Note::Conflict {
                    field: name.clone(),
                    said,
                    part,
                }));
        }
        let whose = same.then_some(Whose {
            part: record.part,
            family: record.family,
            generic: record.generic,
        });
        let nothing = BTreeMap::new();
        let given = Given {
            properties: if same { &record.properties } else { &nothing },
            fields: record.generic.then_some(&field),
        };
        let chosen = part_print::choose(&self.rules, whose);
        for role in chosen.contested {
            let why = "two rules are for it".to_owned();
            look.notes.push(Note::Omitted { role, why });
        }
        let (mut texts, mut bands) = (Vec::new(), Vec::new());
        for rule in &chosen.rules {
            let role = rule["role"].as_str().unwrap_or_default().to_owned();
            match self.print(rule, given) {
                Ok(Shown::Nothing) => {}
                Ok(Shown::Text(text)) => texts.push(*text),
                Ok(Shown::Bands(colours)) => bands.push(PrintBands { role, colours }),
                Err(why) => look.notes.push(Note::Omitted { role, why }),
            }
        }
        let finishes = match same && !chose {
            true => self.finishes(),
            false => BTreeMap::new(),
        };
        let mut native = model.dressed(package, &finishes, &texts, &bands);
        let maker = property("Manufacturer");
        let of = Of {
            manufacturer: &maker,
            family: record.family,
            shape: record.shape,
        };
        // Those of a Component that isn't this Part any more go with its print.
        let logos: Vec<PrintLogo> = (self.logos.iter())
            .filter(|_| logos && same)
            .flat_map(|logo| logo.prints(of))
            .collect();
        if !logos.is_empty() {
            native = native.with_logos(package, &logos);
        }
        // What the Model leaves out by itself is reported with it.
        let own = |u: &&reda_3d::Unprinted| {
            texts.iter().any(|t| t.role == u.role)
                || bands.iter().any(|b| b.role == u.role)
                || logos.iter().any(|l| l.name == u.role)
        };
        look.notes
            .extend(native.unprinted.iter().filter(own).map(|u| Note::Omitted {
                role: u.role.clone(),
                why: u.why.to_string(),
            }));
        look.model = Arc::new(native);
        look
    }

    /// What `rule` puts on `package`, or why it can't.
    fn print(&self, rule: &Value, given: Given<'_>) -> Result<Shown, String> {
        let content = &rule["content"];
        let codes = |id| self.codes.get(&id).cloned();
        match part_print::printed(content, given, &codes)? {
            Printed::Nothing => Ok(Shown::Nothing),
            Printed::Picture => Err("REDA doesn't draw pictures yet".into()),
            Printed::Text(text) => {
                let revision = |v: &Value| v["revision"].as_str().map(str::to_owned);
                let font = revision(&content["font"]).and_then(|r| self.fonts.get(&r));
                let font = font.ok_or("it names no font")?.clone();
                let ink = revision(&rule["style"]["material"]);
                let ink = ink.and_then(|r| self.materials.get(&r)).cloned();
                let text = part_print::text(rule, text, font, ink);
                Ok(Shown::Text(Box::new(text)))
            }
            Printed::Bands(colours) => Ok(Shown::Bands(colours)),
        }
    }
}

enum Shown {
    Nothing,
    Text(Box<PrintText>),
    Bands(Vec<String>),
}

/// Whether two values are written alike, but for spaces and the two signs for micro.
fn alike(a: &str, b: &str) -> bool {
    let plain = |text: &str| -> String {
        let marks = text.chars().filter(|c| !c.is_whitespace());
        marks.map(|c| if c == 'μ' { 'µ' } else { c }).collect()
    };
    plain(a) == plain(b)
}

fn uuid(value: &Value) -> Option<Uuid> {
    value.as_str()?.parse().ok()
}

/// The fields of a Component that decide how it looks, as they show; an empty one isn't
/// there.
type Said = BTreeMap<String, String>;

fn said(names: &BTreeSet<&str>, fields: &Fields) -> Said {
    let text = |name: &&str| {
        // The property that names a size is REDA's field `Size`.
        let field = if *name == "size" { "Size" } else { name };
        let text = reda_model::text::display(field_text(field, "", fields));
        let text = text.trim();
        (!text.is_empty()).then(|| ((*name).to_owned(), text.to_owned()))
    };
    names.iter().filter_map(text).collect()
}

/// What a [`Look`] follows from: the Model, its Part's record, the fields, whether the
/// Component chose the finish itself, and whether logos are drawn.
type Key = (ModelUse, ModelHash, Said, bool, bool);

#[derive(Debug, Default)]
struct Kept {
    /// Each with the Model it was made from.
    looks: HashMap<Key, (Arc<Model>, Arc<Look>)>,
    known: HashMap<ModelHash, Arc<Known>>,
    /// By the digest of the record.
    fonts: HashMap<String, Arc<LetterFont>>,
}

/// Looks already worked out. Cheap to clone: the clones share one cache.
#[derive(Clone, Debug, Default)]
pub struct LookCache(Arc<Mutex<Kept>>);

/// How many looks are kept before the cache starts afresh.
const MOST: usize = 4096;

impl LookCache {
    fn with<T>(&self, f: impl FnOnce(&mut Kept) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Forgets the looks of every Model but those of `keep`.
    pub fn retain(&self, keep: &BTreeSet<ModelUse>) {
        self.with(|k| k.looks.retain(|(what, ..), _| keep.contains(what)));
    }

    fn known(&self, digest: &ModelHash, find: Find<'_>) -> Result<Arc<Known>, String> {
        if let Some(known) = self.with(|k| k.known.get(digest).cloned()) {
            return Ok(known);
        }
        let known = Arc::new(Known::read(digest, find, self)?);
        self.with(|k| k.known.insert(digest.clone(), known.clone()));
        Ok(known)
    }

    fn font(&self, revision: &str, find: Find<'_>) -> Result<Arc<LetterFont>, String> {
        if let Some(font) = self.with(|k| k.fonts.get(revision).cloned()) {
            return Ok(font);
        }
        let what = "its font";
        let mut whole = json(&checked(revision, what, find)?, what)?;
        let record = whole["font"].take();
        let file = record["resource"].as_str().unwrap_or_default();
        let bytes = checked(file, "the file of its font", find)?;
        let font = part_print::font(&record, &bytes).map_err(|why| format!("{what}: {why}"))?;
        let font = Arc::new(font);
        self.with(|k| k.fonts.insert(revision.to_owned(), font.clone()));
        Ok(font)
    }

    fn look(&self, key: Key, model: &Arc<Model>, known: &Known) -> Option<Arc<Look>> {
        let kept = self.with(|k| k.looks.get(&key).cloned());
        if let Some((from, look)) = kept
            && Arc::ptr_eq(&from, model)
        {
            return Some(look);
        }
        let (native, package) = (model.native.as_ref()?, model.package.as_ref()?);
        let look = Arc::new(known.look(native, package, &key.2, key.3, key.4));
        self.with(|k| {
            if k.looks.len() >= MOST {
                k.looks.clear();
                k.known.clear();
            }
            k.looks.insert(key, (model.clone(), look.clone()));
        });
        Some(look)
    }
}

/// `input`, its Models loaded, with every Component of `pcb` in its Part's print and
/// finishes, and what is left out or kept against a Component's fields, by placed
/// Footprint. `find` gives a record by its digest.
pub fn dress(
    mut input: Input,
    pcb: &PcbDocument,
    find: Find<'_>,
    cache: &LookCache,
) -> (Input, BTreeMap<Uuid, Vec<Note>>) {
    let mut notes = BTreeMap::new();
    for placed in &input.board.footprints {
        let Some(instance) = pcb.footprint(placed.instance) else {
            continue;
        };
        let models = placed.bodies.iter().filter_map(|b| match &b.shape {
            BodyShape::Model { model, .. } => Some((b.body, model, input.models.get(model)?)),
            BodyShape::Extruded { .. } => None,
        });
        match looks(instance, models, find, cache, !input.options.hide_logos) {
            Ok(looks) => {
                for (body, look) in looks {
                    let key = (placed.instance, body);
                    input.dressed.bodies.insert(key, look.model.clone());
                    if !look.notes.is_empty() {
                        notes.insert(placed.instance, look.notes.clone());
                    }
                }
            }
            Err(why) => {
                input.dressed.lost.insert(placed.instance, why);
            }
        }
    }
    (input, notes)
}

/// `input`, of one Footprint by itself with its Models loaded, in the print and finishes of a
/// Component with this `appearance` and these `fields`, and what is left out. `Err` when the
/// record of its look is lost.
pub(crate) fn dress_one(
    mut input: Input,
    appearance: &Appearance,
    fields: &Fields,
    find: Find<'_>,
) -> (Input, Result<Vec<Note>, String>) {
    let cache = LookCache::default();
    let mut notes = Vec::new();
    for placed in &input.board.footprints {
        let models = placed.bodies.iter().filter_map(|b| match &b.shape {
            BodyShape::Model { model, .. } => Some((b.body, model, input.models.get(model)?)),
            BodyShape::Extruded { .. } => None,
        });
        match looks_of(appearance, fields, models, find, &cache, true) {
            Ok(looks) => {
                for (body, look) in looks {
                    let key = (placed.instance, body);
                    input.dressed.bodies.insert(key, look.model.clone());
                    notes.extend(look.notes.iter().cloned());
                }
            }
            Err(why) => return (input, Err(why)),
        }
    }
    (input, Ok(notes))
}

/// How the Models in `models`, each with the Body that places it, look for `instance`: those
/// its Part has a look for. Manufacturers' logos are drawn when `logos`. `Err` when the
/// Part's record is lost.
pub fn looks<'a>(
    instance: &FootprintInstance,
    models: impl IntoIterator<Item = (Uuid, &'a ModelUse, &'a Arc<Model>)>,
    find: Find<'_>,
    cache: &LookCache,
    logos: bool,
) -> Result<Vec<(Uuid, Arc<Look>)>, String> {
    looks_of(
        &instance.appearance,
        &instance.fields,
        models,
        find,
        cache,
        logos,
    )
}

/// The finishes `instance`'s Part chooses for its Model, as [`looks`] shows them: none when
/// its fields name another Part. `Err` when the Part's record is lost.
pub(crate) fn finishes(
    instance: &FootprintInstance,
    find: Find<'_>,
    cache: &LookCache,
) -> Result<Option<reda_output::PartFinishes>, String> {
    let Some(digest) = &instance.appearance.part else {
        return Ok(None);
    };
    let known = cache.known(digest, find)?;
    let still = known.is_still(&said(&known.fields(), &instance.fields));
    let by_role = known.finishes();
    Ok(
        (still && !by_role.is_empty()).then(|| reda_output::PartFinishes {
            shape: known.record.shape,
            by_role,
        }),
    )
}

/// [`looks`] of what has this `appearance` and these `fields`, placed or not.
pub(crate) fn looks_of<'a>(
    appearance: &Appearance,
    fields: &Fields,
    models: impl IntoIterator<Item = (Uuid, &'a ModelUse, &'a Arc<Model>)>,
    find: Find<'_>,
    cache: &LookCache,
    logos: bool,
) -> Result<Vec<(Uuid, Arc<Look>)>, String> {
    let Some(digest) = &appearance.part else {
        return Ok(Vec::new());
    };
    let known = cache.known(digest, find)?;
    let said = said(&known.fields(), fields);
    let own = |model: &Model| {
        let shape = model.package.as_ref().map(|p| p.manifest.id);
        shape == Some(known.record.shape)
    };
    Ok((models.into_iter())
        .filter(|(_, _, model)| own(model))
        .filter_map(|(body, what, model)| {
            let chose = (appearance.choice(body)).is_some_and(|c| c.finish.is_some());
            let key = (what.clone(), digest.clone(), said.clone(), chose, logos);
            Some((body, cache.look(key, model, &known)?))
        })
        .collect())
}
