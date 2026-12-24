//! `document.render`: a Document drawn as an image, with a view that is explicit and
//! independent of the user's.

use reda_command::{Command, CommandError, Context, Fonts, Kind, Length, Meta, Registry};
use reda_model::geom::Point;
use reda_model::{
    Antialiasing, DocumentKind, LayerKind, PcbDocument, Project, SchematicSheet, Shadows, Side,
    Uuid,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::color::{Palette, Theme};
use crate::layers::{Composite, InactiveLayers, LayerView, board_composites};
use crate::pcb::{BoardGeometry, BoardStyle, pcb_scene_styled};
use crate::scene::Scene;
use crate::schematic::{SchematicStyle, schematic_scene_styled};
use crate::svg::to_svg_layers;
use crate::viewport::Viewport;

mod three_d;

pub use three_d::{
    BoardImage, CameraAngles, FaceView, Render3d, RenderBackground, RenderCamera, RenderMode,
    RenderProblem, RenderProjection, RenderShow, Rendered3d, RenderedCamera, ShowRow,
};

/// Derives a sheet's Junctions. Rendering does not derive connectivity itself, so the
/// engine hands in `reda-schematic`'s derivation when it assembles the registry.
pub type Junctions = fn(&SchematicSheet) -> Vec<Point>;

/// Works out what a PCB Scene needs from PCB behaviour (placed Footprints, laid-out text
/// in the given fonts, the Ratsnest, Zone fill staleness), which this crate does not
/// depend on: the engine hands in its own when it assembles the registry.
/// `style` says whether the Ratsnest uses Smart Track Ends.
pub type BoardParts = fn(&Project, &PcbDocument, &Fonts, &BoardStyle) -> BoardGeometry;

/// The derived data Scenes need and this crate does not derive itself, and the Board
/// Image, whose 3D Scene `reda-3d` builds.
#[derive(Clone, Copy)]
pub struct Derive {
    pub junctions: Junctions,
    pub board: BoardParts,
    pub board_image: BoardImage,
}

pub fn register_all(registry: &mut Registry, derive: Derive) {
    registry.add(DocumentRender { derive });
}

/// The Scene of any Document this crate can draw (`not_found` for an unknown Document).
/// `fonts` are the installed fonts PCB text may name; a sheet is drawn in `style`.
pub fn document_scene(
    project: &Project,
    document: Uuid,
    derive: &Derive,
    fonts: &Fonts,
    style: &SchematicStyle,
) -> Result<Scene, CommandError> {
    let entry = project
        .document(document)
        .ok_or_else(|| CommandError::not_found(format!("no Document {document}")))?;
    let missing = || CommandError::not_found(format!("no Document {document}"));
    match entry.kind {
        DocumentKind::Schematic => {
            let sheet = project.schematic_sheet(document).ok_or_else(missing)?;
            let junctions = (derive.junctions)(sheet);
            Ok(schematic_scene_styled(project, document, &junctions, style).unwrap_or_default())
        }
        DocumentKind::Pcb => board_scene(project, document, derive, fonts, &BoardStyle::default()),
    }
}

/// The Scene of PCB Document `document` drawn in `style` (`not_found` when the Project
/// has no such PCB).
pub fn board_scene(
    project: &Project,
    document: Uuid,
    derive: &Derive,
    fonts: &Fonts,
    style: &BoardStyle,
) -> Result<Scene, CommandError> {
    let pcb = project
        .pcb_document(document)
        .ok_or_else(|| CommandError::not_found(format!("no PCB Document {document}")))?;
    let geometry = (derive.board)(project, pcb, fonts, style);
    Ok(pcb_scene_styled(project, document, &geometry, style).unwrap_or_default())
}

pub struct DocumentRender {
    derive: Derive,
}

/// What the image shows.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RenderView {
    /// The whole Document.
    #[default]
    Fit,
    /// A rectangle of the Document, y up. 2D only.
    Rect { min: RenderPoint, max: RenderPoint },
    /// Everything these objects draw.
    Objects(Vec<Uuid>),
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderPoint {
    pub x: Length,
    pub y: Length,
}

impl RenderPoint {
    fn point(&self) -> Point {
        Point::new(self.x.nm(), self.y.nm())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RenderFormat {
    /// A PNG drawn by the GPU backend.
    #[default]
    Png,
    /// Vector SVG, with glyphs as filled outlines.
    Svg,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RenderTheme {
    #[default]
    Dark,
    Light,
}

impl From<RenderTheme> for Theme {
    fn from(theme: RenderTheme) -> Theme {
        match theme {
            RenderTheme::Dark => Theme::Dark,
            RenderTheme::Light => Theme::Light,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentRenderParams {
    /// The Document to draw.
    pub document: Uuid,
    /// `"2d"` (the default), or `"3d"` for a PCB drawn as the 3D view draws it: a Board
    /// Image. In 3D `layers`, `active_layer`, `inactive_layers`, `from_bottom`,
    /// `ratsnest`, `format: "svg"` and a `rect` view are refused; `camera`,
    /// `projection`, `show`, `include_not_fitted`, `logos`, `background`, `antialiasing` and
    /// `shadows` are 3D only.
    pub mode: Option<RenderMode>,
    /// What to show: `"fit"` (the default), `{"rect": {"min", "max"}}` (2D only) or
    /// `{"objects": [uuid…]}`.
    #[serde(default)]
    pub view: RenderView,
    /// The image's longer side in pixels, 1 to 8192; 1024 by default.
    #[serde(default = "default_size")]
    pub size: u32,
    #[serde(default)]
    pub theme: RenderTheme,
    /// The PCB Layers to show, by UUID (every Layer by default). A Schematic Sheet has a
    /// single Layer, so leave this out for one.
    pub layers: Option<Vec<Uuid>>,
    /// The PCB Layer drawn last, on top, at full opacity; the top copper by default (when
    /// shown). Leave this out for a Schematic Sheet.
    pub active_layer: Option<Uuid>,
    /// How the other PCB Layers are drawn: `normal` (the default, partly transparent),
    /// `dimmed` or `hidden` (only the active Layer). PCB only.
    pub inactive_layers: Option<InactiveLayers>,
    /// View the PCB from the bottom: mirrored, bottom Layers on top. PCB only; false by
    /// default.
    pub from_bottom: Option<bool>,
    /// Whether the PCB's Ratsnest is drawn; true by default. PCB only.
    pub ratsnest: Option<bool>,
    /// Objects to highlight: everything else is dimmed.
    #[serde(default)]
    pub highlight: Vec<Uuid>,
    #[serde(default)]
    pub format: RenderFormat,
    /// 3D: where to look from, a face name (`top`, `bottom`, `front`, `back`, `left`,
    /// `right`, `three_quarter`, the default) or `{"azimuth", "elevation"}` in degrees.
    pub camera: Option<RenderCamera>,
    /// 3D: `orthographic` (the default) or `perspective`.
    pub projection: Option<RenderProjection>,
    /// 3D: the Show set, as in the 3D view menu: `bodies`, `silkscreen`, `copper` and
    /// `board` each `{"on", "opacity"}` with the opacity in whole percent (0 to 100, as
    /// an Output Job keeps it), `solder_mask` and `height_areas` true or false.
    /// Everything is on at full opacity by default, but Height Areas.
    pub show: Option<RenderShow>,
    /// 3D: draw Not Fitted Components too; false by default.
    pub include_not_fitted: Option<bool>,
    /// 3D: draw the manufacturers' logos that Parts brought with them from a Library built
    /// with logos; true by default.
    pub logos: Option<bool>,
    /// 3D: `theme` (the default: the theme's canvas background) or `transparent`.
    pub background: Option<RenderBackground>,
    /// 3D: how edges are smoothed, `off`, `fxaa`, `smaa_high`, `msaa_2`, `msaa_4`, `msaa_8`,
    /// `ssaa_2`, `ssaa_4`, `ssaa_8`, `ssaa_16`, `taa`, `taa_sharpen`, `progressive_8`,
    /// `progressive_32` (the default, whatever the 3D view's Preferences say) or
    /// `progressive_128`. One the GPU can't draw fails (`details.cause:
    /// quality_unsupported`) rather than draw another.
    pub antialiasing: Option<Antialiasing>,
    /// 3D: how shadows are drawn, `off`, `hard`, `pcf`, `pcss`, `studio_soft`, `area_64` or
    /// `area_64_ao` (the default, whatever the 3D view's Preferences say). One the GPU can't
    /// draw fails (`details.cause: quality_unsupported`) rather than draw another.
    pub shadows: Option<Shadows>,
}

fn default_size() -> u32 {
    1024
}

/// The longest image side, in pixels (WebGPU's default texture limit).
pub const MAX_SIZE: u32 = 8192;

#[derive(Debug, Serialize, JsonSchema)]
pub struct DocumentRenderResult {
    pub format: RenderFormat,
    /// Image size in pixels.
    pub width: u32,
    pub height: u32,
    /// The SVG document, for `format: "svg"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub svg: Option<String>,
    /// The PNG file, base64-encoded, for `format: "png"`. Over MCP it comes back as an
    /// image content block.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub png: Option<String>,
    /// 3D: the view used, and its projection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<RenderedCamera>,
    /// 3D: each Model left out or drawn in part, naming the Designator, the Body and the
    /// Model's file, and each Component whose Footprint has no Model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problems: Option<Vec<RenderProblem>>,
}

impl Command for DocumentRender {
    const META: Meta = Meta {
        id: "document.render",
        title: "Render Document",
        description: "Draws a Document as an image, through the same Scene as the canvas. \
                      The view, size, theme and highlight are explicit and independent of \
                      the user's view. `png` (the default) is drawn by the canvas renderer, \
                      headless on a software adapter, and fails naming the cause when no \
                      adapter is available; `svg` returns vector SVG text. With `mode: \
                      \"3d\"` a PCB is drawn as the 3D view draws it (a Board Image, PNG \
                      only), with its camera, projection, framing and Show set, and the \
                      Models it left out come back in `problems`.",
        category: "document",
        icon: "render",
        kind: Kind::Query,
    };
    type Params = DocumentRenderParams;
    type Output = DocumentRenderResult;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: DocumentRenderParams,
    ) -> Result<DocumentRenderResult, CommandError> {
        if p.mode == Some(RenderMode::ThreeD) {
            return three_d::run(cx, self.derive.board_image, &p);
        }
        three_d::refuse_3d_only(&p)?;
        let project = cx.project()?;
        let style = SchematicStyle::default();
        let scene = document_scene(project, p.document, &self.derive, cx.fonts(), &style)?;
        let composites = match project.pcb_document(p.document) {
            Some(pcb) => Some(pcb_layers(pcb, &p)?),
            None => {
                sheet_layers(&p)?;
                None
            }
        };
        let mirrored = p.from_bottom.unwrap_or(false);
        three_d::check_size(p.size)?;
        let (min, max) = match &p.view {
            RenderView::Fit => scene.bounds(),
            RenderView::Rect { min, max } => {
                let (a, b) = (min.point(), max.point());
                (a.x < b.x && a.y < b.y).then_some((a, b)).ok_or_else(|| {
                    CommandError::invalid_params("/view/rect", "max must be above and right of min")
                })?;
                Some((a, b))
            }
            RenderView::Objects(objects) => objects_bounds(&scene, objects),
        }
        .ok_or_else(|| CommandError::rejected("nothing to frame: the view is empty"))?;
        let view = Viewport::fit(min, max, p.size);
        match p.format {
            RenderFormat::Png => {
                cx.check_cancelled()?;
                let palette = Palette::shipped(p.theme.into());
                let layers = composites.as_deref();
                let png = png(&scene, &view, mirrored, &palette, &p.highlight, layers)?;
                Ok(DocumentRenderResult {
                    format: RenderFormat::Png,
                    width: view.width,
                    height: view.height,
                    svg: None,
                    png: Some(crate::base64::encode(&png)),
                    camera: None,
                    problems: None,
                })
            }
            RenderFormat::Svg => {
                let svg = to_svg_layers(
                    &scene,
                    &Palette::shipped(p.theme.into()),
                    &view,
                    &p.highlight,
                    composites.as_deref(),
                    mirrored,
                );
                Ok(DocumentRenderResult {
                    format: RenderFormat::Svg,
                    width: view.width,
                    height: view.height,
                    svg: Some(svg),
                    png: None,
                    camera: None,
                    problems: None,
                })
            }
        }
    }
}

/// Refuses the PCB-only params for a Schematic Sheet.
fn sheet_layers(p: &DocumentRenderParams) -> Result<(), CommandError> {
    let pcb_only = [
        ("layers", p.layers.is_some()),
        ("active_layer", p.active_layer.is_some()),
        ("inactive_layers", p.inactive_layers.is_some()),
        ("from_bottom", p.from_bottom.is_some()),
        ("ratsnest", p.ratsnest.is_some()),
    ];
    match pcb_only.iter().find(|(_, given)| *given) {
        Some((name, _)) => Err(CommandError::invalid_params(
            &format!("/{name}"),
            format!("a Schematic Sheet has a single Layer: leave out {name}"),
        )),
        None => Ok(()),
    }
}

/// The PCB Layers to draw, in order and at their opacity, from the params.
fn pcb_layers(pcb: &PcbDocument, p: &DocumentRenderParams) -> Result<Vec<Composite>, CommandError> {
    let set = pcb.layers();
    let layers = p.layers.as_deref().unwrap_or_default();
    if let Some(i) = layers.iter().position(|l| set.layer(*l).is_none()) {
        return Err(CommandError::invalid_params(
            &format!("/layers/{i}"),
            format!("{} is not a Layer of this PCB", layers[i]),
        ));
    }
    let shown = |l: Uuid| p.layers.as_ref().is_none_or(|v| v.contains(&l));
    if let Some(active) = p.active_layer {
        if set.layer(active).is_none() {
            return Err(CommandError::invalid_params(
                "/active_layer",
                format!("{active} is not a Layer of this PCB"),
            ));
        }
        if !shown(active) {
            return Err(CommandError::invalid_params(
                "/active_layer",
                "the active Layer must be one of layers",
            ));
        }
    }
    let active = p.active_layer.or_else(|| {
        set.find(LayerKind::Copper, Some(Side::Top))
            .map(|l| l.uuid)
            .filter(|l| shown(*l))
    });
    let view = LayerView {
        visible: p.layers.clone(),
        active,
        inactive: p.inactive_layers.unwrap_or_default(),
        from_bottom: p.from_bottom.unwrap_or(false),
        ratsnest: p.ratsnest.unwrap_or(true),
        pinned: Vec::new(),
    };
    Ok(board_composites(&set.layers, &view))
}

/// The bounds of everything `objects` draw.
fn objects_bounds(scene: &Scene, objects: &[Uuid]) -> Option<(Point, Point)> {
    scene
        .items
        .iter()
        .filter(|i| objects.contains(&i.object))
        .filter_map(|i| i.primitive.bounds())
        .reduce(|(lo, hi), (l, h)| {
            (
                Point::new(lo.x.min(l.x), lo.y.min(l.y)),
                Point::new(hi.x.max(h.x), hi.y.max(h.y)),
            )
        })
}

/// Draws a PNG on the shared headless device.
#[cfg(feature = "gpu")]
fn png(
    scene: &Scene,
    view: &Viewport,
    mirrored: bool,
    palette: &Palette,
    highlight: &[Uuid],
    layers: Option<&[Composite]>,
) -> Result<Vec<u8>, CommandError> {
    use crate::gpu::{Flags, Headless, Highlight};

    let gpu = Headless::shared().map_err(render_failed)?;
    let mut marks = Highlight::new();
    marks.mark_all(highlight.iter().copied(), Flags::HIGHLIGHTED);
    let view = crate::View {
        mirrored,
        ..crate::View::of(view)
    };
    let image = gpu
        .render_layers(scene, &view, palette, &marks, layers)
        .map_err(render_failed)?;
    Ok(image.to_png())
}

#[cfg(not(feature = "gpu"))]
fn png(
    _scene: &Scene,
    _view: &Viewport,
    _mirrored: bool,
    _palette: &Palette,
    _highlight: &[Uuid],
    _layers: Option<&[Composite]>,
) -> Result<Vec<u8>, CommandError> {
    Err(no_renderer(
        "no GPU or software renderer is available: this build has no GPU backend; use \
         format \"svg\""
            .into(),
    ))
}

/// `unavailable`, naming the cause, with `details.cause = "no_renderer"`: a render that
/// found no GPU or software adapter.
pub fn no_renderer(message: String) -> CommandError {
    CommandError {
        details: Some(serde_json::json!({"cause": "no_renderer"})),
        ..CommandError::unavailable(message)
    }
}

/// The Command error for a headless render that failed: `unavailable` with the cause and
/// the limits in force under `details` ([`GpuFailure::details`](crate::gpu::GpuFailure::details),
/// or [`no_renderer`]), as the image can be made on another machine or with other limits.
#[cfg(feature = "gpu")]
pub fn render_failed(error: crate::gpu::RenderError) -> CommandError {
    use crate::gpu::RenderError;

    let message = error.to_string();
    match error {
        RenderError::NoAdapter(_) | RenderError::NoDevice(_) => no_renderer(message),
        RenderError::BadSize { .. } => CommandError::internal(message),
        RenderError::Quality(unsupported) => CommandError {
            details: Some(unsupported.details()),
            ..CommandError::unavailable(message)
        },
        RenderError::Failed(failure) => CommandError {
            details: Some(failure.details()),
            ..CommandError::unavailable(message)
        },
    }
}
