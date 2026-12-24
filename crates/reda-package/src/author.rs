//! Building a package from a *Model description*: one JSON file in which a script names
//! everything it makes. Every UUID follows from
//! the shape's and the name, so a second run, or one after adding a feature, keeps them.
//!
//! What comes out has passed [`crate::read`]. A solid it can't prove sound is refused
//! here, though a reader would only note it: a build is where that can still be mended.

use std::collections::BTreeMap;

use reda_model::Uuid;
use serde_json::{Map, Value, json};

use crate::files::{Document, Rows};
use crate::issue::{Code, Issue};
use crate::package::Package;
use crate::real::Real;
use crate::{read, sha256_hex};

/// The format of the description this REDA reads.
const FORMAT: u64 = 1;
/// The tables of things with a name.
const TABLES: [&str; 10] = [
    "solids",
    "supports",
    "groups",
    "occurrences",
    "configurations",
    "contacts",
    "regions",
    "materials",
    "evidence",
    "variants",
];
/// The fields besides the tables.
const FIELDS: [&str; 5] = ["format", "shape", "tolerance", "inputs", "resources"];

/// Something wrong in a description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    /// Where: a JSON pointer into the description.
    pub at: String,
    pub why: String,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.at, self.why)
    }
}

/// A package that was built.
#[derive(Clone, Debug)]
pub struct Built {
    pub package: Package,
    /// The UUID of everything that was named. A face is `<its solid>/<its name>`.
    pub ids: BTreeMap<String, Uuid>,
    /// What the reader couldn't prove, solids aside, and the solids that run into each other.
    pub notes: Vec<Issue>,
}

/// Builds the package `description` describes. `resource` reads a file it names.
pub fn build(
    description: &Value,
    resource: &dyn Fn(&str) -> std::io::Result<Vec<u8>>,
) -> Result<Built, Vec<Fault>> {
    let mut names = Names::default();
    let rows = names.rows(description, resource);
    let rows = match rows {
        Some(rows) if names.faults.is_empty() => rows,
        _ => return Err(names.faults),
    };
    let reading = read(rows.seal());
    let (refused, mut notes): (Vec<Issue>, Vec<Issue>) =
        (reading.issues.into_iter()).partition(|i| i.refuses() || i.code == Code::GeometryUnproven);
    match reading.package {
        Some(package) if refused.is_empty() => {
            notes.extend(package.overlap_issues(&|id| names.of(id)));
            Ok(Built {
                package,
                ids: names.ids,
                notes,
            })
        }
        _ => Err(refused.iter().map(|i| names.fault(i)).collect()),
    }
}

#[derive(Default)]
struct Names {
    shape: Uuid,
    ids: BTreeMap<String, Uuid>,
    /// The table each name is in.
    tables: BTreeMap<String, &'static str>,
    /// The digest of each resource.
    resources: BTreeMap<String, String>,
    /// The name of each face by its solid, shell and place in the shell.
    faces: BTreeMap<(Uuid, usize, usize), String>,
    faults: Vec<Fault>,
}

/// A step of a JSON pointer.
fn step(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

impl Names {
    fn wrong(&mut self, at: impl Into<String>, why: impl Into<String>) {
        self.faults.push(Fault {
            at: at.into(),
            why: why.into(),
        });
    }

    /// An issue of the finished package, said of the name it is about.
    fn fault(&self, issue: &Issue) -> Fault {
        let row = issue.row.as_deref().and_then(|r| r.parse::<Uuid>().ok());
        let name = row.and_then(|row| self.ids.iter().find(|(_, id)| **id == row));
        let at = match name {
            Some((name, _)) => {
                let table = self.tables.get(name).copied().unwrap_or("solids");
                format!("/{table}/{}{}", step(name), issue.path)
            }
            None => format!("{}{}", issue.file, issue.path),
        };
        // A face's own name says more than its place in the list.
        let face = self.face_of(issue);
        let face = face.map_or(String::new(), |f| format!(" (face {f})"));
        Fault {
            at,
            why: format!("{}{face} [{}]", issue.message, issue.code),
        }
    }

    /// What the description calls `id`.
    fn of(&self, id: Uuid) -> String {
        let named = self.ids.iter().find(|(_, own)| **own == id);
        named.map_or_else(|| id.to_string(), |(name, _)| name.clone())
    }

    fn face_of(&self, issue: &Issue) -> Option<String> {
        let mut steps = issue.path.split('/').skip(1);
        let (Some("shells"), Some(shell), Some("1"), Some(face)) =
            (steps.next(), steps.next(), steps.next(), steps.next())
        else {
            return None;
        };
        let solid = issue.row.as_deref()?.parse().ok()?;
        let key = (solid, shell.parse().ok()?, face.parse().ok()?);
        self.faces.get(&key).cloned()
    }

    fn rows(
        &mut self,
        d: &Value,
        resource: &dyn Fn(&str) -> std::io::Result<Vec<u8>>,
    ) -> Option<Rows> {
        let Some(d) = d.as_object() else {
            self.wrong("", "a Model description is a JSON object");
            return None;
        };
        if d.get("format").and_then(Value::as_u64) != Some(FORMAT) {
            self.wrong("/format", "this REDA reads format 1");
            return None;
        }
        for field in d.keys() {
            if !TABLES.contains(&field.as_str()) && !FIELDS.contains(&field.as_str()) {
                self.wrong(
                    format!("/{}", step(field)),
                    "a description has no such field",
                );
            }
        }
        match d.get("shape").and_then(Value::as_str).map(str::parse) {
            Some(Ok(shape)) => self.shape = shape,
            _ => {
                self.wrong(
                    "/shape",
                    "the shape's UUID is needed: every other follows from it",
                );
                return None;
            }
        }
        let mut tables: BTreeMap<&str, &Map<String, Value>> = BTreeMap::new();
        let empty = Map::new();
        for table in TABLES {
            let entries = match d.get(table) {
                None => &empty,
                Some(Value::Object(entries)) => entries,
                Some(_) => {
                    self.wrong(format!("/{table}"), "an object of named rows is expected");
                    &empty
                }
            };
            tables.insert(table, entries);
            for (name, row) in entries {
                self.name(table, name, row);
            }
        }
        let resources = self.resources(d.get("resources"), resource);
        let mut rows = Rows::default();
        let geometry = self.geometry(&tables);
        let state = match &tables["configurations"].keys().collect::<Vec<_>>()[..] {
            [only] => Some((*only).clone()),
            _ => None,
        };
        let contacts = self.each(tables["contacts"], "contacts", |names, row, at| {
            names.seats(row, &state, at);
        });
        let configurations = self.each(tables["configurations"], "configurations", |n, row, at| {
            n.set(row, "roots", "occurrences", at);
        });
        let regions = self.each(tables["regions"], "regions", |names, row, at| {
            names.region(row, tables["solids"], at);
        });
        let materials = self.each(tables["materials"], "materials", |names, row, at| {
            for part in ["profile", "height", "texture"] {
                names.known(row, &format!("/{part}/source/evidence"), "evidence", at);
            }
        });
        let evidence = self.each(tables["evidence"], "evidence", |_, _, _| {});
        let variants = self.each(tables["variants"], "variants", |names, row, at| {
            names.set(row, "evidence", "evidence", at);
            for (i, binding) in list(row, "bindings").iter_mut().enumerate() {
                let at = format!("{at}/bindings/{i}");
                names.state(binding, &state, &at);
                names.path(binding, &at);
                names.known(binding, "/region", "regions", &at);
                names.known(binding, "/material", "materials", &at);
            }
            if let Some(bindings) = row.get_mut("bindings").and_then(Value::as_array_mut) {
                // As a package keeps them.
                bindings.sort_by_cached_key(|b| {
                    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
                    let path = b.get("path").and_then(Value::as_array);
                    let path: Vec<String> = path.into_iter().flatten().map(text).collect();
                    (text(&b["state"]), path, text(&b["region"]))
                });
            }
        });
        let mut manifest = json!({
            "id": self.shape,
            "units": "nm",
            "tolerance": d.get("tolerance").cloned().unwrap_or_else(|| 1.into()),
            "required": ["exact1", "layers2", "states1", "texture1"],
            "inputs": d.get("inputs").cloned().unwrap_or(Value::Null),
        });
        if d.get("inputs").is_none() {
            let why = "the SHA-256 of the shape's source.json is needed";
            self.wrong("/inputs", why);
        }
        if !resources.is_empty() {
            let (mut listed, bytes): (Vec<Value>, Vec<Vec<u8>>) = resources.into_iter().unzip();
            listed.sort_by_key(|r| r["hash"].to_string());
            listed.dedup_by_key(|r| r["hash"].to_string());
            manifest["resources"] = listed.into();
            rows.resources = bytes;
        }
        for (document, format, table) in [
            (Document::Package, 2, vec![manifest]),
            (Document::Geometry, 1, geometry),
            (Document::Contacts, 1, contacts),
            (Document::Configurations, 1, configurations),
            (Document::Surfaces, 2, regions),
            (Document::Materials, 2, materials),
            (Document::Evidence, 2, evidence),
        ] {
            rows.documents.insert(document, (format, table));
        }
        rows.variants = variants.into_iter().map(|v| (2, v)).collect();
        Some(rows)
    }

    /// Gives `name` its UUID: its row's own `id`, else the one that follows from the name.
    fn name(&mut self, table: &'static str, name: &str, row: &Value) {
        let at = format!("/{table}/{}", step(name));
        if name.trim().is_empty() || name.trim() != name {
            self.wrong(at, "a name can't be empty, or start or end with a space");
            return;
        }
        let id = match row.get("id") {
            None => self.shape.named(name),
            Some(id) => match id.as_str().map(str::parse) {
                Some(Ok(id)) => id,
                _ => {
                    self.wrong(format!("{at}/id"), "it isn't a UUID");
                    return;
                }
            },
        };
        if let Some(other) = self.tables.insert(name.to_owned(), table) {
            let why = format!("{other} has this name too, and both would get the same UUID");
            self.wrong(at, why);
            return;
        }
        self.ids.insert(name.to_owned(), id);
    }

    /// The UUID of `name`, which must be in `table`.
    fn id_in(&mut self, table: &str, name: &Value, at: String) -> Value {
        let Some(text) = name.as_str() else {
            self.wrong(at, "a name is expected");
            return Value::Null;
        };
        match self.tables.get(text) {
            Some(found) if *found == table => self.ids[text].to_string().into(),
            Some(found) => {
                self.wrong(
                    at,
                    format!("{text:?} is one of the {found}, not of the {table}"),
                );
                Value::Null
            }
            None => {
                let near = (self.tables.iter())
                    .filter(|(_, t)| **t == table)
                    .map(|(name, _)| name.as_str())
                    .take(8)
                    .collect::<Vec<_>>()
                    .join(", ");
                let why = match near.is_empty() {
                    true => format!("there is no {text:?}, and no {table} at all"),
                    false => format!("there is no {text:?} in {table}, which has {near}"),
                };
                self.wrong(at, why);
                Value::Null
            }
        }
    }

    /// Turns the name at `pointer`, when there is one, into its UUID.
    fn known(&mut self, row: &mut Value, pointer: &str, table: &str, at: &str) {
        if let Some(name) = row.pointer_mut(pointer).filter(|n| !n.is_null()) {
            *name = self.id_in(table, &name.clone(), format!("{at}{pointer}"));
        }
    }

    /// Turns a list of names into UUIDs, in the order a package keeps a set in.
    fn set(&mut self, row: &mut Value, field: &str, table: &str, at: &str) {
        self.list(row, field, table, at);
        list(row, field).sort_by_cached_key(Value::to_string);
    }

    fn list(&mut self, row: &mut Value, field: &str, table: &str, at: &str) {
        for (i, name) in list(row, field).iter_mut().enumerate() {
            *name = self.id_in(table, &name.clone(), format!("{at}/{field}/{i}"));
        }
    }

    /// A path of occurrences, from a root down.
    fn path(&mut self, row: &mut Value, at: &str) {
        self.list(row, "path", "occurrences", at);
    }

    /// The configuration a row is for: the only one when it names none.
    fn state(&mut self, row: &mut Value, only: &Option<String>, at: &str) {
        let Some(fields) = row.as_object_mut() else {
            self.wrong(at, "an object is expected");
            return;
        };
        let named = fields.remove("configuration");
        let named = named.or_else(|| only.clone().map(Value::String));
        let id = match named {
            Some(name) => self.id_in("configurations", &name, format!("{at}/configuration")),
            None => {
                self.wrong(
                    at,
                    "with several configurations, `configuration` says which",
                );
                Value::Null
            }
        };
        if let Some(fields) = row.as_object_mut() {
            fields.insert("state".into(), id);
        }
    }

    /// The rows of one table, each with its UUID and its names turned by `change`.
    fn each(
        &mut self,
        table: &Map<String, Value>,
        name_of_table: &str,
        mut change: impl FnMut(&mut Names, &mut Value, &str),
    ) -> Vec<Value> {
        let mut out = Vec::new();
        for (name, row) in table {
            let at = format!("/{name_of_table}/{}", step(name));
            let mut row = row.clone();
            if !row.is_object() {
                self.wrong(at, "an object is expected");
                continue;
            }
            row["id"] = self.ids.get(name).map(Uuid::to_string).into();
            change(self, &mut row, &at);
            self.digests(&mut row, &at);
            out.push(row);
        }
        out
    }

    /// Every `"resource:<name>"` in `value` as that resource's digest.
    fn digests(&mut self, value: &mut Value, at: &str) {
        match value {
            Value::String(text) => {
                if let Some(name) = text.strip_prefix("resource:") {
                    match self.resources.get(name) {
                        Some(digest) => *text = digest.clone(),
                        None => {
                            let why = format!("there is no resource {name:?}");
                            self.wrong(at, why);
                        }
                    }
                }
            }
            Value::Array(items) => {
                for (i, item) in items.iter_mut().enumerate() {
                    self.digests(item, &format!("{at}/{i}"));
                }
            }
            Value::Object(fields) => {
                for (name, field) in fields {
                    self.digests(field, &format!("{at}/{}", step(name)));
                }
            }
            _ => {}
        }
    }

    fn resources(
        &mut self,
        listed: Option<&Value>,
        read: &dyn Fn(&str) -> std::io::Result<Vec<u8>>,
    ) -> Vec<(Value, Vec<u8>)> {
        let mut out = Vec::new();
        if listed.is_some_and(|l| !l.is_object()) {
            self.wrong("/resources", "an object of named rows is expected");
        }
        for (name, row) in listed.and_then(Value::as_object).into_iter().flatten() {
            let at = format!("/resources/{}", step(name));
            let Some(file) = row.get("file").and_then(Value::as_str) else {
                self.wrong(at, "`file` says which file it is");
                continue;
            };
            let bytes = match read(file) {
                Ok(bytes) => bytes,
                Err(e) => {
                    self.wrong(format!("{at}/file"), format!("can't read {file}: {e}"));
                    continue;
                }
            };
            let digest = sha256_hex(&bytes);
            let mut row = row.clone();
            if let Some(fields) = row.as_object_mut() {
                fields.remove("file");
            }
            row["hash"] = digest.clone().into();
            row["bytes"] = bytes.len().into();
            self.known(&mut row, "/evidence", "evidence", &at);
            self.resources.insert(name.clone(), digest);
            out.push((row, bytes));
        }
        out
    }

    fn seats(&mut self, row: &mut Value, state: &Option<String>, at: &str) {
        for (i, seat) in list(row, "seats").iter_mut().enumerate() {
            let at = format!("{at}/seats/{i}");
            self.state(seat, state, &at);
            self.path(seat, &at);
            self.known(seat, "/region", "regions", &at);
        }
        if let Some(seats) = row.get_mut("seats").and_then(Value::as_array_mut) {
            seats.sort_by_cached_key(|s| s.get("state").map(Value::to_string));
        }
    }

    fn geometry(&mut self, tables: &BTreeMap<&str, &Map<String, Value>>) -> Vec<Value> {
        let mut out = Vec::new();
        for (name, row) in tables["solids"] {
            let at = format!("/solids/{}", step(name));
            let mut row = row.clone();
            let kind = row.get("type").and_then(Value::as_str).unwrap_or_default();
            match kind {
                "prism" | "cylinder" => {}
                "roundSweep" => {
                    // The only ones there are.
                    row["frame"] = "normal".into();
                    row["caps"] = "planar".into();
                    if let Some(trace) = row.get_mut("trace").and_then(Value::as_object_mut) {
                        trace.insert("type".into(), "trace".into());
                    }
                    self.known(&mut row, "/trace/support", "supports", &at);
                }
                "traceExtrusion" => self.known(&mut row, "/support", "supports", &at),
                "brep" => {
                    row["unitNm"] = 1_000_000.into();
                    self.faces(name, &mut row, &at);
                }
                other => {
                    let why = format!(
                        "a solid is a prism, a cylinder, a brep, a roundSweep or a \
                         traceExtrusion; REDA can't build {other:?}"
                    );
                    self.wrong(format!("{at}/type"), why);
                    continue;
                }
            }
            row["id"] = self.ids.get(name).map(Uuid::to_string).into();
            out.push(row);
        }
        out.extend(self.each(tables["supports"], "supports", |_, row, _| {
            row["type"] = "support".into();
        }));
        out.extend(self.each(tables["groups"], "groups", |names, row, at| {
            row["type"] = "assembly".into();
            names.set(row, "children", "occurrences", at);
        }));
        out.extend(
            self.each(tables["occurrences"], "occurrences", |names, row, at| {
                let framed = row.get("frame").is_some();
                row["type"] = if framed { "placement" } else { "instance" }.into();
                let Some(fields) = row.as_object_mut() else {
                    return;
                };
                if !framed {
                    fields.entry("nm").or_insert_with(|| json!([0, 0, 0]));
                    fields.entry("turn").or_insert_with(|| 0.into());
                }
                let places = fields.remove("places").unwrap_or(Value::Null);
                let table = match places.as_str().and_then(|p| names.tables.get(p)) {
                    Some(&"groups") => "groups",
                    _ => "solids",
                };
                row["target"] = names.id_in(table, &places, format!("{at}/places"));
            }),
        );
        out
    }

    /// Gives every face of a `brep` the UUID of its name.
    fn faces(&mut self, solid: &str, row: &mut Value, at: &str) {
        let id = self.ids.get(solid).copied().unwrap_or_default();
        let shells = list(row, "shells");
        for (s, shell) in shells.iter_mut().enumerate() {
            let faces = shell.get_mut(1).and_then(Value::as_array_mut);
            for (f, face) in faces.into_iter().flatten().enumerate() {
                let at = format!("{at}/shells/{s}/1/{f}/0");
                let Some(first) = face.get_mut(0) else {
                    self.wrong(at, "a face starts with its name");
                    continue;
                };
                let Some(name) = first.as_str().filter(|n| !n.trim().is_empty()) else {
                    self.wrong(at, "a face needs a name; its place in the list isn't one");
                    continue;
                };
                let full = format!("{solid}/{name}");
                let own = self.shape.named(&full);
                self.faces.insert((id, s, f), name.to_owned());
                *first = own.to_string().into();
                if self.ids.insert(full, own).is_some() {
                    self.wrong(at, "another face of the solid has this name");
                }
            }
        }
    }

    fn region(&mut self, row: &mut Value, solids: &Map<String, Value>, at: &str) {
        let solid = row.get("solid").and_then(Value::as_str).map(str::to_owned);
        self.known(row, "/solid", "solids", at);
        self.known(row, "/material", "materials", at);
        self.known(row, "/anchor", "regions", at);
        self.known(row, "/logo", "evidence", at);
        self.known(row, "/profile/source/evidence", "evidence", at);
        self.known(row, "/band/sequence", "regions", at);
        if let Some(Value::Array(palette)) = row.pointer_mut("/band/palette") {
            for (i, slot) in palette.iter_mut().enumerate() {
                self.known(
                    slot,
                    "/material",
                    "materials",
                    &format!("{at}/band/palette/{i}"),
                );
            }
        }
        let Some(solid) = solid else {
            return;
        };
        let faces = row.as_object_mut().and_then(|r| r.remove("faces"));
        if let Some(faces) = faces {
            let mut pieces = Vec::new();
            for (i, name) in faces.as_array().into_iter().flatten().enumerate() {
                let at = format!("{at}/faces/{i}");
                let face = self.face(&solid, name, at.clone());
                let surface = name
                    .as_str()
                    .and_then(|n| surface_of(solids.get(&solid)?, n));
                match chart(surface) {
                    Some(chart) => pieces.push(json!({"face": face, "loops": [], "chart": chart})),
                    None => self.wrong(at, "REDA has no flat chart for this kind of face"),
                }
            }
            row["scope"] = "partition".into();
            row["pieces"] = pieces.into();
        }
        for pointer in ["/face"].into_iter().map(str::to_owned).chain(
            (0..list(row, "triangles").len())
                .flat_map(|t| (0..3).map(move |c| format!("/triangles/{t}/{c}/face"))),
        ) {
            if let Some(name) = row.pointer(&pointer).cloned() {
                let id = self.face(&solid, &name, format!("{at}{pointer}"));
                if let Some(slot) = row.pointer_mut(&pointer) {
                    *slot = id;
                }
            }
        }
    }

    fn face(&mut self, solid: &str, name: &Value, at: String) -> Value {
        let known = name
            .as_str()
            .and_then(|n| self.ids.get(&format!("{solid}/{n}")));
        match known {
            Some(id) => id.to_string().into(),
            None => {
                self.wrong(at, format!("{solid:?} has no face {name}"));
                Value::Null
            }
        }
    }
}

/// The items of a list field, or none.
fn list<'a>(row: &'a mut Value, field: &str) -> &'a mut [Value] {
    match row.get_mut(field) {
        Some(Value::Array(items)) => items,
        _ => &mut [],
    }
}

/// The surface of the face `name` of a described `brep`.
fn surface_of<'a>(solid: &'a Value, name: &str) -> Option<&'a Value> {
    let shells = solid.get("shells")?.as_array()?;
    (shells.iter().filter_map(|s| s.get(1)?.as_array()))
        .flatten()
        .find(|f| f.get(0).and_then(Value::as_str) == Some(name))?
        .get(2)
}

/// The map from a surface's parameters to nm along it; `None` for one that doesn't unroll
/// at one scale.
fn chart(surface: Option<&Value>) -> Option<Value> {
    let surface = surface?;
    let across = match surface.get(0)?.as_str()? {
        "Plane" => Real::from(1_000_000),
        "CylindricalSurface" => {
            let radius: Real = serde_json::from_value(surface.get(2)?.clone()).ok()?;
            let nm = radius.f64() * 1e6;
            match nm.fract() == 0.0 {
                true => Real::from(nm as i64),
                false => Real::Bits(nm.to_bits()),
            }
        }
        _ => return None,
    };
    Some(json!([across, 0, 0, 0, 1_000_000, 0]))
}
