//! What a row of an update looks like before and after it, and on the board: pictures of
//! `inspection.render` from one camera, drawn on their own thread when the section is
//! opened.

use egui::{Context, TextureHandle, TextureOptions, Ui};
use reda_engine::capture::store;
use reda_engine::model::Uuid;
use reda_engine::render::Image;
use reda_engine::schematic::Aspect;
use serde_json::{Value, json};

use crate::background::{Background, waker};
use crate::settings::layout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets;

/// The size of a picture in pixels, and how wide it is shown.
const PIXELS: [u32; 2] = [560, 400];
const SHOWN: f32 = 270.0;

/// The sides in the order they are drawn: the first gives the camera of the others.
const SIDES: [&str; 3] = ["before", "after", "board"];

/// What the pictures are of: a Component or a Footprint on the board alone, the aspects it
/// takes, and the preview they belong to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Of {
    pub of: Uuid,
    pub aspects: Vec<Aspect>,
    /// Another Part in its place instead, and which of its Footprints.
    pub part: Option<(Uuid, Option<Uuid>)>,
    pub preview_hash: String,
    /// Whether it has a Component, so the board waits for Sync.
    pub linked: bool,
}

/// A side as drawn: its picture and the digest of it, or why there is none.
type Drawn = Result<(TextureHandle, String), String>;

/// The pictures of the row that is shown.
#[derive(Default)]
pub struct Pictures {
    of: Option<Of>,
    drawn: Vec<Drawn>,
    /// The camera of the first picture.
    camera: Option<Value>,
    running: Option<Background>,
}

impl std::fmt::Debug for Pictures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pictures").field("of", &self.of).finish()
    }
}

impl Pictures {
    /// The section with the pictures of `of`, open from the start when they are there to be
    /// `compared`.
    pub fn show(&mut self, ui: &mut Ui, shell: &mut Shell, of: Of, compared: bool) {
        widgets::section(tr!("library-update-section-pictures"))
            .id_salt(("library-update-pictures", of.of, compared))
            .default_open(compared)
            .show(ui, |ui| {
                if self.of.as_ref() != Some(&of) {
                    // One that still runs is dropped with the rest, which stops it.
                    *self = Pictures {
                        of: Some(of.clone()),
                        ..Pictures::default()
                    };
                }
                self.go_on(ui.ctx(), shell, &of);
                self.draw(ui);
            });
    }

    /// Whether every picture is there.
    pub fn is_done(&self) -> bool {
        self.of.is_some() && self.running.is_none() && self.drawn.len() == self.wanted()
    }

    fn wanted(&self) -> usize {
        match self.of.as_ref().is_some_and(|of| of.linked) {
            true => SIDES.len(),
            false => SIDES.len() - 1,
        }
    }

    /// Takes the picture that is done, and starts the next.
    fn go_on(&mut self, ctx: &Context, shell: &mut Shell, of: &Of) {
        if let Some(run) = self.running.take_if(|run| run.is_finished()) {
            let done = run.wait(shell);
            let side = self.drawn.len();
            let drawn = done.map_err(|e| e.message).and_then(|out| {
                let handle = out["render"].as_str().unwrap_or_default();
                let dirs = shell.engine().user_dirs();
                let (manifest, pictures) = store::find(dirs, handle).map_err(|e| e.message)?;
                let first = pictures.into_iter().next().flatten();
                let image = Image::from_png(&first.ok_or("it has no picture")?)?;
                let size = [image.width as usize, image.height as usize];
                let image = egui::ColorImage::from_rgba_unmultiplied(size, &image.rgba);
                let name = format!("library-update-{}", SIDES[side]);
                let texture = ctx.load_texture(name, image, TextureOptions::LINEAR);
                if self.camera.is_none() {
                    self.camera = Some(out["views"][0]["camera"].clone());
                }
                let digest = manifest.views.first().and_then(|v| v.sha256.clone());
                Ok((texture, digest.unwrap_or_default()))
            });
            self.drawn.push(drawn);
        }
        if self.running.is_some() || self.drawn.len() >= self.wanted() {
            return;
        }
        let view = self.camera.clone().unwrap_or_else(|| json!("isometric"));
        let mut target = json!({
            "kind": "update", "of": of.of, "side": SIDES[self.drawn.len()],
            "aspects": of.aspects,
        });
        if let Some((part, footprint)) = of.part {
            target["part"] = json!(part);
            target["footprint"] = json!(footprint);
        }
        let params = json!({
            "target": target,
            "views": [view], "width": PIXELS[0], "height": PIXELS[1],
        });
        match Background::start(shell, "inspection.render", params, Some(waker(ctx))) {
            Ok(run) => self.running = Some(run),
            Err(e) => {
                self.drawn.push(Err(e.message));
                ctx.request_repaint();
            }
        }
    }

    fn draw(&self, ui: &mut Ui) {
        let t = ui.tokens();
        let digest = |side: usize| match self.drawn.get(side) {
            Some(Ok((_, digest))) => Some(digest),
            _ => None,
        };
        let titles = [
            tr!("library-update-picture-before"),
            tr!("library-update-picture-after"),
            tr!("library-update-picture-board"),
        ];
        ui.horizontal_wrapped(|ui| {
            for (side, drawn) in self.drawn.iter().enumerate() {
                // The board is said only when it isn't as the sheet has it, or isn't there.
                if side == 2 && (drawn.is_err() || digest(2) == digest(0)) {
                    continue;
                }
                ui.vertical(|ui| {
                    ui.set_width(t.size.of(SHOWN));
                    ui.label(t.ty.body.rich(&titles[side]).color(t.color.text.muted));
                    match drawn {
                        Ok((texture, _)) => {
                            ui.add(
                                egui::Image::new(texture)
                                    .max_width(t.size.of(SHOWN))
                                    .alt_text(titles[side].clone()),
                            );
                        }
                        Err(why) => {
                            layout::warning(
                                ui,
                                tr!("library-update-no-picture", why = why.as_str()),
                            );
                        }
                    }
                });
            }
        });
        if !self.is_done() {
            layout::muted(ui, tr!("library-update-drawing"));
        }
        if digest(1).is_some() && digest(1) == digest(0) {
            layout::muted(ui, tr!("library-update-same-picture"));
        }
    }
}
