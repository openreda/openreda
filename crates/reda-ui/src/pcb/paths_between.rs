//! Signal Paths between Components:
//! the dialog
//! `pcb.signal_path.create_between` opens. Prototype scene `fanout-paths`, variant A (a form
//! above a list) with the rows of variant C (each path drawn as a chain).
//!
//! - **The form:** the source Component, the destinations, the Nets to consider and how
//!   many series Components to cross (0, 1, 2 or any number). It starts with the selected
//!   Components, the first as the source.
//! - **The list** is what `pcb.signal_path.candidates` returns, every row ticked but those
//!   the board has already. Pointing at a row highlights its path on the board.
//! - **Add to a Matched Group**:
//!   an existing group, or a new one with its name and tolerance.
//! - **Add** is one `batch`: a `pcb.signal_path.add` per ticked row, each with a UUID drawn
//!   here, then `pcb.matched_group.add` or `pcb.matched_group.add_members` naming them.

use std::any::Any;
use std::collections::BTreeSet;

use egui::{Id, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use reda_engine::command::{Command, CommandError, Context, Kind, Meta, Registry};
use reda_engine::model::geom::LengthOrTime;
use reda_engine::model::{Hop, PathEnd, PcbDocument, Project, SignalPath, Uuid};
use reda_engine::pcb::Copper;
use reda_engine::pcb::signal_path::{
    Between, Candidate, DEFAULT_SEARCH_DEPTH, Depth, Route, candidates, check_between,
    matching_nets, stretches_joined,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::command_dialog::{Dialogs, Outcome, ParamsDialog};
use crate::settings::layout;
use crate::shell::Shell;
use crate::theme;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Glyph, Tooltip as _};

pub const COMMAND: &str = "pcb.signal_path.create_between";

/// The window's width.
const WIDTH: f32 = 640.0;
/// The column the tick and the path's name take.
const NAME_COLUMN: f32 = 180.0;
/// The column the Signal Length takes.
const LENGTH_COLUMN: f32 = 72.0;

/// Adds `pcb.signal_path.create_between` to `registry`. The Shell does this for its
/// engine.
pub fn register_all(registry: &mut Registry) {
    registry.add(CreateBetween);
}

/// Opens the dialog on every GUI call of the Command.
pub fn register(dialogs: &mut Dialogs) {
    dialogs.register_always(COMMAND, |shell, params| {
        Box::new(BetweenDialog::new(shell, &params))
    });
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateBetweenParams {
    /// The Component the paths start at; the dialog starts with the first selected one.
    #[serde(default)]
    pub source: Option<Uuid>,
    /// The Components they end at; the dialog starts with the other selected ones.
    #[serde(default)]
    pub destinations: Option<Vec<Uuid>>,
    /// Name patterns of the Nets to consider (`*`, `?`); every Net when left out.
    #[serde(default)]
    pub nets: Option<Vec<String>>,
    /// How many series Components to cross: 0, 1, 2, … or `"any"`. The
    /// `pcb.signal_path.search_depth` Preference in the dialog, 2 without it.
    #[serde(default)]
    pub depth: Option<Depth>,
}

struct CreateBetween;

impl Command for CreateBetween {
    const META: Meta = Meta {
        id: COMMAND,
        title: "Signal Paths between Components…",
        description: "Opens the dialog that proposes Signal Paths from a source Component to \
                      destinations, to be ticked and added in one `batch`, optionally into a \
                      Matched Group. Without the dialog it returns what \
                      `pcb.signal_path.candidates` returns.",
        category: "pcb",
        icon: "net",
        kind: Kind::View,
    };
    type Params = CreateBetweenParams;
    type Output = Value;

    fn run(&self, cx: &mut Context<'_>, p: CreateBetweenParams) -> Result<Value, CommandError> {
        let project = cx.project()?;
        let pcb = project
            .pcb()
            .ok_or_else(|| CommandError::unavailable("the Project has no PCB Document"))?;
        let source = p
            .source
            .ok_or_else(|| CommandError::invalid_params("/source", "name the source Component"))?;
        let query = Between {
            source,
            destinations: p.destinations.unwrap_or_default(),
            nets: p.nets,
            depth: p.depth.unwrap_or(Depth::Hops(DEFAULT_SEARCH_DEPTH)),
        };
        check_between(pcb, &query)?;
        let copper = Copper::of(project);
        Ok(json!({ "candidates": candidates(project, pcb, copper.as_deref(), &query) }))
    }
}

/// The depths the form offers.
const DEPTHS: [(Depth, &str); 4] = [
    (Depth::Hops(0), "0"),
    (Depth::Hops(1), "1"),
    (Depth::Hops(2), "2"),
    (Depth::ANY, "Any"),
];

/// A proposal as the list shows it.
#[derive(Clone)]
pub struct Row {
    pub candidate: Candidate,
    /// Whether each stretch is joined by copper, from the start: an unjoined one is drawn
    /// dashed.
    pub joined: Vec<bool>,
}

/// A row's identity, which keeps its tick while the list changes: its ends and hops.
type RowKey = (PathEnd, PathEnd, Vec<Hop>);

fn key(c: &Candidate) -> RowKey {
    (c.start.clone(), c.end.clone(), c.hops.clone())
}

/// The modal Signal Paths between Components dialog.
pub struct BetweenDialog {
    /// The source Component.
    pub source: Option<Uuid>,
    /// The destination Components, in the order added.
    pub destinations: Vec<Uuid>,
    /// The Net patterns as typed, split by commas or spaces; empty for every Net.
    pub nets: String,
    pub depth: Depth,
    /// Whether the new paths go into a Matched Group.
    pub group_on: bool,
    /// The existing group they go into; `None` for a new one.
    pub group: Option<Uuid>,
    /// A new group's name.
    pub new_group: String,
    /// A new group's tolerance as typed: a bare number is mm.
    pub tolerance: String,
    /// The rows unticked, by their ends and hops.
    unticked: BTreeSet<RowKey>,
    /// The query the rows are for, and the rows.
    cache: Option<(Between, Vec<Row>)>,
    /// The row pointed at, which the board highlights.
    pointed: Option<usize>,
    /// What was highlighted when the window opened, put back when it closes.
    before: Vec<Uuid>,
    /// The list changed under the highlight, which must follow even if the row pointed
    /// at has the same place.
    stale_highlight: bool,
    error: Option<String>,
}

impl BetweenDialog {
    /// The dialog with `params`, else the selected Components and the search depth
    /// Preference.
    pub fn new(shell: &Shell, params: &Value) -> BetweenDialog {
        let p: CreateBetweenParams =
            serde_json::from_value(params.clone()).unwrap_or(CreateBetweenParams {
                source: None,
                destinations: None,
                nets: None,
                depth: None,
            });
        let selected: Vec<Uuid> = (shell.engine().project())
            .and_then(Project::pcb)
            .map(|pcb| {
                (shell.selection().objects.iter())
                    .filter(|o| pcb.footprint(**o).is_some())
                    .copied()
                    .collect()
            })
            .unwrap_or_default();
        let source = p.source.or_else(|| selected.first().copied());
        let destinations = p.destinations.unwrap_or_else(|| {
            (selected.iter())
                .filter(|d| Some(**d) != source)
                .copied()
                .collect()
        });
        let depth =
            p.depth
                .unwrap_or_else(|| match shell.preferences().pcb.signal_path.search_depth {
                    n @ 0..=2 => Depth::Hops(n),
                    _ => Depth::ANY,
                });
        BetweenDialog {
            source,
            destinations,
            nets: p.nets.map(|n| n.join(", ")).unwrap_or_default(),
            depth,
            group_on: false,
            group: None,
            new_group: String::new(),
            tolerance: String::new(),
            unticked: BTreeSet::new(),
            cache: None,
            pointed: None,
            before: shell.highlight().objects.clone(),
            stale_highlight: false,
            error: None,
        }
    }

    /// The typed Net patterns; `None` for every Net.
    pub fn net_patterns(&self) -> Option<Vec<String>> {
        let list: Vec<String> = self
            .nets
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        (!list.is_empty()).then_some(list)
    }

    /// The query the form asks, once it names a source and a destination.
    pub fn query(&self) -> Option<Between> {
        let source = self.source?;
        let destinations: Vec<Uuid> = (self.destinations.iter())
            .filter(|d| **d != source)
            .copied()
            .collect();
        (!destinations.is_empty()).then(|| Between {
            source,
            destinations,
            nets: self.net_patterns(),
            depth: self.depth,
        })
    }

    /// The proposals for the form on `shell`'s board, each with its stretches.
    pub fn rows(&self, shell: &Shell) -> Vec<Row> {
        let (Some(project), Some(query)) = (shell.engine().project(), self.query()) else {
            return Vec::new();
        };
        let Some(pcb) = project.pcb() else {
            return Vec::new();
        };
        let copper = Copper::of(project);
        candidates(project, pcb, copper.as_deref(), &query)
            .into_iter()
            .map(|candidate| {
                let path = path_of(&candidate);
                let joined = (copper.as_deref())
                    .map(|c| stretches_joined(c, pcb, &path))
                    .unwrap_or_default();
                Row { candidate, joined }
            })
            .collect()
    }

    /// The rows, worked out again only when the form changed: the window is modal, so the
    /// board does not change while it is open.
    fn cached_rows(&mut self, shell: &Shell) -> &[Row] {
        let query = self.query();
        let fresh = match (&self.cache, &query) {
            (Some((cached, _)), Some(query)) => cached != query,
            (None, None) => false,
            _ => true,
        };
        if fresh {
            self.pointed = None;
            self.stale_highlight = true;
            self.cache = query.map(|q| (q, self.rows(shell)));
        }
        self.cache.as_ref().map_or(&[], |(_, rows)| rows)
    }

    /// Whether `row` is ticked: never a path the board has.
    pub fn ticked(&self, row: &Candidate) -> bool {
        row.exists.is_none() && !self.unticked.contains(&key(row))
    }

    /// Ticks or unticks `row`.
    pub fn set_ticked(&mut self, row: &Candidate, on: bool) {
        if on {
            self.unticked.remove(&key(row));
        } else {
            self.unticked.insert(key(row));
        }
    }

    /// The tolerance a new group gets: the typed value, mm when it has no unit.
    fn tolerance(&self) -> Result<LengthOrTime, String> {
        let text = self.tolerance.trim();
        LengthOrTime::parse(text)
            .or_else(|_| LengthOrTime::parse(&format!("{text}mm")))
            .ok()
            .filter(|t| !t.is_negative())
            .ok_or_else(|| tr!("paths-between-bad-tolerance"))
    }

    /// The `batch` Add runs for `rows`: one `pcb.signal_path.add` per ticked row, with
    /// the UUIDs `ids` gives in turn, then the group step when the group is ticked.
    pub fn params(&self, rows: &[Row], ids: &mut dyn FnMut() -> Uuid) -> Result<Value, String> {
        let mut steps: Vec<Value> = Vec::new();
        let mut members: Vec<Value> = Vec::new();
        for row in rows.iter().map(|r| &r.candidate).filter(|c| self.ticked(c)) {
            let uuid = ids();
            steps.push(json!({"id": "pcb.signal_path.add", "params": {
                "uuid": uuid, "name": row.name, "start": row.start, "end": row.end,
                "hops": row.hops}}));
            members.push(json!({"kind": "signal_path", "id": uuid}));
        }
        if steps.is_empty() {
            return Err(tr!("paths-between-none-ticked"));
        }
        if self.group_on {
            steps.push(match self.group {
                Some(group) => json!({"id": "pcb.matched_group.add_members",
                    "params": {"group": group, "members": members}}),
                None => {
                    let name = self.new_group.trim();
                    if name.is_empty() {
                        return Err(tr!("paths-between-no-group-name"));
                    }
                    json!({"id": "pcb.matched_group.add", "params": {
                        "name": name, "tolerance": self.tolerance()?.to_string(),
                        "members": members}})
                }
            });
        }
        Ok(json!({ "commands": steps }))
    }

    /// Points at row `index` (or none), highlighting its path on the board.
    fn point(&mut self, shell: &mut Shell, index: Option<usize>) {
        if self.pointed == index && !self.stale_highlight {
            return;
        }
        self.pointed = index;
        self.stale_highlight = false;
        let row = index.and_then(|i| self.cache.as_ref()?.1.get(i));
        let objects = match (row, shell.engine().project().and_then(Project::pcb)) {
            (Some(row), Some(pcb)) => highlight_of(pcb, &row.candidate),
            _ => self.before.clone(),
        };
        // A View Command that only fails on a stale UUID: the highlight then stays as it was.
        let _ = shell.run("view.highlight", json!({ "objects": objects }));
    }
}

/// The proposal as a path, to measure.
fn path_of(c: &Candidate) -> SignalPath {
    SignalPath {
        uuid: Uuid::NIL,
        name: c.name.clone(),
        start: c.start.clone(),
        end: c.end.clone(),
        hops: c.hops.clone(),
    }
}

/// What lights a proposal up on the board: its Nets' copper and its hops.
pub fn highlight_of(pcb: &PcbDocument, c: &Candidate) -> Vec<Uuid> {
    let route = Route {
        hops: c.hops.clone(),
        nets: c.nets.clone(),
    };
    crate::pcb::signal_path_add::route_objects(pcb, &route)
}

/// A Component as the form names it: `U1 · FPGA`, or `U1` with no value.
fn component_label(pcb: &PcbDocument, uuid: Uuid) -> String {
    pcb.footprint(uuid).map_or_else(String::new, |f| {
        if f.fields.value.is_empty() {
            f.designator.clone()
        } else {
            format!("{} · {}", f.designator, f.fields.value)
        }
    })
}

/// The board's Components in Designator order.
fn components(pcb: &PcbDocument) -> Vec<(Uuid, String)> {
    let mut list: Vec<(Uuid, String)> = pcb
        .footprints()
        .map(|f| (f.uuid, component_label(pcb, f.uuid)))
        .collect();
    list.sort_by(|a, b| a.1.cmp(&b.1));
    list
}

fn small(ui: &mut Ui, text: impl Into<String>) -> egui::Response {
    let t = ui.tokens();
    ui.label(t.ty.small.rich(text.into()).color(t.color.text.muted))
}

/// A hairline across the width, with `stack` above and below.
fn rule(ui: &mut Ui) {
    let t = ui.tokens();
    ui.add_space(t.space.stack);
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), t.stroke.hairline),
        Sense::hover(),
    );
    ui.painter().rect_filled(rect, 0.0, t.color.stroke.hairline);
    ui.add_space(t.space.stack);
}

/// A typed value with a space before its unit: `0.5 mm`.
fn spaced(value: &str) -> String {
    match value.find(|c: char| c.is_alphabetic() || c == 'µ') {
        Some(i) => format!("{} {}", &value[..i], &value[i..]),
        None => value.to_owned(),
    }
}

/// A Signal Length as the list shows it: `~` before an estimate.
fn length_text(c: &Candidate) -> String {
    match c.signal_length {
        None => "—".to_owned(),
        Some(nm) => {
            let mark = if c.incomplete { "~" } else { "" };
            format!("{mark}{:.2} mm", nm as f64 / 1e6)
        }
    }
}

impl BetweenDialog {
    fn form(&mut self, ui: &mut Ui, pcb: &PcbDocument) {
        let all = components(pcb);
        let label = |uuid: Uuid| component_label(pcb, uuid);
        widgets::form(Id::NULL.with("paths-between-form")).show(ui, |ui| {
            widgets::form_row(ui, tr!("paths-between-from"), |ui| {
                let text = self.source.map_or_else(|| tr!("paths-between-pick"), label);
                let label = tr!("paths-between-from");
                widgets::dropdown("paths-between-source", text)
                    .width(200.0)
                    .show(ui, |ui| {
                        for (uuid, name) in &all {
                            widgets::choice_value(ui, &mut self.source, Some(*uuid), name);
                        }
                    })
                    .response
                    .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &label));
            });
            widgets::form_row(ui, tr!("paths-between-to"), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let mut removed = None;
                    for d in &self.destinations {
                        ui.add(widgets::badge(label(*d)).tone(widgets::BadgeTone::Accent));
                        let name = tr!("paths-between-remove", component = label(*d));
                        let close = ui
                            .add(widgets::glyph_button(Glyph::Close).icon_size(10.0))
                            .tooltip(&name);
                        close.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
                        if close.clicked() {
                            removed = Some(*d);
                        }
                    }
                    if let Some(d) = removed {
                        self.destinations.retain(|x| *x != d);
                    }
                    let add = ui.add(widgets::link(tr!("paths-between-add-destination")));
                    widgets::menu(&add).show(|ui| {
                        for (uuid, name) in &all {
                            if Some(*uuid) == self.source || self.destinations.contains(uuid) {
                                continue;
                            }
                            if ui.add(widgets::menu_item(name)).clicked() {
                                self.destinations.push(*uuid);
                            }
                        }
                    });
                });
            });
            widgets::form_row(ui, tr!("paths-between-nets"), |ui| {
                ui.horizontal(|ui| {
                    let label = tr!("paths-between-nets");
                    ui.add(
                        widgets::text_field(&mut self.nets)
                            .width(200.0)
                            .hint(tr!("paths-between-every-net")),
                    )
                    .widget_info(|| WidgetInfo::labeled(Role::TextInput, true, label.clone()));
                    let count = matching_nets(pcb, self.net_patterns().as_deref());
                    small(ui, tr!("paths-between-nets-match", count = count));
                });
            });
            widgets::form_row(ui, tr!("paths-between-depth"), |ui| {
                ui.horizontal(|ui| {
                    ui.add(widgets::segmented(&mut self.depth, &DEPTHS));
                    small(ui, tr!("paths-between-depth-note"));
                });
            });
        });
    }

    /// The list; returns the row pointed at.
    fn list(&mut self, ui: &mut Ui, shell: &Shell, pcb: &PcbDocument) -> Option<usize> {
        let t = ui.tokens();
        let rows: Vec<Row> = self.cached_rows(shell).to_vec();
        if self.query().is_none() {
            layout::muted(ui, tr!("paths-between-pick-ends"));
            return None;
        }
        if rows.is_empty() {
            layout::muted(ui, tr!("paths-between-none-found"));
            return None;
        }
        // The header: a tick for every row, the count and how to point.
        ui.horizontal(|ui| {
            let able: Vec<&Candidate> = (rows.iter())
                .map(|r| &r.candidate)
                .filter(|c| c.exists.is_none())
                .collect();
            let on = able.iter().filter(|c| self.ticked(c)).count();
            let mut every = on == able.len() && on > 0;
            let text = tr!("paths-between-proposed", count = rows.len());
            let tick = widgets::checkbox(&mut every, text).indeterminate(on > 0 && on < able.len());
            if ui.add_enabled(!able.is_empty(), tick).changed() {
                for c in able {
                    self.set_ticked(c, every);
                }
            }
            small(ui, tr!("paths-between-point"));
        });
        ui.add_space(t.space.stack);
        let mut pointed = None;
        egui::ScrollArea::vertical()
            .max_height(360.0)
            .show(ui, |ui| {
                widgets::rows(ui, |ui| {
                    for (i, row) in rows.iter().enumerate() {
                        if self.row(ui, pcb, row, self.pointed == Some(i)) {
                            pointed = Some(i);
                        }
                    }
                });
            });
        small(ui, tr!("paths-between-note"));
        pointed
    }

    /// One row: its tick and name, the chain, the Signal Length. Returns whether the
    /// pointer is on it.
    fn row(&mut self, ui: &mut Ui, pcb: &PcbDocument, row: &Row, pointed: bool) -> bool {
        let t = ui.tokens();
        let c = &row.candidate;
        let height = t.row_height().max(26.0);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let on_it = ui.rect_contains_pointer(rect);
        let painter = ui.painter().clone();
        if pointed {
            painter.rect_filled(rect, t.radius.row, t.color.accent.subtle);
        } else if on_it {
            painter.rect_filled(rect, t.radius.row, t.color.fill.hover);
        }
        let exists = c.exists.is_some();
        let name_rect = Rect::from_min_size(rect.min + vec2(4.0, 0.0), vec2(NAME_COLUMN, height));
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(name_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        // A long name is cut at the chain rather than running under it.
        cell.set_clip_rect(name_rect.intersect(ui.clip_rect()));
        let mut on = self.ticked(c);
        if cell
            .add_enabled(!exists, widgets::checkbox(&mut on, &c.name))
            .changed()
        {
            self.set_ticked(c, on);
        }
        // The length, or that the board has the path already.
        let ink = if exists {
            t.color.text.muted
        } else {
            t.color.text.primary
        };
        let right = rect.right() - 6.0;
        let (text, color) = if exists {
            (tr!("paths-between-exists"), t.color.text.muted)
        } else if c.incomplete {
            (length_text(c), t.color.warning.text)
        } else {
            (length_text(c), ink)
        };
        let length_rect = Rect::from_min_max(
            pos2(right - LENGTH_COLUMN, rect.top()),
            pos2(right, rect.bottom()),
        );
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(length_rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        cell.label(t.ty.numeric_small.rich(text).color(color));
        let chain = Rect::from_min_max(
            pos2(name_rect.right() + 6.0, rect.top()),
            pos2(length_rect.left() - 6.0, rect.bottom()),
        );
        // The chain in words, for a screen reader.
        let words = chain_words(pcb, c);
        ui.interact(
            chain,
            Id::NULL.with(("paths-between-chain", &c.name)),
            Sense::hover(),
        )
        .widget_info(|| WidgetInfo::labeled(Role::Label, true, &words));
        draw_chain(ui, &painter, chain, pcb, row, pointed, ink);
        on_it
    }
}

/// A proposal's chain in words: `1 – DQ0 – R1 – DQ0_R – U2 · 1`.
pub fn chain_words(pcb: &PcbDocument, c: &Candidate) -> String {
    let mut parts = vec![start_text(&c.start)];
    for (i, net) in c.net_names.iter().enumerate() {
        parts.push(net.clone());
        if let Some(hop) = c.hops.get(i) {
            parts.push(designator(pcb, hop.component));
        }
    }
    parts.push(end_text(pcb, &c.end));
    parts.join(" – ")
}

fn designator(pcb: &PcbDocument, component: Uuid) -> String {
    pcb.footprint(component)
        .map_or_else(String::new, |f| f.designator.clone())
}

/// The start as the chain names it: only its Pad, since the form names the source.
fn start_text(end: &PathEnd) -> String {
    match end {
        PathEnd::Pad(p) => p.pad.clone(),
        PathEnd::Via(_) => tr!("properties-signal-path-via"),
    }
}

/// The end as the chain names it: `U2 · 1`.
fn end_text(pcb: &PcbDocument, end: &PathEnd) -> String {
    match end {
        PathEnd::Pad(p) => format!("{} · {}", designator(pcb, p.component), p.pad),
        PathEnd::Via(_) => tr!("properties-signal-path-via"),
    }
}

/// A proposal drawn as its chain: the start Pad, a Net, a series Component, a Net, …, the
/// end Pad. A stretch that is not joined by copper yet is dashed.
fn draw_chain(
    ui: &Ui,
    painter: &egui::Painter,
    chain: Rect,
    pcb: &PcbDocument,
    row: &Row,
    pointed: bool,
    ink: egui::Color32,
) {
    let t = ui.tokens();
    let c = &row.candidate;
    let y = chain.center().y;
    let small = t.ty.small.font_id();
    let line_ink = if pointed {
        t.color.accent.solid
    } else {
        t.color.stroke.strong
    };
    // The row pointed at carries the accent line, as the board's highlight does.
    let width = if pointed {
        t.stroke.accent_line
    } else {
        t.stroke.hairline
    };
    let line = Stroke::new(width, line_ink);
    let pill = |x: f32, text: String, right_aligned: bool| -> Rect {
        let galley = painter.layout_no_wrap(text, small.clone(), ink);
        let size = vec2(galley.size().x + 12.0, t.ty.small.line + 2.0);
        let min_x = if right_aligned { x - size.x } else { x };
        let r = Rect::from_min_size(pos2(min_x, y - size.y / 2.0), size);
        painter.rect_filled(r, size.y / 2.0, t.color.fill.control);
        painter.rect_stroke(
            r,
            size.y / 2.0,
            Stroke::new(t.stroke.hairline, line_ink),
            StrokeKind::Inside,
        );
        painter.galley(r.min + vec2(6.0, 1.0), galley, ink);
        r
    };
    // The source is the form's: only its Pad is named here.
    let start_text = start_text(&c.start);
    let end_text = end_text(pcb, &c.end);
    let start = pill(chain.left(), start_text, false);
    let end = pill(chain.right(), end_text, true);
    let ground = if pointed {
        theme::over(t.color.accent.subtle, t.color.surface.floating)
    } else {
        t.color.surface.floating
    };
    let net = |from: f32, to: f32, text: &str, dashed: bool| {
        let (a, b) = (pos2(from, y), pos2(to, y));
        if dashed {
            painter.extend(egui::Shape::dashed_line(&[a, b], line, 4.0, 3.0));
        } else {
            painter.line_segment([a, b], line);
        }
        let galley = painter.layout_no_wrap(text.to_owned(), small.clone(), t.color.text.muted);
        if galley.size().x + 6.0 <= to - from {
            let at = pos2(
                (from + to) / 2.0 - galley.size().x / 2.0,
                y - galley.size().y / 2.0,
            );
            let back = Rect::from_min_size(at, galley.size()).expand2(vec2(3.0, 0.0));
            // The name sits on the line, on the row's own ground.
            painter.rect_filled(back, 0.0, ground);
            painter.galley(at, galley, t.color.text.muted);
        }
    };
    // The hop boxes, sized to their Designators; the Nets share what is left by the room
    // their names need.
    let hops: Vec<(std::sync::Arc<egui::Galley>, f32)> = c
        .hops
        .iter()
        .map(|h| {
            let galley = painter.layout_no_wrap(designator(pcb, h.component), small.clone(), ink);
            let width = galley.size().x + 10.0;
            (galley, width)
        })
        .collect();
    let net_widths: Vec<f32> = c
        .net_names
        .iter()
        .map(|n| {
            painter
                .layout_no_wrap(n.clone(), small.clone(), ink)
                .size()
                .x
                + 14.0
        })
        .collect();
    let boxes: f32 = hops.iter().map(|h| h.1).sum();
    let room = (end.left() - start.right() - boxes).max(0.0);
    let share: f32 = net_widths.iter().sum::<f32>().max(1.0);
    let mut x = start.right();
    for (i, name) in c.net_names.iter().enumerate() {
        let width = room * net_widths.get(i).copied().unwrap_or(0.0) / share;
        let dashed = row.joined.get(i) == Some(&false);
        net(x, x + width, name, dashed);
        x += width;
        if let Some((galley, w)) = hops.get(i) {
            let size = vec2(*w, t.ty.small.line + 2.0);
            let r = Rect::from_min_size(pos2(x, y - size.y / 2.0), size);
            painter.rect_filled(r, t.radius.mark, t.color.fill.control);
            let edge = Stroke::new(t.stroke.hairline, line_ink);
            painter.rect_stroke(r, t.radius.mark, edge, StrokeKind::Inside);
            painter.galley(r.min + vec2(5.0, 1.0), galley.clone(), ink);
            x += w;
        }
    }
}

impl BetweenDialog {
    /// "Add to a Matched Group", the group and, for a new one, its name and tolerance.
    fn group_part(&mut self, ui: &mut Ui, pcb: &PcbDocument) {
        let t = ui.tokens();
        ui.add(widgets::checkbox(
            &mut self.group_on,
            tr!("paths-between-group"),
        ));
        ui.add_enabled_ui(self.group_on, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(t.space.gap + widgets::MARK);
                let text = self
                    .group
                    .and_then(|g| pcb.matched_group(g))
                    .map_or_else(|| tr!("paths-between-new-group"), |g| g.name.clone());
                let label = tr!("paths-between-group-pick");
                widgets::dropdown("paths-between-group", text)
                    .width(140.0)
                    .show(ui, |ui| {
                        for g in pcb.matched_groups() {
                            widgets::choice_value(ui, &mut self.group, Some(g.uuid), &g.name);
                        }
                        widgets::menu_separator(ui);
                        widgets::choice_value(
                            ui,
                            &mut self.group,
                            None,
                            tr!("paths-between-new-group"),
                        );
                    })
                    .response
                    .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &label));
                match self.group.and_then(|g| pcb.matched_group(g)) {
                    None => {
                        let name = tr!("paths-between-group-name");
                        ui.add(
                            widgets::text_field(&mut self.new_group)
                                .width(130.0)
                                .hint(&name),
                        )
                        .widget_info(|| WidgetInfo::labeled(Role::TextInput, true, &name));
                        small(ui, "±");
                        let label = tr!("paths-between-tolerance");
                        let invalid = self.group_on && self.tolerance().is_err();
                        ui.add(
                            widgets::number_field(&mut self.tolerance)
                                .unit("mm")
                                .width(90.0)
                                .invalid(invalid),
                        )
                        .widget_info(|| WidgetInfo::labeled(Role::TextInput, true, &label));
                    }
                    Some(g) => {
                        small(
                            ui,
                            tr!(
                                "paths-between-group-note",
                                tolerance = spaced(&g.tolerance.to_string()),
                                count = g.members.len()
                            ),
                        );
                    }
                }
            });
        });
    }
}

impl ParamsDialog for BetweenDialog {
    fn command(&self) -> &str {
        "batch"
    }

    fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> Outcome {
        let mut outcome = Outcome::Open;
        let mut pointed = None;
        let mut add = false;
        let id = Id::NULL.with("paths-between");
        let modal = {
            let board: &Shell = shell;
            let Some(pcb) = board.engine().project().and_then(Project::pcb) else {
                return Outcome::Cancel;
            };
            crate::modal::Dialog::new(id, tr!("paths-between-title"))
                .width(WIDTH)
                .show(ctx, |ui| {
                    self.form(ui, pcb);
                    rule(ui);
                    pointed = self.list(ui, board, pcb);
                    rule(ui);
                    self.group_part(ui, pcb);
                    if let Some(error) = &self.error {
                        layout::error(ui, error);
                    }
                    let rows = self.cache.as_ref().map_or(&[][..], |c| &c.1[..]);
                    let count = (rows.iter()).filter(|r| self.ticked(&r.candidate)).count();
                    let ready = self.params(rows, &mut || Uuid::NIL);
                    crate::modal::buttons(ui, |ui| {
                        let text = tr!("paths-between-add", count = count);
                        let button = widgets::button(text).primary();
                        add = ui.add_enabled(ready.is_ok(), button).clicked();
                        if ui.add(widgets::button(tr!("dialog-cancel"))).clicked() {
                            outcome = Outcome::Cancel;
                        }
                    });
                })
        };
        if add && let Some((_, rows)) = &self.cache {
            // The new paths' UUIDs come from the engine, so the group step can name them.
            let engine = shell.engine_mut();
            if let Ok(params) = self.params(rows, &mut || engine.new_id()) {
                outcome = Outcome::Run(params);
            }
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
