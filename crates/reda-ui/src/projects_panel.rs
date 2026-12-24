//! The Projects panel: the open Project's Documents, Output Jobs and Library folders on
//! one line each, in three sections.
//!
//! The panel only reads the Project. Every change is a Command it pushes for the window
//! to run after the frame; what needs the window (a folder picker, the file manager, a
//! dialog) comes back as a [`ProjectsAction`]. The search, renaming and the dragged Sheet
//! are the panel's own UI state, kept in egui's memory while the Project is open;
//! [`settle`] ends what a hidden panel cannot.
//!
//! What a row, a menu, a key or a drag does is in [`actions`], what the search finds in
//! [`filter`], and the dialogs in [`dialogs`]. The rows themselves are
//! [`widgets::item_row`].

mod actions;
mod dialogs;
mod filter;

use std::ops::Range;
use std::path::{Path, PathBuf};

use egui::{
    Event, EventFilter, FocusDirection, Id, Key, Modifiers, Popup, Pos2, Rect, Response, Role,
    Sense, Ui, WidgetInfo, pos2, vec2,
};
use reda_engine::model::{DocumentEntry, DocumentKind, Project, Scope, Uuid};
use serde_json::{Value, json};

use self::actions::{Action, Target};
pub use self::dialogs::register as register_dialogs;
use self::filter::Filter;
use crate::layout::PanelId;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::widgets::{self, Glyph, ItemRow, ItemRowResponse, Tooltip as _, TooltipText};
use crate::{a11y, icons, settings, tr};

/// What the panel asks of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectsAction {
    /// Pick a folder to add as a Project Library.
    AddLibraryFolder,
    /// Show a folder in the OS file manager.
    ShowInFolder(PathBuf),
    /// Open an Output Job's dialog.
    EditJob(Uuid),
    /// Run an Output Job.
    RunJob(Uuid),
    /// Run every Output Job (`output.job.run_all`).
    RunAllJobs,
    /// Open the Project Settings dialog.
    ProjectSettings,
    /// Open the Board Setup dialog.
    BoardSetup,
    /// Pick a file to relink a missing Document to.
    Relink(Uuid),
    /// Open the Package Project dialog.
    Package,
}

/// The panel's own UI state.
#[derive(Clone, Debug, Default)]
struct PanelState {
    /// The Project the rest is about ([`about`]); another one, or the same one opened
    /// again, starts afresh.
    about: Option<(Uuid, u64)>,
    renaming: Option<Renaming>,
    new_pcb: Option<(Uuid, crate::new_project::NewPcbForm)>,
    /// What is typed in the search field, while it is open.
    search: Option<String>,
    /// Focus the search field on its first frame.
    focus_search: bool,
    /// The Filter Project button, which gets the focus back from the search.
    filter_button: Option<Id>,
    /// The item to bring into view when it is next drawn.
    scroll_to: Option<Id>,
    /// The open menu: the id of what it belongs to, and where it hangs.
    menu: Option<(Id, Place)>,
    /// The blank area was right-clicked here: the Project's menu opens there.
    blank_menu: Option<Pos2>,
}

/// A Document being renamed.
#[derive(Clone, Debug)]
struct Renaming {
    document: Uuid,
    /// The name typed so far.
    text: String,
    /// Its field has not been drawn yet, and takes the keyboard when it is.
    fresh: bool,
    /// How many times [`settle`] may still find it: once after each time its field is
    /// drawn, and once more for the frame it was asked for in, before there is a field.
    grace: u8,
}

impl Renaming {
    /// The params `document.rename` takes the typed name with; `None` for an empty name
    /// or the one the Document has, and when the Project no longer has the Document.
    fn params(&self, project: &Project) -> Option<Value> {
        let title = self.text.trim();
        let entry = project.document(self.document)?;
        (!title.is_empty() && title != entry.title)
            .then(|| json!({"document": self.document, "title": title}))
    }
}

/// Where a menu hangs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// Where the pointer was when it opened.
    Pointer,
    /// Below its row: a key opened it.
    Below,
    /// At a place that is not on its row.
    At(Pos2),
}

/// The payload of a dragged Sheet.
struct DraggedSheet(Uuid);

fn state_id() -> Id {
    Id::NULL.with("projects-panel")
}

/// The id of the row of a Document, a job, a folder or the Project, which stays its own
/// however the list is filtered or scrolled.
fn item_id(item: impl std::hash::Hash + std::fmt::Debug) -> Id {
    Id::NULL.with(("projects-item", item))
}

/// The id of a Library folder's row, apart from the rest: its path may read "libraries".
fn folder_id(path: &str) -> Id {
    item_id(("folder", path))
}

/// What the panel's state is about: the open Project, and which opening of it.
fn about(shell: &Shell) -> Option<(Uuid, u64)> {
    let project = shell.engine().project()?;
    Some((project.uuid(), shell.project_changes()))
}

/// The panel's state, while it is about the Project that is open now.
fn state(ctx: &egui::Context, shell: &Shell) -> Option<PanelState> {
    ctx.data(|d| d.get_temp::<PanelState>(state_id()))
        .filter(|state| state.about.is_some() && state.about == about(shell))
}

/// Whether one of the panel's dialogs is open. Mod+Z then uses the Project stack.
pub fn dialog_open(ctx: &egui::Context, shell: &Shell) -> bool {
    state(ctx, shell).is_some_and(|s| s.dialog_open())
}

/// Ends what the panel left open, once a frame's panels are drawn and its Commands have
/// run, whether or not the panel was among them. The state of a Project that is closed
/// goes. A rename whose field is gone, because its section closed or the panel was
/// hidden, takes the typed name as a click elsewhere does: the params for
/// `document.rename` come back. When the Document is gone, so is its new name.
pub fn settle(ctx: &egui::Context, shell: &Shell) -> Option<Value> {
    let Some(mut state) = state(ctx, shell) else {
        ctx.data_mut(|d| d.remove_temp::<PanelState>(state_id()));
        return None;
    };
    let renaming = state.renaming.as_mut()?;
    let project = shell.engine().project()?;
    let mut params = None;
    if project.document(renaming.document).is_none() {
        state.renaming = None;
    } else if renaming.grace > 0 {
        renaming.grace -= 1;
        if renaming.fresh {
            ctx.request_repaint();
        }
    } else {
        params = renaming.params(project);
        state.renaming = None;
    }
    ctx.data_mut(|d| d.insert_temp(state_id(), state));
    params
}

impl PanelState {
    fn dialog_open(&self) -> bool {
        self.new_pcb.is_some()
    }
}

/// Commands the panel wants run, in order.
type Commands = Vec<(&'static str, Value)>;

/// Draws the panel. Commands go into `commands`; anything else comes back.
pub fn show(ui: &mut Ui, shell: &Shell, commands: &mut Commands) -> Option<ProjectsAction> {
    let Some(project) = shell.engine().project() else {
        ui.weak(tr!("projects-none"));
        return None;
    };
    let mut state = state(ui.ctx(), shell).unwrap_or_else(|| PanelState {
        about: about(shell),
        ..PanelState::default()
    });
    let mut panel = Panel {
        shell,
        project,
        dirty: shell.engine().dirty_scopes(),
        state: &mut state,
        commands,
        action: None,
        order: Vec::new(),
        menu_open: Popup::is_any_open(ui.ctx()),
        focus_last: None,
    };
    panel.show(ui);
    panel.new_pcb(ui.ctx());
    let action = panel.action.take();
    ui.data_mut(|d| d.insert_temp(state_id(), state));
    action
}

/// The three sections, by what their open state is kept under.
const DESIGN: &str = "design";
const JOBS: &str = "jobs";
const LIBRARIES: &str = "libraries";

/// Whether the section `key` is open; a search opens every section without changing it.
fn section_open(ui: &Ui, key: &'static str) -> bool {
    ui.data_mut(|d| *d.get_persisted_mut_or(section_id(key), true))
}

fn set_section_open(ui: &Ui, key: &'static str, open: bool) {
    ui.data_mut(|d| d.insert_persisted(section_id(key), open));
}

fn section_id(key: &'static str) -> Id {
    Id::NULL.with(("projects-open", key))
}

/// What the panel lists: the Project's items in display order, those the search leaves.
struct List {
    documents: Vec<DocumentLine>,
    jobs: Vec<JobLine>,
    folders: Vec<FolderLine>,
}

struct DocumentLine {
    entry: DocumentEntry,
    missing: bool,
    /// Its place in the Project's Document list, from 1.
    position: usize,
    /// A present Sheet's number among the present Sheets, and how many there are: what
    /// its title block, the PDF and Port cross-references call it.
    sheet: Option<(usize, usize)>,
    found: Vec<Range<usize>>,
}

struct JobLine {
    uuid: Uuid,
    name: String,
    /// Its PCB Document is gone.
    broken: bool,
    found: Vec<Range<usize>>,
}

struct FolderLine {
    path: String,
    found: Vec<Range<usize>>,
}

impl List {
    /// The PCB Document comes first, then the Sheets, jobs and folders in their own
    /// order. Numbers are worked out before anything is filtered.
    fn new(project: &Project, filter: &Filter) -> List {
        let sheets: Vec<Uuid> = (project.documents())
            .filter(|d| d.kind == DocumentKind::Schematic)
            .map(|d| d.uuid)
            .collect();
        let mut documents: Vec<DocumentLine> = (project.document_list().into_iter().enumerate())
            .filter_map(|(index, listed)| {
                let found = filter.find(&listed.entry.title)?;
                let sheet = sheets.iter().position(|s| *s == listed.entry.uuid);
                Some(DocumentLine {
                    missing: listed.missing,
                    position: index + 1,
                    sheet: sheet.map(|at| (at + 1, sheets.len())),
                    found,
                    entry: listed.entry,
                })
            })
            .collect();
        documents.sort_by_key(|d| d.entry.kind != DocumentKind::Pcb);
        let jobs = (project.output_jobs())
            .filter_map(|job| {
                Some(JobLine {
                    uuid: job.uuid,
                    found: filter.find(&job.name)?,
                    name: job.name.clone(),
                    broken: settings::output_job::broken(project, job.uuid),
                })
            })
            .collect();
        let folders = (project.props().libraries.iter())
            .filter_map(|path| {
                Some(FolderLine {
                    found: filter.find(path)?,
                    path: path.clone(),
                })
            })
            .collect();
        List {
            documents,
            jobs,
            folders,
        }
    }

    fn is_empty(&self) -> bool {
        self.documents.is_empty() && self.jobs.is_empty() && self.folders.is_empty()
    }

    /// The first item's row in the sections that are `open`.
    fn first(&self, open: impl Fn(&'static str) -> bool) -> Option<Id> {
        let document = self.documents.first().map(|d| item_id(d.entry.uuid));
        let job = self.jobs.first().map(|j| item_id(j.uuid));
        let folder = self.folders.first().map(|f| folder_id(&f.path));
        [(DESIGN, document), (JOBS, job), (LIBRARIES, folder)]
            .into_iter()
            .find_map(|(key, first)| first.filter(|_| open(key)))
    }
}

struct Panel<'a> {
    shell: &'a Shell,
    project: &'a Project,
    dirty: Vec<Scope>,
    state: &'a mut PanelState,
    commands: &'a mut Commands,
    action: Option<ProjectsAction>,
    /// The headings and rows drawn so far, top to bottom: what the arrow keys walk.
    order: Vec<Id>,
    /// A menu was open as the frame began, so its keys are the menu's.
    menu_open: bool,
    /// Gets the keyboard once every row is drawn: a click takes it from any row drawn after
    /// the button that was clicked.
    focus_last: Option<Id>,
}

impl Panel<'_> {
    fn run(&mut self, id: &'static str, params: Value) {
        self.commands.push((id, params));
    }

    fn folder(&self) -> Option<PathBuf> {
        self.shell.engine().location().map(Path::to_path_buf)
    }

    /// The position of `document` in the Project's Document list, missing Documents
    /// included: what `document.reorder` takes, and the Document's number less one.
    fn index(&self, document: Uuid) -> usize {
        (self.project.props().documents.iter())
            .position(|d| *d == document)
            .unwrap_or_default()
    }

    /// The full path of `document`'s file.
    fn file_path(&self, document: &DocumentEntry) -> String {
        let file = document.file_name();
        match self.folder() {
            Some(folder) => reda_engine::fs::display_path(&folder.join(file)),
            None => file,
        }
    }

    /// The Document whose tab is active, when the Project lists it.
    fn active(&self) -> Option<Uuid> {
        (self.shell.layout().active_document()).filter(|d| self.project.document(*d).is_some())
    }

    fn show(&mut self, ui: &mut Ui) {
        if !self.menu_open {
            self.state.menu = None;
        }
        let project_menu = self.keys(ui);
        let scroll_to = self.state.scroll_to;
        // The first section's hairline keeps its own distance from the header.
        widgets::rows(ui, |ui| {
            let to_first = self.header(ui, project_menu);
            let filter = Filter::new(self.state.search.as_deref().unwrap_or_default());
            let list = List::new(self.project, &filter);
            if to_first {
                // Down or Enter in the field goes to the first result, and does nothing
                // to it.
                ui.input_mut(|i| {
                    i.consume_key(Modifiers::NONE, Key::ArrowDown);
                    i.consume_key(Modifiers::NONE, Key::Enter);
                });
                let searching = filter.is_active();
                let first = list.first(|key| searching || section_open(ui, key));
                // With every section closed the first line is a heading.
                let none = if searching {
                    search_id()
                } else {
                    item_id(DESIGN)
                };
                self.focus_item(ui, first.unwrap_or(none));
            }
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show_viewport(ui, |ui, viewport| {
                    self.blank(ui, viewport);
                    self.sections(ui, &list, filter.is_active());
                });
        });
        // An item that was to come into view and is not in the list never will.
        if scroll_to.is_some() && self.state.scroll_to == scroll_to {
            self.state.scroll_to = None;
        }
        if let Some(id) = self.focus_last.take() {
            ui.memory_mut(|m| m.request_focus(id));
        }
        self.arrows(ui);
    }

    /// The keys of the panel itself: `/` opens the search and Escape ends it. Says
    /// whether the menu key asks for the Project's menu, with no item focused.
    fn keys(&mut self, ui: &Ui) -> bool {
        let ctx = ui.ctx();
        let free = self.shell.panel_focused(PanelId::Projects)
            && !self.menu_open
            && self.state.renaming.is_none()
            && !self.state.dialog_open()
            && ui.memory(|m| m.allows_interaction(ui.layer_id()));
        if !free {
            return false;
        }
        if self.state.search.is_some()
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.end_search(ui);
        }
        if ctx.text_edit_focused() {
            return false;
        }
        if ui.input_mut(take_slash) {
            self.start_search();
        }
        ui.memory(|m| m.focused().is_none()) && ui.input_mut(widgets::take_menu_key)
    }

    fn start_search(&mut self) {
        self.state.search.get_or_insert_default();
        self.state.focus_search = true;
    }

    /// Ends the search: the sections are as they were before it.
    fn end_search(&mut self, ui: &Ui) {
        self.state.search = None;
        if let Some(button) = self.state.filter_button {
            ui.memory_mut(|m| m.request_focus(button));
        }
    }

    /// Gives an item the keyboard and brings it into view.
    fn focus_item(&mut self, ui: &Ui, id: Id) {
        ui.memory_mut(|m| m.request_focus(id));
        self.state.scroll_to = Some(id);
    }

    /// Shows the active Document's row and gives it the keyboard. Its tab stays as it is.
    fn reveal(&mut self, ui: &Ui, document: Uuid) {
        self.state.search = None;
        set_section_open(ui, DESIGN, true);
        self.focus_item(ui, item_id(document));
        self.focus_last = Some(item_id(document));
    }

    /// The Project's name with Filter Project and Reveal active Document, or the search
    /// field in their place. Says whether the search asks for its first result.
    fn header(&mut self, ui: &mut Ui, menu_key: bool) -> bool {
        let t = ui.tokens();
        let side = t.row_height();
        let id = item_id("project");
        let at = ui.cursor().min;
        let row = Rect::from_min_size(at, vec2(ui.available_width(), t.control_height()));
        // Buttons from the far end, `n` of them.
        let button = |n: usize| {
            let right = row.right() - side * n as f32;
            Rect::from_center_size(
                pos2(right - side / 2.0, row.center().y),
                egui::Vec2::splat(side),
            )
        };
        let mut to_first = false;
        let anchor = if self.state.search.is_some() {
            ui.allocate_space(row.size());
            // Under the field: what the Project's menu belongs to while the name is away.
            let anchor = ui.interact(row, id, Sense::CLICK);
            to_first = self.search_field(ui, row.with_max_x(button(1).left() - t.space.gap / 2.0));
            let clear = widgets::glyph_button(Glyph::Close).side(side).muted(true);
            let clear = put(ui, button(1), "clear", clear).tooltip(tr!("projects-clear-filter"));
            let name = tr!("projects-clear-filter");
            a11y::name(&clear, Role::Button, true, &name, None, None);
            if clear.clicked() {
                self.end_search(ui);
            }
            anchor
        } else {
            let name = self.project.props().name.clone();
            let dirty = self.dirty.contains(&Scope::Project);
            let mut status = Vec::new();
            if dirty {
                status.push(tr!("projects-unsaved-changes"));
            }
            if let Some(folder) = self.folder() {
                status.push(reda_engine::fs::display_path(&folder));
            }
            let shown = widgets::item_row(id, "panel_projects", &name)
                .title(2.0 * side)
                .dirty(dirty)
                .lit(self.lit(id))
                .description(status.join("\n"))
                .show(ui);
            self.item(ui, &shown, &name, &status);
            let filter = widgets::glyph_button(Glyph::Search).side(side).muted(true);
            let filter = put(ui, button(1), "filter", filter);
            self.state.filter_button = Some(filter.id);
            let filter = filter.tooltip_key(tr!("projects-filter"), "/");
            let name = tr!("projects-filter");
            a11y::name(&filter, Role::Button, true, &name, None, Some("/"));
            if filter.clicked() {
                self.start_search();
            }
            shown.response
        };

        let active = self.active();
        let reveal = widgets::glyph_button(Glyph::Locate)
            .side(side)
            .muted(true)
            .enabled(active.is_some());
        let reveal = put(ui, button(0), "reveal", reveal);
        let reveal = match active {
            Some(_) => reveal.tooltip(tr!("projects-reveal")),
            None => reveal.tooltip_titled(tr!("projects-reveal"), tr!("projects-reveal-none")),
        };
        let name = tr!("projects-reveal");
        a11y::name(&reveal, Role::Button, active.is_some(), &name, None, None);
        if reveal.clicked()
            && let Some(document) = active
        {
            self.reveal(ui, document);
        }

        let invoker = match self.state.search {
            Some(_) => search_id(),
            None => id,
        };
        self.menu(ui, &Target::Project, &anchor, None, invoker, menu_key);
        to_first
    }

    fn search_field(&mut self, ui: &mut Ui, rect: Rect) -> bool {
        let Some(query) = &mut self.state.search else {
            return false;
        };
        let field = widgets::text_field(query)
            .search()
            .hint(tr!("projects-filter-hint"))
            .id(search_id())
            .width(rect.width());
        let field = put(ui, rect, "search", field);
        field.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, tr!("projects-filter")));
        if std::mem::take(&mut self.state.focus_search) {
            field.request_focus();
        }
        let (down, enter) =
            ui.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::Enter)));
        // Enter ends a one-line edit.
        (down && field.has_focus()) || (enter && (field.has_focus() || field.lost_focus()))
    }

    /// The room under the rows: a right-click there opens the Project's menu. It lies
    /// under everything in the list.
    fn blank(&mut self, ui: &Ui, viewport: Rect) {
        let rect = Rect::from_min_size(ui.max_rect().min + viewport.min.to_vec2(), viewport.size());
        let blank = ui.interact(rect, item_id("blank"), Sense::CLICK);
        if blank.secondary_clicked() {
            self.state.blank_menu = blank.interact_pointer_pos();
            ui.ctx().request_repaint();
        }
    }

    fn sections(&mut self, ui: &mut Ui, list: &List, searching: bool) {
        if searching && list.is_empty() {
            self.no_matches(ui);
            return;
        }
        if !searching || !list.documents.is_empty() {
            self.design(ui, &list.documents, searching);
        }
        if !searching || !list.jobs.is_empty() {
            self.jobs(ui, &list.jobs, searching);
        }
        if !searching || !list.folders.is_empty() {
            self.libraries(ui, &list.folders, searching);
        }
    }

    fn no_matches(&mut self, ui: &mut Ui) {
        let t = ui.tokens();
        ui.add_space(t.space.section);
        ui.vertical_centered(|ui| {
            ui.add(widgets::form_name(tr!("projects-no-matches")));
            ui.add_space(t.space.row_y);
            if ui
                .add(widgets::link(tr!("projects-clear-filter")))
                .clicked()
            {
                self.end_search(ui);
            }
        });
    }

    /// A section's heading with its menu and, for Design, its action. Says whether the
    /// section is open. A click, Enter, or the arrow key that way opens and closes it.
    fn heading(
        &mut self,
        ui: &mut Ui,
        (key, target): (&'static str, Target),
        title: String,
        (count, counted): (usize, String),
        searching: bool,
    ) -> bool {
        let id = item_id(key);
        let mut open = searching || section_open(ui, key);
        let mut heading = widgets::item_heading(id, title, open, count)
            .description(counted)
            .lit(self.lit(id));
        if target == Target::Design {
            let add = widgets::inline_action(tr!("projects-sheet"), tr!("projects-add-sheet"));
            heading = heading.action(add.glyph(Glyph::Plus));
        }
        let (response, add) = heading.show(ui);
        self.enter_order(&response);
        if response.clicked() {
            response.request_focus();
        }
        let arrows = response.has_focus() && !self.menu_open;
        let (left, right) = ui.input(|i| {
            (
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
            )
        });
        // Enter and Space are the open menu's, though the heading still has the keyboard.
        let by_pointer = response.clicked_by(egui::PointerButton::Primary);
        let pressed = by_pointer || (response.clicked() && !self.menu_open);
        let toggled = pressed || (arrows && if open { left } else { right });
        if toggled && !searching {
            open = !open;
            set_section_open(ui, key, open);
        }
        if let Some(add) = &add {
            let add = add.clone().tooltip(tr!("projects-add-sheet"));
            if add.clicked() {
                self.act(ui, Action::AddSheet);
            }
        }
        self.menu(ui, &target, &response, add.as_ref(), id, false);
        open
    }

    fn design(&mut self, ui: &mut Ui, documents: &[DocumentLine], searching: bool) {
        let count = documents.len();
        let counted = tr!("projects-count-documents", count = count);
        let heading = (DESIGN, Target::Design);
        let title = tr!("projects-design");
        if !self.heading(ui, heading, title, (count, counted), searching) {
            let unsaved = (documents.iter())
                .filter(|d| self.dirty.contains(&Scope::Document(d.entry.uuid)))
                .count();
            let missing = documents.iter().filter(|d| d.missing).count();
            let mut parts = Vec::new();
            if unsaved > 0 {
                parts.push(tr!("projects-unsaved-count", count = unsaved));
            }
            if missing > 0 {
                parts.push(tr!("projects-missing-count", count = missing));
            }
            if !parts.is_empty() {
                widgets::item_note(ui, parts.join(" · "), true);
            }
            return;
        }
        if documents.is_empty() {
            widgets::item_note(ui, tr!("projects-no-documents"), false);
        }
        let numbers: Vec<String> = (documents.iter())
            .map(|d| format!("#{}", d.position))
            .collect();
        let width = ItemRow::number_column(ui, numbers.iter().map(String::as_str));
        // "Sheet" goes from every row or from none.
        let long = (documents.iter())
            .filter(|d| d.sheet.is_some())
            .all(|d| self.document_row(d, width, true).fits(ui));
        for document in documents {
            self.document(ui, document, width, long);
        }
    }

    /// The row of a Document, with the longer form of its Sheet number or the shorter.
    fn document_row<'d>(&self, line: &'d DocumentLine, width: f32, long: bool) -> ItemRow<'d> {
        let (document, position) = (&line.entry, line.position);
        let marked = self.shell.highlighted_sheets().contains(&document.uuid);
        let mut row = widgets::item_row(
            item_id(document.uuid),
            icons::document_icon(document.kind),
            &document.title,
        )
        .number(
            format!("#{position}"),
            tr!("projects-position", position = position),
            width,
        )
        .found(&line.found)
        .dirty(self.dirty.contains(&Scope::Document(document.uuid)))
        .mark(marked.then_some("net"))
        .active(self.active() == Some(document.uuid))
        .muted(line.missing)
        .lit(self.lit(item_id(document.uuid)));
        if let Some((number, count)) = line.sheet {
            let short = format!("{number}/{count}");
            let text = match long {
                true => tr!("projects-sheet-fraction", fraction = short),
                false => short,
            };
            let spoken = tr!("projects-sheet-number", number = number, count = count);
            row = row.trailing(text, spoken).sense(Sense::click_and_drag());
        }
        if line.missing {
            let name = tr!("projects-relink-name", name = document.title.as_str());
            row = (row.warning()).action(widgets::inline_action(tr!("projects-relink"), name));
        }
        row
    }

    fn document(&mut self, ui: &mut Ui, line: &DocumentLine, width: f32, long: bool) {
        let document = &line.entry;
        if (self.state.renaming.as_ref()).is_some_and(|r| r.document == document.uuid) {
            self.rename(ui, line, width);
            return;
        }
        let path = self.file_path(document);
        let mut status = Vec::new();
        if line.missing {
            status.push(tr!("projects-missing"));
            status.push(tr!("projects-missing-path", path = path));
        } else {
            if self.dirty.contains(&Scope::Document(document.uuid)) {
                status.push(tr!("projects-unsaved-changes"));
            }
            if self.shell.highlighted_sheets().contains(&document.uuid) {
                status.push(match &self.shell.highlight().net {
                    Some(net) => tr!("projects-holds-net", net = net.as_str()),
                    None => tr!("projects-holds-highlighted"),
                });
            }
            status.push(path);
        }
        let row = self.document_row(line, width, long);
        let shown = row.description(status.join("\n")).show(ui);
        self.item(ui, &shown, &document.title, &status);
        let row = &shown.response;
        if document.kind == DocumentKind::Schematic {
            self.drag(ui, row, document.uuid, !line.missing);
        }
        if !line.missing && self.opened(ui, row) {
            self.act(ui, Action::Open(document.uuid));
        }
        if let Some(relink) = &shown.action {
            let hint = tr!("projects-relink-hint", name = document.title.as_str());
            if relink.clone().tooltip(hint).clicked() {
                self.act(ui, Action::Relink(document.uuid));
            }
        }
        let target = match (line.missing, document.kind) {
            (true, _) => Target::Missing(document.uuid),
            (false, DocumentKind::Schematic) => Target::Sheet(document.uuid),
            (false, DocumentKind::Pcb) => Target::Pcb(document.uuid),
        };
        self.menu(ui, &target, row, shown.action.as_ref(), row.id, false);
    }

    /// Dragging a Sheet onto another puts it in that one's place.
    fn drag(&mut self, ui: &Ui, row: &Response, sheet: Uuid, draggable: bool) {
        if draggable && row.dragged() {
            row.dnd_set_drag_payload(DraggedSheet(sheet));
        }
        if let Some(dragged) = row.dnd_hover_payload::<DraggedSheet>()
            && dragged.0 != sheet
        {
            // Where it lands: before this Sheet when it comes from below, else after.
            let (rect, t) = (row.rect, ui.tokens());
            let y = match self.index(dragged.0) > self.index(sheet) {
                true => rect.top(),
                false => rect.bottom(),
            };
            let stroke = egui::Stroke::new(t.stroke.accent_line, t.color.accent.text);
            ui.painter().hline(rect.x_range(), y, stroke);
        }
        if let Some(dragged) = row.dnd_release_payload::<DraggedSheet>() {
            self.act(ui, Action::MoveOnto(dragged.0, sheet));
        }
    }

    /// The row of the Document being renamed: Enter, or a click elsewhere, takes the name
    /// typed and Escape leaves the old one.
    fn rename(&mut self, ui: &mut Ui, line: &DocumentLine, width: f32) {
        let document = &line.entry;
        let row = self.document_row(line, width, false);
        let Some(renaming) = &mut self.state.renaming else {
            return;
        };
        renaming.grace = 1;
        let text = &mut renaming.text;
        let field = row.show_edited(ui, |ui| {
            ui.add(widgets::text_field(text).width(f32::INFINITY))
        });
        let name = tr!("projects-rename-field", name = document.title.as_str());
        field.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, name.clone()));
        if std::mem::take(&mut renaming.fresh) {
            field.request_focus();
            // All of the name is selected, so that typing replaces it.
            let end = egui::text::CCursor::new(text.chars().count());
            let all = egui::text::CCursorRange::two(egui::text::CCursor::default(), end);
            let mut edit =
                egui::text_edit::TextEditState::load(ui.ctx(), field.id).unwrap_or_default();
            edit.cursor.set_char_range(Some(all));
            edit.store(ui.ctx(), field.id);
        }
        let id = item_id(document.uuid);
        if self.state.scroll_to == Some(id) {
            field.scroll_to_me(None);
            self.state.scroll_to = None;
        }
        if field.lost_focus() {
            let (cancelled, entered) =
                ui.input(|i| (i.key_pressed(Key::Escape), i.key_pressed(Key::Enter)));
            let renamed = renaming.params(self.project).filter(|_| !cancelled);
            self.state.renaming = None;
            if let Some(params) = renamed {
                self.run("document.rename", params);
            }
            if cancelled || entered {
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
    }

    fn jobs(&mut self, ui: &mut Ui, jobs: &[JobLine], searching: bool) {
        let count = jobs.len();
        let counted = tr!("projects-count-jobs", count = count);
        let title = tr!("projects-output-jobs");
        if !self.heading(ui, (JOBS, Target::Jobs), title, (count, counted), searching) {
            return;
        }
        if jobs.is_empty() {
            widgets::item_note(ui, tr!("projects-no-jobs"), false);
        }
        for job in jobs {
            let (id, run) = (item_id(job.uuid), Action::RunJob(job.uuid));
            let refused = self.refusal(&run);
            let status: Vec<String> = refused.iter().cloned().collect();
            let name = tr!("projects-run-job-name", job = job.name.as_str());
            let inline = widgets::inline_action(tr!("projects-run"), name)
                .glyph(Glyph::Run)
                .enabled(refused.is_none());
            let mut row = widgets::item_row(id, "output_run", &job.name)
                .found(&job.found)
                .muted(job.broken)
                .lit(self.lit(id))
                .description(status.join("\n"))
                .action_on_demand(inline);
            if job.broken {
                row = row.warning();
            }
            let shown = row.show(ui);
            self.item(ui, &shown, &job.name, &status);
            if self.opened(ui, &shown.response) {
                self.act(ui, Action::EditJob(job.uuid));
            }
            if let Some(inline) = &shown.action {
                let hint = refused.unwrap_or_else(|| tr!("projects-run-job"));
                if inline.clone().tooltip(hint).clicked() {
                    self.act(ui, run);
                }
            }
            let target = Target::Job(job.uuid);
            self.menu(
                ui,
                &target,
                &shown.response,
                shown.action.as_ref(),
                id,
                false,
            );
        }
    }

    fn libraries(&mut self, ui: &mut Ui, folders: &[FolderLine], searching: bool) {
        let count = folders.len();
        let counted = tr!("projects-count-folders", count = count);
        let heading = (LIBRARIES, Target::Libraries);
        let title = tr!("projects-libraries");
        if !self.heading(ui, heading, title, (count, counted), searching) {
            return;
        }
        if folders.is_empty() {
            widgets::item_note(ui, tr!("projects-no-libraries"), false);
        }
        for folder in folders {
            let id = folder_id(&folder.path);
            let shown = widgets::item_row(id, "panel_library", &folder.path)
                .found(&folder.found)
                .lit(self.lit(id))
                .show(ui);
            self.item(ui, &shown, &folder.path, &[]);
            let target = Target::Folder(folder.path.clone());
            self.menu(ui, &target, &shown.response, None, id, false);
        }
    }

    /// Whether a double-click or Enter asks to open the item of `row`.
    fn opened(&self, ui: &Ui, row: &Response) -> bool {
        let entered = row.has_focus() && !self.menu_open;
        row.double_clicked() || (entered && ui.input(|i| i.key_pressed(Key::Enter)))
    }

    /// Whether the menu of the item `id` is open: the item is outlined.
    fn lit(&self, id: Id) -> bool {
        self.state.menu.is_some_and(|(of, _)| of == id)
    }

    /// Takes a row or a heading into the order the arrow keys walk, and brings it into
    /// view when that was asked for.
    fn enter_order(&mut self, response: &Response) {
        self.order.push(response.id);
        if self.state.scroll_to == Some(response.id) {
            response.scroll_to_me(None);
            self.state.scroll_to = None;
        }
    }

    /// What every row does: a click gives it the keyboard, and hovering it, or moving the
    /// keyboard to it, tells its full name and its status. A move of the pointer ends the
    /// keyboard's, which could cover the row pointed at.
    fn item(&mut self, ui: &Ui, shown: &ItemRowResponse, name: &str, status: &[String]) {
        let row = &shown.response;
        self.enter_order(row);
        if row.clicked() {
            row.request_focus();
        }
        if !shown.shortened && status.is_empty() {
            return;
        }
        let by_key = row.has_focus() && a11y::keyboard_leads(ui.ctx());
        let sentence = status.join("\n");
        let text = TooltipText {
            title: name,
            key: None,
            sentence: (!sentence.is_empty()).then_some(&sentence),
        };
        let shown = by_key && !self.menu_open && self.state.menu.is_none();
        widgets::hint(row, shown, text);
    }

    /// The menu of `target`: on a right-click on its row, or on its inline button, and
    /// with the menu key or Shift+F10 while either has the keyboard (or on `menu_key`).
    /// Its row is outlined while it is open. Escape, and choosing an item, give the
    /// keyboard back to `invoker`.
    fn menu(
        &mut self,
        ui: &Ui,
        target: &Target,
        row: &Response,
        inline: Option<&Response>,
        invoker: Id,
        menu_key: bool,
    ) {
        let focused = row.has_focus() || inline.is_some_and(Response::has_focus);
        let asked =
            menu_key || (focused && !self.menu_open && ui.input_mut(widgets::take_menu_key));
        let clicked = row.secondary_clicked() || inline.is_some_and(Response::secondary_clicked);
        let blank = match target {
            Target::Project => self.state.blank_menu.take(),
            _ => None,
        };
        let opening = if clicked {
            Some(Place::Pointer)
        } else if let Some(at) = blank {
            Some(Place::At(at))
        } else {
            asked.then_some(Place::Below)
        };
        let open = self.state.menu.filter(|(of, _)| *of == row.id);
        let Some(place) = opening.or(open.map(|(_, place)| place)) else {
            return;
        };
        let items = |ui: &mut Ui| self.menu_items(ui, target);
        let below = || {
            let menu = widgets::menu_below(row);
            match opening {
                Some(_) => menu.open(),
                None => menu,
            }
        };
        let shown = match place {
            // An inline button lies over its row, so the row alone does not see the click.
            Place::Pointer if inline.is_some() => widgets::row_context_menu(row, items),
            Place::Pointer => widgets::context_menu(row, items),
            Place::Below => below().show(items),
            Place::At(at) => {
                let menu = widgets::menu_below(row).at_position(at);
                match opening {
                    Some(_) => menu.open().show(items),
                    None => menu.show(items),
                }
            }
        };
        let Some(shown) = shown else {
            self.state.menu = None;
            return;
        };
        self.state.menu = Some((row.id, place));
        if opening.is_some() {
            // The menu takes the arrow keys from the widget it hangs from.
            ui.memory_mut(|m| {
                m.request_focus(row.id);
                m.set_focus_lock_filter(row.id, EventFilter::default());
            });
        }
        let escaped = opening.is_none() && ui.input(|i| i.key_pressed(Key::Escape));
        if escaped || shown.inner.is_some() {
            self.state.menu = None;
            ui.memory_mut(|m| m.request_focus(invoker));
        }
        if let Some(action) = shown.inner {
            self.act(ui, action);
        }
    }

    /// Up and Down walk the headings and rows, and Left goes from a row to its heading.
    /// Tab still goes through everything, the inline buttons too.
    fn arrows(&mut self, ui: &Ui) {
        let Some(focused) = ui.memory(|m| m.focused()) else {
            return;
        };
        let Some(at) = self.order.iter().position(|id| *id == focused) else {
            return;
        };
        if self.menu_open || self.state.menu.is_some() {
            return;
        }
        ui.memory_mut(|m| {
            let filter = EventFilter {
                horizontal_arrows: true,
                vertical_arrows: true,
                ..EventFilter::default()
            };
            m.set_focus_lock_filter(focused, filter);
        });
        let headings = [DESIGN, JOBS, LIBRARIES].map(item_id);
        let next = ui.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                Some(self.order.get(at + 1).copied())
            } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                let before = at.checked_sub(1).map(|at| self.order[at]);
                // Above the first line is the search, while it is open.
                Some(before.or(self.state.search.is_some().then(search_id)))
            } else if !headings.contains(&focused) && i.consume_key(Modifiers::NONE, Key::ArrowLeft)
            {
                let above = self.order[..at].iter().rev();
                Some(above.copied().find(|id| headings.contains(id)))
            } else {
                None
            }
        });
        if let Some(next) = next {
            // egui does not move the focus by itself as well.
            ui.memory_mut(|m| m.move_focus(FocusDirection::None));
            if let Some(next) = next {
                self.focus_item(ui, next);
                ui.ctx().request_repaint();
            }
        }
    }
}

fn search_id() -> Id {
    item_id("search")
}

/// Adds `widget` in `rect`, taking no room of `ui`'s own.
fn put(ui: &mut Ui, rect: Rect, salt: &str, widget: impl egui::Widget) -> Response {
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(salt).max_rect(rect));
    child.add(widget)
}

/// Takes a `/`, however the keyboard types it, so that no field gets the character.
fn take_slash(input: &mut egui::InputState) -> bool {
    if input.modifiers.command || input.modifiers.ctrl || input.modifiers.alt {
        return false;
    }
    let before = input.events.len();
    input.events.retain(|event| match event {
        Event::Text(text) => text != "/",
        Event::Key {
            key, pressed: true, ..
        } => *key != Key::Slash,
        _ => true,
    });
    input.events.len() != before
}
