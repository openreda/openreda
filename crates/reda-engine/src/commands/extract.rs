//! `library.extract_from_project`: Extract to Library, and with no `components` Make
//! Project Library. The planning is `reda_library::plan_extract`; this writes the files.

use std::path::PathBuf;

use reda_command::{Command, CommandError, Context, Kind, Meta, Registry};
use reda_library::{ElementKind, ExtractError, plan_extract};
use reda_model::{LibraryElement, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::library::{embed_models, scan_registered, whole, writable_library, write_new_element};
use crate::resolve::NOT_PACKED;

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(ExtractFromProject);
}

pub struct ExtractFromProject;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExtractParams {
    /// The Components to extract, by UUID. Left out: every Component of the Project (Make
    /// Project Library).
    #[serde(default)]
    pub components: Option<Vec<Uuid>>,
    /// The writable registered Library to write into.
    pub library: Uuid,
}

/// One element written.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ExtractedElement {
    /// Its UUID in the Library.
    pub element: Uuid,
    pub kind: ElementKind,
    pub name: String,
    /// The file written.
    pub path: PathBuf,
}

/// One element the Library already held, so it was left as it is.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SkippedElement {
    pub element: Uuid,
    pub kind: ElementKind,
    pub name: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExtractResult {
    pub written: Vec<ExtractedElement>,
    /// The elements that Library already held.
    pub skipped: Vec<SkippedElement>,
    /// What a written Part can't do there: one a family made can't go into a collection.
    /// Left out when there is nothing to say.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// What is said of `element` in a Library where it has a file of its own.
pub(super) fn note_on(element: &LibraryElement) -> Option<String> {
    match element {
        LibraryElement::Part(part) if part.appearance.is_some() => {
            Some(format!("Part {} {NOT_PACKED}", part.name))
        }
        _ => None,
    }
}

impl Command for ExtractFromProject {
    const META: Meta = Meta {
        id: "library.extract_from_project",
        title: "Extract to Library",
        description: "Writes the Parts, Symbols and Footprints of Components from the part \
                      tables into a writable registered Library, keeping their UUIDs, so \
                      the Components read Up to Date. Naming a Component whose Part the \
                      Library already holds is refused. Leaving out `components` extracts \
                      the whole Project (Make Project Library). Elements the Library \
                      already holds are skipped and listed; a name another element already \
                      has there refuses the whole extraction. Where Parts have different \
                      versions of one Footprint or Symbol, as two sizes of a family with a \
                      Model each, every further version gets a UUID and a name of its own, \
                      and its Components read Library Differs. Extracted Footprints carry no \
                      `generator`.",
        category: "library",
        icon: "library_add",
        kind: Kind::File,
    };
    type Params = ExtractParams;
    type Output = ExtractResult;

    fn run(&self, cx: &mut Context<'_>, p: ExtractParams) -> Result<ExtractResult, CommandError> {
        let index = scan_registered(cx.session()?);
        // Each element written is checked again for its own kind's folder.
        // All it holds: a Part that another Library has too isn't listed for it in `index`.
        let library = &whole(writable_library(&index, p.library, ElementKind::Part)?)?;
        let (project, ids) = cx.project_and_ids()?;
        let plan = plan_extract(project, p.components.as_deref(), library, &mut || {
            ids.next_id()
        })
        .map_err(|e| match e {
            ExtractError::UnknownComponent(_) => CommandError::not_found(e.to_string()),
            _ => CommandError::rejected(e.to_string()),
        })?;
        let session = cx.session()?;
        let mut written = vec![];
        for element in &plan.write {
            embed_models(session, library, element)?;
            let path = write_new_element(library, element)?;
            written.push(ExtractedElement {
                element: element.uuid(),
                kind: ElementKind::of(element),
                name: element.name().to_owned(),
                path,
            });
        }
        let skipped = plan
            .skipped
            .iter()
            .map(|e: &LibraryElement| SkippedElement {
                element: e.uuid(),
                kind: ElementKind::of(e),
                name: e.name().to_owned(),
            })
            .collect();
        let notes = plan.write.iter().filter_map(note_on).collect();
        Ok(ExtractResult {
            written,
            skipped,
            notes,
        })
    }
}
