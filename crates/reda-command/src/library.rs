//! The Library seam: how an edit Command gets a Part to copy into a Document.
//!
//! Commands run against the Project, but the registered Libraries live on disk and are
//! read with the file format, both of which only the engine knows. So the engine injects a
//! [`PartSource`] into every run, and a Command such as `schematic.component.place` asks it
//! for a ready [`PartCopy`].

use std::path::PathBuf;

use reda_model::{BoardTemplate, Footprint, Part, Symbol, Uuid};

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

    /// The STEP text (uncompressed) of the embedded Model `hash`, from the session's
    /// [`crate::Models`], a registered Library's `models/` or the Project's; `None` when
    /// none has it.
    fn model_text(&self, _hash: &str) -> Option<std::sync::Arc<[u8]>> {
        None
    }

    /// What meshing the embedded Model `hash` finds, meshing it at most once a session;
    /// `None` when no Library or Project has it.
    fn model_info(&self, _hash: &str) -> Option<reda_model::ModelInfo> {
        None
    }

    /// Every point the embedded Model `hash`'s mesh draws (mm, in its own coordinates),
    /// meshing it at most once a session: `None` when no Library or Project has it, `Err`
    /// when its text is not STEP.
    fn model_points(&self, _hash: &str) -> Option<Result<crate::Points, String>> {
        None
    }

    /// Keeps a Model just read, so the save that embeds it finds its text.
    fn keep_model(&self, _hash: &str, _text: std::sync::Arc<[u8]>, _info: reda_model::ModelInfo) {}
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
