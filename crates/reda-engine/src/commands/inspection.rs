//! `inspection.render` and `inspection.save`: pictures of a Model, a Part, a Footprint or a
//! board from named or exact cameras, for a person or an agent that checks it.

use std::path::{Path, PathBuf};

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, NO_PROJECT, Need, Permission,
    Registry, Unavailable,
};
use reda_model::{Antialiasing, Shadows};
use reda_package::sha256_hex;
use reda_render::{CameraAngles, Image, Palette, Quality, Rgba, Theme, base64_encode, parse_hex};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::board_image::{self, Framed, Lighting};
use crate::capture::store::{self, KeptView, Manifest};
use crate::capture::subject::{DrawProblem, Subject, Target};
use crate::capture::view::{NoView, Preset, UsedCamera, ViewParams};
use crate::fs::write_atomic;

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(Render);
    registry.add(Save);
}

/// The most views of one render, and the longest side of a picture and of a thumbnail.
const VIEWS: usize = 24;
const LONGEST: u32 = 8192;
const THUMBNAIL: std::ops::RangeInclusive<u32> = 16..=1024;
/// The strongest light, in percent of the Studio's.
const BRIGHTEST: u16 = 400;

pub struct Render;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderParams {
    pub target: Target,
    /// Where to look from, 1 to 24 views: a preset's name, `{preset, reference?, projection?}`
    /// or an exact camera `{eye, target, up?, projection?, span?, field_of_view?}`. One
    /// `isometric` view when left out.
    #[serde(default = "one_view")]
    pub views: Vec<ViewParams>,
    /// How wide each picture is, in pixels, 1 to 8192.
    #[serde(default = "side")]
    #[schemars(range(min = 1, max = 8192))]
    pub width: u32,
    /// How high each picture is.
    #[serde(default = "side")]
    #[schemars(range(min = 1, max = 8192))]
    pub height: u32,
    #[serde(default)]
    pub lighting: LightingParams,
    #[serde(default)]
    pub background: Background,
    /// Draw and frame only these, and nothing else: of a Model or Part, UUIDs of occurrences,
    /// solids or regions; of a Footprint, of Pads or Bodies; of a board, Designators or UUIDs
    /// of its objects. Everything when left out.
    #[serde(default)]
    pub selection: Vec<String>,
    /// How edges are smoothed, as `document.render` takes it; `progressive_32` by default. One
    /// the GPU can't draw fails with the choices it has.
    #[serde(default)]
    pub antialiasing: Antialiasing,
    /// How shadows are drawn, as `document.render` takes it; `area_64_ao` by default. One the
    /// GPU can't draw fails with the choices it has.
    #[serde(default)]
    pub shadows: Shadows,
    /// What comes back of each view: `handle` (nothing but its facts), `thumbnail` or `image`.
    /// `image` over MCP when left out, `handle` elsewhere.
    #[serde(default)]
    pub delivery: Delivery,
    /// How large a thumbnail is at the most, 16 to 1024 pixels; 256 when left out.
    #[serde(default)]
    #[schemars(range(min = 16, max = 1024))]
    pub max_edge: Option<u32>,
    /// How the pictures that come back are written.
    #[serde(default)]
    pub encoding: Encoding,
}

fn one_view() -> Vec<ViewParams> {
    vec![ViewParams::Named(Preset::Isometric)]
}

fn side() -> u32 {
    1024
}

/// The Studio's light.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LightingParams {
    /// Where the key light stands, in degrees round and up as a camera's angles: 0 is in front,
    /// 90 at the right. It stays there whatever the view. Over the viewer's left shoulder when
    /// left out.
    #[serde(default)]
    pub orientation: Option<CameraAngles>,
    /// How strong all the light is, in percent of the Studio's, 0 to 400.
    #[serde(default = "as_it_is")]
    #[schemars(range(min = 0, max = 400))]
    pub intensity: u16,
}

fn as_it_is() -> u16 {
    100
}

impl Default for LightingParams {
    fn default() -> LightingParams {
        LightingParams {
            orientation: None,
            intensity: 100,
        }
    }
}

/// What is behind it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Background {
    /// The light canvas background.
    #[default]
    Studio,
    /// Nothing: the picture is clear there.
    Transparent,
    /// A colour, as `#rrggbb`.
    Colour(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    #[default]
    Handle,
    Thumbnail,
    Image,
}

/// How a picture is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    /// Without loss.
    #[default]
    Png,
    /// Smaller and not exact: for looking at, never for comparing.
    Jpeg(Jpeg),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Jpeg {
    /// 1 to 100; 90 when left out.
    #[serde(default = "good")]
    #[schemars(range(min = 1, max = 100))]
    pub quality: u8,
}

fn good() -> u8 {
    90
}

impl Encoding {
    fn mime(self) -> &'static str {
        match self {
            Encoding::Png => "image/png",
            Encoding::Jpeg(_) => "image/jpeg",
        }
    }

    fn check(self) -> Result<(), CommandError> {
        match self {
            Encoding::Jpeg(Jpeg { quality }) if !(1..=100).contains(&quality) => Err(
                CommandError::invalid_params("/encoding/jpeg/quality", "it is not 1 to 100"),
            ),
            _ => Ok(()),
        }
    }

    fn write(self, image: &Image) -> Result<Vec<u8>, CommandError> {
        match self {
            Encoding::Png => Ok(image.to_png()),
            Encoding::Jpeg(Jpeg { quality }) => (image.to_jpeg(quality))
                .map_err(|why| CommandError::invalid_params("/encoding", why)),
        }
    }
}

/// The render, and what each view shows.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Rendered {
    /// The handle of the render, for `inspection.save`. It is kept for a week, among the
    /// latest 64.
    pub render: String,
    /// The digest of what was drawn, for the target's `revision`.
    pub revision: String,
    pub width: u32,
    pub height: u32,
    pub antialiasing: Antialiasing,
    pub shadows: Shadows,
    /// One for each of `views`, in that order.
    pub views: Vec<RenderedView>,
    /// What isn't drawn, or not as it should be.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<DrawProblem>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RenderedView {
    /// The preset, or `camera`.
    pub name: String,
    /// The camera used, which `views` takes as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<UsedCamera>,
    /// The digest of the lossless picture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Why there is no picture of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<Delivered>,
}

/// A picture that comes back.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Delivered {
    pub mime: String,
    pub width: u32,
    pub height: u32,
    /// How many pixels of the render one of these is, across and down: the middle of pixel x
    /// here is at (x + 0.5) times the first there.
    pub scale: [f64; 2],
    /// The file, base64-encoded. Over MCP it comes back as an image content block, one for
    /// each view that has one, in their order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

impl RenderParams {
    fn check(&self) -> Result<Rgba, CommandError> {
        let bad = |pointer: &str, why: String| Err(CommandError::invalid_params(pointer, why));
        if !(1..=VIEWS).contains(&self.views.len()) {
            return bad("/views", format!("give 1 to {VIEWS} views"));
        }
        for (name, side) in [("/width", self.width), ("/height", self.height)] {
            if !(1..=LONGEST).contains(&side) {
                return bad(name, format!("it is not 1 to {LONGEST} pixels"));
            }
        }
        if self.lighting.intensity > BRIGHTEST {
            return bad(
                "/lighting/intensity",
                format!("it is not 0 to {BRIGHTEST} percent"),
            );
        }
        if let Some(angles) = self.lighting.orientation
            && !(-90.0..=90.0).contains(&angles.elevation)
        {
            return bad(
                "/lighting/orientation/elevation",
                format!("{} is not -90 to 90 degrees", angles.elevation),
            );
        }
        match self.max_edge {
            Some(_) if self.delivery != Delivery::Thumbnail => {
                return bad("/max_edge", "it goes with delivery \"thumbnail\"".into());
            }
            Some(edge) if !THUMBNAIL.contains(&edge) => {
                return bad("/max_edge", "it is not 16 to 1024 pixels".into());
            }
            _ => {}
        }
        self.encoding.check()?;
        if self.encoding != Encoding::Png {
            if self.background == Background::Transparent {
                return bad(
                    "/encoding",
                    "a JPEG can't be see-through: take png, or another background".into(),
                );
            }
            if self.delivery == Delivery::Handle {
                return bad(
                    "/encoding",
                    "no picture comes back with delivery \"handle\": give the encoding to \
                     inspection.save"
                        .into(),
                );
            }
        }
        match &self.background {
            Background::Studio => Ok(Palette::shipped(Theme::Light).background()),
            Background::Transparent => Ok(Rgba([0, 0, 0, 0])),
            Background::Colour(text) => parse_hex(text).ok_or_else(|| {
                CommandError::invalid_params(
                    "/background/colour",
                    format!("\"{text}\" is no colour as #rrggbb"),
                )
            }),
        }
    }

    /// The light the views are drawn in.
    fn light(&self) -> Lighting {
        let from = (self.lighting.orientation).map(|a| {
            let turn = reda_3d::camera::Turn::from_angles(a.azimuth, a.elevation);
            turn.basis().forward.map(|v| -v)
        });
        Lighting {
            from,
            power: f64::from(self.lighting.intensity) / 100.0,
        }
    }

    /// The camera of each view of `subject`, or why it has none. An error for a view that is
    /// wrong itself, or when none can be drawn.
    fn cameras(
        &self,
        subject: &Subject,
    ) -> Result<Vec<Result<reda_3d::camera::Camera, String>>, CommandError> {
        let size = [f64::from(self.width), f64::from(self.height)];
        let mut cameras = Vec::new();
        for (i, view) in self.views.iter().enumerate() {
            cameras.push(match view.camera(subject, size) {
                Ok(camera) => Ok(camera),
                Err(NoView::Missing(why)) => Err(why),
                Err(NoView::Bad(pointer, why)) => return Err(NoView::refusal(pointer, why, i)),
            });
        }
        if cameras.iter().all(Result::is_err) {
            let whys: Vec<_> = (self.views.iter().zip(&cameras))
                .filter_map(|(v, c)| Some(format!("{}: {}", v.name(), c.as_ref().err()?)))
                .collect();
            return Err(CommandError::not_found(whys.join("; ")));
        }
        Ok(cameras)
    }

    /// What comes back of the picture `image`.
    fn deliver(&self, image: &Image) -> Result<Option<Delivered>, CommandError> {
        let shown = match self.delivery {
            Delivery::Handle => return Ok(None),
            Delivery::Thumbnail => &image.thumbnail(self.max_edge.unwrap_or(256)),
            Delivery::Image => image,
        };
        let scale = |whole: u32, small: u32| f64::from(whole) / f64::from(small);
        Ok(Some(Delivered {
            mime: self.encoding.mime().into(),
            width: shown.width,
            height: shown.height,
            scale: [
                scale(image.width, shown.width),
                scale(image.height, shown.height),
            ],
            data: Some(base64_encode(&self.encoding.write(shown)?)),
        }))
    }
}

impl Command for Render {
    const META: Meta = Meta {
        id: "inspection.render",
        title: "Render Inspection Views",
        description: "Draws a Model, a Part of a family, a Footprint or a board from named or \
                      exact cameras, in Studio light, for checking it. Presets are top, \
                      bottom, front, back, left, right, three_quarter, isometric, pin_one, \
                      contacts and marking. The background may be transparent and a selection \
                      isolated. Returns a handle to the render, the revision drawn, the camera \
                      of each view, what isn't drawn, and thumbnails or images when asked. \
                      A view that looks for something that isn't there says so and the others \
                      are drawn. A quality the GPU lacks fails with the choices it has. \
                      inspection.save writes the views to files.",
        category: "view",
        icon: "render",
        kind: Kind::Query,
    };
    type Params = RenderParams;
    type Output = Rendered;

    /// Always: a Model or Part is read from its folder, and a board says when none is open.
    fn available(&self, _: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        Ok(())
    }

    fn paths(&self) -> &'static [&'static str] {
        &["target/path", "target/dependencies"]
    }

    fn needs(&self, params: &serde_json::Value) -> Vec<Need> {
        let mut needs = vec![Need::own(Permission::Read)];
        needs.extend(Target::needs(&params["target"]));
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: RenderParams) -> Result<Rendered, CommandError> {
        let background = p.check()?;
        if p.target.is_open() && cx.project().is_err() {
            return Err(CommandError::unavailable(NO_PROJECT));
        }
        let subject = p.target.read(cx, &p.selection)?;
        let cameras = p.cameras(&subject)?;
        let quality = Quality {
            antialiasing: p.antialiasing,
            shadows: p.shadows,
        };
        let limits = board_image::memory_limits(cx);
        let size = [f64::from(p.width), f64::from(p.height)];
        let mut framed = Framed {
            scene: subject.scene.clone(),
            camera: *(cameras.iter().flatten().next()).expect("one at least"),
            width: p.width,
            height: p.height,
            background,
            lighting: p.light(),
        };
        let (mut kept, mut pictures, mut images) = (Vec::new(), Vec::new(), Vec::new());
        let total = cameras.len() as f64;
        for (i, (view, camera)) in p.views.iter().zip(cameras).enumerate() {
            cx.check_cancelled()?;
            cx.progress(i as f64, Some(total), "Drawing the views");
            let name = view.name().to_owned();
            let camera = match camera {
                Ok(camera) => camera,
                Err(why) => {
                    kept.push(KeptView {
                        name,
                        camera: None,
                        sha256: None,
                        problem: Some(why),
                    });
                    pictures.push(None);
                    images.push(None);
                    continue;
                }
            };
            framed.camera = camera;
            let image = board_image::draw_image(&framed, &limits, quality)?;
            let png = image.to_png();
            kept.push(KeptView {
                name,
                camera: Some(UsedCamera::of(&camera, size, subject.bounds)),
                sha256: Some(sha256_hex(&png)),
                problem: None,
            });
            images.push(p.deliver(&image)?);
            pictures.push(Some(png));
        }
        let manifest = Manifest {
            format: 1,
            kind: p.target.kind().into(),
            revision: subject.revision.clone(),
            width: p.width,
            height: p.height,
            antialiasing: p.antialiasing,
            shadows: p.shadows,
            views: kept,
            problems: subject.problems,
        };
        let views = (manifest.views.iter().zip(images))
            .map(|(view, image)| RenderedView {
                name: view.name.clone(),
                camera: view.camera.clone(),
                sha256: view.sha256.clone(),
                problem: view.problem.clone(),
                image,
            })
            .collect();
        let problems = manifest.problems.clone();
        Ok(Rendered {
            render: store::keep(cx.user_dirs(), manifest, pictures)?,
            revision: subject.revision,
            width: p.width,
            height: p.height,
            antialiasing: p.antialiasing,
            shadows: p.shadows,
            views,
            problems,
        })
    }
}

pub struct Save;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveParams {
    /// The handle that `inspection.render` gave.
    pub render: String,
    /// The file to write. Pictures after the first get `-2`, `-3` and so on before the
    /// extension.
    pub path: PathBuf,
    /// Only this view, counted from 0; every one that was drawn when left out.
    #[serde(default)]
    pub view: Option<usize>,
    /// `png`, without loss, when left out.
    #[serde(default)]
    pub encoding: Encoding,
}

/// The files written.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Saved {
    pub render: String,
    pub revision: String,
    pub files: Vec<SavedView>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SavedView {
    /// Which view it is, from 0, and its name.
    pub view: usize,
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
}

impl Command for Save {
    const META: Meta = Meta {
        id: "inspection.save",
        title: "Save Inspection Views",
        description: "Writes the views of a render that inspection.render made to files, \
                      exactly as they were drawn then, whatever has changed since. PNG by \
                      default; JPEG of a quality from 1 to 100 for one that isn't \
                      transparent.",
        category: "view",
        icon: "render",
        kind: Kind::File,
    };
    type Params = SaveParams;
    type Output = Saved;

    fn needs(&self, params: &serde_json::Value) -> Vec<Need> {
        let mut needs = vec![Need::own(Permission::Read)];
        needs.extend(Need::writes(params, &["path"]));
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: SaveParams) -> Result<Saved, CommandError> {
        p.encoding.check()?;
        let extension = p.path.extension().unwrap_or_default().to_string_lossy();
        let (fits, wanted) = match p.encoding {
            Encoding::Png => (extension.eq_ignore_ascii_case("png"), ".png"),
            Encoding::Jpeg(_) => (
                ["jpg", "jpeg"]
                    .iter()
                    .any(|e| extension.eq_ignore_ascii_case(e)),
                ".jpg or .jpeg",
            ),
        };
        if !fits {
            return Err(CommandError::invalid_params(
                "/path",
                format!("it is not a {wanted} file"),
            ));
        }
        let (manifest, pictures) = store::find(cx.user_dirs(), &p.render)?;
        if let Some(i) = p.view {
            let why = match manifest.views.get(i) {
                None => Some(format!("the render has {} views", manifest.views.len())),
                Some(view) => view.problem.clone(),
            };
            if let Some(why) = why {
                return Err(CommandError::invalid_params("/view", why));
            }
        }
        // All of them are made before any is written.
        let mut files = Vec::new();
        for (i, png) in pictures.into_iter().enumerate() {
            let Some(png) = png.filter(|_| p.view.is_none_or(|v| v == i)) else {
                continue;
            };
            let bytes = match p.encoding {
                Encoding::Png => png,
                jpeg => jpeg.write(&store::decoded(&png)?)?,
            };
            let path = numbered(&p.path, files.len());
            files.push((i, path, bytes));
        }
        let mut saved = Vec::new();
        for (i, path, bytes) in files {
            write_atomic(&path, &bytes).map_err(|e| {
                CommandError::internal(format!("could not write {}: {e}", path.display()))
            })?;
            saved.push(SavedView {
                view: i,
                name: manifest.views[i].name.clone(),
                path,
                bytes: bytes.len() as u64,
                sha256: sha256_hex(&bytes),
            });
        }
        Ok(Saved {
            render: p.render,
            revision: manifest.revision,
            files: saved,
        })
    }
}

/// The file of the picture `n`, from 0, of several at `file`.
pub(crate) fn numbered(file: &Path, n: usize) -> PathBuf {
    if n == 0 {
        return file.to_owned();
    }
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let extension = file.extension().unwrap_or_default().to_string_lossy();
    file.with_file_name(format!("{stem}-{}.{extension}", n + 1))
}
