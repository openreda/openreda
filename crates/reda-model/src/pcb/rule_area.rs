//! Rule Areas: named, ranked, closed shapes on the board that restrict nothing by
//! themselves and exist so rule records can name them.

use std::collections::BTreeSet;

use reda_geom::Vertex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Uuid;

/// A Rule Area's shape, as the file spells it: always a closed `polygon`, the shape key a
/// Keepout uses. The Rule Area Tool's rectangle and circle store polygons, as the Keepout
/// Tool's do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuleAreaShape {
    #[default]
    Polygon,
}

/// A named, ranked region of the board for rule records to name. It has no Layer: it
/// covers the whole Stackup. It is a free object, never attached to a Footprint, and it
/// never confines or moves Components. Field order is the on-disk key order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleArea {
    pub uuid: Uuid,
    /// Unique on the board. Records name the area by UUID, so a rename changes no record.
    pub name: String,
    /// Its rank, unique on the board: 1 ranks highest. Where areas overlap, the
    /// highest-ranked one that sets a value wins.
    pub rank: u32,
    /// Always `polygon`.
    pub shape: RuleAreaShape,
    /// The outline; the last vertex joins the first.
    pub vertices: Vec<Vertex>,
    /// Locked against geometry changes; left out when false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// What is wrong with the board's Rule Areas, if anything: one with no name, two of one
/// name, a rank of 0 or one another area has, or an outline that is not one closed
/// contour.
pub(crate) fn problem<'a>(areas: impl IntoIterator<Item = &'a RuleArea>) -> Option<String> {
    let mut names = BTreeSet::new();
    let mut ranks = BTreeSet::new();
    for area in areas {
        if area.name.trim().is_empty() {
            return Some(format!("Rule Area {} has no name", area.uuid));
        }
        if !names.insert(area.name.as_str()) {
            return Some(format!("two Rule Areas are named {:?}", area.name));
        }
        if area.rank == 0 || !ranks.insert(area.rank) {
            return Some(format!(
                "Rule Area {:?} needs a rank of 1 or more that no other area has",
                area.name
            ));
        }
        if let Err(e) = reda_geom::check_contour(&area.vertices) {
            return Some(format!("Rule Area {:?}: {e}", area.name));
        }
    }
    None
}
