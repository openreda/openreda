//! The records of a definition in the files of an editable Library, both ways: reading
//! those a draft starts from, laying a definition out as files, and changing the files of a
//! Library to hold it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use reda_library::ElementKind;
use reda_model::{Footprint, Uuid};
use reda_package::{original, sha256_hex};
use serde_json::{Value, json};

use super::definition::{Content, Definition, Resource, Table, main_file, name_of, normal};
use super::store::Origin;
use crate::library::footprint_in;
use crate::resolve::{GENERATED, files, tables};
use crate::store::transaction::Change;

/// The history of a Library's corrected properties.
const CORRECTIONS: &str = "corrections.json";

/// A record to look for in a Library.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Want {
    pub table: Table,
    pub id: Uuid,
    /// The family of a row; a Part without one has a file of its own.
    pub family: Option<Uuid>,
}

impl Want {
    /// What `value` is found by.
    pub fn of(table: Table, id: Uuid, value: &Value) -> Want {
        Want {
            table,
            id,
            family: family_of(value),
        }
    }
}

/// The family of a Part that is a row of one.
pub fn family_of(value: &Value) -> Option<Uuid> {
    value.get("row")?;
    value["family"].as_str()?.parse().ok()
}

/// A record as a Library has it.
#[derive(Clone, Debug)]
pub struct Found {
    pub table: Table,
    pub value: Value,
    /// The files it is in, below the Library's folder.
    pub files: Vec<String>,
    /// The file of a Symbol, Footprint or Part as it is, which may be of an older format.
    pub raw: Option<Vec<u8>>,
    /// The format of the table it is a row of.
    pub format: i64,
}

impl Found {
    pub fn origin(&self) -> Origin {
        Origin {
            files: self.files.clone(),
            digest: digest(&self.value),
        }
    }
}

/// The digest of what a record holds.
pub fn digest(value: &Value) -> String {
    sha256_hex(value.to_string().as_bytes())
}

/// Records read from a Library, with the files they name.
#[derive(Clone, Debug, Default)]
pub struct Shelf {
    pub records: BTreeMap<Uuid, Found>,
    /// By where the Library keeps them; those of Model packages aren't among them.
    pub resources: BTreeMap<String, Resource>,
    pub content: Content,
}

impl Shelf {
    fn put(&mut self, table: Table, id: Uuid, file: String, value: Value, format: i64) {
        let raw = None;
        let found = self.records.entry(id).or_insert_with(|| Found {
            table,
            value,
            files: Vec::new(),
            raw,
            format,
        });
        if !found.files.contains(&file) {
            found.files.push(file);
        }
    }
}

/// The records `wants` names, as the files of the Library at `root` have them now. One that
/// isn't there is left out; `Err` when a file can't be read, so nobody can tell.
pub fn read(root: &Path, wants: &BTreeSet<Want>) -> Result<Shelf, String> {
    let mut out = Shelf::default();
    let of = |table: Table| -> BTreeSet<Uuid> {
        (wants.iter())
            .filter(|w| w.table == table && w.family.is_none())
            .map(|w| w.id)
            .collect()
    };
    for (table, kind) in [
        (Table::Symbols, ElementKind::Symbol),
        (Table::Footprints, ElementKind::Footprint),
        (Table::Parts, ElementKind::Part),
    ] {
        elements(root, table, kind, &of(table), &mut out)?;
    }
    for id in of(Table::Families) {
        one(root, Table::Families, "family", id, &mut out)?;
    }
    for id in of(Table::Materials) {
        one(root, Table::Materials, "material", id, &mut out)?;
    }
    for id in of(Table::Fonts) {
        one(root, Table::Fonts, "font", id, &mut out)?;
    }
    for id in of(Table::Models) {
        model(root, id, &mut out)?;
    }
    let print: BTreeSet<Uuid> = (of(Table::Markings).into_iter())
        .chain(of(Table::Codes))
        .collect();
    if !print.is_empty() {
        for name in files::names(root, "markings")? {
            if name.ends_with(".json") && !name.starts_with('.') {
                rows(root, &format!("markings/{name}"), &print, None, &mut out)?;
            }
        }
    }
    let evidence = of(Table::Evidence);
    if !evidence.is_empty() {
        for file in evidence_files(root)? {
            rows(root, &file, &evidence, None, &mut out)?;
        }
    }
    let mut parts: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
    for want in wants {
        if let (Table::Parts, Some(family)) = (want.table, want.family) {
            parts.entry(family).or_default().insert(want.id);
        }
    }
    for (family, ids) in parts {
        let file = format!("families/{family}/parts.json");
        rows(root, &file, &ids, Some(family), &mut out)?;
    }
    named_files(root, &mut out)?;
    Ok(out)
}

/// Every file with the documents of a Library.
fn evidence_files(root: &Path) -> Result<Vec<String>, String> {
    let mut out = vec!["evidence.json".to_owned()];
    for folder in ["models", "families"] {
        for name in files::names(root, folder)? {
            if name.parse::<Uuid>().is_ok() {
                out.push(format!("{folder}/{name}/evidence.json"));
            }
        }
    }
    Ok(out)
}

fn elements(
    root: &Path,
    table: Table,
    kind: ElementKind,
    wanted: &BTreeSet<Uuid>,
    out: &mut Shelf,
) -> Result<(), String> {
    if wanted.is_empty() {
        return Ok(());
    }
    let texts: Vec<String> = wanted.iter().map(Uuid::to_string).collect();
    for name in files::names(root, kind.folder())? {
        if Path::new(&name).extension() != Some(kind.extension().as_ref()) {
            continue;
        }
        let file = format!("{}/{name}", kind.folder());
        let Some(bytes) = files::read(root, &file)? else {
            continue;
        };
        // Most aren't wanted, and reading one takes longer than looking for the UUID.
        let text = String::from_utf8_lossy(&bytes);
        if !texts.iter().any(|id| text.contains(id.as_str())) {
            continue;
        }
        let Ok(value) = element(table, &root.join(&file), &bytes) else {
            continue; // The check says what is wrong with it.
        };
        let Some(id) = table.id(&value).filter(|id| wanted.contains(id)) else {
            continue;
        };
        out.put(table, id, file, value, 1);
        if let Some(found) = out.records.get_mut(&id) {
            found.raw = Some(bytes);
        }
    }
    Ok(())
}

/// A Symbol, Footprint or Part file as REDA writes one now.
fn element(table: Table, path: &Path, bytes: &[u8]) -> Result<Value, String> {
    use crate::format::library::{write_footprint, write_part, write_symbol};
    use crate::library::{part_in, symbol_in};
    let bytes = match table {
        Table::Symbols => write_symbol(&symbol_in(path, bytes)?),
        Table::Footprints => write_footprint(&footprint_in(path, bytes)?),
        _ => write_part(&part_in(path, bytes)?),
    };
    let bytes = bytes.map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

/// Where a record with a file of its own by its UUID is.
fn own_file(table: Table, id: Uuid) -> String {
    match table {
        Table::Families => format!("families/{id}/family.json"),
        Table::Fonts => format!("fonts/{id}/font.json"),
        Table::Models => format!("models/{id}/source.json"),
        _ => format!("materials/{id}.json"),
    }
}

fn one(
    root: &Path,
    table: Table,
    name: &'static str,
    id: Uuid,
    out: &mut Shelf,
) -> Result<(), String> {
    let file = own_file(table, id);
    let Some(bytes) = files::read(root, &file)? else {
        return Ok(());
    };
    let value = tables::object(name, &bytes).map_err(|why| format!("{file} {why}"))?;
    out.put(table, id, file, value, 1);
    Ok(())
}

/// The folder a shape's package is in, by what its source says.
pub(crate) fn package_folder(id: Uuid, source: &Value) -> String {
    match source["construction"]["mode"] == "direct" {
        true => format!("models/{id}"),
        false => format!("{GENERATED}/{id}"),
    }
}

/// The files of the package in `folder`, by their path in it.
fn package(root: &Path, folder: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut out = Vec::new();
    for name in files::tree(root, folder)? {
        // Its evidence is a file of the package too; its source and notes aren't.
        if super::definition::is_package_file(&name) {
            let path = format!("{folder}/{name}");
            let bytes = files::read(root, &path)?.ok_or_else(|| format!("{path} is gone"))?;
            out.push((name, bytes));
        }
    }
    Ok(out)
}

fn model(root: &Path, id: Uuid, out: &mut Shelf) -> Result<(), String> {
    let file = own_file(Table::Models, id);
    let Some(bytes) = files::read(root, &file)? else {
        return Ok(());
    };
    let source = tables::object("shape", &bytes).map_err(|why| format!("{file} {why}"))?;
    let mut listed = serde_json::Map::new();
    // Only a folder with a package has any; `evidence.json` alone is the shape's documents.
    let found = package(root, &package_folder(id, &source))?;
    if found.iter().any(|(name, _)| name == "package.json") {
        for (name, bytes) in found {
            let digest = sha256_hex(&bytes);
            out.content.insert(digest.clone(), bytes);
            listed.insert(name, digest.into());
        }
    }
    let value = json!({"id": id, "source": source, "files": listed});
    out.put(Table::Models, id, file, value, 1);
    Ok(())
}

/// The rows of `file` with a UUID in `wanted`; those of `family` when it is its `parts.json`.
fn rows(
    root: &Path,
    file: &str,
    wanted: &BTreeSet<Uuid>,
    family: Option<Uuid>,
    out: &mut Shelf,
) -> Result<(), String> {
    let Some(bytes) = files::read(root, file)? else {
        return Ok(());
    };
    let (name, table) = table_of(file, &bytes);
    let format = format_of(&bytes);
    for row in tables::rows(name, &bytes).map_err(|why| format!("{file} {why}"))? {
        let id = row.value["id"].as_str().and_then(|id| id.parse().ok());
        let Some(id) = id.filter(|id| wanted.contains(id)) else {
            continue;
        };
        let value = match family {
            Some(family) => json!({"family": family, "row": row.value}),
            None => row.value,
        };
        out.put(table, id, file.to_owned(), value, format);
    }
    Ok(())
}

/// What the table in `file` is called, and the list its rows go in.
fn table_of(file: &str, bytes: &[u8]) -> (&'static str, Table) {
    if file.ends_with("parts.json") && file.starts_with("families/") {
        return ("parts", Table::Parts);
    }
    if file.ends_with("evidence.json") && !file.starts_with("markings/") {
        return ("evidence", Table::Evidence);
    }
    match tables::parse(bytes).is_ok_and(|v| v.get("codes").is_some()) {
        true => ("codes", Table::Codes),
        false => ("markings", Table::Markings),
    }
}

fn format_of(bytes: &[u8]) -> i64 {
    let value = tables::parse(bytes).ok();
    value.and_then(|v| v["format"].as_i64()).unwrap_or(1)
}

/// Every row of the family `id`, as the Library at `root` has them now.
pub fn family_rows(root: &Path, id: Uuid) -> Result<Vec<Value>, String> {
    table_rows(root, &format!("families/{id}/parts.json"), "parts")
}

/// The families the Library at `root` has, by name.
pub fn families(root: &Path) -> Result<BTreeMap<Uuid, String>, String> {
    let mut out = BTreeMap::new();
    for name in files::names(root, "families")? {
        // One that can't be read is a fault of the Library, which its check names.
        let file = format!("families/{name}/family.json");
        let bytes = files::read(root, &file).ok().flatten();
        let value = bytes.and_then(|bytes| tables::object("family", &bytes).ok());
        if let (Ok(id), Some(value)) = (name.parse(), value) {
            out.insert(id, name_of(Table::Families, &value));
        }
    }
    Ok(out)
}

/// The corrections the Library at `root` has.
pub fn corrections(root: &Path) -> Result<Vec<Value>, String> {
    table_rows(root, CORRECTIONS, "corrections")
}

fn table_rows(root: &Path, file: &str, name: &'static str) -> Result<Vec<Value>, String> {
    let Some(bytes) = files::read(root, file)? else {
        return Ok(Vec::new());
    };
    let rows = tables::rows(name, &bytes).map_err(|why| format!("{file} {why}"))?;
    Ok(rows.into_iter().map(|row| row.value).collect())
}

/// Those of the corrections `own` that a Library's `history` doesn't have yet. Its `index`
/// may be another there, so they are told apart by their UUID.
pub fn pending(history: &[Value], own: &[Value]) -> Vec<Value> {
    let known: BTreeSet<&str> = history.iter().filter_map(|c| c["id"].as_str()).collect();
    let is_new = |c: &&Value| c["id"].as_str().is_none_or(|id| !known.contains(id));
    own.iter().filter(is_new).cloned().collect()
}

/// The history of the Library at `root` with the corrections `new` after those it has;
/// `None` when it has them all.
fn corrected(root: &Path, new: &[Value]) -> Result<Option<Vec<u8>>, String> {
    let mut rows = corrections(root)?;
    let mut new = pending(&rows, new);
    if new.is_empty() {
        return Ok(None);
    }
    let mut count: BTreeMap<String, u64> = BTreeMap::new();
    for row in &rows {
        *count.entry(row["target"].to_string()).or_default() += 1;
    }
    for row in &mut new {
        // The Library may have got others since the draft was made.
        let next = count.entry(row["target"].to_string()).or_default();
        row["index"] = (*next).into();
        *next += 1;
    }
    rows.extend(new);
    rows.sort_by_key(|row| (row["target"].to_string(), row["index"].as_u64()));
    Ok(Some(tables::table("corrections", 1, &rows)))
}

/// The digests of the resources named anywhere in `value`.
pub fn resources_in(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| resources_in(item, out)),
        Value::Object(fields) => {
            for (name, field) in fields {
                match (name.as_str(), field) {
                    ("resource", Value::String(digest)) => drop(out.insert(digest.clone())),
                    ("resource", Value::Object(pin)) => {
                        let digest = pin.get("revision").and_then(Value::as_str);
                        out.extend(digest.map(str::to_owned));
                    }
                    _ => resources_in(field, out),
                }
            }
        }
        _ => {}
    }
}

/// Reads the resources and placed Models that the records in `out` name.
fn named_files(root: &Path, out: &mut Shelf) -> Result<(), String> {
    let mut digests = BTreeSet::new();
    let mut footprints: Vec<Footprint> = Vec::new();
    for found in out.records.values() {
        match found.table {
            Table::Footprints => {
                let bytes = found.raw.as_deref().unwrap_or_default();
                footprints.extend(footprint_in(root, bytes));
            }
            Table::Symbols | Table::Models => {}
            _ => resources_in(&found.value, &mut digests),
        }
    }
    let mut keep = |file: String, bytes: Vec<u8>| {
        let resource = Resource {
            sha256: sha256_hex(&bytes),
            bytes: bytes.len() as u64,
        };
        out.content.insert(resource.sha256.clone(), bytes);
        out.resources.insert(file, resource);
    };
    for digest in digests {
        let file = format!("resources/{digest}");
        let wrapped = || files::read(root, &format!("{file}.json"));
        let bytes = files::read(root, &file)?.map_or_else(wrapped, |b| Ok(Some(b)))?;
        // A missing one is what the check says.
        if let Some(bytes) = bytes.map(|b| original(&digest, b)) {
            keep(file, bytes);
        }
    }
    let find = |hash: &str| crate::models::read_file(root, hash);
    for (_, file) in crate::models::Wanted::of(&footprints, &find).files() {
        if let Some(bytes) = files::read(root, &file)? {
            keep(file, bytes);
        }
    }
    Ok(())
}

/// Where a new record goes in a Library.
fn new_file(root: Option<&Path>, table: Table, id: Uuid, value: &Value) -> String {
    let (folder, extension) = match table {
        Table::Symbols => ("symbols", "redasym"),
        Table::Footprints => ("footprints", "redafp"),
        Table::Parts => match family_of(value) {
            Some(family) => return format!("families/{family}/parts.json"),
            None => ("parts", "redapart"),
        },
        Table::Markings | Table::Codes => return format!("markings/{id}.json"),
        Table::Evidence => return "evidence.json".into(),
        _ => return own_file(table, id),
    };
    let name: String = (name_of(table, value).chars())
        .map(|c| match c {
            c if c.is_control() || r#"\/:*?"<>|"#.contains(c) => '_',
            c => c,
        })
        .take(80)
        .collect();
    let name = name
        .trim()
        .trim_start_matches('.')
        .trim_end_matches(['.', ' ']);
    let plain = format!("{folder}/{name}.{extension}");
    let there = root.is_some_and(|root| root.join(&plain).exists());
    match name.is_empty() || there {
        true => format!("{folder}/{id}.{extension}"),
        false => plain,
    }
}

/// A record to lay out, and how the Library has it.
pub struct Laid<'a> {
    pub table: Table,
    pub id: Uuid,
    pub value: &'a Value,
    pub found: Option<&'a Found>,
}

impl Laid<'_> {
    /// The files the Library has it in, unless it is a row that goes to another family.
    fn files(&self) -> Option<&[String]> {
        let found = self.found.filter(|f| !self.moved(f))?;
        Some(&found.files)
    }

    fn moved(&self, found: &Found) -> bool {
        family_of(&found.value) != family_of(self.value)
    }

    /// Whether the Library has it just so.
    pub fn same(&self) -> bool {
        self.found.is_some_and(|f| f.value == *self.value)
    }
}

/// The files of a folder that holds `records` and nothing else, as an editable Library would.
/// `library` is the one they are for.
pub fn lay_out(
    library: Option<&Path>,
    records: &[Laid<'_>],
    resources: &BTreeMap<String, Resource>,
    content: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let mut out = BTreeMap::new();
    let mut tables_: BTreeMap<(String, &'static str, i64), Vec<Value>> = BTreeMap::new();
    let gone = |digest: &str| format!("the draft's file {digest} is missing or damaged");
    for record in records {
        let found = record.found;
        let file = record.files().and_then(|files| files.first().cloned());
        let file = file.unwrap_or_else(|| new_file(library, record.table, record.id, record.value));
        if let Some((name, format)) = row_table(record) {
            // Rows of one file in two formats are kept apart, and still in its folder.
            let format = found.filter(|_| record.same()).map_or(format, |f| f.format);
            let rows = tables_.entry((file, name, format)).or_default();
            rows.push(match family_of(record.value) {
                Some(_) => record.value["row"].clone(),
                None => record.value.clone(),
            });
            continue;
        }
        if record.table == Table::Models {
            let source = &record.value["source"];
            out.insert(file, tables::single("shape", source));
            let folder = package_folder(record.id, source);
            for (name, digest) in record.value["files"].as_object().into_iter().flatten() {
                let digest = digest.as_str().unwrap_or_default();
                let bytes = content(digest).ok_or_else(|| gone(digest))?;
                out.insert(format!("{folder}/{name}"), bytes);
            }
            continue;
        }
        let raw = found.filter(|_| record.same()).and_then(|f| f.raw.clone());
        let bytes = match raw {
            Some(raw) => raw,
            None => main_file(record.table, record.value)?.unwrap_or_default(),
        };
        out.insert(file, bytes);
    }
    for ((file, name, format), rows) in tables_ {
        let table = tables::table(name, format, &rows);
        let Some(there) = out.get(&file) else {
            out.insert(file, table);
            continue;
        };
        // The documents of a Model made by hand are a file of its package, which is there.
        let had = tables::rows(name, there)?;
        let new: Vec<Value> = (rows.into_iter())
            .filter(|row| had.iter().all(|h| h.value != *row))
            .collect();
        if new.is_empty() {
            continue;
        }
        if name != "evidence" {
            return Err(format!("{file} has rows of two formats"));
        }
        let shared = "evidence.json".to_owned();
        let mut whole = match out.get(&shared) {
            Some(bytes) if format_of(bytes) != format => {
                return Err(format!("{file} and {shared} are of two formats"));
            }
            Some(bytes) => tables::rows(name, bytes)?
                .into_iter()
                .map(|r| r.value)
                .collect(),
            None => Vec::new(),
        };
        whole.extend(new);
        out.insert(shared, tables::table(name, format, &whole));
    }
    for (file, resource) in resources {
        let bytes = content(&resource.sha256).ok_or_else(|| gone(&resource.sha256))?;
        out.insert(file.clone(), bytes);
    }
    Ok(out)
}

/// The table a record is a row of, and the format it is written in.
fn row_table(record: &Laid<'_>) -> Option<(&'static str, i64)> {
    match record.table {
        Table::Parts if family_of(record.value).is_some() => Some(("parts", 1)),
        Table::Markings => Some(("markings", 1)),
        Table::Codes => Some(("codes", 1)),
        Table::Evidence => Some(("evidence", 2)),
        _ => None,
    }
}

/// The rows to put in a file: the name of its list, its format, and each row.
type Rows = (&'static str, i64, Vec<(Uuid, Value)>);

/// What has to change in the files of the Library at `root` for it to hold `records` and
/// `resources`. What it has beside them stays as it is.
pub fn changes(
    root: &Path,
    records: &[Laid<'_>],
    resources: &BTreeMap<String, Resource>,
    corrections: &[Value],
    content: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<Planned, String> {
    let mut seen: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut out: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    // The rows to put in each file.
    let mut edited: BTreeMap<String, Rows> = BTreeMap::new();
    let gone = |digest: &str| format!("the draft's file {digest} is missing or damaged");
    for record in records.iter().filter(|r| !r.same()) {
        // A row that goes to another family leaves the one it was in.
        for old in (record.found.iter()).filter(|f| record.moved(f)) {
            for file in &old.files {
                if family_of(&old.value).is_none() {
                    out.insert(file.clone(), None);
                    continue;
                }
                let place = edited
                    .entry(file.clone())
                    .or_insert_with(|| ("parts", 1, Vec::new()));
                place.2.push((record.id, Value::Null));
            }
        }
        let files = match record.files() {
            Some(files) => files.to_vec(),
            None => vec![new_file(Some(root), record.table, record.id, record.value)],
        };
        if let Some((name, format)) = row_table(record) {
            let row = match family_of(record.value) {
                Some(_) => record.value["row"].clone(),
                None => record.value.clone(),
            };
            for file in files {
                let place = edited
                    .entry(file)
                    .or_insert_with(|| (name, format, Vec::new()));
                place.2.push((record.id, row.clone()));
            }
            continue;
        }
        let file = files.into_iter().next().unwrap_or_default();
        if out.contains_key(&file) {
            return Err(format!("two new records would both be {file}; rename one"));
        }
        if record.table == Table::Models {
            let source = &record.value["source"];
            // The files of the package it had go, or they would be found beside the new ones.
            if let Some(found) = record.found {
                let old = package_folder(record.id, &found.value["source"]);
                for name in found.value["files"].as_object().into_iter().flatten() {
                    out.insert(format!("{old}/{}", name.0), None);
                }
            }
            out.insert(file, Some(tables::single("shape", source)));
            let folder = package_folder(record.id, source);
            for (name, digest) in record.value["files"].as_object().into_iter().flatten() {
                let digest = digest.as_str().unwrap_or_default();
                let bytes = content(digest).ok_or_else(|| gone(digest))?;
                out.insert(format!("{folder}/{name}"), Some(bytes));
            }
            continue;
        }
        let bytes = main_file(record.table, record.value)?;
        out.insert(file, bytes);
    }
    for (file, (name, format, new)) in edited {
        let old = match out.get(&file) {
            Some(Some(bytes)) => Some(bytes.clone()),
            _ => files::read(root, &file)?,
        };
        seen.insert(file.clone(), old.as_deref().map(sha256_hex));
        let mut rows = Vec::new();
        if let Some(bytes) = &old {
            let had = format_of(bytes);
            if had != format {
                return Err(format!(
                    "{file} is of format {had}, and a changed row is of format {format}; \
                     bring the file to format {format} first"
                ));
            }
            let read = tables::rows(name, bytes).map_err(|why| format!("{file} {why}"))?;
            rows.extend(read.into_iter().map(|r| r.value));
        }
        let mut places: BTreeMap<String, usize> = BTreeMap::new();
        for (at, row) in rows.iter().enumerate() {
            places.insert(row["id"].as_str().unwrap_or_default().to_owned(), at);
        }
        for (id, value) in new {
            match places.get(&id.to_string()) {
                Some(at) => rows[*at] = value,
                None => rows.push(value),
            }
        }
        rows.retain(|row| !row.is_null());
        out.insert(file, Some(tables::table(name, format, &rows)));
    }
    for (file, resource) in resources {
        let wrapped = format!("{file}.json");
        let there = |file: &str| files::below(root, file).is_ok_and(|path| path.is_file());
        if there(file) || (file.starts_with("resources/") && there(&wrapped)) {
            continue; // They are named for what they hold.
        }
        let bytes = content(&resource.sha256).ok_or_else(|| gone(&resource.sha256))?;
        out.insert(file.clone(), Some(bytes));
    }
    if let Some(history) = corrected(root, corrections)? {
        out.insert(CORRECTIONS.to_owned(), Some(history));
    }
    // A path that climbs out or goes through a link is refused before anything is written.
    for file in out.keys() {
        files::below(root, file)?;
        if !seen.contains_key(file) {
            let now = files::read(root, file)?;
            seen.insert(file.clone(), now.as_deref().map(sha256_hex));
        }
    }
    Ok(Planned {
        changes: (out.into_iter())
            .map(|(path, new)| Change { path, new })
            .collect(),
        seen,
    })
}

/// The files to change in a Library, and the digests they had when that was worked out.
pub struct Planned {
    pub changes: Vec<Change>,
    pub seen: BTreeMap<String, Option<String>>,
}

/// The files of `definition` that its records name; what nothing names isn't worth keeping.
pub fn named(
    definition: &Definition,
    content: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> BTreeMap<String, Resource> {
    let mut digests = BTreeSet::new();
    let mut footprints = Vec::new();
    for (table, _, value) in definition.iter() {
        match table {
            Table::Footprints => {
                let bytes = value.to_string().into_bytes();
                footprints.extend(footprint_in(Path::new(""), &bytes));
            }
            Table::Symbols | Table::Models => {}
            _ => resources_in(value, &mut digests),
        }
    }
    let find = |hash: &str| {
        let held = |extension: &str| {
            let file = format!("{}/{hash}.{extension}", crate::models::FOLDER);
            let resource = definition.resources.get(&file)?;
            content(&resource.sha256)
        };
        held("json").map(|bytes| original(hash, bytes).into())
    };
    let wanted = crate::models::Wanted::of(&footprints, &find);
    let placed: BTreeSet<String> = wanted.files().map(|(_, file)| file).collect();
    (definition.resources.iter())
        .filter(|(file, _)| match file.strip_prefix("resources/") {
            Some(digest) => digests.contains(digest),
            None => placed.contains(*file),
        })
        .map(|(file, resource)| (file.clone(), resource.clone()))
        .collect()
}

/// The definition with the records of `shelf`.
pub fn definition(root: Uuid, shelf: &Shelf) -> Definition {
    let mut out = Definition {
        root: Some(root),
        resources: shelf.resources.clone(),
        ..Definition::default()
    };
    for (id, found) in &shelf.records {
        // The Library's own fault, if there is one, is what the check of the draft says.
        let value = normal(found.table, &found.value).unwrap_or_else(|_| found.value.clone());
        out.put(found.table, *id, value);
    }
    out
}
