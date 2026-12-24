//! Board Images: a PNG of the board drawn in 3D, headless,
//! from the same `reda-3d` Scene as the 3D view, through `reda-render`'s mesh pass.
//!
//! Three steps, so one board can be drawn from several cameras (an Output Job's views):
//!
//! - [`build`]: the board's 3D Scene, its Models loaded and meshed, Not Fitted
//!   Components left out unless asked, and the Model problems.
//! - [`frame`]: a [`Shot`] of it: the Show set and highlight applied, the camera turned
//!   and fitted to the board or to some objects, the image's pixel size.
//! - [`draw`]: the framed Scene drawn into a PNG on the shared headless device.
//!
//! `document.render` with `mode: "3d"` runs all three ([`render`]).

use std::collections::BTreeSet;
use std::sync::Arc;

use reda_3d::camera::{Camera, FIELD_OF_VIEW, Projection, Turn};
use reda_3d::{
    Builder, MeshCache, Missing, Model, Models, Options, Scene, SceneMesh, Show, ShowKind,
};
use reda_command::{CommandError, Context, Fonts};
use reda_model::{PcbDocument, Project, Uuid};
use reda_render::{
    Image, MemoryLimits, Palette, Quality, QualityFallback, Render3d, RenderBackground,
    RenderCamera, RenderProblem, RenderProjection, RenderShow, Rendered3d, RenderedCamera, Rgba,
    Theme,
};

use crate::appearance::LookCache;

/// How far the objects a highlight leaves out are blended towards the background, as
/// the 2D canvas dims them.
pub const DIM_STRENGTH: f64 = 0.6;

/// A board's 3D Scene, ready to frame, and what it left out.
#[derive(Clone, Debug)]
pub struct Board3d {
    /// As built: every kind, in its own colours.
    pub scene: Scene,
    /// Each Model left out or drawn in part, Component by Component.
    pub problems: Vec<RenderProblem>,
}

/// How a Board Image looks at a [`Board3d`].
#[derive(Clone, Debug)]
pub struct Shot {
    pub turn: Turn,
    pub projection: Projection,
    /// Frame the meshes of these objects; the whole board when `None`.
    pub objects: Option<BTreeSet<Uuid>>,
    pub show: Show,
    /// Drawn in the selection colour, everything else dimmed; nothing when empty.
    pub highlight: BTreeSet<Uuid>,
    /// The longer side in pixels.
    pub size: u32,
    /// The theme whose canvas background the image is drawn on and dims towards.
    pub theme: Theme,
    /// Drawn on nothing rather than the theme's background.
    pub transparent: bool,
}

/// A [`Shot`] worked out: the Scene as drawn, the camera and the image's size.
#[derive(Clone, Debug)]
pub struct Framed {
    /// The meshes drawn, in the colours they are drawn in.
    pub scene: Scene,
    pub camera: Camera,
    pub width: u32,
    pub height: u32,
    /// What the frame clears to: transparent, or the theme's background.
    pub background: Rgba,
    pub lighting: Lighting,
}

/// How the Studio's light falls on an image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lighting {
    /// The way towards the key light, in the Scene's coordinates; `None` for over the viewer's
    /// left shoulder, wherever they stand.
    pub from: Option<[f64; 3]>,
    /// How strong all of it is, 1 as the Studio has it.
    pub power: f64,
}

impl Default for Lighting {
    fn default() -> Lighting {
        Lighting {
            from: None,
            power: 1.0,
        }
    }
}

/// The 3D Scene of PCB Document `document`, with the Model text `models` gives by hash
/// (as the Project's or a Library's `models/` holds it) in the meshes `meshes` has, Not
/// Fitted Components only with `include_not_fitted`, and manufacturers' logos only with
/// `logos`.
pub fn build(
    project: &Project,
    document: Uuid,
    fonts: &Fonts,
    models: &dyn Fn(&str) -> Option<Arc<[u8]>>,
    meshes: &MeshCache,
    include_not_fitted: bool,
    logos: bool,
) -> Result<Board3d, CommandError> {
    let pcb = project
        .pcb_document(document)
        .ok_or_else(|| CommandError::not_found(format!("no PCB Document {document}")))?;
    let options = Options {
        show_not_fitted: include_not_fitted,
        hide_logos: !logos,
        ..Options::default()
    };
    let input = crate::scene3d::board_input(project, document, fonts, options)?;
    let mut loaded = Models::default();
    for what in input.wanted_models() {
        let model = Arc::new(Model::load(meshes, &what, models));
        loaded.insert(what, model);
    }
    let input = input.with_models(loaded);
    // What a Part leaves out of its print is for the editor, not for an image's report.
    let (input, _) = crate::appearance::dress(input, pcb, models, &LookCache::default());
    let (scene, _) = Builder::new().build(&input);
    let problems = problems(pcb, &scene.missing);
    Ok(Board3d { scene, problems })
}

/// `missing` of a Scene of `pcb`, as `document.render` and an Output Job report it.
pub fn problems(pcb: &PcbDocument, missing: &[Missing]) -> Vec<RenderProblem> {
    (missing.iter())
        .map(|m| RenderProblem {
            designator: designator(pcb, m.instance),
            body: m.body,
            file: m.file.clone(),
            message: m.message(),
        })
        .collect()
}

/// What a placed Footprint is called: its Designator, or its Footprint's name without one.
pub(crate) fn designator(pcb: &PcbDocument, instance: Uuid) -> String {
    let Some(instance) = pcb.footprint(instance) else {
        return String::new();
    };
    if !instance.designator.is_empty() {
        return instance.designator.clone();
    }
    (pcb.footprint_copy(instance.footprint)).map_or_else(String::new, |c| c.footprint.name.clone())
}

/// The Show set `show` asks for, from the default; `invalid_params` at the kind whose
/// opacity is past 100 percent.
pub fn show_set(show: &RenderShow) -> Result<Show, CommandError> {
    if let Some((kind, opacity)) = show.bad_opacity() {
        return Err(CommandError::invalid_params(
            &format!("/show/{kind}/opacity"),
            format!("the opacity {opacity} is not between 0 and 100 percent"),
        ));
    }
    let mut set = Show::default();
    let rows = [
        (ShowKind::Bodies, show.bodies),
        (ShowKind::Silkscreen, show.silkscreen),
        (ShowKind::Copper, show.copper),
        (ShowKind::Board, show.board),
    ];
    for (kind, row) in rows {
        if let Some(row) = row {
            let opacity = row.opacity.map(reda_model::opacity_fraction);
            set.set(kind, row.on, opacity).map_err(|e| {
                CommandError::invalid_params(&format!("/show/{}/opacity", kind.name()), e)
            })?;
        }
    }
    for (kind, on) in [
        (ShowKind::SolderMask, show.solder_mask),
        (ShowKind::HeightAreas, show.height_areas),
    ] {
        set.set(kind, on, None).expect("a switch takes no opacity");
    }
    Ok(set)
}

/// The turn `camera` names.
pub fn turn(camera: RenderCamera) -> Turn {
    match camera {
        RenderCamera::Face(face) => Turn::of(face),
        RenderCamera::Angles(a) => Turn::from_angles(a.azimuth, a.elevation),
    }
}

/// The projection `projection` names.
pub fn projection(projection: RenderProjection) -> Projection {
    match projection {
        RenderProjection::Orthographic => Projection::Orthographic,
        RenderProjection::Perspective => Projection::Perspective,
    }
}

/// `shot` of `board`: `rejected` when nothing it frames is drawn.
pub fn frame(board: &Board3d, shot: &Shot) -> Result<Framed, CommandError> {
    let backdrop = Palette::shipped(shot.theme).background();
    let mut scene = board.scene.styled(&shot.show, &shot.highlight);
    if !shot.highlight.is_empty() {
        for mesh in &mut scene.meshes {
            if !mesh.object.is_some_and(|o| shot.highlight.contains(&o)) {
                mesh.recolour(|c| dimmed(c, backdrop));
                mesh.dim_glow(1.0 - DIM_STRENGTH as f32);
            }
        }
    }
    let framed = |m: &&SceneMesh| {
        shot.objects
            .as_ref()
            .is_none_or(|objects| m.object.is_some_and(|o| objects.contains(&o)))
    };
    let bounds = (scene.meshes.iter().filter(framed))
        .filter_map(SceneMesh::bounds)
        .reduce(reda_3d::Bounds3::union)
        .ok_or_else(|| CommandError::rejected("nothing to frame: the view is empty"))?;
    let [w, h] = Camera::extent(shot.turn, bounds).map(|v| v.max(1e-6));
    let long = f64::from(shot.size.max(1));
    let short = |a: f64, b: f64| ((long * a / b).round() as u32).max(1);
    let (width, height) = if w >= h {
        (shot.size, short(h, w))
    } else {
        (short(w, h), shot.size)
    };
    let mut camera = Camera {
        target: [0.0; 3],
        turn: shot.turn,
        mm_per_unit: 1.0,
        projection: shot.projection,
        field_of_view: FIELD_OF_VIEW,
    };
    camera.fit([f64::from(width), f64::from(height)], bounds);
    Ok(Framed {
        scene,
        camera,
        width,
        height,
        background: if shot.transparent {
            Rgba([0, 0, 0, 0])
        } else {
            backdrop
        },
        lighting: Lighting::default(),
    })
}

/// `colour` blended [`DIM_STRENGTH`] of the way to `towards`, its alpha kept.
fn dimmed(colour: Rgba, towards: Rgba) -> Rgba {
    let mix =
        |c: u8, t: u8| (f64::from(c) + (f64::from(t) - f64::from(c)) * DIM_STRENGTH).round() as u8;
    let [r, g, b, a] = colour.0;
    let [tr, tg, tb, _] = towards.0;
    Rgba([mix(r, tr), mix(g, tg), mix(b, tb), a])
}

/// The limits the user's Preferences put on 3D GPU memory (`pcb.view3d.memory_budget`,
/// `pcb.view3d.max_buffer`), which a Board Image keeps to as the 3D view does; Auto with no
/// user profile.
pub fn memory_limits(cx: &Context<'_>) -> MemoryLimits {
    let preferences = crate::preferences::current(cx.user_dirs());
    preferences.pcb.view3d.memory_limits()
}

/// `quality` as the shared headless device can draw it, each setting falling back on its own
/// as in the 3D view, and what was given up: for an image of what the 3D view shows. Other
/// images are drawn as asked or not at all ([`draw`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn nearest_quality(quality: Quality) -> Result<(Quality, Vec<QualityFallback>), CommandError> {
    let gpu = reda_render::gpu::Headless::shared().map_err(reda_render::render_failed)?;
    Ok(gpu.context().support().resolve(quality))
}

/// A browser build has no headless renderer to ask; [`draw`] says so.
#[cfg(target_arch = "wasm32")]
pub fn nearest_quality(quality: Quality) -> Result<(Quality, Vec<QualityFallback>), CommandError> {
    Ok((quality, Vec::new()))
}

/// [`draw_image`] as a PNG.
pub fn draw(
    framed: &Framed,
    limits: &MemoryLimits,
    quality: Quality,
) -> Result<Vec<u8>, CommandError> {
    draw_image(framed, limits, quality).map(|image| image.to_png())
}

/// The framed Scene drawn at `quality` on the shared headless device, within `limits`;
/// `unavailable` when there is no GPU or software adapter (cause `no_renderer`),
/// it can't draw that quality (`quality_unsupported`) or the GPU can't draw the Scene whole
/// ([`reda_render::render_failed`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn draw_image(
    framed: &Framed,
    limits: &MemoryLimits,
    quality: Quality,
) -> Result<Image, CommandError> {
    use reda_render::gpu::{Headless, MeshCanvas, MeshView, RenderError};
    use reda_render::render_failed;

    let gpu = Headless::shared().map_err(render_failed)?;
    (gpu.context().support().check(quality)).map_err(|e| render_failed(RenderError::Quality(e)))?;
    let meshes = crate::board_meshes::upload(gpu.context(), limits, &framed.scene)
        .map_err(|e| render_failed(RenderError::Failed(e)))?;
    (meshes.ready(gpu.context(), limits, &framed.scene, quality))
        .map_err(|e| render_failed(RenderError::Failed(e)))?;
    let mut canvas = MeshCanvas::new(gpu.device(), gpu.mesh_renderer());
    canvas.set_background(framed.background);
    canvas.set_power(framed.lighting.power as f32);
    let size = [f64::from(framed.width), f64::from(framed.height)];
    let camera = &framed.camera;
    let view = MeshView {
        view_proj: camera.view_proj(size, meshes.bounds()),
        light: (framed.lighting.from).map_or_else(|| camera.light(), |l| l.map(|v| v as f32)),
        eye: camera.viewer(size),
    };
    let order = meshes.order(camera.basis().forward, camera.eye(size));
    let pixels = (framed.width, framed.height);
    let image = gpu
        .render_meshes(
            limits,
            quality,
            &meshes.meshes,
            &mut canvas,
            (&view, &order),
            pixels,
        )
        .map_err(render_failed)?;
    Ok(image)
}

/// A browser build has no headless renderer.
#[cfg(target_arch = "wasm32")]
pub fn draw_image(
    _framed: &Framed,
    _limits: &MemoryLimits,
    _quality: Quality,
) -> Result<Image, CommandError> {
    Err(reda_render::no_renderer(
        "no GPU or software renderer is available: this build has no GPU backend".into(),
    ))
}

/// `document.render` in 3D: the [`reda_render::BoardImage`] the engine hands in.
pub(crate) fn render(cx: &mut Context<'_>, r: &Render3d<'_>) -> Result<Rendered3d, CommandError> {
    let show = show_set(&r.show)?;
    let shot = Shot {
        turn: turn(r.camera),
        projection: projection(r.projection),
        objects: r.objects.map(|o| o.iter().copied().collect()),
        show,
        highlight: r.highlight.iter().copied().collect(),
        size: r.size,
        theme: r.theme,
        transparent: r.background == RenderBackground::Transparent,
    };
    let project = cx.project()?;
    let models = |hash: &str| cx.model_text(hash);
    let board = build(
        project,
        r.document,
        cx.fonts(),
        &models,
        &crate::mesh_cache::mesh_cache(cx.user_dirs()),
        r.include_not_fitted,
        r.logos,
    )?;
    let framed = frame(&board, &shot)?;
    cx.check_cancelled()?;
    let png = draw(&framed, &memory_limits(cx), r.quality)?;
    Ok(Rendered3d {
        png,
        width: framed.width,
        height: framed.height,
        camera: RenderedCamera {
            face: match r.camera {
                RenderCamera::Face(face) => Some(face),
                RenderCamera::Angles(_) => None,
            },
            azimuth: shot.turn.azimuth(),
            elevation: shot.turn.elevation(),
            projection: r.projection,
        },
        problems: board.problems,
    })
}
