//! What a reader must know to open a Project, and which release first did.
//!
//! The Project file says it in `compatibility`, for older programs and for people. REDA
//! works it out again each time it writes the file, and never takes the file's word for what
//! it can read: the record only makes it refuse sooner, and say what is needed.

use std::collections::BTreeSet;

use reda_model::{Body, DocumentKind, FootprintCopy, Project, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::FORMAT;

/// The REDA releases with the newest file format each reads, oldest first. A release reads
/// every format before its own too.
pub(crate) const RELEASES: &[(&str, u32)] = &[
    ("0.1.0", 1),
    ("0.2.0", 2),
    ("0.3.0", 3),
    ("0.4.0", 4),
    (FIRST_RELEASE, FORMAT),
];

/// What this REDA can read, with the first release that could. Ids are never reused.
const CAPABILITIES: &[(&str, &str)] = &[
    ("appearance.bodies/1", "0.4.5"),
    ("appearance.part/1", "0.4.5"),
    ("body.extruded", "0.3.0"),
    ("body.native/2", "0.4.5"),
    ("body.step", "0.3.0"),
    ("document.pcb/5", "0.4.5"),
    ("document.project/5", "0.4.5"),
    ("document.sheet/5", "0.4.5"),
];

/// The first release that reads [`FORMAT`](super::FORMAT).
pub(crate) const FIRST_RELEASE: &str = "0.4.5";

/// The `compatibility` record of a Project file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Compatibility {
    /// The earliest REDA release that can open the Project.
    pub minimum_reda: String,
    /// What a reader must know, as sorted ids such as `body.native/2`.
    pub required: Vec<String>,
}

/// What `project` needs of a reader.
pub(crate) fn of_project(project: &Project) -> Compatibility {
    let mut needed = Needed::of_list(project);
    for document in project.documents() {
        needed.document(project, document.uuid);
    }
    needed.record()
}

/// What the files of a Project need of a reader, gathered one by one: a save of one file
/// takes the others as they are on disk, not as they are in the session.
pub(crate) struct Needed(BTreeSet<&'static str>);

impl Needed {
    /// What the Project file of `project` needs, and the kinds of file it lists. Documents
    /// whose files are missing are part of the Project too.
    pub fn of_list(project: &Project) -> Needed {
        let mut required = BTreeSet::from(["document.project/5"]);
        let kinds = (project.document_list().into_iter()).map(|d| d.entry.kind);
        required.extend(kinds.map(|kind| match kind {
            DocumentKind::Schematic => "document.sheet/5",
            DocumentKind::Pcb => "document.pcb/5",
        }));
        Needed(required)
    }

    /// Adds what Document `uuid` of `project` holds.
    pub fn document(&mut self, project: &Project, uuid: Uuid) {
        if let Some(sheet) = project.schematic_sheet(uuid) {
            self.bodies(&mut sheet.footprints());
        }
        if let Some(pcb) = project.pcb_document(uuid) {
            self.bodies(&mut pcb.footprint_copies());
        }
        let units = (project.schematic_sheet(uuid).into_iter())
            .flat_map(|sheet| sheet.units().map(|u| &u.appearance));
        let placed = (project.pcb_document(uuid).into_iter())
            .flat_map(|pcb| pcb.footprints().map(|f| &f.appearance));
        if units.chain(placed).any(|a| !a.bodies.is_empty()) {
            self.0.insert("appearance.bodies/1");
        }
        if !crate::store::document_looks(project, uuid).is_empty() {
            self.0.insert("appearance.part/1");
        }
    }

    fn bodies(&mut self, copies: &mut dyn Iterator<Item = &FootprintCopy>) {
        for body in copies.flat_map(|c| &c.footprint.bodies) {
            self.0.insert(match body {
                Body::Extruded(_) => "body.extruded",
                Body::Model(b) if b.native.is_some() => "body.native/2",
                Body::Model(_) => "body.step",
            });
        }
    }

    pub fn record(self) -> Compatibility {
        let minimum = (CAPABILITIES.iter())
            .filter(|(id, _)| self.0.contains(id))
            .map(|(_, release)| *release)
            .chain([FIRST_RELEASE])
            .max_by_key(|release| parts(release));
        Compatibility {
            minimum_reda: minimum.unwrap_or(FIRST_RELEASE).to_owned(),
            required: self.0.into_iter().map(str::to_owned).collect(),
        }
    }
}

/// The first release that knew the capability `id`: a row of the table, or a kind of file in
/// one of its formats, such as `document.footprint/3`. `None` for one this REDA doesn't know.
pub(crate) fn first_release(id: &str) -> Option<&'static str> {
    if let Some((_, release)) = CAPABILITIES.iter().find(|(known, _)| *known == id) {
        return Some(release);
    }
    let (_, format) = id.strip_prefix("document.")?.split_once('/')?;
    let format: u32 = format.parse().ok()?;
    (RELEASES.iter())
        .find(|(_, reads)| *reads == format)
        .map(|(release, _)| *release)
}

/// Whether the release `a` came after `b`.
pub(crate) fn is_later(a: &str, b: &str) -> bool {
    parts(a) > parts(b)
}

/// What a Project file (raw JSON) says it needs that this REDA doesn't know.
pub(crate) fn unknown_requirements(project: &Value) -> Vec<String> {
    let required = &project["compatibility"]["required"];
    (required.as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .filter(|id| !CAPABILITIES.iter().any(|(known, _)| known == id))
        .map(str::to_owned)
        .collect()
}

/// Refuses a Project file (raw JSON) that needs something this REDA doesn't know, before
/// anything else in it is looked at.
pub(crate) fn check(project: &Value) -> Result<(), String> {
    let record = &project["compatibility"];
    let unknown = unknown_requirements(project);
    if unknown.is_empty() {
        return Ok(());
    }
    let release = match record["minimum_reda"].as_str() {
        Some(release) => format!("REDA {release} or newer"),
        None => "a newer REDA".to_owned(),
    };
    Err(format!(
        "needs {release}: this one doesn't know {}. Nothing was changed",
        unknown.join(", ")
    ))
}

/// A release's numbers, to compare.
fn parts(release: &str) -> Vec<u32> {
    release.split('.').map(|n| n.parse().unwrap_or(0)).collect()
}
