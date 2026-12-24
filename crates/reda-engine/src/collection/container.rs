//! The bytes of a `.redacollection`: its header, its root and its blocks.
//!
//! The root says how long each block is and not where it starts: that follows. So blocks
//! can't overlap or leave a gap, and one that grows changes no other. A file may come from
//! anyone, so every length is held against a limit and the file before memory is taken for
//! it, and every block against its digest before it is unpacked.

use std::io::{Read, Write};
use std::ops::Range;

use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use reda_model::{Uuid, is_digest};
use reda_package::sha256_hex;
use serde::{Deserialize, Serialize};

use super::definition::{LibraryPin, Publisher};
use super::{CONTAINER_FORMAT, LEVEL};
use crate::resolve::{Entry, Pin, RecordKind, parse_strict};

const MAGIC: &[u8; 8] = b"REDACOLL";

/// How long the header is.
pub const HEADER: usize = 64;

/// The largest root, packed or not.
const ROOT_LIMIT: u64 = 256 << 20;

/// The largest page or group, packed or not.
pub const GROUP_LIMIT: u64 = 16 << 20;

/// The largest shape or resource with a block to itself, packed or not.
pub const SINGLE_LIMIT: u64 = 64 << 20;

/// How many records share a block.
pub const GROUP: usize = 50;

/// How many Symbols and Footprints share a page.
pub const PAGE: usize = 500;

/// What a block holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BlockKind {
    /// Parts for lists and searches.
    Parts,
    /// What a page of Parts holds, in short.
    Summary,
    /// The names of Symbols and Footprints.
    Elements,
    /// Records of one kind.
    Records(RecordKind),
    /// One manufacturer's logo: its file, as it is in the store.
    Logo,
}

/// The kinds of record a file holds, in its order.
pub const RECORDS: [RecordKind; 13] = [
    RecordKind::Part,
    RecordKind::FamilyPart,
    RecordKind::Family,
    RecordKind::Symbol,
    RecordKind::Footprint,
    RecordKind::Marking,
    RecordKind::Codes,
    RecordKind::Material,
    RecordKind::Font,
    RecordKind::Evidence,
    RecordKind::Appearance,
    RecordKind::Shape,
    RecordKind::Resource,
];

impl BlockKind {
    pub fn name(self) -> &'static str {
        match self {
            BlockKind::Parts => "parts-page",
            BlockKind::Summary => "parts-summary",
            BlockKind::Elements => "elements-page",
            BlockKind::Records(kind) => kind.name(),
            BlockKind::Logo => "logo",
        }
    }

    fn named(name: &str) -> Option<BlockKind> {
        let others = [
            BlockKind::Parts,
            BlockKind::Summary,
            BlockKind::Elements,
            BlockKind::Logo,
        ];
        let mut all = others.into_iter().chain(RECORDS.map(BlockKind::Records));
        all.find(|k| k.name() == name)
    }

    /// Whether each record has a block to itself.
    pub fn is_single(self) -> bool {
        matches!(
            self,
            BlockKind::Records(RecordKind::Shape | RecordKind::Resource) | BlockKind::Logo
        )
    }

    /// The most it holds, packed or not.
    pub fn limit(self) -> u64 {
        match self.is_single() {
            true => SINGLE_LIMIT,
            false => GROUP_LIMIT,
        }
    }

    /// Where it comes in the file.
    pub fn place(self) -> usize {
        match self {
            BlockKind::Parts => 0,
            BlockKind::Summary => 1,
            BlockKind::Elements => 2,
            BlockKind::Records(kind) => {
                3 + RECORDS.iter().position(|k| *k == kind).unwrap_or_default()
            }
            BlockKind::Logo => 3 + RECORDS.len(),
        }
    }
}

/// Which records a block holds.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    /// Those whose UUIDs start with these bits, each `0` or `1`.
    Prefix(String),
    /// The Parts from this one on, by name and then UUID, up to the next page's.
    From(Uuid),
    /// Only this one.
    One(Pin),
}

/// A block as the root lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    pub key: Key,
    /// Its bytes in the file.
    pub at: Range<u64>,
    /// How many bytes it unpacks to.
    pub expanded: u64,
    /// The digest of its bytes in the file.
    pub digest: String,
}

/// What a file says of itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Head {
    pub format: u32,
    pub collection: Uuid,
    pub name: String,
    pub publisher: Publisher,
    pub description: String,
    pub version: String,
    pub minimum_reda: String,
    pub required: Vec<String>,
    pub optional: Vec<String>,
    pub logos: bool,
    /// How many Parts it holds.
    pub parts: usize,
    /// The digests of the definition and the lock it was built from.
    pub definition: String,
    pub lock: String,
    /// The editable Libraries its Parts come from.
    pub libraries: Vec<LibraryPin>,
}

/// A row of the root: kind, key, the revision of a single record, bytes, unpacked bytes and
/// digest.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Row(String, String, String, u64, u64, String);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Root {
    head: Head,
    blocks: Vec<Row>,
}

/// The bits of `id`, the first first.
fn bit(id: Uuid, place: usize) -> bool {
    id.as_u128() >> (127 - place) & 1 == 1
}

/// Whether the UUID `id` starts with the bits of `prefix`.
pub fn starts_with(id: Uuid, prefix: &str) -> bool {
    (prefix.bytes().enumerate()).all(|(i, b)| bit(id, i) == (b == b'1'))
}

/// Splits `items`, which come by UUID and with their sizes, by the bits of their UUIDs until
/// at most `most` with at most `limit` bytes share a prefix. Nothing but the items decides
/// where. `Err` names an item too large for a block.
pub fn partition(
    items: &[(Uuid, u64)],
    most: usize,
    limit: u64,
) -> Result<Vec<(String, Range<usize>)>, Uuid> {
    fn split(
        items: &[(Uuid, u64)],
        range: Range<usize>,
        prefix: &mut String,
        (most, limit): (usize, u64),
        out: &mut Vec<(String, Range<usize>)>,
    ) -> Result<(), Uuid> {
        let own = &items[range.clone()];
        let Some((first, _)) = own.first() else {
            return Ok(());
        };
        let whole = prefix.len() == 128;
        let fits = own.iter().map(|(_, size)| size).sum::<u64>() <= limit;
        if fits && (own.len() <= most || whole) {
            out.push((prefix.clone(), range));
            return Ok(());
        }
        if whole {
            return Err(*first);
        }
        let place = prefix.len();
        let middle = range.start + own.partition_point(|(id, _)| !bit(*id, place));
        for (digit, half) in [('0', range.start..middle), ('1', middle..range.end)] {
            prefix.push(digit);
            split(items, half, prefix, (most, limit), out)?;
            prefix.pop();
        }
        Ok(())
    }
    let mut out = Vec::new();
    let whole = 0..items.len();
    split(items, whole, &mut String::new(), (most, limit), &mut out)?;
    Ok(out)
}

/// `bytes`, packed.
pub fn pack(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::new(LEVEL));
    encoder.write_all(bytes).expect("memory takes every write");
    encoder.finish().expect("memory takes every write")
}

/// The `expanded` bytes that `packed` holds, no more and no fewer.
pub fn unpack(packed: &[u8], expanded: u64, limit: u64) -> Result<Vec<u8>, String> {
    if expanded > limit {
        return Err(format!("it says it unpacks to {expanded} bytes"));
    }
    // Deflate packs no better than about 1 to 1032, so what a short block can't hold is
    // never set aside for it.
    let room = expanded.min((packed.len() as u64).saturating_mul(1100));
    let mut out = Vec::with_capacity(room as usize);
    let mut decoder = DeflateDecoder::new(packed);
    (decoder.by_ref().take(expanded + 1).read_to_end(&mut out))
        .map_err(|e| format!("it can't be unpacked: {e}"))?;
    if out.len() as u64 != expanded {
        return Err(format!("it doesn't unpack to {expanded} bytes"));
    }
    match decoder.total_in() == packed.len() as u64 {
        true => Ok(out),
        false => Err("it has bytes behind its end".into()),
    }
}

/// The root's bytes in the file: how long it is unpacked, and it packed.
pub fn write_root(head: &Head, blocks: &[Block]) -> Vec<u8> {
    let rows = blocks.iter().map(|b| {
        let (key, revision) = match &b.key {
            Key::Prefix(bits) => (bits.clone(), String::new()),
            Key::From(id) => (id.to_string(), String::new()),
            Key::One(pin) => (pin.id.to_string(), pin.revision.to_string()),
        };
        let bytes = b.at.end - b.at.start;
        let kind = b.kind.name().to_owned();
        Row(kind, key, revision, bytes, b.expanded, b.digest.clone())
    });
    let root = Root {
        head: head.clone(),
        blocks: rows.collect(),
    };
    let text = serde_json::to_value(&root)
        .expect("a root is JSON")
        .to_string();
    let mut out = (text.len() as u64).to_le_bytes().to_vec();
    out.extend(pack(text.as_bytes()));
    out
}

/// The header of a file whose root starts at `at`.
pub fn write_header(at: u64, root: &[u8]) -> [u8; HEADER] {
    let mut out = [0; HEADER];
    out[..8].copy_from_slice(MAGIC);
    out[8..12].copy_from_slice(&CONTAINER_FORMAT.to_le_bytes());
    out[16..24].copy_from_slice(&at.to_le_bytes());
    out[24..32].copy_from_slice(&(root.len() as u64).to_le_bytes());
    out[32..].copy_from_slice(&raw(&sha256_hex(root)));
    out
}

/// The 32 bytes of a digest in hex.
fn raw(hex: &str) -> [u8; 32] {
    let digit = |b: u8| (b as char).to_digit(16).unwrap_or_default() as u8;
    let hex = hex.as_bytes();
    std::array::from_fn(|i| digit(hex[2 * i]) << 4 | digit(hex[2 * i + 1]))
}

/// Where the root is, and its digest: what the header of a file `length` bytes long says.
pub fn read_header(header: &[u8], length: u64) -> Result<(Range<u64>, String), String> {
    if !header.starts_with(MAGIC) {
        return Err("it isn't a Library collection".into());
    }
    if header.len() < HEADER {
        return Err("it is cut off".into());
    }
    let four = |at: usize| u32::from_le_bytes(std::array::from_fn(|i| header[at + i]));
    let eight = |at: usize| u64::from_le_bytes(std::array::from_fn(|i| header[at + i]));
    match (four(8), four(12)) {
        (CONTAINER_FORMAT, 0) => {}
        (CONTAINER_FORMAT, _) => return Err("its header is damaged".into()),
        (format, _) => {
            return Err(format!(
                "it is format {format}, and this version of REDA reads {CONTAINER_FORMAT}"
            ));
        }
    }
    let (at, bytes) = (eight(16), eight(24));
    let end = at.checked_add(bytes).ok_or("its header is damaged")?;
    if at < HEADER as u64 || !(8..=ROOT_LIMIT).contains(&bytes) {
        return Err("its header is damaged".into());
    }
    if end > length {
        return Err(format!("it is cut off: {length} of {end} bytes are there"));
    }
    if end < length {
        return Err(format!("it has {} bytes behind its end", length - end));
    }
    let digest = header[32..HEADER].iter().map(|b| format!("{b:02x}"));
    Ok((at..end, digest.collect()))
}

/// The root in `bytes`, whose digest is `digest` and which starts at `at` in the file.
pub fn read_root(bytes: &[u8], digest: &str, at: u64) -> Result<(Head, Vec<Block>), String> {
    let damaged = |why: String| format!("its table of contents is damaged: {why}");
    if sha256_hex(bytes) != digest {
        return Err(damaged("it has another digest".into()));
    }
    let (length, packed) = bytes.split_at(8);
    let length = u64::from_le_bytes(std::array::from_fn(|i| length[i]));
    let text = unpack(packed, length, ROOT_LIMIT).map_err(damaged)?;
    let value = parse_strict(&text).map_err(damaged)?;
    if value.to_string().as_bytes() != text {
        return Err(damaged("it isn't in its canonical form".into()));
    }
    let root: Root = serde_json::from_value(value).map_err(|e| damaged(e.to_string()))?;
    let head = root.head;
    if head.format != CONTAINER_FORMAT {
        return Err(damaged(format!("it is format {}", head.format)));
    }
    let mut blocks: Vec<Block> = Vec::with_capacity(root.blocks.len());
    let mut from = HEADER as u64;
    for row in root.blocks {
        let block = block(row, from).map_err(damaged)?;
        from = block.at.end;
        if let Some(last) = blocks.last()
            && !follows(last, &block)
        {
            return Err(damaged("its blocks are out of order".into()));
        }
        blocks.push(block);
    }
    match from == at {
        true => Ok((head, blocks)),
        false => Err(damaged(format!(
            "its blocks end at byte {from}, and it starts at {at}"
        ))),
    }
}

/// Whether `next` may come after `last`: it is of a later kind, or holds later records.
fn follows(last: &Block, next: &Block) -> bool {
    match last.kind.place().cmp(&next.kind.place()) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => match (&last.key, &next.key) {
            // Neither holds what the other does.
            (Key::Prefix(a), Key::Prefix(b)) => a < b && !b.starts_with(a.as_str()),
            // Names decide, which only the pages have.
            (Key::From(a), Key::From(b)) => a != b,
            (a, b) => a < b,
        },
    }
}

fn block(row: Row, from: u64) -> Result<Block, String> {
    let Row(kind, key, revision, bytes, expanded, digest) = row;
    let kind = BlockKind::named(&kind)
        .ok_or_else(|| format!("it has {kind:?} records, which this version doesn't know"))?;
    let key = match kind.is_single() {
        true => {
            let id: Uuid = key.parse().map_err(|_| "a record has no UUID")?;
            if !is_digest(&revision) || id.to_string() != key {
                return Err(format!("the record {key} has no revision"));
            }
            Key::One(Pin {
                id,
                revision: revision.into(),
            })
        }
        false if matches!(kind, BlockKind::Parts | BlockKind::Summary) => {
            let id: Uuid = key.parse().map_err(|_| "a page has no UUID")?;
            if !revision.is_empty() || id.to_string() != key {
                return Err(format!("a page is for {key:?}"));
            }
            Key::From(id)
        }
        false => {
            let bits = key.bytes().all(|b| matches!(b, b'0' | b'1'));
            if !bits || key.len() > 128 || !revision.is_empty() {
                return Err(format!("a block is for {key:?}"));
            }
            Key::Prefix(key)
        }
    };
    if bytes == 0 || bytes > kind.limit() || expanded > kind.limit() || !is_digest(&digest) {
        return Err(format!("a {} block has impossible lengths", kind.name()));
    }
    let end = from.checked_add(bytes).ok_or("its lengths overflow")?;
    Ok(Block {
        kind,
        key,
        at: from..end,
        expanded,
        digest,
    })
}

/// Records in one block, as they are in it: the files of each, the main one first, end to
/// end behind a line that says which they are.
#[derive(Debug)]
pub struct Records {
    bytes: Vec<u8>,
    all: Vec<Record>,
}

#[derive(Debug)]
struct Record {
    entry: Entry,
    /// What each needs is.
    kinds: Vec<RecordKind>,
    files: Vec<(String, Range<usize>)>,
}

/// A record in the first line: UUID, what it needs as kind, UUID and revision, and the
/// name and length of each file.
#[derive(Serialize, Deserialize)]
struct Said(Uuid, Vec<(String, Uuid, String)>, Vec<(String, u64)>);

/// A record to pack: itself, the kind of each record it needs, and its files, the main one
/// first.
pub type Packing<'a> = (&'a Entry, Vec<RecordKind>, Vec<(String, Vec<u8>)>);

/// The block that holds `records`, by UUID and revision, before it is packed.
pub fn write_records(records: &[Packing<'_>]) -> Vec<u8> {
    let said: Vec<Said> = (records.iter())
        .map(|(entry, kinds, files)| {
            let needs = entry.dependencies.iter().zip(kinds);
            let needs = needs.map(|(p, k)| (k.name().to_owned(), p.id, p.revision.to_string()));
            let files = files.iter().map(|(n, b)| (n.clone(), b.len() as u64));
            Said(entry.pin.id, needs.collect(), files.collect())
        })
        .collect();
    let mut out = serde_json::to_vec(&said).expect("a list of records is JSON");
    out.push(b'\n');
    for (_, _, files) in records {
        files.iter().for_each(|(_, bytes)| out.extend(bytes));
    }
    out
}

impl Records {
    /// The records of `kind` in the unpacked block `bytes`, each length checked and each
    /// main file's digest taken as the record's revision.
    pub fn read(kind: RecordKind, bytes: Vec<u8>) -> Result<Records, String> {
        let line = (bytes.iter().position(|b| *b == b'\n')).ok_or("it lists no records")?;
        let said: Vec<Said> =
            serde_json::from_slice(&bytes[..line]).map_err(|e| format!("its list: {e}"))?;
        let mut all: Vec<Record> = Vec::with_capacity(said.len());
        let mut from = line + 1;
        for Said(id, needs, files) in said {
            let mut own: Vec<(String, Range<usize>)> = Vec::with_capacity(files.len());
            for (name, length) in files {
                let end = usize::try_from(length)
                    .ok()
                    .and_then(|n| from.checked_add(n));
                let end = end.filter(|e| *e <= bytes.len());
                let end = end.ok_or_else(|| format!("{name} of {id} reaches over its end"))?;
                own.push((name, from..end));
                from = end;
            }
            let main = own.first().filter(|(name, _)| name == kind.file());
            let (_, at) = main.ok_or_else(|| format!("{id} has no {}", kind.file()))?;
            let revision = sha256_hex(&bytes[at.clone()]);
            let mut kinds = Vec::with_capacity(needs.len());
            let mut dependencies = Vec::with_capacity(needs.len());
            for (kind, id, revision) in needs {
                let known = RECORDS.iter().find(|k| k.name() == kind);
                kinds.push(*known.ok_or_else(|| format!("it needs a {kind:?}"))?);
                dependencies.push(Pin {
                    id,
                    revision: revision.into(),
                });
            }
            let entry = Entry {
                pin: Pin {
                    id,
                    revision: revision.into(),
                },
                kind,
                dependencies,
            };
            all.push(Record {
                entry,
                kinds,
                files: own,
            });
        }
        if from != bytes.len() {
            return Err("it has bytes that no record has".into());
        }
        if !all.is_sorted_by(|a, b| a.entry.pin < b.entry.pin) {
            return Err("its records are out of order".into());
        }
        Ok(Records { bytes, all })
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    pub fn entry(&self, i: usize) -> &Entry {
        &self.all[i].entry
    }

    /// The kind of each record that record `i` needs.
    pub fn kinds(&self, i: usize) -> &[RecordKind] {
        &self.all[i].kinds
    }

    /// The files of record `i`, the main one first.
    pub fn files(&self, i: usize) -> impl Iterator<Item = (&str, &[u8])> {
        (self.all[i].files.iter()).map(|(name, at)| (name.as_str(), &self.bytes[at.clone()]))
    }

    /// The place of the record `pin`.
    pub fn find(&self, pin: &Pin) -> Option<usize> {
        self.all.binary_search_by(|r| r.entry.pin.cmp(pin)).ok()
    }

    /// How large the files of record `i` are together.
    pub fn size(&self, i: usize) -> u64 {
        self.files(i).map(|(_, b)| b.len() as u64).sum()
    }
}
