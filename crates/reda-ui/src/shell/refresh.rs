//! Refreshing what the tabs show after a run: the Scenes, the Selection and board view,
//! the edit follow-ups ([`Shell::after_edit`]) and sheet turns.

use super::*;

impl Shell {
    /// Rebuilds every tab's Scene and closes tabs whose Document is gone. With no
    /// Project open, the centre shows the Start page again.
    pub(crate) fn refresh(&mut self) {
        let elements: Vec<(Uuid, String)> = crate::element_editor::open_elements(&self.engine)
            .into_iter()
            .filter_map(|e| Some((e, crate::element_editor::title(&self.engine, e)?)))
            .collect();
        let project = self.engine.project();
        if project.is_none() && elements.is_empty() {
            self.documents.clear();
            self.replace_layout(Layout::default());
            self.change_list = None;
            self.notes_stale = false;
            self.scene_bases.clear();
            self.messages.clear_runs();
            self.messages.set_notes(FONTS, Vec::new());
            self.messages.set_notes(MISSING_DOCUMENTS, Vec::new());
            return;
        }
        let no_project = project.is_none();
        let mut open: Vec<(Uuid, String)> = project
            .iter()
            .flat_map(|p| p.documents())
            .map(|d| (d.uuid, d.title.clone()))
            .collect();
        let pcb = project.and_then(|p| p.pcb()).map(|p| p.uuid);
        open.extend(elements);
        self.layout_mut().retain_tabs(|t| match t {
            // The Start page stays beside Library element tabs while no Project is open.
            TabKey::Start => no_project,
            TabKey::Stackup(uuid) => Some(*uuid) == pcb,
            TabKey::Document(uuid) | TabKey::View(uuid, _) => open.iter().any(|(u, _)| u == uuid),
            TabKey::Panel(_) => true,
            // The Project's settings windows close with it.
            TabKey::Settings(window) => !(window.of_project() && no_project),
        });
        self.forget_closed_documents();
        // The Zones' fill status, worked out once: the board's Scene draws it and the
        // "Zones need refilling" note reads it.
        let zones = self.zone_status();
        let fonts = self.engine.fonts().families().count();
        let mut documents = std::mem::take(&mut self.documents);
        // The board's views share one Scene, so an edit patches it once for them all. A
        // board no tab shows has no Scene to keep.
        let shown = pcb.filter(|pcb| documents.iter().any(|d| d.document == *pcb));
        let board = shown.map(|pcb| {
            let old = (documents.iter_mut())
                .filter(|d| d.document == pcb)
                .map(|d| std::mem::take(&mut d.scene))
                .max_by_key(|s| s.generation)
                .unwrap_or_default();
            let states = zones.as_ref().map(reda_engine::zone_fill_states);
            match self.patched_board_scene(pcb, old, states.as_ref()) {
                Ok(scene) => scene,
                Err(_) => self.scene_of(pcb),
            }
        });
        for d in &mut documents {
            d.scene = match &board {
                Some(scene) if Some(d.document) == pcb => scene.clone(),
                _ => self.scene_of(d.document),
            };
            if let Some((_, title)) = open.iter().find(|(u, _)| *u == d.document) {
                d.title = title.clone();
            }
        }
        self.documents = documents;
        self.load_fonts();
        // Fonts just loaded can change what the Zones fill around.
        let zones = match self.engine.fonts().families().count() == fonts {
            true => zones,
            false => self.zone_status(),
        };
        self.zones_stale = zones.is_some_and(|z| z.needs_refill);
        // An edit of Tracks and Vias alone changes no change and the count, only the
        // Notes that say what copper a removal leaves: those wait until the list is read.
        let copper_only = self.change_list.is_some()
            && pcb.is_some_and(|pcb| self.copper_edit_since(&self.planned_at, pcb).is_some());
        if copper_only {
            let reads = self.change_list.as_ref().is_some_and(|l| l.reads_copper());
            self.notes_stale |= reads;
        } else {
            self.change_list = self.engine.change_list();
            self.notes_stale = false;
        }
        self.planned_at = self.engine.history().states();
        self.edits += 1;
        self.mark_stale_runs();
        self.update_markers();
        self.submit_3d();
    }

    /// Applies canvas edits and view changes to the window after the Command runs.
    pub(super) fn after_edit(&mut self, id: &str, out: &Value) {
        match id {
            "schematic.copy" | "pcb.copy" => self.clipboard = Some(out.clone()),
            "schematic.cut" => self.clipboard = Some(out["result"].clone()),
            "view.delta.reset" => crate::delta::apply_resets(self),
            // A custom grid's range at or above its step is kept, with this advice.
            "view.grid.custom" => {
                if let Some(warning) = out["warning"].as_str() {
                    self.set_note(warning.to_owned());
                }
            }
            "schematic.edit_in_place" => {
                if let Some(sheet) = self.active_sheet() {
                    crate::schematic_editor::edit_selected(self, sheet);
                }
            }
            "pcb.drag.mode" => {
                if let Ok(mode) = serde_json::from_value(out["mode"].clone()) {
                    self.with_pcb_tool(|t, shell| t.drag_mode(shell, mode));
                }
            }
            // Unwinding hands the selection on to the neighbour, if there is one.
            "pcb.copper.unwind" => {
                let objects: Vec<Value> = out["result"]["next"]
                    .as_str()
                    .map(|n| vec![json!(n)])
                    .unwrap_or_default();
                let _ = self
                    .engine
                    .run("selection.set", json!({ "objects": objects }));
            }
            id if id.starts_with("pcb.place.") => pcb::placing::after_run(self, id, out),
            "pcb.delete.confirm" => pcb::delete::after_confirm(self, out),
            pcb::corners::COMMAND => pcb::corners::after_run(self, out),
            "schematic.port.go_to_partner" => crate::port_partner::after_go(self, out),
            "schematic.nudge" => {
                let objects: Vec<Uuid> =
                    serde_json::from_value(out["objects"].clone()).unwrap_or_default();
                if let Ok(by) = serde_json::from_value(out["by"].clone()) {
                    crate::schematic_editor::nudge(self, objects, by);
                }
            }
            "pcb.nudge" | "library.footprint.nudge" | "library.symbol.nudge" => {
                crate::nudge::after_run(self, out)
            }
            "schematic.copy_as_text" => {
                self.copied_text = out["text"].as_str().map(str::to_owned);
            }
            "schematic.find.step" => {
                crate::panels::find::step(self, out["direction"] == "next");
            }
            "schematic.paste" | "schematic.duplicate" | "pcb.paste" | "pcb.import_dxf" => {
                let objects = out["result"]["objects"].clone();
                let _ = self
                    .engine
                    .run("selection.set", json!({ "objects": objects }));
            }
            _ => {}
        }
    }

    /// Drops deleted objects and Wire segments from the selection and highlight.
    pub(super) fn prune_selection_and_highlight(&mut self, clear_segments: bool) {
        let Some(project) = self.engine.elements() else {
            return;
        };
        let gone: Vec<Uuid> = self
            .selection()
            .objects
            .iter()
            .copied()
            .filter(|o| {
                project.object(*o).is_none() && !crate::element_editor::has_part(&self.engine, *o)
            })
            .collect();
        // A deleted segment, or one its Wire no longer has, is no longer selected.
        let segments: Vec<_> = (self.selection().segments.iter().copied())
            .filter(|s| {
                !clear_segments
                    && project.object(s.wire).is_some_and(|o| match o {
                        reda_engine::model::Object::Wire(w) => {
                            s.index + 1 < w.object.vertices.len()
                        }
                        _ => false,
                    })
            })
            .collect();
        if !gone.is_empty()
            && let Some(selection) = self.engine.view_mut().get_mut::<Selection>()
        {
            selection.retain_objects(|o| !gone.contains(o));
        }
        if segments != self.selection().segments
            && let Some(selection) = self.engine.view_mut().get_mut::<Selection>()
        {
            selection.segments = segments;
        }
        let unlit: Vec<Uuid> = match self.engine.project() {
            Some(project) => self
                .highlight()
                .objects
                .iter()
                .copied()
                .filter(|o| project.object(*o).is_none())
                .collect(),
            None => Vec::new(),
        };
        if !unlit.is_empty()
            && let Some(highlight) = self.engine.view_mut().get_mut::<Highlight>()
        {
            highlight.objects.retain(|o| !unlit.contains(o));
            if highlight.objects.is_empty() {
                highlight.net = None;
            }
        }
    }

    /// Drops the moves and Wire runs put down on every canvas, once their Command has run.
    pub(super) fn end_committed_moves(&mut self) {
        for tab in &mut self.documents {
            crate::schematic_editor::end_commit(tab);
        }
    }

    /// The active sheet while its Line or Rect Tool is active.
    pub(super) fn sheet_drawing(&self) -> Option<Uuid> {
        matches!(self.tool(), Tool::Line | Tool::Rect)
            .then(|| self.active_sheet())
            .flatten()
    }

    /// The active Document when it is a Schematic Sheet.
    pub fn active_sheet(&self) -> Option<Uuid> {
        let document = self.active_document()?.document;
        self.engine.project()?.schematic_sheet(document)?;
        Some(document)
    }

    /// Space, X or Y on a sheet: turns what its canvas carries, else the selection.
    pub(super) fn sheet_turn(&mut self, document: Uuid, how: Turn) {
        if crate::schematic_editor::turn(self, document, how) {
            return;
        }
        let objects = self.selection().objects.clone();
        if objects.is_empty() {
            return;
        }
        let _ = match how {
            Turn::Rotate => self.run_reporting("schematic.rotate", json!({ "objects": objects })),
            Turn::MirrorX | Turn::MirrorY => {
                let axis = if how == Turn::MirrorX { "x" } else { "y" };
                self.run_reporting(
                    "schematic.mirror",
                    json!({ "objects": objects, "axis": axis }),
                )
            }
        };
    }

    /// Hands every canvas the [`Selection`]'s objects and the highlighted ones (see
    /// [`cross_probe::marks`]) to mark, with a new generation when they changed.
    pub(super) fn sync_selection(&mut self) {
        self.mirror_selection();
        let switches = self.cross_probe_switches();
        let dim = self.preferences().cross_select.dim;
        let (dim_strength, mask_strength) = self.highlight_strengths();
        let strengths = (dim_strength as f32, mask_strength as f32);
        let key = (
            self.selection().clone(),
            self.highlight().clone(),
            self.edits,
            switches,
            dim,
        );
        if self.probed.as_ref() != Some(&key) {
            let marks = match self.engine.project() {
                Some(project) => cross_probe::marks(project, &key.0, &key.1, switches, dim),
                None => cross_probe::Marks {
                    objects: key.1.objects.clone(),
                    sheets: Vec::new(),
                },
            };
            let highlighted = marks.objects;
            self.highlighted_sheets = marks.sheets;
            // Cross-selected objects draw selected too.
            let mut objects = key.0.canvas_ids();
            objects.extend(key.0.mirrored.iter().copied());
            // The key shows only beside other selected objects.
            let align_key = key.0.key.filter(|_| key.0.objects.len() > 1);
            if self.marked.objects[..] != objects[..]
                || self.marked.key != align_key
                || self.marked.highlighted[..] != highlighted[..]
                || self.marked.mask != key.1.mask
            {
                self.generation += 1;
                self.marked = SelectionHandle {
                    generation: self.generation,
                    objects: Arc::from(objects),
                    key: align_key,
                    highlighted: Arc::from(highlighted),
                    mask: key.1.mask,
                    strengths,
                };
            }
            self.probed = Some(key);
        }
        if self.marked.strengths != strengths {
            self.generation += 1;
            self.marked.generation = self.generation;
            self.marked.strengths = strengths;
        }
        for tab in &mut self.documents {
            if tab.selection.generation != self.marked.generation {
                tab.selection = self.marked.clone();
            }
            if tab.palette.generation != self.palette.generation {
                tab.palette = self.palette.clone();
            }
        }
        self.sync_grids();
    }

    /// Hands each canvas its grid: the Document's for the view in use, and a view's own
    /// grid working state for its other views.
    pub(super) fn sync_grids(&mut self) {
        let grids = self
            .engine
            .view()
            .get::<Grids>()
            .cloned()
            .unwrap_or_default();
        let project = self.engine.elements();
        let in_use = &self.views_in_use;
        for tab in &mut self.documents {
            let own = (in_use.get(&tab.document)).is_some_and(|t| *t != tab.tab);
            let mut of_view;
            let grids = match own {
                true => {
                    of_view = grids.clone();
                    of_view.set_view(tab.document, &tab.own_grid);
                    &of_view
                }
                false => &grids,
            };
            tab.grid = grids.of(project, tab.document);
            tab.grid_visible = grids.visible(project, tab.document);
            tab.aids_shown = !grids.aids_hidden;
            tab.grid_origin = grid::origin(project, tab.document);
        }
    }

    /// Hands the PCB tab the board's Layer state after a Command changed it, and redraws
    /// the board with it.
    pub(super) fn sync_board_view(&mut self) {
        let pcb = self.engine.project().and_then(|p| p.pcb());
        let document = pcb.map(|p| p.uuid);
        if self.board_view().document != document {
            let units = self.preferences().pcb.default_units;
            let next = pcb.map_or_else(
                || BoardView::new(units),
                |pcb| BoardView::for_document(pcb, self.closed_views.get(&pcb.uuid), units),
            );
            let old = std::mem::replace(self.board_view_mut(), next);
            if let Some(id) = old.document
                && self.engine.project().is_some()
            {
                // Undoing a PCB deletion brings back its last view, even if
                // another PCB was created in this Project in the meantime.
                let saved = self.closed_views.entry(id).or_default();
                saved.layers = old.layers;
                saved.units = Some(old.units);
            }
        }
        if let Some(pcb) = self.engine.project().and_then(|p| p.pcb())
            && !self
                .board_view()
                .layers
                .copper_order
                .iter()
                .copied()
                .eq(pcb.copper_layers().map(|l| l.uuid))
        {
            let current = pcb.copper_layers().map(|l| l.uuid).collect();
            let opposite_outer = self.board_view().opposite_outer(pcb.layers());
            // Saved Layer Sets record inner Layers by position and are never
            // rewritten here: they apply to the positions this board has.
            self.board_view_mut()
                .update_copper_order(current, opposite_outer);
        }
        let Some(pcb) = document else { return };
        let layers = self.board_view().layers.clone();
        if self.document_tab(pcb).is_some_and(|t| t.layers != layers) {
            // A Layer hidden in one view is hidden in all.
            let scene = self.scene_of(pcb);
            for tab in self.views_mut(pcb) {
                tab.layers = layers.clone();
                tab.scene = scene.clone();
            }
            // A Layer hidden in the Layers panel is hidden in 3D too.
            self.submit_3d();
        }
    }

    /// The open board's Zone fill status, if there is a board.
    fn zone_status(&self) -> Option<reda_engine::pcb::zone::FillStatus> {
        let project = self.engine.project()?;
        let pcb = project.pcb()?;
        let fills = project.zone_fills(pcb.uuid);
        Some(reda_engine::pcb::zone::status_with_fonts(
            pcb,
            fills,
            self.engine.fonts(),
        ))
    }

    pub(super) fn scene_of(&mut self, document: Uuid) -> SceneHandle {
        self.generation += 1;
        self.scene_bases.remove(&document);
        if let Some((scene, layers)) = crate::element_editor::scene(&self.engine, document) {
            let guides = crate::canvas::guides_of(self, document)
                .into_iter()
                .cloned()
                .collect();
            return SceneHandle {
                generation: self.generation,
                scene: Arc::new(scene),
                layers,
                guides: Arc::new(guides),
                local_grids: Arc::default(),
                patch: None,
            };
        }
        let (handle, drawn) = match self.engine.project() {
            Some(project) => self.build_scene_drawn(project, document),
            None => (SceneHandle::default(), None),
        };
        // What the board's Scene was drawn from, for the next edit to patch it.
        if let Some(geometry) = drawn
            && let Some(pcb) = self.engine.project().and_then(|p| p.pcb_document(document))
            && let Some(base) = self.scene_base(
                document,
                self.generation,
                board_edit::lands_by_net(pcb, geometry.omitted_lands),
                geometry.zones,
            )
        {
            self.scene_bases.insert(document, base);
        }
        SceneHandle {
            generation: self.generation,
            ..handle
        }
    }

    /// `document`'s Scene drawn from `project` (not necessarily the open one).
    pub(super) fn scene_from(&mut self, project: &Project, document: Uuid) -> SceneHandle {
        self.generation += 1;
        SceneHandle {
            generation: self.generation,
            ..self.build_scene(project, document)
        }
    }

    /// The Scene of `document` in `project`, filtered and composited as the board view
    /// asks for a PCB. Its generation is left for the caller to set.
    pub(super) fn build_scene(&self, project: &Project, document: Uuid) -> SceneHandle {
        self.build_scene_drawn(project, document).0
    }

    /// [`Shell::build_scene`], with a board's geometry its Scene was drawn from.
    fn build_scene_drawn(
        &self,
        project: &Project,
        document: Uuid,
    ) -> (SceneHandle, Option<reda_engine::render::BoardGeometry>) {
        let style = reda_engine::schematic_style::schematic_style(
            project,
            self.preferences.values(),
            reda_engine::schematic_style::Drawn::Canvas,
        );
        let board = self.board_view();
        let mut drawn = None;
        let mut scene = if project.pcb_document(document).is_some() {
            let style = board.style(self.preferences.values());
            reda_engine::board_scene_and_geometry(project, document, self.engine.fonts(), &style)
                .map(|(scene, geometry)| {
                    drawn = Some(geometry);
                    scene
                })
        } else {
            reda_engine::document_scene(project, document, self.engine.fonts(), &style)
        }
        .unwrap_or_default();
        let layers = project.pcb_document(document).map(|pcb| {
            board.filter_scene(project, &mut scene);
            let layers =
                board.composites(pcb, self.preferences.values().display.inactive_layer_mode);
            crate::pcb::view::filter_drills(pcb, &mut scene, &layers);
            layers.into()
        });
        let guides = project
            .pcb_document(document)
            .map(|pcb| pcb.guides().cloned().collect())
            .unwrap_or_default();
        let local_grids = project
            .pcb_document(document)
            .map(|pcb| pcb.local_grids().cloned().collect())
            .unwrap_or_default();
        let handle = SceneHandle {
            generation: 0,
            scene: Arc::new(scene),
            layers,
            guides: Arc::new(guides),
            local_grids: Arc::new(local_grids),
            patch: None,
        };
        (handle, drawn)
    }

    /// Draws `document` from `project` instead of the open Project: a preview of an edit
    /// in flight. The next refresh (or [`Shell::redraw`]) draws the real one again.
    pub fn show_preview(&mut self, document: Uuid, project: &Project) {
        let scene = self.scene_from(project, document);
        for tab in self.views_mut(document) {
            tab.scene = scene.clone();
        }
    }

    /// Draws `document` from the open Project again, as after a dropped preview.
    pub fn redraw(&mut self, document: Uuid) {
        let scene = self.scene_of(document);
        for tab in self.views_mut(document) {
            tab.scene = scene.clone();
        }
    }
}
