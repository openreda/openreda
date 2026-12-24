//! The Model Package window: one of REDA's own Models, read from its folder and shown
//! without changing anything. It draws the
//! Model in 3D, beside a STEP Model to compare it with when one is given, and lists its
//! regions, its exact size and what the check found.
//!
//! `model.package.preview` opens it. The files are read and meshed on a thread. Reload
//! reads them again; while the folder doesn't hold a valid package, the last valid one
//! stays, and the window says so ([`reda_engine::package::Latest`]).

mod photos;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::{Context, Id, Rect, Role, Sense, Ui, WidgetInfo, vec2};
use reda_3d::{MeshCache, Model, NativeModel, PrintText, Proofs, Scene, Show};
use reda_engine::capture::view::UsedCamera;
use reda_engine::command::{
    Command, CommandError, Context as CommandContext, Kind, Meta, Registry,
};
use reda_engine::model::Uuid;
use reda_engine::model::geom::Nm;
use reda_engine::package::records::Scope;
use reda_engine::package::{Bounds, Issue, Latest, Package, Reading};
use reda_engine::render::LetterFont;
use reda_engine::resolve::{Of, PartLook, Tools, library_font, library_of, looks};
use reda_engine::schematic::natural_cmp;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::background::{Background, waker};
use crate::bars::commands::{Done, Request, request};
use crate::canvas::{BoardFrame, BoardStatus, paint_board, pixel_size};
use crate::command_dialog::{Dialogs, Outcome, ParamsDialog};
use crate::dialogs::{FileDialogs, Pick};
use crate::settings::layout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::view3d::{Orbit, Scene3dHandle, THREE_QUARTER, arrival_projection, gesture};
use crate::wheel::WheelState;
use crate::widgets::{self, Tooltip as _};

/// Opens the window.
pub const COMMAND: &str = "model.package.preview";

/// How wide the window opens, and how wide its lists are.
const WIDTH: f32 = 880.0;
const LISTS: f32 = 300.0;
/// The least width of the 3D view.
const VIEW_LEAST: f32 = 300.0;
/// The height of the 3D view.
const VIEW: f32 = 420.0;
/// The most issues listed; the rest are counted.
const ISSUES: usize = 50;

pub(crate) fn register(registry: &mut Registry) {
    registry.add(PreviewPackage);
}

struct PreviewPackage;

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewPackageParams {
    /// The Model's folder: the one that holds its `package.json`.
    path: PathBuf,
    /// A STEP Model (`.step`, `.stp` or `.stpz`) to show beside it.
    #[serde(default)]
    step: Option<PathBuf>,
    /// The Part to show it as, by its UUID or MPN: one of a family that uses this shape, in
    /// the Library the folder is in. It has the print and finishes that `library.resolve`
    /// checks. Left out, the first one, unless `print` is given.
    #[serde(default)]
    part: Option<String>,
    /// Texts to print on it, instead of a Part's.
    #[serde(default)]
    print: Vec<PreviewPrint>,
    /// A Part draft whose photos to lay over it.
    #[serde(default)]
    draft: Option<Uuid>,
}

/// One text to try on the Model.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewPrint {
    /// The `role` of the layout it goes in.
    role: String,
    /// One line of text. Empty for a deliberate blank.
    text: String,
    /// A font of the Library the folder is in, by UUID. Left out, REDA's own Inter Medium.
    #[serde(default)]
    font: Option<Uuid>,
    /// The ink: a material of the package. Off-white when left out.
    #[serde(default)]
    material: Option<Uuid>,
    /// What is added between letters, in thousandths of the letter height, 0 to 1000.
    #[serde(default)]
    #[schemars(range(min = 0, max = 1000))]
    spacing: u16,
}

impl Command for PreviewPackage {
    const META: Meta = Meta {
        id: COMMAND,
        title: "Preview Model Package…",
        description: "Opens a read-only window on one of REDA's own Models: the 3D view, \
                      its surface regions, its exact size and what the check found, with a \
                      STEP Model beside it when one is given. In a Library it shows the \
                      Parts that use the shape, each with its own print and finishes. \
                      model.package.check returns the same facts without a window.",
        category: "library",
        icon: "footprint_edit",
        kind: Kind::View,
    };
    type Params = PreviewPackageParams;
    type Output = Done;

    fn run(
        &self,
        cx: &mut CommandContext<'_>,
        p: PreviewPackageParams,
    ) -> Result<Done, CommandError> {
        if !p.path.is_dir() {
            return Err(CommandError::not_found(format!(
                "there is no folder {}",
                p.path.display()
            )));
        }
        if let Some(step) = p.step.as_ref().filter(|s| !s.is_file()) {
            return Err(CommandError::not_found(format!(
                "there is no file {}",
                step.display()
            )));
        }
        if p.part.is_some() && !p.print.is_empty() {
            return Err(CommandError::invalid_params(
                "/print",
                "a Part has its own print; give either `part` or `print`",
            ));
        }
        if let Some(i) = p.print.iter().position(|t| t.spacing > 1000) {
            return Err(CommandError::invalid_params(
                &format!("/print/{i}/spacing"),
                "it is not between 0 and 1000 thousandths",
            ));
        }
        request(cx, Request::ModelPackage(Box::new(p)))?;
        Ok(Done {})
    }
}

/// Gives the Command a folder picker when it is run without a `path`.
pub(crate) fn register_dialog(dialogs: &mut Dialogs) {
    dialogs.register(COMMAND, |_, given| {
        Box::new(PickFolder {
            given,
            files: FileDialogs::default(),
            started: false,
            failed: false,
        })
    });
}

/// The folder picker standing in for `path`.
struct PickFolder {
    given: Value,
    files: FileDialogs,
    started: bool,
    failed: bool,
}

impl ParamsDialog for PickFolder {
    fn command(&self) -> &str {
        COMMAND
    }

    fn show(&mut self, ctx: &Context, _: &mut Shell) -> Outcome {
        if self.failed {
            return Outcome::Cancel;
        }
        if !self.started {
            self.started = true;
            self.files.start(ctx, Pick::ModelPackage);
        }
        match self.files.poll() {
            Some((_, path)) => {
                let mut params = match self.given.is_object() {
                    true => self.given.clone(),
                    false => json!({}),
                };
                params["path"] = json!(path);
                Outcome::Run(params)
            }
            None if self.files.busy() => Outcome::Open,
            None => Outcome::Cancel,
        }
    }

    fn failed(&mut self, _: &CommandError) {
        self.failed = true;
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The window, while it is open. The App keeps one and calls [`ModelPreviews::show`]
/// every frame.
#[derive(Default)]
pub(crate) struct ModelPreviews {
    open: Option<ModelPreview>,
    /// Counts the Scenes made, over every window opened: the GPU uploads by it.
    generation: u64,
}

impl ModelPreviews {
    /// Opens the window on `what`, in place of one already open. The Libraries its own is
    /// pinned to are looked for in the folders `libraries`. A shape that `proofs` have isn't
    /// proved again.
    pub(crate) fn open(
        &mut self,
        ctx: &Context,
        what: PreviewPackageParams,
        libraries: Vec<PathBuf>,
        proofs: Proofs,
    ) {
        let mut preview = ModelPreview {
            folder: what.path,
            step: what.step,
            asked: what.part,
            print: what.print,
            photos: what.draft.map(photos::Photos::new),
            libraries,
            parts: Vec::new(),
            meshes: MeshCache::default().with_proofs(proofs),
            fonts: BTreeMap::new(),
            part: None,
            missing: Vec::new(),
            files: FileDialogs::default(),
            loading: None,
            latest: Latest::default(),
            model: None,
            configuration: None,
            finish: None,
            drawn: None,
            orbit: None,
            wheel: WheelState::default(),
            status: BoardStatus::default(),
            selected: Arc::default(),
            contact: None,
            numbers: false,
            view_size: egui::Vec2::ZERO,
            picture: None,
            pictured: None,
        };
        preview.load(ctx);
        self.open = Some(preview);
    }

    pub(crate) fn preview(&self) -> Option<&ModelPreview> {
        self.open.as_ref()
    }

    /// The canvas in use, whose GPU state is to be kept.
    pub(crate) fn canvas(&self) -> Option<Id> {
        self.open.as_ref().map(|_| canvas())
    }

    /// Draws the window when it is open.
    pub(crate) fn show(&mut self, ctx: &Context, shell: &mut Shell) {
        let Some(preview) = &mut self.open else {
            return;
        };
        preview.poll(&mut self.generation);
        preview.finish_picture(shell);
        if let Some(photos) = &mut preview.photos {
            photos.work(ctx, shell);
        }
        if preview.window(ctx, shell, &mut self.generation) {
            self.open = None;
        }
    }
}

fn canvas() -> Id {
    Id::NULL.with("model-package-canvas")
}

/// What the thread read.
struct Loaded {
    reading: Reading,
    /// The Parts that use the shape, or why they can't be read.
    parts: Result<Vec<PartLook>, String>,
    /// The Library's fonts that `print` names, each or why it can't be used.
    fonts: BTreeMap<Uuid, Result<Arc<LetterFont>, String>>,
    step: Option<Result<Arc<Model>, String>>,
}

/// What is shown of the last valid package.
struct Drawn {
    native: NativeModel,
    /// The texts that aren't printed: each one's role and why.
    unprinted: Vec<(String, String)>,
    /// The exact size, or why REDA can't tell it.
    bounds: Result<Bounds, Issue>,
    scene: Scene3dHandle,
    regions: Vec<RegionRow>,
    contacts: Vec<ContactRow>,
}

/// One contact in the list.
struct ContactRow {
    id: Uuid,
    number: String,
    /// The region it sits on, by the name the Regions list has.
    region: String,
    /// Its seat, in the Model's millimetres.
    seat: [f64; 3],
}

/// One region in the list.
struct RegionRow {
    id: Uuid,
    name: String,
    /// Its colour on the first occurrence that shows it; `None` when it isn't drawn.
    colour: Option<[u8; 3]>,
    /// What its material is made of, when that says.
    kind: Option<String>,
    /// How many occurrences show it.
    places: usize,
}

/// The Model Package window's state.
pub struct ModelPreview {
    folder: PathBuf,
    step: Option<PathBuf>,
    /// The Part asked for, until the Parts are read.
    asked: Option<String>,
    print: Vec<PreviewPrint>,
    /// The photos of the draft it is from.
    photos: Option<photos::Photos>,
    libraries: Vec<PathBuf>,
    parts: Vec<PartLook>,
    /// The shapes on screen, kept while another configuration, finish or reading of the package shows
    /// them too. In memory alone: a draft being worked on is not worth keeping on disk.
    meshes: MeshCache,
    fonts: BTreeMap<Uuid, Result<Arc<LetterFont>, String>>,
    /// The Part it is shown as; `None` for the bare shape.
    part: Option<Uuid>,
    /// Why Parts that should be there aren't.
    missing: Vec<String>,
    files: FileDialogs,
    loading: Option<Receiver<Loaded>>,
    latest: Latest,
    model: Option<Result<Arc<Model>, String>>,
    /// The configuration shown; `None` for the first.
    configuration: Option<Uuid>,
    /// The finish shown; `None` for the base one.
    finish: Option<Uuid>,
    drawn: Option<Drawn>,
    /// Where it is seen from; `None` until there is something to frame.
    orbit: Option<Orbit>,
    wheel: WheelState,
    /// What the GPU has up of it.
    status: BoardStatus,
    selected: Arc<BTreeSet<Uuid>>,
    /// The contact shown at its seat in the view.
    contact: Option<Uuid>,
    /// Whether the view shows the number of every contact.
    numbers: bool,
    /// How large the view was when it was last drawn, in points.
    view_size: egui::Vec2,
    /// The picture being drawn, and the file it goes to.
    picture: Option<(Background, PathBuf)>,
    /// What became of the last one: the file, or why there is none.
    pictured: Option<Result<PathBuf, String>>,
}

impl ModelPreview {
    /// Whether the files are still being read.
    pub fn is_loading(&self) -> bool {
        self.loading.is_some() || self.photos.as_ref().is_some_and(photos::Photos::is_loading)
    }

    /// The package shown: the last valid one.
    pub fn package(&self) -> Option<&Arc<Package>> {
        self.latest.package()
    }

    /// What the last reading found.
    pub fn issues(&self) -> &[Issue] {
        self.latest.issues()
    }

    /// The 3D Scene shown.
    pub fn scene(&self) -> Option<&Arc<Scene>> {
        self.drawn.as_ref()?.scene.scene.as_ref()
    }

    /// The region selected.
    pub fn selected(&self) -> Option<Uuid> {
        self.selected.first().copied()
    }

    /// The contacts whose numbers the view shows, each with where its seat is, in mm.
    pub fn shown_contacts(&self) -> Vec<(&str, [f64; 3])> {
        let contacts = self.drawn.iter().flat_map(|d| &d.contacts);
        contacts
            .filter(|c| self.numbers || self.contact == Some(c.id))
            .map(|c| (c.number.as_str(), c.seat))
            .collect()
    }

    /// The Part it is shown as.
    pub fn part(&self) -> Option<&PartLook> {
        let part = self.part?;
        self.parts.iter().find(|p| p.id == part)
    }

    /// Reads the files on a thread. A reading still under way is dropped.
    fn load(&mut self, ctx: &Context) {
        let (tx, rx) = channel();
        let (folder, step, ctx) = (self.folder.clone(), self.step.clone(), ctx.clone());
        let libraries = self.libraries.clone();
        let tools = Tools {
            proofs: self.meshes.proofs().clone(),
            ..Tools::default()
        };
        let fonts: BTreeSet<Uuid> = self.print.iter().filter_map(|p| p.font).collect();
        let bare = !self.print.is_empty();
        std::thread::spawn(move || {
            let reading = tools.proofs.read_dir(&folder).0.with_overlaps();
            let library = library_of(&folder);
            let parts = match (&library, &reading.package) {
                (Some(root), Some(package)) if !bare => {
                    looks(root, &libraries, Of::Shape(package.manifest.id), &tools)
                        .map(|(parts, _)| parts)
                }
                _ => Ok(Vec::new()),
            };
            let font = |id: Uuid| match &library {
                Some(root) => library_font(root, id).map(Arc::new),
                None => Err(tr!("model-package-no-library")),
            };
            let fonts = fonts.into_iter().map(|id| (id, font(id))).collect();
            let step = step.map(|path| read_step(&path));
            // The window may be closed by now.
            let _ = tx.send(Loaded {
                reading,
                parts,
                fonts,
                step,
            });
            ctx.request_repaint();
        });
        self.loading = Some(rx);
    }

    fn poll(&mut self, generation: &mut u64) {
        let Some(rx) = &self.loading else {
            return;
        };
        match rx.try_recv() {
            Ok(loaded) => {
                self.loading = None;
                self.take(loaded, generation);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.loading = None,
        }
    }

    fn take(&mut self, loaded: Loaded, generation: &mut u64) {
        let had_step = matches!(self.model, Some(Ok(_)));
        self.latest.offer(loaded.reading);
        self.model = loaded.step;
        if had_step != matches!(self.model, Some(Ok(_))) {
            // Something appeared or went beside it: frame it all again.
            self.orbit = None;
        }
        if let Some(package) = self.latest.package() {
            // What was chosen may be gone from the new revision.
            self.configuration =
                (self.configuration).filter(|c| package.configurations.contains_key(c));
            self.finish = self.finish.filter(|v| package.variants.contains_key(v));
            self.take_parts(loaded.parts);
            self.fonts = loaded.fonts;
        }
        self.draw(generation);
    }

    /// Takes the Parts that were read, and shows the one asked for, or the one that was shown.
    fn take_parts(&mut self, parts: Result<Vec<PartLook>, String>) {
        let had = !self.parts.is_empty();
        self.missing.clear();
        self.parts = parts.unwrap_or_else(|why| {
            self.missing.push(why);
            Vec::new()
        });
        if let Some(asked) = &self.asked {
            let found = |p: &&PartLook| p.name == *asked || p.id.to_string() == *asked;
            self.part = self.parts.iter().find(found).map(|p| p.id);
            match self.part {
                Some(_) => self.asked = None,
                None => (self.missing).push(tr!("model-package-no-part", part = asked.as_str())),
            }
        } else if !had {
            self.part = self.parts.first().map(|p| p.id);
        } else if self.part().is_none() {
            self.part = None;
        }
    }

    /// Meshes the package for the configuration and finish chosen.
    fn draw(&mut self, generation: &mut u64) {
        let Some(package) = self.latest.package() else {
            return;
        };
        let (Ok(configuration), Ok(variant)) = (
            package.configuration(self.configuration),
            package.variant(self.finish),
        ) else {
            return;
        };
        let native = NativeModel::cached(&self.meshes, package, configuration, variant);
        let (native, mut unprinted) = match self.part() {
            Some(part) => {
                let native = native.dressed(package, &part.finishes, &part.texts, &part.bands);
                (native, Vec::new())
            }
            None => {
                let (texts, unprinted) = self.texts(package);
                (native.with_print(package, &texts), unprinted)
            }
        };
        unprinted.extend((native.unprinted.iter()).map(|u| (u.role.clone(), u.why.to_string())));
        let step = self.model.as_ref().and_then(|m| m.as_ref().ok());
        *generation += 1;
        self.drawn = Some(Drawn {
            bounds: package.bounds(configuration),
            scene: Scene3dHandle {
                generation: *generation,
                scene: Some(Arc::new(reda_3d::preview(&native, step.map(|m| &**m)))),
            },
            regions: region_rows(package, configuration.id, &native, self.part()),
            contacts: contact_rows(package, configuration.id),
            native,
            unprinted,
        });
    }

    /// The texts to print, and those whose ink the package doesn't have.
    fn texts(&self, package: &Package) -> (Vec<PrintText>, Vec<(String, String)>) {
        let (mut texts, mut unprinted) = (Vec::new(), Vec::new());
        for print in &self.print {
            let ink = print.material.map(|m| package.materials.get(&m));
            if ink == Some(None) {
                unprinted.push((print.role.clone(), tr!("model-package-no-material")));
                continue;
            }
            let font = match print.font.map(|id| self.fonts.get(&id)) {
                None => LetterFont::inter_medium().clone(),
                Some(Some(Ok(font))) => font.clone(),
                Some(other) => {
                    let why = other.and_then(|f| f.as_ref().err().cloned());
                    unprinted.push((print.role.clone(), why.unwrap_or_default()));
                    continue;
                }
            };
            texts.push(PrintText {
                role: print.role.clone(),
                text: print.text.clone(),
                font,
                ink: ink.flatten().cloned(),
                spacing: print.spacing.into(),
                profile: None,
            });
        }
        (texts, unprinted)
    }

    fn select(&mut self, region: Option<Uuid>) {
        let selected: BTreeSet<Uuid> = region.into_iter().collect();
        if *self.selected != selected {
            self.selected = Arc::new(selected);
        }
    }

    /// Draws the window. Returns whether it closed.
    fn window(&mut self, ctx: &Context, shell: &mut Shell, generation: &mut u64) -> bool {
        match self.files.poll() {
            Some((Pick::SaveImage, path)) => self.save_picture(ctx, shell, path),
            Some((_, path)) => {
                self.step = Some(path);
                self.load(ctx);
            }
            None => {}
        }
        let modal =
            crate::modal::Dialog::new(Id::NULL.with("model-package"), tr!("model-package-title"))
                .width(WIDTH)
                .min_size(vec2(LISTS + VIEW_LEAST, VIEW))
                .show(ctx, |ui| {
                    let name = self.folder.file_name().unwrap_or(self.folder.as_os_str());
                    let path = self.folder.display().to_string();
                    layout::muted(ui, name.to_string_lossy()).tooltip(&path);
                    ui.add_space(ui.tokens().space.stack);
                    ui.horizontal_top(|ui| {
                        let gap = ui.tokens().space.gap;
                        let width = (ui.available_width() - LISTS - gap).max(VIEW_LEAST);
                        self.view(ui, shell, vec2(width, VIEW));
                        ui.allocate_ui(vec2(LISTS, VIEW), |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(LISTS);
                                egui::ScrollArea::vertical()
                                    .max_height(VIEW)
                                    .show(ui, |ui| self.lists(ui, generation));
                            });
                        });
                    });
                    crate::modal::buttons(ui, |ui| {
                        let close = ui.add(widgets::button(tr!("help-close"))).clicked();
                        if ui
                            .add(widgets::button(tr!("model-package-reload")))
                            .clicked()
                        {
                            self.load(ui.ctx());
                        }
                        if ui
                            .add(widgets::button(tr!("model-package-beside")))
                            .clicked()
                        {
                            self.files.start(ui.ctx(), Pick::AttachModel);
                        }
                        // Texts to try are the window's own: no Command draws them.
                        let tried = !self.print.is_empty();
                        let ready =
                            self.orbit.is_some() && self.picture.is_none() && !self.is_loading();
                        let button = widgets::button(tr!("model-package-save-picture"));
                        let save = ui.add_enabled(ready && !tried, button);
                        let save = save.tooltip(match tried {
                            true => tr!("model-package-save-picture-tried"),
                            false => tr!("model-package-save-picture-tip"),
                        });
                        if save.clicked() {
                            let name = self.folder.file_name().unwrap_or_default();
                            let name = format!("{}.png", name.to_string_lossy());
                            self.files.start_save(ui.ctx(), Pick::SaveImage, name);
                        }
                        close
                    })
                });
        modal.inner || modal.should_close()
    }

    /// What `inspection.render` takes to draw the Model as the view shows it.
    fn picture_params(&self) -> Option<Value> {
        /// The longer side of the picture, in pixels.
        const LONG: f32 = 2048.0;
        let (orbit, scene) = (self.orbit.as_ref()?, self.scene()?);
        let package = self.latest.package()?;
        let size = self.view_size.max(vec2(1.0, 1.0));
        let camera = UsedCamera::of(
            &orbit.camera(),
            [f64::from(size.x), f64::from(size.y)],
            scene.bounds()?,
        );
        let mut target = match (self.part(), library_of(&self.folder)) {
            (Some(part), Some(library)) => json!({
                "kind": "part", "path": library, "part": part.id, "dependencies": self.libraries,
            }),
            _ => json!({"kind": "model", "path": self.folder, "revision": package.revision}),
        };
        target["configuration"] = json!(self.configuration);
        target["finish"] = json!(self.finish);
        let pixels = size * (LONG / size.max_elem());
        Some(json!({
            "target": target,
            "views": [camera],
            "width": pixels.x.round() as u32,
            "height": pixels.y.round() as u32,
        }))
    }

    /// Starts drawing the picture for `path`, on a thread: the view goes on meanwhile.
    fn save_picture(&mut self, ctx: &Context, shell: &Shell, path: PathBuf) {
        let Some(params) = self.picture_params() else {
            return;
        };
        self.pictured = None;
        match Background::start(shell, "inspection.render", params, Some(waker(ctx))) {
            Ok(run) => self.picture = Some((run, path)),
            Err(e) => self.pictured = Some(Err(e.message)),
        }
    }

    /// Whether a picture is being drawn.
    pub fn is_saving(&self) -> bool {
        self.picture.is_some()
    }

    /// Writes the picture that is drawn to its file, and keeps what became of it to say.
    fn finish_picture(&mut self, shell: &mut Shell) {
        let Some((run, path)) = self.picture.take_if(|(run, _)| run.is_finished()) else {
            return;
        };
        let saved = run.wait(shell).and_then(|drawn| {
            let params = json!({"render": drawn["render"], "path": path});
            shell.run("inspection.save", params)
        });
        self.pictured = Some(saved.map(|_| path).map_err(|e| e.message));
    }

    /// The 3D view: a drag turns it, the wheel zooms, a click selects a region.
    fn view(&mut self, ui: &mut Ui, shell: &Shell, size: egui::Vec2) {
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        self.view_size = rect.size();
        response.widget_info(|| WidgetInfo::labeled(Role::Canvas, true, tr!("model-package-view")));
        let theme = crate::theme::canvas_theme(ui.ctx().theme());
        let background = reda_engine::render::Palette::shipped(theme).background();
        let Some(drawn) = &self.drawn else {
            let t = ui.tokens();
            ui.painter()
                .rect_filled(rect, t.radius.control, t.color.surface.scrim);
            return;
        };
        let Some(scene) = &drawn.scene.scene else {
            return;
        };
        if self.orbit.is_none()
            && let Some(bounds) = scene.bounds()
        {
            let mut orbit = Orbit {
                target: bounds.centre(),
                turn: THREE_QUARTER,
                mm_per_point: 1.0,
                projection: arrival_projection(shell.preferences()),
            };
            orbit.fit(rect.size(), bounds);
            self.orbit = Some(orbit);
        }
        let Some(orbit) = &mut self.orbit else {
            return;
        };
        let wheel = &shell.preferences().canvas.wheel;
        let gesture = gesture::read(ui, &response, wheel, &mut self.wheel);
        if gesture.turn != egui::Vec2::ZERO {
            let speed = shell.preferences().pcb.view3d.turn_speed as f32;
            orbit.turn_by(gesture.turn * speed);
        }
        orbit.apply(rect, &gesture.input);
        let mut clicked = None;
        if response.clicked()
            && let Some(at) = response.interact_pointer_pos()
        {
            let hit = scene.pick(&orbit.ray(rect, at), &Show::default());
            clicked = Some(hit.and_then(|h| h.object));
        }
        let frame = BoardFrame {
            canvas: canvas(),
            scene: drawn.scene.clone(),
            orbit: *orbit,
            points: rect.size(),
            pixels: pixel_size(rect, ui.ctx().pixels_per_point()),
            background,
            show: Show::default(),
            selected: self.selected.clone(),
            // As the board's 3D view, so a Model looks here as it will there.
            quality: shell.preferences().pcb.view3d.quality(),
            moving_quality: shell.preferences().pcb.view3d.moving_quality(),
            held: response.dragged(),
            limits: shell.preferences().pcb.view3d.memory_limits(),
            status: self.status.clone(),
        };
        paint_board(ui.painter(), rect, frame);
        let orbit = *orbit;
        if let Some(photos) = &self.photos {
            photos.paint(&ui.painter().with_clip_rect(rect), rect, &orbit);
        }
        self.numbers(ui, rect, &orbit);
        if let Some(region) = clicked {
            self.select(region);
        }
    }

    /// The choices, size, regions and issues beside the view.
    fn lists(&mut self, ui: &mut Ui, generation: &mut u64) {
        if self.is_loading() {
            layout::muted(ui, tr!("model-package-loading"));
        }
        if self.is_saving() {
            layout::muted(ui, tr!("model-package-saving-picture"));
        }
        match &self.pictured {
            Some(Ok(path)) => {
                let path = path.display().to_string();
                layout::muted(ui, tr!("model-package-saved-picture", path = path));
            }
            Some(Err(why)) => {
                layout::error(ui, tr!("model-package-no-picture", why = why.as_str()));
            }
            None => {}
        }
        if self.latest.is_stale() {
            layout::warning(ui, tr!("model-package-stale"));
        }
        if let Some(Err(why)) = &self.model {
            layout::error(ui, tr!("model-package-step-failed", why = why.as_str()));
        }
        if let Some(failure) = self.status.view().failure() {
            layout::error(ui, crate::view3d::gpu_notice::cause(failure));
            if ui.add(widgets::button(tr!("view3d-gpu-retry"))).clicked() {
                self.status.retry();
                ui.ctx().request_repaint();
            }
        }
        for fallback in self.status.fallbacks() {
            layout::warning(ui, crate::view3d::gpu_notice::fallback(&fallback));
        }
        if let Some(photos) = &mut self.photos
            && let Some(orbit) = &mut self.orbit
            && photos.controls(ui)
        {
            photos.face(orbit);
        }
        if let Some(package) = self.latest.package().cloned() {
            if self.choices(ui, &package) {
                self.draw(generation);
            }
            self.facts(ui, &package);
            self.regions(ui);
        }
        self.problems(ui);
        // Last: a grid has hundreds.
        self.contacts(ui);
    }

    /// The configuration and finish to show. Returns whether one was changed.
    fn choices(&mut self, ui: &mut Ui, package: &Package) -> bool {
        let before = (self.configuration, self.finish, self.part);
        let name = |v: Option<Uuid>| match v.and_then(|v| package.variants.get(&v)) {
            Some(v) => match (v.name.as_ref().or(v.order.as_ref()), v.part) {
                (Some(name), _) => name.clone(),
                (None, part) => part.unwrap_or(v.id).to_string(),
            },
            None => tr!("model-package-base-finish"),
        };
        let labelled = |response: egui::Response, label: String| {
            response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label.as_str()));
        };
        let shown = self.part().map(|p| p.name.clone());
        widgets::form("model-package-choices").show(ui, |ui| {
            if !self.parts.is_empty() {
                let label = tr!("model-package-part");
                widgets::form_row(ui, label.clone(), |ui| {
                    let bare = tr!("model-package-no-part-chosen");
                    let shown = shown.unwrap_or_else(|| bare.clone());
                    let list = widgets::dropdown("model-package-part", shown)
                        .max_width(LISTS / 2.0)
                        .show(ui, |ui| {
                            widgets::choice_value(ui, &mut self.part, None, bare);
                            for p in &self.parts {
                                widgets::choice_value(ui, &mut self.part, Some(p.id), &p.name);
                            }
                        });
                    labelled(list.response, label);
                });
            }
            if package.configurations.len() > 1 {
                let shown = package.configuration(self.configuration);
                let shown = shown.map_or(String::new(), |c| c.name.clone());
                let label = tr!("model-package-configuration");
                widgets::form_row(ui, label.clone(), |ui| {
                    let list = widgets::dropdown("model-package-configuration", shown)
                        .max_width(LISTS / 2.0)
                        .show(ui, |ui| {
                            for (i, c) in package.configurations.values().enumerate() {
                                let is = self.configuration.map_or(i == 0, |s| s == c.id);
                                if ui.add(widgets::choice(is, &c.name)).clicked() {
                                    self.configuration = Some(c.id);
                                }
                            }
                        });
                    labelled(list.response, label);
                });
            }
            if !package.variants.is_empty() {
                let label = tr!("model-package-finish");
                widgets::form_row(ui, label.clone(), |ui| {
                    let list = widgets::dropdown("model-package-finish", name(self.finish))
                        .max_width(LISTS / 2.0)
                        .show(ui, |ui| {
                            let all = package.variants.keys().copied().map(Some);
                            for v in std::iter::once(None).chain(all) {
                                widgets::choice_value(ui, &mut self.finish, v, name(v));
                            }
                        });
                    labelled(list.response, label);
                });
            }
        });
        before != (self.configuration, self.finish, self.part)
    }

    fn facts(&self, ui: &mut Ui, package: &Package) {
        layout::group(ui, &tr!("model-package-facts"));
        layout::text(
            ui,
            tr!("model-package-format", format = package.format.to_string()),
        );
        let Some(drawn) = &self.drawn else {
            return;
        };
        match &drawn.bounds {
            Ok(b) => {
                let [x, y, z] = b.size().map(|v| Nm(v).mm_exact());
                let size = match b.exact {
                    true => tr!("model-package-size", x = x, y = y, z = z),
                    false => tr!("model-package-size-within", x = x, y = y, z = z),
                };
                layout::text(ui, size);
            }
            Err(why) => {
                layout::muted(
                    ui,
                    tr!("model-package-size-unknown", why = why.message.as_str()),
                );
            }
        }
        if !drawn.native.undrawn.is_empty() {
            let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
            for u in &drawn.native.undrawn {
                *kinds.entry(u.kind).or_default() += 1;
            }
            let kinds: Vec<String> = kinds.iter().map(|(k, n)| format!("{n} × {k}")).collect();
            layout::muted(ui, tr!("model-package-undrawn", kinds = kinds.join(", ")));
        }
        let faults = self.part().map_or(&[][..], |p| &p.why);
        for why in self.missing.iter().chain(faults) {
            layout::warning(ui, why.as_str());
        }
        for (role, why) in &drawn.unprinted {
            let (role, why) = (role.as_str(), why.as_str());
            // What the Library's own check found is there already.
            if faults.iter().any(|fault| fault.ends_with(why)) {
                continue;
            }
            layout::warning(ui, tr!("model-package-unprinted", role = role, why = why));
        }
    }

    fn regions(&mut self, ui: &mut Ui) {
        let Some(drawn) = &self.drawn else {
            return;
        };
        layout::group(ui, &tr!("model-package-regions"));
        let chosen = self.selected();
        let mut clicked = None;
        widgets::rows(ui, |ui| {
            for region in &drawn.regions {
                let mut row = widgets::list_row(&region.name)
                    .selected(chosen == Some(region.id))
                    .muted(region.colour.is_none());
                if let Some([r, g, b]) = region.colour {
                    row = row.swatch_rgb(r, g, b);
                }
                let places = (region.places > 1).then(|| format!("× {}", region.places));
                let facts: Vec<String> = region.kind.iter().cloned().chain(places).collect();
                if !facts.is_empty() {
                    row = row.trailing(facts.join(" "));
                }
                if row.show(ui).response.clicked() {
                    // A click on the selected region clears it.
                    clicked = Some((chosen != Some(region.id)).then_some(region.id));
                }
            }
        });
        if let Some(region) = clicked {
            self.select(region);
        }
    }

    /// The contacts by number, each with its seat. A click shows it in the view.
    fn contacts(&mut self, ui: &mut Ui) {
        let Some(drawn) = self.drawn.as_ref().filter(|d| !d.contacts.is_empty()) else {
            return;
        };
        layout::group(ui, &tr!("model-package-contacts"));
        ui.add(widgets::checkbox(
            &mut self.numbers,
            tr!("model-package-contact-numbers"),
        ));
        let mut clicked = None;
        widgets::rows(ui, |ui| {
            for contact in &drawn.contacts {
                let [x, y, _] = contact
                    .seat
                    .map(|v| Nm((v * 1e6).round() as i64).mm_exact());
                let row = widgets::list_row(&contact.number)
                    .selected(self.contact == Some(contact.id))
                    .trailing(tr!("model-package-seat", x = x, y = y));
                let response = row.show(ui).response.tooltip(&contact.region);
                if response.clicked() {
                    // A click on the selected contact clears it.
                    clicked = Some((self.contact != Some(contact.id)).then_some(contact.id));
                }
            }
        });
        if let Some(contact) = clicked {
            self.contact = contact;
        }
    }

    /// The numbers asked for, each on its seat as seen through the Model.
    fn numbers(&self, ui: &Ui, rect: Rect, orbit: &Orbit) {
        let t = ui.tokens();
        let painter = ui.painter().with_clip_rect(rect);
        for (number, seat) in self.shown_contacts() {
            let Some(at) = crate::view3d::measure::project(orbit, rect, seat) else {
                continue;
            };
            let colour = t.color.accent.on_solid;
            let text = painter.layout_no_wrap(number.to_owned(), t.ty.small.font_id(), colour);
            let chip = Rect::from_center_size(at, text.size() + vec2(6.0, 2.0));
            painter.rect_filled(chip, t.radius.control, t.color.accent.solid);
            painter.galley(chip.center() - text.size() / 2.0, text, colour);
        }
    }

    fn problems(&self, ui: &mut Ui) {
        if self.is_loading() && self.issues().is_empty() {
            return;
        }
        layout::group(ui, &tr!("model-package-problems"));
        if self.issues().is_empty() {
            layout::muted(ui, tr!("model-package-no-problems"));
        }
        for issue in self.issues().iter().take(ISSUES) {
            match issue.refuses() {
                true => layout::error(ui, issue.to_string()),
                false => layout::warning(ui, issue.to_string()),
            };
        }
        if let Some(more) = self.issues().len().checked_sub(ISSUES + 1) {
            layout::muted(
                ui,
                tr!("model-package-more", count = (more + 1).to_string()),
            );
        }
    }
}

fn read_step(path: &Path) -> Result<Arc<Model>, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let model = Model::from_step(&bytes)?;
    if model.draws_nothing() {
        return Err(tr!("model-package-step-empty"));
    }
    Ok(Arc::new(model))
}

/// The regions of everything `configuration` places, in the order they are drawn, then
/// those that aren't.
fn region_rows(
    package: &Package,
    configuration: Uuid,
    native: &NativeModel,
    shown_as: Option<&PartLook>,
) -> Vec<RegionRow> {
    let kind = |material: Uuid| {
        let chosen = shown_as.and_then(|p| p.finishes.values().find(|m| m.id == material));
        chosen
            .or_else(|| package.materials.get(&material))
            .and_then(|m| m.kind.clone())
    };
    let mut rows: Vec<RegionRow> = Vec::new();
    for part in &native.parts {
        let [r, g, b, _] = part.finish.base.0;
        match rows.iter_mut().find(|r| r.id == part.region) {
            Some(row) => row.places += 1,
            None => rows.push(RegionRow {
                id: part.region,
                name: region_name(package, configuration, part.region),
                colour: Some([r, g, b]),
                kind: kind(part.material),
                places: 1,
            }),
        }
    }
    let undrawn = native.undrawn.iter().map(|u| u.row);
    let undrawn = undrawn.filter(|row| package.surfaces.contains_key(row));
    rows.extend(undrawn.map(|id| RegionRow {
        id,
        name: region_name(package, configuration, id),
        colour: None,
        kind: None,
        places: 1,
    }));
    rows
}

/// The contacts of `configuration`, in the order of their numbers.
fn contact_rows(package: &Package, configuration: Uuid) -> Vec<ContactRow> {
    let mut rows: Vec<ContactRow> = (package.contacts.values())
        .filter_map(|c| {
            let seat = c.seats.iter().find(|s| s.state == configuration)?;
            Some(ContactRow {
                id: c.id,
                number: c.number.clone(),
                region: region_name(package, configuration, seat.region),
                seat: package.seat(seat)?.map(|v| v / 1e6),
            })
        })
        .collect();
    rows.sort_by(|a, b| natural_cmp(&a.number, &b.number).then(a.id.cmp(&b.id)));
    rows
}

/// What a region is called: its role, the contacts that sit on it, or what it covers.
fn region_name(package: &Package, configuration: Uuid, id: Uuid) -> String {
    let Some(region) = package.surfaces.get(&id) else {
        return id.to_string();
    };
    if let Some(role) = &region.role {
        return role.clone();
    }
    let seated = package
        .contacts
        .values()
        .filter(|c| (c.seats.iter()).any(|s| s.state == configuration && s.region == id));
    let mut numbers: Vec<&str> = seated.map(|c| c.number.as_str()).collect();
    numbers.sort_by(|a, b| natural_cmp(a, b));
    if !numbers.is_empty() {
        return tr!(
            "model-package-region-contacts",
            numbers = numbers.join(", ")
        );
    }
    match &region.scope {
        Scope::All {} => tr!("model-package-region-rest"),
        Scope::Halfspace { .. } | Scope::Partition { .. } => tr!("model-package-region-part"),
        print => tr!("model-package-region-print", kind = print.name()),
    }
}
