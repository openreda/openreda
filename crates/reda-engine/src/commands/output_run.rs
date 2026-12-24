//! `output.job.run`: runs an Output Job end to end, and `output.job.run_all` runs every
//! job. A run reads the schematic (Sync, ERC) as well as the board, so it lives in the
//! engine; the writers are `reda-output`'s.
//!
//! A run checks what blocks it (and refuses), refills stale Zones, plots the files, zips
//! them, and writes the layout of outputs.md, "Output layout", to the job's destination:
//! the zip, its loose copies in `fab/`, the BOM and CPL beside it (or in it, with the
//! preset's `zip_assembly`), the schematic PDF, `reports/` and the Output Manifest. It
//! first removes what the last run wrote there. It is long-running: it reports progress
//! per step and can be cancelled up to the moment it starts writing.

mod board_images;
mod checks;
mod manifest;
mod run_all;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use reda_command::permission::{Permission, Place};
use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, NO_PROJECT, Need, Registry,
    Unavailable,
};
use reda_model::{Severity, Uuid, Violation};
use reda_output::{OutputFile, Plot};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::commands::checks_report::{JobReport, job_report};
use crate::fs::write_atomic;

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(JobRun);
    registry.add(run_all::JobRunAll);
}

pub struct JobRun;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobRunParams {
    /// The Output Job to run.
    pub job: Uuid,
}

/// One file the run wrote.
#[derive(Debug, Serialize, JsonSchema)]
pub struct WrittenFile {
    /// Its path in the destination, `/`-separated: `fab/Demo.gtl` for a file in the zip
    /// (whose entry is `Demo.gtl`), `Demo-Generic.zip`, `Demo-Generic-BOM.csv` or
    /// `reports/Demo-drc.json`.
    pub path: String,
    /// What it holds: `copper_top`, `copper_inner`, `copper_bottom`, `solder_mask_top`,
    /// `solder_mask_bottom`, `paste_top`, `paste_bottom`, `silkscreen_top`,
    /// `silkscreen_bottom`, `profile`, `drill_plated`, `drill_non_plated`, `drill_mixed`
    /// (with `merge_drill`), `drill_blind`, `drill_buried`, `fab_notes`, `drill_report`, `gerber_job`, `bom`, `cpl`, `zip`,
    /// `schematic_pdf`, `dxf`, `step`, `board_image`, `erc_report`, `drc_report`,
    /// `change_list_report` or `length_report`.
    pub function: &'static str,
}

/// A file the run left out because it would have held nothing.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SkippedFile {
    /// The name it would have had in the zip, such as `Demo.gbp`.
    pub name: String,
    /// What it would have held: `paste_top`, `paste_bottom`, `silkscreen_top`,
    /// `silkscreen_bottom`, `drill_plated`, `drill_non_plated` or `drill_mixed`. Copper,
    /// Solder Mask and the Profile are always written.
    pub function: &'static str,
}

/// The run report.
#[derive(Debug, Serialize, JsonSchema)]
pub struct JobRunResult {
    /// The folder the files went to.
    pub destination: PathBuf,
    /// The zip, `<name>.zip` in the destination, `<name>` being the job's resolved name
    /// template.
    pub zip: PathBuf,
    /// The Output Manifest, `manifest.json` in the destination.
    pub manifest: PathBuf,
    /// Every file written but the manifest, in a fixed order by kind: the zip's files
    /// (as their `fab/` copies, in zip order), the zip, the BOM and CPL beside it, the
    /// schematic PDF, the DXF, the STEP, the Board Images in the order their views are
    /// ticked, then the reports.
    pub files: Vec<WrittenFile>,
    /// The files left out because they would have been empty: a Silkscreen or Paste with
    /// nothing on it, or a drill file with no holes.
    pub skipped: Vec<SkippedFile>,
    /// What the run noticed but did not stop for, as Violations with severity `warning`:
    /// `out_of_sync {changes}`, `unassigned_footprint {designator}` (a Component on a sheet
    /// with no Footprint, so not on the PCB), `erc_errors {count}`, `drc_errors {count}`,
    /// `rule_outside_preset {rule, value, board, preset_limit, limit, preset, net_class?}`
    /// (as DRC reports it), `missing_font {font}`, one per printed row of the Fab Notes'
    /// impedance table `impedance_width_shared {profile, layer, width, nets}` (another
    /// Net's Tracks at the row's width on its Layer), `impedance_width_differs {profile,
    /// layer, width?, gap?, count}` (Tracks under the profile, inside their limits, not at
    /// the row's width or gap), `impedance_no_solution {profile, layer, reason?}` and
    /// `impedance_off_target {profile, layer, width, impedance, target, tolerance}` (a
    /// typed width outside the tolerance; impedances in mΩ), and when the job writes a BOM
    /// `bom_missing_field {field, designators}` (a row with no value for one of the
    /// preset's `required_fields`; the row stays), and when the job writes a STEP
    /// `step_problem {designator, message, body?, file?}` (a Body, or a Component without
    /// one, that it left out), and when it draws Board Images `board_image_problem
    /// {designator, message, body?, file?}` (the same for them, or a Model drawn in part).
    /// The manifest lists them too.
    pub warnings: Vec<Violation>,
}

impl Command for JobRun {
    const META: Meta = Meta {
        id: "output.job.run",
        title: "Run Output Job",
        description: "Runs an Output Job: refills stale Zones, plots the Gerber X2 files \
                      (copper, Solder Mask, Paste and Silkscreen, the Board Outline as the \
                      Profile; an empty Silkscreen or Paste is left out and listed in \
                      `skipped`), named by the preset's `naming` (`classic`: `<project>.gtl` \
                      … `.gm1`; `descriptive`: `<project>-<Layer>.gbr`) and `file_names`, \
                      and one Excellon drill file per occupied blind or buried Via Span. Plated \
                      and non-plated through holes use separate files or share one file with \
                      the preset's `merge_drill`. Empty through files are listed in `skipped`. \
                      The job also writes the files for the fab: \
                      `<project>-fab-notes.txt` (board, Stackup, minimum features, hole \
                      tolerances, Net Ties as deliberate shorts, the files in the zip and \
                      the board's `fab_notes` text), `<project>-drill-report.txt` (each \
                      drill file's tools and counts) and `<project>-job.gbrjob` (a minimal \
                      Gerber job file), each with its `outputs` toggle. They go into \
                      `<name>.zip`, every entry dated 1980-01-01 so the same design gives \
                      the same zip, with loose copies in `fab/`; `<name>` is the job's name \
                      template (default `${project}-${job}`), and files in the zip stay \
                      named from the project. The CSV BOM and CPL (columns from the job's \
                      Fab Preset; Not Fitted and Mechanical Parts left out) sit beside the \
                      zip as `<name>-BOM.csv` and `<name>-CPL.csv`, or go into it as \
                      `<project>-BOM.csv` and `<project>-CPL.csv` with the preset's \
                      `zip_assembly`. `<name>-schematic.pdf`, beside the zip and never in \
                      it, holds every Schematic Sheet as `schematic.export_pdf` writes \
                      them, in the job's `schematic_pdf_colour` (`outputs.schematic_pdf` \
                      toggle). With `outputs.dxf` on, `<name>.dxf` beside the zip is the \
                      board's DXF for MCAD, the job's `dxf` entries and unit as \
                      `pcb.export_dxf` writes them; with `outputs.step` on, `<name>.step` \
                      is the board's STEP, the job's `step` options as `pcb.export_step` \
                      writes them for the whole board. With `outputs.board_images` on, \
                      `<name>-<view>.png` is a Board Image of the board from each of the \
                      job's `board_images.views` (face names), drawn as `document.render` \
                      in 3D draws it at the job's `size`, `background`, `show` and \
                      `include_not_fitted`; the run needs a GPU or software renderer \
                      (`unavailable`, `details.cause: no_renderer`, without one), and the \
                      images, unlike the other files, may differ by a few pixels across \
                      machines. `reports/` gets the ERC, DRC and Change List reports \
                      as `checks.report` writes them (JSON; `outputs.reports` toggle), with \
                      the length report when the board has a Matched Group or a \
                      `length` record, and \
                      `manifest.json` lists every file with its size, SHA-256 and kind, the \
                      zip's SHA-256, the REDA version, job, Fab Preset and its hash, PCB \
                      Document, revision, the Clock date and the warnings. All of it goes \
                      to the job's destination (default `outputs/<job>/`; the same tokens \
                      as the name template), first removing what the last run's manifest \
                      lists. The job's `not_fitted_paste: remove` leaves Not Fitted Pads \
                      out of the Paste. Gerber, \
                      drill and CPL share one origin: the board's own zero for an `absolute` \
                      preset, and for a `relative` one the Output Origin, or the lower-left \
                      of the Board Outline while none is placed. The checks \
                      that block read only the job's PCB: duplicate Designators, an open \
                      Board Outline, a Footprint the PCB cannot resolve, a coordinate \
                      beyond ±2147.483647 mm (`coordinate_out_of_range`) and two output \
                      files that resolve to one name (`file_name_clash`) block the run \
                      (`rejected`, `details.blockers`). Other problems, such as an \
                      out-of-sync PCB or a Component without a Footprint, are listed as \
                      `warnings`. \
                      Long-running: reports progress and can be cancelled.",
        category: "output",
        icon: "output_run",
        kind: Kind::File,
    };
    type Params = JobRunParams;
    type Output = JobRunResult;

    fn needs(&self, _params: &serde_json::Value) -> Vec<reda_command::Need> {
        vec![reda_command::Need::project(
            reda_command::Permission::FileWrite,
        )]
    }

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        match cx.project {
            None => Err(Unavailable {
                reason: NO_PROJECT.into(),
            }),
            Some(_) => Ok(()),
        }
    }

    fn run(&self, cx: &mut Context<'_>, p: JobRunParams) -> Result<JobRunResult, CommandError> {
        run_job(cx, Self::META.id, p.job)
    }
}

/// Runs the Output Job `job` for the Command `id`; a blocked run is `rejected` with
/// `details.blockers`.
pub(crate) fn run_job(
    cx: &mut Context<'_>,
    id: &str,
    job_id: Uuid,
) -> Result<JobRunResult, CommandError> {
    const STEPS: f64 = 6.0;
    let created = cx.now();
    let fonts = cx.fonts().clone();
    let version = cx.version().to_owned();
    cx.progress(0.0, Some(STEPS), "Checking the design");
    cx.check_cancelled()?;

    let session = cx.session()?;
    let folder = session
        .location
        .clone()
        .ok_or_else(|| CommandError::rejected("the Project has no folder yet: save it"))?;
    let project = session
        .project
        .as_ref()
        .ok_or_else(|| CommandError::unavailable(NO_PROJECT))?;
    let job = project
        .output_job(job_id)
        .ok_or_else(|| CommandError::not_found(format!("no Output Job {job_id}")))?
        .clone();
    let pcb = project.pcb_document(job.pcb).cloned().ok_or_else(|| {
        CommandError::rejected(format!(
            "Output Job \"{}\" names a PCB Document that is gone: point it at another",
            job.name
        ))
    })?;
    let preset = project
        .fab_preset(job.fab_preset)
        .map(|p| p.preset())
        .ok_or_else(|| CommandError::internal("the job's Fab Preset copy is missing"))?;

    let blockers = checks::blockers(&pcb);
    let mut warnings = checks::warnings(project, &pcb, &preset, &fonts);
    if job.outputs.bom {
        warnings.extend(checks::bom_missing_fields(project, &pcb, &preset));
    }
    if !blockers.is_empty() {
        let mut err = CommandError::rejected(format!(
            "Output Job \"{}\" cannot run: {} blocking problem(s)",
            job.name,
            blockers.len()
        ));
        err.details = Some(json!({"blockers": blockers, "warnings": warnings}));
        return Err(err);
    }

    let stored = project.zone_fills(pcb.uuid).cloned();
    cx.progress(1.0, Some(STEPS), "Refilling Zones");
    cx.check_cancelled()?;
    let fills = reda_pcb::zone::current_with_fonts(&pcb, stored.as_ref(), cx.fonts());
    if stored.as_ref() != Some(&fills)
        && let Some(project) = cx.session()?.project.as_mut()
    {
        project.set_zone_fills(pcb.uuid, Some(fills.clone()));
    }

    let date = manifest::iso_date(created);
    let (stem, destination) = {
        let project = (cx.session()?.project.as_ref())
            .ok_or_else(|| CommandError::unavailable(NO_PROJECT))?;
        let values = reda_output::name_values(project, &job, &preset.name, &date);
        let stem = job.name_template.resolve(&values).map_err(|e| {
            CommandError::rejected(format!(
                "Output Job \"{}\": the name template can't be used: {e}",
                job.name
            ))
        })?;
        let destination =
            reda_output::resolve_destination(&job, &values).map_err(CommandError::rejected)?;
        (stem, destination)
    };
    // Only the job says where it writes, and a link there may lead out of the Project.
    let place = Place::Path(folder.join(&destination));
    (cx.authority()).authorize(id, &[Need::new(Permission::FileWrite, place)])?;

    cx.progress(2.0, Some(STEPS), "Plotting Gerber and drill files");
    cx.check_cancelled()?;
    let project = cx
        .session()?
        .project
        .as_ref()
        .ok_or_else(|| CommandError::unavailable(NO_PROJECT))?;
    let name = project.props().name.clone();
    let instances = [reda_output::BoardInstance::single(
        &pcb,
        &fills,
        preset.gerber.file_origin,
    )];
    let plot = Plot {
        project,
        instances: &instances,
        gerber: &preset.gerber,
        fonts: &fonts,
        version: &version,
        part: reda_output::Part::Single,
        not_fitted_paste: job.not_fitted_paste,
    };
    let gerbers = reda_output::gerber_files(&plot).map_err(|problem| {
        let out = match problem {
            reda_output::GerberError::InvalidFileName(why) => return CommandError::rejected(why),
            reda_output::GerberError::CoordinateOutOfRange(out) => out,
        };
        let blocker = checks::out_of_range(&out);
        let mut err = CommandError::rejected(format!(
            "Output Job \"{}\" cannot run: {} holds a coordinate beyond ±2147.483647 mm, \
                 which a Gerber file can't hold",
            job.name, out.file
        ));
        err.details = Some(json!({"blockers": [blocker], "warnings": warnings}));
        err
    })?;
    let bom = reda_output::bom_file(project, &pcb, &preset.bom).file;
    let cpl = reda_output::Cpl::for_preset(&instances, &preset).file(project);
    let drills = reda_output::drill_files(&plot);
    let revision = project.props().properties.revision.clone();

    let mut skipped = Vec::new();
    for (on, left_out) in [
        (job.outputs.gerber, &gerbers.skipped),
        (job.outputs.drill, &drills.skipped),
    ] {
        if on {
            skipped.extend(left_out.iter().map(|f| SkippedFile {
                name: f.name.clone(),
                function: f.function,
            }));
        }
    }
    // Every name a run of this job could give a file, so turning an output off drops
    // its old file.
    let mut known: Vec<String> = Vec::new();
    known.extend(gerbers.skipped.iter().map(|f| f.name.clone()));
    // Switching `merge_drill` drops the other form's through files.
    known.extend(reda_output::drill_file_names(&name));
    known.extend([
        reda_output::fab_notes_name(&name),
        reda_output::drill_report_name(&name),
        reda_output::gerber_job_name(&name),
        // Written only while an edge is plated.
        reda_output::plated_edges_name(&name),
        bom.name.clone(),
        cpl.name.clone(),
    ]);
    let pdf_name = format!("{stem}-schematic.pdf");
    known.push(pdf_name.clone());
    // The MCAD outputs beside the zip, each `<stem>.<extension>`.
    let dxf_name = format!("{stem}.dxf");
    known.push(dxf_name.clone());
    let step_name = format!("{stem}.step");
    known.push(step_name.clone());
    known.extend(board_images::every_name(&stem));
    // In zip order: Gerber, drill, the files written for the fab, then the BOM and CPL
    // with `zip_assembly`.
    let mut zipped: Vec<OutputFile> = Vec::new();
    for (on, every) in [
        (job.outputs.gerber, gerbers.files),
        (job.outputs.drill, drills.files),
    ] {
        known.extend(every.iter().map(|f| f.name.clone()));
        if on {
            zipped.extend(every);
        }
    }
    let job_file = job
        .outputs
        .gerber_job
        .then(|| reda_output::gerber_job_file(&plot, &zipped));
    let report = job
        .outputs
        .drill_report
        .then(|| reda_output::drill_report_file(&plot));
    let mut after: Vec<OutputFile> = report.into_iter().chain(job_file).collect();
    let mut beside: Vec<OutputFile> = Vec::new();
    for (on, mut file, suffix) in [(job.outputs.bom, bom, "BOM"), (job.outputs.cpl, cpl, "CPL")] {
        if !on {
            continue;
        }
        if preset.zip_assembly {
            after.push(file);
        } else {
            file.name = format!("{stem}-{suffix}.csv");
            beside.push(file);
        }
    }
    if job.outputs.fab_notes {
        zipped.push(reda_output::fab_notes_file(&plot, &zipped, &after));
    }
    zipped.extend(after);
    check_zip_names(zipped.iter().map(OutputFile::name_and_function)).map_err(|problem| {
        let mut err = CommandError::rejected(problem.to_string());
        // A clash blocks the run, as the other pre-run checks do.
        if let ZipNameProblem::Clash { first, second } = &problem {
            let blocker = Violation::new("file_name_clash", Severity::Error)
                .arg("first", first.0.as_str())
                .arg("first_function", first.1.as_str())
                .arg("second", second.0.as_str())
                .arg("second_function", second.1.as_str());
            err.details = Some(json!({"blockers": [blocker], "warnings": warnings}));
        }
        err
    })?;

    cx.progress(3.0, Some(STEPS), "Zipping");
    cx.check_cancelled()?;
    let zip_name = format!("{stem}.zip");
    let zip = reda_output::zip(&zipped);

    // Every file but the manifest, in run order: path, function and bytes.
    let mut written: Vec<(String, &'static str, Vec<u8>)> = Vec::new();
    written.extend(
        zipped
            .into_iter()
            .map(|f| (format!("{FAB}/{}", f.name), f.function, f.bytes)),
    );
    written.push((zip_name.clone(), "zip", zip.clone()));
    written.extend(beside.into_iter().map(|f| (f.name, f.function, f.bytes)));
    if job.outputs.schematic_pdf {
        // Every sheet, drawn as this user draws an output; headless, with the defaults.
        cx.progress(3.5, Some(STEPS), "Writing the schematic PDF");
        let session = cx.session()?;
        let preferences = crate::preferences::current(session.user_dirs.as_ref());
        let project = session
            .project
            .as_ref()
            .ok_or_else(|| CommandError::unavailable(NO_PROJECT))?;
        let sheets = crate::schematic_pdf::sheets(project);
        let (pdf, _) = crate::schematic_pdf::schematic_pdf(
            project,
            &preferences,
            &sheets,
            job.schematic_pdf_colour,
        );
        written.push((pdf_name, "schematic_pdf", pdf));
    }
    if job.outputs.dxf {
        cx.progress(3.75, Some(STEPS), "Writing the DXF");
        let dxf = reda_output::dxf_file(&pcb, &fonts, &job.dxf).map_err(|problem| {
            let entry = problem
                .index
                .map_or_else(String::new, |i| format!(" entry {i}"));
            CommandError::rejected(format!(
                "Output Job \"{}\" cannot write its DXF:{entry} {}; fix it with \
                 `output.job.set {{dxf: {{entries}}}}`",
                job.name, problem.message
            ))
        })?;
        written.push((dxf_name, "dxf", dxf.bytes));
    }
    if job.outputs.step {
        cx.progress(3.8, Some(STEPS), "Writing the STEP");
        let project = cx.project()?;
        let models = |hash: &str| cx.model_text(hash);
        // The whole board, whatever is selected; a missing or open outline blocked the
        // run already.
        let proofs = crate::mesh_cache::proofs(cx.user_dirs());
        let options = &job.step;
        let step =
            super::export_step::export(project, &pcb, options, None, &version, &models, &proofs)?;
        warnings.extend(step.problems.iter().map(checks::step_problem));
        let bytes = step.encode(reda_output::StepCompression::Plain);
        written.push((step_name, "step", bytes));
    }
    if job.outputs.board_images {
        cx.progress(3.9, Some(STEPS), "Drawing the board images");
        let drawn = board_images::draw(cx, &job, &stem)?;
        warnings.extend(drawn.problems.iter().map(checks::board_image_problem));
        written.extend(drawn.files);
    }
    if job.outputs.reports {
        cx.progress(4.0, Some(STEPS), "Writing the check reports");
        for which in JobReport::ALL {
            if !which.applies(cx.project()?) {
                continue;
            }
            let bytes = job_report(cx, which, created)?;
            written.push((
                format!("{REPORTS}/{}", which.file_name(&name)),
                which.function(),
                bytes,
            ));
        }
    }
    let manifest_bytes = manifest::manifest(&manifest::Run {
        version: &version,
        job: &job,
        preset: &preset,
        pcb: pcb.uuid,
        revision: &revision,
        created,
        zip: (&zip_name, &zip),
        files: &written,
        warnings: &warnings,
    })?;

    cx.progress(5.0, Some(STEPS), "Writing files");
    cx.check_cancelled()?;
    let destination: PathBuf = folder.join(destination).components().collect();
    let mut stale: Vec<String> = Vec::new();
    for name in known
        .iter()
        .filter(|name| super::project::check_file_stem(name).is_ok())
    {
        // The top level too: runs before `fab/` wrote the files there.
        stale.push(name.clone());
        stale.push(format!("{FAB}/{name}"));
    }
    stale.extend(
        JobReport::ALL
            .iter()
            .map(|r| format!("{REPORTS}/{}", r.file_name(&name))),
    );
    stale.extend(last_run(&destination));
    write_all(&destination, &stale, &written, &manifest_bytes)?;
    cx.progress(STEPS, Some(STEPS), "Done");

    Ok(JobRunResult {
        zip: destination.join(&zip_name),
        manifest: destination.join(manifest::MANIFEST),
        destination,
        files: written
            .iter()
            .map(|(path, function, _)| WrittenFile {
                path: path.clone(),
                function,
            })
            .collect(),
        skipped,
        warnings,
    })
}

/// Checks that the active zip entries have usable, distinct filenames.
pub(crate) fn check_zip_names<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<(), ZipNameProblem> {
    let mut names = BTreeMap::new();
    for (name, function) in entries {
        super::project::check_file_stem(name).map_err(|why| {
            ZipNameProblem::Invalid(format!("Output file {function} cannot use {name:?}: {why}"))
        })?;
        if let Some((previous, previous_name)) = names.insert(name.to_lowercase(), (function, name))
        {
            return Err(ZipNameProblem::Clash {
                first: (previous_name.to_owned(), previous.to_owned()),
                second: (name.to_owned(), function.to_owned()),
            });
        }
    }
    Ok(())
}

/// Why the files of a run can't take their names.
#[derive(Debug)]
pub(crate) enum ZipNameProblem {
    /// A name that is not a usable file name.
    Invalid(String),
    /// Two files, each `(name, function)`, that resolve to the same name.
    Clash {
        first: (String, String),
        second: (String, String),
    },
}

impl std::fmt::Display for ZipNameProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(why) => f.write_str(why),
            Self::Clash { first, second } => write!(
                f,
                "Output filenames clash between {} ({:?}) and {} ({:?})",
                first.1, first.0, second.1, second.0
            ),
        }
    }
}

/// The folder in the destination that holds loose copies of the zip's files.
const FAB: &str = "fab";
/// The folder in the destination that holds the check reports.
const REPORTS: &str = "reports";

/// The paths the last run's manifest in `destination` lists, the zip among them; only
/// plain relative paths, so a hand-edited manifest can't reach outside the folder.
fn last_run(destination: &Path) -> Vec<String> {
    let Ok(bytes) = std::fs::read(destination.join(manifest::MANIFEST)) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Vec::new();
    };
    let files = value["files"].as_array().into_iter().flatten();
    files
        .chain([&value["zip"]])
        .filter_map(|f| f["path"].as_str())
        .filter(|path| {
            !path.is_empty()
                && !path.starts_with('/')
                && !path.contains('\\')
                && !path.contains(':')
                && path
                    .split('/')
                    .all(|p| !p.is_empty() && p != "." && p != "..")
        })
        .map(str::to_owned)
        .collect()
}

/// Writes `files` and the manifest into `destination`, first removing every file in
/// `stale` (what a run of this job could have written) so turning an output off or
/// renaming the zip drops the old files. Other files in the folder are left alone.
fn write_all(
    destination: &Path,
    stale: &[String],
    files: &[(String, &'static str, Vec<u8>)],
    manifest: &[u8],
) -> Result<(), CommandError> {
    let failed = |path: &Path, e: std::io::Error| {
        CommandError::internal(format!("could not write {}: {e}", path.display()))
    };
    let at = |rel: &str| -> PathBuf {
        rel.split('/')
            .fold(destination.to_path_buf(), |p, s| p.join(s))
    };
    std::fs::create_dir_all(destination).map_err(|e| failed(destination, e))?;
    for rel in stale {
        let path = at(rel);
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(&path, e)),
            _ => {}
        }
    }
    for folder in [FAB, REPORTS] {
        // Gone when it is left empty, as when the reports are turned off.
        let _ = std::fs::remove_dir(destination.join(folder));
    }
    for (rel, _, bytes) in files {
        let path = at(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| failed(parent, e))?;
        }
        write_atomic(&path, bytes).map_err(|e| failed(&path, e))?;
    }
    let path = destination.join(manifest::MANIFEST);
    write_atomic(&path, manifest).map_err(|e| failed(&path, e))
}
