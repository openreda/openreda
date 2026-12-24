//! Extract to Library: which elements of a Project's part tables go into a Library.
//!
//! The elements keep their UUIDs, so the Library copy matches the placed one and the
//! Components read Up to Date. Only one version of an element can: the sizes of a
//! family may share a Footprint and differ in the Model on it, so a second version is
//! written under a UUID and a name of its own, and its Part refers to that one. A Footprint
//! copy carries no `generator` block, so an extracted Footprint offers no Regenerate.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::{
    Body, DocumentKind, Footprint, LibraryElement, ModelHash, PartEntry, Project, SchematicSheet,
    Uuid,
};

use crate::copy::{copy_element, free_name};
use crate::index::Library;
use crate::scan::ElementKind;

/// What extracting writes and skips.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtractPlan {
    /// The elements to write, each once: for each part-table entry its Symbol, its
    /// Footprints, then its Part.
    pub write: Vec<LibraryElement>,
    /// The elements the Library already holds, by UUID, each once.
    pub skipped: Vec<LibraryElement>,
}

/// Why nothing can be extracted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtractError {
    /// No sheet of the Project has a Component with this UUID.
    UnknownComponent(Uuid),
    /// The Library already holds the Part of a named Component.
    PartHeld { designator: String, part: String },
    /// Another element of the same kind in the Library, or another element being
    /// extracted, already has this name.
    NameTaken { kind: ElementKind, name: String },
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExtractError::UnknownComponent(uuid) => {
                write!(f, "the Project has no Component {uuid}")
            }
            ExtractError::PartHeld { designator, part } => write!(
                f,
                "the Library already holds Part {part} of {designator}; nothing was extracted"
            ),
            ExtractError::NameTaken { kind, name } => {
                let kind = kind.name();
                write!(
                    f,
                    "another {kind} is already called {name}; nothing was extracted"
                )
            }
        }
    }
}

/// Plans extracting the Components `components` of `project`, by Component UUID, into
/// `library`; with `None`, every Component (Make Project Library).
///
/// Naming a Component whose Part `library` already holds is refused. Otherwise the
/// elements `library` holds by UUID are skipped and listed, and any element whose name
/// another element of its kind already has in `library` refuses the whole extraction.
/// `new_id` gives the UUIDs of further versions of one element.
pub fn plan_extract(
    project: &Project,
    components: Option<&[Uuid]>,
    library: &Library,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Result<ExtractPlan, ExtractError> {
    let sheets: Vec<&SchematicSheet> = project
        .documents()
        .filter(|d| d.kind == DocumentKind::Schematic)
        .filter_map(|d| project.schematic_sheet(d.uuid))
        .collect();
    let entries: Vec<(&SchematicSheet, &PartEntry)> = match components {
        None => sheets
            .iter()
            .flat_map(|sheet| sheet.parts().map(move |e| (*sheet, e)))
            .collect(),
        Some(components) => {
            let mut entries = vec![];
            for &component in components {
                let (sheet, unit) = sheets
                    .iter()
                    .find_map(|s| {
                        s.units()
                            .find(|u| u.component.uuid == component)
                            .map(|u| (*s, u))
                    })
                    .ok_or(ExtractError::UnknownComponent(component))?;
                let entry = sheet
                    .part(unit.part)
                    .ok_or(ExtractError::UnknownComponent(component))?;
                if library.holds(entry.part.uuid) {
                    return Err(ExtractError::PartHeld {
                        designator: unit.designator.clone(),
                        part: entry.part.name.clone(),
                    });
                }
                entries.push((sheet, entry));
            }
            entries
        }
    };

    let mut plan = ExtractPlan::default();
    let mut versions = Versions {
        library,
        known: BTreeMap::new(),
        parts: BTreeSet::new(),
        names: BTreeSet::new(),
    };
    for (sheet, entry) in entries {
        let mut part = entry.part.clone();
        // A Part that isn't written keeps what the Library, or the first copy of it, has.
        let first = versions.parts.insert(part.uuid);
        let written = first && !library.holds(part.uuid);
        let symbol = LibraryElement::Symbol(entry.symbol.clone());
        let symbol = versions.add(symbol, written, new_id, &mut plan)?;
        if part.symbol.is_some() {
            part.symbol = Some(symbol);
        }
        let copies = entry.footprints.iter().filter_map(|c| sheet.footprint(*c));
        for copy in copies {
            let own = copy.footprint.uuid;
            let footprint = LibraryElement::Footprint(copy.footprint.as_copied());
            let uuid = versions.add(footprint, written, new_id, &mut plan)?;
            for named in part.footprints.iter_mut().filter(|f| **f == own) {
                *named = uuid;
            }
        }
        if first {
            versions.add(LibraryElement::Part(part), false, new_id, &mut plan)?;
        }
    }
    Ok(plan)
}

/// The elements met so far, and what became of each.
struct Versions<'a> {
    library: &'a Library,
    /// By the UUID in the part table: each version, and its UUID in the Library.
    known: BTreeMap<Uuid, Vec<(LibraryElement, Uuid)>>,
    parts: BTreeSet<Uuid>,
    names: BTreeSet<(ElementKind, String)>,
}

impl Versions<'_> {
    /// Plans `element`, and gives the UUID it has in the Library. When another version of it
    /// has its own there, it gets a new one if it is for a Part that is `written`.
    fn add(
        &mut self,
        mut element: LibraryElement,
        written: bool,
        new_id: &mut dyn FnMut() -> Uuid,
        plan: &mut ExtractPlan,
    ) -> Result<Uuid, ExtractError> {
        let (own, kind) = (element.uuid(), ElementKind::of(&element));
        let known = self.known.entry(own).or_default();
        if let Some((_, uuid)) = known.iter().find(|(version, _)| *version == element) {
            return Ok(*uuid);
        }
        let original = element.clone();
        let held = self.library.holds(own);
        if held && !(written && other_model(self.library, &element)) {
            if known.iter().all(|(_, uuid)| *uuid != own) {
                plan.skipped.push(element);
            }
            known.push((original, own));
            return Ok(own);
        }
        let other = held || !known.is_empty();
        if let Some((_, first)) = known.first().filter(|_| !written) {
            return Ok(*first);
        }
        if other {
            let name = free_name(element.name(), |name| {
                self.library.holds_name(kind, name) || self.names.contains(&(kind, name.to_owned()))
            });
            element = copy_element(&element, new_id(), &name);
        }
        let name = (kind, element.name().to_owned());
        if self.library.holds_name(kind, &name.1) || !self.names.insert(name) {
            return Err(ExtractError::NameTaken {
                kind,
                name: element.name().to_owned(),
            });
        }
        let uuid = element.uuid();
        known.push((original, uuid));
        plan.write.push(element);
        Ok(uuid)
    }
}

/// Whether `library` has the Footprint `element` with other Models on it. That it was
/// changed there otherwise is what the Library is for.
fn other_model(library: &Library, element: &LibraryElement) -> bool {
    let LibraryElement::Footprint(footprint) = element else {
        return false;
    };
    let models = |f: &Footprint| -> Vec<ModelHash> {
        let models = f.bodies.iter().filter_map(|body| match body {
            Body::Model(model) => Some(model.model.clone()),
            Body::Extruded(_) => None,
        });
        models.collect()
    };
    let there = library.footprints.get(&footprint.uuid);
    there.is_some_and(|there| models(there) != models(footprint))
}
