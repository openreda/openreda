//! `document.render` with `mode: "3d"`:
//! a Board Image, the board drawn headless from the same 3D Scene as the 3D view.
//!
//! This crate holds the parameters, refuses what 3D does not take, and draws through its
//! GPU mesh pass; the 3D Scene is built by `reda-3d`, which depends on this crate, so the
//! engine hands the build in as [`BoardImage`].

use reda_command::{CommandError, Context};
use reda_model::{DocumentKind, Project, Uuid};
pub use reda_model::{FaceView, RenderBackground, RenderShow, ShowRow};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{DocumentRenderParams, DocumentRenderResult, MAX_SIZE, RenderFormat, RenderView};
use crate::color::Theme;
use crate::quality::Quality;

/// Draws a Board Image of the PCB Document in the request: the engine's, since the 3D
/// Scene is built by `reda-3d`. The params are checked already; the Show set's
/// opacities are left to it.
pub type BoardImage = fn(&mut Context<'_>, &Render3d<'_>) -> Result<Rendered3d, CommandError>;

/// How a Document is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub enum RenderMode {
    /// Flat, Layer by Layer, as the 2D canvas draws it.
    #[default]
    #[serde(rename = "2d")]
    TwoD,
    /// A PCB in 3D, as the 3D view draws it: a Board Image.
    #[serde(rename = "3d")]
    ThreeD,
}

/// Where a Board Image looks from: a face name, or angles.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum RenderCamera {
    /// One of the 3D view's face views.
    Face(FaceView),
    /// Turned and tilted as the 3D view turns, with no roll.
    Angles(CameraAngles),
}

impl Default for RenderCamera {
    fn default() -> RenderCamera {
        RenderCamera::Face(FaceView::ThreeQuarter)
    }
}

/// A camera turned `azimuth` degrees about the board's normal, from looking at its front
/// (0) towards its right (90), looking down from `elevation` degrees above the board's
/// plane (90 straight down at the top, −90 straight up at the bottom).
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CameraAngles {
    pub azimuth: f64,
    pub elevation: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RenderProjection {
    #[default]
    Orthographic,
    Perspective,
}

/// What a Board Image is asked for with, checked.
#[derive(Clone, Copy, Debug)]
pub struct Render3d<'a> {
    pub document: Uuid,
    pub camera: RenderCamera,
    pub projection: RenderProjection,
    /// Frame these objects; the whole board when `None`.
    pub objects: Option<&'a [Uuid]>,
    pub show: RenderShow,
    pub include_not_fitted: bool,
    pub logos: bool,
    pub highlight: &'a [Uuid],
    /// The longer side in pixels, 1 to [`MAX_SIZE`].
    pub size: u32,
    pub theme: Theme,
    pub background: RenderBackground,
    /// Drawn so, or not at all.
    pub quality: Quality,
}

/// A drawn Board Image.
#[derive(Clone, Debug)]
pub struct Rendered3d {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub camera: RenderedCamera,
    pub problems: Vec<RenderProblem>,
}

/// The view a Board Image used.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RenderedCamera {
    /// The face asked for, when one was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub face: Option<FaceView>,
    /// The turn and tilt in degrees, as `camera` takes them.
    pub azimuth: f64,
    pub elevation: f64,
    pub projection: RenderProjection,
}

/// Something a Board Image should show and doesn't. Nothing is drawn in its place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct RenderProblem {
    /// The Component's Designator.
    pub designator: String,
    /// The Body; left out for a Component whose Footprint has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Uuid>,
    /// The Model's file name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub message: String,
}

/// Runs `document.render` in 3D through `image`.
pub(super) fn run(
    cx: &mut Context<'_>,
    image: BoardImage,
    p: &DocumentRenderParams,
) -> Result<DocumentRenderResult, CommandError> {
    let project = cx.project()?;
    check(project, p)?;
    let objects = match &p.view {
        RenderView::Fit => None,
        RenderView::Objects(objects) => Some(objects.as_slice()),
        RenderView::Rect { .. } => unreachable!("refused by check"),
    };
    let request = Render3d {
        document: p.document,
        camera: p.camera.unwrap_or_default(),
        projection: p.projection.unwrap_or_default(),
        objects,
        show: p.show.unwrap_or_default(),
        include_not_fitted: p.include_not_fitted.unwrap_or(false),
        logos: p.logos.unwrap_or(true),
        highlight: &p.highlight,
        size: p.size,
        theme: p.theme.into(),
        background: p.background.unwrap_or_default(),
        quality: Quality {
            antialiasing: p.antialiasing.unwrap_or_default(),
            shadows: p.shadows.unwrap_or_default(),
        },
    };
    cx.check_cancelled()?;
    let out = image(cx, &request)?;
    Ok(DocumentRenderResult {
        format: RenderFormat::Png,
        width: out.width,
        height: out.height,
        svg: None,
        png: Some(crate::base64::encode(&out.png)),
        camera: Some(out.camera),
        problems: Some(out.problems),
    })
}

/// Refuses a 3D render of anything but a PCB, any 2D-only param, a rectangle and a size
/// out of range.
fn check(project: &Project, p: &DocumentRenderParams) -> Result<(), CommandError> {
    let entry = project
        .document(p.document)
        .ok_or_else(|| CommandError::not_found(format!("no Document {}", p.document)))?;
    if entry.kind != DocumentKind::Pcb {
        return Err(CommandError::invalid_params(
            "/mode",
            "only a PCB Document has a 3D view: leave out mode \"3d\" for a Schematic Sheet",
        ));
    }
    let two_d = [
        ("layers", "layers", p.layers.is_some()),
        ("active_layer", "active_layer", p.active_layer.is_some()),
        (
            "inactive_layers",
            "inactive_layers",
            p.inactive_layers.is_some(),
        ),
        ("from_bottom", "from_bottom", p.from_bottom.is_some()),
        ("ratsnest", "ratsnest", p.ratsnest.is_some()),
        ("format", "format \"svg\"", p.format == RenderFormat::Svg),
    ];
    refuse_given(&two_d, "2D only: leave", "out with mode \"3d\"")?;
    if matches!(p.view, RenderView::Rect { .. }) {
        return Err(CommandError::invalid_params(
            "/view",
            "a 3D image frames the board (\"fit\") or {\"objects\": [...]}, not a rectangle",
        ));
    }
    if let Some(RenderCamera::Angles(a)) = p.camera
        && !(-90.0..=90.0).contains(&a.elevation)
    {
        return Err(CommandError::invalid_params(
            "/camera/elevation",
            format!(
                "the elevation {} is not between -90 and 90 degrees",
                a.elevation
            ),
        ));
    }
    check_size(p.size)
}

/// Refuses the 3D-only params in 2D, naming each one given.
pub(super) fn refuse_3d_only(p: &DocumentRenderParams) -> Result<(), CommandError> {
    let three_d = [
        ("camera", "camera", p.camera.is_some()),
        ("projection", "projection", p.projection.is_some()),
        ("show", "show", p.show.is_some()),
        (
            "include_not_fitted",
            "include_not_fitted",
            p.include_not_fitted.is_some(),
        ),
        ("logos", "logos", p.logos.is_some()),
        ("background", "background", p.background.is_some()),
        ("antialiasing", "antialiasing", p.antialiasing.is_some()),
        ("shadows", "shadows", p.shadows.is_some()),
    ];
    refuse_given(
        &three_d,
        "for mode \"3d\" only: leave",
        "out or add mode \"3d\"",
    )
}

/// `invalid_params` at the first given param, naming every one given; `Ok` with none.
fn refuse_given(params: &[(&str, &str, bool)], what: &str, how: &str) -> Result<(), CommandError> {
    let given: Vec<_> = params.iter().filter(|(_, _, g)| *g).collect();
    let Some((pointer, _, _)) = given.first() else {
        return Ok(());
    };
    let names: Vec<&str> = given.iter().map(|(_, name, _)| *name).collect();
    let list = match names.as_slice() {
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        [] => unreachable!(),
    };
    let (verb, pronoun) = if names.len() == 1 {
        ("is", "it")
    } else {
        ("are", "them")
    };
    Err(CommandError::invalid_params(
        &format!("/{pointer}"),
        format!("{list} {verb} {what} {pronoun} {how}"),
    ))
}

/// Refuses an image size outside 1 to [`MAX_SIZE`].
pub(super) fn check_size(size: u32) -> Result<(), CommandError> {
    if (1..=MAX_SIZE).contains(&size) {
        Ok(())
    } else {
        Err(CommandError::invalid_params(
            "/size",
            format!("size must be 1 to {MAX_SIZE} pixels"),
        ))
    }
}
