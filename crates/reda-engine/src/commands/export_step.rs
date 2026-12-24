//! `pcb.export_step`: a STEP of the board and its Components' Bodies for MCAD, written by
//! `reda-output`'s STEP export. File ▸ Export ▸ STEP…
//! calls it; an Output Job's `step` output writes the same file beside the zip.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use reda_3d::Proofs;
use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, NO_PROJECT, Registry,
    Unavailable,
};
use reda_model::{PcbDocument, Project, StepOptions, Uuid};
use reda_output::{StepExport, StepInput, StepProblem};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::appearance::LookCache;
use crate::fs::write_atomic;

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(ExportStep);
}

const NO_PCB: &str = "the Project has no PCB Document; add one with `document.add {kind: pcb}`";

pub struct ExportStep;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportStepParams {
    /// Where to write the STEP: `.step` or `.stp` for text, `.stpz` for gzip. A relative
    /// path is taken from the Project folder.
    pub path: PathBuf,
    /// Cut through Via holes in the board; off by default. Blind and buried Vias are
    /// never cut.
    #[serde(default)]
    pub via_holes: bool,
    /// Leave round holes under this diameter uncut, such as `"0.5mm"`; every hole is cut
    /// by default. Slots are always cut.
    #[serde(default)]
    pub skip_holes_under: Option<Length>,
    /// Write Not Fitted Components too; off by default.
    #[serde(default)]
    pub include_not_fitted: bool,
    /// Write only the selected Components (the board is always written); off by default.
    /// It needs the REDA app's selection.
    #[serde(default)]
    pub selection_only: bool,
    /// Deprecated and without effect: Stand-in Bodies are no longer made. `true` is listed
    /// in `problems`.
    #[serde(default)]
    #[schemars(extend("deprecated" = true))]
    pub stand_ins: Option<bool>,
    /// Text put in front of every product name, so two boards in one MCAD file do not
    /// collide; none by default.
    #[serde(default)]
    pub name_prefix: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExportStepResult {
    /// The file written.
    pub path: PathBuf,
    /// The Designators of the Components written, each one sub-assembly.
    pub components: Vec<String>,
    /// Each Body left out, naming the Component (and the Model's file, for a Model Body),
    /// and each Component left out because its Footprint has no Model. The export completes
    /// all the same.
    pub problems: Vec<StepProblem>,
}

/// The STEP export of the PCB Document `pcb` of `project`, its Model Bodies' Models
/// found by `models` (`Context::model_text`), or why there is none as a `rejected` error.
pub(crate) fn export(
    project: &Project,
    pcb: &PcbDocument,
    options: &StepOptions,
    selection: Option<&BTreeSet<Uuid>>,
    version: &str,
    models: &dyn Fn(&str) -> Option<Arc<[u8]>>,
    proofs: &Proofs,
) -> Result<StepExport, CommandError> {
    let name = project
        .document(pcb.uuid)
        .map(|d| {
            if d.title.trim().is_empty() {
                &d.name
            } else {
                &d.title
            }
        })
        .cloned()
        .unwrap_or_else(|| "board".to_owned());
    let cache = LookCache::default();
    reda_output::step_export(
        pcb,
        options,
        &StepInput {
            name: &name,
            version,
            selection,
            models,
            finishes: &|instance| crate::appearance::finishes(instance, models, &cache),
            proofs,
        },
    )
    .map_err(|refusal| CommandError::rejected(refusal.to_string()))
}

impl Command for ExportStep {
    const META: Meta = Meta {
        id: "pcb.export_step",
        title: "Export STEP",
        description: "Writes an AP214 STEP of the board for MCAD, in mm: the board as one \
                      exact solid (the Board Outline through the Stackup thickness, less \
                      Board Cutouts, Pad holes and slots, and through Via holes with \
                      `via_holes`), its faces in the mask, substrate and finish colours, and \
                      one sub-assembly per Component named by its Designator, holding each \
                      Extruded Body (`<Designator> body <n>`, an exact prism in its Material's \
                      colour) and each Model Body (a product named by the Model's file \
                      name, written from the Model's records in mm, in its own colours, \
                      with the finishes its Part chooses, or all in its Material). A Component whose Models are all missing or \
                      unreadable is left out, as is one with none. Bottom-side \
                      Bodies are turned over about Y, never mirrored. Coordinates are from \
                      the Output Origin, else design zero, with z = 0 at the board's bottom \
                      face. A missing or open Board Outline is refused and nothing is \
                      written; anything else left out is listed in `problems`. Guides and \
                      Local Grids are never written.",
        category: "pcb",
        icon: "export_step",
        kind: Kind::File,
    };
    type Params = ExportStepParams;
    type Output = ExportStepResult;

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
        p: ExportStepParams,
    ) -> Result<ExportStepResult, CommandError> {
        let version = cx.version().to_owned();
        let options = StepOptions {
            via_holes: p.via_holes,
            skip_holes_under: reda_output::check_skip(p.skip_holes_under, "")?,
            include_not_fitted: p.include_not_fitted,
            name_prefix: p.name_prefix.filter(|prefix| !prefix.is_empty()),
        };
        let session = cx.session()?;
        let selection: Option<BTreeSet<Uuid>> = if p.selection_only {
            let selected: BTreeSet<Uuid> = session.view.selected().into_iter().collect();
            if selected.is_empty() {
                return Err(CommandError::invalid_params(
                    "/selection_only",
                    "nothing is selected; select the Components to export, or leave \
                     `selection_only` off",
                ));
            }
            Some(selected)
        } else {
            None
        };
        let path = p.path.clone();
        let project = cx.project()?;
        let pcb = project
            .pcb()
            .ok_or_else(|| CommandError::unavailable(NO_PCB))?;
        let models = |hash: &str| cx.model_text(hash);
        let exported = export(
            project,
            pcb,
            &options,
            selection.as_ref(),
            &version,
            &models,
            &crate::mesh_cache::proofs(cx.user_dirs()),
        )?;
        let bytes = exported.encode(reda_output::StepCompression::for_path(&path));
        let failed = |e: std::io::Error| {
            CommandError::internal(format!("could not write {}: {e}", path.display()))
        };
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(failed)?;
        }
        write_atomic(&path, &bytes).map_err(failed)?;
        let retired = (p.stand_ins == Some(true)).then(StepProblem::stand_ins_retired);
        Ok(ExportStepResult {
            path,
            components: exported.components,
            problems: retired.into_iter().chain(exported.problems).collect(),
        })
    }
}
