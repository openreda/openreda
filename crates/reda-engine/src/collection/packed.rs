//! An open collection as the rest of REDA uses it: its Parts listed for searches, each
//! Part made from its records when something asks for it, and the files that placing one
//! copies into a Project. The Parts are made by the code that makes them from an editable
//! Library ([`Maker`]), so they are the same.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::SystemTime;

use reda_library::{ElementPage, FamilyPart, Listing, PackedLibrary, Page, Summary, work};
use reda_model::{Footprint, LibraryInfo, Symbol, Uuid};
use reda_package::{Document, PackageFiles};

use super::container::{BlockKind, Key, Records, starts_with};
use super::read::Collection;
use crate::logo::LogoFile;
use crate::resolve::{ByDigest, Maker, Pin, RecordKind, Revision, Source, look_files_in};

/// How many unpacked blocks of records are kept for what is read next.
const KEPT: usize = 24;

/// The kinds whose records have UUIDs that a Library is asked for.
const PARTS: [RecordKind; 2] = [RecordKind::Part, RecordKind::FamilyPart];

#[derive(Debug)]
pub struct PackedFile {
    file: Collection,
    listing: OnceLock<Listing>,
    logos: OnceLock<Vec<LogoFile>>,
    /// Which Parts of folders it holds too, as far as that was asked.
    held: Mutex<BTreeMap<Uuid, bool>>,
    /// The Parts, Symbols and Footprints made so far. They stay where they are, so that a
    /// scan can lend them.
    parts: Shelf<FamilyPart>,
    symbols: Shelf<Arc<Symbol>>,
    footprints: Shelf<Arc<Footprint>>,
    /// The block of each shape and resource, by revision.
    singles: BTreeMap<Revision, usize>,
    maker: Mutex<Maker>,
    /// The blocks read last, the newest at the end.
    blocks: Mutex<Vec<(usize, Arc<Records>)>>,
    problems: Mutex<Vec<String>>,
}

/// A slot for each record in the blocks of some kinds, by UUID.
#[derive(Debug)]
struct Shelf<T> {
    kinds: Vec<Blocks<T>>,
}

/// The blocks of one kind, each with the UUIDs in it and their slots once it was read.
#[derive(Debug)]
struct Blocks<T> {
    at: Range<usize>,
    slots: Vec<OnceLock<Vec<Slot<T>>>>,
}

#[derive(Debug)]
struct Slot<T> {
    pin: Pin,
    /// `None` inside when it can't be made.
    made: OnceLock<Option<Box<T>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PackedFile {
    fn new(file: Collection) -> PackedFile {
        fn shelf<T>(file: &Collection, kinds: &[RecordKind]) -> Shelf<T> {
            let blocks = kinds.iter().map(|kind| {
                let at = file.of_kind(BlockKind::Records(*kind));
                let slots = at.clone().map(|_| OnceLock::new()).collect();
                Blocks { at, slots }
            });
            Shelf {
                kinds: blocks.collect(),
            }
        }
        let singles = file.blocks.iter().enumerate();
        let singles = singles.filter_map(|(i, block)| match &block.key {
            Key::One(pin) => Some((pin.revision.clone(), i)),
            Key::Prefix(_) | Key::From(_) => None,
        });
        PackedFile {
            listing: OnceLock::new(),
            logos: OnceLock::new(),
            held: Mutex::default(),
            parts: shelf(&file, &PARTS),
            symbols: shelf(&file, &[RecordKind::Symbol]),
            footprints: shelf(&file, &[RecordKind::Footprint]),
            singles: singles.collect(),
            maker: Mutex::default(),
            blocks: Mutex::default(),
            problems: Mutex::default(),
            file,
        }
    }

    pub fn info(&self) -> LibraryInfo {
        let head = &self.file.head;
        LibraryInfo {
            uuid: head.collection,
            name: head.name.clone(),
            description: head.description.clone(),
        }
    }

    /// Notes why something can't be used, once.
    fn report(&self, why: String) {
        let mut problems = locked(&self.problems);
        if !problems.contains(&why) {
            problems.push(why);
        }
    }

    /// Block `i`, from memory when it was read lately.
    fn block(&self, i: usize) -> Result<Arc<Records>, String> {
        let mut blocks = locked(&self.blocks);
        if let Some(at) = blocks.iter().position(|(other, _)| *other == i) {
            let block = blocks.remove(at);
            blocks.push(block);
            return Ok(blocks[blocks.len() - 1].1.clone());
        }
        drop(blocks);
        let records = Arc::new(self.file.records(i)?);
        let mut blocks = locked(&self.blocks);
        if blocks.len() >= KEPT {
            blocks.remove(0);
        }
        blocks.push((i, records.clone()));
        Ok(records)
    }

    /// The block of the record `pin` and its place there.
    fn record(&self, kind: RecordKind, pin: &Pin) -> Result<(Arc<Records>, usize), String> {
        let gone = || format!("it has no {} {}", kind.name(), pin.id);
        let block = BlockKind::Records(kind);
        let i = match block.is_single() {
            true => *self.singles.get(&pin.revision).ok_or_else(gone)?,
            false => self
                .block_for(self.file.of_kind(block), pin.id)
                .ok_or_else(gone)?,
        };
        let records = self.block(i)?;
        let at = records.find(pin).filter(|r| records.entry(*r).kind == kind);
        Ok((records.clone(), at.ok_or_else(gone)?))
    }

    /// The one of `blocks`, all of one kind, where the record with this UUID is if anywhere.
    fn block_for(&self, blocks: Range<usize>, id: Uuid) -> Option<usize> {
        let first = blocks.start;
        let own = &self.file.blocks[blocks];
        // Each holds a run of UUIDs, and they come in order.
        let bits = format!("{:0128b}", id.as_u128());
        let after = own.partition_point(|b| match &b.key {
            Key::Prefix(prefix) => *prefix <= bits,
            Key::One(_) | Key::From(_) => false,
        });
        let at = after.checked_sub(1)?;
        let holds = matches!(&own[at].key, Key::Prefix(prefix) if starts_with(id, prefix));
        holds.then_some(first + at)
    }

    /// The slot of the record with this UUID on `shelf`.
    fn slot<'a, T>(&self, shelf: &'a Shelf<T>, id: Uuid) -> Option<&'a Slot<T>> {
        shelf.kinds.iter().find_map(|own| {
            let i = self.block_for(own.at.clone(), id)?;
            let slots = own.slots[i - own.at.start].get_or_init(|| match self.block(i) {
                Ok(records) => (0..records.len())
                    .map(|r| Slot {
                        pin: records.entry(r).pin.clone(),
                        made: OnceLock::new(),
                    })
                    .collect(),
                Err(why) => {
                    self.report(why);
                    Vec::new()
                }
            });
            let at = slots.binary_search_by(|slot| slot.pin.id.cmp(&id)).ok()?;
            Some(&slots[at])
        })
    }

    /// The record with this UUID on `shelf`, made with `make` the first time.
    fn made<'a, T>(
        &self,
        shelf: &'a Shelf<T>,
        id: Uuid,
        make: impl FnOnce(&mut Maker, &Pin) -> Result<T, String>,
    ) -> Option<&'a T> {
        let slot = self.slot(shelf, id)?;
        let made = slot.made.get_or_init(|| {
            let made = make(&mut locked(&self.maker), &slot.pin);
            made.map_err(|why| self.report(format!("{id}: {why}")))
                .ok()
                .map(Box::new)
        });
        made.as_deref()
    }

    /// The record of how the Part `part` looks, which has the digest `digest`, and all that
    /// it names, by digest.
    pub fn look_files(&self, part: Uuid, digest: &str) -> Option<ByDigest> {
        let slot = self.slot(&self.parts, part)?;
        look_files_in(self, &slot.pin, digest)
    }

    /// The files of the shape whose `package.json` has the digest `revision`.
    pub fn shape_files(&self, revision: &str) -> Option<PackageFiles> {
        let i = *self.singles.get(revision)?;
        match (self.file.blocks[i].kind, &self.file.blocks[i].key) {
            (BlockKind::Records(RecordKind::Shape), Key::One(pin)) => self.shape(pin),
            _ => None,
        }
    }

    /// Reads the summaries of the pages, and the names of the Symbols and Footprints.
    fn read_listing(&self) -> Result<Listing, String> {
        let (pages, summaries) = (
            self.file.of_kind(BlockKind::Parts),
            self.file.of_kind(BlockKind::Summary),
        );
        let keys = |blocks: Range<usize>| self.file.blocks[blocks].iter().map(|b| &b.key);
        if !keys(pages).eq(keys(summaries.clone())) {
            return Err("not every page has its summary".into());
        }
        let summaries: Vec<usize> = summaries.collect();
        let pages = work::each(&summaries, |i| Summary::read(&self.file.unpacked(*i)?));
        let elements = self.file.of_kind(BlockKind::Elements);
        let elements = elements.map(|i| ElementPage::read(&self.file.unpacked(i)?));
        Ok(Listing::new(
            pages.into_iter().collect::<Result<_, _>>()?,
            elements.collect::<Result<Vec<_>, String>>()?,
        ))
    }
}

impl PackedLibrary for PackedFile {
    fn listing(&self) -> &Listing {
        self.listing.get_or_init(|| {
            self.read_listing().unwrap_or_else(|why| {
                self.report(format!("its Parts can't be listed: {why}"));
                Listing::default()
            })
        })
    }

    fn page(&self, i: usize) -> Option<Page> {
        let block = self.file.of_kind(BlockKind::Parts).nth(i)?;
        let page = self.file.unpacked(block).and_then(|b| Page::read(&b));
        page.map_err(|why| self.report(format!("page {i} of its Parts can't be read: {why}")))
            .ok()
    }

    fn held(&self, parts: &[Uuid]) -> Vec<Uuid> {
        let mut known = locked(&self.held);
        // By block, each read once and not kept: a folder may hold thousands of Parts.
        let mut open: BTreeMap<usize, Vec<Uuid>> = BTreeMap::new();
        for id in parts.iter().filter(|id| !known.contains_key(*id)) {
            for kind in PARTS {
                let blocks = self.file.of_kind(BlockKind::Records(kind));
                if let Some(block) = self.block_for(blocks, *id) {
                    open.entry(block).or_default().push(*id);
                }
            }
        }
        let open: Vec<(usize, Vec<Uuid>)> = open.into_iter().collect();
        let there = work::each(&open, |(block, ids)| {
            let records = self.file.records(*block).ok();
            let own = records
                .iter()
                .flat_map(|r| (0..r.len()).map(|i| r.entry(i).pin.id));
            own.filter(|id| ids.contains(id)).collect::<Vec<Uuid>>()
        });
        let there: BTreeSet<Uuid> = there.into_iter().flatten().collect();
        for id in parts {
            known.entry(*id).or_insert_with(|| there.contains(id));
        }
        (parts.iter().copied())
            .filter(|id| known.get(id) == Some(&true))
            .collect()
    }

    fn holds(&self, element: Uuid) -> bool {
        self.slot(&self.parts, element).is_some()
            || self.slot(&self.symbols, element).is_some()
            || self.slot(&self.footprints, element).is_some()
    }

    fn part(&self, part: Uuid) -> Option<&FamilyPart> {
        self.made(&self.parts, part, |maker, pin| {
            let kind = PARTS
                .into_iter()
                .find(|kind| self.record(*kind, pin).is_ok());
            maker.part(self, kind.ok_or("it can't be read")?, pin)
        })
    }

    fn symbol(&self, symbol: Uuid) -> Option<&Symbol> {
        let made = self.made(&self.symbols, symbol, |maker, pin| maker.symbol(self, pin));
        made.map(|symbol| &**symbol)
    }

    fn footprint(&self, footprint: Uuid) -> Option<&Footprint> {
        let made = self.made(&self.footprints, footprint, |maker, pin| {
            maker.footprint(self, pin)
        });
        made.map(|footprint| &**footprint)
    }

    fn problems(&self) -> Vec<String> {
        locked(&self.problems).clone()
    }
}

impl Source for PackedFile {
    fn needs(&self, kind: RecordKind, pin: &Pin) -> Result<Vec<(RecordKind, Pin)>, String> {
        let (records, r) = self.record(kind, pin)?;
        let kinds = records.kinds(r).iter().copied();
        Ok(kinds
            .zip(records.entry(r).dependencies.iter().cloned())
            .collect())
    }

    fn main(&self, kind: RecordKind, pin: &Pin) -> Result<Vec<u8>, String> {
        // Its digest is the one in `pin`: that is how it was found.
        self.of(kind, pin, kind.file())
    }

    fn of_shape(&self, pin: &Pin, name: &str) -> Result<Vec<u8>, String> {
        self.of(RecordKind::Shape, pin, name)
    }

    fn shape(&self, pin: &Pin) -> Option<PackageFiles> {
        let (records, r) = self.record(RecordKind::Shape, pin).ok()?;
        let mut out = PackageFiles::default();
        for (name, bytes) in records.files(r) {
            let document = Document::SHAPE.into_iter().find(|d| d.file_name() == name);
            if let Some(document) = document {
                out.documents.insert(document, bytes.to_vec());
            } else if let Some(digest) = name.strip_prefix("resources/") {
                out.resources.insert(digest.to_owned(), bytes.to_vec());
            }
        }
        Some(out)
    }

    fn logos(&self) -> &[LogoFile] {
        self.logos.get_or_init(|| {
            self.file.logos().unwrap_or_else(|why| {
                self.report(format!("its logos can't be shown: {why}"));
                Vec::new()
            })
        })
    }

    fn place(&self, _: RecordKind, _: &Pin) -> PathBuf {
        self.file.path.clone()
    }
}

impl PackedFile {
    /// The file `name` of a record.
    fn of(&self, kind: RecordKind, pin: &Pin, name: &str) -> Result<Vec<u8>, String> {
        let (records, r) = self.record(kind, pin)?;
        let file = records.files(r).find(|(own, _)| *own == name);
        let (_, bytes) = file.ok_or_else(|| format!("{} {} has no {name}", kind.name(), pin.id))?;
        Ok(bytes.to_vec())
    }
}

/// How a file was when it was opened: its path, length and time.
type Seen = (PathBuf, u64, Option<SystemTime>);

/// The collection at `path`, opened once for the whole program: every scan shares what was
/// read of it. A file that changed since is opened again.
pub(crate) fn opened(path: &Path) -> Result<Arc<PackedFile>, String> {
    /// The most files kept open: the built-in one, the user's, and one more a test or an
    /// agent asks for.
    const MOST: usize = 3;
    static OPEN: Mutex<Vec<(Seen, Arc<PackedFile>)>> = Mutex::new(Vec::new());
    let meta = std::fs::metadata(path).map_err(|e| format!("it can't be read: {e}"))?;
    let seen = (path.to_owned(), meta.len(), meta.modified().ok());
    let mut open = locked(&OPEN);
    if let Some((_, file)) = open.iter().find(|(other, _)| *other == seen) {
        return Ok(file.clone());
    }
    let file = Arc::new(PackedFile::new(Collection::open(path)?));
    open.retain(|(other, _)| other.0 != path);
    if open.len() >= MOST {
        open.remove(0);
    }
    open.push((seen, file.clone()));
    Ok(file)
}

/// The collection that is the Library at `root`, when it is one file and not a folder.
pub(crate) fn opened_at(root: &Path) -> Option<Arc<PackedFile>> {
    let is_one = root
        .extension()
        .is_some_and(|e| e == super::COLLECTION_EXTENSION);
    match is_one && root.is_file() {
        true => opened(root).ok(),
        false => None,
    }
}
