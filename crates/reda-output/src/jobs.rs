//! Output Jobs on the Project stack: add, edit, duplicate and delete.

use reda_command::{Command, CommandError, Context, Kind, Length, Meta, Registry};
use reda_model::{
    Antialiasing, BoardImagesOptions, DocumentKind, DxfEntry, DxfOptions, DxfUnit, FaceView,
    NAME_TEMPLATE_TOKENS, NameTemplate, NotFittedPaste, Object, OutputJob, Outputs, PdfColour,
    Project, RenderBackground, RenderShow, Shadows, StepOptions, Uuid,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::StepProblem;

/// Adds every Output Job Command.
pub fn register_all(registry: &mut Registry) {
    registry.add(JobAdd);
    registry.add(JobSet);
    registry.add(JobDuplicate);
    registry.add(JobDelete);
}

/// A new Output Job that writes every output to the default destination. `project.new`
/// and `output.job.add` both build their job with it.
pub fn new_job(uuid: Uuid, name: String, pcb: Uuid, fab_preset: Uuid) -> OutputJob {
    OutputJob {
        uuid,
        name,
        pcb,
        fab_preset,
        outputs: Outputs::ALL,
        destination: None,
        name_template: NameTemplate::default(),
        not_fitted_paste: NotFittedPaste::Keep,
        schematic_pdf_colour: PdfColour::Colour,
        dxf: DxfOptions::default(),
        step: StepOptions::default(),
        board_images: BoardImagesOptions::default(),
    }
}

/// What a Command that creates a job returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct JobCreated {
    /// The new job's UUID.
    pub uuid: Uuid,
    /// Its name.
    pub name: String,
    /// What was asked for and not done: a retired option.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<StepProblem>,
}

/// An edited job, and what was asked for and not done.
#[derive(Debug, Serialize, JsonSchema)]
pub struct JobEdited {
    #[serde(flatten)]
    pub job: OutputJob,
    /// A retired option among the params.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<StepProblem>,
}

/// Which outputs to write; each one left out keeps its current value (on for a new job).
#[derive(Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OutputsParam {
    #[serde(default)]
    pub gerber: Option<bool>,
    #[serde(default)]
    pub drill: Option<bool>,
    #[serde(default)]
    pub bom: Option<bool>,
    #[serde(default)]
    pub cpl: Option<bool>,
    #[serde(default)]
    pub fab_notes: Option<bool>,
    #[serde(default)]
    pub drill_report: Option<bool>,
    #[serde(default)]
    pub gerber_job: Option<bool>,
    #[serde(default)]
    pub reports: Option<bool>,
    #[serde(default)]
    pub schematic_pdf: Option<bool>,
    /// The DXF of the board for MCAD, `<stem>.dxf` beside the zip; off for a new job.
    #[serde(default)]
    pub dxf: Option<bool>,
    /// The STEP of the board and its Bodies for MCAD, `<stem>.step` beside the zip; off
    /// for a new job.
    #[serde(default)]
    pub step: Option<bool>,
    /// The Board Images, one PNG per view as `<stem>-<view>.png` beside the zip; off for
    /// a new job.
    #[serde(default)]
    pub board_images: Option<bool>,
}

impl OutputsParam {
    fn apply(self, outputs: &mut Outputs) {
        let fields = [
            (self.gerber, &mut outputs.gerber),
            (self.drill, &mut outputs.drill),
            (self.bom, &mut outputs.bom),
            (self.cpl, &mut outputs.cpl),
            (self.fab_notes, &mut outputs.fab_notes),
            (self.drill_report, &mut outputs.drill_report),
            (self.gerber_job, &mut outputs.gerber_job),
            (self.reports, &mut outputs.reports),
            (self.schematic_pdf, &mut outputs.schematic_pdf),
            (self.dxf, &mut outputs.dxf),
            (self.step, &mut outputs.step),
            (self.board_images, &mut outputs.board_images),
        ];
        for (value, field) in fields {
            if let Some(value) = value {
                *field = value;
            }
        }
    }
}

fn job(project: &Project, uuid: Uuid) -> Result<OutputJob, CommandError> {
    project
        .output_job(uuid)
        .cloned()
        .ok_or_else(|| CommandError::not_found(format!("no Output Job has UUID {uuid}")))
}

fn check_preset(project: &Project, uuid: Uuid) -> Result<(), CommandError> {
    match project.fab_preset(uuid) {
        Some(_) => Ok(()),
        None => Err(CommandError::invalid_params(
            "/fab_preset",
            format!("the Project has no Fab Preset copy with UUID {uuid}"),
        )),
    }
}

fn check_pcb(project: &Project, uuid: Uuid) -> Result<(), CommandError> {
    match project.document(uuid) {
        Some(d) if d.kind == DocumentKind::Pcb => Ok(()),
        _ => Err(CommandError::invalid_params(
            "/pcb",
            format!("{uuid} is not a PCB Document of this Project"),
        )),
    }
}

/// A destination param: a `/`-separated folder inside the Project folder, or empty for the
/// default.
pub fn job_destination(value: String) -> Result<Option<String>, CommandError> {
    let value = value.trim().trim_end_matches('/').to_owned();
    if value.is_empty() {
        return Ok(None);
    }
    let escapes = value.starts_with('/')
        || value.contains('\\')
        || value.contains(':')
        || value.split('/').any(|part| part.is_empty() || part == "..");
    if escapes {
        return Err(CommandError::invalid_params(
            "/destination",
            "the destination must be a /-separated folder inside the Project folder",
        ));
    }
    // The same tokens as the name template; the run resolves them.
    let known = |name: &str| NAME_TEMPLATE_TOKENS.contains(&name).then(String::new);
    reda_model::text::resolve(&value, known).map_err(|e| {
        CommandError::invalid_params("/destination", format!("the destination: {e}"))
    })?;
    Ok(Some(value))
}

/// The value of each name template token for a run of `job` on `date` (`YYYY-MM-DD`),
/// with the Fab Preset copy named `preset`.
pub fn name_values<'a>(
    project: &'a Project,
    job: &'a OutputJob,
    preset: &'a str,
    date: &'a str,
) -> impl Fn(&str) -> Option<String> + 'a {
    move |token: &str| {
        Some(match token {
            "project" => project.props().name.clone(),
            "job" => job.name.clone(),
            "revision" => project.props().properties.revision.clone(),
            "date" => date.to_owned(),
            "preset" => preset.to_owned(),
            _ => return None,
        })
    }
}

/// The job's destination relative to the Project folder, `/`-separated, with the name
/// template's tokens resolved by `values`. An empty part (an unset revision) is dropped;
/// a value that would leave the Project folder is refused, with why.
pub fn resolve_destination(
    job: &OutputJob,
    values: impl Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let raw = job.destination();
    let resolved = match &job.destination {
        Some(raw) => {
            reda_model::text::resolve(raw, values).map_err(|e| format!("the destination: {e}"))?
        }
        None => raw,
    };
    let parts: Vec<&str> = resolved.split('/').filter(|p| !p.is_empty()).collect();
    let escapes = parts.is_empty()
        || resolved.contains('\\')
        || resolved.contains(':')
        || parts.iter().any(|p| *p == ".." || *p == ".");
    if escapes {
        return Err(format!(
            "Output Job \"{}\": the destination \"{resolved}\" is not a folder inside the \
             Project folder",
            job.name
        ));
    }
    Ok(parts.join("/"))
}

/// What the DXF output writes; each key left out keeps the job's value.
#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DxfParam {
    /// The ticked entries, each one DXF layer: `board_outline`, `holes`, a Mechanical
    /// Layer's UUID, or `{kind: assembly | courtyard, side}`.
    #[serde(default)]
    pub entries: Option<Vec<DxfEntry>>,
    /// `mm` or `inch`.
    #[serde(default)]
    pub unit: Option<DxfUnit>,
}

/// What the STEP output writes, as `pcb.export_step` takes it (an Output Job always
/// exports the whole board, so there is no `selection_only`); each key left out keeps the
/// job's value.
#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StepParam {
    /// Cut through Via holes.
    #[serde(default)]
    pub via_holes: Option<bool>,
    /// Leave round holes under this diameter uncut; `null` cuts every hole again.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub skip_holes_under: Option<Option<Length>>,
    /// Write Not Fitted Components too.
    #[serde(default)]
    pub include_not_fitted: Option<bool>,
    /// Deprecated and without effect: Stand-in Bodies are no longer made. `true` is listed
    /// in `problems`.
    #[serde(default)]
    #[schemars(extend("deprecated" = true))]
    pub stand_ins: Option<bool>,
    /// Text put in front of every product name; `null` or empty clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub name_prefix: Option<Option<String>>,
}

impl StepParam {
    /// What of it is not followed: `stand_ins: true`.
    fn problems(step: Option<&StepParam>) -> Vec<StepProblem> {
        let asked = step.is_some_and(|s| s.stand_ins == Some(true));
        (asked.then(StepProblem::stand_ins_retired).into_iter()).collect()
    }

    /// Applies the keys given to `options`, refusing a diameter that is not positive at
    /// `<at>/skip_holes_under`.
    pub fn apply(self, options: &mut StepOptions, at: &str) -> Result<(), CommandError> {
        if let Some(value) = self.via_holes {
            options.via_holes = value;
        }
        if let Some(value) = self.skip_holes_under {
            options.skip_holes_under = check_skip(value, at)?;
        }
        if let Some(value) = self.include_not_fitted {
            options.include_not_fitted = value;
        }
        if let Some(value) = self.name_prefix {
            options.name_prefix = value.filter(|p| !p.is_empty());
        }
        Ok(())
    }
}

/// A Skip holes under diameter: positive, or none.
pub fn check_skip(
    value: Option<Length>,
    at: &str,
) -> Result<Option<reda_model::geom::Nm>, CommandError> {
    match value {
        Some(length) if length.nm().0 <= 0 => Err(CommandError::invalid_params(
            &format!("{at}/skip_holes_under"),
            "the diameter must be positive; leave it out to cut every hole",
        )),
        value => Ok(value.map(Length::nm)),
    }
}

/// What the Board images output draws, as `document.render` in 3D takes it but with
/// `views`, a list of face names, one image each; each key left out keeps the job's
/// value.
#[derive(Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BoardImagesParam {
    /// The face views drawn, one image each, each at most once: `top`, `bottom`,
    /// `front`, `back`, `left`, `right` or `three_quarter`.
    #[serde(default)]
    pub views: Option<Vec<FaceView>>,
    /// The longer side in pixels, 1 to 8192.
    #[serde(default)]
    pub size: Option<u32>,
    /// `transparent` or `theme` (the dark theme's canvas background).
    #[serde(default)]
    pub background: Option<RenderBackground>,
    /// The Show set, merged key by key into the job's: `bodies`, `silkscreen`, `copper`
    /// and `board` each `{on, opacity}` with the opacity in whole percent (0 to 100),
    /// `solder_mask` and `height_areas` true or false.
    #[serde(default)]
    pub show: Option<RenderShow>,
    /// Draw Not Fitted Components too.
    #[serde(default)]
    pub include_not_fitted: Option<bool>,
    /// Draw the manufacturers' logos that Parts brought with them.
    #[serde(default)]
    pub logos: Option<bool>,
    /// How the edges are smoothed, as `document.render` takes it.
    #[serde(default)]
    pub antialiasing: Option<Antialiasing>,
    /// How the shadows are drawn, as `document.render` takes it.
    #[serde(default)]
    pub shadows: Option<Shadows>,
}

/// The largest Board Image side, as `document.render` takes it.
const MAX_IMAGE_SIZE: u32 = 8192;

impl BoardImagesParam {
    /// Applies the keys given to `options`, refusing a size out of range, a view given
    /// twice and an opacity past 100 percent under `at`.
    pub fn apply(self, options: &mut BoardImagesOptions, at: &str) -> Result<(), CommandError> {
        if let Some(views) = self.views {
            for (i, view) in views.iter().enumerate() {
                if views[..i].contains(view) {
                    return Err(CommandError::invalid_params(
                        &format!("{at}/views/{i}"),
                        format!("the view {} is ticked twice", view.name()),
                    ));
                }
            }
            options.views = views;
        }
        if let Some(size) = self.size {
            if !(1..=MAX_IMAGE_SIZE).contains(&size) {
                return Err(CommandError::invalid_params(
                    &format!("{at}/size"),
                    format!("size must be 1 to {MAX_IMAGE_SIZE} pixels"),
                ));
            }
            options.size = size;
        }
        if let Some(background) = self.background {
            options.background = background;
        }
        if let Some(show) = self.show {
            if let Some((kind, opacity)) = show.bad_opacity() {
                return Err(CommandError::invalid_params(
                    &format!("{at}/show/{kind}/opacity"),
                    format!("the opacity {opacity} is not between 0 and 100 percent"),
                ));
            }
            options.show = options.show.merged(&show).normalized();
        }
        if let Some(value) = self.include_not_fitted {
            options.include_not_fitted = value;
        }
        if let Some(value) = self.logos {
            options.logos = value;
        }
        if let Some(antialiasing) = self.antialiasing {
            options.antialiasing = antialiasing;
        }
        if let Some(shadows) = self.shadows {
            options.shadows = shadows;
        }
        Ok(())
    }
}

/// A key that may be `null`: left out is `None`, `null` is `Some(None)`.
fn nullable<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

/// The settings `output.job.add` and `output.job.set` share; each one left out keeps the
/// job's value.
struct JobSettings {
    outputs: Option<OutputsParam>,
    destination: Option<String>,
    name_template: Option<String>,
    not_fitted_paste: Option<NotFittedPaste>,
    schematic_pdf_colour: Option<PdfColour>,
    dxf: Option<DxfParam>,
    step: Option<StepParam>,
    board_images: Option<BoardImagesParam>,
}

impl JobSettings {
    fn apply(self, project: &Project, job: &mut OutputJob) -> Result<(), CommandError> {
        if let Some(outputs) = self.outputs {
            outputs.apply(&mut job.outputs);
        }
        if let Some(value) = self.destination {
            job.destination = job_destination(value)?;
        }
        if let Some(value) = self.name_template {
            job.name_template = NameTemplate::new(value).map_err(|reason| {
                CommandError::invalid_params("/name_template", reason.to_string())
            })?;
        }
        if let Some(value) = self.not_fitted_paste {
            job.not_fitted_paste = value;
        }
        if let Some(value) = self.schematic_pdf_colour {
            job.schematic_pdf_colour = value;
        }
        if let Some(step) = self.step {
            step.apply(&mut job.step, "/step")?;
        }
        if let Some(images) = self.board_images {
            images.apply(&mut job.board_images, "/board_images")?;
        }
        // Entries given are checked against the job's board; a run checks them again, as
        // the board's Layers may change after.
        if let Some(dxf) = self.dxf {
            if let Some(entries) = dxf.entries {
                job.dxf.entries = entries;
            }
            if let Some(unit) = dxf.unit {
                job.dxf.unit = unit;
            }
            let Some(pcb) = project.pcb_document(job.pcb) else {
                return Ok(());
            };
            crate::check_entries(pcb, &job.dxf.entries).map_err(|problem| {
                let pointer = match problem.index {
                    Some(i) => format!("/dxf/entries/{i}"),
                    None => "/dxf/entries".to_owned(),
                };
                CommandError::invalid_params(&pointer, problem.message)
            })?;
        }
        Ok(())
    }
}

/// A trimmed job name no other job (but `except`) has, compared case-insensitively.
fn free_name(project: &Project, name: &str, except: Option<Uuid>) -> Result<String, CommandError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(CommandError::invalid_params("/name", "the name is empty"));
    }
    if let Some(other) = project
        .output_jobs()
        .find(|j| j.name.eq_ignore_ascii_case(name) && Some(j.uuid) != except)
    {
        return Err(CommandError::invalid_params(
            "/name",
            format!("an Output Job named {:?} already exists", other.name),
        ));
    }
    Ok(name.to_owned())
}

/// `base`, or `base 2`, `base 3`… : the first name no job has.
fn unique_name(project: &Project, base: &str) -> String {
    let taken = |name: &str| {
        project
            .output_jobs()
            .any(|j| j.name.eq_ignore_ascii_case(name))
    };
    let mut name = base.to_owned();
    let mut n = 2;
    while taken(&name) {
        name = format!("{base} {n}");
        n += 1;
    }
    name
}

pub struct JobAdd;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobAddParams {
    /// The Project's copy of the Fab Preset the job uses (`fab_preset.add` makes one).
    pub fab_preset: Uuid,
    /// The job name; defaults to the preset's name, numbered if taken.
    #[serde(default)]
    pub name: Option<String>,
    /// The PCB Document to plot; defaults to the Project's PCB Document.
    #[serde(default)]
    pub pcb: Option<Uuid>,
    /// Which outputs to write; every output by default.
    #[serde(default)]
    pub outputs: Option<OutputsParam>,
    /// The output folder inside the Project folder; defaults to `outputs/<job name>`.
    #[serde(default)]
    pub destination: Option<String>,
    /// Names the zip and the BOM and CPL files, from `${project}`, `${job}`,
    /// `${revision}`, `${date}` and `${preset}`; defaults to `${project}-${job}`.
    #[serde(default)]
    pub name_template: Option<String>,
    /// Keep or remove Not Fitted Components' paste openings.
    #[serde(default)]
    pub not_fitted_paste: Option<NotFittedPaste>,
    /// The schematic PDF in colour or mono.
    #[serde(default)]
    pub schematic_pdf_colour: Option<PdfColour>,
    /// What the DXF output writes: `entries` (the Board Outline and drilled holes by
    /// default) and `unit` (`mm` by default).
    #[serde(default)]
    pub dxf: Option<DxfParam>,
    /// What the STEP output writes: `via_holes` (off), `skip_holes_under` (none),
    /// `include_not_fitted` (off) and `name_prefix` (none).
    #[serde(default)]
    pub step: Option<StepParam>,
    /// What the Board images output draws: `views` (`three_quarter`, `top` and `bottom`),
    /// `size` (2048), `background` (`transparent`), `show` (everything on),
    /// `include_not_fitted` (off), `logos` (on), `antialiasing` (`progressive_32`) and
    /// `shadows` (`area_64_ao`).
    #[serde(default)]
    pub board_images: Option<BoardImagesParam>,
}

impl Command for JobAdd {
    const META: Meta = Meta {
        id: "output.job.add",
        title: "New Output Job",
        description: "Adds an Output Job that plots a PCB Document with one of the Project's \
                      Fab Preset copies. It writes every output to `outputs/<job name>` \
                      unless told otherwise.",
        category: "output",
        icon: "output_job_add",
        kind: Kind::Edit,
    };
    type Params = JobAddParams;
    type Output = JobCreated;

    fn run(&self, cx: &mut Context<'_>, p: JobAddParams) -> Result<JobCreated, CommandError> {
        let project = cx.project()?;
        check_preset(project, p.fab_preset)?;
        let pcb = match p.pcb {
            Some(pcb) => {
                check_pcb(project, pcb)?;
                pcb
            }
            None => project.pcb().map(|pcb| pcb.uuid).ok_or_else(|| {
                CommandError::unavailable(
                    "the Project has no PCB Document; add one with `document.add {kind: pcb}`",
                )
            })?,
        };
        let name = match p.name {
            Some(name) => free_name(project, &name, None)?,
            None => {
                let preset = project.fab_preset(p.fab_preset).expect("checked above");
                unique_name(project, &preset.name)
            }
        };
        let problems = StepParam::problems(p.step.as_ref());
        let uuid = cx.new_id();
        let project = cx.project()?;
        let mut job = new_job(uuid, name, pcb, p.fab_preset);
        JobSettings {
            outputs: p.outputs,
            destination: p.destination,
            name_template: p.name_template,
            not_fitted_paste: p.not_fitted_paste,
            schematic_pdf_colour: p.schematic_pdf_colour,
            dxf: p.dxf,
            step: p.step,
            board_images: p.board_images,
        }
        .apply(project, &mut job)?;
        let created = JobCreated {
            uuid: job.uuid,
            name: job.name.clone(),
            problems,
        };
        cx.tx()?.insert(Object::OutputJob(job))?;
        Ok(created)
    }
}

pub struct JobSet;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobSetParams {
    /// The job's UUID.
    pub job: Uuid,
    #[serde(default)]
    pub name: Option<String>,
    /// The PCB Document to plot, for instance to repair a broken job.
    #[serde(default)]
    pub pcb: Option<Uuid>,
    /// Another of the Project's Fab Preset copies.
    #[serde(default)]
    pub fab_preset: Option<Uuid>,
    #[serde(default)]
    pub outputs: Option<OutputsParam>,
    /// The output folder inside the Project folder; empty for `outputs/<job name>`.
    #[serde(default)]
    pub destination: Option<String>,
    /// Names the zip and the BOM and CPL files, from `${project}`, `${job}`,
    /// `${revision}`, `${date}` and `${preset}`; defaults to `${project}-${job}`.
    #[serde(default)]
    pub name_template: Option<String>,
    /// Keep or remove Not Fitted Components' paste openings.
    #[serde(default)]
    pub not_fitted_paste: Option<NotFittedPaste>,
    /// The schematic PDF in colour or mono.
    #[serde(default)]
    pub schematic_pdf_colour: Option<PdfColour>,
    /// What the DXF output writes: `entries` and `unit`; each key left out is kept.
    #[serde(default)]
    pub dxf: Option<DxfParam>,
    /// What the STEP output writes: `via_holes`, `skip_holes_under`,
    /// `include_not_fitted` and `name_prefix`; each key left out is kept.
    #[serde(default)]
    pub step: Option<StepParam>,
    /// What the Board images output draws: `views`, `size`, `background`, `show` (merged
    /// key by key), `include_not_fitted`, `logos`, `antialiasing` and `shadows`; each key
    /// left out is kept.
    #[serde(default)]
    pub board_images: Option<BoardImagesParam>,
}

impl Command for JobSet {
    const META: Meta = Meta {
        id: "output.job.set",
        title: "Edit Output Job",
        description: "Changes an Output Job's name, PCB Document, Fab Preset copy, outputs, \
                      destination, name template, Not Fitted paste, schematic PDF colour, \
                      DXF entries and unit, STEP options or Board images (`views`, `size`, \
                       `background`, `show`, `include_not_fitted`, `logos`, \
                       `antialiasing`, `shadows`). \
                      Values left out are kept; an empty `destination` restores \
                      the default. Returns the job.",
        category: "output",
        icon: "output_job_edit",
        kind: Kind::Edit,
    };
    type Params = JobSetParams;
    type Output = JobEdited;

    fn run(&self, cx: &mut Context<'_>, p: JobSetParams) -> Result<JobEdited, CommandError> {
        let problems = StepParam::problems(p.step.as_ref());
        let project = cx.project()?;
        let mut job = job(project, p.job)?;
        if let Some(name) = p.name {
            job.name = free_name(project, &name, Some(job.uuid))?;
        }
        if let Some(pcb) = p.pcb {
            check_pcb(project, pcb)?;
            job.pcb = pcb;
        }
        if let Some(preset) = p.fab_preset {
            check_preset(project, preset)?;
            job.fab_preset = preset;
        }
        JobSettings {
            outputs: p.outputs,
            destination: p.destination,
            name_template: p.name_template,
            not_fitted_paste: p.not_fitted_paste,
            schematic_pdf_colour: p.schematic_pdf_colour,
            dxf: p.dxf,
            step: p.step,
            board_images: p.board_images,
        }
        .apply(project, &mut job)?;
        cx.tx()?.replace(Object::OutputJob(job.clone()))?;
        Ok(JobEdited { job, problems })
    }
}

pub struct JobDuplicate;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobRef {
    /// The job's UUID.
    pub job: Uuid,
}

impl Command for JobDuplicate {
    const META: Meta = Meta {
        id: "output.job.duplicate",
        title: "Duplicate Output Job",
        description: "Adds a copy of an Output Job named \"<name> copy\" (numbered if taken). \
                      A custom destination is not copied, so the two jobs write to different \
                      folders.",
        category: "output",
        icon: "duplicate",
        kind: Kind::Edit,
    };
    type Params = JobRef;
    type Output = JobCreated;

    fn run(&self, cx: &mut Context<'_>, p: JobRef) -> Result<JobCreated, CommandError> {
        let project = cx.project()?;
        let mut copy = job(project, p.job)?;
        copy.name = unique_name(project, &format!("{} copy", copy.name));
        copy.destination = None;
        copy.uuid = cx.new_id();
        let created = JobCreated {
            uuid: copy.uuid,
            name: copy.name.clone(),
            problems: Vec::new(),
        };
        cx.tx()?.insert(Object::OutputJob(copy))?;
        Ok(created)
    }
}

pub struct JobDelete;

impl Command for JobDelete {
    const META: Meta = Meta {
        id: "output.job.delete",
        title: "Delete Output Job",
        description: "Deletes an Output Job. Its Fab Preset copy and any files it wrote stay.",
        category: "output",
        icon: "delete",
        kind: Kind::Edit,
    };
    type Params = JobRef;
    type Output = ();

    fn run(&self, cx: &mut Context<'_>, p: JobRef) -> Result<(), CommandError> {
        job(cx.project()?, p.job)?;
        cx.tx()?.remove(p.job)?;
        Ok(())
    }
}
