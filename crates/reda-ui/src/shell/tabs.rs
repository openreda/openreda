//! The Shell's tabs: the Document tabs and settings windows, focus and the Ctrl+Tab
//! switcher, keeping the tabs in step with the Project, and each canvas's view history
//! (re-centre, previous view, jumps).

use super::*;
use crate::layout::PanelId;

impl Shell {
    pub(super) fn focus_state(&mut self) -> &mut layout::focus::Focus {
        self.engine
            .view_mut()
            .get_mut::<layout::focus::Focus>()
            .expect("the Shell installs its Focus")
    }

    /// Remembers the focused tab as the most recently used.
    pub(super) fn note_focus(&mut self) {
        if let Some(tab) = self.layout().focus.clone() {
            self.focus_state().used(&tab);
        }
    }

    /// Whether `panel` is the Panel in use: the one whose selected rows show the live
    /// selection tint.
    ///
    /// It is the tab the user last pressed in or moved the keyboard into
    /// ([`Shell::note_tab_used`]), and otherwise the layout's focus (a tab activated by a
    /// click on it, F6 or the tab switcher). This is only how selections look: which
    /// tab the layout focuses, and so which undo stack and menus a key reaches, is not
    /// changed by a press in a Panel that does not take focus.
    pub fn panel_focused(&self, panel: PanelId) -> bool {
        let focus = &self.layout().focus;
        let used = match &self.used_tab {
            Some(used) if used.settling > 0 || used.focus == *focus => Some(&used.tab),
            _ => focus.as_ref(),
        };
        used == Some(&TabKey::Panel(panel))
    }

    /// Notes that the user pressed in `tab`'s content, or moved the keyboard into it.
    pub fn note_tab_used(&mut self, tab: &TabKey) {
        self.used_tab = Some(UsedTab {
            tab: tab.clone(),
            focus: self.layout().focus.clone(),
            settling: USE_SETTLES_IN,
        });
    }

    /// Forgets the tab last used once the layout's focus has moved since: the layout's
    /// focus then says which Panel is in use. A use just noted is kept, with the
    /// focus as the press left it (a click on a Find result opens its sheet, and the
    /// result clicked stays the live one). Called once a frame, before the tabs draw.
    pub fn forget_stale_tab_use(&mut self) {
        let focus = self.layout().focus.clone();
        match &mut self.used_tab {
            Some(used) if used.settling > 0 => {
                used.settling -= 1;
                used.focus = focus;
            }
            Some(used) if used.focus != focus => self.used_tab = None,
            _ => {}
        }
    }

    /// The tab switcher (Ctrl+Tab), while it is open.
    pub fn tab_switch(&self) -> Option<&layout::focus::TabSwitch> {
        self.engine
            .view()
            .get::<layout::focus::Focus>()
            .and_then(|f| f.switching.as_ref())
    }

    /// Picks the switcher's tab at `index`.
    pub fn pick_tab_switch(&mut self, index: usize) {
        if let Some(switch) = &mut self.focus_state().switching
            && index < switch.tabs.len()
        {
            switch.index = index;
        }
    }

    /// Closes the tab switcher; with `commit`, shows and focuses the tab it picked
    /// (through `layout.tab.activate`).
    pub fn end_tab_switch(&mut self, commit: bool) {
        let Some(switch) = self.focus_state().switching.take() else {
            return;
        };
        if commit && let Some(tab) = switch.picked() {
            let tab = tab.clone();
            let params = json!({"tab": tab.to_string()});
            if self.run_reporting("layout.tab.activate", params).is_ok() {
                self.focus_state().request = Some(tab);
            }
        }
    }

    /// Takes the tab whose strip button should take the keyboard focus, after a Command
    /// moved focus to it from the keyboard.
    pub fn take_focus_request(&mut self) -> Option<TabKey> {
        self.focus_state().request.take()
    }

    /// Centres `document`'s canvas on its Edit Cursor (`view.recenter`, Home): where the
    /// arrow keys put it, else where the pointer last was over it, keeping the zoom;
    /// nothing while the pointer has not been over it.
    pub fn recenter(&mut self, document: Uuid) {
        let edit_cursor = crate::edit_cursor::of(self, document).and_then(|c| c.shown());
        let Some(tab) = self.document_tab_mut(document) else {
            return;
        };
        if let Some(at) = edit_cursor.or(tab.cursor) {
            self.jump(
                document,
                crate::navigation::Jump::To(Point::new(Nm(at.0 as i64), Nm(at.1 as i64))),
            );
        }
    }

    /// Puts `document`'s canvas back to its previous view (`view.previous`, Alt+←);
    /// false when it has none.
    pub fn previous_view(&mut self, document: Uuid) -> bool {
        let Some(tab) = self.document_tab_mut(document) else {
            return false;
        };
        if tab.mode == crate::view3d::ViewMode::ThreeD {
            // In 3D, the 3D view's own: the camera before its last move.
            let any = !tab.history_3d.is_empty();
            if any {
                tab.asks_3d.push(crate::view3d::Ask::Previous);
            }
            return any;
        }
        tab.previous_view()
    }

    /// Moves `document`'s canvas as `view.jump_to` asked, keeping the zoom.
    pub fn jump(&mut self, document: Uuid, jump: crate::navigation::Jump) {
        use crate::navigation::Jump;
        let Some(tab) = self.document_tab_mut(document) else {
            return;
        };
        tab.remember_view();
        let pending = tab.center_on.take();
        let center = match (tab.camera.as_ref(), pending) {
            (_, Some(p)) => (p.x.0 as f64, p.y.0 as f64),
            (Some(camera), None) => camera.center,
            (None, None) => {
                // No camera yet: the fitted canvas centres on the Document's bounds.
                let zero = Point::new(Nm(0), Nm(0));
                let (lo, hi) = tab.scene.scene.bounds().unwrap_or((zero, zero));
                (
                    (lo.x.0 + hi.x.0) as f64 / 2.0,
                    (lo.y.0 + hi.y.0) as f64 / 2.0,
                )
            }
        };
        let target = match jump {
            Jump::To(p) => (p.x.0 as f64, p.y.0 as f64),
            Jump::By(d) => (center.0 + d.x.0 as f64, center.1 + d.y.0 as f64),
        };
        match tab.camera.as_mut() {
            Some(camera) => camera.center = target,
            None => {
                tab.center_on = Some(Point::new(Nm(target.0 as i64), Nm(target.1 as i64)));
            }
        }
    }

    /// The open Documents' tabs: every Document view.
    pub fn document_tabs(&self) -> &[DocumentTab] {
        &self.documents
    }

    /// Where `document`'s tab is in `documents`: the view being drawn, while it is, else
    /// the view in use (see [`Layout::active_view`]).
    fn view_index(&self, document: Uuid) -> Option<usize> {
        let mut views = (self.documents.iter().enumerate()).filter(|(_, d)| d.document == document);
        let (first, _) = views.next()?;
        if views.next().is_none() {
            return Some(first);
        }
        let key = (self.drawing.clone())
            .filter(|t| t.document() == Some(document))
            .or_else(|| self.layout().active_view(document));
        key.and_then(|key| self.documents.iter().position(|d| d.tab == key))
            .or(Some(first))
    }

    /// The tab of the open Document `document`: its view in use, or the one being drawn.
    pub fn document_tab(&self, document: Uuid) -> Option<&DocumentTab> {
        self.view_index(document).map(|i| &self.documents[i])
    }

    /// The tab of an open Document, to update its camera: its view in use, or the one
    /// being drawn.
    pub fn document_tab_mut(&mut self, document: Uuid) -> Option<&mut DocumentTab> {
        self.view_index(document).map(|i| &mut self.documents[i])
    }

    /// The Document view `tab`.
    pub fn view_tab(&self, tab: &TabKey) -> Option<&DocumentTab> {
        self.documents.iter().find(|d| d.tab == *tab)
    }

    pub fn view_tab_mut(&mut self, tab: &TabKey) -> Option<&mut DocumentTab> {
        self.documents.iter_mut().find(|d| d.tab == *tab)
    }

    /// Every open view of `document`, for what they share (the Scene, the title).
    pub(crate) fn views_mut(&mut self, document: Uuid) -> impl Iterator<Item = &mut DocumentTab> {
        (self.documents.iter_mut()).filter(move |d| d.document == document)
    }

    /// Notes that `tab`'s content is being drawn (`None` once it is done): meanwhile, a
    /// lookup of its Document's tab finds this view, whichever is in use. Returns what
    /// was being drawn before, to put back.
    pub(crate) fn set_drawing(&mut self, tab: Option<TabKey>) -> Option<TabKey> {
        std::mem::replace(&mut self.drawing, tab)
    }

    /// Whether `tab` is the view of its Document in use (or its only view).
    pub fn view_in_use(&self, tab: &TabKey) -> bool {
        tab.document()
            .and_then(|d| self.layout().active_view(d))
            .is_none_or(|t| t == *tab)
    }

    /// The active Document's tab: the Document last interacted with, in its view in use.
    pub fn active_document(&self) -> Option<&DocumentTab> {
        let document = self.layout().active_document()?;
        let tab = self.layout().active_view(document)?;
        self.view_tab(&tab).or_else(|| self.document_tab(document))
    }

    pub fn active_document_mut(&mut self) -> Option<&mut DocumentTab> {
        let document = self.layout().active_document()?;
        let tab = self.layout().active_view(document);
        match tab.and_then(|t| self.documents.iter().position(|d| d.tab == t)) {
            Some(i) => Some(&mut self.documents[i]),
            None => self.document_tab_mut(document),
        }
    }

    /// Shows the settings window `window`: raises it where it is, or opens it in a window
    /// of its own at `rect`. Returns whether it opened just now.
    pub fn open_settings(&mut self, window: SettingsWindow, rect: Option<WindowRect>) -> bool {
        self.layout_mut().open_settings(window, rect)
    }

    /// Closes the settings window `window`'s tab, as its own buttons do: a view change
    /// with nothing to journal.
    pub fn close_settings(&mut self, window: SettingsWindow) {
        let _ = self.layout_mut().close(&TabKey::Settings(window));
    }

    /// Names the settings window `window`'s tab.
    pub fn set_settings_title(&mut self, window: SettingsWindow, title: String) {
        self.settings_titles.insert(window, title);
    }

    /// The title of the settings window `window`'s tab, once the window named it.
    pub fn settings_title(&self, window: SettingsWindow) -> Option<&str> {
        self.settings_titles.get(&window).map(String::as_str)
    }

    /// The title of `tab`'s Document, if it is an open Document view.
    pub fn document_title(&self, tab: &TabKey) -> Option<&str> {
        self.view_tab(tab).map(|d| d.title.as_str())
    }

    /// Matches the Document tabs to the layout after a view Command: drops the state of
    /// closed tabs and starts it for tabs `document.open` or `view.new_document_view`
    /// added. A further view starts as the view it was opened from was, in 2D.
    pub(super) fn sync_document_tabs(&mut self) {
        self.forget_closed_documents();
        let opened: Vec<TabKey> = self
            .layout()
            .groups()
            .into_iter()
            .flat_map(|(_, g)| g.tabs.iter())
            .filter(|t| t.document().is_some() && self.view_tab(t).is_none())
            .cloned()
            .collect();
        for key in opened {
            let document = key.document().expect("a Document view");
            let mut tab = match self.view_from(document, &key) {
                Some(from) => from,
                None => {
                    let title = self
                        .engine
                        .project()
                        .and_then(|p| p.document(document))
                        .map(|d| d.title.clone())
                        .or_else(|| crate::element_editor::title(&self.engine, document))
                        .unwrap_or_default();
                    let scene = self.scene_of(document);
                    let mut tab = DocumentTab::new(key.clone(), title, scene);
                    // A Document opened again comes back as it was last seen, its first
                    // view's mode and projection too.
                    if let Some(view) = self.closed_views.remove(&document) {
                        tab.camera = view.camera;
                        tab.layers = view.layers;
                        if let Some(saved) = view.views.first().filter(|_| self.has_3d(document)) {
                            self.take_saved_view(&mut tab, saved);
                        }
                    }
                    tab
                }
            };
            tab.tab = key;
            self.documents.push(tab);
        }
        self.sync_views_in_use();
        self.sync_selection();
    }

    /// A new view of `document` (`key`) as the view it was opened from shows it: the
    /// view of it used most recently. Its own camera and grid start as that view's; it
    /// starts in 2D with nothing in flight.
    fn view_from(&self, document: Uuid, key: &TabKey) -> Option<DocumentTab> {
        let from = (self.layout().recent().iter().rev())
            .filter(|t| *t != key && t.document() == Some(document))
            .find_map(|t| self.view_tab(t))
            .or_else(|| self.documents.iter().find(|d| d.document == document))?;
        let grids = self.engine.view().get::<Grids>();
        let in_use = self
            .views_in_use
            .get(&document)
            .is_none_or(|t| *t == from.tab);
        let own_grid = match (in_use, grids) {
            (true, Some(grids)) => grids.view_of(document),
            _ => from.own_grid,
        };
        let mut tab = DocumentTab::new(key.clone(), from.title.clone(), from.scene.clone());
        tab.camera = from.camera;
        tab.layers = from.layers.clone();
        tab.selection = from.selection.clone();
        tab.markers = from.markers.clone();
        tab.markers_not_shown = from.markers_not_shown;
        tab.palette = from.palette.clone();
        tab.projection = from.projection;
        tab.own_grid = own_grid;
        Some(tab)
    }

    /// Moves the per-view state the engine keeps per Document to the view now in use,
    /// for each Document whose view in use changed: the grid working state, and which
    /// boards are in 3D and measuring or picking there.
    pub(super) fn sync_views_in_use(&mut self) {
        let documents: BTreeSet<Uuid> = self.documents.iter().map(|d| d.document).collect();
        self.views_in_use.retain(|d, _| documents.contains(d));
        let mut moved = false;
        for document in documents {
            let Some(now) = self.layout().active_view(document) else {
                continue;
            };
            let before = self.views_in_use.insert(document, now.clone());
            let Some(before) = before.filter(|b| *b != now) else {
                continue;
            };
            moved = true;
            if let Some(grids) = self.engine.view_mut().get_mut::<Grids>() {
                let left = grids.view_of(document);
                let taken = (self.documents.iter())
                    .find(|d| d.tab == now)
                    .map(|d| d.own_grid)
                    .unwrap_or(left);
                grids.set_view(document, &taken);
                if let Some(tab) = self.documents.iter_mut().find(|d| d.tab == before) {
                    tab.own_grid = left;
                }
            }
            self.move_3d_state(document);
        }
        if moved {
            self.sync_grids();
        }
    }

    /// Drops the tab state of Documents whose tabs the layout no longer has.
    /// Their view is kept for `view.json` and for when they open again.
    pub(super) fn forget_closed_documents(&mut self) {
        let documents = std::mem::take(&mut self.documents);
        let (open, mut closed): (Vec<_>, Vec<_>) = documents
            .into_iter()
            .partition(|d| self.layout().place(&d.tab).is_some());
        closed.sort_by_key(|t| (t.document, t.tab.view_number()));
        let mut first_closed = BTreeSet::new();
        for tab in &closed {
            if open.iter().any(|d| d.document == tab.document) {
                // Another view of it stays open.
                continue;
            }
            let saved = self.saved_view(tab);
            let view = self.closed_views.entry(tab.document).or_default();
            // Its first view closing now gives the 2D camera and starts the list afresh.
            if first_closed.insert(tab.document) {
                view.camera = tab.camera;
                view.layers = tab.layers.clone();
                view.views.clear();
            }
            view.views.extend(saved);
        }
        self.documents = open;
    }
}
