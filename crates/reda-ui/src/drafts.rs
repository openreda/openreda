//! The Part Drafts window: the
//! proposals that agents and people make for a Library, what each still needs, its values,
//! the claims to compare with their documents, and accepting it.
//!
//! Every step is an `authoring` Command, so an agent and the window come to the same end.
//! The window keeps only what they returned.

mod accept;
mod claims;
mod family;
mod generate;
mod needs;
mod values;

use std::collections::BTreeSet;
use std::path::Path;

use egui::{Context, Id, Ui, vec2};
use reda_engine::command::{
    Command, CommandError, Context as CommandContext, Kind, Meta, Registry,
};
use reda_engine::fs::display_path;
use reda_engine::model::Uuid;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::background::{Background, waker};
use crate::bars::commands::{Done, Request, request};
use crate::dialogs::{FileDialogs, Pick};
use crate::settings::layout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::{modal, tr, widgets};

/// Opens the window.
pub const COMMAND: &str = "app.drafts.open";

/// The width of the window and of its list, and the height of both, in points.
const WIDTH: f32 = 1080.0;
const LIST: f32 = 260.0;
const HEIGHT: f32 = 560.0;
/// The most rows of one list shown; the rest are counted.
const ROWS: usize = 400;

pub(crate) fn register(registry: &mut Registry) {
    registry.add(OpenDrafts);
}

struct OpenDrafts;

#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct OpenDraftsParams {
    /// The draft to select. The first one when left out.
    draft: Option<Uuid>,
}

impl Command for OpenDrafts {
    const META: Meta = Meta {
        id: COMMAND,
        title: "Part Drafts…",
        description: "Opens the window with the Part drafts of the registered Libraries, the \
                      open Project and your own: what each still needs, its values, the \
                      claims to compare with their documents, and accepting it. \
                      authoring.draft.list returns them without a window.",
        category: "library",
        icon: "part_edit",
        kind: Kind::View,
    };
    type Params = OpenDraftsParams;
    type Output = Done;

    fn run(&self, cx: &mut CommandContext<'_>, p: OpenDraftsParams) -> Result<Done, CommandError> {
        request(cx, Request::Drafts(p.draft))?;
        Ok(Done {})
    }
}

/// What is shown of the selected draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Needs,
    Values,
    Family,
    Generate,
    Review,
    Accept,
}

/// The window, while it is open.
pub struct Drafts {
    list: Vec<Value>,
    /// The drafts that can't be read, and why.
    problems: Vec<Value>,
    selected: Option<Uuid>,
    tab: Tab,
    /// What the tab shows, as its Command returned it, or why it couldn't.
    shown: Option<Result<Value, String>>,
    /// What runs beside the window: a check, or accepting it.
    running: Option<Running>,
    /// What was done last, or why it couldn't be.
    said: Option<Result<String, String>>,
    /// Whether it asks to discard the draft.
    discarding: bool,
    values: values::Values,
    family: family::Family,
    generate: generate::Generate,
    claims: claims::Claims,
    acknowledged: BTreeSet<String>,
}

/// A Command that takes long, and what follows it.
struct Running {
    id: &'static str,
    run: Background,
    /// What to say once it has changed the draft; `None` for one that only fills the tab.
    said: Option<String>,
}

/// What was clicked.
enum Do {
    /// Stops what is running.
    Stop,
    Close,
    Select(Uuid),
    /// Runs a Command on the draft and says this when it worked.
    Edit(&'static str, Value, String),
    /// Makes a draft in the Library, or one of the user's own.
    New(Option<Uuid>),
    /// Shows the value at a place in a record.
    Go(Uuid, String),
    Discard(bool),
    AddPhoto,
    /// Registers a program with these params.
    Register(&'static str, Value),
    PickScript,
    Export,
    Look,
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn items<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn id_of(value: &Value) -> Option<Uuid> {
    value.as_str()?.parse().ok()
}

impl Drafts {
    fn selected(&self) -> Option<&Value> {
        let selected = self.selected?;
        (self.list.iter()).find(|d| id_of(&d["draft"]) == Some(selected))
    }

    /// The selected draft, as `authoring.draft.get` gives it.
    pub fn draft(&self) -> Option<&Value> {
        self.selected()
    }

    fn revision(&self) -> String {
        self.selected()
            .map_or(String::new(), |d| text(d, "revision"))
    }

    fn select(&mut self, draft: Option<Uuid>) {
        self.selected = draft;
        self.discarding = false;
        self.values = Default::default();
        self.family = Default::default();
        self.generate = Default::default();
        self.claims = Default::default();
        self.stale();
    }

    /// What the tab shows is of a draft that has changed.
    fn stale(&mut self) {
        self.reshow();
        self.acknowledged.clear();
    }

    /// The tab is filled again. A check that was still filling it is of no use any more.
    fn reshow(&mut self) {
        self.shown = None;
        self.family.stale();
        self.generate.stale();
        self.running.take_if(|r| r.said.is_none());
    }

    /// Whether the draft is being changed, so that nothing else can be done with it.
    fn is_busy(&self) -> bool {
        self.running.as_ref().is_some_and(|r| r.said.is_some())
    }

    /// Whether a check or a change of the draft is under way.
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }
}

impl Shell {
    /// The Part Drafts window, while it is open.
    pub fn drafts(&self) -> Option<&Drafts> {
        self.drafts.as_ref()
    }

    pub fn open_drafts(&mut self, draft: Option<Uuid>) {
        let mut open = Drafts {
            list: Vec::new(),
            problems: Vec::new(),
            selected: None,
            tab: Tab::Needs,
            shown: None,
            running: None,
            said: None,
            discarding: false,
            values: Default::default(),
            family: Default::default(),
            generate: Default::default(),
            claims: Default::default(),
            acknowledged: BTreeSet::new(),
        };
        self.list_drafts(&mut open);
        let first = open.list.first().and_then(|d| id_of(&d["draft"]));
        open.select(draft.or(first));
        self.drafts = Some(open);
    }

    fn list_drafts(&mut self, open: &mut Drafts) {
        match self.run("authoring.draft.list", json!({})) {
            Ok(out) => {
                open.list = items(&out, "drafts").to_vec();
                open.problems = items(&out, "problems").to_vec();
            }
            Err(why) => open.said = Some(Err(why.message)),
        }
        if open.selected.is_some() && open.selected().is_none() {
            let first = open.list.first().and_then(|d| id_of(&d["draft"]));
            open.select(first);
        }
    }

    /// Runs `id` beside the window. `said` is for one that changes the draft.
    fn start_draft_run(
        &mut self,
        ctx: &Context,
        open: &mut Drafts,
        id: &'static str,
        params: Value,
        said: Option<String>,
    ) {
        match Background::start(self, id, params, Some(waker(ctx))) {
            Ok(run) => open.running = Some(Running { id, run, said }),
            Err(why) if said.is_some() => open.said = Some(Err(why.message)),
            Err(why) => open.shown = Some(Err(why.message)),
        }
    }

    /// Takes the outcome of what ran beside the window, once it is done.
    fn poll_draft_run(&mut self, open: &mut Drafts) {
        let Some(done) = open.running.take_if(|r| r.run.is_finished()) else {
            return;
        };
        let out = done.run.wait(self);
        if let Ok(out) = &out {
            self.after_run(done.id, out);
        }
        let Some(said) = done.said else {
            open.shown = Some(out.map_err(|why| match why.is_cancelled() {
                true => tr!("drafts-check-stopped"),
                false => why.message,
            }));
            return;
        };
        open.said = Some(match out {
            Ok(_) => Ok(said),
            Err(why) if why.is_cancelled() => Ok(tr!("drafts-stopped")),
            Err(why) => Err(why.message),
        });
        self.list_drafts(open);
        open.stale();
    }

    /// Runs `id` on the selected draft at the revision that is shown.
    fn edit_draft(&mut self, open: &mut Drafts, id: &str, mut params: Value, said: String) {
        params["draft"] = json!(open.selected);
        open.said = Some(match self.run(id, params) {
            Ok(_) => Ok(said),
            Err(why) => Err(why.message),
        });
        self.list_drafts(open);
        open.stale();
    }
}

/// Draws the window while it is open.
pub(crate) fn show(ctx: &Context, shell: &mut Shell, files: &mut FileDialogs) {
    let Some(mut open) = shell.drafts.take() else {
        return;
    };
    shell.poll_draft_run(&mut open);
    fill(ctx, shell, &mut open);
    let libraries: Vec<(Uuid, String)> = (shell.library_index().libraries())
        .filter(|l| l.origin.read_only().is_none())
        .map(|l| (l.info.uuid, l.info.name.clone()))
        .collect();
    let mut clicked = None;
    let dialog = modal::Dialog::new(Id::NULL.with("part-drafts"), tr!("drafts-title"))
        .width(WIDTH)
        .show(ctx, |ui| clicked = content(ui, &mut open, &libraries));
    if clicked.is_none() && dialog.should_close() && !files.busy() && !open.is_busy() {
        clicked = Some(Do::Close);
    }
    let Some(clicked) = clicked else {
        shell.drafts = Some(open);
        return;
    };
    ctx.request_repaint();
    match clicked {
        Do::Close => return,
        Do::Select(draft) => {
            open.said = None;
            open.select(Some(draft));
        }
        Do::Stop => {
            if let Some(running) = &open.running {
                running.run.cancel();
            }
        }
        // These prove Models, change many Parts, or wait for a program.
        Do::Edit(
            id @ (accept::COMMAND | family::COMMAND | generate::COMMAND),
            mut params,
            said,
        ) => {
            params["draft"] = json!(open.selected);
            open.said = None;
            shell.start_draft_run(ctx, &mut open, id, params, Some(said));
        }
        Do::Edit(id, params, said) => shell.edit_draft(&mut open, id, params, said),
        Do::New(library) => {
            let params = library.map_or(json!({}), |id| json!({"library": id}));
            match shell.run("authoring.draft.create", params) {
                Ok(out) => {
                    open.said = None;
                    shell.list_drafts(&mut open);
                    open.select(id_of(&out["draft"]));
                }
                Err(why) => open.said = Some(Err(why.message)),
            }
        }
        Do::Go(record, path) => {
            open.tab = Tab::Values;
            open.reshow();
            open.values.go(record, path);
        }
        Do::Discard(true) if !open.discarding => open.discarding = true,
        Do::Discard(false) => open.discarding = false,
        Do::Discard(true) => {
            open.discarding = false;
            let params = json!({"expected_revision": open.revision()});
            let said = tr!("drafts-discarded");
            shell.edit_draft(&mut open, "authoring.draft.discard", params, said);
        }
        Do::Register(id, params) => {
            open.said = match shell.run(id, params) {
                Ok(out) => {
                    open.generate.registered(id_of(&out["id"]));
                    Some(Ok(tr!("drafts-generator-registered")))
                }
                Err(why) => Some(Err(why.message)),
            };
        }
        Do::PickScript => files.start(ctx, Pick::GeneratorScript),
        Do::AddPhoto => files.start(ctx, Pick::DraftPhoto),
        Do::Export => {
            let name = open.selected().map_or(String::new(), |d| text(d, "name"));
            let name = if name.is_empty() { "Part" } else { &name };
            files.start_save(ctx, Pick::DraftExport, format!("{name}.json"));
        }
        Do::Look => look(shell, &mut open),
    }
    shell.drafts = Some(open);
}

/// Opens the first Model of the draft, with the draft's photos to lay over it.
fn look(shell: &mut Shell, open: &mut Drafts) {
    let laid = shell.run("authoring.draft.lay_out", json!({"draft": open.selected}));
    let said = laid.map_err(|e| e.message).and_then(|laid| {
        let path = items(&laid, "models")
            .iter()
            .find_map(|m| m["path"].as_str().map(str::to_owned));
        let path = path.ok_or_else(|| tr!("drafts-no-model"))?;
        let params = json!({"path": path, "draft": open.selected});
        (shell.run(crate::model_preview::COMMAND, params)).map_err(|e| e.message)
    });
    open.said = said.err().map(Err);
}

/// Takes the file picked for a photo or an export.
pub(crate) fn picked(shell: &mut Shell, pick: Pick, path: &Path) {
    let Some(mut open) = shell.drafts.take() else {
        return;
    };
    let file = display_path(path);
    match pick {
        Pick::DraftPhoto => {
            let params = json!({"file": path, "side": "top"});
            let said = tr!("drafts-photo-added", file = file);
            shell.edit_draft(&mut open, "authoring.reference.add", params, said);
        }
        Pick::GeneratorScript => open.generate.picked(path.to_string_lossy().into_owned()),
        _ => {
            let params = json!({"path": path});
            let said = tr!("drafts-exported", file = file);
            shell.edit_draft(&mut open, "authoring.definition.export", params, said);
        }
    }
    shell.drafts = Some(open);
}

/// Asks for what the tab shows, once for each revision. The checks run beside the window.
fn fill(ctx: &Context, shell: &mut Shell, open: &mut Drafts) {
    if open.shown.is_some() || open.running.is_some() || open.selected().is_none() {
        return;
    }
    if open.tab == Tab::Family {
        if open.family.needs_list() {
            let list = shell.run(family::LIST, json!({"draft": open.selected}));
            open.family.listed(list.map_err(|e| e.message));
        }
        let revision = open.revision();
        if let Some(params) = open.family.wanted(open.selected, &revision) {
            shell.start_draft_run(ctx, open, family::GET, params, None);
        }
        return;
    }
    if open.tab == Tab::Generate {
        return open.generate.fill(shell, open.selected);
    }
    let mut params = json!({"draft": open.selected});
    let id = match open.tab {
        Tab::Needs => {
            return shell.start_draft_run(ctx, open, "authoring.completeness", params, None);
        }
        Tab::Values => {
            params["detail"] = "full".into();
            // Everything but the bytes of its files.
            params["lists"] = json!(values::LISTS);
            "authoring.definition.get"
        }
        Tab::Review => "authoring.review.list",
        Tab::Family | Tab::Generate => return,
        Tab::Accept => {
            return shell.start_draft_run(ctx, open, "authoring.draft.preview", params, None);
        }
    };
    open.shown = Some(shell.run(id, params).map_err(|e| e.message));
}

fn content(ui: &mut Ui, open: &mut Drafts, libraries: &[(Uuid, String)]) -> Option<Do> {
    let mut clicked = None;
    let busy = open.is_busy();
    ui.horizontal_top(|ui| {
        ui.allocate_ui(vec2(LIST, HEIGHT), |ui| {
            ui.vertical(|ui| {
                ui.set_width(LIST);
                if busy {
                    ui.disable();
                }
                clicked = list(ui, open, libraries);
            });
        });
        ui.vertical(|ui| {
            ui.set_min_height(HEIGHT);
            let did = match open.selected().cloned() {
                Some(draft) => one(ui, open, &draft),
                None => {
                    layout::muted(ui, tr!("drafts-intro"));
                    None
                }
            };
            clicked = clicked.take().or(did);
        });
    });
    match &open.said {
        Some(Ok(said)) => drop(layout::text(ui, said)),
        Some(Err(why)) => drop(layout::error(ui, why)),
        // The window keeps its height, so nothing moves when a line comes.
        None => drop(layout::text(ui, " ")),
    }
    modal::buttons(ui, |ui| {
        let close = widgets::button(tr!("drafts-close"));
        let close = ui.add_enabled(!open.is_busy(), close);
        modal::focus_on_open(&close);
        if close.clicked() {
            clicked = Some(Do::Close);
        }
    });
    clicked
}

/// The drafts, by name.
fn list(ui: &mut Ui, open: &Drafts, libraries: &[(Uuid, String)]) -> Option<Do> {
    let mut clicked = None;
    widgets::menu_button(tr!("drafts-new")).show(ui, |ui| {
        for (id, name) in libraries {
            if ui.add(widgets::menu_item(name)).clicked() {
                clicked = Some(Do::New(Some(*id)));
            }
        }
        if ui.add(widgets::menu_item(tr!("drafts-own"))).clicked() {
            clicked = Some(Do::New(None));
        }
    });
    ui.add_space(ui.tokens().space.stack);
    if open.list.is_empty() {
        layout::muted(ui, tr!("drafts-none"));
    }
    egui::ScrollArea::vertical()
        .id_salt("drafts-list")
        .max_height(HEIGHT - 60.0)
        .show(ui, |ui| {
            widgets::rows(ui, |ui| {
                for draft in &open.list {
                    let Some(id) = id_of(&draft["draft"]) else {
                        continue;
                    };
                    let owner = &draft["owner"]["id"];
                    let library = libraries.iter().find(|(l, _)| id_of(owner) == Some(*l));
                    let mut row =
                        widgets::list_row(name(draft)).selected(open.selected == Some(id));
                    row = match (draft["unsaved"] == true, library) {
                        (true, _) => row.trailing(tr!("drafts-unsaved")),
                        (false, Some((_, name))) => row.trailing(name),
                        (false, None) => row,
                    };
                    if row.show(ui).response.clicked() {
                        clicked = Some(Do::Select(id));
                    }
                }
            });
            for problem in &open.problems {
                let (path, why) = (text(problem, "path"), text(problem, "message"));
                layout::warning(ui, tr!("drafts-unreadable", path = path, why = why));
            }
        });
    clicked
}

fn name(draft: &Value) -> String {
    match text(draft, "name") {
        name if name.is_empty() => tr!("drafts-unnamed"),
        name => name,
    }
}

/// The selected draft.
fn one(ui: &mut Ui, open: &mut Drafts, draft: &Value) -> Option<Do> {
    let mut clicked = None;
    let alone = |r: &&Running| r.said.is_some() && r.id != family::COMMAND;
    if let Some(running) = open.running.as_ref().filter(alone) {
        layout::group(ui, &name(draft));
        let what = match running.id {
            generate::COMMAND => tr!("drafts-generating"),
            _ => tr!("drafts-accepting"),
        };
        return progress(ui, &running.run, &what);
    }
    let revision = text(draft, "revision");
    layout::group(ui, &name(draft));
    let (author, short) = (text(draft, "author"), revision.get(..12).unwrap_or(""));
    layout::muted(ui, tr!("drafts-by", author = author, revision = short));
    if draft["unsaved"] == true {
        let line = match draft["saved"].is_null() {
            true => tr!("drafts-never-saved"),
            false => tr!("drafts-recover"),
        };
        layout::text(ui, line);
    }
    let guard = json!({"expected_revision": revision});
    let busy = open.is_busy();
    ui.horizontal_wrapped(|ui| {
        if busy {
            ui.disable();
        }
        if open.discarding {
            layout::text(ui, tr!("drafts-discard-ask"));
            let yes = widgets::button(tr!("drafts-discard")).danger();
            if ui.add(yes).clicked() {
                clicked = Some(Do::Discard(true));
            }
            if ui.add(widgets::button(tr!("drafts-cancel"))).clicked() {
                clicked = Some(Do::Discard(false));
            }
            return;
        }
        let unsaved = draft["unsaved"] == true;
        let mut button = |ui: &mut Ui, on: bool, label: String, does: &mut dyn FnMut() -> Do| {
            if ui.add_enabled(on, widgets::button(label)).clicked() {
                clicked = Some(does());
            }
        };
        button(ui, unsaved, tr!("drafts-save"), &mut || {
            Do::Edit("authoring.draft.save", guard.clone(), tr!("drafts-saved"))
        });
        let back = unsaved && !draft["saved"].is_null();
        button(ui, back, tr!("drafts-restore"), &mut || {
            let params = json!({"expected_revision": revision, "to": "saved"});
            Do::Edit("authoring.draft.restore", params, tr!("drafts-restored"))
        });
        button(ui, true, tr!("drafts-look"), &mut || Do::Look);
        button(ui, true, tr!("drafts-photo"), &mut || Do::AddPhoto);
        button(ui, true, tr!("drafts-export"), &mut || Do::Export);
        button(ui, true, tr!("drafts-discard-open"), &mut || {
            Do::Discard(true)
        });
    });
    ui.add_space(ui.tokens().space.stack);
    let tabs = [
        (Tab::Needs, tr!("drafts-tab-needs")),
        (Tab::Values, tr!("drafts-tab-values")),
        (Tab::Family, tr!("drafts-tab-family")),
        (Tab::Generate, tr!("drafts-tab-generate")),
        (Tab::Review, tr!("drafts-tab-review")),
        (Tab::Accept, tr!("drafts-tab-accept")),
    ];
    let before = open.tab;
    ui.add_enabled_ui(!busy, |ui| ui.add(widgets::segmented(&mut open.tab, &tabs)));
    if open.tab != before {
        open.reshow();
        ui.ctx().request_repaint();
        return clicked;
    }
    ui.add_space(ui.tokens().space.stack);
    // It keeps its rows, which can be many, and shows them while it asks for them again.
    if open.tab == Tab::Family {
        if let Some(shown) = open.shown.take() {
            open.family.take(shown);
            // What was typed meanwhile is asked for next.
            ui.ctx().request_repaint();
        }
        let did = family::show(ui, &mut open.family, &revision, busy);
        return clicked.or(did);
    }
    if open.tab == Tab::Generate {
        let did = generate::show(ui, &mut open.generate, &revision);
        return clicked.or(did);
    }
    let shown = match &open.shown {
        Some(Ok(shown)) => shown.clone(),
        Some(Err(why)) => {
            layout::error(ui, why);
            if ui.add(widgets::button(tr!("drafts-check-again"))).clicked() {
                open.reshow();
                ui.ctx().request_repaint();
            }
            return clicked;
        }
        None => {
            let running = open.running.as_ref();
            let did = running.and_then(|r| progress(ui, &r.run, &tr!("drafts-checking")));
            return clicked.or(did);
        }
    };
    let did = match open.tab {
        Tab::Needs => needs::show(ui, &shown),
        Tab::Values => values::show(ui, &mut open.values, &shown, &revision),
        Tab::Review => claims::show(ui, &mut open.claims, &shown, &revision),
        Tab::Family | Tab::Generate => None,
        Tab::Accept => accept::show(ui, &mut open.acknowledged, &shown),
    };
    clicked.or(did)
}

/// How far `run` is, with Cancel.
fn progress(ui: &mut Ui, run: &Background, name: &str) -> Option<Do> {
    ui.add_space(ui.tokens().space.stack);
    layout::text(ui, name);
    run.show_progress(ui, name);
    run.cancel_button(ui).then_some(Do::Stop)
}

/// Says how many rows of `count` aren't shown.
fn more(ui: &mut Ui, count: usize) {
    if count > ROWS {
        layout::muted(ui, tr!("inspection-more", count = count - ROWS));
    }
}

/// A scrolled list that takes the rest of the window but `below`.
fn scrolled<R>(ui: &mut Ui, salt: &str, height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::ScrollArea::vertical()
        .id_salt(salt)
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, add)
        .inner
}
