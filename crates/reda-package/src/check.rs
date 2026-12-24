//! Reading a package and checking it (the design notes and
//! package-v2/README.md). Three stages, each run only when the one before found nothing
//! that refuses the package, so a finding is never the echo of an earlier one:
//!
//! 1. The files on their own: sizes, JSON, formats and capabilities, each row against its
//!    schema, canonical bytes, and identifiers used once.
//! 2. The digests that tie the files together, and the resources.
//! 3. What the rows mean together: `geometry`, `surfaces`, `finishes` (materials and
//!    variants) and `contacts` (with the configurations).

mod contacts;
mod finishes;
mod geometry;
mod surfaces;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use reda_model::Uuid;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::canonical;
use crate::files::{
    Document, MAX_RECORD_BYTES, MAX_RESOURCE_BYTES, MAX_SNAPSHOT_BYTES, PackageFiles,
};
use crate::issue::{Code, Issue};
use crate::package::Package;
use crate::records::{Manifest, Variant};
use crate::resource;
use crate::schema;
use crate::sha256_hex;

/// The deepest JSON may nest.
const MAX_DEPTH: usize = 32;
/// The most JSON values in a package.
const MAX_NODES: usize = 1_000_000;

/// The result of reading a package.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    /// The package, when nothing refuses it.
    pub package: Option<Package>,
    /// Everything found, what refuses it and what couldn't be proved alike.
    pub issues: Vec<Issue>,
    /// The proof of the shape, for [`read_known`] to be given next time; `None` when the
    /// shape is refused.
    pub proof: Option<ShapeProof>,
    /// Whether that proof was known, and not made now.
    pub reused: bool,
}

/// What proving a shape came to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShapeProof {
    /// What it couldn't prove. Nothing that refuses the shape.
    pub open: Vec<Issue>,
    /// Each solid that was proved sound and has no closed form of its own, and how.
    pub solids: BTreeMap<Uuid, ProvedBy>,
}

/// Which of the two ways proved a solid, and so measures it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProvedBy {
    /// In closed form.
    Closed,
    /// By cells, as any shape can be.
    Cells,
}

/// A proof that an earlier read by this same checker gave.
#[derive(Clone, Debug, Default)]
pub struct Known {
    pub proof: ShapeProof,
    /// Whether the package gets its proven solids back, to be measured and drawn. They are
    /// worked out from its rows, which takes far less than proving them. Without them
    /// [`Package::is_proven`] says no.
    pub solids: bool,
}

impl Reading {
    /// It with the package's solids that run into each other among the issues, by UUID.
    /// Reading doesn't look for them, as that would slow the loading of every board.
    pub fn with_overlaps(mut self) -> Reading {
        if let Some(package) = &self.package {
            let found = package.overlap_issues(&|id| id.to_string());
            self.issues.extend(found);
        }
        self
    }

    /// The findings that refuse the package.
    pub fn refusals(&self) -> impl Iterator<Item = &Issue> {
        self.issues.iter().filter(|i| i.refuses())
    }
}

/// Reads and checks the package in `folder`.
pub fn read_dir(folder: &Path) -> Reading {
    let (files, unread) = PackageFiles::from_dir(folder);
    if !unread.is_empty() {
        return Reading {
            issues: unread,
            ..Reading::default()
        };
    }
    read(files)
}

/// Reads and checks a package.
pub fn read(files: PackageFiles) -> Reading {
    read_known(files, &|_| None)
}

/// Reads and checks a package, but doesn't prove again a shape that is `known`: for the
/// digest of its `package.json`, the [`proof`](Reading::proof) an earlier read by this same
/// checker gave. Every file is still read whole and held against its digest, and the
/// materials and variants are checked. A proof that doesn't fit the package's rows is no
/// proof, and the shape is proved again.
pub fn read_known(files: PackageFiles, known: &dyn Fn(&str) -> Option<Known>) -> Reading {
    let mut issues = Vec::new();
    match stages(files, &mut issues, known).filter(|_| !refused(&issues)) {
        Some((package, proof, reused)) => Reading {
            package: Some(package),
            issues,
            proof: Some(proof),
            reused,
        },
        None => Reading {
            issues,
            ..Reading::default()
        },
    }
}

fn refused(issues: &[Issue]) -> bool {
    issues.iter().any(Issue::refuses)
}

/// The package, the proof of its shape, and whether that was known.
fn stages(
    files: PackageFiles,
    issues: &mut Vec<Issue>,
    known: &dyn Fn(&str) -> Option<Known>,
) -> Option<(Package, ShapeProof, bool)> {
    let parsed = parse(&files, issues)?;
    let mut package = decode(files, parsed, issues)?;
    digests(&package, issues);
    let pictures = resources(&package, issues);
    if refused(issues) {
        return None;
    }
    let unswept = package.work_out_sweeps();
    let known = known(&package.revision).and_then(|known| {
        // A proof never lets a refused shape through.
        let sound = !refused(&known.proof.open);
        let solids = match known.solids {
            true => geometry::solids_again(&package, &known.proof.solids)?,
            false => BTreeMap::new(),
        };
        sound.then_some((known.proof, solids))
    });
    let reused = known.is_some();
    let mut proof = match known {
        Some((proof, solids)) => {
            package.proven = solids;
            proof
        }
        None => {
            let mut open = Vec::new();
            package.proven = geometry::check(&package, unswept, &mut open);
            if !refused(&open) {
                surfaces::check(&package, &mut open);
                contacts::check(&package, &mut open);
            }
            let solids = package.proven.iter().map(|(id, s)| (*id, s.proved_by()));
            ShapeProof {
                solids: solids.collect(),
                open,
            }
        }
    };
    issues.extend(proof.open.iter().cloned());
    if refused(&proof.open) {
        return None;
    }
    proof.open.shrink_to_fit();
    finishes::check(&package, &pictures, issues);
    Some((package, proof, reused))
}

/// A Document's format and rows.
struct Rows {
    file: String,
    document: Document,
    format: i64,
    rows: Vec<Value>,
}

impl Rows {
    fn issue(&self, code: Code, message: impl Into<String>) -> Issue {
        Issue::new(code, self.file.clone(), message)
    }
}

/// Every file parsed, its rows matching their schema and its bytes canonical; `None` with
/// the reasons when any isn't.
fn parse(files: &PackageFiles, issues: &mut Vec<Issue>) -> Option<Vec<Rows>> {
    let mut shape = 0;
    let mut nodes = 0;
    let mut sources: Vec<(Document, String, &[u8])> = Vec::new();
    for document in Document::SHAPE {
        match files.documents.get(&document) {
            Some(bytes) => {
                shape += bytes.len();
                sources.push((document, document.file_name().to_owned(), bytes));
            }
            None => {
                let name = document.file_name();
                issues.push(Issue::new(
                    Code::FileMissing,
                    name,
                    format!("{name} is missing"),
                ));
            }
        }
    }
    if shape > MAX_RECORD_BYTES {
        let why = "the seven Documents are over 16 MiB together";
        issues.push(Issue::new(
            Code::BudgetBytes,
            Document::Package.file_name(),
            why,
        ));
        return None;
    }
    for (id, bytes) in &files.variants {
        let file = format!("variants/{id}.json");
        if bytes.len() > MAX_RECORD_BYTES {
            issues.push(Issue::new(
                Code::BudgetBytes,
                file,
                "the variant is over 16 MiB",
            ));
            continue;
        }
        sources.push((Document::Variants, file, bytes));
    }
    let mut out = Vec::new();
    for (document, file, bytes) in sources {
        let (depth, count) = measure(bytes);
        nodes += count;
        if depth > MAX_DEPTH {
            issues.push(Issue::new(
                Code::BudgetDepth,
                file,
                "it nests more than 32 deep",
            ));
        } else if nodes > MAX_NODES {
            issues.push(Issue::new(
                Code::BudgetNodes,
                file,
                "the package has over a million values",
            ));
            return None;
        } else {
            out.extend(rows(document, file, bytes, issues));
        }
    }
    if refused(issues) || !formats_agree(&out, issues) {
        return None;
    }
    for rows in &out {
        check_rows(rows, issues);
    }
    if refused(issues) {
        return None;
    }
    for (rows, bytes) in out
        .iter()
        .zip(files.documents.values().chain(files.variants.values()))
    {
        check_bytes(rows, bytes, issues);
    }
    if refused(issues) {
        return None;
    }
    unique_ids(&out, issues);
    (!refused(issues)).then_some(out)
}

/// How deep JSON text nests and roughly how many values it has, without building any.
fn measure(bytes: &[u8]) -> (usize, usize) {
    let (mut depth, mut deepest, mut count) = (0usize, 0, 1);
    let (mut text, mut escaped) = (false, false);
    for b in bytes {
        if text {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => text = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => text = true,
            b'{' | b'[' => {
                depth += 1;
                deepest = deepest.max(depth);
                count += 1;
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            b',' => count += 1,
            _ => {}
        }
    }
    (deepest, count)
}

/// The format and rows of one file. An unknown format or capability is told apart from
/// damage here, before any schema is applied.
fn rows(document: Document, file: String, bytes: &[u8], issues: &mut Vec<Issue>) -> Option<Rows> {
    let mut fail = |code, path: &str, why: String| {
        issues.push(Issue::new(code, file.clone(), why).path(path));
        None
    };
    let value: Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(e) => return fail(Code::JsonSyntax, "", e.to_string()),
    };
    let Value::Object(mut object) = value else {
        return fail(Code::StructureType, "", "must be an object".into());
    };
    let Some(format) = object.get("format") else {
        return fail(Code::StructureMissing, "", "`format` is missing".into());
    };
    let Some(format) = format.as_i64().filter(|f| *f >= 1) else {
        return fail(
            Code::StructureType,
            "/format",
            "must be a positive integer".into(),
        );
    };
    if schema::table(document, format).is_none() {
        let newest = (1..=2)
            .rfind(|f| schema::table(document, *f).is_some())
            .unwrap_or(1);
        let why = format!("is format {format}; this version of REDA reads up to {newest}");
        return fail(Code::FormatUnsupported, "/format", why);
    }
    let table = document.table();
    let rows = match object.remove(table) {
        Some(Value::Array(rows)) => rows,
        Some(_) => {
            return fail(
                Code::StructureType,
                &format!("/{table}"),
                "must be a list".into(),
            );
        }
        None => return fail(Code::StructureMissing, "", format!("`{table}` is missing")),
    };
    if let Some(name) = object.keys().find(|k| *k != "format") {
        return fail(
            Code::StructureUnknown,
            "",
            format!("`{name:.64}` is not a field here"),
        );
    }
    Some(Rows {
        file,
        document,
        format,
        rows,
    })
}

/// Whether the Documents' formats belong together and every capability is known.
fn formats_agree(all: &[Rows], issues: &mut Vec<Issue>) -> bool {
    let format = |document| {
        all.iter()
            .find(|r| r.document == document)
            .map_or(0, |r| r.format)
    };
    let package = format(Document::Package);
    let evidence = format(Document::Evidence);
    for rows in all {
        let fits = match rows.document {
            Document::Surfaces | Document::Materials => rows.format == package,
            // A package 2 may keep the evidence and variants of the package 1 it was.
            Document::Evidence => rows.format <= package,
            Document::Variants => rows.format == evidence,
            _ => true,
        };
        if !fits {
            let (name, beside) = match rows.document {
                Document::Variants => ("variants", format!("evidence {evidence}")),
                other => (other.table(), format!("package {package}")),
            };
            let why = format!("{name} {} doesn't go with {beside}", rows.format);
            issues.push(rows.issue(Code::FormatMixed, why).path("/format"));
        }
    }
    let wanted: &[&str] = match package {
        1 => &["exact1", "layers1", "states1"],
        _ => &["exact1", "layers2", "states1", "texture1"],
    };
    if let Some(rows) = all.iter().find(|r| r.document == Document::Package) {
        for row in &rows.rows {
            for (i, name) in row["required"].as_array().into_iter().flatten().enumerate() {
                let Some(name) = name.as_str().filter(|n| !wanted.contains(n)) else {
                    continue;
                };
                let why = format!("this version of REDA doesn't know the capability `{name:.64}`");
                let id = row["id"].as_str().unwrap_or_default();
                let issue = rows.issue(Code::CapabilityUnsupported, why);
                issues.push(issue.row(id).path(format!("/required/{i}")));
            }
            let listed = row["required"].as_array().map_or(0, Vec::len);
            let same = listed == wanted.len()
                && wanted
                    .iter()
                    .enumerate()
                    .all(|(i, name)| row["required"][i] == *name);
            if !same && !refused(issues) {
                let why = format!("must be {}", wanted.join(", "));
                let id = row["id"].as_str().unwrap_or_default();
                issues.push(
                    rows.issue(Code::StructureValue, why)
                        .row(id)
                        .path("/required"),
                );
            }
        }
    }
    !refused(issues)
}

/// Each row against its schema.
fn check_rows(rows: &Rows, issues: &mut Vec<Issue>) {
    let table = schema::table(rows.document, rows.format).expect("the format was checked");
    if rows.rows.len() < table.min || rows.rows.len() > table.max {
        let why = format!(
            "has {} rows, not {} to {}",
            rows.rows.len(),
            table.min,
            table.max
        );
        let path = format!("/{}", rows.document.table());
        issues.push(rows.issue(Code::StructureLength, why).path(path));
    }
    for (i, row) in rows.rows.iter().enumerate() {
        for (code, path, why) in table.check(row) {
            let issue = rows.issue(code, why);
            issues.push(match row["id"].as_str() {
                Some(id) => issue
                    .row(id.chars().take(64).collect::<String>())
                    .path(path),
                None => issue.path(format!("/{}/{i}{path}", rows.document.table())),
            });
        }
    }
}

/// The rows in order and the bytes the canonical ones.
fn check_bytes(rows: &Rows, bytes: &[u8], issues: &mut Vec<Issue>) {
    let out_of_order = (rows.rows.windows(2)).find(|w| w[0]["id"].as_str() > w[1]["id"].as_str());
    if let Some(pair) = out_of_order {
        let id = pair[1]["id"].as_str().unwrap_or_default();
        issues.push(
            rows.issue(Code::JsonOrder, "the rows are not sorted by UUID")
                .row(id),
        );
        return;
    }
    let canonical = canonical::lines(rows.document, rows.format, &rows.rows);
    if canonical != bytes {
        // Each row is on a line of its own, after the line that opens the table.
        let line = (canonical
            .split(|b| *b == b'\n')
            .zip(bytes.split(|b| *b == b'\n')))
        .position(|(a, b)| a != b)
        .unwrap_or(0);
        let why = format!(
            "its bytes are not the canonical ones from line {} on",
            line + 1
        );
        issues.push(rows.issue(Code::JsonNotCanonical, why));
    }
}

/// No UUID names two things. Variants are separate records, so two may not share one
/// with the shape or each other either.
fn unique_ids(all: &[Rows], issues: &mut Vec<Issue>) {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for rows in all {
        for row in &rows.rows {
            let id = row["id"].as_str().unwrap_or_default();
            if !seen.insert(id) {
                issues.push(
                    rows.issue(Code::IdDuplicate, "another row has this UUID")
                        .row(id),
                );
            }
        }
    }
    let shells = (all.iter().filter(|r| r.document == Document::Geometry))
        .flat_map(|r| r.rows.iter().map(move |row| (r, row)));
    for (rows, row) in shells {
        for (s, shell) in row["shells"].as_array().into_iter().flatten().enumerate() {
            for (f, face) in shell[1].as_array().into_iter().flatten().enumerate() {
                let id = face[0].as_str().unwrap_or_default();
                if !seen.insert(id) {
                    let issue =
                        rows.issue(Code::IdDuplicate, "something else has this face's UUID");
                    let row = row["id"].as_str().unwrap_or_default();
                    issues.push(issue.row(row).path(format!("/shells/{s}/1/{f}/0")));
                }
            }
        }
    }
}

/// The rows as typed records.
fn decode(files: PackageFiles, all: Vec<Rows>, issues: &mut Vec<Issue>) -> Option<Package> {
    let mut tables: BTreeMap<Document, Rows> = BTreeMap::new();
    let mut variants = Vec::new();
    for rows in all {
        match rows.document {
            Document::Variants => variants.push(rows),
            document => {
                tables.insert(document, rows);
            }
        }
    }
    let format = |document| tables.get(&document).map_or(0, |r| r.format as u8);
    let (package, evidence) = (format(Document::Package), format(Document::Evidence));
    let mut typed_variants = BTreeMap::new();
    let mut variant_digests = BTreeMap::new();
    for rows in variants {
        let file = rows.file.clone();
        let named = file
            .trim_start_matches("variants/")
            .trim_end_matches(".json")
            .to_owned();
        for (id, variant) in typed::<Variant>(rows, issues) {
            if id.to_string() != named {
                let why = "the file is named for another UUID than its row's";
                issues.push(Issue::new(Code::FileUnexpected, file.clone(), why).row(id));
            }
            let bytes = &files.variants[&named];
            variant_digests.insert(id, sha256_hex(bytes));
            typed_variants.insert(id, variant);
        }
    }
    let mut table = |document| tables.remove(&document).expect("every Document was parsed");
    let manifests = typed::<Manifest>(table(Document::Package), issues);
    let package = Package {
        format: package,
        evidence_format: evidence,
        geometry: typed(table(Document::Geometry), issues),
        contacts: typed(table(Document::Contacts), issues),
        configurations: typed(table(Document::Configurations), issues),
        surfaces: typed(table(Document::Surfaces), issues),
        materials: typed(table(Document::Materials), issues),
        evidence: typed(table(Document::Evidence), issues),
        manifest: manifests.into_values().next()?,
        revision: sha256_hex(&files.documents[&Document::Package]),
        variants: typed_variants,
        variant_digests,
        files,
        proven: BTreeMap::new(),
        swept: BTreeMap::new(),
    };
    (!refused(issues)).then_some(package)
}

fn typed<T: DeserializeOwned>(rows: Rows, issues: &mut Vec<Issue>) -> BTreeMap<Uuid, T> {
    let mut out = BTreeMap::new();
    for row in rows.rows {
        let id = row["id"].as_str().unwrap_or_default().to_owned();
        match (id.parse::<Uuid>(), serde_json::from_value::<T>(row)) {
            (Ok(uuid), Ok(value)) => {
                out.insert(uuid, value);
            }
            // The schemas and the types say the same, so this is a fault in REDA; it
            // still must not let the row pass.
            (_, result) => {
                let why = result
                    .err()
                    .map_or("isn't a UUID".into(), |e| e.to_string());
                let issue = Issue::new(Code::StructureType, rows.file.clone(), why);
                issues.push(issue.row(id));
            }
        }
    }
    out
}

/// The digests of the Documents, and what each variant is pinned to.
fn digests(p: &Package, issues: &mut Vec<Issue>) {
    let manifest = Document::Package.file_name();
    for document in Document::SHAPE.into_iter().skip(1) {
        let digest = sha256_hex(&p.files.documents[&document]);
        if p.manifest.files.get(document.table()) != Some(&digest) {
            let why = format!("{} has the digest {digest}", document.file_name());
            let issue = Issue::new(Code::DigestMismatch, manifest, why).row(p.manifest.id);
            issues.push(issue.path(format!("/files/{}", document.table())));
        }
    }
    if p.manifest.tolerance > 1000 {
        let issue = Issue::new(
            Code::PackageTolerance,
            manifest,
            "the tolerance is over 1,000 nm",
        );
        issues.push(issue.row(p.manifest.id).path("/tolerance"));
    }
    for (id, v) in &p.variants {
        let issue = |code, why: String, path| {
            Issue::new(code, format!("variants/{id}.json"), why)
                .row(id)
                .path(path)
        };
        if v.shape != p.manifest.id {
            let why = format!("it is made for the shape {}", v.shape);
            issues.push(issue(Code::VariantShape, why, "/shape"));
        } else if v.revision != p.revision {
            let why = format!("it is made for another revision than {}", p.revision);
            issues.push(issue(Code::VariantRevision, why, "/revision"));
        }
    }
}

/// What a resource turned out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Content {
    Picture(resource::Picture),
    Recipe,
}

/// Every resource there, listed, whole and well-formed.
fn resources(p: &Package, issues: &mut Vec<Issue>) -> BTreeMap<String, Content> {
    let manifest = Document::Package.file_name();
    let mut out = BTreeMap::new();
    let mut total = 0;
    let mut last: Option<&str> = None;
    for (i, listed) in p.manifest.resources.iter().enumerate() {
        let path = format!("/resources/{i}");
        let at_row = |code, why: String| {
            Issue::new(code, manifest, why)
                .row(p.manifest.id)
                .path(path.clone())
        };
        if last.is_some_and(|l| l >= listed.hash.as_str()) {
            issues.push(at_row(
                Code::JsonOrder,
                "the resources are not sorted, or repeat".into(),
            ));
        }
        last = Some(&listed.hash);
        if !p.evidence.contains_key(&listed.evidence) {
            let why = format!("there is no evidence {}", listed.evidence);
            issues.push(at_row(Code::ReferenceMissing, why));
        }
        let file = format!("resources/{}", listed.hash);
        let mut fail = |code, path: String, why: String| {
            issues.push(Issue::new(code, file.clone(), why).path(path));
        };
        let Some(bytes) = p.files.resources.get(&listed.hash) else {
            fail(
                Code::ResourceMissing,
                String::new(),
                "the resource is missing".into(),
            );
            continue;
        };
        total += bytes.len();
        if bytes.len() > MAX_RESOURCE_BYTES || total > MAX_SNAPSHOT_BYTES {
            let why = "a resource is over 64 MiB, or all of them over 256 MiB";
            fail(Code::BudgetBytes, String::new(), why.into());
            continue;
        }
        let digest = sha256_hex(bytes);
        if digest != listed.hash || bytes.len() as u64 != listed.bytes {
            let why = format!("it has {} bytes and the digest {digest}", bytes.len());
            fail(Code::DigestMismatch, String::new(), why);
            continue;
        }
        match listed.mime.as_str() {
            resource::PNG => match resource::png(bytes) {
                Ok(picture) => {
                    out.insert(listed.hash.clone(), Content::Picture(picture));
                }
                Err(why) => fail(Code::ResourceMalformed, String::new(), why),
            },
            resource::RECIPE if p.format >= 2 => {
                if measure(bytes).0 > MAX_DEPTH {
                    fail(
                        Code::BudgetDepth,
                        String::new(),
                        "it nests more than 32 deep".into(),
                    );
                    continue;
                }
                match serde_json::from_slice(bytes) {
                    Ok(value) => {
                        let faults = resource::recipe(bytes, &value);
                        if faults.is_empty() {
                            out.insert(listed.hash.clone(), Content::Recipe);
                        }
                        faults
                            .into_iter()
                            .for_each(|(code, path, why)| fail(code, path, why));
                    }
                    Err(e) => fail(Code::JsonSyntax, String::new(), e.to_string()),
                }
            }
            mime => {
                let why = format!("this version of REDA doesn't read `{mime:.64}` here");
                fail(Code::ResourceMedia, String::new(), why);
            }
        }
    }
    for digest in p.files.resources.keys() {
        if !p.manifest.resources.iter().any(|r| r.hash == *digest) {
            let why = "package.json doesn't list this resource";
            issues.push(Issue::new(
                Code::ResourceUnlisted,
                format!("resources/{digest}"),
                why,
            ));
        }
    }
    out
}

/// Findings about the rows of one Document.
struct Finder<'a> {
    file: String,
    issues: &'a mut Vec<Issue>,
}

impl<'a> Finder<'a> {
    fn new(document: Document, issues: &'a mut Vec<Issue>) -> Finder<'a> {
        Finder {
            file: document.file_name().to_owned(),
            issues,
        }
    }

    fn add(&mut self, code: Code, row: Uuid, path: impl Into<String>, why: impl Into<String>) {
        self.issues
            .push(Issue::new(code, self.file.clone(), why).row(row).path(path));
    }
}
