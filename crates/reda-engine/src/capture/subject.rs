//! What an inspection view is of: a Model, a Part, a Footprint or a board, as it is at one
//! revision, with the places a view may look for on it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reda_3d::vec3::{mul, unit};
use reda_3d::{
    Bounds3, Builder, MeshCache, Model, Models, NativeModel, Options, Placed, Scene, Source,
};
use reda_command::{CommandError, Context, Need};
use reda_model::{Appearance, Fields, Footprint, LibraryElement, PcbDocument, Side, Uuid};
use reda_package::{Package, sha256_hex};
use reda_schematic::Aspect;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::appearance::Note;
use crate::board_image;
use crate::commands::model_package::accepted;
use crate::library::{LibraryVersion, footprint_version};
use crate::library_update::{self, Taking};
use crate::resolve::{Of, Tools, looks};

/// What to draw. `revision` guards it: the call fails when it isn't at that one any more.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    /// One of REDA's own Models by the folder with its `package.json`, or a STEP file.
    Model {
        path: PathBuf,
        /// The Named configuration; the first when left out.
        #[serde(default)]
        configuration: Option<Uuid>,
        /// The finish; the base one when left out.
        #[serde(default)]
        finish: Option<Uuid>,
        #[serde(default)]
        revision: Option<String>,
    },
    /// A Part of a family in an editable Library, with its own print and finishes.
    Part {
        /// The Library's folder.
        path: PathBuf,
        /// The Part's MPN or UUID.
        part: String,
        /// The Named configuration of its shape; the first when left out.
        #[serde(default)]
        configuration: Option<Uuid>,
        /// The finish of its shape, under the Part's own finishes.
        #[serde(default)]
        finish: Option<Uuid>,
        /// Folders of the Libraries it pins.
        #[serde(default)]
        dependencies: Vec<PathBuf>,
        #[serde(default)]
        revision: Option<String>,
    },
    /// A Footprint by UUID: one open for editing, one on a board of the Project, or one in a
    /// registered Library, the first there is.
    Footprint {
        id: Uuid,
        #[serde(default)]
        revision: Option<String>,
    },
    /// A Component or placed Footprint before or after an Update from Library that hasn't been
    /// applied, on its Pads and with its own print. Nothing changes.
    Update {
        /// The Component, or the Footprint instance of one that is on the board alone.
        of: Uuid,
        side: UpdateSide,
        /// The aspects it takes, as in the preview; all by default.
        #[serde(default)]
        aspects: Option<Vec<Aspect>>,
        /// Another Part in its place instead, by UUID, as Replace Part would give it.
        #[serde(default)]
        part: Option<Uuid>,
        /// With `part`, which of its Footprints; as in the Replace by default.
        #[serde(default)]
        footprint: Option<Uuid>,
        #[serde(default)]
        revision: Option<String>,
    },
    /// A PCB Document of the open Project.
    Board {
        document: Uuid,
        /// Draw Not Fitted Components too.
        #[serde(default)]
        include_not_fitted: bool,
        #[serde(default)]
        revision: Option<String>,
    },
}

/// Which side of an update is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UpdateSide {
    /// As it is on the sheet, or on the board for a Footprint there alone.
    Before,
    /// As the update leaves it.
    After,
    /// As it is on the board, which a Component's update reaches with Sync alone.
    Board,
}

/// A place a view can look for.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    /// The Designator of the Component it is on; empty for a Model or a Footprint alone.
    pub owner: String,
    /// A contact's number, or the text printed.
    pub name: String,
    /// What it takes, in mm.
    pub bounds: Bounds3,
    /// The way out of the surface it is on, a unit vector.
    pub out: [f64; 3],
    /// The way print reads.
    pub reads: [f64; 3],
}

impl Anchor {
    /// Its name after its Component's.
    pub fn full_name(&self) -> String {
        match self.owner.as_str() {
            "" => self.name.clone(),
            owner => format!("{owner}.{}", self.name),
        }
    }
}

/// Something that isn't drawn, or not as it should be.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DrawProblem {
    /// What it is about: a Designator, a role, a Part.
    pub about: String,
    pub message: String,
}

/// What is drawn, ready to look at.
#[derive(Clone, Debug)]
pub struct Subject {
    /// The digest of what it was made from.
    pub revision: String,
    pub scene: Scene,
    /// The box round all of it.
    pub bounds: Bounds3,
    pub contacts: Vec<Anchor>,
    pub prints: Vec<Anchor>,
    /// Whether there is a board under it.
    pub on_board: bool,
    pub problems: Vec<DrawProblem>,
}

impl Target {
    /// What reading it needs permission for, from the params as given.
    pub fn needs(target: &Value) -> Vec<Need> {
        let mut needs = Need::reads(target, &["path"]);
        needs.extend(Need::reads_each(target, "dependencies"));
        needs
    }

    /// Its `kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Target::Model { .. } => "model",
            Target::Part { .. } => "part",
            Target::Footprint { .. } => "footprint",
            Target::Update { .. } => "update",
            Target::Board { .. } => "board",
        }
    }

    /// Whether it is something of the open Project.
    pub fn is_open(&self) -> bool {
        matches!(self, Target::Board { .. } | Target::Update { .. })
    }

    /// What it draws now: only what `selection` names, everything when that is empty.
    pub fn read(&self, cx: &Context<'_>, selection: &[String]) -> Result<Subject, CommandError> {
        let meshes = crate::mesh_cache::mesh_cache(cx.user_dirs());
        let (subject, expected) = match self {
            Target::Model {
                path,
                configuration,
                finish,
                revision,
            } => {
                let subject = match path.is_file() {
                    true => step(path, (*configuration, *finish), selection)?,
                    false => native(path, *configuration, *finish, selection, &meshes)?,
                };
                (subject, revision)
            }
            Target::Part {
                path,
                part: name,
                configuration,
                finish,
                dependencies,
                revision,
            } => {
                let shown = (*configuration, *finish);
                (
                    part(
                        path,
                        name,
                        dependencies,
                        shown,
                        selection,
                        (&meshes, &Tools::of(cx)),
                    )?,
                    revision,
                )
            }
            Target::Footprint { id, revision } => {
                (footprint(cx, *id, selection, &meshes)?, revision)
            }
            Target::Update {
                of,
                side,
                aspects,
                part,
                footprint,
                revision,
            } => (
                update(
                    cx,
                    (*of, *side),
                    Taking {
                        aspects: aspects.as_deref(),
                        part: *part,
                        footprint: *footprint,
                    },
                    selection,
                    &meshes,
                )?,
                revision,
            ),
            Target::Board {
                document,
                include_not_fitted,
                revision,
            } => (
                board(cx, *document, *include_not_fitted, selection, &meshes)?,
                revision,
            ),
        };
        match expected {
            Some(expected) if *expected != subject.revision => {
                Err(CommandError::conflict(format!(
                    "it has changed: it is at revision {} now, not {expected}",
                    subject.revision
                )))
            }
            _ => Ok(subject),
        }
    }
}

/// The digest of `value` as it is written.
fn digest(value: &impl Serialize) -> Result<String, CommandError> {
    let bytes = serde_json::to_vec(value).map_err(|e| CommandError::internal(e.to_string()))?;
    Ok(sha256_hex(&bytes))
}

/// The refusal of the `i`th of the selection.
fn unknown(i: usize, asked: &str, what: &str) -> CommandError {
    CommandError::invalid_params(
        &format!("/selection/{i}"),
        format!("\"{asked}\" is no {what} that is drawn"),
    )
}

fn finished(
    revision: String,
    scene: Scene,
    contacts: Vec<Anchor>,
    owner: &dyn Fn(Option<Uuid>) -> String,
    on_board: bool,
    problems: Vec<DrawProblem>,
) -> Result<Subject, CommandError> {
    let bounds = scene
        .bounds()
        .ok_or_else(|| CommandError::rejected("nothing of it can be drawn"))?;
    Ok(Subject {
        prints: prints(&scene, owner),
        revision,
        scene,
        bounds,
        contacts,
        on_board,
        problems,
    })
}

/// Every line of text and mark in `scene`; bands have no way up.
fn prints(scene: &Scene, owner: &dyn Fn(Option<Uuid>) -> String) -> Vec<Anchor> {
    let mut out = Vec::new();
    for mesh in &scene.meshes {
        let turned = |v: [f32; 3]| unit(mul(&mesh.transform.rotation, v.map(f64::from)));
        for print in mesh.prints.iter() {
            let Some([way, reads]) = print.facing() else {
                continue;
            };
            let points = print.reach();
            let points = points
                .iter()
                .map(|p| mesh.transform.apply(p.map(f64::from)));
            let bounds = points.map(Bounds3::of_point).reduce(Bounds3::union);
            let (Some(bounds), Some(way), Some(reads)) = (bounds, turned(way), turned(reads))
            else {
                continue;
            };
            let text = print.lettering().map_or("", |l| l.text());
            out.push(Anchor {
                owner: owner(mesh.object),
                name: if text.is_empty() { "mark" } else { text }.to_owned(),
                bounds,
                out: way,
                reads,
            });
        }
    }
    out
}

/// A STEP file. It has no contacts or print, and is one thing.
fn step(
    path: &Path,
    chosen: (Option<Uuid>, Option<Uuid>),
    selection: &[String],
) -> Result<Subject, CommandError> {
    if chosen != (None, None) {
        return Err(CommandError::invalid_params(
            "/target",
            "a STEP file has no configurations or finishes",
        ));
    }
    if let Some(asked) = selection.first() {
        return Err(unknown(0, asked, "part of a STEP file"));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| CommandError::not_found(format!("could not read {}: {e}", path.display())))?;
    let model = Model::from_step(&bytes).map_err(CommandError::rejected)?;
    let scene = reda_3d::preview(&NativeModel::default(), Some(&model));
    let none = |_: Option<Uuid>| String::new();
    finished(
        sha256_hex(&bytes),
        scene,
        Vec::new(),
        &none,
        false,
        Vec::new(),
    )
}

fn native(
    path: &Path,
    configuration: Option<Uuid>,
    finish: Option<Uuid>,
    selection: &[String],
    meshes: &MeshCache,
) -> Result<Subject, CommandError> {
    let package = accepted(path, meshes.proofs())?;
    let (shown, model) = bare(&package, configuration, finish, meshes)?;
    let revision = package.revision.clone();
    of_native(&package, shown, model, revision, selection, Vec::new())
}

/// `package` in a configuration and finish, without any Part's print, and which
/// configuration that is.
fn bare(
    package: &Package,
    configuration: Option<Uuid>,
    finish: Option<Uuid>,
    meshes: &MeshCache,
) -> Result<(Uuid, NativeModel), CommandError> {
    let gone = |pointer: &str, why: String| CommandError::invalid_params(pointer, why);
    let shown = (package.configuration(configuration))
        .map_err(|e| gone("/target/configuration", e.message))?;
    let finish = (package.variant(finish)).map_err(|e| gone("/target/finish", e.message))?;
    let model = NativeModel::cached(meshes, package, shown, finish);
    Ok((shown.id, model))
}

fn part(
    root: &Path,
    name: &str,
    dependencies: &[PathBuf],
    (configuration, finish): (Option<Uuid>, Option<Uuid>),
    selection: &[String],
    (meshes, tools): (&MeshCache, &Tools),
) -> Result<Subject, CommandError> {
    let found = looks(root, dependencies, Of::All, tools);
    let (parts, problems) = found.map_err(|why| tools.refused(why))?;
    let found = (parts.into_iter()).find(|p| p.name == name || p.id.to_string() == name);
    let part = found.ok_or_else(|| {
        // Its own fault when that is known, else the first there is.
        let own = problems.iter().find(|p| p.message.starts_with(name));
        let why = own.or_else(|| problems.first());
        let why = why.map_or(String::new(), |p| format!("; {}: {}", p.path, p.message));
        CommandError::not_found(format!("the Library has no Part {name} with a shape{why}"))
    })?;
    let package = accepted(&part.folder, meshes.proofs())?;
    let (shown, model) = bare(&package, configuration, finish, meshes)?;
    let model = model.dressed(&package, &part.finishes, &part.texts, &part.bands);
    // The shape's revision, and all this Part puts on it.
    let finishes: Vec<_> = (part.finishes.iter())
        .map(|(role, m)| format!("{role} {m:?}"))
        .collect();
    let dress = format!("{finishes:?} {:?} {:?}", part.texts, part.bands);
    let revision = digest(&(&package.revision, part.id, dress))?;
    let why = part.why.iter().map(|why| DrawProblem {
        about: part.name.clone(),
        message: why.clone(),
    });
    let why = why.collect();
    of_native(&package, shown, model, revision, selection, why)
}

/// `model`, one of `package` in the configuration `shown`.
fn of_native(
    package: &Package,
    shown: Uuid,
    mut model: NativeModel,
    revision: String,
    selection: &[String],
    mut problems: Vec<DrawProblem>,
) -> Result<Subject, CommandError> {
    problems.extend(model.unprinted.iter().map(|u| DrawProblem {
        about: u.role.clone(),
        message: u.why.to_string(),
    }));
    problems.extend(model.undrawn.iter().map(|u| DrawProblem {
        about: u.row.to_string(),
        message: format!("its {} isn't drawn", u.kind),
    }));
    let names = |part: &reda_3d::NativePart, asked: &str| {
        let ids = [part.region, part.solid];
        (part.path.iter().chain(&ids)).any(|id| id.to_string() == asked)
    };
    for (i, asked) in selection.iter().enumerate() {
        if !model.parts.iter().any(|p| names(p, asked)) {
            return Err(unknown(
                i,
                asked,
                "occurrence, solid or region of the Model",
            ));
        }
    }
    if !selection.is_empty() {
        (model.parts).retain(|p| selection.iter().any(|asked| names(p, asked)));
    }
    let contacts = package.contacts.values().filter_map(|contact| {
        let seat = contact.seats.iter().find(|s| s.state == shown)?;
        let at = package.seat(seat)?.map(|v| v / 1e6);
        let on = |p: &&reda_3d::NativePart| p.path == seat.path && p.region == seat.region;
        let part = model.parts.iter().find(on);
        if part.is_none() && !selection.is_empty() {
            return None;
        }
        let bounds = part.and_then(|p| Some(p.mesh.bounds()?.transformed(&p.transform)));
        Some(Anchor {
            owner: String::new(),
            name: contact.number.clone(),
            bounds: bounds.unwrap_or(Bounds3::of_point(at)).with(at),
            out: [0.0, 0.0, 1.0],
            reads: [1.0, 0.0, 0.0],
        })
    });
    let contacts = contacts.collect();
    let scene = reda_3d::preview(&model, None);
    let none = |_: Option<Uuid>| String::new();
    finished(revision, scene, contacts, &none, false, problems)
}

/// The Pads of `footprint` placed by `placed`, each at the board's surface.
fn pads(footprint: &Footprint, placed: &Placed, owner: &str) -> Vec<Anchor> {
    let up = match placed.side {
        Side::Top => 1.0,
        Side::Bottom => -1.0,
    };
    let pad = |pad: &reda_model::Pad| {
        let b = pad.bounds();
        let corner = |p: reda_model::geom::Point| [p.x.0 as f64 / 1e6, p.y.0 as f64 / 1e6, 0.0];
        let bounds = Bounds3::of_point(corner(b.min)).with(corner(b.max));
        Anchor {
            owner: owner.to_owned(),
            name: pad.number.clone(),
            bounds: bounds.transformed(&placed.frame),
            out: [0.0, 0.0, up],
            reads: [1.0, 0.0, 0.0],
        }
    };
    footprint.pads.iter().map(pad).collect()
}

/// Leaves only what is of one of `chosen`: an object, or a Body of one.
fn isolate(scene: &mut Scene, chosen: &BTreeSet<Uuid>) {
    let of = |mesh: &reda_3d::SceneMesh| {
        let body = matches!(mesh.source, Source::Body(body) if chosen.contains(&body));
        body || mesh.object.is_some_and(|o| chosen.contains(&o))
    };
    scene.meshes.retain(of);
}

/// Whether anything in `scene` is of `id`.
fn drawn(scene: &Scene, id: Uuid) -> bool {
    (scene.meshes.iter())
        .any(|m| m.object == Some(id) || matches!(m.source, Source::Body(body) if body == id))
}

/// The Footprint `id`: open for editing, on a board of the Project, or in a Library.
fn find_footprint(cx: &Context<'_>, id: Uuid) -> Result<Footprint, CommandError> {
    if let Ok(project) = cx.project() {
        if let Some(LibraryElement::Footprint(open)) = project.element(id) {
            return Ok(open.clone());
        }
        let boards = project
            .documents()
            .filter_map(|d| project.pcb_document(d.uuid));
        for pcb in boards {
            if let Some(copy) = pcb.footprint_copy(id) {
                return Ok(copy.footprint.clone());
            }
        }
    }
    // Parts that each have another Model on it leave the Footprint itself to show.
    let found = footprint_version(cx, id, None).or_else(|why| {
        let plain = cx.library_footprints(&[id]).into_iter().next();
        plain.unwrap_or(Err(why)).map(LibraryVersion::plain)
    })?;
    Ok(found.copy.footprint)
}

fn footprint(
    cx: &Context<'_>,
    id: Uuid,
    selection: &[String],
    meshes: &MeshCache,
) -> Result<Subject, CommandError> {
    let footprint = find_footprint(cx, id)?;
    let (plain, none) = (Appearance::default(), Fields::default());
    on_pads(cx, &footprint, &plain, &none, selection, meshes)
}

fn update(
    cx: &Context<'_>,
    (of, side): (Uuid, UpdateSide),
    what: Taking<'_>,
    selection: &[String],
    meshes: &MeshCache,
) -> Result<Subject, CommandError> {
    let shown = library_update::side_of(cx, of, side, what)?;
    let footprint = shown
        .footprint
        .ok_or_else(|| CommandError::rejected(format!("{} has no Footprint", shown.designator)))?;
    let (appearance, fields) = (&shown.appearance, &shown.fields);
    on_pads(cx, &footprint, appearance, fields, selection, meshes)
}

/// `footprint` by itself, as a Component with this `appearance` and these `fields` has it.
fn on_pads(
    cx: &Context<'_>,
    footprint: &Footprint,
    appearance: &Appearance,
    fields: &Fields,
    selection: &[String],
    meshes: &MeshCache,
) -> Result<Subject, CommandError> {
    let find = |hash: &str| cx.model_text(hash);
    let input = |models: Models| {
        let options = Options::default();
        crate::scene3d::footprint_input_as(footprint, appearance, cx.fonts(), options, models)
            .ok_or_else(|| CommandError::internal("the Footprint has no board"))
    };
    let mut models = Models::default();
    for what in input(Models::default())?.wanted_models() {
        let model = Arc::new(Model::load(meshes, &what, &find));
        models.insert(what, model);
    }
    let (input, notes) = crate::appearance::dress_one(input(models)?, appearance, fields, &find);
    let (mut scene, _) = Builder::new().build(&input);
    let mut chosen = BTreeSet::new();
    for (i, asked) in selection.iter().enumerate() {
        let id = asked.parse().ok().filter(|id| drawn(&scene, *id));
        chosen.insert(id.ok_or_else(|| unknown(i, asked, "Pad or Body of the Footprint"))?);
    }
    let mut contacts = (input.board.footprints.first())
        .map_or_else(Vec::new, |placed| pads(footprint, placed, ""));
    if !chosen.is_empty() {
        isolate(&mut scene, &chosen);
        let kept: Vec<bool> = (footprint.pads.iter())
            .map(|p| chosen.contains(&p.uuid))
            .collect();
        let mut kept = kept.into_iter();
        contacts.retain(|_| kept.next().unwrap_or(false));
    }
    let mut problems: Vec<DrawProblem> = (scene.missing.iter())
        .map(|m| DrawProblem {
            about: m.file.clone().unwrap_or_else(|| footprint.name.clone()),
            message: m.message(),
        })
        .collect();
    match notes {
        Ok(notes) => problems.extend(notes.into_iter().filter_map(|note| match note {
            Note::Omitted { role, why } => Some(DrawProblem {
                about: role,
                message: why,
            }),
            // What its fields contradict is for the editor alone.
            Note::Conflict { .. } | Note::OtherPart { .. } => None,
        })),
        Err(why) => problems.push(DrawProblem {
            about: footprint.name.clone(),
            message: why,
        }),
    }
    let none = |_: Option<Uuid>| String::new();
    // A Footprint alone has none of its Component's.
    let revision = match (appearance.is_default(), *fields == Fields::default()) {
        (true, true) => digest(footprint)?,
        _ => digest(&(footprint, appearance, fields))?,
    };
    finished(revision, scene, contacts, &none, true, problems)
}

fn board(
    cx: &Context<'_>,
    document: Uuid,
    include_not_fitted: bool,
    selection: &[String],
    meshes: &MeshCache,
) -> Result<Subject, CommandError> {
    let project = cx.project()?;
    let pcb: &PcbDocument = project
        .pcb_document(document)
        .ok_or_else(|| CommandError::not_found(format!("no PCB Document {document}")))?;
    let find = |hash: &str| cx.model_text(hash);
    let built = board_image::build(
        project,
        document,
        cx.fonts(),
        &find,
        meshes,
        include_not_fitted,
        true,
    )?;
    let mut scene = built.scene;
    let mut chosen = BTreeSet::new();
    for (i, asked) in selection.iter().enumerate() {
        let by_name = pcb.footprints().find(|f| f.designator == *asked);
        let id = by_name.map(|f| f.uuid).or_else(|| asked.parse().ok());
        let id = id.filter(|id| drawn(&scene, *id));
        chosen.insert(id.ok_or_else(|| unknown(i, asked, "Component or object of the board"))?);
    }
    if !chosen.is_empty() {
        isolate(&mut scene, &chosen);
    }
    let contacts = (pcb.footprints())
        .filter(|f| chosen.is_empty() || chosen.contains(&f.uuid))
        .filter_map(|f| {
            let own = &pcb.footprint_copy(f.footprint)?.footprint;
            let name = board_image::designator(pcb, f.uuid);
            Some(pads(own, &Placed::of_instance(pcb, f), &name))
        })
        .flatten()
        .collect();
    // Of what is shown only.
    let shown: BTreeSet<String> = (chosen.iter())
        .map(|id| board_image::designator(pcb, *id))
        .collect();
    let problems = (built.problems.into_iter())
        .filter(|p| chosen.is_empty() || shown.contains(&p.designator))
        .map(|p| DrawProblem {
            about: p.designator,
            message: p.message,
        })
        .collect();
    let owner = |object: Option<Uuid>| {
        object.map_or_else(String::new, |id| board_image::designator(pcb, id))
    };
    finished(digest(pcb)?, scene, contacts, &owner, true, problems)
}
