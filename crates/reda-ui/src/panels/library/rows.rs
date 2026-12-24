//! What the Library panel lists: its mode (Parts to place, or a Library's elements beside
//! a Library editor tab), the rows a search finds in that mode, and each Part row's
//! Library Status over the open Project ("3 placed, 1 differs").

use std::collections::BTreeMap;

use reda_engine::Engine;
use reda_engine::library::{ElementKind, LibraryIndex, Matches, SearchHit, SearchQuery};
use reda_engine::model::{ComponentType, Uuid};
use reda_engine::schematic::{ComponentStatus, LibraryStatus};

use super::Placing;
use crate::tr;

/// What the panel lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Parts to place in the active Document (or nowhere).
    Place(Placing),
    /// Beside a Library editor tab: the Symbols, Footprints, Parts and Board Templates of
    /// that element's Library.
    Library(Uuid),
}

/// One row: a Part, or in Library mode also a Symbol, Footprint or Board Template.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub kind: ElementKind,
    pub uuid: Uuid,
    pub name: String,
    /// The name of the Library that holds it, and that Library.
    pub library_name: String,
    pub library: Uuid,
    /// Whether nothing can be written into that Library.
    pub read_only: bool,
    /// A Part's Value.
    pub value: String,
    /// A Part's datasheet.
    pub datasheet: String,
    /// A Part's Footprints, the default first.
    pub footprints: Vec<Uuid>,
}

impl Entry {
    /// The row's accessible label: the name, with the kind in front in Library mode.
    pub fn label(&self, mode: Mode) -> String {
        match mode {
            Mode::Place(_) => self.name.clone(),
            Mode::Library(_) => {
                let kind = match self.kind {
                    ElementKind::Symbol => tr!("library-kind-symbol"),
                    ElementKind::Footprint => tr!("library-kind-footprint"),
                    ElementKind::Part => tr!("library-kind-part"),
                    ElementKind::BoardTemplate => tr!("library-kind-board-template"),
                };
                format!("{kind}: {}", self.name)
            }
        }
    }

    /// The row's text: the label, with a Part's Value after it when it says more.
    pub fn text(&self, mode: Mode) -> String {
        let label = self.label(mode);
        match self.value.is_empty() || self.value == self.name {
            true => label,
            false => format!("{label} · {}", self.value),
        }
    }
}

/// A Symbol, Footprint or Board Template a search found.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Named {
    kind: ElementKind,
    uuid: Uuid,
    name: String,
}

/// What a search found, in the order it is listed. A row is only made when it is shown: a
/// list may have a million.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The Symbols and Footprints, before the Parts.
    elements: Vec<Named>,
    parts: Matches,
    /// The Board Templates, after them.
    templates: Vec<Named>,
}

/// What a search finds in `mode`: on a sheet the Parts with a Symbol, on the board
/// Mechanical Parts; in Library mode that Library's Symbols, Footprints, Parts and Board
/// Templates, in that order, each kind sorted by name. Symbols, Footprints and templates
/// have no fields, so only plain and `name:` words reach them, and the Component Type
/// filter only Parts. Board Templates are listed only in Library mode.
pub fn found(index: &LibraryIndex, mode: Mode, query: &SearchQuery) -> Found {
    let mut query = query.clone();
    let library = match mode {
        Mode::Place(target) => {
            match target {
                Placing::Sheet(_) => query.placeable = true,
                Placing::Board(_) => {
                    let mechanical = ComponentType::Mechanical;
                    if query.component_type.is_some_and(|t| t != mechanical) {
                        return Found::default();
                    }
                    query.component_type = Some(mechanical);
                }
                Placing::Nowhere => {}
            }
            return Found {
                parts: index.find(&query),
                ..Found::default()
            };
        }
        Mode::Library(uuid) => index.library(uuid),
    };
    let Some(library) = library else {
        return Found::default();
    };
    query.library = Some(library.info.uuid);
    let parts = index.find(&query);
    if query.component_type.is_some() {
        return Found {
            parts,
            ..Found::default()
        };
    }
    let named = |mut named: Vec<Named>| {
        named.sort_by(|a, b| (a.kind as u8, &a.name, a.uuid).cmp(&(b.kind as u8, &b.name, b.uuid)));
        named
    };
    let one = |kind: ElementKind, name: &str, uuid: Uuid| Named {
        kind,
        uuid,
        name: name.to_owned(),
    };
    let elements = (index.element_names())
        .filter(|(l, _, _, name)| l.info.uuid == library.info.uuid && query.matches_name(name))
        .map(|(_, kind, uuid, name)| one(kind, name, uuid));
    let templates = (library.board_templates.values())
        .filter(|t| query.matches_name(&t.name))
        .map(|t| one(ElementKind::BoardTemplate, &t.name, t.uuid));
    Found {
        elements: named(elements.collect()),
        parts,
        templates: named(templates.collect()),
    }
}

impl Found {
    pub fn len(&self) -> usize {
        self.elements.len() + self.parts.len() + self.templates.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The row at `i`; `None` when it is gone or can't be read.
    pub fn entry(&self, index: &LibraryIndex, i: usize) -> Option<Entry> {
        if let Some(named) = self.elements.get(i) {
            return named.entry(index);
        }
        let i = i - self.elements.len();
        if i < self.parts.len() {
            return self.parts.get(index, i).map(part_entry);
        }
        self.templates.get(i - self.parts.len())?.entry(index)
    }

    /// The row of `element`; `None` when the search didn't find it.
    pub fn row_of(&self, index: &LibraryIndex, element: Uuid) -> Option<Entry> {
        let mut named = self.elements.iter().chain(&self.templates);
        match named.find(|n| n.uuid == element) {
            Some(named) => named.entry(index),
            None => {
                let at = self.parts.place(index, element)?;
                self.parts.get(index, at).map(part_entry)
            }
        }
    }
}

impl Named {
    fn entry(&self, index: &LibraryIndex) -> Option<Entry> {
        let library = index.library_of(self.uuid)?;
        Some(Entry {
            kind: self.kind,
            uuid: self.uuid,
            name: self.name.clone(),
            library_name: library.info.name.clone(),
            library: library.info.uuid,
            read_only: library.origin.read_only().is_some(),
            value: String::new(),
            datasheet: String::new(),
            footprints: Vec::new(),
        })
    }
}

fn part_entry(hit: SearchHit<'_>) -> Entry {
    Entry {
        kind: ElementKind::Part,
        uuid: hit.part.uuid(),
        name: hit.part.name().to_owned(),
        library_name: hit.library.info.name.clone(),
        library: hit.library.info.uuid,
        read_only: hit.library.origin.read_only().is_some(),
        value: hit.part.field("value").to_owned(),
        datasheet: hit.part.field("datasheet").to_owned(),
        footprints: hit.part.footprints(),
    }
}

/// How the placed Components of one Part compare with the Libraries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowStatus {
    pub placed: usize,
    pub differs: usize,
    pub missing: usize,
}

impl RowStatus {
    /// "3 placed, 1 differs": what the row shows.
    pub fn text(&self) -> String {
        let mut text = tr!("library-status-placed", count = self.placed);
        if self.differs > 0 {
            text += &tr!("library-status-differs", count = self.differs);
        }
        if self.missing > 0 {
            text += &tr!("library-status-missing", count = self.missing);
        }
        text
    }
}

/// Each Part's [`RowStatus`] from the placed Components' Library Statuses.
pub fn row_statuses(statuses: &[ComponentStatus]) -> BTreeMap<Uuid, RowStatus> {
    let mut rows: BTreeMap<Uuid, RowStatus> = BTreeMap::new();
    for status in statuses {
        let row = rows.entry(status.part).or_default();
        row.placed += 1;
        match status.status {
            LibraryStatus::UpToDate => {}
            LibraryStatus::LibraryDiffers => row.differs += 1,
            LibraryStatus::SourceMissing => row.missing += 1,
        }
    }
    rows
}

/// The Library Statuses of the open Project's placed Components against `index`.
pub fn statuses(engine: &Engine, index: &LibraryIndex) -> BTreeMap<Uuid, RowStatus> {
    engine.project().map_or_else(BTreeMap::new, |p| {
        let alike = engine.likeness();
        row_statuses(&reda_engine::library::library_statuses(p, index, &alike))
    })
}
