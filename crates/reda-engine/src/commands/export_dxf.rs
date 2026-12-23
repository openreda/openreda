//! `pcb.export_dxf`: a DXF of the board for MCAD, written by `reda-output`'s DXF writer.
//! File ▸ Export ▸ DXF… calls it; an Output Job's `dxf`
//! output writes the same file beside the zip.

use std::path::PathBuf;

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, NO_PROJECT, Registry,
    Unavailable,
};
use reda_model::{DxfEntry, DxfOptions, DxfUnit};
use reda_output::DxfLayer;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::fs::write_atomic;

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(ExportDxf);
}

const NO_PCB: &str = "the Project has no PCB Document; add one with `document.add {kind: pcb}`";

pub struct ExportDxf;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportDxfParams {
    /// Where to write the DXF. A relative path is taken from the Project folder.
    pub path: PathBuf,
    /// The ticked entries, each written as one DXF layer named after it:
    /// `board_outline` (the Board Outline with its Board Cutouts), `holes` (the drilled
    /// holes, as circles and slots), a Mechanical Layer's UUID, or
    /// `{kind: assembly | courtyard, side}`. The Board Outline and drilled holes by default.
    #[serde(default)]
    pub entries: Option<Vec<DxfEntry>>,
    /// `mm` (the default) or `inch`.
    #[serde(default)]
    pub unit: DxfUnit,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExportDxfResult {
    /// The file written.
    pub path: PathBuf,
    /// Each entry's DXF layer and how many entities it holds, in the order given.
    pub layers: Vec<DxfLayer>,
}

/// The board's DXF with `options`, or the entry the board can't export as an
/// `invalid_params` at `/entries/<index>`.
fn dxf_bytes(
    pcb: &reda_model::PcbDocument,
    fonts: &reda_command::Fonts,
    options: &DxfOptions,
) -> Result<reda_output::DxfFile, CommandError> {
    reda_output::dxf_file(pcb, fonts, options).map_err(|problem| {
        let pointer = match problem.index {
            Some(i) => format!("/entries/{i}"),
            None => "/entries".to_owned(),
        };
        CommandError::invalid_params(&pointer, problem.message)
    })
}

impl Command for ExportDxf {
    const META: Meta = Meta {
        id: "pcb.export_dxf",
        title: "Export DXF",
        description: "Writes a DXF of the board for MCAD: ASCII DXF R2000 (AC1015) with \
                      handles, a LAYER table and `$INSUNITS`, one DXF layer per ticked entry, \
                      named as the board names it so DXF import maps it straight back. The \
                      Board Outline and each Board Cutout are one closed LWPOLYLINE with \
                      bulges; drilled holes are circles and slots; Mechanical, Assembly and \
                      Courtyard drawing is LINE, ARC, CIRCLE and closed LWPOLYLINE at zero \
                      width, text TEXT, and Dimensions their lines and text. Coordinates \
                      are in `unit` from the DXF origin point: the Output Origin, otherwise \
                      design zero. Guides and Local Grids are never written.",
        category: "pcb",
        icon: "export_dxf",
        kind: Kind::File,
    };
    type Params = ExportDxfParams;
    type Output = ExportDxfResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        let reason = match cx.project {
            None => NO_PROJECT,
            Some(project) if project.pcb().is_none() => NO_PCB,
            Some(_) => return Ok(()),
        };
        Err(Unavailable {
            reason: reason.into(),
        })
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ExportDxfParams,
    ) -> Result<ExportDxfResult, CommandError> {
        let fonts = cx.fonts().clone();
        let session = cx.session()?;
        let project = session
            .project
            .as_ref()
            .ok_or_else(|| CommandError::unavailable(NO_PROJECT))?;
        let pcb = project
            .pcb()
            .ok_or_else(|| CommandError::unavailable(NO_PCB))?;
        let path = match &session.location {
            Some(folder) if p.path.is_relative() => folder.join(&p.path),
            None if p.path.is_relative() => {
                return Err(CommandError::rejected(
                    "the Project has no folder yet: give an absolute path",
                ));
            }
            _ => p.path.clone(),
        };
        let options = DxfOptions {
            entries: p
                .entries
                .unwrap_or_else(|| DxfOptions::DEFAULT_ENTRIES.to_vec()),
            unit: p.unit,
        };
        let file = dxf_bytes(pcb, &fonts, &options)?;
        let failed = |e: std::io::Error| {
            CommandError::internal(format!("could not write {}: {e}", path.display()))
        };
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(failed)?;
        }
        write_atomic(&path, &file.bytes).map_err(failed)?;
        Ok(ExportDxfResult {
            path,
            layers: file.layers,
        })
    }
}
