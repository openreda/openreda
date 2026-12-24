//! The boards' 3D Scenes: one `reda-3d` [`Worker`](reda_3d::Worker) per PCB Document with
//! a canvas in 3D, handed a [`scene_job`](crate::view3d::scene_job) after every edit and
//! Layer change, so an edit in 2D shows in 3D as it commits. The canvases keep drawing
//! the last Scene until the next arrives.

use reda_engine::model::{LibraryElement, Side};

use crate::view3d::save_image::OnScreen;
use crate::view3d::{Ask, Scene3dHandle, View3dState, ViewMode};

use super::*;

/// One board's 3D Scene and the worker that builds it.
pub(crate) struct Board3d {
    worker: reda_3d::Worker,
    scene: Scene3dHandle,
    /// What the last job was made from.
    submitted: Option<Made>,
}

/// What a 3D Scene job was made from: when it is unchanged, so is the Scene.
#[derive(Clone, PartialEq)]
struct Made {
    /// The edit count.
    edits: u64,
    /// The Layers hidden.
    hidden: BTreeSet<Uuid>,
    /// The material colours of the Preferences.
    colours: reda_3d::Colours,
    /// Whether the Preferences show Not Fitted Components.
    show_not_fitted: bool,
    /// Whether they show manufacturers' logos.
    logos: bool,
}

/// What a worker is handed: the job that makes the Scene's input.
type Job3d = Box<dyn FnOnce(&mut reda_3d::Early<'_>) -> Option<reda_3d::Input> + Send>;

impl Shell {
    /// The mode `document`'s canvas is in, 2D for a Document without a tab.
    pub fn view_mode(&self, document: Uuid) -> ViewMode {
        self.document_tab(document)
            .map_or(ViewMode::TwoD, |t| t.mode)
    }

    /// Switches `document`'s canvas to `mode` (`view.3d`, `view.2d`); the canvas tilts
    /// in or out as it next draws. Entering starts the board's 3D Scene.
    pub fn set_view_mode(&mut self, document: Uuid, mode: ViewMode) {
        let Some(tab) = self.document_tab_mut(document) else {
            return;
        };
        tab.mode = mode;
        self.sync_3d_state();
        self.submit_3d();
    }

    /// Asks `document`'s canvas in 3D for a camera move, done as it next draws.
    pub fn ask_3d(&mut self, document: Uuid, ask: Ask) {
        if let Some(tab) = self.document_tab_mut(document)
            && tab.mode == ViewMode::ThreeD
        {
            tab.asks_3d.push(ask);
        }
    }

    /// Ends the pick under way on `document`'s canvas: it has run its Command, or its
    /// Body is gone.
    pub(crate) fn end_pick_3d(&mut self, document: Uuid) {
        if let Some(view) = self
            .document_tab_mut(document)
            .and_then(|t| t.view3d.as_mut())
        {
            view.pick = None;
        }
        if let Some(state) = self.engine.view_mut().get_mut::<View3dState>() {
            state.picking.remove(&document);
        }
    }

    /// Board `document`'s Show set, which every view of it shares.
    pub fn show_3d(&self, document: Uuid) -> reda_3d::Show {
        (self.engine.view().get::<View3dState>())
            .and_then(|s| s.show.get(&document).copied())
            .unwrap_or_default()
    }

    /// Whether `document` has a 3D view: a PCB Document or an open Footprint.
    pub(crate) fn has_3d(&self, document: Uuid) -> bool {
        (self.engine.project()).is_some_and(|p| p.pcb_document(document).is_some())
            || matches!(
                self.engine.element(document),
                Some(LibraryElement::Footprint(_))
            )
    }

    /// Puts the Show sets `view.json` kept in the engine's view state, as `view.3d.show`
    /// leaves them. A set that does not read is left at its defaults.
    pub(crate) fn restore_shows(&mut self, shows: BTreeMap<Uuid, reda_engine::render::RenderShow>) {
        let mut state = self
            .engine
            .view()
            .get::<View3dState>()
            .cloned()
            .unwrap_or_default();
        state.show = (shows.into_iter())
            .filter_map(|(d, show)| Some((d, reda_engine::board_image::show_set(&show).ok()?)))
            .collect();
        self.engine.view_mut().set(state);
    }

    /// Tells the 3D view's Commands which boards' canvases are in 3D: those whose view in
    /// use is.
    fn sync_3d_state(&mut self) {
        let in_3d: BTreeSet<Uuid> = (self.documents.iter())
            .filter(|t| t.mode == ViewMode::ThreeD && self.view_in_use(&t.tab))
            .map(|t| t.document)
            .collect();
        let other_in_3d: BTreeSet<Uuid> = (self.documents.iter())
            .filter(|t| t.mode == ViewMode::ThreeD && !self.view_in_use(&t.tab))
            .map(|t| t.document)
            .collect();
        if let Some(state) = self.engine.view_mut().get_mut::<View3dState>() {
            if state.other_in_3d != other_in_3d {
                state.other_in_3d = other_in_3d;
            }
            // Leaving 3D ends measuring and picking there.
            state.measuring.retain(|d| in_3d.contains(d));
            state.picking.retain(|d| in_3d.contains(d));
            state.on_screen.retain(|d, _| in_3d.contains(d));
            if state.in_3d != in_3d {
                state.in_3d = in_3d;
            }
        }
    }

    /// Another view of `document` is now the one in use: the board is measuring or
    /// picking only if that view is, and Save image… draws what that view drew.
    pub(super) fn move_3d_state(&mut self, document: Uuid) {
        let view = self.document_tab(document).and_then(|t| t.view3d);
        let measuring = view.is_some_and(|v| v.measure.is_some() || v.clearance.is_some());
        let picking = view.is_some_and(|v| v.pick.is_some());
        if let Some(state) = self.engine.view_mut().get_mut::<View3dState>() {
            match measuring {
                true => state.measuring.insert(document),
                false => state.measuring.remove(&document),
            };
            match picking {
                true => state.picking.insert(document),
                false => state.picking.remove(&document),
            };
            state.on_screen.remove(&document);
        }
        self.sync_3d_state();
    }

    /// A Project opened, was created or closed: what the canvases drew of the last one
    /// goes, so Save image… never draws the last Project before the canvases draw again.
    /// A copied Project's board has the same UUID, so keying by board is not enough.
    pub(crate) fn forget_3d_screens(&mut self) {
        self.sync_3d_state();
        if let Some(state) = self.engine.view_mut().get_mut::<View3dState>() {
            state.on_screen.clear();
        }
    }

    /// Notes what board `document`'s canvas drew in 3D this frame, for Save image…: the
    /// view in use's, when the board has several.
    pub fn note_on_screen_3d(&mut self, document: Uuid, on_screen: OnScreen) {
        if let Some(drawing) = &self.drawing
            && drawing.document() == Some(document)
            && !self.view_in_use(drawing)
        {
            return;
        }
        if let Some(state) = self.engine.view_mut().get_mut::<View3dState>() {
            state.on_screen.insert(document, on_screen);
        }
    }

    /// The 3D Scene board `document`'s canvases draw: the newest finished build.
    pub fn scene_3d(&self, document: Uuid) -> Scene3dHandle {
        self.boards3d
            .get(&document)
            .map(|b| b.scene.clone())
            .unwrap_or_default()
    }

    /// Hands each board shown in 3D a new job when the board or its Layers changed
    /// since the last; stops the workers of boards no longer shown in 3D.
    pub(crate) fn submit_3d(&mut self) {
        let shown: BTreeSet<Uuid> = (self.documents.iter())
            .filter(|t| t.mode == ViewMode::ThreeD || t.view3d.is_some())
            .map(|t| t.document)
            .collect();
        self.boards3d.retain(|d, _| shown.contains(d));
        let hidden = self.board_view().layers.hidden.clone();
        let preferences = self.preferences().pcb.view3d.clone();
        let colours = preferences.colours();
        let mut submitted = false;
        for document in shown {
            // A board's 3D view hides the Layers its Layers panel hides; a Footprint's
            // shows every Layer it draws, as its 2D canvas does.
            let key = Made {
                edits: self.edits,
                hidden: match self.engine.element(document) {
                    Some(_) => BTreeSet::new(),
                    None => hidden.clone(),
                },
                colours,
                show_not_fitted: preferences.show_not_fitted,
                logos: preferences.logos,
            };
            if (self.boards3d.get(&document)).and_then(|b| b.submitted.as_ref()) == Some(&key) {
                continue;
            }
            let options = reda_3d::Options {
                hidden: key.hidden.clone(),
                ..preferences.scene_options()
            };
            let fonts = self.engine.fonts().clone();
            // The job finds the STEP text and meshes it: nothing is read here.
            let text = self.engine.model_reader();
            let meshes = self.engine.mesh_cache();
            self.meshes3d = Some(meshes.clone());
            let job: Job3d = match self.engine.element(document) {
                Some(LibraryElement::Footprint(footprint)) => {
                    let wanted = crate::view3d::models::wanted(&footprint.bodies);
                    let models = self.models3d.prepare(&wanted, text, meshes);
                    let footprint = footprint.clone();
                    Box::new(crate::view3d::footprint::footprint_job(
                        footprint, fonts, options, models,
                    ))
                }
                Some(_) => continue,
                None => {
                    let Some(project) = self.engine.project() else {
                        continue;
                    };
                    let Some(pcb) = project.pcb_document(document) else {
                        continue;
                    };
                    let wanted = crate::view3d::models::wanted_on_board(pcb);
                    let mut models = self.models3d.prepare(&wanted, text, meshes);
                    models.first = Some(self.side_seen_3d(document));
                    Box::new(crate::view3d::scene_job(
                        project.clone(),
                        document,
                        fonts,
                        options,
                        models,
                    ))
                }
            };
            let board = self.boards3d.entry(document).or_insert_with(|| Board3d {
                worker: reda_3d::Worker::new(),
                scene: Scene3dHandle::default(),
                submitted: None,
            });
            board.worker.submit_with(job);
            board.submitted = Some(key);
            submitted = true;
        }
        if submitted {
            self.models3d.retain(&self.models_kept_3d());
        }
    }

    /// The side of board `document` its 3D view looks at.
    fn side_seen_3d(&self, document: Uuid) -> Side {
        let tab = self.document_tab(document);
        let below = tab.is_some_and(|t| match &t.view3d {
            // Looking up, it is under the board.
            Some(view) => view.aimed().basis().forward[2] > 0.0,
            None => t.mirrored(),
        });
        match below {
            true => Side::Bottom,
            false => Side::Top,
        }
    }

    /// The Models worth keeping meshed: those the open Project's boards place and those
    /// of every open Footprint, so a Model replaced or no longer placed is let go, while
    /// a board back in 2D keeps its own.
    fn models_kept_3d(&self) -> BTreeSet<reda_engine::model::ModelUse> {
        let mut keep = BTreeSet::new();
        if let Some(project) = self.engine.project() {
            keep.extend(
                (project.documents())
                    .filter_map(|d| project.pcb_document(d.uuid))
                    .flat_map(crate::view3d::models::wanted_on_board),
            );
        }
        if let Some(elements) = self.engine.elements() {
            for (_, element) in elements.elements() {
                if let LibraryElement::Footprint(footprint) = element {
                    keep.extend(crate::view3d::models::wanted(&footprint.bodies));
                }
            }
        }
        keep
    }

    /// The Models meshed for the 3D views, by hash.
    pub fn models_3d(&self) -> &crate::view3d::models::ModelCache {
        &self.models3d
    }

    /// Takes the 3D Scenes finished since the last frame. Returns whether a build is
    /// still running, so the window keeps drawing until it lands.
    pub fn poll_3d(&mut self) -> bool {
        // A view in use that changed without a Command hands over its state; a tab
        // closed in 3D is in 3D no more.
        self.sync_views_in_use();
        self.sync_3d_state();
        // A board whose tab closed, or that is back in 2D, needs its worker no more.
        let documents = &self.documents;
        self.boards3d.retain(|d, _| {
            (documents.iter())
                .any(|t| t.document == *d && (t.mode == ViewMode::ThreeD || t.view3d.is_some()))
        });
        let mut busy = false;
        for board in self.boards3d.values_mut() {
            // Asked first: once idle, every Scene built is already in the channel.
            let building = board.worker.busy();
            if let Some(built) = board.worker.poll() {
                self.generation += 1;
                board.scene = Scene3dHandle {
                    generation: self.generation,
                    scene: Some(built.scene),
                };
            }
            busy |= building;
        }
        busy
    }

    /// Waits for every 3D build in flight and takes the Scenes, as a frame would once
    /// they land. For tests and headless renders.
    pub fn wait_3d(&mut self) {
        let start = Instant::now();
        while self.poll_3d() {
            if start.elapsed() > std::time::Duration::from_secs(60) {
                break;
            }
            std::thread::yield_now();
        }
    }
}
