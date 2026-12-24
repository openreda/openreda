//! Reading a collection. [`Collection::open`] reads the table of contents, and every block
//! is checked and unpacked when it is first needed. [`verify`] reads all of a file and
//! holds it against what its own records say.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use reda_library::{ElementPage, Page, Summary, work};
use reda_model::{Part, Uuid};
use reda_package::{Sha256, sha256_hex};
use schemars::JsonSchema;
use serde::Serialize;

use super::container::{self, Block, BlockKind, HEADER, Head, Key, RECORDS, Records, starts_with};
use super::{build, content};
use crate::format::compatibility::{RELEASES, is_later};
use crate::logo::LogoFile;
use crate::resolve::{Pin, RecordKind, part_of};

/// A Library collection, open for reading.
#[derive(Debug)]
pub struct Collection {
    pub path: PathBuf,
    pub head: Head,
    pub(super) blocks: Vec<Block>,
    file: Mutex<File>,
}

impl Collection {
    /// Opens the file at `path`. Its table of contents is checked, and nothing else read.
    pub fn open(path: &Path) -> Result<Collection, String> {
        let io = |e: std::io::Error| format!("it can't be read: {e}");
        let mut file = File::open(path).map_err(io)?;
        let meta = file.metadata().map_err(io)?;
        if !meta.is_file() {
            return Err("it isn't a file".into());
        }
        let mut header = Vec::with_capacity(HEADER);
        (file.by_ref().take(HEADER as u64))
            .read_to_end(&mut header)
            .map_err(io)?;
        let (at, digest) = container::read_header(&header, meta.len())?;
        let root = read_at(&mut file, at.clone())?;
        let (head, blocks) = container::read_root(&root, &digest, at.start)?;
        let newest = RELEASES.last().map_or("", |(release, _)| *release);
        if is_later(&head.minimum_reda, newest) {
            return Err(format!("it needs REDA {}", head.minimum_reda));
        }
        if let Some(id) = head.required.first() {
            return Err(format!(
                "it needs {id}, which this version of REDA doesn't know"
            ));
        }
        Ok(Collection {
            path: path.to_owned(),
            head,
            blocks,
            file: Mutex::new(file),
        })
    }

    /// Block `i`, checked and unpacked.
    pub(super) fn unpacked(&self, i: usize) -> Result<Vec<u8>, String> {
        let block = &self.blocks[i];
        let damaged = |why: String| format!("block {i} of it is damaged: {why}");
        let packed = {
            let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
            read_at(&mut file, block.at.clone())?
        };
        if sha256_hex(&packed) != block.digest {
            return Err(damaged("it has another digest".into()));
        }
        container::unpack(&packed, block.expanded, block.kind.limit()).map_err(damaged)
    }

    /// The blocks of `kind`.
    pub(super) fn of_kind(&self, kind: BlockKind) -> Range<usize> {
        let place = kind.place();
        let start = self.blocks.partition_point(|b| b.kind.place() < place);
        let end = self.blocks.partition_point(|b| b.kind.place() <= place);
        start..end
    }

    /// The manufacturers' logos, each checked.
    pub(super) fn logos(&self) -> Result<Vec<LogoFile>, String> {
        let blocks = self.of_kind(BlockKind::Logo);
        if !blocks.is_empty() && !self.head.logos {
            return Err("it has logos, and says it has none".into());
        }
        blocks
            .map(|i| {
                let damaged = |why: String| format!("block {i} of it is damaged: {why}");
                let file = LogoFile::read(self.unpacked(i)?).map_err(damaged)?;
                match self.blocks[i].key == Key::One(file.pin.clone()) {
                    true => Ok(file),
                    false => Err(damaged("it is another logo".into())),
                }
            })
            .collect()
    }

    /// The records in block `i`, each in the block its UUID belongs in.
    pub(super) fn records(&self, i: usize) -> Result<Records, String> {
        let block = &self.blocks[i];
        let BlockKind::Records(kind) = block.kind else {
            return Err(format!("block {i} of it holds no records"));
        };
        let damaged = |why: String| format!("block {i} of it is damaged: {why}");
        let records = Records::read(kind, self.unpacked(i)?).map_err(damaged)?;
        let own = |i: usize| match &block.key {
            Key::Prefix(bits) => starts_with(records.entry(i).pin.id, bits),
            Key::One(pin) => records.len() == 1 && records.entry(i).pin == *pin,
            Key::From(_) => false,
        };
        match records.len() > 0 && (0..records.len()).all(own) {
            true => Ok(records),
            false => Err(damaged("a record in it belongs elsewhere".into())),
        }
    }
}

fn read_at(file: &mut File, at: Range<u64>) -> Result<Vec<u8>, String> {
    let io = |e: std::io::Error| format!("it can't be read: {e}");
    file.seek(SeekFrom::Start(at.start)).map_err(io)?;
    let mut out = Vec::new();
    let length = at.end - at.start;
    file.take(length).read_to_end(&mut out).map_err(io)?;
    match out.len() as u64 == length {
        true => Ok(out),
        false => Err("it is cut off".into()),
    }
}

/// What a collection holds.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Report {
    pub collection: Uuid,
    pub name: String,
    pub publisher: String,
    pub version: String,
    /// The digest of the whole file.
    pub digest: String,
    pub bytes: u64,
    pub parts: usize,
    /// The bytes of the file per Part.
    pub bytes_per_part: f64,
    pub logos: bool,
    /// How many records of each kind there are, and what they take in the file. A page lists
    /// Parts, or Symbols and Footprints, for searches.
    pub contents: BTreeMap<String, Share>,
}

/// What the records of one kind take.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Share {
    pub count: usize,
    pub blocks: usize,
    pub bytes: u64,
}

/// A record as [`verify`] keeps it.
struct Known {
    kind: RecordKind,
    pin: Pin,
    needs: Vec<(RecordKind, Pin)>,
    size: u64,
}

/// Reads all of the file at `path` and checks it: every digest and length, that nothing is
/// in it that may not be, that every record has all it needs and is needed, and that its
/// pages and groups are the ones its records give. It takes nothing from a build.
pub fn verify(path: &Path) -> Result<Report, String> {
    let file = Collection::open(path)?;
    let blocks: Vec<usize> = (0..file.blocks.len()).collect();
    let mut contents: BTreeMap<String, Share> = BTreeMap::new();
    let mut all: Vec<Known> = Vec::new();
    let found = work::each(&blocks, |i| known(&file, *i));
    for (block, found) in file.blocks.iter().zip(found) {
        let (count, records) = found?;
        let share = contents.entry(block.kind.name().to_owned()).or_default();
        share.count += count;
        share.blocks += 1;
        share.bytes += block.at.end - block.at.start;
        all.extend(records);
    }
    whole(&file, &all)?;
    grouped(&file, &all)?;
    logos_used(&file, &all)?;
    parts_listed(&file)?;
    elements_listed(&file, &all)?;
    let (bytes, digest) = digest(path)?;
    let parts = file.head.parts;
    Ok(Report {
        collection: file.head.collection,
        name: file.head.name.clone(),
        publisher: file.head.publisher.name.clone(),
        version: file.head.version.clone(),
        digest,
        bytes,
        parts,
        bytes_per_part: bytes as f64 / parts.max(1) as f64,
        logos: file.head.logos,
        contents,
    })
}

/// How many things block `i` holds, and its records.
fn known(file: &Collection, i: usize) -> Result<(usize, Vec<Known>), String> {
    let damaged = |why: String| format!("block {i} of it is damaged: {why}");
    let kind = match file.blocks[i].kind {
        BlockKind::Parts => {
            let page = Page::read(&file.unpacked(i)?).map_err(damaged)?;
            return Ok((page.len(), Vec::new()));
        }
        BlockKind::Summary => {
            let summary = Summary::read(&file.unpacked(i)?).map_err(damaged)?;
            return Ok((summary.len(), Vec::new()));
        }
        BlockKind::Elements => {
            let page = ElementPage::read(&file.unpacked(i)?).map_err(damaged)?;
            return Ok((page.elements.len(), Vec::new()));
        }
        BlockKind::Logo => {
            content::free_of_documents("a logo", &file.unpacked(i)?)?;
            return Ok((1, Vec::new()));
        }
        BlockKind::Records(kind) => kind,
    };
    let records = file.records(i)?;
    let mut out = Vec::with_capacity(records.len());
    for r in 0..records.len() {
        let entry = records.entry(r);
        let id = entry.pin.id;
        for (name, bytes) in records.files(r) {
            content::allowed(kind, name, bytes).map_err(|why| format!("{id}: {why}"))?;
        }
        let shape = kind == RecordKind::Shape;
        let main = records.files(r).next().map_or(&[][..], |(_, bytes)| bytes);
        let listed = match shape {
            true => crate::resolve::shape_digests_of(main).ok_or("a Model lists no files")?,
            false => BTreeMap::new(),
        };
        let others: Vec<(&str, &[u8])> = records.files(r).skip(1).collect();
        let named = others.iter().map(|(name, _)| *name);
        let sound = named.eq(listed.keys().map(String::as_str))
            && (others.iter()).all(|(name, bytes)| listed[*name] == sha256_hex(bytes));
        if !sound {
            return Err(damaged(format!("{id} has other files than it lists")));
        }
        let needs = records.kinds(r).iter().copied();
        out.push(Known {
            kind,
            pin: entry.pin.clone(),
            needs: needs.zip(entry.dependencies.iter().cloned()).collect(),
            size: records.size(r),
        });
    }
    Ok((records.len(), out))
}

fn is_part(kind: RecordKind) -> bool {
    matches!(kind, RecordKind::Part | RecordKind::FamilyPart)
}

/// Whether every record has what it needs, and a Part needs each.
fn whole(file: &Collection, all: &[Known]) -> Result<(), String> {
    let by_pin: BTreeMap<&Pin, &Known> = all.iter().map(|k| (&k.pin, k)).collect();
    if by_pin.len() != all.len() {
        return Err("a record is in it twice".into());
    }
    let parts: Vec<&Known> = all.iter().filter(|k| is_part(k.kind)).collect();
    let ids: BTreeSet<Uuid> = parts.iter().map(|k| k.pin.id).collect();
    if ids.len() != parts.len() || ids.len() != file.head.parts {
        return Err(format!(
            "it says it has {} Parts and has {}",
            file.head.parts,
            ids.len()
        ));
    }
    let mut open = parts;
    let mut seen: BTreeSet<&Pin> = open.iter().map(|k| &k.pin).collect();
    while let Some(record) = open.pop() {
        for (kind, pin) in &record.needs {
            let there = by_pin.get(pin).filter(|k| k.kind == *kind);
            let there = there.ok_or_else(|| {
                format!(
                    "{} {} needs the {} {}, which isn't in it",
                    record.kind.name(),
                    record.pin.id,
                    kind.name(),
                    pin.id
                )
            })?;
            if seen.insert(&there.pin) {
                open.push(there);
            }
        }
    }
    match all.iter().find(|k| !seen.contains(&k.pin)) {
        Some(odd) => Err(format!(
            "no Part needs the {} {} in it",
            odd.kind.name(),
            odd.pin.id
        )),
        None => Ok(()),
    }
}

/// Whether every logo can be read and lies on a shape that is there.
fn logos_used(file: &Collection, all: &[Known]) -> Result<(), String> {
    let shapes = all.iter().filter(|k| k.kind == RecordKind::Shape);
    let shapes: BTreeSet<Uuid> = shapes.map(|k| k.pin.id).collect();
    let logos = file.logos()?;
    match (logos.iter()).find(|l| !l.logo.shapes().any(|id| shapes.contains(&id))) {
        Some(odd) => Err(format!("no Model in it has the logo {}", odd.logo.name)),
        None => Ok(()),
    }
}

/// Whether the records are in the groups that they alone give.
fn grouped(file: &Collection, all: &[Known]) -> Result<(), String> {
    for kind in RECORDS {
        let block = BlockKind::Records(kind);
        if block.is_single() {
            continue;
        }
        let own = all.iter().filter(|k| k.kind == kind);
        let sizes: Vec<(Uuid, u64)> = own.map(|k| (k.pin.id, k.size)).collect();
        same_prefixes(file, block, build::groups(&sizes)?)?;
    }
    Ok(())
}

fn same_prefixes(
    file: &Collection,
    kind: BlockKind,
    expected: Vec<(String, Range<usize>)>,
) -> Result<(), String> {
    let there = file.blocks[file.of_kind(kind)].iter().map(|b| &b.key);
    let expected = expected.into_iter().map(|(bits, _)| Key::Prefix(bits));
    match there.eq(expected.collect::<Vec<_>>().iter()) {
        true => Ok(()),
        false => Err(format!(
            "its {} blocks aren't divided as they should be",
            kind.name()
        )),
    }
}

/// What a page of Parts says of one, without what it says.
struct Listed {
    name: String,
    id: Uuid,
    weight: u64,
    digest: String,
}

/// Whether the pages list the Parts as their records have them, where they belong.
fn parts_listed(file: &Collection) -> Result<(), String> {
    let groups: Vec<usize> = [RecordKind::Part, RecordKind::FamilyPart]
        .into_iter()
        .flat_map(|kind| file.of_kind(BlockKind::Records(kind)))
        .collect();
    let said = |part: &Part| {
        let one = serde_json::to_vec(&Page::of([part])).map_err(|e| e.to_string())?;
        Ok::<_, String>(sha256_hex(&one))
    };
    let held = work::each(&groups, |i| -> Result<Vec<Listed>, String> {
        let records = file.records(*i)?;
        let mut out = Vec::with_capacity(records.len());
        for r in 0..records.len() {
            let entry = records.entry(r);
            let main = records.files(r).next().map_or(&[][..], |(_, b)| b);
            let part = part_of(entry, main);
            let (_, part) = part.map_err(|why| format!("Part {}: {why}", entry.pin.id))?;
            if part.uuid != entry.pin.id {
                return Err(format!("Part {} calls itself {}", entry.pin.id, part.uuid));
            }
            out.push(Listed {
                weight: build::weight(&part),
                digest: said(&part)?,
                id: part.uuid,
                name: part.name,
            });
        }
        Ok(out)
    });
    let mut held: Vec<Listed> = (held.into_iter())
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect();
    held.sort_by(|a, b| (&a.name, a.id).cmp(&(&b.name, b.id)));
    let pages = build::pages(held.iter().map(|p| (p.id, p.weight)));
    let keys: Vec<Key> = pages.iter().map(|p| Key::From(held[p.start].id)).collect();
    for kind in [BlockKind::Parts, BlockKind::Summary] {
        let there = file.blocks[file.of_kind(kind)].iter().map(|b| &b.key);
        if !there.eq(&keys) {
            return Err(format!(
                "its {} blocks list other Parts than it holds, or aren't divided as they \
                 should be",
                kind.name()
            ));
        }
    }
    let (first, summary) = (
        file.of_kind(BlockKind::Parts).start,
        file.of_kind(BlockKind::Summary).start,
    );
    let numbers: Vec<usize> = (0..pages.len()).collect();
    let checked = work::each(&numbers, |i| -> Result<(), String> {
        let other = || format!("page {i} of it lists other Parts than it holds");
        let bytes = file.unpacked(first + i)?;
        let page = Page::read(&bytes)?;
        let parts = page.whole();
        let own = &held[pages[*i].clone()];
        // One by one, since a page is only what all of its Parts are together.
        let same = parts.len() == own.len()
            && (parts.iter().zip(own)).all(|(p, own)| said(p).is_ok_and(|d| d == own.digest));
        let again = serde_json::to_vec(&Page::of(&parts)).map_err(|e| e.to_string())?;
        if !same || again != bytes {
            return Err(other());
        }
        match Summary::of(&page).write() == file.unpacked(summary + i)? {
            true => Ok(()),
            false => Err(format!("the summary of page {i} of it says something else")),
        }
    });
    checked.into_iter().collect()
}

/// Whether the pages list the Symbols and Footprints as their records have them.
fn elements_listed(file: &Collection, all: &[Known]) -> Result<(), String> {
    let mut groups: Vec<usize> = Vec::new();
    for kind in [RecordKind::Symbol, RecordKind::Footprint] {
        groups.extend(file.of_kind(BlockKind::Records(kind)));
    }
    let named = work::each(&groups, |i| {
        let records = file.records(*i)?;
        let mut out = Vec::with_capacity(records.len());
        for r in 0..records.len() {
            let entry = records.entry(r);
            let main = records.files(r).next().map_or(&[][..], |(_, b)| b);
            let named = build::name_of(entry.kind, main);
            if let Some((kind, name)) = named.map_err(|why| format!("{}: {why}", entry.pin.id))? {
                out.push((entry.pin.id, kind, name));
            }
        }
        Ok::<_, String>(out)
    });
    let mut named = named.into_iter().collect::<Result<Vec<_>, _>>()?.concat();
    named.sort();
    let mut listed = Vec::with_capacity(named.len());
    for i in file.of_kind(BlockKind::Elements) {
        listed.extend(ElementPage::read(&file.unpacked(i)?)?.elements);
    }
    let elements = all.iter();
    let elements =
        elements.filter(|k| matches!(k.kind, RecordKind::Symbol | RecordKind::Footprint));
    if listed != named || elements.count() != named.len() {
        return Err("its pages list other Symbols and Footprints than it holds".into());
    }
    let weights: Vec<(Uuid, u64)> = (named.iter())
        .map(|(id, _, name)| (*id, 64 + name.len() as u64))
        .collect();
    same_prefixes(file, BlockKind::Elements, build::element_pages(&weights)?)
}

/// How long the file at `path` is, and its digest.
pub(super) fn digest(path: &Path) -> Result<(u64, String), String> {
    let io = |e: std::io::Error| format!("it can't be read: {e}");
    let mut file = File::open(path).map_err(io)?;
    let (mut all, mut length) = (Sha256::default(), 0);
    let mut some = vec![0; 1 << 20];
    loop {
        match file.read(&mut some).map_err(io)? {
            0 => return Ok((length, all.hex())),
            n => {
                all.update(&some[..n]);
                length += n as u64;
            }
        }
    }
}
