//! What a scan found: the Libraries, their elements by UUID, and the problems.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use reda_model::{BoardTemplate, Footprint, LibraryElement, LibraryInfo, Part, Symbol, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::listing::PartRow;
use crate::packed::Packed;
use crate::scan::{ElementKind, FamilyPart, LibraryRoot};

/// How a Library came to be registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The starter Library that ships with REDA. Read-only.
    Starter,
    /// Listed in the user's Preferences.
    User,
    /// Listed in the open Project's `.reda` file.
    Project,
    /// The Library collection: the one that ships with REDA, or the user's own in its
    /// place. Read-only.
    Collection,
}

impl Origin {
    /// Where Libraries of this origin come in the resolution order: Project, user, Starter,
    /// and the one file last, so that an element in a folder is taken from there.
    pub const fn resolution_rank(self) -> u8 {
        match self {
            Origin::Project => 0,
            Origin::User => 1,
            Origin::Starter => 2,
            Origin::Collection => 3,
        }
    }

    /// Why nothing can be written into a Library of this origin, when that is so. Every
    /// place that writes into Libraries asks here.
    pub const fn read_only(self) -> Option<&'static str> {
        match self {
            Origin::Starter => Some("the starter Library is read-only"),
            Origin::Collection => Some("a Library collection is read-only"),
            Origin::User | Origin::Project => None,
        }
    }
}

/// One scanned Library and its elements.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Library {
    pub info: LibraryInfo,
    /// The Library folder, or its one file.
    pub root: PathBuf,
    pub origin: Origin,
    pub symbols: BTreeMap<Uuid, Symbol>,
    pub footprints: BTreeMap<Uuid, Footprint>,
    /// Its Parts: those with a file each, and those its families make.
    pub parts: BTreeMap<Uuid, Part>,
    /// What the Parts its families make were accepted with, by Part.
    pub family_parts: BTreeMap<Uuid, FamilyPart>,
    /// The Board Templates that passed their load checks.
    pub board_templates: BTreeMap<Uuid, BoardTemplate>,
    /// What it holds when it is one file; everything above is empty then.
    pub packed: Option<Packed>,
}

/// A file or folder a scan could not use, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ScanProblem {
    pub path: PathBuf,
    pub message: String,
}

pub(crate) enum Element {
    Symbol(Symbol),
    Footprint(Footprint),
    Part(Part),
    BoardTemplate(BoardTemplate),
}

impl Element {
    fn uuid(&self) -> Uuid {
        match self {
            Element::Symbol(s) => s.uuid,
            Element::Footprint(f) => f.uuid,
            Element::Part(p) => p.uuid,
            Element::BoardTemplate(t) => t.uuid,
        }
    }
}

/// Every scanned Library, in resolution order, with lookups by UUID across them all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryIndex {
    libraries: Vec<Library>,
    /// Every element's Library (an index into `libraries`) and file.
    elements: BTreeMap<Uuid, (usize, PathBuf)>,
    problems: Vec<ScanProblem>,
    /// Which Parts of Library collections a folder holds too, worked out by the first
    /// search: which Library, and the page and row there.
    pub(crate) hidden: OnceLock<Vec<(usize, (usize, usize))>>,
}

impl LibraryIndex {
    /// The Libraries in resolution order: Project, user, Starter, then the one file.
    pub fn libraries(&self) -> impl Iterator<Item = &Library> {
        self.libraries.iter()
    }

    pub fn library(&self, uuid: Uuid) -> Option<&Library> {
        self.libraries.iter().find(|l| l.info.uuid == uuid)
    }

    /// What could not be scanned, in the order it was found, and what could not be read
    /// since of a Library collection.
    pub fn problems(&self) -> Vec<ScanProblem> {
        let mut out = self.problems.clone();
        for (library, packed) in self.packed() {
            out.extend(packed.problems().into_iter().map(|message| ScanProblem {
                path: library.root.clone(),
                message,
            }));
        }
        out
    }

    /// The Libraries that are one file.
    pub(crate) fn packed(&self) -> impl Iterator<Item = (&Library, &Packed)> {
        self.libraries
            .iter()
            .filter_map(|l| Some((l, l.packed.as_ref()?)))
    }

    pub fn symbol(&self, uuid: Uuid) -> Option<&Symbol> {
        let library = self.library_of(uuid)?;
        let packed = || library.packed.as_ref()?.symbol(uuid);
        library.symbols.get(&uuid).or_else(packed)
    }

    pub fn footprint(&self, uuid: Uuid) -> Option<&Footprint> {
        let library = self.library_of(uuid)?;
        let packed = || library.packed.as_ref()?.footprint(uuid);
        library.footprints.get(&uuid).or_else(packed)
    }

    pub fn part(&self, uuid: Uuid) -> Option<&Part> {
        let library = self.library_of(uuid)?;
        let packed = || Some(&library.packed.as_ref()?.part(uuid)?.part);
        library.parts.get(&uuid).or_else(packed)
    }

    /// What the Part `part` was accepted with, when a family's table makes it or it is in
    /// a Library collection.
    pub fn accepted_part(&self, part: Uuid) -> Option<&FamilyPart> {
        let library = self.library_of(part)?;
        let packed = || library.packed.as_ref()?.part(part);
        library.family_parts.get(&part).or_else(packed)
    }

    /// The Part `part` as lists show it, with its Library.
    pub fn row(&self, part: Uuid) -> Option<(&Library, PartRow<'_>)> {
        let library = self.library_of(part)?;
        let packed = || Some(&library.packed.as_ref()?.part(part)?.part);
        let part = library.parts.get(&part).or_else(packed)?;
        Some((library, PartRow::Whole(part)))
    }

    /// The Symbol of `part`: the one it was accepted with ([`LibraryIndex::accepted_part`]),
    /// else the one the Libraries hold now.
    pub fn symbol_of(&self, part: &Part) -> Option<&Symbol> {
        let own = || self.accepted_part(part.uuid)?.symbol.as_deref();
        let symbol = part.symbol?;
        own()
            .filter(|s| s.uuid == symbol)
            .or_else(|| self.symbol(symbol))
    }

    /// The Footprint `footprint` of `part`, as [`LibraryIndex::symbol_of`] finds its Symbol.
    pub fn footprint_of(&self, part: &Part, footprint: Uuid) -> Option<&Footprint> {
        let own = self.accepted_part(part.uuid);
        (own.into_iter().flat_map(|f| &f.footprints))
            .map(Arc::as_ref)
            .find(|f| f.uuid == footprint)
            .or_else(|| self.footprint(footprint))
    }

    /// Why nobody can change the element `uuid` where it is, when that is so: its Library is
    /// read-only, or a family's table makes it.
    pub fn read_only(&self, uuid: Uuid) -> Option<String> {
        let library = self.library_of(uuid)?;
        match library.origin {
            Origin::Starter => {
                return Some("it is in the starter Library, which is read-only".into());
            }
            Origin::Collection => {
                let name = &library.info.name;
                return Some(format!("it is in {name}, one file that is read-only"));
            }
            Origin::User | Origin::Project => {}
        }
        let family = library.family_parts.get(&uuid)?.family?;
        Some(format!(
            "a family makes it from its table; change its row in families/{family}/parts.json \
             and resolve the Library"
        ))
    }

    /// The element with this UUID, whatever its kind, cloned.
    pub fn element(&self, uuid: Uuid) -> Option<LibraryElement> {
        let library = self.library_of(uuid)?;
        let symbol = || {
            library
                .symbols
                .get(&uuid)
                .cloned()
                .map(LibraryElement::Symbol)
        };
        let footprint = || {
            let footprint = library.footprints.get(&uuid).cloned();
            footprint.map(LibraryElement::Footprint)
        };
        let part = || library.parts.get(&uuid).cloned().map(LibraryElement::Part);
        let template = || {
            let template = library.board_templates.get(&uuid).cloned();
            template.map(|t| LibraryElement::BoardTemplate(Box::new(t)))
        };
        let packed = || {
            let packed = library.packed.as_ref()?;
            let part = packed.part(uuid).map(|p| p.part.clone());
            (part.map(LibraryElement::Part))
                .or_else(|| packed.symbol(uuid).cloned().map(LibraryElement::Symbol))
                .or_else(|| {
                    let footprint = packed.footprint(uuid).cloned();
                    footprint.map(LibraryElement::Footprint)
                })
        };
        symbol()
            .or_else(footprint)
            .or_else(part)
            .or_else(template)
            .or_else(packed)
    }

    /// The Board Template with this UUID, if it loaded.
    pub fn board_template(&self, uuid: Uuid) -> Option<&BoardTemplate> {
        self.library_of(uuid)?.board_templates.get(&uuid)
    }

    /// Every Board Template of every Library, Library by Library in resolution order,
    /// each Library's by name.
    pub fn board_templates(&self) -> impl Iterator<Item = (&Library, &BoardTemplate)> {
        self.libraries.iter().flat_map(|l| {
            let mut templates: Vec<&BoardTemplate> = l.board_templates.values().collect();
            templates.sort_by(|a, b| a.name.cmp(&b.name).then(a.uuid.cmp(&b.uuid)));
            templates.into_iter().map(move |t| (l, t))
        })
    }

    /// Every Part of every Library that is a folder, Library by Library. Those in one file
    /// are found by [`LibraryIndex::find`].
    pub fn parts(&self) -> impl Iterator<Item = (&Library, &Part)> {
        self.libraries
            .iter()
            .flat_map(|l| l.parts.values().map(move |p| (l, p)))
    }

    /// Whether the UUID `part` of an element in one file leads to it, and no folder holds an
    /// element with it.
    fn not_in_a_folder(&self, part: Uuid) -> bool {
        self.elements.is_empty() || !self.elements.contains_key(&part)
    }

    /// The Symbols and Footprints of every Library, with their names, in no order.
    pub fn element_names(&self) -> impl Iterator<Item = (&Library, ElementKind, Uuid, &str)> {
        let folders = self.libraries.iter().flat_map(|l| {
            let symbols = l.symbols.values();
            let symbols = symbols.map(move |s| (l, ElementKind::Symbol, s.uuid, s.name.as_str()));
            let footprints = l.footprints.values();
            let footprints =
                footprints.map(move |f| (l, ElementKind::Footprint, f.uuid, f.name.as_str()));
            symbols.chain(footprints)
        });
        let listed = self.packed().flat_map(|(library, packed)| {
            let elements = packed.listing().elements();
            elements.map(move |(id, kind, name)| (library, kind, id, name))
        });
        folders.chain(listed.filter(|(_, _, id, _)| self.not_in_a_folder(*id)))
    }

    /// The Library that holds the element with this UUID.
    pub fn library_of(&self, element: Uuid) -> Option<&Library> {
        match self.elements.get(&element) {
            Some((library, _)) => Some(&self.libraries[*library]),
            None => (self.packed().find(|(_, packed)| packed.holds(element))).map(|(l, _)| l),
        }
    }

    /// The file the element with this UUID was read from.
    pub fn file_of(&self, element: Uuid) -> Option<&Path> {
        match self.elements.get(&element) {
            Some((_, path)) => Some(path),
            None => self.library_of(element).map(|l| l.root.as_path()),
        }
    }

    pub(crate) fn problem(&mut self, path: &Path, message: impl Into<String>) {
        self.problems.push(ScanProblem {
            path: path.to_owned(),
            message: message.into(),
        });
    }

    /// Adds a Library and returns its index, or reports it when its UUID is taken.
    pub(crate) fn add_library(&mut self, info: LibraryInfo, root: &LibraryRoot) -> Option<usize> {
        if let Some(first) = self.library(info.uuid) {
            let message = format!(
                "holds Library {} ({}), which is already registered from {}",
                info.name,
                info.uuid,
                first.root.display()
            );
            self.problem(&root.path, message);
            return None;
        }
        self.libraries.push(Library {
            info,
            root: root.path.clone(),
            origin: root.origin,
            symbols: BTreeMap::new(),
            footprints: BTreeMap::new(),
            parts: BTreeMap::new(),
            family_parts: BTreeMap::new(),
            board_templates: BTreeMap::new(),
            packed: None,
        });
        Some(self.libraries.len() - 1)
    }

    /// Adds a Library collection, or reports it when its UUID is taken.
    pub(crate) fn add_packed(&mut self, info: LibraryInfo, root: &LibraryRoot, packed: Packed) {
        if let Some(library) = self.add_library(info, root) {
            self.libraries[library].packed = Some(packed);
        }
    }

    pub(crate) fn board_template_named(&self, library: usize, name: &str) -> bool {
        self.libraries[library]
            .board_templates
            .values()
            .any(|t| t.name == name)
    }

    /// Adds a Part that a family makes, or reports it when its UUID is taken.
    pub(crate) fn add_family_part(&mut self, library: usize, made: FamilyPart) {
        let uuid = made.part.uuid;
        if self.add_element(library, Element::Part(made.part.clone()), made.path.clone()) {
            self.libraries[library].family_parts.insert(uuid, made);
        }
    }

    /// Adds an element to a Library, or reports it when its UUID is taken; whether it did.
    pub(crate) fn add_element(&mut self, library: usize, element: Element, path: PathBuf) -> bool {
        let uuid = element.uuid();
        if let Some((_, first)) = self.elements.get(&uuid) {
            let message = format!(
                "holds element {uuid}, which was already found in {}",
                first.display()
            );
            self.problem(&path, message);
            return false;
        }
        self.elements.insert(uuid, (library, path));
        let library = &mut self.libraries[library];
        match element {
            Element::Symbol(s) => {
                library.symbols.insert(uuid, s);
            }
            Element::Footprint(f) => {
                library.footprints.insert(uuid, f);
            }
            Element::Part(p) => {
                library.parts.insert(uuid, p);
            }
            Element::BoardTemplate(t) => {
                library.board_templates.insert(uuid, t);
            }
        }
        true
    }
}
