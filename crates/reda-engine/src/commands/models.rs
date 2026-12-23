//! `library.footprint.body.add_model`, `.replace_model` and `.save_model`: attaching a STEP
//! file to an open Footprint as a Model Body, swapping a Model Body's file, and writing an
//! embedded Model back out; and the
//! two aids that place one, `.seat_on_board` and `.centre_on_pads`.
//!
//! Attaching reads the file and runs the attach checks; the Model's text waits in the
//! session's Models until `library.element.save` embeds it in the Library's `models/`.
//! The edits are one step each on the element's undo stack.

use std::path::PathBuf;
use std::sync::Arc;

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Registry, Unavailable,
};
use reda_library::edit::{edit_footprint, find_body_mut};
use reda_model::geom::{Bounds, Millideg, Nm};
use reda_model::{
    Body, Footprint, LibraryElement, ModelBody, ModelHash, Offset3, Pad, Rotation3, Uuid,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::models::{ModelWarning, attach};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(AddModel);
    registry.add(ReplaceModel);
    registry.add(SaveModel);
    registry.add(SeatOnBoard);
    registry.add(CentreOnPads);
    super::model_picks::register_all(registry);
}

const fn meta(id: &'static str, title: &'static str, description: &'static str) -> Meta {
    Meta {
        id,
        title,
        description,
        category: "library",
        icon: "footprint_edit",
        kind: Kind::Edit,
    }
}

/// What attaching a file returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ModelAttached {
    /// The Model Body.
    pub body: Uuid,
    /// The Model's hash, which names its file `models/<model>.stpz`.
    pub model: ModelHash,
    /// What the attach checks found about a file they accepted: `model_unreadable` (it
    /// draws nothing) and `large_model` (over 20 MB). Empty when none.
    pub warnings: Vec<ModelWarning>,
}

pub struct AddModel;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddModelParams {
    /// The open Footprint.
    pub footprint: Uuid,
    /// A `.step`, `.stp` or `.stpz` file.
    pub path: PathBuf,
}

impl Command for AddModel {
    const META: Meta = meta(
        "library.footprint.body.add_model",
        "Add Model Body",
        "Reads a STEP file (`.step`, `.stp` or `.stpz`), embeds it as a Model and adds a \
         Model Body placing it at zero offset and rotation: the file's origin on the \
         Footprint origin. A file that is not STEP Part 21 is refused with the reason. One \
         that parses but draws nothing is accepted with the warning `model_unreadable` (the \
         Footprint shows its Stand-in Body), and one over 20 MB with `large_model`. The \
         Model is stored as given, named by the SHA-256 of its text, and is written to the \
         Library's `models/` when the Footprint is saved.",
    );
    type Params = AddModelParams;
    type Output = ModelAttached;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: AddModelParams) -> Result<ModelAttached, CommandError> {
        let attached = attach(&p.path, "/path")?;
        let uuid = cx.new_id();
        let body = Body::Model(ModelBody {
            uuid,
            model: attached.hash.clone(),
            file_name: attached.file_name.clone(),
            offset: Offset3::default(),
            rotation: Rotation3::default(),
            material: None,
        });
        let out = edit_footprint(cx, p.footprint, |f| {
            f.bodies.push(body);
            Ok(ModelAttached {
                body: uuid,
                model: attached.hash.clone(),
                warnings: attached.warnings.clone(),
            })
        })?;
        cx.keep_model(&attached.hash, attached.text, attached.info);
        Ok(out)
    }
}

pub struct ReplaceModel;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplaceModelParams {
    /// The open Footprint.
    pub footprint: Uuid,
    /// One of its Model Bodies.
    pub body: Uuid,
    /// The new `.step`, `.stp` or `.stpz` file.
    pub path: PathBuf,
}

impl Command for ReplaceModel {
    const META: Meta = meta(
        "library.footprint.body.replace_model",
        "Replace Model",
        "Swaps the file of one of an open Footprint's Model Bodies for another STEP file, \
         keeping the Body's offset, rotation and Material. The new file goes through the \
         same checks as library.footprint.body.add_model. The old Model is deleted from the \
         Library on save once no Body uses it.",
    );
    type Params = ReplaceModelParams;
    type Output = ModelAttached;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ReplaceModelParams,
    ) -> Result<ModelAttached, CommandError> {
        let attached = attach(&p.path, "/path")?;
        let out = edit_footprint(cx, p.footprint, |f| match find_body_mut(f, p.body)? {
            Body::Model(b) => {
                b.model = attached.hash.clone();
                b.file_name = attached.file_name.clone();
                Ok(ModelAttached {
                    body: p.body,
                    model: attached.hash.clone(),
                    warnings: attached.warnings.clone(),
                })
            }
            Body::Extruded(_) => Err(CommandError::rejected(
                "that Body is an Extruded Body, which has no Model to replace",
            )),
        })?;
        cx.keep_model(&attached.hash, attached.text, attached.info);
        Ok(out)
    }
}

pub struct SaveModel;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveModelParams {
    /// The open Footprint.
    pub footprint: Uuid,
    /// One of its Model Bodies.
    pub body: Uuid,
    /// The file to write: `.step` or `.stp` writes the STEP text as it was attached,
    /// `.stpz` gzips it.
    pub path: PathBuf,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ModelSaved {
    /// The file written.
    pub path: PathBuf,
}

impl Command for SaveModel {
    const META: Meta = Meta {
        icon: "save",
        kind: Kind::Query,
        ..meta(
            "library.footprint.body.save_model",
            "Save Model As",
            "Writes the embedded Model of one of an open Footprint's Model Bodies out to a \
             file, so an embedded Model never traps the user's file: `.step` or `.stp` as \
             the STEP text it was attached as, `.stpz` gzipped. Changes nothing in the \
             design.",
        )
    };
    type Params = SaveModelParams;
    type Output = ModelSaved;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: SaveModelParams) -> Result<ModelSaved, CommandError> {
        let extension = p
            .path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let gzip = match extension.as_deref() {
            Some("step" | "stp") => false,
            Some("stpz") => true,
            _ => {
                return Err(CommandError::invalid_params(
                    "/path",
                    "a Model is saved as .step, .stp or .stpz",
                ));
            }
        };
        let not_open = || {
            CommandError::not_found(format!(
                "no open Footprint has UUID {}; open it with library.element.open",
                p.footprint
            ))
        };
        let footprint = match cx.project()?.element(p.footprint) {
            Some(LibraryElement::Footprint(f)) => f,
            _ => return Err(not_open()),
        };
        let hash = match footprint.body(p.body) {
            Some(Body::Model(b)) => b.model.clone(),
            Some(Body::Extruded(_)) => {
                return Err(CommandError::rejected(
                    "that Body is an Extruded Body, which has no Model to save",
                ));
            }
            None => {
                return Err(CommandError::not_found(format!(
                    "no Body has UUID {}",
                    p.body
                )));
            }
        };
        let text = cx.model_text(&hash).ok_or_else(|| {
            CommandError::not_found(format!(
                "Model {hash} is in no registered Library, the Project or this session"
            ))
        })?;
        let bytes = if gzip {
            reda_3d::step::pack(&text)
        } else {
            text.to_vec()
        };
        std::fs::write(&p.path, bytes)
            .map_err(|e| CommandError::internal(format!("writing {}: {e}", p.path.display())))?;
        Ok(ModelSaved { path: p.path })
    }
}

/// Where a Model Body ends up: what the aids and the picks return.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Placement {
    /// In nm: x and y in the Footprint's frame, z from the board surface.
    pub offset: Offset3,
    /// In millidegrees, applied as KiCad applies a footprint model's.
    pub rotation: Rotation3,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SeatParams {
    /// The open Footprint.
    pub footprint: Uuid,
    /// One of its Model Bodies.
    pub body: Uuid,
    /// How far above the board surface the Model's lowest point goes. Left out, a
    /// generated Footprint's generator `standoff`, else 0.
    #[serde(default)]
    pub standoff: Option<Length>,
}

pub struct SeatOnBoard;

impl Command for SeatOnBoard {
    const META: Meta = meta(
        "library.footprint.body.seat_on_board",
        "Seat on Board",
        "Sets the Z offset of one of an open Footprint's Model Bodies so the lowest point \
         its Model draws, as placed, sits at `standoff` above the board surface. Left \
         out, `standoff` is the generator's on a generated Footprint, else 0. X, Y and the \
         rotation are kept. Returns the resulting placement.",
    );
    type Params = SeatParams;
    type Output = Placement;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: SeatParams) -> Result<Placement, CommandError> {
        let body = model_body(cx, p.footprint, p.body, "seated")?;
        let (lowest, _) = placed_extent(cx, &body, "seated")?;
        let standoff = match p.standoff {
            Some(s) => s.nm(),
            None => match cx.project()?.element(p.footprint) {
                Some(LibraryElement::Footprint(f)) => generator_standoff(f),
                _ => Nm::ZERO,
            },
        };
        let z = body.offset.z + standoff - nm(lowest[2]);
        place(cx, p.footprint, p.body, |b| b.offset.z = z)
    }
}

/// The standoff the generator that made `f` used, or 0 for a Footprint no generator made
/// (or one generated before generators took a standoff).
fn generator_standoff(f: &Footprint) -> Nm {
    f.generator
        .as_ref()
        .and_then(|g| g.params.get("standoff")?.as_i64())
        .map_or(Nm::ZERO, Nm)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CentreParams {
    /// The open Footprint.
    pub footprint: Uuid,
    /// One of its Model Bodies.
    pub body: Uuid,
}

pub struct CentreOnPads;

impl Command for CentreOnPads {
    const META: Meta = meta(
        "library.footprint.body.centre_on_pads",
        "Centre on Pads",
        "Moves one of an open Footprint's Model Bodies in X and Y so the box around what \
         its Model draws, as placed, is centred in the board plane on the box around the \
         Footprint's Pads. Z and the rotation are kept. Returns the resulting placement.",
    );
    type Params = CentreParams;
    type Output = Placement;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: CentreParams) -> Result<Placement, CommandError> {
        let body = model_body(cx, p.footprint, p.body, "centred")?;
        let pads = match cx.project()?.element(p.footprint) {
            Some(LibraryElement::Footprint(f)) => pads_box(f),
            _ => None,
        };
        let Some(pads) = pads else {
            return Err(CommandError::rejected(
                "the Footprint has no Pads to centre the Model on",
            ));
        };
        let (lo, hi) = placed_extent(cx, &body, "centred")?;
        let middle = |a: Nm, b: Nm| (a.0 as f64 + b.0 as f64) / 2e6;
        let dx = middle(pads.min.x, pads.max.x) - (lo[0] + hi[0]) / 2.0;
        let dy = middle(pads.min.y, pads.max.y) - (lo[1] + hi[1]) / 2.0;
        let (x, y) = (body.offset.x + nm(dx), body.offset.y + nm(dy));
        place(cx, p.footprint, p.body, |b| {
            b.offset.x = x;
            b.offset.y = y;
        })
    }
}

/// A length in mm, to the nearest nm.
pub(crate) fn nm(mm: f64) -> Nm {
    Nm((mm * 1e6).round() as i64)
}

/// The box around `f`'s Pads, if it has any.
fn pads_box(f: &Footprint) -> Option<Bounds> {
    f.pads.iter().map(Pad::bounds).reduce(Bounds::union)
}

/// The open Footprint `footprint`'s Model Body `body`, as the steps so far left it. An
/// Extruded Body is refused: it has no Model to be `done` by.
pub(crate) fn model_body(
    cx: &Context<'_>,
    footprint: Uuid,
    body: Uuid,
    done: &str,
) -> Result<ModelBody, CommandError> {
    let found = match cx.project()?.element(footprint) {
        Some(LibraryElement::Footprint(f)) => f.body(body),
        _ => {
            return Err(CommandError::not_found(format!(
                "no open Footprint has UUID {footprint}; open it with library.element.open"
            )));
        }
    };
    match found {
        Some(Body::Model(b)) => Ok(b.clone()),
        Some(Body::Extruded(_)) => Err(CommandError::rejected(format!(
            "that Body is an Extruded Body, placed by its own outline, bottom and top; only \
             a Model Body is {done} by its Model"
        ))),
        None => Err(CommandError::not_found(format!("no Body has UUID {body}"))),
    }
}

/// The lowest and the highest corner (mm, in the Footprint's frame, z from the board
/// surface) of the box around what `body`'s Model draws, placed. Turned by quarter turns
/// only, the Model's own box gives it exactly; any other turn takes the Model's mesh, so
/// a turned round Model is not taken for the corner of its turned box.
pub fn placed_extent(
    cx: &Context<'_>,
    body: &ModelBody,
    done: &str,
) -> Result<([f64; 3], [f64; 3]), CommandError> {
    let missing = || {
        CommandError::not_found(format!(
            "Model {} is in no registered Library, the Project or this session",
            body.model
        ))
    };
    let draws_nothing = || {
        CommandError::rejected(format!(
            "{} draws nothing, so it cannot be {done}",
            body.file_name
        ))
    };
    let info = cx.model_info(&body.model).ok_or_else(missing)?;
    let bounds = info.bounds.ok_or_else(draws_nothing)?;
    let quarter = |a: Millideg| a.0 % 90_000 == 0;
    let r = body.rotation;
    let points: Arc<[[f64; 3]]> = if quarter(r.x) && quarter(r.y) && quarter(r.z) {
        bounds.corners().into()
    } else {
        // Meshed once a session: seating or centring the same Model again reuses it.
        cx.model_points(&body.model)
            .ok_or_else(missing)?
            .map_err(|why| {
                CommandError::rejected(format!("{} cannot be read: {why}", body.file_name))
            })?
    };
    let mut placed = points.iter().map(|&p| body.place(p));
    let first = placed.next().ok_or_else(draws_nothing)?;
    Ok(placed.fold((first, first), |(lo, hi), p| {
        (
            std::array::from_fn(|i| lo[i].min(p[i])),
            std::array::from_fn(|i| hi[i].max(p[i])),
        )
    }))
}

/// Changes the open Footprint `footprint`'s Model Body `body` by `change`, as one step,
/// and returns where it ends up.
pub fn place(
    cx: &mut Context<'_>,
    footprint: Uuid,
    body: Uuid,
    change: impl FnOnce(&mut ModelBody),
) -> Result<Placement, CommandError> {
    edit_footprint(cx, footprint, |f| match find_body_mut(f, body)? {
        Body::Model(b) => {
            change(b);
            Ok(Placement {
                offset: b.offset,
                rotation: b.rotation,
            })
        }
        Body::Extruded(_) => Err(CommandError::rejected("that Body is an Extruded Body")),
    })
}
