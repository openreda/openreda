//! The Library seam: how an edit Command gets a Part to copy into a Document.
//!
//! Commands run against the Project, but the registered Libraries live on disk and are
//! read with the file format, both of which only the engine knows. So the engine injects a
//! [`PartSource`] into every run, and a Command such as `schematic.component.place` asks it
//! for a ready [`PartCopy`].

use std::path::PathBuf;

use reda_model::{BoardTemplate, Fields, Footprint, Part, Symbol, Uuid};

use crate::CommandError;

/// A Library Part with everything a Document needs to hold it on its own: its Symbol and
/// its alternate Footprints, each with a content hash of what was copied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartCopy {
    /// The content hash of the Part with its Symbol and Footprints.
    pub hash: String,
    pub part: Part,
    /// `None` for a Mechanical Part without one.
    pub symbol: Option<Symbol>,
    /// In the order of `part.footprints`.
    pub footprints: Vec<FootprintCopyData>,
}

/// One alternate Footprint of a [`PartCopy`], with its own content hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FootprintCopyData {
    pub hash: String,
    pub footprint: Footprint,
}

/// Where Parts come from: the registered Libraries.
pub trait PartSource {
    /// The Part with this UUID from whichever registered Library holds it, or
    /// `not_found` when none does or an element it names is missing.
    fn part(&self, uuid: Uuid) -> Result<PartCopy, CommandError>;

    /// Each of these Parts, as [`PartSource::part`] would give it, in the same order. A
    /// source that has to scan its Libraries overrides it to scan once.
    fn parts(&self, uuids: &[Uuid]) -> Vec<Result<PartCopy, CommandError>> {
        uuids.iter().map(|&uuid| self.part(uuid)).collect()
    }

    /// Each of these Library Footprints, by UUID, copied as a Document holds it (without
    /// its `generator`) with its content hash, in the same order: `not_found` for one no
    /// registered Library holds.
    fn footprints(&self, uuids: &[Uuid]) -> Vec<Result<FootprintCopyData, CommandError>> {
        uuids
            .iter()
            .map(|uuid| {
                Err(CommandError::not_found(format!(
                    "no registered Library holds Footprint {uuid}"
                )))
            })
            .collect()
    }

    /// The Parts that something placed from the Library Footprint `footprint` may be of, by
    /// UUID, when they come with a version of that Footprint of their own: a family's Part
    /// has its Model there, and the Library's plain Footprint has none. `placed` is the copy
    /// that was placed and its fields. All of them give the same Footprint; none when the
    /// plain one is meant, and an error when they differ and nothing tells which it is.
    fn placing(
        &self,
        _footprint: Uuid,
        _placed: Option<(&Footprint, &Fields)>,
    ) -> Result<Vec<Uuid>, CommandError> {
        Ok(Vec::new())
    }

    /// Where each of these Library elements (any kind) is on disk, in the same order:
    /// `None` for one no registered Library holds.
    fn locate(&self, elements: &[Uuid]) -> Vec<Option<ElementLocation>> {
        vec![None; elements.len()]
    }

    /// The usable Board Template with this Library element UUID from any registered
    /// Library, for creating a board from it, or `not_found`.
    fn board_template(&self, element: Uuid) -> Result<BoardTemplate, CommandError> {
        Err(CommandError::not_found(format!(
            "no registered Library holds a usable Board Template {element}"
        )))
    }

    /// The bytes of the embedded Model `hash`, or of one record of a native one: STEP text
    /// (uncompressed), a JSON Document or a resource, from the session's
    /// [`crate::Models`], a registered Library's `models/` or the Project's; `None` when
    /// none has it.
    fn model_text(&self, _hash: &str) -> Option<std::sync::Arc<[u8]>> {
        None
    }

    /// How large the embedded Model `model` is as it is drawn, working it out at most once a session;
    /// `None` when no Library or Project has it.
    fn model_info(&self, _model: &reda_model::ModelUse) -> Option<reda_model::ModelInfo> {
        None
    }

    /// Every point the mesh of the embedded Model `model` draws (mm, in its own coordinates),
    /// meshing it at most once a session: `None` when no Library or Project has it, `Err`
    /// when it can't be read.
    fn model_points(&self, _model: &reda_model::ModelUse) -> Option<Result<crate::Points, String>> {
        None
    }

    /// The contacts of the native Model `model`, measuring them at most once a session:
    /// `None` when no Library or Project has it, `Err` when it can't be read.
    fn model_contacts(
        &self,
        _model: &reda_model::ModelUse,
    ) -> Option<Result<crate::Contacts, String>> {
        None
    }

    /// The configurations and finishes the native Model of `body` has: `None` when it is a STEP
    /// Model or no Library or Project has it, `Err` when it can't be read.
    fn model_choices(
        &self,
        _body: &reda_model::ModelBody,
    ) -> Option<Result<crate::ModelChoices, String>> {
        None
    }

    /// What the native Model `model` physically is, working it out at most once a session:
    /// `None` when no Library or Project has it, or it can't be read.
    fn model_parts(&self, _model: &reda_model::ModelHash) -> Option<reda_model::look::ModelParts> {
        None
    }

    /// Whether two records of how a Part looks say the same, a manufacturer's logos aside.
    fn same_print(
        &self,
        a: Option<&reda_model::ModelHash>,
        b: Option<&reda_model::ModelHash>,
    ) -> bool {
        a == b
    }

    /// Keeps a Model just read, so the save that embeds it finds its text.
    fn keep_model(&self, _hash: &str, _text: std::sync::Arc<[u8]>, _info: reda_model::ModelInfo) {}

    /// Keeps one record of a native Model just read, for the same.
    fn keep_record(&self, _digest: &str, _bytes: std::sync::Arc<[u8]>) {}
}

/// Where a Library element is on disk, for Edit in Library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementLocation {
    /// The UUID of the Library that holds it.
    pub library: Uuid,
    /// The element's file.
    pub path: PathBuf,
    /// Whether its Library is read-only (the starter Library).
    pub read_only: bool,
}

/// A [`PartSource`] with no Libraries, for runs that have none.
pub struct NoLibraries;

impl PartSource for NoLibraries {
    fn part(&self, uuid: Uuid) -> Result<PartCopy, CommandError> {
        Err(CommandError::not_found(format!(
            "no registered Library holds Part {uuid}; no Libraries are available"
        )))
    }
}
