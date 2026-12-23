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

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use reda_3d::camera::{Camera, Projection, Turn};
use reda_3d::{Builder, Input, Model, Models, Options, Scene, SceneMesh, Show, ShowKind};
use reda_command::{CommandError, Context, Fonts};
use reda_model::{Body, ModelHash, PcbDocument, Project, Uuid};
use reda_render::{
    Palette, Render3d, RenderBackground, RenderCamera, RenderProblem, RenderProjection, RenderShow,
    Rendered3d, RenderedCamera, Rgba, Theme,
};

/// How far the objects a highlight leaves out are blended towards the background, as
/// the 2D canvas dims them.
pub const DIM_STRENGTH: f64 = 0.6;

/// A board's 3D Scene, ready to frame, and what it left out.
#[derive(Clone, Debug)]
pub struct Board3d {
    /// As built: every kind, in its own colours.
    pub scene: Scene,
    /// Each Model left out or replaced by a Stand-in Body, Component by Component.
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
}

/// The 3D Scene of PCB Document `document`, with the Model text `models` gives by hash
/// (as the Project's or a Library's `models/` holds it), Not Fitted Components only
/// with `include_not_fitted`.
pub fn build(
    project: &Project,
    document: Uuid,
    fonts: &Fonts,
    models: &dyn Fn(&str) -> Option<Arc<[u8]>>,
    include_not_fitted: bool,
) -> Result<Board3d, CommandError> {
    let pcb = project
        .pcb_document(document)
        .ok_or_else(|| CommandError::not_found(format!("no PCB Document {document}")))?;
    let flat = crate::board_scene(project, document, fonts, &reda_3d::flat_style())?;
    let options = Options {
        show_not_fitted: include_not_fitted,
        ..Options::default()
    };
    let input = Input::new(project, document, Arc::new(flat), options)
        .ok_or_else(|| CommandError::not_found(format!("no PCB Document {document}")))?;
    let mut loaded = Models::default();
    let mut missing: BTreeMap<ModelHash, String> = BTreeMap::new();
    for hash in input.wanted_models() {
        let model = models(&hash)
            .ok_or_else(|| "its Model is not in the Project or a Library".to_owned())
            .and_then(|text| {
                Model::from_step(&text).map_err(|e| format!("it can't be read as STEP ({e})"))
            });
        match model {
            Ok(model) if model.draws_nothing() => {
                missing.insert(hash, "it draws nothing".to_owned());
            }
            Ok(model) => loaded.insert(hash, Arc::new(model)),
            Err(why) => {
                missing.insert(hash, why);
            }
        }
    }
    let input = input.with_models(loaded);
    let (scene, _) = Builder::new().build(&input);
    Ok(Board3d {
        scene,
        problems: problems(pcb, &missing, include_not_fitted),
    })
}

/// One problem per Model Body whose Model `missing` names, as the STEP export words
/// them: a Component none of whose Bodies drew gets its Stand-in Body when it has a
/// body box.
fn problems(
    pcb: &PcbDocument,
    missing: &BTreeMap<ModelHash, String>,
    include_not_fitted: bool,
) -> Vec<RenderProblem> {
    let mut out = Vec::new();
    for instance in pcb.footprints() {
        if instance.not_fitted && !include_not_fitted {
            continue;
        }
        let Some(footprint) = pcb.footprint_copy(instance.footprint).map(|c| &c.footprint) else {
            continue;
        };
        let designator = if instance.designator.is_empty() {
            footprint.name.clone()
        } else {
            instance.designator.clone()
        };
        let mut left_out = Vec::new();
        let mut drew = false;
        for body in &footprint.bodies {
            match body {
                Body::Extruded(_) => drew = true,
                Body::Model(b) => match missing.get(&b.model) {
                    Some(why) => left_out.push((b.file_name.clone(), why)),
                    None => drew = true,
                },
            }
        }
        let instead = if !drew && footprint.body_box().is_some() {
            format!(", so {designator} has its Stand-in Body")
        } else {
            String::new()
        };
        for (file, why) in left_out {
            out.push(RenderProblem {
                designator: designator.clone(),
                message: format!("{file} is left out: {why}{instead}"),
                file: Some(file),
            });
        }
    }
    out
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
                mesh.colour = dimmed(mesh.colour, backdrop);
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

/// The framed Scene drawn as a PNG on the shared headless device; `unavailable` (cause
/// `no_renderer`) when there is no GPU or software adapter.
#[cfg(not(target_arch = "wasm32"))]
pub fn draw(framed: &Framed) -> Result<Vec<u8>, CommandError> {
    use reda_render::gpu::{
        GpuMeshes, Headless, MeshCanvas, MeshData, MeshInstance, MeshView, RenderError,
    };

    let gpu = Headless::shared().map_err(|e| reda_render::no_renderer(e.to_string()))?;
    let scene = &framed.scene;
    let mut index: std::collections::HashMap<*const reda_3d::Mesh, usize> = Default::default();
    let mut distinct: Vec<&reda_3d::Mesh> = Vec::new();
    let instances: Vec<MeshInstance> = (scene.meshes.iter())
        .map(|m| {
            let mesh = *index.entry(Arc::as_ptr(&m.mesh)).or_insert_with(|| {
                distinct.push(&m.mesh);
                distinct.len() - 1
            });
            let t = &m.transform;
            MeshInstance {
                mesh,
                transform: std::array::from_fn(|r| {
                    let row = t.rotation[r];
                    [row[0], row[1], row[2], t.translation[r]].map(|v| v as f32)
                }),
                colour: m.colour,
            }
        })
        .collect();
    let data: Vec<MeshData> = (distinct.iter())
        .map(|m| MeshData {
            positions: &m.positions,
            normals: &m.normals,
            indices: &m.indices,
        })
        .collect();
    let meshes = GpuMeshes::new(gpu.device(), &data, &instances);
    let mut canvas = MeshCanvas::new(gpu.device(), gpu.mesh_renderer());
    canvas.set_background(framed.background);
    let bounds = scene.bounds().unwrap_or(reda_3d::Bounds3 {
        min: [0.0; 3],
        max: [1.0; 3],
    });
    let size = [f64::from(framed.width), f64::from(framed.height)];
    let view = MeshView {
        view_proj: framed.camera.view_proj(size, bounds),
        light: framed.camera.light(),
    };
    let order = scene.draw_order(framed.camera.basis().forward);
    let image = gpu
        .render_meshes(
            &meshes,
            &mut canvas,
            &view,
            &order,
            (framed.width, framed.height),
        )
        .map_err(|e| match e {
            RenderError::NoAdapter(_) | RenderError::NoDevice(_) => {
                reda_render::no_renderer(e.to_string())
            }
            _ => CommandError::internal(e.to_string()),
        })?;
    Ok(image.to_png())
}

/// A browser build has no headless renderer.
#[cfg(target_arch = "wasm32")]
pub fn draw(_framed: &Framed) -> Result<Vec<u8>, CommandError> {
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
        r.include_not_fitted,
    )?;
    let framed = frame(&board, &shot)?;
    cx.check_cancelled()?;
    let png = draw(&framed)?;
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
