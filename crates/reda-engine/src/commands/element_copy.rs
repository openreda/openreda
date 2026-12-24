//! `library.element.copy`: Copy to Library… and Duplicate in the Library panel, for
//! Symbols, Footprints, Parts and Board Templates.

use std::path::PathBuf;

use reda_command::{Command, CommandError, Context, Kind, Meta, PartSource, Registry};
use reda_library::{ElementKind, Library, copy_element, free_name};
use reda_model::{LibraryElement, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::extract::{ExtractedElement, note_on};
use crate::format::library::write_element;
use crate::library::{
    DiskParts, element_file, embed_models, scan_registered, writable_library, write_new_element,
};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(ElementCopy);
}

pub struct ElementCopy;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ElementCopyParams {
    /// The Symbol, Footprint, Part or Board Template to copy, from any registered Library.
    pub element: Uuid,
    /// The writable Library to copy it into; its own Library duplicates it.
    pub library: Uuid,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ElementCopyResult {
    /// The copy's new UUID.
    pub element: Uuid,
    pub kind: ElementKind,
    /// The copy's name: the original's, with `_1`, `_2`… added when that is taken.
    pub name: String,
    /// The file written.
    pub path: PathBuf,
    /// The Symbol and Footprints written with a Part that a family makes or that is in a
    /// Library collection. Those the Library already had from an earlier copy aren't here.
    pub brought: Vec<ExtractedElement>,
    /// What the copy can't do that the original can: a Part copied from a family can't go
    /// into a collection. Left out when there is nothing to say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Command for ElementCopy {
    const META: Meta = Meta {
        id: "library.element.copy",
        title: "Copy to Library",
        description: "Copies a Symbol, Footprint, Part or Board Template into a writable \
                      registered Library under a new UUID, adding `_1`, `_2`… to a name \
                      already taken there. A copied Part still references its original \
                      Symbol and Footprints, since Parts can reference across Libraries. \
                      One that a family makes, or from a Library collection, brings the \
                      Symbol and Footprints it was accepted with instead, with the Model \
                      its family gives it, unless the Library has them from an earlier \
                      copy; `brought` lists those written. A copied Board Template \
                      carries its own Part copies. A Footprint's Models go with it into \
                      the Library's `models/`, and so does the record of what a Part of a \
                      family prints. A Part with that record can't go into a collection from \
                      its new Library, which `note` says.",
        category: "library",
        icon: "duplicate",
        kind: Kind::File,
    };
    type Params = ElementCopyParams;
    type Output = ElementCopyResult;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ElementCopyParams,
    ) -> Result<ElementCopyResult, CommandError> {
        let uuid = cx.new_id();
        let index = scan_registered(cx.session()?);
        let original = index.element(p.element).ok_or_else(|| {
            CommandError::not_found(format!("no registered Library holds element {}", p.element))
        })?;
        let kind = ElementKind::of(&original);
        let library = writable_library(&index, p.library, kind)?;
        let name = name_in(library, &original);
        let mut copy = copy_element(&original, uuid, &name);
        let mut brought = Vec::new();
        let made = index.accepted_part(p.element);
        if let LibraryElement::Part(part) = &original
            && (made.is_some() || part.appearance.is_some())
        {
            // The records of its Model and of how it looks are in its own Library's accepted
            // state, or in the file: this keeps them in the session, for `embed_models`.
            DiskParts::new(cx.session()?).part(part.uuid)?;
        }
        if let (LibraryElement::Part(accepted), LibraryElement::Part(part)) = (&original, &mut copy)
            && made.is_some()
        {
            let missing = |what: &str, id: Uuid| {
                CommandError::not_found(format!("no registered Library holds {what} {id}"))
            };
            if let Some(id) = accepted.symbol {
                let symbol = index.symbol_of(accepted);
                let symbol = symbol.ok_or_else(|| missing("Symbol", id))?.clone();
                let symbol = LibraryElement::Symbol(symbol);
                part.symbol = Some(bring(cx, library, &symbol, &mut brought)?);
            }
            for footprint in &mut part.footprints {
                let own = index.footprint_of(accepted, *footprint);
                let own = own.ok_or_else(|| missing("Footprint", *footprint))?.clone();
                let own = LibraryElement::Footprint(own);
                *footprint = bring(cx, library, &own, &mut brought)?;
            }
        }
        embed_models(cx.session()?, library, &copy)?;
        let path = write_new_element(library, &copy)?;
        let note = note_on(&copy);
        Ok(ElementCopyResult {
            element: uuid,
            kind,
            name,
            path,
            brought,
            note,
        })
    }
}

/// The name a copy of `element` gets in `library`: its own, else with the first free suffix.
fn name_in(library: &Library, element: &LibraryElement) -> String {
    free_name(element.name(), |name| {
        let candidate = copy_element(element, element.uuid(), name);
        library.holds_name(ElementKind::of(element), name)
            || element_file(library, &candidate).exists()
    })
}

/// The UUID in `library` of the Symbol or Footprint `element`, which is written there, with
/// its Models, unless it is there already under its own UUID or as an earlier copy.
fn bring(
    cx: &mut Context<'_>,
    library: &Library,
    element: &LibraryElement,
    brought: &mut Vec<ExtractedElement>,
) -> Result<Uuid, CommandError> {
    if let Some(there) = same_in(library, element)? {
        return Ok(there);
    }
    let uuid = cx.new_id();
    let name = name_in(library, element);
    let copy = copy_element(element, uuid, &name);
    embed_models(cx.session()?, library, &copy)?;
    let path = write_new_element(library, &copy)?;
    brought.push(ExtractedElement {
        element: uuid,
        kind: ElementKind::of(&copy),
        name,
        path,
    });
    Ok(uuid)
}

/// The Symbol or Footprint of `library` that says what `element` does, its UUID and the
/// suffix of its name aside.
fn same_in(library: &Library, element: &LibraryElement) -> Result<Option<Uuid>, CommandError> {
    let written =
        |e: &LibraryElement| write_element(e).map_err(|e| CommandError::internal(e.to_string()));
    let wanted = written(element)?;
    let others: Vec<LibraryElement> = match element {
        LibraryElement::Symbol(symbol) => (library.symbols.values())
            .filter(|s| s.name.starts_with(&symbol.name))
            .cloned()
            .map(LibraryElement::Symbol)
            .collect(),
        LibraryElement::Footprint(footprint) => (library.footprints.values())
            .filter(|f| f.name.starts_with(&footprint.name))
            .cloned()
            .map(LibraryElement::Footprint)
            .collect(),
        LibraryElement::Part(_) | LibraryElement::BoardTemplate(_) => Vec::new(),
    };
    for other in others {
        if written(&copy_element(&other, element.uuid(), element.name()))? == wanted {
            return Ok(Some(other.uuid()));
        }
    }
    Ok(None)
}
