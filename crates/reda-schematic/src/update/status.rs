//! Library Status: how a placed Component's part-table copy compares with its Part in the
//! registered Libraries, aspect by aspect. The copies themselves are compared, so no source
//! hashes are stored and a partially updated (mixed) entry compares correctly.

use reda_command::{Fingerprint, PartCopy};
use reda_model::look::{Likeness, other_look, same_layout};
use reda_model::{Footprint, Part, PartEntry, SchematicSheet, Symbol, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What an Update from Library can take, separately or together (Full Replace).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Aspect {
    /// The Symbol: its graphics, Units and Pins.
    Symbol,
    /// The Part's name, default fields, Component Type, In BOM and In CPL.
    Fields,
    /// The alternate Footprints, their order, layout and the geometry of their Models, and
    /// the pin-map overrides.
    Footprints,
    /// How they look: the finishes and visual detail of Models that keep their geometry,
    /// and what the Part prints.
    Appearance,
}

impl Aspect {
    /// Every aspect: Full Replace.
    pub const ALL: [Aspect; 4] = [
        Aspect::Symbol,
        Aspect::Fields,
        Aspect::Footprints,
        Aspect::Appearance,
    ];

    /// Its name in params and results.
    pub fn name(self) -> &'static str {
        match self {
            Aspect::Symbol => "symbol",
            Aspect::Fields => "fields",
            Aspect::Footprints => "footprints",
            Aspect::Appearance => "appearance",
        }
    }
}

/// How a placed Component compares with the Libraries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LibraryStatus {
    /// Every aspect's content hash matches.
    UpToDate,
    /// At least one aspect differs.
    LibraryDiffers,
    /// No registered Library holds the Part, or a Symbol or Footprint it references.
    SourceMissing,
}

/// A Part with its Symbol and alternate Footprints, wherever it is held: a part-table
/// entry or a Library copy.
#[derive(Clone, Copy)]
pub(crate) struct Content<'a> {
    pub part: &'a Part,
    pub symbol: Option<&'a Symbol>,
    /// In the order of `part.footprints`.
    pub footprints: &'a [&'a Footprint],
}

/// The Footprints of a part-table entry, in its Part's order.
pub(crate) fn entry_footprints<'a>(
    sheet: &'a SchematicSheet,
    entry: &PartEntry,
) -> Vec<&'a Footprint> {
    entry
        .footprints
        .iter()
        .map(|c| {
            &sheet
                .footprint(*c)
                .expect("an entry's copies exist")
                .footprint
        })
        .collect()
}

/// The Footprints of a Library copy, in its Part's order.
pub(crate) fn copy_footprints(copy: &PartCopy) -> Vec<&Footprint> {
    copy.footprints.iter().map(|f| &f.footprint).collect()
}

impl Content<'_> {
    /// The aspects in which `new` differs, in [`Aspect::ALL`] order.
    pub fn differs(&self, new: &Content<'_>, alike: &dyn Likeness) -> Vec<Aspect> {
        let (a, b) = (self.part, new.part);
        // Each Footprint with the one it becomes.
        let pairs = || {
            (self.footprints.iter()).filter_map(|old| {
                let new = new.footprints.iter().find(|n| n.uuid == old.uuid)?;
                Some((*old, *new))
            })
        };
        let differs = |aspect: &Aspect| match aspect {
            Aspect::Symbol => (a.symbol, self.symbol) != (b.symbol, new.symbol),
            Aspect::Fields => {
                a.name != b.name
                    || (a.component_type, a.in_bom, a.in_cpl)
                        != (b.component_type, b.in_bom, b.in_cpl)
                    || a.fields != b.fields
                    || a.provenance != b.provenance
            }
            Aspect::Footprints => {
                a.footprints != b.footprints
                    || a.pin_map != b.pin_map
                    || pairs().any(|(old, new)| !same_layout(old, new, alike))
            }
            Aspect::Appearance => {
                !alike.same_print(a.appearance.as_ref(), b.appearance.as_ref())
                    || pairs().any(|(old, new)| other_look(old, new, alike))
            }
        };
        Aspect::ALL.into_iter().filter(differs).collect()
    }

    /// A digest of all of it.
    pub fn digest(&self) -> String {
        let mut f = Fingerprint::new();
        f.add(self.part).add(&self.symbol).add(&self.footprints);
        f.finish()
    }

    /// A hash of the whole content for a mixed part-table entry: one no Library holds as
    /// it is, because only some aspects were taken.
    pub fn mixed_hash(&self) -> String {
        format!("mixed-{}", self.digest())
    }
}

/// One placed Component's Library Status.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ComponentStatus {
    pub component: Uuid,
    pub designator: String,
    /// The Library Part, by UUID.
    pub part: Uuid,
    /// The Part's name in the part table.
    pub part_name: String,
    pub status: LibraryStatus,
    /// For Library Differs: the aspects that differ.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aspects: Option<Vec<Aspect>>,
    /// For Source Missing: what is missing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
