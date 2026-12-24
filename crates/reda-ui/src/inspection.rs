//! Looking at a design without opening it:
//! its files, which REDA releases open it and what is in the way, and the images that were
//! saved with it.
//!
//! A Project that can't be opened, because a newer REDA saved it or a file is damaged,
//! offers it as Inspect Only. File › Check Compatibility… shows the same of the open
//! Project, or of a file the user picks. Nothing here writes, and nothing leads to an
//! editor.

use std::path::{Path, PathBuf};

use egui::{ColorImage, Context, Id, TextureHandle, TextureOptions, Ui};
use reda_engine::command::{
    Command, CommandError, Context as CommandContext, Kind, Meta, Registry,
};
use reda_engine::format::UNREADABLE;
use reda_engine::fs::display_path;
use reda_engine::render::gpu::Image;
use reda_engine::upgrade::inspect::{Compatibility, FileState, SavedPreview, TargetKind, Verdict};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::bars::commands::{Done, Request, request};
use crate::settings::layout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::widgets::{self, Column};
use crate::{modal, tr};

/// Opens the dialog.
pub const COMMAND: &str = "app.inspection.open";

/// The width of the dialog, in points, and the most its content takes before it scrolls.
const WIDTH: f32 = 860.0;
const HEIGHT: f32 = 480.0;
/// The most a preview takes, in points.
const PREVIEW: [f32; 2] = [640.0, 320.0];
/// The most rows shown of each list; the rest are counted.
const ROWS: usize = 200;
/// A preview larger than this, in bytes or in pixels, isn't loaded.
const MOST_BYTES: u64 = 64 << 20;
const MOST_PIXELS: u64 = 64 << 20;
/// The most pixels along a side of the texture a preview is shown from.
const TEXTURE: u32 = 1600;

pub(crate) fn register(registry: &mut Registry) {
    registry.add(OpenInspection);
}

struct OpenInspection;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenInspectionParams {
    /// A Project's folder or `.reda` file, a Library's folder, or one REDA file. Left out,
    /// the open Project; with none open, the user picks a file.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for OpenInspection {
    const META: Meta = Meta {
        id: COMMAND,
        title: "Check Compatibility…",
        description: "Opens a read-only window on the files of a design: which REDA releases \
                      open it, what is in the way, and the images saved with it. \
                      migration.compatibility returns the same facts without a window.",
        category: "app",
        icon: "find",
        kind: Kind::View,
    };
    type Params = OpenInspectionParams;
    type Output = Done;

    fn run(
        &self,
        cx: &mut CommandContext<'_>,
        p: OpenInspectionParams,
    ) -> Result<Done, CommandError> {
        request(cx, Request::Inspect(p.path))?;
        Ok(Done {})
    }
}

/// A Project that couldn't be opened, while the user is asked what to do.
#[derive(Clone, Debug, PartialEq)]
pub struct Unopened {
    pub path: PathBuf,
    /// Why, as `project.open` says it.
    pub why: String,
}

impl Unopened {
    /// What `error`, from opening `path`, leaves to offer: something when a file of the
    /// Project can't be read.
    pub(crate) fn from_error(path: &Path, error: &CommandError) -> Option<Unopened> {
        (error.details.as_ref()?["reason"] == UNREADABLE && path.exists()).then(|| Unopened {
            path: path.to_owned(),
            why: error.message.clone(),
        })
    }
}

/// The dialog, while it is open.
pub struct Inspection {
    /// `None` for the open Project.
    path: Option<PathBuf>,
    found: Result<Compatibility, String>,
    /// Which saved preview is shown.
    shown: usize,
    /// Its picture, or why it can't be shown; `None` until it is first drawn.
    picture: Option<Result<TextureHandle, String>>,
}

impl Inspection {
    pub fn found(&self) -> Result<&Compatibility, &str> {
        self.found.as_ref().map_err(String::as_str)
    }
}

impl Shell {
    /// The Project that couldn't be opened and may be inspected.
    pub fn unopened(&self) -> Option<&Unopened> {
        self.unopened.as_ref()
    }

    pub fn inspection(&self) -> Option<&Inspection> {
        self.inspection.as_ref()
    }

    /// Opens the dialog on `path`, or on the open Project.
    pub fn inspect(&mut self, path: Option<PathBuf>) {
        self.unopened = None;
        // What is asked for most: whether someone with the release before can open it.
        let releases = reda_engine::upgrade::inspect::releases();
        let target = releases.iter().rev().nth(1).copied().unwrap_or_default();
        let found = self.look(path.as_deref(), target);
        self.inspection = Some(Inspection {
            path,
            found,
            shown: 0,
            picture: None,
        });
    }

    fn look(&mut self, path: Option<&Path>, target: &str) -> Result<Compatibility, String> {
        let mut params = json!({ "target_release": target });
        if let Some(path) = path {
            params["path"] = json!(path);
        }
        let out =
            (self.engine_mut().run("migration.compatibility", params)).map_err(|e| e.message)?;
        serde_json::from_value(out).map_err(|e| e.to_string())
    }
}

/// Draws the question about a Project that couldn't be opened, and the dialog.
pub(crate) fn show(ctx: &Context, shell: &mut Shell) {
    ask(ctx, shell);
    let Some(mut open) = shell.inspection.take() else {
        return;
    };
    let mut target = None;
    let mut close = false;
    let dialog = modal::Dialog::new(Id::NULL.with("inspection"), tr!("inspection-title"))
        .width(WIDTH)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .max_height(ui.tokens().size.of(HEIGHT))
                .auto_shrink([false, true])
                .show(ui, |ui| match &open.found {
                    Ok(found) => {
                        target = content(ui, found);
                        previews(ui, found, &mut open.shown, &mut open.picture);
                    }
                    Err(why) => {
                        layout::error(ui, why);
                    }
                });
            modal::buttons(ui, |ui| {
                let button = ui.add(widgets::button(tr!("inspection-close")));
                modal::focus_on_open(&button);
                close = button.clicked();
            });
        });
    if close || dialog.should_close() {
        return;
    }
    if let Some(target) = target {
        open.found = shell.look(open.path.as_deref(), &target);
        ctx.request_repaint();
    }
    shell.inspection = Some(open);
}

/// The question a Project that can't be opened asks.
fn ask(ctx: &Context, shell: &mut Shell) {
    let Some(unopened) = shell.unopened.clone() else {
        return;
    };
    let mut inspect = false;
    let mut cancel = false;
    let dialog = modal::Dialog::new(Id::NULL.with("unopened"), tr!("unopened-title"))
        .width(560.0)
        .show(ctx, |ui| {
            layout::text(ui, &unopened.why);
            ui.add_space(ui.tokens().space.stack);
            layout::muted(ui, tr!("unopened-note"));
            modal::buttons(ui, |ui| {
                let button = ui.add(widgets::button(tr!("unopened-inspect")).primary());
                modal::focus_on_open(&button);
                inspect = button.clicked();
                cancel = ui.add(widgets::button(tr!("unopened-cancel"))).clicked();
            });
        });
    if inspect {
        shell.inspect(Some(unopened.path));
    } else if cancel || dialog.should_close() {
        shell.unopened = None;
    }
}

fn state(state: FileState) -> String {
    match state {
        FileState::Readable => tr!("inspection-state-readable"),
        FileState::Unsupported => tr!("inspection-state-unsupported"),
        FileState::Missing => tr!("inspection-state-missing"),
        FileState::Corrupt => tr!("inspection-state-corrupt"),
        FileState::Unchecked => tr!("inspection-state-unchecked"),
    }
}

/// Everything but the previews. Returns the release picked, when another one is.
fn content(ui: &mut Ui, found: &Compatibility) -> Option<String> {
    let t = ui.tokens();
    let of = &found.inventory;
    layout::muted(ui, display_path(&of.path));
    ui.add_space(t.space.stack);
    if of.opens {
        layout::text(ui, tr!("inspection-opens-here"));
    } else {
        layout::error(ui, tr!("inspection-unopened-here"));
    }
    if let Some(problem) = &of.problem {
        layout::text(ui, problem);
    }
    if of.interrupted_save {
        layout::warning(ui, tr!("inspection-interrupted"));
    }
    if let Some(release) = &of.minimum_reda {
        layout::text(ui, tr!("inspection-minimum", release = release.as_str()));
    }
    if of.opens
        && of.kind == TargetKind::Project
        && of.minimum_reda.as_ref() != Some(&found.saved_by_this_reda)
    {
        let release = found.saved_by_this_reda.as_str();
        layout::muted(ui, tr!("inspection-after-saving", release = release));
    }

    ui.add_space(t.space.section);
    let picked = target(ui, found);
    match found.verdict {
        Verdict::Opens => layout::text(ui, tr!("inspection-verdict-opens")),
        Verdict::Blocked => layout::warning(ui, tr!("inspection-verdict-blocked")),
        Verdict::Unknown => layout::warning(ui, tr!("inspection-verdict-unknown")),
    };
    if !found.blockers.is_empty() {
        widgets::table("inspection-blockers")
            .columns([Column::fixed(t.size.of(220.0)), Column::fill()])
            .show(ui, |table| {
                table.header(|h| {
                    h.text(tr!("inspection-file"));
                    h.text(tr!("inspection-why"));
                });
                for blocker in found.blockers.iter().take(ROWS) {
                    table.row_with(widgets::RowLook::default(), |row| {
                        row.text(&blocker.path);
                        row.text(&blocker.why);
                    });
                }
            });
        rest(ui, found.blockers.len());
    }
    for other in &found.alternatives {
        layout::text(
            ui,
            tr!(
                "inspection-alternative",
                format = other.format.as_str(),
                keeps = other.keeps.as_str(),
                loses = other.loses.as_str()
            ),
        );
    }

    ui.add_space(t.space.section);
    layout::group(ui, &tr!("inspection-files"));
    widgets::table("inspection-files")
        .columns([
            Column::fixed(t.size.of(220.0)),
            Column::fixed(t.size.of(100.0)),
            Column::fixed(t.size.of(70.0)).number(),
            Column::fill(),
        ])
        .show(ui, |table| {
            table.header(|h| {
                h.text(tr!("inspection-file"));
                h.text(tr!("inspection-state"));
                h.text(tr!("inspection-format"));
                h.text(tr!("inspection-why"));
            });
            for file in of.files.iter().take(ROWS) {
                table.row_with(widgets::RowLook::default(), |row| {
                    row.text(&file.path);
                    row.text(state(file.state));
                    row.text(file.format.map(|n| n.to_string()).unwrap_or_default());
                    let why = match (&file.problem, file.listed) {
                        (Some(why), _) => match &file.field {
                            Some(field) => format!("{field}: {why}"),
                            None => why.clone(),
                        },
                        (None, Some(false)) => tr!("inspection-unlisted"),
                        (None, _) => String::new(),
                    };
                    row.text(why);
                });
            }
        });
    rest(ui, of.files.len());
    picked
}

/// Says how many rows aren't shown of a list of `len`.
fn rest(ui: &mut Ui, len: usize) {
    if len > ROWS {
        layout::muted(ui, tr!("inspection-more", count = len - ROWS));
    }
}

/// The choice of the release to check against.
fn target(ui: &mut Ui, found: &Compatibility) -> Option<String> {
    let mut picked = None;
    ui.horizontal(|ui| {
        let name = ui.add(widgets::form_name(tr!("inspection-target")));
        let current = &found.target_release;
        widgets::dropdown("inspection-target", current)
            .show(ui, |ui| {
                for release in found.known_releases.iter().rev() {
                    let on = release == current;
                    if ui.add(widgets::choice(on, release)).clicked() && !on {
                        picked = Some(release.clone());
                    }
                }
            })
            .response
            .labelled_by(name.id);
    });
    picked
}

/// The images saved with the design, one at a time.
fn previews(
    ui: &mut Ui,
    found: &Compatibility,
    shown: &mut usize,
    picture: &mut Option<Result<TextureHandle, String>>,
) {
    let of = &found.inventory;
    let Some(now) = of.saved_previews.get(*shown) else {
        return;
    };
    let t = ui.tokens();
    ui.add_space(t.space.section);
    layout::group(ui, &tr!("inspection-previews"));
    layout::muted(ui, tr!("inspection-previews-note"));
    ui.horizontal(|ui| {
        let name = ui.add(widgets::form_name(tr!("inspection-preview")));
        widgets::dropdown("inspection-preview", &now.path)
            .show(ui, |ui| {
                for (i, preview) in of.saved_previews.iter().enumerate() {
                    if ui
                        .add(widgets::choice(i == *shown, &preview.path))
                        .clicked()
                    {
                        *shown = i;
                        *picture = None;
                    }
                }
            })
            .response
            .labelled_by(name.id);
    });
    if let Some(time) = &now.modified {
        layout::muted(ui, tr!("inspection-preview-saved", time = time.as_str()));
    }
    let folder = of.path.parent().unwrap_or(Path::new(""));
    let drawn = picture.get_or_insert_with(|| {
        load(folder, &of.saved_previews[*shown])
            .map(|image| ui.load_texture("inspection-preview", image, TextureOptions::LINEAR))
    });
    match drawn {
        Ok(texture) => {
            let most = egui::vec2(t.size.of(PREVIEW[0]), t.size.of(PREVIEW[1]));
            ui.add(
                egui::Image::new(&*texture)
                    .max_size(most)
                    .alt_text(tr!("inspection-preview")),
            );
        }
        Err(why) => {
            layout::warning(ui, tr!("inspection-preview-failed", error = why.as_str()));
        }
    }
}

/// Reads a preview, made small enough for a texture.
fn load(folder: &Path, preview: &SavedPreview) -> Result<ColorImage, String> {
    let pixels = u64::from(preview.width) * u64::from(preview.height);
    if preview.bytes > MOST_BYTES || pixels > MOST_PIXELS {
        return Err(tr!("inspection-preview-large"));
    }
    let bytes = std::fs::read(folder.join(&preview.path)).map_err(|e| e.to_string())?;
    let image = Image::from_png_up_to(&bytes, MOST_PIXELS)?;
    Ok(shrunk(
        &image.ok_or_else(|| tr!("inspection-preview-large"))?,
    ))
}

/// `image` for a texture, smaller when it is larger than one needs to be.
pub(crate) fn shrunk(image: &Image) -> ColorImage {
    let small = image.thumbnail(TEXTURE);
    let size = [small.width as usize, small.height as usize];
    ColorImage::from_rgba_unmultiplied(size, &small.rgba)
}
