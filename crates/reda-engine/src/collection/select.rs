//! Which Parts go into a collection, and everything they need.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use reda_library::work;
use reda_model::{LibraryInfo, Part, Uuid};

use super::definition::{Definition, Filter};
use crate::logo::{LogoFile, Of};
use crate::resolve::{
    Entry, NOT_PACKED, Pin, RecordKind, Revision, Snapshot, library_info, library_pins, part_of,
};

/// How many Parts or Libraries one message names.
const NAMED: usize = 8;

/// An editable Library to take Parts from, as `library.resolve` last accepted it.
#[derive(Debug)]
pub struct Input {
    pub info: LibraryInfo,
    pub(crate) state: Snapshot,
    /// The Libraries it is pinned to.
    needs: Vec<Uuid>,
}

impl Input {
    /// The revision of the accepted state.
    pub fn revision(&self) -> &str {
        &self.state.revision
    }
}

/// The accepted states of the Libraries in `folders`, every file of theirs checked, by UUID:
/// neither the folders nor their order matter.
pub fn inputs(folders: &[PathBuf]) -> Result<Vec<Input>, String> {
    let mut out: Vec<Input> = Vec::new();
    for folder in folders {
        let input = input(folder).map_err(|why| format!("{}: {why}", folder.display()))?;
        if let Some(other) = out.iter().find(|i| i.info.uuid == input.info.uuid) {
            return Err(format!(
                "two of the folders hold Library {} ({}); give each Library once",
                other.info.name, other.info.uuid
            ));
        }
        out.push(input);
    }
    if out.is_empty() {
        return Err("give the folder of at least one Library to take Parts from".into());
    }
    out.sort_by_key(|i| i.info.uuid);
    Ok(out)
}

fn input(folder: &Path) -> Result<Input, String> {
    let info = library_info(folder)?;
    let state = Snapshot::load(folder)
        .map_err(|why| format!("its accepted state is damaged; resolve the Library again: {why}"))?
        .ok_or("nothing in it was accepted yet; run library.resolve on it first")?;
    let needs = library_pins(&state)?;
    Ok(Input { info, state, needs })
}

/// A Part that goes in, and which input it comes from.
#[derive(Debug)]
pub(crate) struct Chosen {
    pub input: usize,
    pub pin: Pin,
    pub family: Option<Uuid>,
    /// As the Library lists it. The rest is read again where it is needed.
    pub name: String,
    /// How much of a page it takes.
    pub weight: u64,
}

/// What goes into a collection.
#[derive(Debug)]
pub struct Selection {
    pub inputs: Vec<Input>,
    /// By UUID.
    pub(crate) parts: Vec<Chosen>,
    /// Every record the Parts need, themselves too, and the input to read it from.
    pub(crate) records: BTreeMap<Pin, usize>,
    /// The manufacturers' logos on the Parts, by UUID; none unless the definition turns them
    /// on.
    pub(crate) logos: Vec<LogoFile>,
}

impl Selection {
    /// Puts those of `logos` in that are on one of the Parts.
    pub(crate) fn with_logos(mut self, logos: Vec<LogoFile>) -> Result<Selection, String> {
        if logos.is_empty() {
            return Ok(self);
        }
        let on = work::each(&self.parts, |chosen| -> Result<_, String> {
            let needs = &self.entry(&chosen.pin).1.dependencies;
            let is_shape = |pin: &&Pin| self.entry(pin).1.kind == RecordKind::Shape;
            let shape = needs.iter().find(is_shape).map(|pin| pin.id);
            Ok(match chosen.family.zip(shape) {
                // As the record of its look asks (`resolve/look.rs`).
                Some((family, shape)) => {
                    let part = self.part(chosen)?;
                    Some((part.fields.get("manufacturer").to_owned(), family, shape))
                }
                None => None,
            })
        });
        let on: Vec<Option<_>> = on.into_iter().collect::<Result<_, String>>()?;
        let on: BTreeSet<(String, Uuid, Uuid)> = on.into_iter().flatten().collect();
        let mut logos = logos;
        logos.retain(|file| {
            on.iter().any(|(manufacturer, family, shape)| {
                file.logo.is_on(Of {
                    manufacturer,
                    family: *family,
                    shape: *shape,
                })
            })
        });
        self.logos = logos;
        Ok(self)
    }

    /// The Part `chosen`, read again.
    pub(crate) fn part(&self, chosen: &Chosen) -> Result<Part, String> {
        let (state, entry) = self.entry(&chosen.pin);
        let part = part_of(entry, &state.bytes(entry)?);
        Ok(part
            .map_err(|why| format!("Part {}: {why}", chosen.pin.id))?
            .1)
    }

    pub(crate) fn entry(&self, pin: &Pin) -> (&Snapshot, &Entry) {
        let state = &self.inputs[self.records[pin]].state;
        (state, &state.entries[pin])
    }

    /// How many Parts go in.
    pub fn len(&self) -> usize {
        self.parts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }
}

/// How many Parts are read at once.
const AT_ONCE: usize = 4096;

/// What filters go by of one Part.
struct Facts {
    library: Uuid,
    family: Option<Uuid>,
    part: Part,
}

fn takes(filter: &Filter, facts: &Facts) -> bool {
    fn within<T: PartialEq>(list: Option<&Vec<T>>, value: Option<&T>) -> bool {
        list.is_none_or(|list| value.is_some_and(|v| list.contains(v)))
    }
    let text = |name: &str| reda_model::text::display(facts.part.fields.get(name)).to_string();
    within(filter.library.as_ref(), Some(&facts.library))
        && within(filter.family.as_ref(), facts.family.as_ref())
        && within(filter.part.as_ref(), Some(&facts.part.uuid))
        && within(
            filter.component_type.as_ref(),
            Some(&facts.part.component_type),
        )
        && within(filter.manufacturer.as_ref(), Some(&text("manufacturer")))
        && within(filter.category.as_ref(), Some(&text("Category")))
}

/// The Parts of `inputs` that `definition` asks for, with all they need. `Err` when it asks
/// for something that isn't there, for nothing at all, or leaves out what a Part needs.
pub fn select(definition: &Definition, inputs: Vec<Input>) -> Result<Selection, String> {
    let excluded: BTreeSet<Uuid> = (definition.exclude.iter())
        .flat_map(|f| f.whole_libraries().iter().copied())
        .collect();
    pinned(definition, &inputs, &excluded)?;

    let mut named = Named::of(definition);
    let mut parts: BTreeMap<Uuid, Chosen> = BTreeMap::new();
    for (i, input) in inputs.iter().enumerate() {
        named.libraries.remove(&input.info.uuid);
        let read = |entry: &&Entry| {
            let part = part_of(entry, &input.state.bytes(entry)?);
            part.map_err(|why| format!("Part {}: {why}", entry.pin.id))
        };
        let is_part = |e: &&Entry| matches!(e.kind, RecordKind::Part | RecordKind::FamilyPart);
        let all: Vec<&Entry> = input.state.entries.values().filter(is_part).collect();
        // Some at a time: a million Parts don't fit in memory whole.
        let some = all.chunks(AT_ONCE);
        let all = some.flat_map(|some| some.iter().zip(work::each(some, read)));
        for (entry, part) in all {
            let (family, part) = part?;
            let facts = Facts {
                library: input.info.uuid,
                family,
                part,
            };
            named.found(&facts);
            if !(definition.include.iter()).any(|f| takes(f, &facts))
                || (definition.exclude.iter()).any(|f| takes(f, &facts))
            {
                continue;
            }
            if entry.kind == RecordKind::Part && facts.part.appearance.is_some() {
                return Err(format!(
                    "Part {} ({}) {NOT_PACKED}",
                    facts.part.name, entry.pin.id
                ));
            }
            let chosen = Chosen {
                input: i,
                pin: entry.pin.clone(),
                family: facts.family,
                weight: super::build::weight(&facts.part),
                name: facts.part.name,
            };
            match parts.get(&entry.pin.id) {
                Some(first) if first.pin != chosen.pin => {
                    let [a, b] = [first.input, i].map(|i| &inputs[i].info.name);
                    return Err(format!(
                        "Part {} ({}) is in Library {a} and, otherwise, in Library {b}; \
                         exclude it from one",
                        chosen.name, entry.pin.id
                    ));
                }
                Some(_) => {}
                None => {
                    parts.insert(entry.pin.id, chosen);
                }
            }
        }
    }
    named.unresolved()?;
    if parts.is_empty() {
        return Err("no Part of these Libraries matches the definition".into());
    }
    let parts: Vec<Chosen> = parts.into_values().collect();
    let records = needed(&parts, &inputs, &excluded)?;
    Ok(Selection {
        inputs,
        parts,
        records,
        logos: Vec::new(),
    })
}

/// Holds the Libraries a definition pins, and those the inputs are pinned to, against what
/// is there and what it leaves out.
fn pinned(
    definition: &Definition,
    inputs: &[Input],
    excluded: &BTreeSet<Uuid>,
) -> Result<(), String> {
    for pin in &definition.dependencies {
        let id = pin.library;
        if excluded.contains(&id) {
            return Err(format!(
                "the definition needs Library {id} in `dependencies` and leaves it out in \
                 `exclude`"
            ));
        }
        let input = (inputs.iter()).find(|i| i.info.uuid == id);
        let input = input.ok_or_else(|| {
            format!("the definition needs Library {id}, which is in none of the folders")
        })?;
        if input.revision() != pin.revision {
            return Err(format!(
                "the definition needs Library {} at {}, and it is at {}",
                input.info.name,
                pin.revision,
                input.revision()
            ));
        }
    }
    for input in inputs {
        let there = |id: &Uuid| inputs.iter().any(|i| i.info.uuid == *id);
        let gone = |id: &&Uuid| excluded.contains(*id) && !there(id);
        // Its own Parts don't matter when it is left out too.
        if !excluded.contains(&input.info.uuid)
            && let Some(id) = input.needs.iter().find(gone)
        {
            return Err(format!(
                "the definition leaves out Library {id}, which Library {} needs",
                input.info.name
            ));
        }
    }
    Ok(())
}

/// Every record `parts` need.
fn needed(
    parts: &[Chosen],
    inputs: &[Input],
    excluded: &BTreeSet<Uuid>,
) -> Result<BTreeMap<Pin, usize>, String> {
    let mut out: BTreeMap<Pin, usize> = BTreeMap::new();
    // Which record of a UUID is taken: two revisions of a Symbol or a Footprint in one
    // Library can't both be the one with that UUID.
    let mut elements: BTreeMap<Uuid, (Revision, &str)> = BTreeMap::new();
    for chosen in parts {
        let input = &inputs[chosen.input];
        let mut open = vec![&chosen.pin];
        while let Some(pin) = open.pop() {
            if out.contains_key(pin) {
                continue;
            }
            let entry = &input.state.entries[pin];
            let owner = inputs.iter().find(|i| {
                excluded.contains(&i.info.uuid)
                    && input.needs.contains(&i.info.uuid)
                    && i.state.entries.contains_key(pin)
            });
            if let Some(owner) = owner {
                return Err(format!(
                    "Part {} ({}) needs the {} {} of Library {}, which the definition leaves out",
                    chosen.name,
                    chosen.pin.id,
                    entry.kind.name(),
                    pin.id,
                    owner.info.name
                ));
            }
            if matches!(entry.kind, RecordKind::Symbol | RecordKind::Footprint) {
                let own = (pin.revision.clone(), input.info.name.as_str());
                if let Some((revision, library)) = elements.insert(pin.id, own)
                    && revision != pin.revision
                {
                    return Err(format!(
                        "Libraries {library} and {} hold {} {} in two revisions, and a \
                         collection has one; resolve them against the same one",
                        input.info.name,
                        entry.kind.name(),
                        pin.id
                    ));
                }
            }
            out.insert(pin.clone(), chosen.input);
            open.extend(&entry.dependencies);
        }
    }
    Ok(out)
}

/// The UUIDs a definition names, until they are found.
struct Named {
    libraries: BTreeSet<Uuid>,
    families: BTreeSet<Uuid>,
    parts: BTreeSet<Uuid>,
}

impl Named {
    fn of(definition: &Definition) -> Named {
        let filters = || definition.include.iter().chain(&definition.exclude);
        let all = |of: fn(&Filter) -> Option<&Vec<Uuid>>| {
            filters().filter_map(of).flatten().copied().collect()
        };
        // One that is left out needn't be there.
        let libraries = (definition.include.iter()).filter_map(|f| f.library.as_ref());
        Named {
            libraries: libraries.flatten().copied().collect(),
            families: all(|f| f.family.as_ref()),
            parts: all(|f| f.part.as_ref()),
        }
    }

    fn found(&mut self, facts: &Facts) {
        self.parts.remove(&facts.part.uuid);
        if let Some(family) = &facts.family {
            self.families.remove(family);
        }
    }

    fn unresolved(self) -> Result<(), String> {
        for (what, left) in [
            ("Library", self.libraries),
            ("family", self.families),
            ("Part", self.parts),
        ] {
            if !left.is_empty() {
                let more = left.len().saturating_sub(NAMED);
                let ids: Vec<String> = left.iter().take(NAMED).map(Uuid::to_string).collect();
                let more = match more {
                    0 => String::new(),
                    n => format!(" and {n} more"),
                };
                return Err(format!(
                    "the definition names {what} {}{more}, which none of the Libraries has",
                    ids.join(", ")
                ));
            }
        }
        Ok(())
    }
}
