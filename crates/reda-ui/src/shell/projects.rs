//! Opening, creating and showing Projects: recent Projects, opening in place, the saved
//! view (`.reda/view.json`), the layout a Project starts with, missing Documents and the
//! fonts the engine loads.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use reda_engine::command::UserDirs;

use super::*;
use crate::inspection::Unopened;
use crate::interrupted_save::InterruptedSave;

/// How often the Start page looks at the recent Projects again.
const RECENT_INTERVAL: Duration = Duration::from_secs(1);

/// The recent Projects the Start page shows.
pub(super) struct Recent {
    shown: Vec<RecentProject>,
    /// When they were read, or last asked for.
    read: Instant,
    /// The read under way on another thread.
    reading: Option<Receiver<Vec<RecentProject>>>,
}

fn read_recent(dirs: &UserDirs) -> Vec<RecentProject> {
    (state::read(dirs).recent_projects.into_iter())
        .map(|path| RecentProject {
            name: path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            missing: !path.is_file(),
            path,
        })
        .collect()
}

impl Shell {
    /// Shows the file the OS asked a second app to open, when it belongs to the open
    /// Project: a Document file focuses that Document's tab, the Project file or folder
    /// just the window. Anything else is `rejected`, so that app opens it itself.
    pub fn open_in_place(&mut self, path: &Path) -> Result<(), CommandError> {
        let document = document_file(path);
        let project = match &document {
            Some(_) => path.parent().unwrap_or(path),
            None => path,
        };
        let wanted = store::resolve_project_file(project);
        let same = |a: &Path, b: &Path| match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        if !self.project_file().is_some_and(|open| same(&open, &wanted)) {
            return Err(CommandError::rejected(format!(
                "{} is not in the open Project",
                path.display()
            )));
        }
        if let Some((stem, kind)) = document {
            let uuid = self.engine.project().and_then(|p| {
                p.documents()
                    .find(|d| d.kind == kind && d.name == stem)
                    .map(|d| d.uuid)
            });
            let Some(uuid) = uuid else {
                return Err(CommandError::not_found(format!(
                    "the open Project has no Document {}",
                    path.display()
                )));
            };
            self.run("document.open", json!({ "document": uuid }))?;
        }
        Ok(())
    }

    /// The recent Projects from `state.json`, newest first.
    pub fn recent_projects(&self) -> Vec<RecentProject> {
        self.engine.user_dirs().map(read_recent).unwrap_or_default()
    }

    /// [`Shell::recent_projects`] for the Start page, which shows them every frame: read
    /// again on another thread every [`RECENT_INTERVAL`], as looking for each Project's
    /// file can take long on a slow disk.
    pub(crate) fn recent_shown(&mut self) -> Vec<RecentProject> {
        let Some(dirs) = self.engine.user_dirs() else {
            return Vec::new();
        };
        let now = Instant::now();
        let recent = self.recent.get_or_insert_with(|| Recent {
            shown: read_recent(dirs),
            read: now,
            reading: None,
        });
        if let Some(read) = recent.reading.as_ref().map(|r| r.try_recv()) {
            match read {
                Ok(shown) => {
                    recent.shown = shown;
                    recent.read = now;
                    recent.reading = None;
                }
                Err(TryRecvError::Disconnected) => recent.reading = None,
                Err(TryRecvError::Empty) => {}
            }
        } else if now.duration_since(recent.read) >= RECENT_INTERVAL {
            let (send, read) = std::sync::mpsc::channel();
            let dirs = dirs.clone();
            let thread = std::thread::Builder::new().name("recent-projects".into());
            let started = thread.spawn(move || {
                let _ = send.send(read_recent(&dirs));
            });
            recent.read = now;
            recent.reading = started.is_ok().then_some(read);
        }
        recent.shown.clone()
    }

    /// Forgets a recent Project.
    pub fn remove_recent(&mut self, path: &Path) {
        self.recent = None;
        if let Some(dirs) = self.engine.user_dirs()
            && let Err(e) = state::update(dirs, |s| s.recent_projects.retain(|p| p != path))
        {
            self.message = Some(tr!("error-state-file", error = e.to_string()));
        }
    }

    /// Opens the last Project, when the Preferences ask for it. A last Project that is
    /// gone is not reopened, and the status bar says so.
    pub fn reopen_last_project(&mut self) {
        let Some(dirs) = self.engine.user_dirs() else {
            return;
        };
        if !preferences::current(Some(dirs)).general.reopen_last_project {
            return;
        }
        let Some(last) = self.recent_projects().into_iter().next() else {
            return;
        };
        if last.missing {
            self.message = Some(tr!(
                "status-last-project-missing",
                project = last.name.as_str(),
                path = reda_engine::fs::display_path(&last.path)
            ));
            return;
        }
        let _ = self.open_project(&last.path);
    }

    /// Hands the open Project's view state to the [`writer`](Shell::writer) now, as when
    /// it closes.
    pub fn save_view(&mut self) {
        if let Some((folder, bytes)) = self.view_bytes() {
            self.write_view(&folder, bytes);
        }
    }

    /// [`Shell::save_view`] once the view state has stayed unchanged for
    /// [`VIEW_SAVE_DELAY`]. The window calls this every frame.
    pub fn save_view_if_due(&mut self, now: Instant) {
        let Some((folder, bytes)) = self.view_bytes() else {
            return;
        };
        if let Some(bytes) = self.view_saves.poll(bytes, now) {
            self.write_view(&folder, bytes);
        }
    }

    fn write_view(&mut self, folder: &Path, bytes: Vec<u8>) {
        self.writer.write(&view_state::path(folder), bytes.clone());
        self.view_saves.saved(bytes);
    }

    /// What `view.json` keeps of the view `tab`, a board's or Footprint's: its mode,
    /// projection, 2D camera and grid. `None` for a Document with no 3D view.
    pub(super) fn saved_view(&self, tab: &DocumentTab) -> Option<crate::view_state::SavedView> {
        if !self.has_3d(tab.document) {
            return None;
        }
        // The view in use's grid is the Document's in the Grids; the others hold their own.
        let in_use = (self.views_in_use.get(&tab.document)).is_none_or(|t| *t == tab.tab);
        let grids = self.engine.view().get::<Grids>();
        let grid = match (in_use, grids) {
            (true, Some(grids)) => grids.view_of(tab.document),
            _ => tab.own_grid,
        };
        let projection = tab.view3d.map_or(tab.projection, |v| v.aimed().projection);
        Some(
            crate::view_state::SavedView::of(tab.mode, projection).in_2d(tab.camera, grid.picked()),
        )
    }

    /// Puts the saved view `saved` on `tab`: its mode, projection, 2D camera and grid. A
    /// view saved in 3D enters with the tilt, then takes its projection.
    pub(super) fn take_saved_view(
        &self,
        tab: &mut DocumentTab,
        saved: &crate::view_state::SavedView,
    ) {
        tab.mode = saved.mode();
        tab.projection = saved.projection();
        if tab.mode == crate::view3d::ViewMode::ThreeD {
            tab.asks_3d
                .push(crate::view3d::Ask::Projection(tab.projection));
        }
        if saved.camera.is_some() {
            tab.camera = saved.camera;
        }
        let project = self.engine.elements();
        let prefs = preferences::current(self.engine.user_dirs());
        let kind = (self.engine.project())
            .and_then(|p| p.document(tab.document))
            .map(|d| d.kind.into())
            .unwrap_or(crate::bars::DocumentType::Footprint);
        if let Some(step) = saved
            .grid
            .map(|x| grid::Step::new(x, saved.grid_y))
            .filter(|g| {
                grid::row_of(grid::tables_in(&prefs.editing.grid, kind), *g).is_some()
                    || grid::is_board_grid(project, tab.document, *g)
            })
        {
            tab.own_grid = grid::ViewGrid::on(step);
        }
    }

    /// The open Project's folder and its view state as `view.json` bytes.
    pub(super) fn view_bytes(&self) -> Option<(PathBuf, Vec<u8>)> {
        let folder = self.engine.location()?.to_path_buf();
        let project = self.engine.project()?;
        let mut documents = self.closed_views.clone();
        // A closed Footprint keeps its views too, for when it opens again.
        documents.retain(|uuid, view| {
            project.documents().any(|d| d.uuid == *uuid) || !view.views.is_empty()
        });
        // A Document's first open view gives its 2D camera; a board or Footprint keeps
        // each view's own state, and its Show set.
        let mut tabs: Vec<&DocumentTab> = self.documents.iter().collect();
        tabs.sort_by_key(|t| (t.document, t.tab.view_number()));
        for tab in tabs {
            let saved = self.saved_view(tab);
            let view = documents
                .entry(tab.document)
                .or_insert_with(|| DocumentView {
                    camera: tab.camera,
                    layers: tab.layers.clone(),
                    ..DocumentView::default()
                });
            if let Some(saved) = saved {
                view.views.push(saved);
            }
        }
        if let Some(state) = self.engine.view().get::<crate::view3d::View3dState>() {
            for (document, show) in &state.show {
                if let Some(view) = documents.get_mut(document) {
                    view.show = crate::view3d::saved_show(show);
                }
            }
        }
        let grids = self.engine.view().get::<Grids>();
        let working = self.engine.view().get::<WorkingState>();
        for entry in project.documents() {
            let grid = grids.and_then(|g| g.picked.get(&entry.uuid).copied());
            let snap = working.and_then(|w| w.snap.get(&entry.uuid).cloned());
            let filter = working.map(|w| w.filter(entry.uuid)).unwrap_or_default();
            let view = documents.get_mut(&entry.uuid);
            let unchanged = grid.is_none() && snap.is_none() && filter.off.is_empty();
            let view = match view {
                Some(view) => view,
                None if unchanged => continue,
                None => documents.entry(entry.uuid).or_default(),
            };
            view.grid = grid.map(|g| g.x);
            view.grid_y = grid.and_then(|g| g.y_if_not_square());
            view.snap_mode = snap.as_ref().map(|s| s.mode);
            view.gridless = snap.as_ref().is_some_and(|s| s.gridless);
            view.snap_guides = snap.as_ref().map(|s| s.guides);
            view.snap_local_grids = snap.as_ref().map(|s| s.local_grids);
            view.snap_alignment_guides = snap.as_ref().map(|s| s.alignment_guides);
            view.hotspots_off = snap.as_ref().map(|s| {
                (s.hotspots_off.iter())
                    .map(|k| crate::snap::hotspot_name(*k).to_owned())
                    .collect()
            });
            view.selection_filter_off = filter.off.iter().map(|k| k.name().to_owned()).collect();
        }
        if let Some(pcb) = project.pcb() {
            let view = documents.entry(pcb.uuid).or_default();
            view.layers = self.board_view().layers.clone();
            view.units = Some(self.board_view().units);
            view.dxf_folder = self.board_view().dxf_folder.clone();
            // The Show set is kept while the board has no tab open too.
            if view.show.is_none()
                && let Some(state) = self.engine.view().get::<crate::view3d::View3dState>()
                && let Some(show) = state.show.get(&pcb.uuid)
            {
                view.show = crate::view3d::saved_show(show);
            }
        }
        // The settings windows are not kept: their edits do not outlive the window.
        let mut layout = self.layout().clone();
        layout.retain_tabs(|t| !matches!(t, TabKey::Settings(_)));
        let file = ViewFile::new(layout, documents);
        Some((folder, file.encode()))
    }

    /// Opens the Project at `path`, replacing any open one. `path` is its `.reda` file or
    /// folder, or one of its Document files (`.redasch`, `.redapcb`), which opens the
    /// Project with that Document's tab focused.
    pub fn open_project(&mut self, path: &Path) -> Result<(), CommandError> {
        let document = document_file(path);
        let project = match &document {
            Some(_) => path.parent().unwrap_or(path),
            None => path,
        };
        if let Some(dirs) = self.engine.user_dirs()
            && let Some(pid) = recovery::live_instance(dirs, project)
        {
            // Another REDA has it open: that one keeps it, and no recovery is offered.
            let name = store::resolve_project_file(project);
            let name = name.file_stem().unwrap_or_default().to_string_lossy();
            self.message = Some(tr!(
                "error-project-held",
                project = name.as_ref(),
                pid = pid.to_string()
            ));
            return Ok(());
        }
        if let Err(error) = self.run_reporting("project.open", json!({ "path": project })) {
            self.interrupted_save = InterruptedSave::from_error(path.to_owned(), &error);
            self.unopened = Unopened::from_error(project, &error);
            if self.interrupted_save.is_some() || self.unopened.is_some() {
                // The dialog says it.
                self.message = None;
            }
            return Err(error);
        }
        if let Some((stem, kind)) = document {
            let uuid = self.engine.project().and_then(|p| {
                p.documents()
                    .find(|d| d.kind == kind && d.name == stem)
                    .map(|d| d.uuid)
            });
            if let Some(uuid) = uuid {
                self.run_reporting("document.open", json!({ "document": uuid }))?;
            }
        }
        Ok(())
    }

    /// The Fab Presets a new Project can start from (shipped, then the user's) and the
    /// default pick: the last one used, else Generic.
    pub fn fab_preset_choices(&mut self) -> (Vec<reda_engine::model::FabPreset>, String) {
        use reda_engine::commands::fab_preset::PresetListResult;
        let list = self
            .engine
            .run("fab_preset.list", json!({}))
            .ok()
            .and_then(|v| serde_json::from_value::<PresetListResult>(v).ok());
        match list {
            Some(list) => (
                list.presets.into_iter().map(|p| p.preset).collect(),
                list.default,
            ),
            None => (vec![reda_engine::output::generic()], "Generic".to_owned()),
        }
    }

    /// Creates the Project `name` in a new folder inside `folder`, and opens it.
    pub fn new_project(&mut self, folder: &Path, name: &str) -> Result<(), CommandError> {
        self.run_reporting("project.new", json!({ "path": folder, "name": name }))?;
        Ok(())
    }

    /// What follows a `migration.apply`: after a Save As the Project is in another folder,
    /// so its view state, its Recovery Snapshots and the recent Projects follow.
    pub(super) fn after_format_upgrade(&mut self, out: &Value) {
        if out["plan"]["destination"].is_string() {
            self.recorder.opened(&self.engine);
            self.save_view();
            self.impedance_moved.clear();
        }
        self.remember_project();
    }

    /// Puts the open Project at the top of the recent Projects in `state.json`.
    pub(super) fn remember_project(&mut self) {
        self.recent = None;
        if let (Some(dirs), Some(file)) = (self.engine.user_dirs(), self.project_file())
            && let Err(e) = state::update(dirs, |s| s.add_recent_project(&file))
        {
            self.message = Some(tr!("error-state-file", error = e.to_string()));
        }
    }

    /// The open Project's `.reda` file, canonical when it exists.
    pub(super) fn project_file(&self) -> Option<PathBuf> {
        let folder = self.engine.location()?;
        let name = &self.engine.project()?.props().name;
        let file = store::project_file_path(folder, name);
        Some(std::fs::canonicalize(&file).unwrap_or(file))
    }

    /// Shows the open Project as its `view.json` left it, or else in the default layout
    /// with its first sheet in the centre.
    pub(super) fn show_project(&mut self) {
        let Some(project) = self.engine.project() else {
            return;
        };
        let titles: BTreeMap<Uuid, String> = project
            .documents()
            .map(|d| (d.uuid, d.title.clone()))
            .collect();
        let first_sheet = project
            .documents()
            .find(|d| d.kind == DocumentKind::Schematic)
            .map(|d| d.uuid);
        let restored = (self.engine.location())
            .and_then(|folder| view_state::read(&self.writer.files(), folder));
        let (layout, mut views) = match restored {
            Some(file) => {
                let mut layout = file.layout;
                layout.retain_tabs(|t| match t {
                    TabKey::Document(uuid) | TabKey::View(uuid, _) => titles.contains_key(uuid),
                    TabKey::Stackup(uuid) => project.pcb_document(*uuid).is_some(),
                    TabKey::Start | TabKey::Settings(_) => false,
                    TabKey::Panel(_) => true,
                });
                (layout, file.documents)
            }
            None => (self.default_layout(first_sheet), BTreeMap::new()),
        };
        let prefs = preferences::current(self.engine.user_dirs());
        let units = prefs.pcb.default_units;
        let board = project.pcb().map_or_else(
            || BoardView::new(units),
            |pcb| BoardView::for_document(pcb, views.get(&pcb.uuid), units),
        );
        *self.board_view_mut() = board;
        // Views start on the grids the Preferences pick, unless view.json has their own.
        let kinds: BTreeMap<Uuid, DocumentKind> = self
            .engine
            .project()
            .map(|p| p.documents().map(|d| (d.uuid, d.kind)).collect())
            .unwrap_or_default();
        let mut working = WorkingState::following(&preferences::current(self.engine.user_dirs()));
        let mut picked = BTreeMap::new();
        for (document, view) in &views {
            let Some(kind) = kinds.get(document).copied() else {
                continue;
            };
            let step = view.grid.map(|x| grid::Step::new(x, view.grid_y));
            let project = self.engine.project();
            if let Some(g) = step.filter(|g| {
                grid::row_of(grid::tables_in(&prefs.editing.grid, kind.into()), *g).is_some()
                    || grid::is_board_grid(project, *document, *g)
            }) {
                picked.insert(*document, g);
            }
            let ty = kind.into();
            let mode = view
                .snap_mode
                .filter(|m| working_state::SnapMode::offered(ty).contains(m));
            if mode.is_some()
                || view.gridless
                || view.hotspots_off.is_some()
                || view.snap_guides.is_some()
                || view.snap_local_grids.is_some()
                || view.snap_alignment_guides.is_some()
            {
                let mut snap = working.default_snap(ty);
                snap.mode = mode.unwrap_or(snap.mode);
                snap.gridless = view.gridless;
                snap.guides = view.snap_guides.unwrap_or(snap.guides);
                snap.local_grids = (view.snap_local_grids)
                    .filter(|_| working_state::has_local_grids(ty))
                    .unwrap_or(snap.local_grids);
                snap.alignment_guides = view.snap_alignment_guides.unwrap_or(snap.alignment_guides);
                if let Some(off) = &view.hotspots_off {
                    let offered = crate::snap::offered(ty);
                    snap.hotspots_off = (offered.iter())
                        .filter(|k| off.contains(crate::snap::hotspot_name(**k)))
                        .copied()
                        .collect();
                }
                working.snap.insert(*document, snap);
            }
            let list = working_state::filter_kinds(ty);
            let off: BTreeSet<_> = (view.selection_filter_off.iter())
                .filter_map(|name| working_state::FilterKind::parse(name))
                .filter(|k| list.contains(k))
                .collect();
            if !off.is_empty() {
                working.filters.insert(*document, SelectionFilter { off });
            }
        }
        if let Some(grids) = self.engine.view_mut().get_mut::<Grids>() {
            grids.follow(&prefs);
            grids.picked = picked;
        }
        self.engine.view_mut().set(working);
        self.documents.clear();
        self.views_in_use.clear();
        let mut shows = BTreeMap::new();
        let open: BTreeSet<Uuid> = layout
            .groups()
            .into_iter()
            .flat_map(|(_, g)| g.tabs.iter())
            .filter_map(TabKey::document)
            .collect();
        for document in open {
            let view = views.remove(&document).unwrap_or_default();
            let scene = self.scene_of(document);
            let has_3d = self.has_3d(document);
            // The views of each Document by their number, matched to the saved list in
            // order; the first keeps the 2D camera.
            for (i, key) in layout.views_of(document).into_iter().enumerate() {
                let mut tab = DocumentTab::new(key, titles[&document].clone(), scene.clone());
                if i == 0 {
                    tab.camera = view.camera;
                }
                tab.layers = view.layers.clone();
                if let Some(saved) = view.views.get(i).filter(|_| has_3d) {
                    self.take_saved_view(&mut tab, saved);
                }
                self.documents.push(tab);
            }
            if let Some(show) = view.show.as_ref().filter(|_| has_3d) {
                shows.insert(document, *show);
            }
        }
        // A board without a tab keeps its Show set too.
        for (document, view) in &views {
            if let Some(show) = view.show.as_ref().filter(|_| self.has_3d(*document)) {
                shows.insert(*document, *show);
            }
        }
        self.restore_shows(shows);
        self.closed_views = views;
        self.replace_layout(layout);
        // Library elements opened before the Project stay open in their tabs.
        for element in crate::element_editor::open_elements(&self.engine) {
            if !self.layout().has_document(element) {
                self.layout_mut().open_document(element);
            }
            if self.document_tab(element).is_none() {
                let title = crate::element_editor::title(&self.engine, element);
                let scene = self.scene_of(element);
                let tab =
                    DocumentTab::new(TabKey::Document(element), title.unwrap_or_default(), scene);
                self.documents.push(tab);
            }
        }
        self.engine.view_mut().set(Selection::default());
        self.sync_views_in_use();
        self.sync_selection();
        // Boards reopened in 3D build their 3D Scenes.
        self.forget_3d_screens();
        self.submit_3d();
        self.messages.clear_runs();
        self.load_fonts();
        self.change_list = self.engine.change_list();
        self.planned_at = self.engine.history().states();
        self.notes_stale = false;
        let bytes = self.view_bytes().map(|(_, bytes)| bytes);
        self.view_saves = Debounce::default();
        if let Some(bytes) = bytes {
            self.view_saves.saved(bytes);
        }
    }

    /// The layout a Project opens in without saved view state: the user's default Saved
    /// Layout when there is a usable one, else the Default Layout, with `document` open.
    pub(super) fn default_layout(&self, document: Option<Uuid>) -> Layout {
        let mut layout = Layout::with_centre(Vec::new());
        if let Some(document) = document {
            layout.open_document(document);
        }
        let dirs = self.engine.user_dirs();
        let chosen = preferences::current(dirs).general.default_layout;
        let saved = dirs
            .zip(chosen)
            .and_then(|(dirs, name)| saved::load(dirs, &name).ok())
            .and_then(|saved| saved.apply_to(&layout).ok());
        saved.unwrap_or(layout)
    }

    /// Replaces the layout with `layout`. Preferences is per-user, so an open Preferences
    /// window stays open, where it was.
    pub(super) fn replace_layout(&mut self, mut layout: Layout) {
        let preferences = TabKey::Settings(SettingsWindow::Preferences);
        let keep = self.layout().place(&preferences).map(|_| {
            let window = self.layout().window_of(&preferences);
            (self.layout().windows.iter())
                .find(|w| Some(w.id) == window)
                .and_then(|w| w.rect)
        });
        if let Some(rect) = keep
            && layout.place(&preferences).is_none()
        {
            layout.open_settings(SettingsWindow::Preferences, rect);
        }
        *self.layout_mut() = layout;
    }

    /// A note in Messages for each Document whose file is missing: an error for the PCB
    /// Document, a warning for a sheet.
    pub(super) fn note_missing_documents(&mut self) {
        let folder = self.engine.location().map(Path::to_path_buf);
        let notes = (self.engine.project().into_iter())
            .flat_map(|p| p.props().missing.iter())
            .map(|entry| {
                let path = match &folder {
                    Some(folder) => reda_engine::fs::display_path(&folder.join(entry.file_name())),
                    None => entry.file_name(),
                };
                Note {
                    group: None,
                    pad: None,
                    source: MISSING_DOCUMENTS.to_owned(),
                    document: None,
                    severity: match entry.kind {
                        DocumentKind::Pcb => Severity::Error,
                        DocumentKind::Schematic => Severity::Warning,
                    },
                    text: tr!(
                        "message-missing-document",
                        name = entry.title.as_str(),
                        path = path.as_str()
                    ),
                }
            })
            .collect();
        self.messages.set_notes(MISSING_DOCUMENTS, notes);
    }

    /// Hands the engine the installed fonts that PCB text names and it does not have yet.
    pub(super) fn load_fonts(&mut self) {
        self.note_missing_documents();
        let Some(pcb) = self.engine.project().and_then(|p| p.pcb()) else {
            self.messages.set_notes(FONTS, Vec::new());
            return;
        };
        let wanted: BTreeSet<String> = pcb
            .texts()
            .map(|t| t.font.clone())
            .filter(|f| f != HERSHEY_FONT && f != NOTO_SANS_FONT)
            .filter(|f| !self.asked_fonts.contains(f))
            .collect();
        for family in wanted {
            if let Some(face) = self.fonts.load(&family) {
                self.engine
                    .fonts_mut()
                    .add_face(family.clone(), face.bytes, face.index);
            }
            self.asked_fonts.insert(family);
        }
        let missing = reda_engine::pcb::missing_fonts(pcb_of(&self.engine), self.engine.fonts());
        let document = pcb_of(&self.engine).uuid;
        let notes = missing
            .into_iter()
            .map(|font| Note {
                group: None,
                pad: None,
                source: FONTS.to_owned(),
                document: Some(document),
                severity: Severity::Warning,
                text: tr!("message-missing-font", font = font),
            })
            .collect();
        self.messages.set_notes(FONTS, notes);
    }
}
