//! `library.footprint.body.*` and `library.footprint.set_height_from_bodies`: an open
//! Footprint's Bodies, each Command one entry on the element's
//! undo stack.
//!
//! A Model Body for a Model already embedded is added here too; attaching a new file is
//! `library.footprint.body.add_model`, in `reda-engine`, which reads the file.

use std::collections::BTreeMap;

use reda_command::{
    Angle, AvailabilityContext, Command, CommandError, Context, Length, Meta, Registry, Unavailable,
};
use reda_model::geom::{Nm, Point};
use reda_model::{
    Body, BodyOutline, Footprint, FootprintLayer, LibraryElement, Material, ModelBody, ModelInfo,
    ModelUse, Offset3, Rotation3, Shape, Uuid, file_name_problem, is_digest,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::super::{PointParam, edit_footprint, present};
use super::meta;

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(BodyAdd);
    registry.add(BodyEdit);
    registry.add(BodyRemove);
    registry.add(BodyReorder);
    registry.add(BodyFromCourtyard);
    registry.add(SetHeightFromBodies);
}

/// The top a From Courtyard Body gets when the Footprint has no `height`: 1 mm.
pub const FROM_COURTYARD_DEFAULT_TOP: Nm = Nm::from_mm(1);

/// A Body param, tagged by `kind`.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BodyParam {
    /// A closed outline raised from `bottom` to `top`.
    Extruded {
        /// In Footprint coordinates.
        outline: OutlineParam,
        /// The standoff above the board surface on the Footprint's side; 0 when left out.
        /// Negative reaches into or through the board, as a through-hole lead does.
        #[serde(default)]
        bottom: Option<Length>,
        /// The height above the board surface; above `bottom`.
        top: Length,
        /// Black plastic when left out.
        #[serde(default)]
        material: Option<Material>,
    },
    /// A Model already embedded in a Library, the Project or this session, by its hash.
    Model {
        /// The Model's hash: SHA-256 of its STEP text, 64 lowercase hex digits.
        model: String,
        /// The file name to show for it.
        file_name: String,
        /// Where the Model's origin goes; each axis 0 when left out.
        #[serde(default)]
        offset: Offset3Param,
        /// Its rotation about x, y and z, applied as KiCad applies a model's; each 0 when
        /// left out.
        #[serde(default)]
        rotation: Rotation3Param,
        /// Overrides the Model's own colours; none when left out.
        #[serde(default)]
        material: Option<Material>,
    },
}

/// A 3D offset param: x and y in Footprint coordinates, z from the board surface on the
/// Footprint's side. An axis left out is 0 when adding and unchanged when editing.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Offset3Param {
    #[serde(default)]
    pub x: Option<Length>,
    #[serde(default)]
    pub y: Option<Length>,
    #[serde(default)]
    pub z: Option<Length>,
}

impl Offset3Param {
    /// `offset` with the given axes replaced.
    pub fn over(self, offset: Offset3) -> Offset3 {
        Offset3 {
            x: self.x.map_or(offset.x, Length::nm),
            y: self.y.map_or(offset.y, Length::nm),
            z: self.z.map_or(offset.z, Length::nm),
        }
    }
}

/// A rotation param about the x, y and z axes. An axis left out is 0 when adding and
/// unchanged when editing.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rotation3Param {
    #[serde(default)]
    pub x: Option<Angle>,
    #[serde(default)]
    pub y: Option<Angle>,
    #[serde(default)]
    pub z: Option<Angle>,
}

impl Rotation3Param {
    /// `rotation` with the given axes replaced.
    pub fn over(self, rotation: Rotation3) -> Rotation3 {
        Rotation3 {
            x: self.x.map_or(rotation.x, Angle::millideg),
            y: self.y.map_or(rotation.y, Angle::millideg),
            z: self.z.map_or(rotation.z, Angle::millideg),
        }
    }
}

/// An Extruded Body's outline param: a polygon, or a circle for a cylinder.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OutlineParam {
    /// A closed polygon through at least three corners enclosing some area.
    Polygon {
        points: Vec<PointParam>,
    },
    Circle {
        center: PointParam,
        radius: Length,
    },
}

impl OutlineParam {
    /// The outline, or `invalid_params` at `pointer`.
    fn outline(self, pointer: &str) -> Result<BodyOutline, CommandError> {
        let outline = match self {
            OutlineParam::Polygon { points } => BodyOutline::Polygon {
                points: points.into_iter().map(PointParam::point).collect(),
            },
            OutlineParam::Circle { center, radius } => BodyOutline::Circle {
                center: center.point(),
                radius: radius.nm(),
            },
        };
        match outline.problem().or_else(|| outline.crossing_problem()) {
            Some(why) => Err(CommandError::invalid_params(pointer, why)),
            None => Ok(outline),
        }
    }
}

/// `invalid_params` at `pointer` unless `top` lies above `bottom`.
fn check_span(bottom: Nm, top: Nm, pointer: &str) -> Result<(), CommandError> {
    if top <= bottom {
        return Err(CommandError::invalid_params(
            pointer,
            format!(
                "the top ({}) must lie above the bottom ({})",
                mm(top),
                mm(bottom)
            ),
        ));
    }
    Ok(())
}

/// A length for a message, in mm.
fn mm(nm: Nm) -> String {
    format!("{} mm", nm.0 as f64 / 1e6)
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct BodyResult {
    /// The new Body's UUID.
    pub body: Uuid,
}

pub struct BodyAdd;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BodyAddParams {
    /// The open Footprint.
    pub footprint: Uuid,
    pub body: BodyParam,
}

impl Command for BodyAdd {
    const META: Meta = meta(
        "library.footprint.body.add",
        "Add Body",
        "Adds a Body to the end of an open Footprint's Bodies. An `extruded` Body is a \
         closed `polygon` or `circle` outline in Footprint coordinates that doesn't cross \
         itself, raised from `bottom` (the standoff, 0 when left out) to `top`, both from \
         the board surface on the Footprint's side, in a `material` (black plastic when left out). A \
         `model` Body places a Model already embedded (in a registered Library, the \
         Project or this session), by its hash, at an `offset` and `rotation`, with an \
         optional `material` overriding its colours; attach a new file with \
         library.footprint.body.add_model.",
    );
    type Params = BodyAddParams;
    type Output = BodyResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: BodyAddParams) -> Result<BodyResult, CommandError> {
        let body = match p.body {
            BodyParam::Extruded {
                outline,
                bottom,
                top,
                material,
            } => {
                let outline = outline.outline("/body/outline")?;
                let bottom = bottom.map_or(Nm::ZERO, Length::nm);
                check_span(bottom, top.nm(), "/body/top")?;
                let material = material.unwrap_or(Material::BLACK_PLASTIC);
                Body::extruded(cx.new_id(), outline, [bottom, top.nm()], material)
                    .map_err(CommandError::rejected)?
            }
            BodyParam::Model {
                model,
                file_name,
                offset,
                rotation,
                material,
            } => {
                if !is_digest(&model) {
                    return Err(CommandError::invalid_params(
                        "/body/model",
                        format!("`{model}` is not a Model hash (64 lowercase hex digits)"),
                    ));
                }
                if let Some(why) = file_name_problem(&file_name) {
                    return Err(CommandError::invalid_params("/body/file_name", why));
                }
                if cx.model_info(&ModelUse::step(model.as_str())).is_none() {
                    return Err(CommandError::not_found(format!(
                        "no registered Library, the Project or this session has Model \
                         {model}; attach a file with library.footprint.body.add_model"
                    )));
                }
                Body::Model(ModelBody {
                    uuid: cx.new_id(),
                    model: model.into(),
                    file_name,
                    offset: offset.over(Offset3::default()),
                    rotation: rotation.over(Rotation3::default()),
                    material,
                    native: None,
                })
            }
        };
        let uuid = body.uuid();
        edit_footprint(cx, p.footprint, |f| {
            f.bodies.push(body);
            Ok(BodyResult { body: uuid })
        })
    }
}

pub struct BodyEdit;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BodyEditParams {
    /// The open Footprint.
    pub footprint: Uuid,
    pub body: Uuid,
    /// Replaces the whole outline.
    #[serde(default)]
    pub outline: Option<OutlineParam>,
    #[serde(default)]
    pub bottom: Option<Length>,
    #[serde(default)]
    pub top: Option<Length>,
    /// A Model Body's offset; the axes given replace its own.
    #[serde(default)]
    pub offset: Option<Offset3Param>,
    /// A Model Body's rotation; the axes given replace its own.
    #[serde(default)]
    pub rotation: Option<Rotation3Param>,
    /// The Material. `null` takes a Model Body's override off, so it draws its own
    /// colours again; an Extruded Body always has one.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<Material>")]
    pub material: Option<Option<Material>>,
}

impl Command for BodyEdit {
    const META: Meta = meta(
        "library.footprint.body.edit",
        "Edit Body",
        "Changes the given fields of one of an open Footprint's Bodies and keeps the rest. \
         An Extruded Body takes `outline`, which must not cross itself, `bottom`, `top` \
         and `material`, and must still have its top above its bottom. A Model Body \
         takes `offset` and `rotation` (each axis given replaces its own) and `material`, which `null` takes off.",
    );
    type Params = BodyEditParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: BodyEditParams) -> Result<(), CommandError> {
        let outline = p.outline.map(|o| o.outline("/outline")).transpose()?;
        edit_footprint(cx, p.footprint, |f| match find_mut(f, p.body)? {
            Body::Extruded(b) => {
                let placed = [
                    (p.offset.is_some(), "/offset"),
                    (p.rotation.is_some(), "/rotation"),
                ];
                if let Some((_, pointer)) = placed.into_iter().find(|(given, _)| *given) {
                    return Err(CommandError::invalid_params(
                        pointer,
                        "an Extruded Body has no offset or rotation; edit its outline, bottom \
                         and top",
                    ));
                }
                if let Some(outline) = outline {
                    b.outline = outline;
                }
                if let Some(bottom) = p.bottom {
                    b.bottom = bottom.nm();
                }
                if let Some(top) = p.top {
                    b.top = top.nm();
                }
                match p.material {
                    Some(Some(material)) => b.material = material,
                    Some(None) => {
                        return Err(CommandError::invalid_params(
                            "/material",
                            "an Extruded Body always has a Material",
                        ));
                    }
                    None => {}
                }
                let pointer = if p.top.is_some() { "/top" } else { "/bottom" };
                check_span(b.bottom, b.top, pointer)
            }
            Body::Model(b) => {
                let shaped = [
                    (outline.is_some(), "/outline"),
                    (p.bottom.is_some(), "/bottom"),
                    (p.top.is_some(), "/top"),
                ];
                if let Some((_, pointer)) = shaped.into_iter().find(|(given, _)| *given) {
                    return Err(CommandError::invalid_params(
                        pointer,
                        "a Model Body has no outline, bottom or top; edit its offset and \
                         rotation",
                    ));
                }
                if let Some(offset) = p.offset {
                    b.offset = offset.over(b.offset);
                }
                if let Some(rotation) = p.rotation {
                    b.rotation = rotation.over(b.rotation);
                }
                if let Some(material) = p.material {
                    b.material = material;
                }
                Ok(())
            }
        })
    }
}

fn position(f: &Footprint, uuid: Uuid) -> Result<usize, CommandError> {
    f.bodies
        .iter()
        .position(|b| b.uuid() == uuid)
        .ok_or_else(|| CommandError::not_found(format!("no Body has UUID {uuid}")))
}

/// The Body `uuid` of `f`, or `not_found`.
pub fn find_mut(f: &mut Footprint, uuid: Uuid) -> Result<&mut Body, CommandError> {
    let at = position(f, uuid)?;
    Ok(&mut f.bodies[at])
}

pub struct BodyRemove;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BodyRemoveParams {
    /// The open Footprint.
    pub footprint: Uuid,
    pub body: Uuid,
}

impl Command for BodyRemove {
    const META: Meta = Meta {
        icon: "delete",
        ..meta(
            "library.footprint.body.remove",
            "Remove Body",
            "Removes one Body from an open Footprint. With none left nothing is shown for \
             it in 3D.",
        )
    };
    type Params = BodyRemoveParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: BodyRemoveParams) -> Result<(), CommandError> {
        edit_footprint(cx, p.footprint, |f| {
            let at = position(f, p.body)?;
            f.bodies.remove(at);
            Ok(())
        })
    }
}

pub struct BodyReorder;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BodyReorderParams {
    /// The open Footprint.
    pub footprint: Uuid,
    pub body: Uuid,
    /// The Body to put it before; the end of the list when left out.
    #[serde(default)]
    pub before: Option<Uuid>,
}

impl Command for BodyReorder {
    const META: Meta = meta(
        "library.footprint.body.reorder",
        "Reorder Body",
        "Moves one of an open Footprint's Bodies to just before another, or to the end of \
         the list when `before` is left out.",
    );
    type Params = BodyReorderParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: BodyReorderParams) -> Result<(), CommandError> {
        if p.before == Some(p.body) {
            return Err(CommandError::invalid_params(
                "/before",
                "a Body cannot go before itself",
            ));
        }
        edit_footprint(cx, p.footprint, |f| {
            let from = position(f, p.body)?;
            if let Some(before) = p.before {
                position(f, before)?;
            }
            let body = f.bodies.remove(from);
            let to = match p.before {
                Some(before) => position(f, before)?,
                None => f.bodies.len(),
            };
            f.bodies.insert(to, body);
            Ok(())
        })
    }
}

pub struct BodyFromCourtyard;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BodyFromCourtyardParams {
    /// The open Footprint.
    pub footprint: Uuid,
    /// The new Bodies' standoff above the board surface; 0 when left out. Negative reaches
    /// into the board.
    #[serde(default)]
    pub bottom: Option<Length>,
    /// The new Bodies' top; the Footprint's `height` when left out, or 1 mm with none.
    #[serde(default)]
    pub top: Option<Length>,
    /// Black plastic when left out.
    #[serde(default)]
    pub material: Option<Material>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct BodiesResult {
    /// The new Bodies' UUIDs, in the order they were added.
    pub bodies: Vec<Uuid>,
}

impl Command for BodyFromCourtyard {
    const META: Meta = meta(
        "library.footprint.body.from_courtyard",
        "Body from Courtyard",
        "Copies an open Footprint's Courtyard outline into new Extruded Bodies at the end \
         of its Bodies, one per closed Courtyard shape (the top Courtyard's, or the \
         bottom's when it has no top one), from the board surface, or `bottom`, up to the \
         Footprint's `height` (1 mm with none, or `top` when given). A Courtyard that \
         crosses itself is refused. The Bodies are copies: they do not follow later \
         Courtyard edits.",
    );
    type Params = BodyFromCourtyardParams;
    type Output = BodiesResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: BodyFromCourtyardParams,
    ) -> Result<BodiesResult, CommandError> {
        let bottom = p.bottom.map_or(Nm::ZERO, Length::nm);
        let material = p.material.unwrap_or(Material::BLACK_PLASTIC);
        // The Courtyard as the steps so far left it; a Footprint that is not open is
        // refused by the edit below.
        let outlines = match cx.project()?.element(p.footprint) {
            Some(LibraryElement::Footprint(f)) => courtyard_outlines(f),
            _ => Vec::new(),
        };
        // UUIDs are drawn only for Bodies that will be made.
        let uuids: Vec<Uuid> = outlines.iter().map(|_| cx.new_id()).collect();
        edit_footprint(cx, p.footprint, |f| {
            if outlines.is_empty() {
                return Err(CommandError::rejected(
                    "the Footprint has no Courtyard to make a Body from",
                ));
            }
            if let Some(why) = outlines.iter().find_map(BodyOutline::crossing_problem) {
                return Err(CommandError::rejected(format!("in the Courtyard, {why}")));
            }
            let top = p
                .top
                .map(Length::nm)
                .or(f.height)
                .unwrap_or(FROM_COURTYARD_DEFAULT_TOP);
            let pointer = if p.bottom.is_some() {
                "/bottom"
            } else {
                "/top"
            };
            check_span(bottom, top, pointer)?;
            for (uuid, outline) in uuids.iter().zip(outlines) {
                let body = Body::extruded(*uuid, outline, [bottom, top], material);
                f.bodies.push(body.map_err(CommandError::rejected)?);
            }
            Ok(BodiesResult { bodies: uuids })
        })
    }
}

/// One outline per closed shape of the top Courtyard, or of the bottom Courtyard when there
/// is no top one, in the graphics' order.
pub fn courtyard_outlines(f: &Footprint) -> Vec<BodyOutline> {
    let on = |layer: FootprintLayer| -> Vec<BodyOutline> {
        f.graphics
            .iter()
            .filter(|g| g.layer == layer)
            .filter_map(|g| outline_of(&g.shape))
            .filter(|o| o.problem().is_none())
            .collect()
    };
    let top = on(FootprintLayer::CourtyardTop);
    if top.is_empty() {
        on(FootprintLayer::CourtyardBottom)
    } else {
        top
    }
}

fn outline_of(shape: &Shape) -> Option<BodyOutline> {
    Some(match shape {
        Shape::Rect { start, end } => {
            let (x0, x1) = (start.x.min(end.x), start.x.max(end.x));
            let (y0, y1) = (start.y.min(end.y), start.y.max(end.y));
            let p = Point::new;
            BodyOutline::Polygon {
                points: vec![p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)],
            }
        }
        Shape::Polygon { points } => BodyOutline::Polygon {
            points: points.clone(),
        },
        Shape::Circle { center, radius } => BodyOutline::Circle {
            center: *center,
            radius: *radius,
        },
        Shape::Line { .. } | Shape::Arc { .. } | Shape::Text { .. } => return None,
    })
}

pub struct SetHeightFromBodies;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetHeightFromBodiesParams {
    /// The open Footprint.
    pub footprint: Uuid,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct HeightResult {
    /// The Footprint's new `height`, in nm.
    pub height: Nm,
}

impl Command for SetHeightFromBodies {
    const META: Meta = meta(
        "library.footprint.set_height_from_bodies",
        "Set Height from Bodies",
        "Sets an open Footprint's stored `height` to the top of its Bodies: the highest any \
         reaches above the board surface, a Model Body's from its Model's box as placed \
         (refused when a Model is missing or draws nothing, since it may be the tallest). \
         `height` stays what height checks read; \
         this is the fix the `body_height_mismatch` Library check offers.",
    );
    type Params = SetHeightFromBodiesParams;
    type Output = HeightResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: SetHeightFromBodiesParams,
    ) -> Result<HeightResult, CommandError> {
        let models = models_of(cx, p.footprint)?;
        edit_footprint(cx, p.footprint, |f| {
            let Some(top) = f.bodies_top(&|model| models.get(model).copied()) else {
                let why = match f.bodies.is_empty() {
                    true => "the Footprint has no Bodies to take a height from",
                    false => {
                        "the height of the Bodies is not known: the Model of one is missing or \
                         draws nothing"
                    }
                };
                return Err(CommandError::rejected(why));
            };
            if top <= Nm::ZERO {
                return Err(CommandError::rejected(format!(
                    "the top of the Bodies ({}) is not above the board, so it cannot be a \
                     height",
                    mm(top)
                )));
            }
            f.height = Some(top);
            Ok(HeightResult { height: top })
        })
    }
}

/// What is known of each Model the open Footprint `footprint`'s Bodies place.
pub fn models_of(
    cx: &Context<'_>,
    footprint: Uuid,
) -> Result<BTreeMap<ModelUse, ModelInfo>, CommandError> {
    let Some(LibraryElement::Footprint(f)) = cx.project()?.element(footprint) else {
        return Ok(BTreeMap::new());
    };
    Ok((f.bodies.iter())
        .filter_map(Body::uses)
        .filter_map(|model| Some((model.clone(), cx.model_info(&model)?)))
        .collect())
}
