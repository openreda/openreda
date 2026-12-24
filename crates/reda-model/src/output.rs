//! Manufacturing set-up stored in the Project file: the Project's copies of Fab Presets and
//! its Output Jobs.
//!
//! A [`FabPreset`] is also the shape of a user's `.redafab` file and of the presets REDA
//! ships, so a Project copy, a user preset and a shipped preset compare field by field.

use reda_geom::Nm;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{StackupSeeds, Uuid};

mod construction;
pub use construction::{Construction, ConstructionEntry, ConstructionViaType};

mod board_images;
mod dxf;
mod quality;
mod step;
pub use board_images::{
    BoardImagesOptions, DEFAULT_BOARD_IMAGE_SIZE, DEFAULT_VIEWS, FULL_OPACITY, FaceView,
    RenderBackground, RenderShow, ShowKind, ShowRow, opacity_fraction, opacity_percent,
};
pub use dxf::{DxfEntry, DxfOptions, DxfUnit};
pub use quality::{Antialiasing, Shadows};
pub use step::StepOptions;

mod name_template;
mod placement;
mod settings;

pub use name_template::{NAME_TEMPLATE_TOKENS, NameTemplate, NameTemplateError};
pub use placement::{PlacementAdjustment, PlacementCorrection, PlacementMatch};
pub use settings::*;

/// Clearance to the plated holes of another Net.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HoleClearance {
    pub via: Nm,
    pub pad: Nm,
}

impl HoleClearance {
    pub const GENERIC: Self = Self {
        via: Nm(250_000),
        pad: Nm(250_000),
    };
}

/// Limits that differ on inner copper. Each missing field inherits its flat limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InnerFabRules {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_width_min: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearance: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annular_ring_min: Option<Nm>,
}

impl InnerFabRules {
    pub fn limits(self) -> [(crate::RuleKind, crate::RuleField, Option<Nm>); 3] {
        use crate::{RuleField, RuleKind};
        [
            (RuleKind::TrackWidth, RuleField::Min, self.track_width_min),
            (RuleKind::Clearance, RuleField::Value, self.clearance),
            (RuleKind::AnnularRing, RuleField::Min, self.annular_ring_min),
        ]
    }
}

/// Published minimum and maximum dimensions for a laser-drilled hole or its land.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FabSizeLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<Nm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<Nm>,
}

/// A Fab Preset's optional limits for laser drilling. Omitted values seed no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MicroviaLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diameter: Option<FabSizeLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hole: Option<FabSizeLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<crate::AspectRatioLimit>,
    /// Maximum number of micro Vias meeting end to end in one Via Stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_stack: Option<u8>,
}

/// A Fab Preset's design rules: flat limits with no scope, which a job compares the board
/// with, and the preferred values a new board's routing starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FabRules {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inner: Option<InnerFabRules>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microvia_size: Option<MicroviaLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_aspect_ratio: Option<crate::AspectRatioLimit>,
    pub clearance_hole: HoleClearance,
    /// Minimum clearance between copper of different Nets.
    pub clearance: Nm,
    /// Minimum silk stroke width across both sides, when specified by the preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silk_width: Option<Nm>,
    /// Minimum silk capital height across both sides, when specified by the preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silk_text_height: Option<Nm>,
    /// Minimum Track width.
    pub track_width: Nm,
    /// Minimum Via diameter.
    pub via_diameter: Nm,
    /// Minimum Via hole.
    pub via_hole: Nm,
    /// Minimum Pad, Free Pad and non-plated hole.
    pub hole_min: Nm,
    /// Maximum Pad, Free Pad and non-plated hole.
    pub hole_max: Nm,
    /// Minimum annular ring of Vias and plated Pads.
    pub annular_ring: Nm,
    /// Minimum spacing between hole edges.
    pub hole_to_hole: Nm,
    /// Minimum clearance from copper to the Board Outline and Board Cutouts.
    pub edge_clearance: Nm,
    /// The preferred sizes a new board is seeded with. They are never compared with the
    /// board.
    pub preferred: PreferredSeeds,
    /// The Solder Mask expansion and Via tenting a new board starts with.
    pub mask_expansion: crate::MaskExpansion,
    /// The paste expansion a new board starts with.
    pub paste_expansion: crate::PasteExpansion,
}

/// The preferred Track and Via sizes a Fab Preset seeds a new board with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreferredSeeds {
    /// The preferred Track width.
    pub track_width: Nm,
    /// The preferred Via diameter.
    pub via_diameter: Nm,
    /// The preferred Via hole.
    pub via_hole: Nm,
}

/// How the Gerber and drill files of a job are named.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileNaming {
    /// Classic extensions: `.gtl`, `.gbl`, `.gts`, … and `.gm1` for the Profile.
    Classic,
    /// The project and Layer name, ending in `.gbr`.
    Descriptive,
}

/// The Gerber and drill switches of a Fab Preset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GerberSettings {
    /// Write Gerber X2 attributes (`.FileFunction` and friends); off writes plain X1.
    pub x2_attributes: bool,
    /// How the files are named.
    pub naming: FileNaming,
    /// Where coordinates are measured from; shared by Gerber, drill and CPL.
    pub file_origin: FileOrigin,
    /// How the drill file writes slots.
    pub slot_command: SlotCommand,
    /// Merge the plated and non-plated through holes into one drill file.
    /// Blind and buried spans keep separate files.
    pub merge_drill: bool,
    /// Adds the Board Outline to every Gerber plot.
    pub outline_on_every_plot: bool,
    /// Layer name to output file name; portable between boards and Projects.
    #[serde(
        serialize_with = "settings::write_file_names",
        deserialize_with = "settings::read_file_names"
    )]
    #[schemars(with = "settings::FileNameOverrides")]
    pub file_names: GerberFileNames,
}

impl Default for GerberSettings {
    fn default() -> Self {
        Self {
            x2_attributes: true,
            naming: FileNaming::Classic,
            file_origin: FileOrigin::Absolute,
            slot_command: SlotCommand::Route,
            merge_drill: false,
            outline_on_every_plot: false,
            file_names: GerberFileNames::default(),
        }
    }
}

/// Where a BOM or CPL column takes its values from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ColumnSource {
    /// The row's number, from 1.
    Line,
    /// The Designators of the row, in natural order (CPL: the one Designator).
    Designator,
    /// How many Components the BOM row groups.
    Quantity,
    /// The Component's value, such as `10k`.
    Value,
    /// The chosen Footprint's name.
    Footprint,
    /// The mount type, spelled with the BOM's `mount_values`.
    Mount,
    /// Footprint copper-Pad bounding box centre, X, from the output origin.
    CentreX,
    /// Footprint copper-Pad bounding box centre, Y.
    CentreY,
    /// Footprint origin, X.
    OriginX,
    /// Footprint origin, Y.
    OriginY,
    /// Pad 1, X.
    Pad1X,
    /// Pad 1, Y.
    Pad1Y,
    /// Whether the Component is fitted.
    Fitted,
    /// `Top` or `Bottom`, or the spellings from `side_values`.
    Side,
    /// The Footprint's rotation in degrees, counter-clockwise.
    Rotation,
    /// The Component field with this name, such as `LCSC` or `MPN`.
    Field(String),
}

/// One column of a BOM or CPL file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Column {
    /// The column header, such as "LCSC Part #".
    pub header: String,
    /// What fills the column.
    pub source: ColumnSource,
}

impl Column {
    pub fn new(header: &str, source: ColumnSource) -> Column {
        Column {
            header: header.into(),
            source,
        }
    }
}

/// What a fab wants: seed design rules, the Gerber and drill switches, and the BOM and CPL
/// columns. The same shape is a shipped preset, a user's `.redafab` file and the body of a
/// Project copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FabPreset {
    /// The preset's name, such as "JLCPCB". It names the preset a Project copy came from.
    pub name: String,
    /// The limits a job checks the board against, and the seeds of a new board's rules.
    pub rules: FabRules,
    /// The named physical builds available when creating or editing a board.
    #[serde(deserialize_with = "Construction::read_list")]
    #[schemars(with = "Vec<Construction>")]
    pub constructions: Vec<Construction>,
    /// The Gerber and drill switches.
    pub gerber: GerberSettings,
    /// The Stackup options the fab offers; never checked against the board.
    pub stackup_suggestions: StackupSuggestions,
    /// Puts the BOM and CPL inside the zip instead of beside it.
    pub zip_assembly: bool,
    /// The BOM table form, columns and row conventions.
    pub bom: BomSettings,
    /// The CPL table form, columns and position conventions.
    pub cpl: CplSettings,
    /// Ordered, fab-specific adjustments to CPL rotation and centre.
    #[serde(default)]
    pub placement_corrections: Vec<PlacementCorrection>,
}

/// The Project's own copy of a Fab Preset, so outputs come out the same on any machine.
/// Its fields are a [`FabPreset`]'s, after the UUID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectFabPreset {
    pub uuid: Uuid,
    /// The name of the preset it was copied from.
    pub name: String,
    pub rules: FabRules,
    #[serde(deserialize_with = "Construction::read_list")]
    #[schemars(with = "Vec<Construction>")]
    pub constructions: Vec<Construction>,
    pub gerber: GerberSettings,
    pub stackup_suggestions: StackupSuggestions,
    pub zip_assembly: bool,
    pub bom: BomSettings,
    pub cpl: CplSettings,
    /// Ordered, fab-specific adjustments to CPL rotation and centre.
    #[serde(default)]
    pub placement_corrections: Vec<PlacementCorrection>,
}

impl FabPreset {
    /// Construction identity is local to a Fab Preset and ignores case.
    pub fn construction(&self, name: &str) -> Option<&Construction> {
        self.constructions
            .iter()
            .find(|build| build.name.eq_ignore_ascii_case(name))
    }

    pub fn default_construction(&self, layers: usize) -> Option<&Construction> {
        self.constructions
            .iter()
            .find(|build| build.default && build.layer_count() == layers)
    }

    /// The default two-Layer Construction's thickness and outer copper.
    pub fn stackup_seeds(&self) -> StackupSeeds {
        self.default_construction(2)
            .map(|c| StackupSeeds {
                thickness: Some(c.thickness),
                copper: c.entries.iter().find_map(|e| match e {
                    ConstructionEntry::Copper { copper, .. } => Some(*copper),
                    _ => None,
                }),
            })
            .unwrap_or_default()
    }
}

impl ProjectFabPreset {
    /// A copy of `preset` under `uuid`.
    pub fn new(uuid: Uuid, preset: FabPreset) -> ProjectFabPreset {
        let FabPreset {
            name,
            rules,
            constructions,
            gerber,
            stackup_suggestions,
            zip_assembly,
            bom,
            cpl,
            placement_corrections,
        } = preset;
        ProjectFabPreset {
            uuid,
            name,
            rules,
            constructions,
            gerber,
            stackup_suggestions,
            zip_assembly,
            bom,
            cpl,
            placement_corrections,
        }
    }

    /// The preset this copy holds.
    pub fn preset(&self) -> FabPreset {
        FabPreset {
            name: self.name.clone(),
            rules: self.rules,
            constructions: self.constructions.clone(),
            gerber: self.gerber.clone(),
            stackup_suggestions: self.stackup_suggestions.clone(),
            zip_assembly: self.zip_assembly,
            bom: self.bom.clone(),
            cpl: self.cpl.clone(),
            placement_corrections: self.placement_corrections.clone(),
        }
    }
}

/// Which files an Output Job writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Outputs {
    /// Gerber files for copper, mask, paste, silkscreen and the Board Outline.
    pub gerber: bool,
    /// Excellon drill files, plated and non-plated.
    pub drill: bool,
    /// The CSV bill of materials.
    pub bom: bool,
    /// The CSV pick-and-place file.
    pub cpl: bool,
    /// The Fab Notes.
    pub fab_notes: bool,
    /// The drill report.
    pub drill_report: bool,
    /// The Gerber job file.
    pub gerber_job: bool,
    /// The DRC, ERC and Change List reports.
    pub reports: bool,
    /// The schematic PDF.
    pub schematic_pdf: bool,
    /// The DXF of the board for MCAD, `<stem>.dxf` beside the zip; off by default and
    /// left out while off.
    #[serde(default, skip_serializing_if = "is_false")]
    pub dxf: bool,
    /// The STEP of the board and its Bodies for MCAD, `<stem>.step` beside the zip; off by
    /// default and left out while off.
    #[serde(default, skip_serializing_if = "is_false")]
    pub step: bool,
    /// The Board Images, one PNG per view as `<stem>-<view>.png` beside the zip; off by
    /// default and left out while off.
    #[serde(default, skip_serializing_if = "is_false")]
    pub board_images: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Outputs {
    /// Every output a new job writes: each fab, assembly and check output. The outputs
    /// beside the zip for MCAD and show (the DXF, STEP and Board Images) start off.
    pub const ALL: Outputs = Outputs {
        gerber: true,
        drill: true,
        bom: true,
        cpl: true,
        fab_notes: true,
        drill_report: true,
        gerber_job: true,
        reports: true,
        schematic_pdf: true,
        dxf: false,
        step: false,
        board_images: false,
    };
}

/// Whether this build retains Not Fitted Components' paste openings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotFittedPaste {
    /// Not Fitted Pads keep their paste openings, so one stencil serves every build.
    #[default]
    Keep,
    /// Not Fitted Pads lose their paste openings.
    Remove,
}

/// The schematic PDF's paper colour mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PdfColour {
    /// In colour.
    #[default]
    Colour,
    /// In black.
    Mono,
}

/// A named recipe for manufacturing files, stored in the Project file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OutputJob {
    pub uuid: Uuid,
    pub name: String,
    /// The PCB Document it plots. A job whose PCB Document is gone is broken until it is
    /// pointed at another.
    pub pcb: Uuid,
    /// The Project copy of the Fab Preset it uses.
    pub fab_preset: Uuid,
    /// Which files it writes.
    pub outputs: Outputs,
    /// The zip and assembly files' stem, resolved with the shared text resolver. Checked
    /// on load like on `output.job.add`/`set`.
    #[schemars(with = "String")]
    pub name_template: NameTemplate,
    /// Whether Not Fitted Pads keep their paste openings in this build.
    pub not_fitted_paste: NotFittedPaste,
    /// The schematic PDF in colour or mono.
    pub schematic_pdf_colour: PdfColour,
    /// The output folder relative to the Project folder, `/`-separated; left out for
    /// `outputs/<job name>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    /// What the DXF output writes; left out at its defaults.
    #[serde(default, skip_serializing_if = "DxfOptions::is_default")]
    pub dxf: DxfOptions,
    /// What the STEP output writes; left out at its defaults.
    #[serde(default, skip_serializing_if = "StepOptions::is_default")]
    pub step: StepOptions,
    /// What the Board images output draws; left out at its defaults.
    #[serde(default, skip_serializing_if = "BoardImagesOptions::is_default")]
    pub board_images: BoardImagesOptions,
}

impl OutputJob {
    /// The output folder relative to the Project folder.
    pub fn destination(&self) -> String {
        match &self.destination {
            Some(destination) => destination.clone(),
            None => format!("outputs/{}", self.name),
        }
    }
}
