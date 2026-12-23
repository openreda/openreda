//! The Track Tool's side of the Shell: the band, hovering and clicking a route, the
//! router, and the board-only checks (swap a selected pair, mirror refusal, whether the
//! board is active).

use super::*;
use crate::pcb::route_commands::RouteCommand;
use crate::pcb::view::RouteLayer;

impl Shell {
    pub(crate) fn design_generation(&self) -> u64 {
        self.edits
    }

    pub(super) fn prepare_route_command(&mut self) {
        self.board_view_mut().route_layer =
            if self.router.routing() && self.tool_preview().is_some() {
                RouteLayer::Routing
            } else {
                RouteLayer::Inactive
            };
    }

    /// A Layer Command already resolved visibility, direction and presets. Apply its
    /// destination to the route first, switching the view only for a successful jump.
    pub(super) fn apply_route_command(&mut self, command: Option<RouteCommand>, out: &mut Value) {
        if let RouteLayer::Requested(target) =
            std::mem::take(&mut self.board_view_mut().route_layer)
        {
            self.with_router(|r, shell| {
                r.jump(shell, target, true);
            });
            out["layer"] = json!(
                self.engine
                    .project()
                    .and_then(|p| self.board_view().active_layer(p))
            );
        }
        let Some(command) = command else { return };
        match command {
            RouteCommand::ViaEnd => self.with_router(|r, shell| r.via_end(shell)),
            RouteCommand::End => self.with_router(|r, shell| r.end(shell)),
            RouteCommand::Mode => {
                if let Ok(mode) = serde_json::from_value(out["mode"].clone()) {
                    self.with_router(|r, shell| r.change_mode(shell, mode));
                }
            }
            RouteCommand::Chooser => {
                if let Ok(kind) = serde_json::from_value(out["kind"].clone()) {
                    self.with_router(|r, shell| r.open_chooser(shell, kind));
                }
            }
            RouteCommand::ViaSize => {
                if let (Some(d), Some(h)) = (out["diameter"].as_i64(), out["hole"].as_i64()) {
                    self.with_router(|r, shell| r.set_via_size(shell, Nm(d), Nm(h)));
                }
            }
            RouteCommand::Finish => self.with_router(|r, shell| r.finish(shell)),
            RouteCommand::Width => {
                let width = out["width"].as_i64().map(Nm);
                let step = match out["step"].as_str() {
                    Some("next") => Some(1),
                    Some("previous") => Some(-1),
                    _ => None,
                };
                self.with_router(|r, shell| r.set_width(shell, width, step));
            }
            RouteCommand::Gap => {
                if let Some(gap) = out["gap"].as_i64() {
                    self.with_router(|r, shell| r.set_gap(shell, Nm(gap)));
                }
            }
            RouteCommand::Spacing => {
                if let Some(spacing) = out["spacing"].as_i64() {
                    self.with_router(|r, shell| r.set_spacing(shell, Nm(spacing)));
                }
            }
            RouteCommand::PreviousLayer | RouteCommand::AddVia => {
                self.with_router(|r, s| r.add_via(s))
            }
            RouteCommand::StartLayer => self.with_router(|r, s| r.start_layer(s)),
            RouteCommand::ViaStay => self.with_router(|r, s| r.via_stay(s)),
            RouteCommand::PickVia => {
                if let Ok(params) = serde_json::from_value(out.clone()) {
                    self.with_router(|r, s| r.pick_via(s, params));
                }
            }
            RouteCommand::CycleVia => self.with_router(|r, s| r.cycle_via(s)),
            RouteCommand::ArcRadius => {
                if let Some(steps) = out["steps"].as_i64() {
                    self.with_router(|r, s| r.step_arc_radius(s, steps));
                }
            }
        }
    }

    /// The rubber band's corners while one is drawn.
    pub fn pcb_band(&self) -> Option<(Point, Point)> {
        self.pcb_tool.band()
    }

    /// The cursor moved to the board point `at` while routing or placing Vias.
    pub fn route_hover(&mut self, at: Point) {
        self.with_router(|r, shell| r.hover(shell, at));
    }

    pub(crate) fn route_hover_layer(&mut self, layer: Option<Uuid>) {
        self.with_router(|r, shell| r.hover_layer(shell, layer));
    }

    /// A click at the board point `at` while routing or placing Vias.
    pub fn route_click(&mut self, at: Point) {
        self.with_router(|r, shell| r.click(shell, at));
    }

    /// The Multi-Track Tool's box over its starts, from `from` to `at`; `done` when the
    /// button is up, which takes the starts inside it.
    pub fn bundle_band(&mut self, from: Point, at: Point, done: bool) {
        self.with_router(|r, shell| r.bundle_band(shell, from, at, done));
    }

    /// [`Shell::bundle_band`] on from where the box began.
    pub fn bundle_band_to(&mut self, at: Point, done: bool) {
        let from = self
            .router
            .bundle_preview()
            .and_then(|p| p.band)
            .map(|(from, _)| from);
        if let Some(from) = from {
            self.bundle_band(from, at, done);
        }
    }

    /// The route in flight, if any.
    pub fn route_preview(&self) -> Option<pcb::route::Preview> {
        self.router.preview()
    }

    pub fn router(&self) -> &pcb::Router {
        &self.router
    }

    pub fn router_mut(&mut self) -> &mut pcb::Router {
        &mut self.router
    }

    /// Once a frame, before the canvas draws: the route in flight, the Via Tool's Via or the
    /// copper drag in flight is worked again at the cursor if the board or the Preferences changed since its
    /// last check, whoever changed them.
    pub fn sync_route(&mut self) {
        self.with_router(|r, shell| r.sync(shell));
        if self.pcb_tool.copper_drag().is_some() {
            self.with_pcb_tool(|t, shell| t.sync(shell));
        }
        self.sync_tuning();
    }

    pub(super) fn with_router(&mut self, f: impl FnOnce(&mut pcb::Router, &mut Shell)) {
        let mut router = std::mem::take(&mut self.router);
        f(&mut router, self);
        self.router = router;
    }

    /// Whether the active Document is the board, whose Tool `tool.rotate` and
    /// `tool.flip_side` turn.
    /// Swap with a pair of Footprints already selected: swaps them at once and goes back
    /// to Select. With no pair the Tool asks for two picks.
    pub(super) fn swap_selected_pair(&mut self) {
        let Some(pcb) = self.engine.project().and_then(|p| p.pcb()) else {
            return;
        };
        let pair: Vec<Uuid> = self
            .selection()
            .objects
            .iter()
            .copied()
            .filter(|o| pcb.footprint(*o).is_some())
            .collect();
        if let [a, b] = pair[..]
            && self.selection().objects.len() == 2
        {
            let _ = self.run_reporting("pcb.swap", json!({"a": a, "b": b}));
            let _ = self.run_reporting("tool.activate", json!({"tool": "select"}));
        }
    }

    /// X or Y on the board: refused when they would mirror a Footprint, carried by the
    /// move in flight or else selected. The board has only sides; L flips instead.
    pub(super) fn board_mirror_refused(&self) -> bool {
        if !self.board_is_active() {
            return false;
        }
        let Some(pcb) = self.engine.project().and_then(|p| p.pcb()) else {
            return false;
        };
        let objects = match self.pcb_tool.carried() {
            Some(carried) => carried,
            None => &self.selection().objects[..],
        };
        objects.iter().any(|o| pcb.footprint(*o).is_some())
    }

    pub(crate) fn board_is_active(&self) -> bool {
        let pcb = self.engine.project().and_then(|p| p.pcb()).map(|p| p.uuid);
        pcb.is_some() && self.active_document().map(|d| d.document) == pcb
    }
}
