//! Building a collection: every record of a [`Selection`] packed into one file, in an order
//! that only the records decide. The file is read back and checked before it takes the place
//! of the last one.

use std::io::{Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use reda_command::CommandError;
use reda_library::{ElementKind, ElementPage, Page, Summary, paged, work};
use reda_model::{Part, Uuid};
use reda_package::sha256_hex;

use super::container::{
    self, Block, BlockKind, GROUP, GROUP_LIMIT, HEADER, Head, Key, PAGE, RECORDS, SINGLE_LIMIT,
};
use super::definition::Definition;
use super::lock::Lock;
use super::read::{Report, verify};
use super::select::{Chosen, Selection};
use super::{CONTAINER_FORMAT, content};
use crate::library::{footprint_in, symbol_in};
use crate::logo::LogoFile;
use crate::resolve::{Pin, RecordKind};

/// How many bytes of records or texts share a block: well below [`GROUP_LIMIT`], for the
/// list that comes with them.
const SHARED: u64 = GROUP_LIMIT / 2;

/// How many blocks are packed before they are written.
const AT_ONCE: usize = 64;

/// About how much of a page a Part takes.
pub(super) fn weight(part: &Part) -> u64 {
    let texts = part.fields.values().map(str::len).sum::<usize>();
    let names = part.fields.custom.iter().map(|f| f.name.len());
    let ids = 64 * (2 + part.footprints.len());
    (part.name.len() + texts + names.sum::<usize>() + ids) as u64
}

/// The name of a Symbol or a Footprint, from its record.
pub(super) fn name_of(
    kind: RecordKind,
    bytes: &[u8],
) -> Result<Option<(ElementKind, String)>, String> {
    let path = Path::new(kind.file());
    Ok(match kind {
        RecordKind::Symbol => Some((ElementKind::Symbol, symbol_in(path, bytes)?.name)),
        RecordKind::Footprint => Some((ElementKind::Footprint, footprint_in(path, bytes)?.name)),
        _ => None,
    })
}

/// The pages of Parts, which come by name and then UUID with their [`weight`]s.
pub(super) fn pages(parts: impl IntoIterator<Item = (Uuid, u64)>) -> Vec<Range<usize>> {
    paged(parts, SHARED)
}

/// The pages of the Symbols and Footprints `items`, which come by UUID with how much of a
/// page each takes.
pub(super) fn element_pages(items: &[(Uuid, u64)]) -> Result<Vec<(String, Range<usize>)>, String> {
    container::partition(items, PAGE, SHARED).map_err(|id| format!("{id} has too much text"))
}

/// The groups of `items`, which come by UUID with their sizes.
pub(super) fn groups(items: &[(Uuid, u64)]) -> Result<Vec<(String, Range<usize>)>, String> {
    container::partition(items, GROUP, SHARED).map_err(|id| format!("record {id} is too large"))
}

/// What a block will hold.
enum Job<'a> {
    /// The page of some Parts, and its summary for the block that takes it.
    Parts(Vec<&'a Chosen>, Kept),
    Summary(Vec<&'a Chosen>, Kept),
    Elements(Vec<(Uuid, ElementKind, String)>),
    Records(RecordKind, Vec<&'a Pin>),
    Logo(&'a LogoFile),
}

/// The summary of a page, from whichever of its two blocks is made first: its Parts are
/// then read once.
type Kept = Arc<OnceLock<Result<Vec<u8>, String>>>;

struct Planned<'a> {
    kind: BlockKind,
    key: Key,
    job: Job<'a>,
}

fn plan(selection: &Selection) -> Result<Vec<Planned<'_>>, String> {
    let mut out = Vec::new();
    let mut parts: Vec<&Chosen> = selection.parts.iter().collect();
    parts.sort_by(|a, b| (&a.name, a.pin.id).cmp(&(&b.name, b.pin.id)));
    let pages = pages(parts.iter().map(|p| (p.pin.id, p.weight)));
    let kept: Vec<Kept> = pages.iter().map(|_| Kept::default()).collect();
    for kind in [BlockKind::Parts, BlockKind::Summary] {
        out.extend(pages.iter().zip(&kept).map(|(range, kept)| {
            let own = parts[range.clone()].to_vec();
            Planned {
                kind,
                key: Key::From(own[0].pin.id),
                job: match kind {
                    BlockKind::Parts => Job::Parts(own, kept.clone()),
                    _ => Job::Summary(own, kept.clone()),
                },
            }
        }));
    }
    let pins = |kind: RecordKind| -> Vec<&Pin> {
        let all = selection.records.keys();
        all.filter(|pin| selection.entry(pin).1.kind == kind)
            .collect()
    };
    let mut elements = Vec::new();
    for kind in [RecordKind::Symbol, RecordKind::Footprint] {
        let pins = pins(kind);
        let named = work::each(&pins, |pin| -> Result<_, String> {
            let (state, entry) = selection.entry(pin);
            let (kind, name) = name_of(kind, &state.bytes(entry)?)?.ok_or("it has no name")?;
            Ok((pin.id, kind, name))
        });
        elements.extend(named.into_iter().collect::<Result<Vec<_>, _>>()?);
    }
    elements.sort();
    let weights: Vec<(Uuid, u64)> = (elements.iter())
        .map(|(id, _, name)| (*id, 64 + name.len() as u64))
        .collect();
    for (prefix, range) in element_pages(&weights)? {
        out.push(Planned {
            kind: BlockKind::Elements,
            key: Key::Prefix(prefix),
            job: Job::Elements(elements[range].to_vec()),
        });
    }
    for kind in RECORDS {
        let pins = pins(kind);
        let block = BlockKind::Records(kind);
        if block.is_single() {
            out.extend(pins.into_iter().map(|pin| Planned {
                kind: block,
                key: Key::One(pin.clone()),
                job: Job::Records(kind, vec![pin]),
            }));
            continue;
        }
        let sizes = work::each(&pins, |pin| {
            let (state, entry) = selection.entry(pin);
            state.length(entry).map(|length| (pin.id, length))
        });
        let sizes = sizes.into_iter().collect::<Result<Vec<_>, _>>()?;
        for (prefix, range) in groups(&sizes)? {
            out.push(Planned {
                kind: block,
                key: Key::Prefix(prefix),
                job: Job::Records(kind, pins[range].to_vec()),
            });
        }
    }
    out.extend(selection.logos.iter().map(|file| Planned {
        kind: BlockKind::Logo,
        key: Key::One(file.pin.clone()),
        job: Job::Logo(file),
    }));
    Ok(out)
}

/// The page of `chosen`, whose records are read again: a million Parts don't stay in memory.
fn listed(selection: &Selection, chosen: &[&Chosen]) -> Result<Page, String> {
    let parts = chosen.iter().map(|p| selection.part(p));
    Ok(Page::of(&parts.collect::<Result<Vec<Part>, _>>()?))
}

/// The bytes of a planned block before it is packed.
fn expanded(selection: &Selection, job: &Job<'_>) -> Result<Vec<u8>, String> {
    let page = |value: serde_json::Result<Vec<u8>>| value.map_err(|e| e.to_string());
    match job {
        Job::Parts(parts, summary) => {
            let own = listed(selection, parts)?;
            summary.get_or_init(|| Ok(Summary::of(&own).write()));
            page(serde_json::to_vec(&own))
        }
        Job::Summary(parts, summary) => {
            let made = || Ok(Summary::of(&listed(selection, parts)?).write());
            summary.get_or_init(made).clone()
        }
        Job::Elements(elements) => page(serde_json::to_vec(&ElementPage::of(elements.clone()))),
        Job::Logo(file) => {
            content::free_of_documents("logo.json", &file.bytes)
                .map_err(|why| format!("the logo {} can't go in: {why}", file.logo.name))?;
            Ok(file.bytes.clone())
        }
        Job::Records(kind, pins) => {
            let mut records = Vec::with_capacity(pins.len());
            for pin in pins {
                let (state, entry) = selection.entry(pin);
                let mut files = state.files(entry)?;
                // The main file says which record it is, so it comes first.
                files.sort_by(|a, b| (a.0 != kind.file(), &a.0).cmp(&(b.0 != kind.file(), &b.0)));
                for (name, bytes) in &files {
                    content::allowed(*kind, name, bytes)
                        .map_err(|why| refusal(selection, pin, &why))?;
                }
                let kinds = entry.dependencies.iter();
                let kinds = kinds.map(|p| selection.entry(p).1.kind).collect();
                records.push((entry, kinds, files));
            }
            Ok(container::write_records(&records))
        }
    }
}

/// `why` the record `pin` can't go in, with a Part that needs it.
fn refusal(selection: &Selection, pin: &Pin, why: &str) -> String {
    let mut wanted = vec![pin];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(pin) = wanted.pop() {
        if !seen.insert(pin) {
            continue;
        }
        if let Some(part) = selection.parts.iter().find(|p| p.pin == *pin) {
            return format!("Part {} ({}) can't go in: {why}", part.name, pin.id);
        }
        let users = selection.records.keys();
        wanted.extend(users.filter(|u| selection.entry(u).1.dependencies.contains(pin)));
    }
    format!("record {} can't go in: {why}", pin.id)
}

/// Builds the collection of `definition` from `selection`, which `lock` pins, in the file
/// `output`. `progress` hears how many blocks of how many are packed, and stops the build
/// with its error. Whatever goes wrong, a file that was there stays as it is.
pub fn build(
    selection: &Selection,
    definition: &Definition,
    lock: &Lock,
    output: &Path,
    progress: &dyn Fn(usize, usize) -> Result<(), CommandError>,
) -> Result<Report, CommandError> {
    let name = output.file_name().ok_or_else(|| {
        CommandError::invalid_params("/output", "give the file to write, not a folder")
    })?;
    let mut temporary = std::ffi::OsString::from(".");
    temporary.push(name);
    temporary.push(format!(".{}.tmp", crate::fs::process_id()));
    let temporary = output.with_file_name(temporary);
    let done = write(selection, definition, lock, &temporary, progress)
        .and_then(|()| {
            verify(&temporary).map_err(|why| {
                CommandError::internal(format!("the new file didn't pass its check: {why}"))
            })
        })
        .and_then(|report| {
            std::fs::rename(&temporary, output)
                .map_err(|e| CommandError::rejected(format!("{}: {e}", output.display())))?;
            Ok(report)
        });
    if done.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    done
}

fn write(
    selection: &Selection,
    definition: &Definition,
    lock: &Lock,
    path: &Path,
    progress: &dyn Fn(usize, usize) -> Result<(), CommandError>,
) -> Result<(), CommandError> {
    let io = |e: std::io::Error| CommandError::rejected(format!("{}: {e}", path.display()));
    let plan = plan(selection).map_err(CommandError::rejected)?;
    let mut file = std::io::BufWriter::new(std::fs::File::create(path).map_err(io)?);
    file.write_all(&[0; HEADER]).map_err(io)?;
    let mut blocks: Vec<Block> = Vec::with_capacity(plan.len());
    let mut at = HEADER as u64;
    for some in plan.chunks(AT_ONCE) {
        progress(blocks.len(), plan.len())?;
        let packed = work::each(some, |planned| -> Result<_, String> {
            let expanded = expanded(selection, &planned.job)?;
            let packed = container::pack(&expanded);
            let digest = sha256_hex(&packed);
            Ok((expanded.len() as u64, packed, digest))
        });
        for (planned, packed) in some.iter().zip(packed) {
            let (expanded, packed, digest) = packed.map_err(CommandError::rejected)?;
            let limit = planned.kind.limit();
            if expanded > limit || packed.len() as u64 > limit {
                let what = match planned.kind.is_single() {
                    true => "a Model or resource",
                    false => "a group of records",
                };
                return Err(CommandError::rejected(format!(
                    "{what} has {expanded} bytes, more than the {} a block may have",
                    if planned.kind.is_single() {
                        SINGLE_LIMIT
                    } else {
                        GROUP_LIMIT
                    }
                )));
            }
            file.write_all(&packed).map_err(io)?;
            let end = at + packed.len() as u64;
            blocks.push(Block {
                kind: planned.kind,
                key: planned.key.clone(),
                at: at..end,
                expanded,
                digest,
            });
            at = end;
        }
    }
    let root = container::write_root(&head(selection, definition, lock), &blocks);
    file.write_all(&root).map_err(io)?;
    file.seek(SeekFrom::Start(0)).map_err(io)?;
    (file.write_all(&container::write_header(at, &root))).map_err(io)?;
    let file = file.into_inner().map_err(|e| io(e.into_error()))?;
    file.sync_all().map_err(io)
}

fn head(selection: &Selection, definition: &Definition, lock: &Lock) -> Head {
    Head {
        format: CONTAINER_FORMAT,
        collection: definition.id,
        name: definition.name.clone(),
        publisher: definition.publisher.clone(),
        description: definition.description.clone(),
        version: definition.version.clone(),
        minimum_reda: definition.minimum_reda.clone(),
        required: definition.required.clone(),
        optional: definition.optional.clone(),
        logos: definition.logos,
        parts: selection.len(),
        definition: lock.definition.clone(),
        lock: lock.digest(),
        libraries: lock.libraries.clone(),
    }
}
