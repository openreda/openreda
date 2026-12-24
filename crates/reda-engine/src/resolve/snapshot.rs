//! `.reda/resolved/`: the last accepted, complete and verified state of a Library, and
//! its manifest.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reda_library::work;
use reda_model::Uuid;
use reda_package::{Document, PackageFiles, sha256_hex};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use super::{files, tables};
use crate::fs::folder;
use crate::logo::LogoFile;

/// Where the accepted state is, below the Library's folder.
pub const RESOLVED: &str = ".reda/resolved";
/// Where it waits while another takes its place.
const REPLACED: &str = ".reda/resolved.old";
pub(crate) const MANIFEST: &str = "manifest.json";

/// A record's identity: its UUID, and the digest of its main file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
pub struct Pin {
    pub id: Uuid,
    pub revision: Revision,
}

/// The digest of a record's main file, 64 lowercase hex digits. Clones share it: a Library of
/// a million Parts names the records they need many millions of times.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Revision(Arc<str>);

/// It hashes and orders as its text does.
impl std::borrow::Borrow<str> for Revision {
    fn borrow(&self) -> &str {
        self
    }
}

impl std::ops::Deref for Revision {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl From<String> for Revision {
    fn from(text: String) -> Revision {
        Revision(text.into())
    }
}

impl std::fmt::Display for Revision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self)
    }
}

impl std::fmt::Debug for Revision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&**self, f)
    }
}

impl PartialEq<String> for Revision {
    fn eq(&self, other: &String) -> bool {
        **self == **other
    }
}

impl PartialEq<str> for Revision {
    fn eq(&self, other: &str) -> bool {
        **self == *other
    }
}

impl Serialize for Revision {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self)
    }
}

impl JsonSchema for Revision {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Revision".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        String::json_schema(generator)
    }
}

macro_rules! kinds {
    ($($(#[$doc:meta])* $kind:ident $name:literal $file:literal,)+) => {
        /// What a record is.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
        #[serde(rename_all = "kebab-case")]
        pub enum RecordKind { $($(#[$doc])* $kind,)+ }

        impl RecordKind {
            const ALL: &'static [RecordKind] = &[$(RecordKind::$kind,)+];

            /// Its name in a manifest.
            pub fn name(self) -> &'static str {
                match self { $(RecordKind::$kind => $name,)+ }
            }

            /// The name of its main file.
            pub(crate) fn file(self) -> &'static str {
                match self { $(RecordKind::$kind => $file,)+ }
            }
        }
    };
}

kinds! {
    /// The Library itself: the other Libraries it is pinned to.
    Library "library" "dependencies.json",
    Symbol "symbol" "symbol.redasym",
    Footprint "footprint" "footprint.redafp",
    /// A Part with a file of its own.
    Part "part" "part.redapart",
    Family "family" "family.json",
    /// A row of a family's `parts.json`, with everything it takes from the family.
    FamilyPart "family-part" "part.json",
    /// A Model package's seven Documents and its resources.
    Shape "shape" "package.json",
    /// A finish of a shape for a Part, from the package's `variants/`.
    Appearance "appearance" "variant.json",
    Marking "marking" "markings.json",
    Codes "codes" "codes.json",
    Material "material" "material.json",
    Font "font" "font.json",
    Evidence "evidence" "evidence.json",
    /// A font, a picture or a STEP Model, as it is.
    Resource "resource" "content",
}

/// A row of the manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub pin: Pin,
    pub kind: RecordKind,
    pub dependencies: Vec<Pin>,
}

impl Entry {
    /// Its folder below the resolved root.
    pub fn folder(&self) -> String {
        folder(self.kind, &self.pin)
    }

    pub fn path(&self) -> String {
        path(self.kind, &self.pin)
    }
}

/// Where accepted records are read from: a Library's own accepted state, or a Library
/// collection ([`crate::collection`]). A Part is made from its records by the same code either
/// way, so it is the same Part.
pub(crate) trait Source {
    /// What the record `pin` of `kind` needs.
    fn needs(&self, kind: RecordKind, pin: &Pin) -> Result<Vec<(RecordKind, Pin)>, String>;
    /// The main file of a record, checked against its digest.
    fn main(&self, kind: RecordKind, pin: &Pin) -> Result<Vec<u8>, String>;
    /// The file `name` of the shape `pin`, unchecked.
    fn of_shape(&self, pin: &Pin, name: &str) -> Result<Vec<u8>, String>;
    /// All files of the shape `pin`, unchecked.
    fn shape(&self, pin: &Pin) -> Option<PackageFiles>;
    /// The manufacturers' logos kept with the records. Only a Library collection that was
    /// built with them has any.
    fn logos(&self) -> &[LogoFile] {
        &[]
    }
    /// Where a record's main file is, for messages.
    fn place(&self, kind: RecordKind, pin: &Pin) -> PathBuf;
}

impl Source for Snapshot {
    fn needs(&self, _: RecordKind, pin: &Pin) -> Result<Vec<(RecordKind, Pin)>, String> {
        let missing = |pin: &Pin| format!("{} is missing", pin.id);
        let entry = self.entries.get(pin).ok_or_else(|| missing(pin))?;
        (entry.dependencies.iter())
            .map(|pin| {
                let needed = self.entries.get(pin).ok_or_else(|| missing(pin))?;
                Ok((needed.kind, pin.clone()))
            })
            .collect()
    }

    fn main(&self, kind: RecordKind, pin: &Pin) -> Result<Vec<u8>, String> {
        let path = path(kind, pin);
        let bytes = files::read(&self.root, &path)?.ok_or_else(|| format!("{path} is gone"))?;
        match pin.revision == sha256_hex(&bytes) {
            true => Ok(bytes),
            false => Err(format!("{path} was changed")),
        }
    }

    fn of_shape(&self, pin: &Pin, name: &str) -> Result<Vec<u8>, String> {
        let path = format!("{}/{name}", folder(RecordKind::Shape, pin));
        files::read(&self.root, &path)?.ok_or_else(|| format!("{path} is gone"))
    }

    fn shape(&self, pin: &Pin) -> Option<PackageFiles> {
        let folder = self.root.join(folder(RecordKind::Shape, pin));
        Some(PackageFiles::from_dir(&folder).0)
    }

    fn place(&self, kind: RecordKind, pin: &Pin) -> PathBuf {
        self.root.join(path(kind, pin))
    }
}

/// The folder of a record below the resolved root.
fn folder(kind: RecordKind, pin: &Pin) -> String {
    format!("{}/{}/{}", kind.name(), pin.id, pin.revision)
}

/// The main file of a record below the resolved root.
pub(crate) fn path(kind: RecordKind, pin: &Pin) -> String {
    format!("{}/{}", folder(kind, pin), kind.file())
}

/// An accepted state that was read and verified.
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub root: PathBuf,
    /// The digest of its manifest: the Library's own revision.
    pub revision: String,
    pub entries: BTreeMap<Pin, Entry>,
}

impl Snapshot {
    /// The accepted state of the Library at `library`; `None` when it has none. Every
    /// file is checked against its digest and every reference followed.
    pub fn load(library: &Path) -> Result<Option<Snapshot>, String> {
        let root = files::below(library, RESOLVED)?;
        match root.is_dir() {
            true => Snapshot::verify(root).map(Some),
            false => Ok(None),
        }
    }

    /// What the accepted state of the Library at `library` lists, without reading its
    /// records: for whoever needs a few of them and checks those.
    pub fn index(library: &Path) -> Result<Option<Snapshot>, String> {
        let root = files::below(library, RESOLVED)?;
        if !root.is_dir() {
            return Ok(None);
        }
        let bytes = files::read_up_to(&root, MANIFEST, files::MANIFEST_LIMIT)?
            .ok_or("manifest.json is missing")?;
        Ok(Some(Snapshot {
            root,
            revision: sha256_hex(&bytes),
            entries: listed(&bytes, entry)?,
        }))
    }

    /// Reads the state in the folder `root`.
    pub fn verify(root: PathBuf) -> Result<Snapshot, String> {
        let bytes = files::read_up_to(&root, MANIFEST, files::MANIFEST_LIMIT)?
            .ok_or("manifest.json is missing")?;
        let entries = listed(&bytes, |row| verified(&root, row))?;
        let snapshot = Snapshot {
            root,
            revision: sha256_hex(&bytes),
            entries,
        };
        snapshot.sound()?;
        Ok(snapshot)
    }

    /// Every reference leads to a record that is there, and none leads back.
    pub fn sound(&self) -> Result<(), String> {
        // How many records each still waits for; the ones that wait for none come first.
        let mut waiting: BTreeMap<&Pin, usize> = BTreeMap::new();
        let mut users: BTreeMap<&Pin, Vec<&Pin>> = BTreeMap::new();
        for entry in self.entries.values() {
            let needed: BTreeSet<&Pin> = entry.dependencies.iter().collect();
            for pin in &needed {
                if !self.entries.contains_key(*pin) {
                    return Err(format!(
                        "{} needs {} at {}, which isn't there",
                        entry.pin.id, pin.id, pin.revision
                    ));
                }
                users.entry(*pin).or_default().push(&entry.pin);
            }
            waiting.insert(&entry.pin, needed.len());
        }
        let mut ready: Vec<&Pin> = (waiting.iter())
            .filter_map(|(pin, n)| (*n == 0).then_some(*pin))
            .collect();
        let mut done = 0;
        while let Some(pin) = ready.pop() {
            done += 1;
            for user in users.get(pin).into_iter().flatten() {
                if let Some(n) = waiting.get_mut(*user) {
                    *n -= 1;
                    if *n == 0 {
                        ready.push(*user);
                    }
                }
            }
        }
        match done == self.entries.len() {
            true => Ok(()),
            false => Err("some of its records depend on each other in a circle".into()),
        }
    }

    /// The records with this UUID, one per revision.
    pub fn revisions(&self, id: Uuid) -> impl Iterator<Item = &Entry> {
        let first = Pin {
            id,
            revision: String::new().into(),
        };
        (self.entries.range(first..).map(|(_, entry)| entry)).take_while(move |e| e.pin.id == id)
    }

    /// The main file of a record.
    pub fn bytes(&self, entry: &Entry) -> Result<Vec<u8>, String> {
        files::read(&self.root, &entry.path())?.ok_or_else(|| format!("{} is gone", entry.path()))
    }

    /// How long the main file of a record is.
    pub fn length(&self, entry: &Entry) -> Result<u64, String> {
        let path = files::below(&self.root, &entry.path())?;
        let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", entry.path()))?;
        Ok(meta.len())
    }

    /// The main file of a record that is JSON.
    pub fn json(&self, entry: &Entry) -> Option<Value> {
        tables::parse(&self.bytes(entry).ok()?).ok()
    }

    /// Every file of a record, by its path in the record's folder.
    pub fn files(&self, entry: &Entry) -> Result<Vec<(String, Vec<u8>)>, String> {
        let folder = entry.folder();
        (files::tree(&self.root, &folder)?.into_iter())
            .map(|name| {
                let path = format!("{folder}/{name}");
                let bytes = files::read(&self.root, &path)?;
                Ok((name, bytes.ok_or_else(|| format!("{path} is gone"))?))
            })
            .collect()
    }
}

/// How many rows of a manifest are read at once.
const AT_ONCE: usize = 4096;

/// The records that the manifest `bytes` lists, each read by `entry`. Its rows are lines, and
/// only some are taken apart at once: a Library may list millions.
fn listed(
    bytes: &[u8],
    entry: impl Fn(&Value) -> Result<Entry, String> + Sync,
) -> Result<BTreeMap<Pin, Entry>, String> {
    let lines = tables::lines("manifest", bytes).map_err(|e| format!("manifest.json {e}"))?;
    let mut entries: BTreeMap<Pin, Entry> = BTreeMap::new();
    let mut shared: BTreeSet<Revision> = BTreeSet::new();
    for some in lines.chunks(AT_ONCE) {
        let found = work::each(some, |line| {
            let row = tables::row("manifest", line).map_err(|e| format!("manifest.json {e}"))?;
            let id = row.value["id"].as_str().unwrap_or("a row");
            if let Some(fault) = row.faults.first() {
                return Err(format!("manifest.json: {id} {fault}"));
            }
            let again = row.value.to_string();
            if again != *line {
                return Err("manifest.json isn't in its canonical form".into());
            }
            entry(&row.value).map_err(|why| format!("{id} {why}"))
        });
        for entry in found {
            let mut entry = entry?;
            for pin in &mut entry.dependencies {
                match shared.get(&pin.revision) {
                    Some(revision) => pin.revision = revision.clone(),
                    None => {
                        shared.insert(pin.revision.clone());
                    }
                }
            }
            entry.dependencies.shrink_to_fit();
            match entries.last_key_value() {
                Some((last, _)) if *last == entry.pin => {
                    return Err(format!(
                        "manifest.json lists {} twice at one revision",
                        entry.pin.id
                    ));
                }
                Some((last, _)) if *last > entry.pin => {
                    return Err("manifest.json isn't in its canonical form".into());
                }
                _ => entries.insert(entry.pin.clone(), entry),
            };
        }
    }
    Ok(entries)
}

/// The record a manifest row says.
fn entry(row: &Value) -> Result<Entry, String> {
    let pin = |v: &Value| {
        let id = v["id"].as_str().and_then(|id| id.parse().ok());
        let revision = v["revision"].as_str().unwrap_or_default().to_owned();
        Some(Pin {
            id: id?,
            revision: revision.into(),
        })
    };
    let pins = row["dependencies"].as_array().into_iter().flatten();
    let kind = row["kind"].as_str().unwrap_or_default();
    Ok(Entry {
        pin: pin(row).ok_or("has no UUID")?,
        kind: (RecordKind::ALL.iter().copied())
            .find(|k| k.name() == kind)
            .ok_or_else(|| format!("is a {kind:?}, which this version of REDA doesn't know"))?,
        dependencies: pins
            .map(pin)
            .collect::<Option<_>>()
            .ok_or("needs no UUID")?,
    })
}

/// The record of a manifest row, its files checked.
fn verified(root: &Path, row: &Value) -> Result<Entry, String> {
    let entry = entry(row)?;
    if !entry.dependencies.is_sorted_by(|a, b| a < b) {
        return Err("lists what it needs out of order, or twice".into());
    }
    let path = row["path"].as_str().unwrap_or_default();
    // Before the path is compared: one that climbs out is worth its own message.
    files::below(root, path)?;
    if path != entry.path() {
        return Err(format!("is at {path}, not {}", entry.path()));
    }
    let bytes = files::read(root, path)?.ok_or_else(|| format!("has no file {path}"))?;
    if row["bytes"].as_u64() != Some(bytes.len() as u64) {
        return Err(format!("has {} bytes, not {}", bytes.len(), row["bytes"]));
    }
    let digest = sha256_hex(&bytes);
    if row["digest"].as_str() != Some(&digest) || entry.pin.revision != digest {
        return Err(format!("has the digest {digest}, not the one listed"));
    }
    let mut expected = BTreeMap::from([(entry.kind.file().to_owned(), digest)]);
    if entry.kind == RecordKind::Shape {
        let package = tables::parse(&bytes)?;
        expected.extend(shape_digests(&package).ok_or("isn't a package manifest")?);
    }
    let there = files::tree(root, &entry.folder())?;
    if !there.iter().eq(expected.keys()) {
        let odd = there.iter().find(|f| !expected.contains_key(*f));
        let gone = expected.keys().find(|f| !there.contains(f));
        return Err(match (gone, odd) {
            (Some(gone), _) => format!("has no {gone}"),
            (None, odd) => format!("has a file it doesn't list, {}", odd.map_or("", |f| f)),
        });
    }
    for (name, digest) in expected.iter().filter(|(n, _)| *n != entry.kind.file()) {
        let bytes = files::read(root, &format!("{}/{name}", entry.folder()))?;
        if bytes.is_none_or(|b| sha256_hex(&b) != *digest) {
            return Err(format!(
                "has a {name} with another digest than its package lists"
            ));
        }
    }
    Ok(entry)
}

/// The files of the shape whose `package.json` has the digest `revision`, from the accepted
/// state of the Library at `library`. Whoever uses them checks them against their digests.
pub(crate) fn shape_files(library: &Path, revision: &str) -> Option<PackageFiles> {
    let shapes = format!("{RESOLVED}/{}", RecordKind::Shape.name());
    let ids = files::names(library, &shapes).ok()?;
    let folder = (ids.into_iter())
        .filter_map(|id| files::below(library, &format!("{shapes}/{id}/{revision}")).ok())
        .find(|folder| folder.is_dir())?;
    Some(PackageFiles::from_dir(&folder).0)
}

/// The digest of every file that the `package.json` in `bytes` names, by its path beside it.
pub(crate) fn shape_digests_of(bytes: &[u8]) -> Option<BTreeMap<String, String>> {
    shape_digests(&tables::parse(bytes).ok()?)
}

/// The digest of every file `package.json` names, by its path beside it.
fn shape_digests(package: &Value) -> Option<BTreeMap<String, String>> {
    let row = package["package"].get(0)?;
    let listed = row["files"].as_object()?;
    let mut out = BTreeMap::new();
    for document in Document::SHAPE.into_iter().skip(1) {
        let digest = listed.get(document.table())?.as_str()?;
        out.insert(document.file_name().to_owned(), digest.to_owned());
    }
    for resource in row["resources"].as_array().into_iter().flatten() {
        let digest = resource["hash"].as_str()?;
        out.insert(format!("resources/{digest}"), digest.to_owned());
    }
    Some(out)
}

/// Whether a swap of the accepted state was stopped with none in place.
pub(crate) fn is_interrupted(library: &Path) -> bool {
    !library.join(RESOLVED).exists() && library.join(REPLACED).is_dir()
}

/// Puts the accepted state back that a stopped swap had moved aside. The caller holds the
/// Library's lock, or this could undo a swap under way.
pub(crate) fn recover(library: &Path) -> Result<(), String> {
    let (resolved, old) = (
        files::below(library, RESOLVED)?,
        files::below(library, REPLACED)?,
    );
    folder::recover(&resolved, &old).map_err(|e| format!("{RESOLVED} can't be put back: {e}"))
}

/// The records to accept: each one's files by path in its folder, the main one among them.
pub(crate) type Records = BTreeMap<Pin, (Entry, Vec<(String, Vec<u8>)>)>;

/// The manifest of `records`.
pub(crate) fn manifest(records: &Records) -> Vec<u8> {
    manifest_of((records.values()).map(|(entry, files)| {
        let main = files.iter().find(|(name, _)| name == entry.kind.file());
        (entry, main.map_or(0, |(_, b)| b.len() as u64))
    }))
}

/// The manifest that lists `entries`, each with the length of its main file, in their order.
pub(crate) fn manifest_of<'a>(entries: impl Iterator<Item = (&'a Entry, u64)>) -> Vec<u8> {
    let rows: Vec<Value> = entries
        .map(|(entry, bytes)| {
            json!({
                "id": entry.pin.id, "revision": entry.pin.revision, "kind": entry.kind.name(),
                "path": entry.path(), "bytes": bytes,
                "digest": entry.pin.revision, "dependencies": entry.dependencies,
            })
        })
        .collect();
    tables::table("manifest", 1, &rows)
}

/// Writes `records` beside the accepted state of the Library at `library`, reads them
/// back, and only then puts them in its place.
pub(crate) fn accept(library: &Path, records: &Records) -> Result<Snapshot, String> {
    let (resolved, old) = (
        files::below(library, RESOLVED)?,
        files::below(library, REPLACED)?,
    );
    let staged = format!("{RESOLVED}.{}.new", crate::fs::process_id());
    let staged = files::below(library, &staged)?;
    let done = write(&staged, records)
        .map_err(|e| format!("could not write {}: {e}", staged.display()))
        .and_then(|()| Snapshot::verify(staged.clone()))
        .and_then(|snapshot| {
            folder::swap(&staged, &resolved, &old)
                .map_err(|e| format!("could not replace {}: {e}", resolved.display()))?;
            Ok(Snapshot {
                root: resolved.clone(),
                ..snapshot
            })
        });
    if done.is_err() {
        let _ = std::fs::remove_dir_all(&staged);
    }
    done
}

/// Writes `records` in the folder `staged`, on disk when it returns: they are about to take
/// the place of the only accepted state there is.
fn write(staged: &Path, records: &Records) -> std::io::Result<()> {
    if staged.exists() {
        std::fs::remove_dir_all(staged)?;
    }
    std::fs::create_dir_all(staged)?;
    let mut written = Vec::new();
    let mut folders = BTreeSet::from([staged.to_owned()]);
    for (entry, files) in records.values() {
        for (name, bytes) in files {
            let path = staged.join(entry.folder()).join(name);
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            std::fs::write(&path, bytes)?;
            let within = path.ancestors().skip(1);
            for folder in within.take_while(|folder| *folder != staged) {
                if !folders.insert(folder.to_owned()) {
                    break;
                }
            }
            written.push(path);
        }
    }
    let path = staged.join(MANIFEST);
    std::fs::write(&path, manifest(records))?;
    written.push(path);
    crate::fs::flush(&written)?;
    crate::fs::sync_folders(&Vec::from_iter(folders))
}
