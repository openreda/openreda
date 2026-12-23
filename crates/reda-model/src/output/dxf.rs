//! What a DXF export writes: the ticked entries and the
//! unit. `pcb.export_dxf` takes them as params and an Output Job keeps them as its `dxf`
//! block.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Side, Uuid};

/// One ticked entry of a DXF export, written as one DXF layer named after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DxfEntry {
    /// The Board Outline with its Board Cutouts, `"board_outline"`.
    BoardOutline,
    /// The drilled holes, as circles and slots, `"holes"`.
    Holes,
    /// A Mechanical Layer, by its UUID.
    Layer(Uuid),
    /// The Assembly Layer of one side, `{kind: "assembly", side}`.
    Assembly(Side),
    /// The Courtyard Layer of one side, `{kind: "courtyard", side}`.
    Courtyard(Side),
}

/// The two sided kinds an entry names with `{kind, side}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SidedKind {
    Assembly,
    Courtyard,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sided {
    kind: SidedKind,
    side: Side,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum EntryRow {
    Text(String),
    Sided(Sided),
}

const ENTRY_HELP: &str = "a DXF entry is \"board_outline\", \"holes\", a Mechanical \
                          Layer's UUID, or {kind: \"assembly\" | \"courtyard\", side}";

impl Serialize for DxfEntry {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let row = match *self {
            DxfEntry::BoardOutline => EntryRow::Text("board_outline".into()),
            DxfEntry::Holes => EntryRow::Text("holes".into()),
            DxfEntry::Layer(uuid) => EntryRow::Text(uuid.to_string()),
            DxfEntry::Assembly(side) => EntryRow::Sided(Sided {
                kind: SidedKind::Assembly,
                side,
            }),
            DxfEntry::Courtyard(side) => EntryRow::Sided(Sided {
                kind: SidedKind::Courtyard,
                side,
            }),
        };
        row.serialize(s)
    }
}

impl<'de> Deserialize<'de> for DxfEntry {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<DxfEntry, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        let row: EntryRow =
            serde_json::from_value(value).map_err(|_| serde::de::Error::custom(ENTRY_HELP))?;
        match row {
            EntryRow::Text(text) => match text.as_str() {
                "board_outline" => Ok(DxfEntry::BoardOutline),
                "holes" => Ok(DxfEntry::Holes),
                other => other
                    .parse()
                    .map(DxfEntry::Layer)
                    .map_err(|_| serde::de::Error::custom(ENTRY_HELP)),
            },
            EntryRow::Sided(Sided { kind, side }) => Ok(match kind {
                SidedKind::Assembly => DxfEntry::Assembly(side),
                SidedKind::Courtyard => DxfEntry::Courtyard(side),
            }),
        }
    }
}

impl JsonSchema for DxfEntry {
    fn schema_name() -> Cow<'static, str> {
        "DxfEntry".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "One ticked entry of a DXF export, written as one DXF layer named after it: \"board_outline\" (the Board Outline with its Board Cutouts), \"holes\" (the drilled holes, as circles and slots), a Mechanical Layer's UUID, or the Assembly or Courtyard Layer of one side.",
            "anyOf": [
                {"type": "string", "enum": ["board_outline", "holes"]},
                {"type": "string", "format": "uuid"},
                {
                    "type": "object",
                    "properties": {
                        "kind": {"type": "string", "enum": ["assembly", "courtyard"]},
                        "side": {"type": "string", "enum": ["top", "bottom"]}
                    },
                    "required": ["kind", "side"],
                    "additionalProperties": false
                }
            ]
        })
    }
}

/// The unit a DXF export writes its coordinates in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DxfUnit {
    /// Millimetres, `$INSUNITS` 4.
    #[default]
    Mm,
    /// Inches, `$INSUNITS` 1.
    Inch,
}

/// What a DXF export writes: an Output Job's `dxf` block, and `pcb.export_dxf`'s params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DxfOptions {
    /// The ticked entries, in the order their DXF layers are written; the Board Outline
    /// and the drilled holes by default.
    #[serde(default = "DxfOptions::default_entries")]
    pub entries: Vec<DxfEntry>,
    /// `mm` (the default) or `inch`.
    #[serde(default)]
    pub unit: DxfUnit,
}

impl DxfOptions {
    /// The entries ticked by default: the Board Outline with its Board Cutouts, and the
    /// drilled holes.
    pub const DEFAULT_ENTRIES: [DxfEntry; 2] = [DxfEntry::BoardOutline, DxfEntry::Holes];

    fn default_entries() -> Vec<DxfEntry> {
        DxfOptions::DEFAULT_ENTRIES.to_vec()
    }

    /// Whether these are the defaults, so a job leaves its `dxf` block out.
    pub fn is_default(&self) -> bool {
        *self == DxfOptions::default()
    }
}

impl Default for DxfOptions {
    fn default() -> DxfOptions {
        DxfOptions {
            entries: DxfOptions::default_entries(),
            unit: DxfUnit::Mm,
        }
    }
}
