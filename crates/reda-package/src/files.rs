//! The files of a package:
//! seven Documents, one record per variant, and resources named by their digest. Reading
//! them from a folder is all the disk access there is; no Library, network or generated
//! STEP is ever needed.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;

use reda_model::{Uuid, is_digest};
use serde_json::Value;

use crate::canonical;
use crate::issue::{Code, Issue};
use crate::sha256_hex;

/// The largest record: the seven Documents together, or one variant.
pub const MAX_RECORD_BYTES: usize = 16 << 20;
/// The largest resource.
pub const MAX_RESOURCE_BYTES: usize = 64 << 20;
/// The largest a package's resources can be together.
pub const MAX_SNAPSHOT_BYTES: usize = 256 << 20;

/// One kind of JSON Document in a package.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Document {
    Package,
    Geometry,
    Contacts,
    Configurations,
    Surfaces,
    Materials,
    Evidence,
    /// One Part variant's record, a file of its own per variant.
    Variants,
}

impl Document {
    /// The seven Documents of a shape, in frame order.
    pub const SHAPE: [Document; 7] = [
        Document::Package,
        Document::Geometry,
        Document::Contacts,
        Document::Configurations,
        Document::Surfaces,
        Document::Materials,
        Document::Evidence,
    ];

    /// The key its rows are under.
    pub fn table(self) -> &'static str {
        match self {
            Document::Package => "package",
            Document::Geometry => "geometry",
            Document::Contacts => "contacts",
            Document::Configurations => "configurations",
            Document::Surfaces => "surfaces",
            Document::Materials => "materials",
            Document::Evidence => "evidence",
            Document::Variants => "variants",
        }
    }

    /// Its file in the package's folder, and its schema's name.
    pub fn file_name(self) -> &'static str {
        match self {
            Document::Package => "package.json",
            Document::Geometry => "geometry.json",
            Document::Contacts => "contacts.json",
            Document::Configurations => "configurations.json",
            Document::Surfaces => "surfaces.json",
            Document::Materials => "materials.json",
            Document::Evidence => "evidence.json",
            Document::Variants => "variants.json",
        }
    }
}

/// The bytes of a package.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackageFiles {
    /// The seven Documents.
    pub documents: BTreeMap<Document, Vec<u8>>,
    /// Each variant's record, by the UUID its file is named for.
    pub variants: BTreeMap<String, Vec<u8>>,
    /// Each resource's original bytes, by the digest its file is named for.
    pub resources: BTreeMap<String, Vec<u8>>,
}

impl PackageFiles {
    /// The files of the package in `folder`, and what couldn't be read of them. Files
    /// the format doesn't name beside the Documents, such as notes, are left alone.
    pub fn from_dir(folder: &Path) -> (PackageFiles, Vec<Issue>) {
        let mut files = PackageFiles::default();
        let mut issues = Vec::new();
        for document in Document::SHAPE {
            let name = document.file_name();
            match read_limited(&folder.join(name), MAX_RECORD_BYTES) {
                Ok(bytes) => {
                    files.documents.insert(document, bytes);
                }
                // The check reports a missing Document.
                Err(None) => {}
                Err(Some(issue)) => issues.push(issue_at(issue, name)),
            }
        }
        for (name, path) in list(&folder.join("variants"), "variants", &mut issues) {
            let file = format!("variants/{name}");
            let Some(id) = name.strip_suffix(".json") else {
                issues.push(unexpected(&file, "a variant is `<uuid>.json`"));
                continue;
            };
            match read_limited(&path, MAX_RECORD_BYTES) {
                Ok(bytes) => {
                    files.variants.insert(id.to_owned(), bytes);
                }
                Err(issue) => issues.push(issue_at(issue.unwrap_or_else(gone), &file)),
            }
        }
        let mut total = 0;
        for (name, path) in list(&folder.join("resources"), "resources", &mut issues) {
            let file = format!("resources/{name}");
            let digest = name.strip_suffix(".json").unwrap_or(&name);
            if !is_digest(digest) {
                let message = "a resource is named by its SHA-256 in lowercase";
                issues.push(unexpected(&file, message));
                continue;
            }
            // A resource wrapped for Git is a third larger than its original.
            match read_limited(&path, MAX_RESOURCE_BYTES / 3 * 4 + 1024) {
                Ok(bytes) => {
                    total += bytes.len();
                    if total > MAX_SNAPSHOT_BYTES / 3 * 4 {
                        let message = "the resources are over 256 MiB together";
                        issues.push(Issue::new(Code::BudgetBytes, file, message));
                        break;
                    }
                    let bytes = original(digest, bytes);
                    files.resources.insert(digest.to_owned(), bytes);
                }
                Err(issue) => issues.push(issue_at(issue.unwrap_or_else(gone), &file)),
            }
        }
        (files, issues)
    }
}

/// Something a stored package needs that isn't there, or isn't what its name says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lost {
    /// No one has the record with this digest.
    Missing(String),
    /// The record with this digest is there and is not JSON a package is made of.
    Damaged(String),
}

impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Lost::Missing(digest) => write!(f, "its record {digest} is missing"),
            Lost::Damaged(digest) => write!(f, "its record {digest} is damaged"),
        }
    }
}

/// How Projects keep a package: each of its files by its digest.
impl PackageFiles {
    /// Each file as its digest and original bytes, the ones both a Document and a resource
    /// hold once.
    pub fn records(&self) -> BTreeMap<String, &[u8]> {
        (self.documents.values())
            .chain(self.variants.values())
            .chain(self.resources.values())
            .map(|bytes| (sha256_hex(bytes), &bytes[..]))
            .collect()
    }

    /// The package whose `package.json` has the digest `pin`, with the variants `variants`
    /// names by UUID and digest, its records taken from `record`. The content isn't
    /// checked beyond the digests; [`crate::read`] does that.
    pub fn of_records<B: AsRef<[u8]>>(
        pin: &str,
        variants: &[(String, String)],
        record: &dyn Fn(&str) -> Option<B>,
    ) -> Result<PackageFiles, Lost> {
        let get = |digest: &str| {
            let bytes = record(digest).ok_or_else(|| Lost::Missing(digest.to_owned()))?;
            match sha256_hex(bytes.as_ref()) == digest {
                true => Ok(bytes.as_ref().to_vec()),
                false => Err(Lost::Damaged(digest.to_owned())),
            }
        };
        let mut files = PackageFiles::default();
        let manifest = get(pin)?;
        let damaged = || Lost::Damaged(pin.to_owned());
        let value: Value = serde_json::from_slice(&manifest).map_err(|_| damaged())?;
        let row = &value["package"][0];
        for document in Document::SHAPE {
            if document != Document::Package {
                let digest = (row["files"][document.table()].as_str()).ok_or_else(damaged)?;
                files.documents.insert(document, get(digest)?);
            }
        }
        for resource in row["resources"].as_array().into_iter().flatten() {
            let digest = resource["hash"].as_str().ok_or_else(damaged)?;
            files.resources.insert(digest.to_owned(), get(digest)?);
        }
        files.documents.insert(Document::Package, manifest);
        for (id, digest) in variants {
            files.variants.insert(id.clone(), get(digest)?);
        }
        Ok(files)
    }
}

/// The digests of the other records a `package.json` names: the six Documents and its
/// resources. None for bytes that are no `package.json`.
pub fn records_named_by(manifest: &[u8]) -> Vec<String> {
    let value: Value = serde_json::from_slice(manifest).unwrap_or_default();
    let row = &value["package"][0];
    let documents = row["files"]
        .as_object()
        .into_iter()
        .flat_map(|f| f.values());
    let resources = (row["resources"].as_array().into_iter().flatten()).map(|r| &r["hash"]);
    (documents.chain(resources))
        .filter_map(|digest| digest.as_str())
        .filter(|digest| is_digest(digest))
        .map(str::to_owned)
        .collect()
}

fn unexpected(file: &str, message: &str) -> Issue {
    Issue::new(Code::FileUnexpected, file, message)
}

fn gone() -> (Code, String) {
    (Code::FileUnreadable, "it is gone".into())
}

fn issue_at((code, message): (Code, String), file: &str) -> Issue {
    Issue::new(code, file, message)
}

/// The files in `folder` by name; none when there is no such folder.
fn list(
    folder: &Path,
    name: &str,
    issues: &mut Vec<Issue>,
) -> BTreeMap<String, std::path::PathBuf> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return BTreeMap::new(),
        Err(e) => {
            issues.push(Issue::new(Code::FileUnreadable, name, e.to_string()));
            return BTreeMap::new();
        }
    };
    (entries.filter_map(Result::ok))
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect()
}

/// The bytes of a file of at most `limit` bytes; `Err(None)` when there is none.
fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>, Option<(Code, String)>> {
    let unreadable = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => None,
        _ => Some((Code::FileUnreadable, e.to_string())),
    };
    let file = std::fs::File::open(path).map_err(unreadable)?;
    let mut bytes = Vec::new();
    (file.take(limit as u64 + 1).read_to_end(&mut bytes)).map_err(unreadable)?;
    match bytes.len() > limit {
        true => Err(Some((
            Code::BudgetBytes,
            format!("it is over {limit} bytes"),
        ))),
        false => Ok(bytes),
    }
}

/// The original of a resource: its own bytes, or, for one wrapped as a JSON Document for
/// Git and Projects, what its `data` holds. Bytes that are neither come back
/// as they are, and fail the digest check.
pub fn original(digest: &str, bytes: Vec<u8>) -> Vec<u8> {
    if bytes.first() != Some(&b'{') || sha256_hex(&bytes) == digest {
        return bytes;
    }
    let data = serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| {
        let original = from_base64(v["data"].as_str()?)?;
        (wrap(&original) == bytes).then_some(original)
    });
    data.unwrap_or(bytes)
}

/// A binary resource as the canonical JSON Document Git and Projects keep it in.
pub fn wrap(original: &[u8]) -> Vec<u8> {
    format!("{{\"data\":\"{}\",\"format\":1}}\n", to_base64(original)).into_bytes()
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `bytes` as Base64 text, with its padding.
pub fn to_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (0..3).fold(0u32, |n, i| {
            n << 8 | u32::from(chunk.get(i).copied().unwrap_or(0))
        });
        for i in 0..4 {
            out.push(match i <= chunk.len() {
                true => char::from(BASE64[(n >> (18 - 6 * i) & 63) as usize]),
                false => '=',
            });
        }
    }
    out
}

/// The bytes of a Base64 text; `None` when it is none.
pub fn from_base64(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let body = text.trim_end_matches('=');
    if text.len() - body.len() > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(body.len() / 4 * 3 + 2);
    for chunk in body.as_bytes().chunks(4) {
        let mut n = 0u32;
        for i in 0..4 {
            let digit = match chunk.get(i) {
                Some(b) => BASE64.iter().position(|d| d == b)? as u32,
                None => 0,
            };
            n = n << 6 | digit;
        }
        out.extend((0..chunk.len() - 1).map(|i| (n >> (16 - 8 * i)) as u8));
    }
    Some(out)
}

/// Builds the files of a package from its rows: every Document in canonical bytes, the
/// manifest naming the others' digests, and each variant pinned to the manifest. The
/// rows' content isn't checked; [`crate::read`] does that.
#[derive(Clone, Debug, Default)]
pub struct Rows {
    /// Each Document's format and rows; the manifest's `files` is filled in here.
    pub documents: BTreeMap<Document, (u8, Vec<Value>)>,
    /// Each variant's format and row; its `shape` and `revision` are filled in here.
    pub variants: Vec<(u8, Value)>,
    /// The original bytes of each resource.
    pub resources: Vec<Vec<u8>>,
}

impl Rows {
    pub fn seal(&self) -> PackageFiles {
        let mut files = PackageFiles::default();
        let mut digests = serde_json::Map::new();
        for (document, (format, rows)) in &self.documents {
            if *document != Document::Package {
                let bytes = canonical::document(*document, *format, rows);
                digests.insert(document.table().into(), sha256_hex(&bytes).into());
                files.documents.insert(*document, bytes);
            }
        }
        let mut shape = Value::Null;
        if let Some((format, rows)) = self.documents.get(&Document::Package) {
            let mut rows = rows.clone();
            if let Some(row) = rows.first_mut() {
                row["files"] = Value::Object(digests);
                shape = row["id"].clone();
            }
            let bytes = canonical::document(Document::Package, *format, &rows);
            files.documents.insert(Document::Package, bytes);
        }
        let revision = (files.documents.get(&Document::Package)).map(|b| sha256_hex(b));
        for (format, row) in &self.variants {
            let mut row = row.clone();
            row["shape"] = shape.clone();
            row["revision"] = revision.clone().into();
            let id = row["id"].as_str().unwrap_or_default().to_owned();
            let bytes = canonical::document(Document::Variants, *format, &[row]);
            files.variants.insert(id, bytes);
        }
        for bytes in &self.resources {
            files.resources.insert(sha256_hex(bytes), bytes.clone());
        }
        files
    }
}

impl PackageFiles {
    /// Whether the format names the file `path` in a package's folder. Any other is someone's
    /// own, such as notes.
    pub fn names(path: &str) -> bool {
        let stem = |file: &str| file.strip_suffix(".json").unwrap_or(file).to_owned();
        match path.split_once('/') {
            None => Document::SHAPE.iter().any(|d| d.file_name() == path),
            Some(("variants", file)) => {
                file.ends_with(".json") && stem(file).parse::<Uuid>().is_ok()
            }
            Some(("resources", file)) => is_digest(&stem(file)),
            Some(_) => false,
        }
    }

    /// Writes the package into `folder`, making it when it isn't there: PNGs wrapped for
    /// Git when `wrapped`, recipes as they are.
    pub fn write_to(&self, folder: &Path, wrapped: bool) -> std::io::Result<()> {
        std::fs::create_dir_all(folder)?;
        for (document, bytes) in &self.documents {
            std::fs::write(folder.join(document.file_name()), bytes)?;
        }
        if !self.variants.is_empty() {
            std::fs::create_dir_all(folder.join("variants"))?;
        }
        for (id, bytes) in &self.variants {
            std::fs::write(folder.join("variants").join(format!("{id}.json")), bytes)?;
        }
        if !self.resources.is_empty() {
            std::fs::create_dir_all(folder.join("resources"))?;
        }
        for (digest, bytes) in &self.resources {
            let path = folder.join("resources").join(digest);
            match wrapped && bytes.first() != Some(&b'{') {
                true => std::fs::write(path, wrap(bytes))?,
                false => std::fs::write(path, bytes)?,
            }
        }
        Ok(())
    }
}
