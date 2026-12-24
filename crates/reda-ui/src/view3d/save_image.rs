//! Save image… in the 3D view menu:
//! `view.3d.save_image` draws what a board's canvas shows in 3D into a PNG through the
//! Board Image renderer: the camera angles, the projection, the Show set and the exact
//! framing (centre and zoom) in use, without the selection's highlight. `document.render`
//! frames only the board or some objects, so this is a Command of its own.
//!
//! Each frame the canvas notes what it shows in the engine's view state
//! ([`OnScreen`], in [`View3dState::on_screen`](super::View3dState)), so the Command sees
//! the camera from any front end. Called with no `path`, as the menu does, it opens
//! [`SaveImageDialog`]: the size in pixels (2048 by default), the background (theme or
//! transparent), then where to save. The dialog's run is detached from the window
//! ([`super::saving`]).

use std::any::Any;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Id, Role, WidgetInfo};
use reda_engine::board_image::{self, Framed};
use reda_engine::command::{Command, CommandError, Context, Kind, Meta, Need, Registry};
use reda_engine::model::{RenderBackground, Uuid};
use reda_engine::preferences;
use reda_engine::render::{
    Antialiasing, QualityFallback, RenderProjection, RenderedCamera, Rgba, Shadows,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Orbit, Projection, View3dState};
use crate::command_dialog::{Dialogs, Outcome, ParamsDialog};
use crate::dialogs::{FileDialogs, Pick};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::{tr, widgets};

/// The Command Save image… runs.
pub const COMMAND: &str = "view.3d.save_image";

/// The longer side an image is saved at unless asked otherwise.
pub const DEFAULT_SIZE: u32 = 2048;

/// The largest side an image may have, as `document.render` takes it.
const MAX_SIZE: u32 = 8192;

/// What a board's canvas showed in 3D when it last drew.
#[derive(Clone, Debug)]
pub struct OnScreen {
    pub orbit: Orbit,
    /// The canvas's size in points, which the camera's zoom is in.
    pub points: [f64; 2],
    /// The 3D Scene drawn, before the Show set; `None` until the first build lands.
    pub scene: Option<Arc<reda_3d::Scene>>,
    /// The canvas background behind the board.
    pub background: Rgba,
}

/// What `on_screen` shows, Show set `show` applied and nothing highlighted, framed for an
/// image whose longer side is `size` pixels in the canvas's shape: the same centre, turn,
/// tilt, projection and zoom, scaled from points to pixels. `None` before the Scene is
/// built.
pub fn frame(
    on_screen: &OnScreen,
    show: &reda_3d::Show,
    size: u32,
    transparent: bool,
) -> Option<Framed> {
    let scene = on_screen.scene.as_deref()?;
    let [w, h] = on_screen.points.map(|v| v.max(1e-6));
    let long = f64::from(size.max(1));
    let short = |a: f64, b: f64| ((long * a / b).round() as u32).max(1);
    let (width, height) = if w >= h {
        (size, short(h, w))
    } else {
        (short(w, h), size)
    };
    let mut camera = on_screen.orbit.camera();
    // The canvas's millimetres across, spread over the image's pixels.
    camera.mm_per_unit = on_screen.orbit.mm_per_point * w / f64::from(width);
    Some(Framed {
        scene: scene.styled(show, &BTreeSet::new()),
        camera,
        width,
        height,
        background: if transparent {
            Rgba([0, 0, 0, 0])
        } else {
            on_screen.background
        },
        lighting: Default::default(),
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveImageParams {
    /// The board; the active Document when left out.
    #[serde(default)]
    document: Option<Uuid>,
    /// Where to write the PNG. A relative path is taken from the Project folder.
    path: PathBuf,
    /// The image's longer side in pixels, 1 to 8192; 2048 by default. The other side
    /// keeps the canvas's shape.
    #[serde(default = "default_size")]
    size: u32,
    /// `theme` (the default: the canvas background) or `transparent`.
    #[serde(default)]
    background: RenderBackground,
}

fn default_size() -> u32 {
    DEFAULT_SIZE
}

/// The image saved.
#[derive(Serialize, JsonSchema)]
pub struct SaveImageResult {
    document: Uuid,
    /// The file written.
    path: PathBuf,
    width: u32,
    height: u32,
    /// The on-screen camera the image was drawn from, as `document.render` takes it.
    camera: RenderedCamera,
    /// How its edges were smoothed, and the shadows it was drawn with.
    antialiasing: Antialiasing,
    shadows: Shadows,
    /// Each quality setting this GPU can't draw as the Preferences ask, with what was drawn
    /// instead.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    fallbacks: Vec<QualityFallback>,
}

struct SaveImage;

impl Command for SaveImage {
    const META: Meta = Meta {
        id: COMMAND,
        title: "Save Image",
        description: "Saves what a board's canvas shows in 3D as a PNG, drawn as \
                      `document.render` in 3D draws: the on-screen camera angles, projection, \
                      Show set, framing (centre and zoom) and quality at rest, even while the \
                      view moves, without the selection's highlight. A quality level this \
                      GPU can't draw falls back as on screen and is listed in `fallbacks`. \
                      The image's longer side is `size` pixels and it keeps the canvas's \
                      shape. Needs a GPU or software renderer (`unavailable`, \
                      `details.cause: no_renderer`, without one) that can draw it whole \
                      within the 3D memory Preferences (`unavailable` with the cause and \
                      limits otherwise); no file is written then.",
        category: "view",
        icon: "view_3d",
        kind: Kind::View,
    };
    type Params = SaveImageParams;
    type Output = SaveImageResult;

    /// It writes a file, unlike other view Commands.
    fn needs(&self, params: &Value) -> Vec<Need> {
        Need::writes(params, &["path"])
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: SaveImageParams,
    ) -> Result<SaveImageResult, CommandError> {
        if !(1..=MAX_SIZE).contains(&p.size) {
            return Err(CommandError::invalid_params(
                "/size",
                format!("size must be 1 to {MAX_SIZE} pixels"),
            ));
        }
        let document = super::commands::board_in_3d(cx, p.document)?;
        if cx.project()?.pcb_document(document).is_none() {
            return Err(CommandError::unavailable(
                "only a board's 3D view saves an image",
            ));
        }
        let state = cx.view::<View3dState>()?;
        let path = p.path.clone();
        let show = state.show.get(&document).copied().unwrap_or_default();
        let on_screen = state.on_screen.get(&document);
        let pending = (on_screen.and_then(|on| on.scene.as_ref())).map_or(0, |s| s.pending);
        if pending > 0 {
            return Err(CommandError::unavailable(format!(
                "{pending} Models of the board are still loading: try again"
            )));
        }
        let framed = on_screen
            .and_then(|on| {
                frame(
                    on,
                    &show,
                    p.size,
                    p.background == RenderBackground::Transparent,
                )
            })
            .ok_or_else(|| {
                CommandError::unavailable("the board's 3D view has not drawn yet: try again")
            })?;
        cx.check_cancelled()?;
        let asked = preferences::current(cx.user_dirs()).pcb.view3d.quality();
        let (quality, fallbacks) = board_image::nearest_quality(asked)?;
        let png = board_image::draw(&framed, &board_image::memory_limits(cx), quality)?;
        let failed = |e: std::io::Error| {
            CommandError::internal(format!("could not write {}: {e}", path.display()))
        };
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(failed)?;
        }
        reda_engine::fs::write_atomic(&path, &png).map_err(failed)?;
        let turn = framed.camera.turn;
        Ok(SaveImageResult {
            document,
            path,
            width: framed.width,
            height: framed.height,
            camera: RenderedCamera {
                face: None,
                azimuth: turn.azimuth(),
                elevation: turn.elevation(),
                projection: match framed.camera.projection {
                    Projection::Orthographic => RenderProjection::Orthographic,
                    Projection::Perspective => RenderProjection::Perspective,
                },
            },
            antialiasing: quality.antialiasing,
            shadows: quality.shadows,
            fallbacks,
        })
    }
}

pub(super) fn register(registry: &mut Registry) {
    registry.add(SaveImage);
}

/// Gives `view.3d.save_image` its dialog.
pub fn register_dialog(dialogs: &mut Dialogs) {
    dialogs.register(COMMAND, |shell, params| {
        Box::new(SaveImageDialog::new(shell, &params))
    });
}

/// The Save image… dialog's state.
pub struct SaveImageDialog {
    files: FileDialogs,
    /// The board, as the menu gave it.
    document: Option<Uuid>,
    /// The longer side in pixels, as typed.
    pub size: String,
    pub background: RenderBackground,
    /// The file name the save picker suggests.
    file_name: String,
    /// Where to save, once picked (or given, for tests): Save runs at once.
    save_to: Option<PathBuf>,
    /// Waiting for the save picker.
    picking: bool,
    error: Option<String>,
}

impl SaveImageDialog {
    /// The dialog for a call with `given` params: 2048 pixels on the theme's background
    /// unless given.
    pub fn new(shell: &Shell, given: &Value) -> SaveImageDialog {
        let document = given["document"].as_str().and_then(|d| d.parse().ok());
        let board = document
            .or_else(|| shell.active_document().map(|d| d.document))
            .and_then(|d| shell.document_tab(d))
            .map_or_else(|| "board".to_owned(), |t| t.title.clone());
        SaveImageDialog {
            files: FileDialogs::default(),
            document,
            size: given["size"]
                .as_u64()
                .map_or(DEFAULT_SIZE.to_string(), |s| s.to_string()),
            background: serde_json::from_value(given["background"].clone()).unwrap_or_default(),
            file_name: format!("{board}.png"),
            save_to: None,
            picking: false,
            error: None,
        }
    }

    /// The dialog for `document` with where to save already chosen, so Save runs at
    /// once: what the save picker leads to, and the seam tests use.
    pub fn saving_to(shell: &Shell, document: Uuid, path: &Path) -> SaveImageDialog {
        let mut dialog = SaveImageDialog::new(shell, &json!({"document": document}));
        dialog.save_to = Some(path.to_path_buf());
        dialog
    }

    /// The params Save runs `view.3d.save_image` with, writing to `path`, or why the
    /// size is not one.
    pub fn params(&self, path: &Path) -> Result<Value, String> {
        let size = (self.size.trim().parse::<u32>().ok())
            .filter(|s| (1..=MAX_SIZE).contains(s))
            .ok_or_else(|| tr!("save-image-bad-size"))?;
        let mut params = json!({"path": path, "size": size, "background": self.background});
        if let Some(document) = self.document {
            params["document"] = json!(document);
        }
        Ok(params)
    }

    fn run(&mut self, path: &Path) -> Outcome {
        match self.params(path) {
            Ok(params) => Outcome::Run(params),
            Err(why) => {
                self.error = Some(why);
                Outcome::Open
            }
        }
    }
}

impl ParamsDialog for SaveImageDialog {
    fn command(&self) -> &str {
        COMMAND
    }

    fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> Outcome {
        if self.picking {
            match self.files.poll() {
                Some((Pick::SaveImage, path)) => {
                    self.picking = false;
                    return self.run(&path);
                }
                _ if self.files.busy() => return Outcome::Open,
                // The picker closed with no file: back to the dialog.
                _ => self.picking = false,
            }
        }
        let mut outcome = Outcome::Open;
        // What the window's GPU lacks, said before saving: the image falls back alike.
        let asked = shell.preferences().pcb.view3d.quality();
        let (_, fallbacks) = preferences::window_support().resolve(asked);
        let modal = crate::modal::Dialog::new(Id::NULL.with("save-image"), tr!("save-image-title"))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let label = tr!("save-image-size");
                    ui.add(widgets::form_name(&label));
                    let field = widgets::text_field(&mut self.size).width(80.0);
                    ui.add(field)
                        .widget_info(|| WidgetInfo::labeled(Role::TextInput, true, label.clone()));
                    ui.label(tr!("save-image-pixels"));
                });
                ui.horizontal(|ui| {
                    ui.add(widgets::form_name(tr!("save-image-background")));
                    for (option, text) in [
                        (RenderBackground::Theme, tr!("save-image-background-theme")),
                        (
                            RenderBackground::Transparent,
                            tr!("save-image-background-transparent"),
                        ),
                    ] {
                        if ui
                            .add(widgets::radio(self.background == option, text))
                            .clicked()
                        {
                            self.background = option;
                        }
                    }
                });
                for fallback in &fallbacks {
                    let line = super::gpu_notice::fallback(fallback);
                    crate::settings::layout::caption_warning(ui, 0.0, line);
                }
                ui.add_space(ui.tokens().space.stack);
                if let Some(error) = &self.error {
                    crate::settings::layout::error(ui, error);
                }
                crate::modal::buttons(ui, |ui| {
                    let save = ui.add(widgets::button(tr!("save-image-run")).primary());
                    if save.clicked() {
                        match self.save_to.clone() {
                            Some(path) => outcome = self.run(&path),
                            None => {
                                self.files
                                    .start_save(ctx, Pick::SaveImage, self.file_name.clone());
                                self.picking = true;
                            }
                        }
                    }
                    if ui.add(widgets::button(tr!("dialog-cancel"))).clicked() {
                        outcome = Outcome::Cancel;
                    }
                });
            });
        if modal.should_close() && outcome == Outcome::Open && !self.picking {
            outcome = Outcome::Cancel;
        }
        outcome
    }

    fn failed(&mut self, error: &CommandError) {
        self.error = Some(error.message.clone());
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
