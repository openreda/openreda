//! Change ends…: the ends picker of a Signal Path.
//! The path's Properties card (prototype
//! `props-path-group`, variant B: "New ends or hops: it keeps its name and its groups")
//! and the Board navigator's Change ends or hops… both open it, as the GUI call of
//! `pcb.signal_path.set` with only the path.
//!
//! - **Start and End** are each picked from the board's Pads, named as `U1-6`, and Vias,
//!   in a list narrowed by typing. They start at the path's own ends; a gone end starts
//!   empty, which is how a broken path is repaired.
//! - **Hops:** the routes between the two ends, searched as Add Signal Path searches,
//!   through up to the `pcb.signal_path.search_depth` Preference of series Components.
//!   Each route is a row; pointing at one highlights it on the board, and clicking picks
//!   it. The path's own hops are picked when they are among the routes, and the one route
//!   when there is only one.
//! - **Apply** runs `pcb.signal_path.set` with the ends and hops. The path keeps its UUID,
//!   name, rules and groups. A refusal stays in the window.
//!
//! A GUI call that gives more than the path (a name, an end, hops) runs at once.

use std::any::Any;

use egui::{Id, Role, Ui, WidgetInfo};
use reda_engine::command::CommandError;
use reda_engine::model::{Hop, PadKind, PathEnd, PcbDocument, Uuid};
use reda_engine::pcb::natural_cmp;
use reda_engine::pcb::signal_path::{Route, breaks, end_net, search};
use serde_json::{Value, json};

use super::signal_path_add::route_objects;
use crate::command_dialog::{Dialogs, Outcome, ParamsDialog};
use crate::settings::layout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets;

pub const COMMAND: &str = "pcb.signal_path.set";

/// The window's width.
const WIDTH: f32 = 440.0;
/// The width of an end's picker.
const END_WIDTH: f32 = 220.0;
/// The height after which the route list scrolls.
const ROUTES_HEIGHT: f32 = 240.0;

/// Opens the picker on every GUI call of `pcb.signal_path.set`; one that gives more than
/// the path runs at once.
pub fn register(dialogs: &mut Dialogs) {
    dialogs.register_always(COMMAND, |shell, params| {
        Box::new(EndsDialog::new(shell, params))
    });
}

/// An end the picker offers: what it stores and how it is named.
#[derive(Clone, Debug, PartialEq)]
pub struct EndChoice {
    pub end: PathEnd,
    /// `U1-6`, or `Via on D (10, 10 mm)`.
    pub text: String,
    /// The Net it is on, shown muted beside a Pad.
    pub net: String,
}

/// Every end the board offers: each copper Pad number of each Footprint (by Designator,
/// then number) and each Via on a Net.
pub fn end_choices(pcb: &PcbDocument) -> Vec<EndChoice> {
    let net_name = |net: Option<Uuid>| {
        net.and_then(|n| pcb.net(n))
            .map_or_else(String::new, |n| n.name.clone())
    };
    let mut footprints: Vec<_> = pcb.footprints().collect();
    footprints.sort_by(|a, b| natural_cmp(&a.designator, &b.designator).then(a.uuid.cmp(&b.uuid)));
    let mut out = Vec::new();
    for f in footprints {
        let Some(copy) = pcb.footprint_copy(f.footprint) else {
            continue;
        };
        let mut numbers: Vec<(&str, Option<Uuid>)> = Vec::new();
        for pad in copy
            .footprint
            .pads
            .iter()
            .filter(|p| p.kind != PadKind::NonPlated && !p.number.is_empty())
        {
            let net = f.pad_net(pad.uuid);
            match numbers.iter_mut().find(|(n, _)| *n == pad.number) {
                Some((_, known)) => *known = known.or(net),
                None => numbers.push((&pad.number, net)),
            }
        }
        numbers.sort_by(|a, b| natural_cmp(a.0, b.0));
        for (number, net) in numbers {
            out.push(EndChoice {
                end: PathEnd::pad(f.uuid, number),
                text: format!("{}-{number}", f.designator),
                net: net_name(net),
            });
        }
    }
    let mut vias: Vec<EndChoice> = pcb
        .vias()
        .filter(|v| v.net.is_some())
        .map(|v| {
            let net = net_name(v.net);
            let at = format!(
                "{}, {}",
                reda_engine::model::geom::exact_decimal(v.at.x.0, 1_000_000),
                reda_engine::model::geom::exact_decimal(v.at.y.0, 1_000_000)
            );
            EndChoice {
                end: PathEnd::via(v.uuid),
                text: tr!("path-ends-via", net = net.as_str(), at = at.as_str()),
                net,
            }
        })
        .collect();
    vias.sort_by(|a, b| natural_cmp(&a.text, &b.text));
    out.extend(vias);
    out
}

/// What the picker changes.
struct Editing {
    path: Uuid,
    name: String,
    /// The path's ends and hops as they are.
    was: (PathEnd, PathEnd, Vec<Hop>),
    /// Why it is broken, in words; empty while it holds.
    broken: Vec<String>,
    start: Option<PathEnd>,
    end: Option<PathEnd>,
}

/// The routes between two ends, or why there are none.
type Searched = ((PathEnd, PathEnd), Result<Vec<Route>, String>);

/// The Change ends window.
pub struct EndsDialog {
    /// The path, or why there is none to change.
    editing: Result<Editing, String>,
    /// A call that gives more than the path: run as it is.
    passthrough: Option<Value>,
    depth: u32,
    choices: Vec<EndChoice>,
    /// The routes between the picked ends, for those ends; `Err` says why there are none.
    routes: Option<Searched>,
    /// The route picked.
    picked: Option<usize>,
    /// The route pointed at, which the board highlights.
    pointed: Option<usize>,
    /// What was highlighted when the window opened, put back when it closes.
    before: Vec<Uuid>,
    error: Option<String>,
}

impl EndsDialog {
    pub fn new(shell: &Shell, params: Value) -> EndsDialog {
        let more = params
            .as_object()
            .is_some_and(|o| o.keys().any(|k| k != "path"));
        let project = shell.engine().project();
        let pcb = project.and_then(|p| p.pcb());
        let path = params
            .get("path")
            .and_then(|p| p.as_str())
            .and_then(|p| p.parse::<Uuid>().ok())
            .or_else(|| {
                let pcb = pcb?;
                match shell.selection().objects[..] {
                    [one] if pcb.signal_path(one).is_some() => Some(one),
                    _ => None,
                }
            });
        let editing = match (pcb, path.and_then(|p| pcb?.signal_path(p))) {
            (Some(pcb), Some(path)) => {
                let resolves = |end: &PathEnd| end_net(pcb, end).is_some().then(|| end.clone());
                Ok(Editing {
                    path: path.uuid,
                    name: path.name.clone(),
                    was: (path.start.clone(), path.end.clone(), path.hops.clone()),
                    broken: breaks(pcb, path)
                        .iter()
                        .map(|b| b.describe(pcb, path))
                        .collect(),
                    start: resolves(&path.start),
                    end: resolves(&path.end),
                })
            }
            (None, _) => Err(tr!("signal-path-add-no-board")),
            (Some(_), None) => Err(tr!("path-ends-no-path")),
        };
        let mut dialog = EndsDialog {
            editing,
            passthrough: more.then_some(params),
            depth: shell.preferences().pcb.signal_path.search_depth,
            choices: pcb.map(end_choices).unwrap_or_default(),
            routes: None,
            picked: None,
            pointed: None,
            before: shell.highlight().objects.clone(),
            error: None,
        };
        dialog.search(shell);
        dialog
    }

    /// The ends picked, start first, when both are.
    pub fn ends(&self) -> Option<(&PathEnd, &PathEnd)> {
        let e = self.editing.as_ref().ok()?;
        Some((e.start.as_ref()?, e.end.as_ref()?))
    }

    /// Picks `end` as the start (`start`) or the end, and searches again.
    pub fn pick_end(&mut self, shell: &Shell, start: bool, end: PathEnd) {
        if let Ok(e) = &mut self.editing {
            if start {
                e.start = Some(end);
            } else {
                e.end = Some(end);
            }
        }
        self.error = None;
        self.search(shell);
    }

    /// The routes between the picked ends; empty when there are none to pick.
    pub fn routes(&self) -> &[Route] {
        match &self.routes {
            Some((_, Ok(routes))) => routes,
            _ => &[],
        }
    }

    /// The route picked.
    pub fn picked(&self) -> Option<usize> {
        self.picked
    }

    /// Picks route `index`.
    pub fn pick_route(&mut self, index: usize) {
        if index < self.routes().len() {
            self.picked = Some(index);
            self.error = None;
        }
    }

    /// Searches the routes between the picked ends, unless they are the ones searched.
    fn search(&mut self, shell: &Shell) {
        let Some((start, end)) = self.ends().map(|(s, e)| (s.clone(), e.clone())) else {
            self.routes = None;
            self.picked = None;
            return;
        };
        if self
            .routes
            .as_ref()
            .is_some_and(|(ends, _)| *ends == (start.clone(), end.clone()))
        {
            return;
        }
        let Some(project) = shell.engine().project() else {
            return;
        };
        let Some(pcb) = project.pcb() else {
            return;
        };
        let found = if start == end {
            Err(tr!("path-ends-same"))
        } else {
            match (end_net(pcb, &start).flatten(), end_net(pcb, &end).flatten()) {
                (Some(a), Some(b)) => {
                    let routes = search(project, pcb, (&start, &end), (a, b), self.depth);
                    if routes.is_empty() {
                        Err(tr!("path-ends-no-route", depth = self.depth))
                    } else {
                        Ok(routes)
                    }
                }
                _ => Err(tr!("signal-path-add-no-net")),
            }
        };
        let was = self.editing.as_ref().ok().map(|e| &e.was.2);
        self.picked = match &found {
            Ok(routes) => routes
                .iter()
                .position(|r| Some(&r.hops) == was)
                .or((routes.len() == 1).then_some(0)),
            Err(_) => None,
        };
        self.routes = Some(((start, end), found));
    }

    /// The params Apply runs: the path with its new ends and hops. `None` until both ends
    /// and a route are picked, or when nothing would change.
    pub fn params(&self) -> Option<Value> {
        let e = self.editing.as_ref().ok()?;
        let (start, end) = self.ends()?;
        let route = self.routes().get(self.picked?)?;
        if (start, end, &route.hops) == (&e.was.0, &e.was.1, &e.was.2) {
            return None;
        }
        Some(json!({"path": e.path, "start": start, "end": end, "hops": route.hops}))
    }

    /// Points at route `index` (or none), highlighting it on the board.
    fn point(&mut self, shell: &mut Shell, index: Option<usize>) {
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

    /// One end's picker. Returns the end picked this frame.
    fn end_field(&self, ui: &mut Ui, start: bool) -> Option<PathEnd> {
        let e = self.editing.as_ref().ok()?;
        let now = if start { &e.start } else { &e.end };
        let selected = now
            .as_ref()
            .and_then(|end| self.choices.iter().position(|c| c.end == *end));
        // A gone end starts empty: the path's own end no longer resolves.
        let text = match selected {
            Some(i) => self.choices[i].text.clone(),
            None if now.is_none() => tr!("path-ends-gone"),
            None => tr!("path-ends-pick"),
        };
        let choices: Vec<widgets::Choice<'_>> = self
            .choices
            .iter()
            .map(|c| widgets::Choice::new(&c.text).note(&c.net))
            .collect();
        let salt = if start {
            "path-ends-start"
        } else {
            "path-ends-end"
        };
        let picked = widgets::filter_dropdown(salt, text.as_str())
            .width(END_WIDTH)
            .hint(tr!("path-ends-filter"))
            .none_text(tr!("nav-nothing"))
            .show(ui, &choices, selected);
        let label = if start {
            tr!("properties-signal-path-start")
        } else {
            tr!("properties-signal-path-end")
        };
        picked.response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::ComboBox, true, &label);
            info.current_text_value = Some(text.clone());
            info
        });
        picked.index.map(|i| self.choices[i].end.clone())
    }

    /// A route in words: `R1 · 1→2 (A → B)`, or `No hops (A)` on one Net.
    fn route_text(pcb: &PcbDocument, route: &Route) -> String {
        let nets: Vec<String> = route
            .nets
            .iter()
            .map(|n| pcb.net(*n).map_or_else(String::new, |n| n.name.clone()))
            .collect();
        if route.hops.is_empty() {
            return tr!("path-ends-no-hops", nets = nets.join(" → "));
        }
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
        tr!(
            "signal-path-add-row",
            hops = hops.join(", "),
            nets = nets.join(" → ")
        )
    }

    /// The route list. Returns the route pointed at and the one clicked.
    fn route_list(&self, ui: &mut Ui, pcb: &PcbDocument) -> (Option<usize>, Option<usize>) {
        let (mut pointed, mut clicked) = (None, None);
        match &self.routes {
            None => {
                layout::text(ui, tr!("path-ends-pick-both"));
            }
            Some((_, Err(why))) => {
                layout::warning(ui, why);
            }
            Some((_, Ok(routes))) => {
                egui::ScrollArea::vertical()
                    .max_height(ROUTES_HEIGHT)
                    .show(ui, |ui| {
                        for (i, route) in routes.iter().enumerate() {
                            let text = Self::route_text(pcb, route);
                            let row =
                                ui.add(widgets::list_row(text).selected(self.picked == Some(i)));
                            if row.hovered() || row.has_focus() {
                                pointed = Some(i);
                            }
                            if row.clicked() {
                                clicked = Some(i);
                            }
                        }
                    });
            }
        }
        (pointed, clicked)
    }
}

impl ParamsDialog for EndsDialog {
    fn command(&self) -> &str {
        COMMAND
    }

    fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> Outcome {
        if let Some(params) = self.passthrough.take() {
            return Outcome::Run(params);
        }
        let mut outcome = Outcome::Open;
        let mut pointed = None;
        let mut picked_end = None;
        let mut picked_route = None;
        let title = match &self.editing {
            Ok(e) => tr!("path-ends-title", path = e.name.as_str()),
            Err(_) => tr!("properties-signal-path-change-ends"),
        };
        let id = Id::NULL.with("path-ends");
        let modal = {
            let board: &Shell = shell;
            crate::modal::Dialog::new(id, title)
                .width(WIDTH)
                .show(ctx, |ui| {
                    let pcb = board.engine().project().and_then(|p| p.pcb());
                    match (&self.editing, pcb) {
                        (Err(why), _) => {
                            layout::warning(ui, why);
                        }
                        (Ok(_), None) => {}
                        (Ok(e), Some(pcb)) => {
                            layout::text(ui, tr!("properties-signal-path-change-ends-hint"));
                            if !e.broken.is_empty() {
                                let reasons = e.broken.join("; ");
                                layout::error(ui, tr!("path-ends-broken", reasons = reasons));
                            }
                            ui.add_space(ui.tokens().space.stack);
                            widgets::form(Id::NULL.with("path-ends-form")).show(ui, |ui| {
                                widgets::form_row(ui, tr!("properties-signal-path-start"), |ui| {
                                    if let Some(end) = self.end_field(ui, true) {
                                        picked_end = Some((true, end));
                                    }
                                });
                                widgets::form_row(ui, tr!("properties-signal-path-end"), |ui| {
                                    if let Some(end) = self.end_field(ui, false) {
                                        picked_end = Some((false, end));
                                    }
                                });
                            });
                            ui.add_space(ui.tokens().space.stack);
                            ui.label(tr!("properties-signal-path-hops"));
                            (pointed, picked_route) = self.route_list(ui, pcb);
                        }
                    }
                    if let Some(error) = &self.error {
                        layout::error(ui, error);
                    }
                    let ready = self.params();
                    crate::modal::buttons(ui, |ui| {
                        let apply = widgets::button(tr!("path-ends-apply")).primary();
                        if ui.add_enabled(ready.is_some(), apply).clicked()
                            && let Some(params) = ready
                        {
                            outcome = Outcome::Run(params);
                        }
                        if ui.add(widgets::button(tr!("dialog-cancel"))).clicked() {
                            outcome = Outcome::Cancel;
                        }
                    });
                })
        };
        if let Some((start, end)) = picked_end {
            self.pick_end(shell, start, end);
        }
        if let Some(i) = picked_route {
            self.pick_route(i);
        }
        if modal.should_close() && outcome == Outcome::Open {
            outcome = Outcome::Cancel;
        }
        if outcome == Outcome::Open {
            self.point(shell, pointed);
        } else {
            self.point(shell, None);
        }
        outcome
    }

    fn failed(&mut self, error: &CommandError) {
        self.error = Some(error.message.clone());
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
