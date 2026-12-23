//! Add Signal Path from the board:
//! the GUI call of `pcb.signal_path.add` with no ends takes them from the two selected Pads
//! or Vias and searches as the Command does, through up to `pcb.signal_path.search_depth`
//! series Components. One route makes the path at once; several open a list to pick from,
//! each route highlighted on the board while it is pointed at. A refusal (no route, a
//! duplicate) stays in the window.

use std::any::Any;

use egui::Id;
use reda_engine::command::CommandError;
use reda_engine::model::{PathEnd, PcbDocument, Uuid};
use reda_engine::pcb::signal_path::{Route, end_net, search};
use serde_json::{Value, json};

use crate::command_dialog::{Dialogs, Outcome, ParamsDialog};
use crate::settings::layout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets;

pub const COMMAND: &str = "pcb.signal_path.add";

/// Opens the window on a GUI call that gives no ends.
pub fn register(dialogs: &mut Dialogs) {
    dialogs.register(COMMAND, |shell, params| {
        Box::new(AddPathDialog::new(shell, &params))
    });
}

/// The two ends the selection gives, start first: the selected Pads in the order picked,
/// then the selected Vias.
pub fn selected_ends(shell: &Shell) -> Result<(PathEnd, PathEnd), String> {
    let pcb = shell
        .engine()
        .project()
        .and_then(|p| p.pcb())
        .ok_or_else(|| tr!("signal-path-add-no-board"))?;
    let selection = shell.selection();
    let pads = selection.pads.iter().filter_map(|pad| {
        let number = pcb.footprint_pad(*pad)?.number.clone();
        Some(PathEnd::pad(pad.footprint, number))
    });
    let vias = selection
        .objects
        .iter()
        .filter(|o| pcb.via(**o).is_some())
        .map(|v| PathEnd::via(*v));
    let others = selection
        .objects
        .iter()
        .any(|o| pcb.via(*o).is_none() && pcb.signal_path(*o).is_none());
    let ends: Vec<PathEnd> = pads.chain(vias).collect();
    match &ends[..] {
        [a, b] if !others => Ok((a.clone(), b.clone())),
        _ => Err(tr!("signal-path-add-select-two")),
    }
}

/// What the window found when it opened.
enum Found {
    /// The ends, and the routes the search found between them.
    Routes(PathEnd, PathEnd, Vec<Route>),
    /// Why there is nothing to add.
    Nothing(String),
}

/// The Add Signal Path window.
pub struct AddPathDialog {
    found: Found,
    depth: u32,
    /// The route pointed at, which the board highlights.
    pointed: Option<usize>,
    /// What was highlighted when the window opened, put back when it closes.
    before: Vec<Uuid>,
    /// Whether the window has run the one route already.
    ran: bool,
    /// Whether it gave params and waits to hear whether they failed.
    waiting: bool,
    error: Option<String>,
}

impl AddPathDialog {
    pub fn new(shell: &Shell, _params: &Value) -> AddPathDialog {
        let depth = shell.preferences().pcb.signal_path.search_depth;
        let found = match selected_ends(shell) {
            Err(why) => Found::Nothing(why),
            Ok((start, end)) => {
                let project = shell.engine().project().expect("ends come from a board");
                let pcb = project.pcb().expect("ends come from a board");
                match (end_net(pcb, &start).flatten(), end_net(pcb, &end).flatten()) {
                    (Some(a), Some(b)) => {
                        let routes = search(project, pcb, (&start, &end), (a, b), depth);
                        Found::Routes(start, end, routes)
                    }
                    _ => Found::Nothing(tr!("signal-path-add-no-net")),
                }
            }
        };
        AddPathDialog {
            found,
            depth,
            pointed: None,
            before: shell.highlight().objects.clone(),
            ran: false,
            waiting: false,
            error: None,
        }
    }

    /// The routes to pick from; empty when there is nothing to pick.
    pub fn routes(&self) -> &[Route] {
        match &self.found {
            Found::Routes(_, _, routes) => routes,
            Found::Nothing(_) => &[],
        }
    }

    /// The params that add the path along route `index`, or, with `None`, the params that
    /// let the Command search (one route or none).
    pub fn params(&self, index: Option<usize>) -> Option<Value> {
        let Found::Routes(start, end, routes) = &self.found else {
            return None;
        };
        let mut params = json!({"start": start, "end": end, "search_depth": self.depth});
        if let Some(route) = index.and_then(|i| routes.get(i)) {
            params["hops"] = json!(route.hops);
        }
        Some(params)
    }

    /// The route pointed at, which the board highlights.
    pub fn pointed(&self) -> Option<usize> {
        self.pointed
    }

    /// Points at route `index` (or none), highlighting it on the board.
    pub fn point(&mut self, shell: &mut Shell, index: Option<usize>) {
        if self.pointed == index {
            return;
        }
        self.pointed = index;
        let objects = match index.and_then(|i| self.routes().get(i)) {
            Some(route) => shell
                .engine()
                .project()
                .and_then(|p| p.pcb())
                .map(|pcb| route_objects(pcb, route))
                .unwrap_or_default(),
            None => self.before.clone(),
        };
        // A View Command that only fails on a stale UUID: the highlight then stays as it was.
        let _ = shell.run("view.highlight", json!({ "objects": objects }));
    }

    /// Puts back what was highlighted before.
    fn leave(&mut self, shell: &mut Shell) {
        self.point(shell, None);
    }

    /// A route in words: `R1 · 1→2, R4 · 3→6 (A → B → C)`.
    fn row_text(pcb: &PcbDocument, route: &Route) -> String {
        let hops: Vec<String> = route
            .hops
            .iter()
            .map(|h| {
                let name = pcb
                    .footprint(h.component)
                    .map_or_else(String::new, |f| f.designator.clone());
                tr!(
                    "signal-path-add-hop",
                    component = name,
                    from = h.from.clone(),
                    to = h.to.clone()
                )
            })
            .collect();
        let nets: Vec<String> = route
            .nets
            .iter()
            .map(|n| pcb.net(*n).map_or_else(String::new, |n| n.name.clone()))
            .collect();
        tr!(
            "signal-path-add-row",
            hops = hops.join(", "),
            nets = nets.join(" → ")
        )
    }
}

/// What lights a route up on the board: the copper of its Nets (not the Footprints on
/// them, which other routes share) and its hop Components.
pub fn route_objects(pcb: &PcbDocument, route: &Route) -> Vec<Uuid> {
    let mut out: Vec<Uuid> = route
        .nets
        .iter()
        .flat_map(|net| crate::cross_probe::pcb_objects_of(pcb, *net))
        .filter(|o| pcb.footprint(*o).is_none())
        .chain(route.hops.iter().map(|h| h.component))
        .collect();
    out.sort();
    out.dedup();
    out
}

impl ParamsDialog for AddPathDialog {
    fn command(&self) -> &str {
        COMMAND
    }

    fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> Outcome {
        // One route or none: the Command makes the path, or says why not.
        if self.waiting {
            return Outcome::Open;
        }
        if !self.ran
            && self.error.is_none()
            && self.routes().len() <= 1
            && let Some(params) = self.params(None)
        {
            self.ran = true;
            self.waiting = true;
            return Outcome::Run(params);
        }
        let mut outcome = Outcome::Open;
        let mut pointed = None;
        let id = Id::NULL.with("signal-path-add");
        let modal = crate::modal::Dialog::new(id, tr!("signal-path-add-title"))
            .width(440.0)
            .show(ctx, |ui| {
                match &self.found {
                    Found::Nothing(why) => {
                        layout::warning(ui, why);
                    }
                    Found::Routes(_, _, routes) if routes.len() > 1 => {
                        layout::text(ui, tr!("signal-path-add-intro", count = routes.len()));
                        ui.add_space(ui.tokens().space.stack);
                        let pcb = shell.engine().project().and_then(|p| p.pcb());
                        egui::ScrollArea::vertical()
                            .max_height(320.0)
                            .show(ui, |ui| {
                                for (i, route) in routes.iter().enumerate() {
                                    let text = pcb
                                        .map(|pcb| Self::row_text(pcb, route))
                                        .unwrap_or_default();
                                    let row = ui.add(
                                        widgets::list_row(text).selected(self.pointed == Some(i)),
                                    );
                                    if row.hovered() || row.has_focus() {
                                        pointed = Some(i);
                                    }
                                    if row.clicked()
                                        && let Some(params) = self.params(Some(i))
                                    {
                                        outcome = Outcome::Run(params);
                                    }
                                }
                            });
                    }
                    Found::Routes(..) => {}
                }
                if let Some(error) = &self.error {
                    layout::error(ui, error);
                }
                crate::modal::buttons(ui, |ui| {
                    if ui.add(widgets::button(tr!("dialog-cancel"))).clicked() {
                        outcome = Outcome::Cancel;
                    }
                });
            });
        if modal.should_close() && outcome == Outcome::Open {
            outcome = Outcome::Cancel;
        }
        if outcome == Outcome::Open {
            self.point(shell, pointed);
        } else {
            self.leave(shell);
            self.waiting = matches!(outcome, Outcome::Run(_));
        }
        outcome
    }

    fn failed(&mut self, error: &CommandError) {
        self.waiting = false;
        self.error = Some(error.message.clone());
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
