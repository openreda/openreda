//! A Part definition: everything a draft proposes, as one JSON document.
//! Each record in it is the one the
//! editable Library has, in the same form, so nothing is translated on the way in or out.
//!
//! The document names files by their digests. Their bytes come along in `content` or from
//! files beside it, and a draft keeps them apart, so a definition reads the same however it
//! came.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use reda_command::CommandError;
use reda_model::{Uuid, is_digest};
use reda_package::{Document, PackageFiles, from_base64, sha256_hex, to_base64};
use serde_json::{Map, Value, json};

use crate::format::library::{write_footprint, write_part, write_symbol};
use crate::library::{footprint_in, part_in, symbol_in};
use crate::resolve::fault::step;
use crate::resolve::{RecordKind, files, shape_digests_of, tables};

/// The format this REDA writes and reads.
pub const FORMAT: u64 = 1;

/// The largest file a definition brings along.
const LARGEST: usize = 64 << 20;

/// A list of a definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Table {
    Symbols,
    Footprints,
    /// Parts with a file of their own, and rows of families.
    Parts,
    Families,
    Models,
    Materials,
    Fonts,
    Markings,
    Codes,
    Evidence,
}

impl Table {
    pub const ALL: [Table; 10] = [
        Table::Symbols,
        Table::Footprints,
        Table::Parts,
        Table::Families,
        Table::Models,
        Table::Materials,
        Table::Fonts,
        Table::Markings,
        Table::Codes,
        Table::Evidence,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Table::Symbols => "symbols",
            Table::Footprints => "footprints",
            Table::Parts => "parts",
            Table::Families => "families",
            Table::Models => "models",
            Table::Materials => "materials",
            Table::Fonts => "fonts",
            Table::Markings => "markings",
            Table::Codes => "codes",
            Table::Evidence => "evidence",
        }
    }

    /// The list the records of `kind` are in; none for one that comes with another.
    pub fn of(kind: RecordKind) -> Option<Table> {
        Some(match kind {
            RecordKind::Symbol => Table::Symbols,
            RecordKind::Footprint => Table::Footprints,
            RecordKind::Part | RecordKind::FamilyPart => Table::Parts,
            RecordKind::Family => Table::Families,
            RecordKind::Shape => Table::Models,
            RecordKind::Material => Table::Materials,
            RecordKind::Font => Table::Fonts,
            RecordKind::Marking => Table::Markings,
            RecordKind::Codes => Table::Codes,
            RecordKind::Evidence => Table::Evidence,
            RecordKind::Library | RecordKind::Appearance | RecordKind::Resource => return None,
        })
    }

    /// What a record of the list is.
    pub fn kind(self, value: &Value) -> RecordKind {
        match self {
            Table::Symbols => RecordKind::Symbol,
            Table::Footprints => RecordKind::Footprint,
            Table::Parts if value.get("row").is_some() => RecordKind::FamilyPart,
            Table::Parts => RecordKind::Part,
            Table::Families => RecordKind::Family,
            Table::Models => RecordKind::Shape,
            Table::Materials => RecordKind::Material,
            Table::Fonts => RecordKind::Font,
            Table::Markings => RecordKind::Marking,
            Table::Codes => RecordKind::Codes,
            Table::Evidence => RecordKind::Evidence,
        }
    }

    /// The UUID of a record of the list.
    pub fn id(self, value: &Value) -> Option<Uuid> {
        let id = match self {
            Table::Symbols => &value["symbol"]["uuid"],
            Table::Footprints => &value["footprint"]["uuid"],
            Table::Parts if value.get("row").is_some() => &value["row"]["id"],
            Table::Parts => &value["part"]["uuid"],
            _ => &value["id"],
        };
        id.as_str()?.parse().ok()
    }
}

/// What people call the record `value`.
pub fn name_of(table: Table, value: &Value) -> String {
    let name = match table {
        Table::Symbols => &value["symbol"]["name"],
        Table::Footprints => &value["footprint"]["name"],
        Table::Parts if value.get("row").is_some() => {
            let row = &value["row"];
            let of = |name: &str| match &row["exceptions"][name]["value"] {
                Value::Null => &row["properties"][name],
                exception => exception,
            };
            match of("MPN") {
                Value::Null => of("Name"),
                mpn => mpn,
            }
        }
        Table::Parts => &value["part"]["name"],
        Table::Markings => &value["role"],
        Table::Evidence => &value["title"],
        Table::Models => &Value::Null,
        _ => &value["name"],
    };
    let id = || table.id(value).map(|id| id.to_string());
    let name = name.as_str().filter(|n| !n.trim().is_empty());
    name.map(str::to_owned).or_else(id).unwrap_or_default()
}

/// A file a definition brings along.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resource {
    pub sha256: String,
    pub bytes: u64,
}

/// A record of the Library that the definition needs and doesn't bring along.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pinned {
    pub kind: String,
    pub id: Uuid,
    pub revision: String,
}

/// Everything a draft proposes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Definition {
    /// The Part, family, Model or Material the draft is about.
    pub root: Option<Uuid>,
    pub records: BTreeMap<Table, BTreeMap<Uuid, Value>>,
    /// The files that aren't a Model package's, by where the Library keeps them.
    pub resources: BTreeMap<String, Resource>,
    pub pins: BTreeSet<Pinned>,
    /// What was left out on purpose, with the reason.
    pub omissions: Vec<Value>,
    /// The values it corrects, as rows of the Library's `corrections.json`.
    pub corrections: Vec<Value>,
}

/// The bytes that came with a definition, by their digest.
pub type Content = BTreeMap<String, Vec<u8>>;

/// Something in a submission that can't be taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrong {
    /// Where, as a JSON Pointer into the definition.
    pub at: String,
    pub code: &'static str,
    pub message: String,
}

impl Wrong {
    pub fn new(at: impl Into<String>, code: &'static str, message: impl Into<String>) -> Wrong {
        Wrong {
            at: at.into(),
            code,
            message: message.into(),
        }
    }
}

/// The refusal of a submission for everything in `wrong`.
pub fn refusal(wrong: &[Wrong]) -> CommandError {
    let first = &wrong[0];
    let more = match wrong.len() {
        1 => String::new(),
        n => format!(" (and {} more, in details.problems)", n - 1),
    };
    let place = match first.at.as_str() {
        "" => "the definition".to_owned(),
        at => at.to_owned(),
    };
    let mut error = CommandError::rejected(format!(
        "{place}: {}{more}. The draft is as it was",
        first.message
    ));
    let problems: Vec<Value> = (wrong.iter())
        .map(|w| json!({"diagnostic": w.code, "pointer": w.at, "message": w.message}))
        .collect();
    error.details = Some(json!({
        "diagnostic": first.code, "pointer": first.at, "problems": problems,
    }));
    error
}

/// Where the bytes of a definition's files are looked for besides in itself.
pub struct Beside<'a> {
    /// The folder that relative paths in it start from.
    pub folder: Option<&'a Path>,
    /// Bytes that are already here, by their digest.
    pub have: &'a dyn Fn(&str) -> Option<Vec<u8>>,
}

impl Definition {
    pub fn get(&self, id: Uuid) -> Option<(Table, &Value)> {
        (self.records.iter()).find_map(|(table, rows)| Some((*table, rows.get(&id)?)))
    }

    pub fn iter(&self) -> impl Iterator<Item = (Table, Uuid, &Value)> {
        (self.records.iter())
            .flat_map(|(table, rows)| rows.iter().map(|(id, value)| (*table, *id, value)))
    }

    pub fn put(&mut self, table: Table, id: Uuid, value: Value) {
        self.records.entry(table).or_default().insert(id, value);
    }

    /// The Parts in it, those with a file of their own and the rows of families.
    pub fn parts(&self) -> impl Iterator<Item = (Uuid, &Value)> {
        let parts = self.records.get(&Table::Parts).into_iter().flatten();
        parts.map(|(id, value)| (*id, value))
    }

    /// Only the records `keep` names, with the files they need.
    pub fn only(&self, keep: &BTreeSet<Uuid>) -> Definition {
        let mut out = self.clone();
        for rows in out.records.values_mut() {
            rows.retain(|id, _| keep.contains(id));
        }
        out.records.retain(|_, rows| !rows.is_empty());
        let kept = |c: &Value| c["target"].as_str().and_then(|id| id.parse().ok());
        (out.corrections).retain(|c| kept(c).is_some_and(|id| keep.contains(&id)));
        out
    }

    /// The digest of every file it needs.
    pub fn digests(&self) -> BTreeSet<String> {
        let models = self.records.get(&Table::Models).into_iter().flatten();
        let packages = models.flat_map(|(_, m)| m["files"].as_object().into_iter().flatten());
        (packages.filter_map(|(_, digest)| digest.as_str().map(str::to_owned)))
            .chain(self.resources.values().map(|r| r.sha256.clone()))
            .collect()
    }

    /// It as JSON, without the bytes of its files.
    pub fn value(&self) -> Value {
        let mut out = Map::new();
        out.insert("format".into(), FORMAT.into());
        out.insert("root".into(), json!(self.root));
        for table in Table::ALL {
            let rows = self.records.get(&table).into_iter().flatten();
            let rows: Vec<Value> = rows.map(|(_, value)| value.clone()).collect();
            out.insert(table.name().into(), rows.into());
        }
        let resources = self
            .resources
            .iter()
            .map(|(file, r)| json!({"file": file, "sha256": r.sha256, "bytes": r.bytes}));
        out.insert("resources".into(), resources.collect());
        let pins = self
            .pins
            .iter()
            .map(|p| json!({"kind": p.kind, "id": p.id, "revision": p.revision}));
        out.insert("pins".into(), pins.collect());
        out.insert("omissions".into(), self.omissions.clone().into());
        if !self.corrections.is_empty() {
            out.insert("corrections".into(), self.corrections.clone().into());
        }
        out.into()
    }

    /// Its canonical text: sorted keys, and a record on each line.
    pub fn text(&self) -> String {
        canonical(&self.value())
    }

    /// Its revision: the digest of its canonical text.
    pub fn revision(&self) -> String {
        sha256_hex(self.text().as_bytes())
    }

    /// The whole of it as JSON, the bytes of its files included, which reads back as the same
    /// definition anywhere.
    pub fn whole(&self, bytes: &dyn Fn(&str) -> Result<Vec<u8>, String>) -> Result<Value, String> {
        let mut out = self.value();
        let content = (self.digests().into_iter())
            .map(|digest| {
                let text = to_base64(&bytes(&digest)?);
                Ok((digest, text.into()))
            })
            .collect::<Result<Map<String, Value>, String>>()?;
        out["content"] = content.into();
        Ok(out)
    }

    /// Reads a definition REDA wrote itself.
    pub fn stored(bytes: &[u8]) -> Result<Definition, String> {
        let value = tables::parse(bytes)?;
        let mut none = Vec::new();
        let read = raw(value, &mut none);
        match none.first() {
            None => Ok(read.0),
            Some(wrong) => Err(format!("{} {}", wrong.at, wrong.message)),
        }
    }

    /// Reads a submitted definition: every record must be one its Library could hold, and
    /// every file must be there and be what its digest says. What records say about each
    /// other isn't looked at, so an unfinished one can be kept.
    pub fn submitted(
        value: Value,
        beside: &Beside<'_>,
    ) -> Result<(Definition, Content), Vec<Wrong>> {
        let mut wrong = Vec::new();
        let (mut out, given) = raw(value, &mut wrong);
        if !wrong.is_empty() {
            return Err(wrong);
        }
        let mut content = Content::new();
        let mut take = |digest: &str, at: &str, path: Option<&str>, wrong: &mut Vec<Wrong>| {
            let found = match (given.get(digest), path) {
                (Some(text), _) => from_base64(text).ok_or_else(|| "isn't Base64".to_owned()),
                (None, Some(path)) => beside.read(path),
                (None, None) => (beside.have)(digest).ok_or_else(|| {
                    format!(
                        "the file {digest} isn't here; give its bytes in `content` or its `path`"
                    )
                }),
            };
            match found {
                Err(why) => wrong.push(Wrong::new(at, "content.missing", why)),
                Ok(bytes) if bytes.len() > LARGEST => {
                    let why = format!("the file {digest} is over 64 MiB");
                    wrong.push(Wrong::new(at, "content.too_large", why));
                }
                Ok(bytes) if sha256_hex(&bytes) != digest => {
                    let why = format!(
                        "the bytes given for {digest} have the digest {}",
                        sha256_hex(&bytes)
                    );
                    wrong.push(Wrong::new(at, "content.mismatch", why));
                }
                Ok(bytes) => {
                    content.insert(digest.to_owned(), bytes);
                }
            }
        };
        for (table, rows) in &mut out.records {
            for (id, value) in rows {
                let at = format!("/{}/{id}", table.name());
                if *table == Table::Models {
                    model(value, &at, beside, &mut take, &mut wrong);
                }
                match normal(*table, value) {
                    Ok(normal) => *value = normal,
                    Err((place, why)) => {
                        wrong.push(Wrong::new(at + &place, "record.invalid", why));
                    }
                }
            }
        }
        let mut paths = BTreeMap::new();
        for (file, resource) in &mut out.resources {
            // `raw` keeps the path in front of the digest until it is read here.
            let (path, digest) = match resource.sha256.rsplit_once('\0') {
                Some((path, digest)) => (Some(path.to_owned()), digest.to_owned()),
                None => (None, resource.sha256.clone()),
            };
            resource.sha256 = digest;
            paths.insert(file.clone(), path);
        }
        for (file, resource) in &mut out.resources {
            let at = format!("/resources{}", step(file));
            let path = paths[file].as_deref();
            take(&resource.sha256, &at, path, &mut wrong);
        }
        for (file, resource) in &mut out.resources {
            let Some(bytes) = content.get(&resource.sha256) else {
                continue;
            };
            resource.bytes = bytes.len() as u64;
            if let Err(why) = named_for(file, &resource.sha256, bytes) {
                let at = format!("/resources{}", step(file));
                wrong.push(Wrong::new(at, "content.mismatch", why));
            }
        }
        for (id, model) in out.records.get(&Table::Models).into_iter().flatten() {
            let at = format!("/models/{id}/files");
            wrong.extend(package(model, &content).map(|why| Wrong::new(at, why.0, why.1)));
        }
        match wrong.is_empty() {
            true => Ok((out, content)),
            false => Err(wrong),
        }
    }
}

impl Beside<'_> {
    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        let folder = self.folder.ok_or_else(|| {
            format!("{path:?} is a file, but the definition isn't one; give `folder` too")
        })?;
        files::read(folder, path)?.ok_or_else(|| format!("{path} is missing"))
    }
}

/// `value` as text with sorted keys and each entry of its lists on a line.
pub fn canonical(value: &Value) -> String {
    let fields = value.as_object().into_iter().flatten();
    let fields: Vec<String> = fields
        .map(|(name, value)| match value.as_array() {
            Some(rows) if !rows.is_empty() => {
                let rows: Vec<String> = rows.iter().map(Value::to_string).collect();
                format!("{}:[\n{}\n]", json!(name), rows.join(",\n"))
            }
            _ => format!("{}:{value}", json!(name)),
        })
        .collect();
    format!("{{{}}}\n", fields.join(",\n"))
}

/// Takes a definition apart, and the bytes in it by their digest.
fn raw(value: Value, wrong: &mut Vec<Wrong>) -> (Definition, BTreeMap<String, String>) {
    let mut out = Definition::default();
    let mut given = BTreeMap::new();
    let Value::Object(mut fields) = value else {
        wrong.push(Wrong::new(
            "",
            "definition.invalid",
            "it must be a JSON object",
        ));
        return (out, given);
    };
    if fields.contains_key("partial") || fields.contains_key("omitted") {
        wrong.push(Wrong::new(
            "/partial",
            "definition.partial",
            "it is a summary or has only some fields, so it can't take the place of a \
             definition; export it with `detail: full`",
        ));
        return (out, given);
    }
    let format = fields.remove("format");
    if format.as_ref().and_then(Value::as_u64) != Some(FORMAT) {
        let said = format.map_or("missing".into(), |f| f.to_string());
        let why = format!("`format` is {said}; this version of REDA reads format {FORMAT}");
        wrong.push(Wrong::new("/format", "definition.format", why));
        return (out, given);
    }
    match fields.remove("root") {
        None | Some(Value::Null) => {}
        Some(root) => match root.as_str().and_then(|id| id.parse().ok()) {
            Some(id) => out.root = Some(id),
            None => wrong.push(Wrong::new("/root", "definition.invalid", "it isn't a UUID")),
        },
    }
    let mut list = |name: &str, wrong: &mut Vec<Wrong>| match fields.remove(name) {
        None => Vec::new(),
        Some(Value::Array(rows)) => rows,
        Some(_) => {
            let why = "it must be a list";
            wrong.push(Wrong::new(format!("/{name}"), "definition.invalid", why));
            Vec::new()
        }
    };
    let mut seen: BTreeMap<Uuid, String> = BTreeMap::new();
    for table in Table::ALL {
        for (i, value) in list(table.name(), wrong).into_iter().enumerate() {
            let at = format!("/{}/{i}", table.name());
            let Some(id) = table.id(&value) else {
                wrong.push(Wrong::new(at, "record.invalid", "it has no UUID"));
                continue;
            };
            if let Some(first) = seen.insert(id, at.clone()) {
                let why = format!("{id} is in the definition twice, first at {first}");
                wrong.push(Wrong::new(at, "identity.duplicate", why));
                continue;
            }
            out.put(table, id, value);
        }
    }
    for (i, value) in list("resources", wrong).into_iter().enumerate() {
        let at = format!("/resources/{i}");
        let text = |key: &str| value[key].as_str();
        let unknown = value.as_object().and_then(|fields| {
            let known = ["file", "sha256", "bytes", "path"];
            fields.keys().find(|k| !known.contains(&k.as_str()))
        });
        if let Some(field) = unknown {
            let why = format!("`{field}` is not a field here");
            wrong.push(Wrong::new(at, "record.invalid", why));
            continue;
        }
        let Some(digest) = text("sha256").filter(|d| is_digest(d)) else {
            let why = "`sha256` must be the file's digest, 64 lowercase hex digits";
            wrong.push(Wrong::new(at + "/sha256", "record.invalid", why));
            continue;
        };
        let file = text("file").map_or_else(|| format!("resources/{digest}"), str::to_owned);
        if out.resources.contains_key(&file) {
            let why = format!("{file} is in the definition twice");
            wrong.push(Wrong::new(at, "identity.duplicate", why));
            continue;
        }
        let sha256 = match text("path") {
            Some(path) => format!("{path}\0{digest}"),
            None => digest.to_owned(),
        };
        let bytes = value["bytes"].as_u64().unwrap_or_default();
        out.resources.insert(file, Resource { sha256, bytes });
    }
    for (i, value) in list("pins", wrong).into_iter().enumerate() {
        let text = |key: &str| value[key].as_str().map(str::to_owned);
        let id = text("id").and_then(|id| id.parse().ok());
        let pin = (text("kind"), id, text("revision").filter(|r| is_digest(r)));
        match pin {
            (Some(kind), Some(id), Some(revision)) => {
                out.pins.insert(Pinned { kind, id, revision });
            }
            _ => wrong.push(Wrong::new(
                format!("/pins/{i}"),
                "record.invalid",
                "it needs a `kind`, an `id` and a `revision`",
            )),
        }
    }
    for (i, value) in list("omissions", wrong).into_iter().enumerate() {
        let text = |key: &str| value[key].as_str().is_some_and(|t| !t.trim().is_empty());
        let fits = ["id", "what", "reason"].iter().all(|key| text(key))
            && value.as_object().is_some_and(|fields| fields.len() == 3)
            && value["id"]
                .as_str()
                .is_some_and(|id| id.parse::<Uuid>().is_ok());
        match fits {
            true => out.omissions.push(value),
            false => wrong.push(Wrong::new(
                format!("/omissions/{i}"),
                "record.invalid",
                "it needs an `id`, `what` was left out and the `reason`, and nothing else",
            )),
        }
    }
    (out.omissions).sort_by_key(|o| (o["id"].to_string(), o["what"].to_string()));
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (i, value) in list("corrections", wrong).into_iter().enumerate() {
        let at = format!("/corrections/{i}");
        let read = tables::rows("corrections", &row("corrections", 1, &value));
        let fault = read.map(|rows| rows.first().and_then(|row| row.faults.first().cloned()));
        let id = value["id"].as_str().unwrap_or_default().to_owned();
        match fault {
            Err(why) | Ok(Some(why)) => wrong.push(Wrong::new(at, "record.invalid", why)),
            Ok(None) if !seen.insert(id) => {
                let why = "the correction is in the definition twice";
                wrong.push(Wrong::new(at, "identity.duplicate", why));
            }
            Ok(None) => out.corrections.push(value),
        }
    }
    (out.corrections).sort_by_key(|c| (c["target"].to_string(), c["index"].as_u64()));
    match fields.remove("content") {
        None => {}
        Some(Value::Object(content)) => {
            for (digest, text) in content {
                match text {
                    Value::String(text) if is_digest(&digest) => {
                        given.insert(digest, text);
                    }
                    _ => wrong.push(Wrong::new(
                        format!("/content/{digest:.80}"),
                        "content.invalid",
                        "it must be the Base64 text of the file with that digest",
                    )),
                }
            }
        }
        Some(_) => {
            let why = "it must be an object of Base64 texts by digest";
            wrong.push(Wrong::new("/content", "content.invalid", why));
        }
    }
    if let Some(field) = fields.keys().next() {
        let why = format!("`{field:.64}` is not a field of a definition");
        wrong.push(Wrong::new(step(field), "definition.invalid", why));
    }
    (out, given)
}

/// Whether the Library would keep these bytes at `file`.
fn named_for(file: &str, digest: &str, bytes: &[u8]) -> Result<(), String> {
    let mut steps = file.split('/');
    let held = match (steps.next(), steps.next(), steps.next()) {
        (Some("resources"), Some(name), None) => name == digest,
        (Some(crate::models::FOLDER), Some(name), None) => match name.split_once('.') {
            Some((hash, crate::models::EXTENSION)) if is_digest(hash) => {
                let text = reda_3d::step::unpack(bytes).map_err(|e| e.to_string())?;
                sha256_hex(&text) == hash
            }
            Some((hash, "json")) if is_digest(hash) => {
                sha256_hex(&reda_package::original(hash, bytes.to_vec())) == hash
            }
            _ => false,
        },
        _ => false,
    };
    match held {
        true => Ok(()),
        false => Err(format!(
            "{file} isn't where a Library keeps this file; a resource is `resources/<sha256>`, \
             and a Model a Footprint places is in `models/` under its own digest"
        )),
    }
}

/// Takes the file with a digest, for the place in the definition that names it, from the path
/// given for it.
type Take<'a> = dyn FnMut(&str, &str, Option<&str>, &mut Vec<Wrong>) + 'a;

/// Fills in the files of a Model given by the folder of its package, and takes their bytes.
fn model(
    value: &mut Value,
    at: &str,
    beside: &Beside<'_>,
    take: &mut Take<'_>,
    wrong: &mut Vec<Wrong>,
) {
    let Some(fields) = value.as_object_mut() else {
        return;
    };
    let at = format!("{at}/files");
    if let Some(package) = fields.remove("package") {
        let read = || {
            let path = (package.as_str())
                .ok_or("`package` must be the path of the package's folder".to_owned())?;
            let folder = beside
                .folder
                .ok_or("`package` needs `folder` too".to_owned())?;
            let mut out = Vec::new();
            for file in files::tree(folder, path)? {
                // What the format doesn't name, such as notes, isn't the package's.
                if is_package_file(&file) {
                    let whole = format!("{path}/{file}");
                    let bytes = files::read(folder, &whole)?;
                    let bytes = bytes.ok_or_else(|| format!("{whole} is gone"))?;
                    out.push((file, whole, sha256_hex(&bytes)));
                }
            }
            match out.is_empty() {
                true => Err(format!("there is no package in {path}")),
                false => Ok(out),
            }
        };
        match read() {
            Err(why) => wrong.push(Wrong::new(at.as_str(), "content.missing", why)),
            Ok(found) => {
                let mut files = Map::new();
                for (file, path, digest) in found {
                    take(&digest, &at, Some(&path), wrong);
                    files.insert(file, digest.into());
                }
                fields.insert("files".into(), files.into());
            }
        }
        return;
    }
    let files = fields.entry("files").or_insert_with(|| json!({}));
    for (file, digest) in files.as_object().into_iter().flatten() {
        match digest.as_str().filter(|d| is_digest(d)) {
            Some(digest) if is_package_file(file) => {
                take(digest, &format!("{at}{}", step(file)), None, wrong);
            }
            Some(_) => {
                let why = format!("a Model package has no file {file:?}");
                wrong.push(Wrong::new(at.as_str(), "record.invalid", why));
            }
            None => {
                let why = format!("{file} must be the file's digest");
                wrong.push(Wrong::new(at.as_str(), "record.invalid", why));
            }
        }
    }
}

/// Whether a package has files of this name.
pub(super) fn is_package_file(name: &str) -> bool {
    match name.split_once('/') {
        None => Document::SHAPE.iter().any(|d| d.file_name() == name),
        Some(("variants", file)) => (file.strip_suffix(".json"))
            .is_some_and(|id| id.parse::<Uuid>().is_ok_and(|uuid| uuid.to_string() == id)),
        Some(("resources", file)) => is_digest(file.strip_suffix(".json").unwrap_or(file)),
        _ => false,
    }
}

/// Why the files of a Model don't belong together, by the digests its `package.json` lists.
fn package(model: &Value, content: &Content) -> Option<(&'static str, String)> {
    let files = model["files"].as_object().filter(|f| !f.is_empty())?;
    let Some(manifest) = files.get("package.json").and_then(Value::as_str) else {
        return Some((
            "content.missing",
            "the Model has files but no package.json".into(),
        ));
    };
    let Some(listed) = content
        .get(manifest)
        .and_then(|bytes| shape_digests_of(bytes))
    else {
        return Some(("content.invalid", "package.json isn't a package's".into()));
    };
    for (name, digest) in listed {
        let there = files
            .get(&name)
            .or_else(|| files.get(&format!("{name}.json")));
        let there = match there.and_then(Value::as_str) {
            None => {
                let why = format!("package.json lists {name}, which the Model hasn't");
                return Some(("content.missing", why));
            }
            Some(there) => there,
        };
        let held = content.get(there).map(|bytes| {
            let bytes = reda_package::original(&digest, bytes.clone());
            sha256_hex(&bytes) == digest
        });
        if held == Some(false) {
            let why = format!("package.json lists {name} at {digest}, but it is at {there}");
            return Some(("content.mismatch", why));
        }
    }
    None
}

/// The package a Model of a definition brings along; `None` when it has none.
pub fn package_files(
    model: &Value,
    bytes: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Option<PackageFiles> {
    let files = model["files"].as_object().filter(|f| !f.is_empty())?;
    let mut out = PackageFiles::default();
    for (name, digest) in files {
        let bytes = bytes(digest.as_str()?)?;
        match name.split_once('/') {
            Some(("variants", file)) => {
                let id = file.trim_end_matches(".json").to_owned();
                out.variants.insert(id, bytes);
            }
            Some((_, file)) => {
                let digest = file.trim_end_matches(".json");
                let bytes = reda_package::original(digest, bytes);
                out.resources.insert(digest.to_owned(), bytes);
            }
            None => {
                let document = Document::SHAPE
                    .into_iter()
                    .find(|d| d.file_name() == name)?;
                out.documents.insert(document, bytes);
            }
        }
    }
    Some(out)
}

/// The main file of a record as the Library has it: what its revision is the digest of. A
/// row of a family has none of its own, and a Model's is its `package.json`.
pub fn main_file(table: Table, value: &Value) -> Result<Option<Vec<u8>>, String> {
    let at = Path::new("");
    let whole = || serde_json::to_vec(value).map_err(|e| e.to_string());
    let bytes = match table {
        Table::Symbols => write_symbol(&symbol_in(at, &whole()?)?),
        Table::Footprints => write_footprint(&footprint_in(at, &whole()?)?),
        Table::Parts if value.get("row").is_some() => return Ok(None),
        Table::Parts => write_part(&part_in(at, &whole()?)?),
        Table::Models => return Ok(None),
        Table::Families => return Ok(Some(tables::single("family", value))),
        Table::Materials => return Ok(Some(tables::single("material", value))),
        Table::Fonts => return Ok(Some(tables::single("font", value))),
        Table::Markings => return Ok(Some(row("markings", 1, value))),
        Table::Codes => return Ok(Some(row("codes", 1, value))),
        Table::Evidence => return Ok(Some(row("evidence", 2, value))),
    };
    bytes.map(Some).map_err(|e| e.to_string())
}

fn row(table: &str, format: i64, value: &Value) -> Vec<u8> {
    tables::table(table, format, std::slice::from_ref(value))
}

/// `value` as REDA would write it; `Err` with where it isn't a record of `table`, and why.
pub fn normal(table: Table, value: &Value) -> Result<Value, (String, String)> {
    let split = |why: String| match why.split_once(' ') {
        Some((at, rest)) if at.starts_with('/') => (at.to_owned(), rest.to_owned()),
        _ => (String::new(), why),
    };
    let one = |name: &'static str| match tables::object(name, &tables::single(name, value)) {
        Ok(value) => Ok(value),
        Err(why) => Err(split(why)),
    };
    let row = |name: &'static str, value: &Value, format| {
        let rows = tables::rows(name, &self::row(name, format, value)).map_err(split)?;
        match rows.first().and_then(|row| row.faults.first()) {
            None => Ok(value.clone()),
            Some(why) => Err(split(why.clone())),
        }
    };
    let only = |known: &[&str]| {
        let fields = value.as_object().into_iter().flatten();
        match fields
            .into_iter()
            .find(|(name, _)| !known.contains(&name.as_str()))
        {
            Some((name, _)) => Err((step(name), "is not a field here".to_owned())),
            None => Ok(()),
        }
    };
    match table {
        Table::Symbols | Table::Footprints => {}
        Table::Parts if value.get("row").is_some() => {
            only(&["family", "row"])?;
            let family = value["family"]
                .as_str()
                .and_then(|id| id.parse::<Uuid>().ok());
            family.ok_or(("/family".to_owned(), "must be the family's UUID".to_owned()))?;
            let own = |(at, why)| (format!("/row{at}"), why);
            row("parts", &value["row"], 1).map_err(own)?;
            return Ok(value.clone());
        }
        Table::Parts => {}
        Table::Models => {
            only(&["id", "source", "files"])?;
            let source = &value["source"];
            if source["id"] != value["id"] {
                let why = "must be for the same shape as the Model's `id`".to_owned();
                return Err(("/source/id".into(), why));
            }
            let own = |(at, why)| (format!("/source{at}"), why);
            let read = tables::object("shape", &tables::single("shape", source));
            read.map_err(split).map_err(own)?;
            return Ok(value.clone());
        }
        Table::Families => return one("family"),
        Table::Materials => return one("material"),
        Table::Fonts => return one("font"),
        Table::Markings => return row("markings", value, 1),
        Table::Codes => return row("codes", value, 1),
        Table::Evidence => return row("evidence", value, 2),
    }
    let bytes = main_file(table, value).map_err(split)?.unwrap_or_default();
    serde_json::from_slice(&bytes).map_err(|e| (String::new(), e.to_string()))
}
