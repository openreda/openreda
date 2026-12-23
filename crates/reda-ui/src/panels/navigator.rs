//! The Board navigator: one Panel with Nets, Footprints, Zones, Pairs and Signal Paths
//! modes; it replaces a separate Zones panel. Its top has the mode
//! switch, a search box and the Dim, Select and Zoom toggles, which say what clicking a
//! row does. Drawing only: every change is a Command, returned for the window to run.
//!
//! The mode switch is a drop-down: the Panel is about 270 px wide, which holds three mode
//! buttons but not the five v0.4 brings.
//!
//! The rows and what a click runs are in [`rows`], Pairs mode in [`pairs`] and Signal
//! Paths mode in [`paths`], with the cells they share in [`cells`]. Tuning Patterns have
//! no mode: [`tuning`] draws them as child rows under their Net, pair and paths. The
//! mode, search and toggles are this viewer's, kept in egui's memory.

mod cells;
pub mod pairs;
pub mod paths;
pub mod rows;
pub mod tuning;

use std::collections::{BTreeMap, BTreeSet};

use egui::{Id, Rect, Role, ScrollArea, Sense, Stroke, Ui, WidgetInfo};
use reda_engine::model::{PcbDocument, Project, Side, Uuid};
use reda_engine::pcb::LayerZones;
use reda_engine::pcb::zone::FillState;
use reda_engine::preferences::Units;
use reda_engine::render::Rgba;
use serde_json::{Value, json};

use self::rows::{OnClick, Target};
use crate::layout::PanelId;
use crate::panels::layers::layer_name;
use crate::pcb::view::{format_length, parse_hex};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Column, RowLook, Selection, Status, Tooltip as _};

/// A Command for the window to run.
pub type Invocation = (String, Value);

/// What the Panel asks the window for.
#[derive(Clone, Debug)]
pub enum Out {
    /// Runs this Command.
    Run(String, Value),
    /// Calls this Command: its dialog, or a form for the params it lacks.
    Call(String, Value),
    /// What a Messages click would ask for: a settings page.
    Messages(crate::panels::messages::Action),
}

/// The Panel's modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Nets,
    Footprints,
    Zones,
    Pairs,
    Paths,
}

impl Mode {
    const ALL: [Mode; 5] = [
        Mode::Nets,
        Mode::Footprints,
        Mode::Zones,
        Mode::Pairs,
        Mode::Paths,
    ];

    fn title(self) -> String {
        match self {
            Mode::Nets => tr!("nav-mode-nets"),
            Mode::Footprints => tr!("nav-mode-footprints"),
            Mode::Zones => tr!("nav-mode-zones"),
            Mode::Pairs => tr!("nav-mode-pairs"),
            Mode::Paths => tr!("nav-mode-paths"),
        }
    }

    /// Whether the mode lists pairs or paths, with Problems only and a toolbar.
    fn has_problems(self) -> bool {
        matches!(self, Mode::Pairs | Mode::Paths)
    }
}

/// What this viewer set at the Panel's top.
#[derive(Clone, Debug, Default)]
struct State {
    mode: Mode,
    search: String,
    on: OnClick,
    pairs: pairs::View,
    paths: paths::View,
    /// The Nets whose rows are expanded to their Tuning Patterns in Nets mode.
    nets_open: BTreeSet<Uuid>,
    tuning: tuning::View,
}

fn state_id() -> Id {
    Id::NULL.with("board-navigator")
}

/// A row Show in navigator opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// A Differential Pair's, in Pairs mode.
    Pair(Uuid),
    /// A Signal Path's, in Signal Paths mode.
    Path(Uuid),
    /// A Tuning Pattern's, under its owner in the mode showing if that mode lists it,
    /// else under its Net in Nets mode.
    Pattern(Uuid),
}

/// Show in navigator on a pair's or a path's Properties card: the mode that lists it at
/// its row, with a search that hides it cleared. The window shows the Panel.
pub fn show_row(ctx: &egui::Context, row: Row) {
    ctx.data_mut(|d| {
        let state: &mut State = d.get_temp_mut_or_default(state_id());
        match row {
            Row::Pair(pair) => {
                state.mode = Mode::Pairs;
                pairs::show_in_navigator(&mut state.pairs, pair);
            }
            Row::Path(path) => {
                state.mode = Mode::Paths;
                paths::show_in_navigator(&mut state.paths, path);
            }
            Row::Pattern(pattern) => state.tuning.show = Some(pattern),
        }
    });
}

/// The Net colours the swatch offers, besides any colour typed in. They are data: the
/// colours a Net can be given, sent to `pcb.net.set_color` as written here.
pub const NET_COLOURS: [&str; 12] = [
    // theme-exempt: the Net palette is data, the colours a Net can be given
    "#e6194b", "#f58231", "#ffe119", "#bfef45", "#3cb44b", "#42d4f4", "#4363d8", "#911eb4",
    // theme-exempt: the Net palette is data, the colours a Net can be given
    "#f032e6", "#fabed4", "#9a6324", "#a9a9a9",
];

/// How many of the Net colours the palette shows in a row.
const PALETTE_ROW: usize = 6;
/// The width of the palette's field for a typed colour.
const HEX_WIDTH: f32 = 80.0;
/// The width of a Zone row's drag handle.
const GRIP_WIDTH: f32 = 10.0;

/// A dragged Zone row: the Zone and its Layer.
#[derive(Clone, Copy)]
struct ZoneDrag {
    layer: Uuid,
    zone: Uuid,
}

/// Draws the panel into `ui`.
pub fn show(ui: &mut Ui, shell: &Shell) -> Vec<Out> {
    let mut out = Vec::new();
    let mut asked = Vec::new();
    let Some(project) = shell.engine().project() else {
        no_board(ui);
        return asked;
    };
    let Some(pcb) = project.pcb() else {
        no_board(ui);
        return asked;
    };
    let state_id = state_id();
    let mut state: State = ui.data(|d| d.get_temp(state_id)).unwrap_or_default();
    let patterns = tuning::listing(project);
    reveal_pattern(&mut state, project, &patterns, shell.selection());

    top(ui, &mut state);
    ui.separator();
    let look = Look {
        units: shell.board_view().units,
        // The tint of a selected row: live only while this Panel holds keyboard focus.
        selected: Selection::of(ui, true, shell.panel_focused(PanelId::Navigator)),
    };
    let mut clicked = None;
    match state.mode {
        Mode::Pairs => pairs::toolbar(ui, &mut asked),
        Mode::Paths => paths::toolbar(ui, &mut asked),
        _ => {}
    }
    // The Pairs and Signal Paths tables are wider than the Panel: they scroll sideways
    // too.
    let scroll = if state.mode.has_problems() {
        ScrollArea::both()
    } else {
        ScrollArea::vertical()
    };
    scroll.auto_shrink(false).show(ui, |ui| {
        clicked = match state.mode {
            Mode::Nets => {
                let mut nets = Nets {
                    patterns: &patterns,
                    open: &mut state.nets_open,
                    view: &mut state.tuning,
                    asked: &mut asked,
                };
                nets_mode(ui, shell, project, &state.search, look, &mut out, &mut nets)
            }
            Mode::Footprints => footprints(ui, shell, pcb, &state.search, look, &mut out),
            Mode::Zones => {
                let fills = project.zone_fills(pcb.uuid);
                let listing = rows::zones(pcb, fills, &state.search, shell.engine().fonts());
                zones(ui, shell, pcb, &listing.layers, look, &mut out)
            }
            Mode::Pairs => {
                let State {
                    pairs,
                    search,
                    tuning,
                    ..
                } = &mut state;
                let mode = pairs::Mode {
                    view: pairs,
                    patterns: &patterns,
                    tuning,
                };
                pairs::show(ui, shell, project, mode, search, look, &mut asked)
            }
            Mode::Paths => {
                let State {
                    paths,
                    search,
                    tuning,
                    ..
                } = &mut state;
                let mode = paths::Mode {
                    view: paths,
                    patterns: &patterns,
                    tuning,
                };
                paths::show(ui, shell, project, mode, search, look, &mut asked)
            }
        };
    });
    if let Some(target) = clicked {
        out.extend(rows::click(pcb, pcb.uuid, target, state.on));
    }
    ui.data_mut(|d| d.insert_temp(state_id, state));
    out.into_iter()
        .map(|(id, params)| Out::Run(id, params))
        .chain(asked)
        .collect()
}

/// What every mode's rows share.
#[derive(Clone, Copy)]
struct Look {
    units: Units,
    /// How a selected row shows.
    selected: Selection,
}

impl Look {
    fn row(self, selected: bool) -> RowLook {
        RowLook::selected(if selected {
            self.selected
        } else {
            Selection::None
        })
    }
}

/// From the canvas to the list, and Show in navigator, for a Tuning Pattern: opens the
/// rows that list it in the mode showing and scrolls to it. A pattern newly selected on
/// the canvas is shown only where the mode showing lists it; Show in navigator switches
/// to Nets mode where it doesn't, and clears a search or Problems only that hides it.
fn reveal_pattern(
    state: &mut State,
    project: &Project,
    listing: &tuning::Listing,
    selection: &crate::selection::Selection,
) {
    let Some(pcb) = project.pcb() else {
        return;
    };
    let now = tuning::selected(selection, pcb);
    let mut target = None;
    if now != state.tuning.selected {
        state.tuning.selected = now;
        target = now.map(|p| (p, false));
    }
    if let Some(p) = state.tuning.show.take() {
        target = Some((p, true));
    }
    let Some((pattern, show)) = target else {
        return;
    };
    let Some(row) = listing.get(pattern) else {
        return;
    };
    let owners = tuning::owners(pcb, row);
    if show {
        let listed = match state.mode {
            Mode::Pairs => owners.pair.is_some(),
            Mode::Paths => !owners.paths.is_empty(),
            _ => false,
        };
        if !listed {
            state.mode = Mode::Nets;
        }
    }
    match state.mode {
        Mode::Nets => {
            state.nets_open.extend(owners.nets.iter().copied());
            let named = |n: &Uuid| {
                pcb.net(*n)
                    .is_some_and(|n| rows::matches(&n.name, &state.search))
            };
            if show && !owners.nets.iter().any(named) {
                state.search.clear();
            }
        }
        Mode::Pairs => {
            let Some(pair) = owners.pair else {
                return;
            };
            state.pairs.open.insert(pair);
            let all = pairs::listing(project);
            let hidden = !pairs::shown(&all.0, &state.search, &state.pairs)
                .iter()
                .any(|r| r.id() == pair);
            if show && hidden {
                state.search.clear();
                state.pairs.problems_only = false;
            }
        }
        Mode::Paths => {
            if owners.paths.is_empty() {
                return;
            }
            state.paths.open.extend(owners.paths.iter().copied());
            let all = paths::listing(project);
            let hidden = !paths::shown(&all.0, &state.search, &state.paths)
                .iter()
                .any(|r| owners.paths.contains(&r.id()));
            if show && hidden {
                state.search.clear();
                state.paths.problems_only = false;
            }
        }
        Mode::Footprints | Mode::Zones => return,
    }
    state.tuning.scroll_to = Some(pattern);
}

fn no_board(ui: &mut Ui) {
    ui.add_space(ui.tokens().space.gap);
    ui.vertical_centered(|ui| ui.weak(tr!("nav-no-pcb")));
}

/// The mode switch, the search box (with Problems only in Pairs and Signal Paths modes)
/// and the toggles.
fn top(ui: &mut Ui, state: &mut State) {
    let current = state.mode.title();
    let shown = widgets::dropdown("nav-mode", current.as_str()).show(ui, |ui| {
        for mode in Mode::ALL {
            let title = mode.title();
            let on = state.mode == mode;
            let choice = widgets::choice_value(ui, &mut state.mode, mode, title.as_str());
            // Named apart from the Pairs mode's Nets column.
            let label = tr!("nav-mode", mode = title.as_str());
            choice.widget_info(|| WidgetInfo::selected(Role::Button, true, on, &label));
        }
    });
    let label = tr!("nav-mode-label");
    shown.response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, true, &label);
        info.current_text_value = Some(current.clone());
        info
    });
    ui.horizontal(|ui| {
        let width = if state.mode.has_problems() {
            let toggle = widgets::button(tr!("nav-problems-only")).width(ui);
            ui.available_width() - toggle - ui.tokens().space.gap
        } else {
            f32::INFINITY
        };
        let search = ui.add(
            widgets::text_field(&mut state.search)
                .search()
                .hint(tr!("nav-search"))
                .width(width),
        );
        let label = tr!("nav-search-label");
        search.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, &label));
        match state.mode {
            Mode::Pairs => cells::problems_toggle(ui, &mut state.pairs.problems_only),
            Mode::Paths => cells::problems_toggle(ui, &mut state.paths.problems_only),
            _ => {}
        }
    });
    ui.horizontal_wrapped(|ui| {
        for (flag, title, hint) in [
            (&mut state.on.dim, tr!("nav-dim"), tr!("nav-dim-hint")),
            (
                &mut state.on.select,
                tr!("nav-select"),
                tr!("nav-select-hint"),
            ),
            (&mut state.on.zoom, tr!("nav-zoom"), tr!("nav-zoom-hint")),
        ] {
            let on = *flag;
            let response = ui.add(widgets::button(title.as_str()).on(on)).tooltip(hint);
            let label = tr!("nav-on-click", what = title.as_str());
            response.widget_info(|| WidgetInfo::selected(Role::Button, true, on, &label));
            if response.clicked() {
                *flag = !on;
            }
        }
    });
}

/// A read-out cell, named `label` for screen readers.
fn readout(row: &mut widgets::TableRow<'_>, text: &str, label: &str) {
    let response = row.text(text);
    response.widget_info(|| WidgetInfo::labeled(Role::Group, true, label));
}

/// A cell holding a checkbox named `label`; returns the new value when it was clicked.
fn check(
    row: &mut widgets::TableRow<'_>,
    value: bool,
    label: &str,
    hint: Option<&str>,
) -> Option<bool> {
    let mut v = value;
    let mut response = row.ui(|ui| ui.add(widgets::checkbox(&mut v, "")));
    if let Some(hint) = hint {
        response = response.tooltip(hint);
    }
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, v, label));
    response.changed().then_some(v)
}

/// Names a row for screen readers: it is the row's click target, a button named `label`.
fn name_row(row: &egui::Response, selected: bool, label: &str) {
    row.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, label));
}

fn nothing(ui: &mut Ui) {
    ui.add_space(ui.tokens().space.gap);
    ui.vertical_centered(|ui| ui.weak(tr!("nav-nothing")));
}

/// What Nets mode draws beside the v0.1 rows: each Net's Tuning Patterns as child rows.
struct Nets<'a> {
    patterns: &'a tuning::Listing,
    /// The Nets expanded to their patterns.
    open: &'a mut BTreeSet<Uuid>,
    view: &'a mut tuning::View,
    /// What the pattern rows' menus ask for.
    asked: &'a mut Vec<Out>,
}

/// The pairs and Signal Paths each Net is in, for its mark: the pairs' names, then the
/// paths', each by name. Built once per change of the board.
#[derive(Default)]
struct Memberships(BTreeMap<Uuid, (Vec<String>, Vec<String>)>);

fn memberships(project: &Project) -> std::sync::Arc<Memberships> {
    let Some(pcb) = project.pcb() else {
        return std::sync::Arc::default();
    };
    project.derived(pcb.uuid, || {
        let mut out: BTreeMap<Uuid, (Vec<String>, Vec<String>)> = BTreeMap::new();
        let mut pairs: Vec<_> = pcb.diff_pairs().collect();
        pairs.sort_by(|a, b| reda_engine::pcb::natural_cmp(&a.name, &b.name));
        for pair in pairs {
            for net in [pair.positive, pair.negative] {
                out.entry(net).or_default().0.push(pair.name.clone());
            }
        }
        for path in &paths::listing(project).0 {
            let mut seen = BTreeSet::new();
            for net in path.nets.iter().filter_map(|n| n.net) {
                if seen.insert(net) {
                    out.entry(net).or_default().1.push(path.name().to_owned());
                }
            }
        }
        Memberships(out)
    })
}

/// The width of the mark on a Net in a pair or a path, and its dot's radius.
const MEMBER_MARK: f32 = 10.0;
const MEMBER_DOT: f32 = 3.0;

/// The mark on a Net in a pair or a path: a small accent dot after its name, naming them
/// in its tooltip. It is small so the name keeps its room in the narrow Panel.
fn membership_mark(ui: &mut Ui, net: &str, pairs: &[String], paths: &[String]) {
    let names: Vec<String> = pairs
        .iter()
        .map(|p| tr!("nav-net-in-pair-named", pair = p.as_str()))
        .chain(
            paths
                .iter()
                .map(|p| tr!("nav-net-in-path-named", path = p.as_str())),
        )
        .collect();
    let label = tr!("nav-net-member", net = net, names = names.join(", "));
    let size = egui::vec2(MEMBER_MARK, widgets::glyph::BOX);
    let (rect, mark) = ui.allocate_exact_size(size, Sense::hover());
    let ink = ui.tokens().color.accent.text;
    ui.painter().circle_filled(rect.center(), MEMBER_DOT, ink);
    mark.widget_info(|| WidgetInfo::labeled(Role::Group, true, &label));
    mark.tooltip(label);
}

fn nets_mode(
    ui: &mut Ui,
    shell: &Shell,
    project: &Project,
    search: &str,
    look: Look,
    out: &mut Vec<Invocation>,
    more: &mut Nets<'_>,
) -> Option<Target> {
    let pcb = project.pcb()?;
    let ratsnest = &shell.board_view().layers.ratsnest;
    let rows = rows::nets(pcb, ratsnest, search);
    if rows.is_empty() {
        nothing(ui);
        return None;
    }
    let selection = shell.selection();
    let member_of = memberships(project);
    // A chevron column only once the board has a pattern, so a board without keeps the
    // v0.1 rows.
    let expandable = !more.patterns.is_empty();
    let mut clicked = None;
    let mut toggled = None;
    // The Ratsnest box and the colour share the first column, so the name has the room.
    let columns = [
        Column::auto(),
        Column::fill(),
        Column::auto().number(),
        Column::auto().number(),
    ];
    let table = widgets::table("nav-nets").columns(columns);
    table.show(ui, |table| {
        table.header(|h| {
            h.empty();
            h.text(tr!("nav-column-net"));
            h.text(tr!("nav-column-tracks"));
            h.text(tr!("nav-column-length"));
        });
        for row in rows {
            let net = row.name.as_str();
            let selected = selection.nets.contains(&row.uuid);
            let patterns = more.patterns.on_net(row.uuid);
            let open = more.open.contains(&row.uuid);
            let response = table.row_with(look.row(selected), |cells| {
                let label = tr!("nav-ratsnest", net = net);
                let (visible, picked) = cells.ui(|ui| {
                    if expandable {
                        if patterns.is_empty() {
                            let side = ui.tokens().control_height();
                            ui.allocate_exact_size(egui::Vec2::splat(side), Sense::hover());
                        } else if let Some(open) = cells::chevron(ui, net, open) {
                            toggled = Some((row.uuid, open));
                        }
                    }
                    let mut shown = row.ratsnest;
                    let check = ui.add(widgets::checkbox(&mut shown, ""));
                    check.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, shown, &label));
                    ui.add_space(ui.tokens().space.gap / 2.0);
                    let picked = swatch(ui, row.uuid, net, row.color.as_deref());
                    (check.changed().then_some(shown), picked)
                });
                if let Some(visible) = visible {
                    out.push((
                        "pcb.ratsnest.show".to_owned(),
                        json!({"net": row.uuid, "visible": visible}),
                    ));
                }
                if let Some(color) = picked {
                    let params = match color {
                        Some(c) => json!({"nets": [row.uuid], "color": c}),
                        None => json!({"nets": [row.uuid]}),
                    };
                    out.push(("pcb.net.set_color".to_owned(), params));
                }
                match member_of.0.get(&row.uuid) {
                    Some((pairs, paths)) => {
                        cells.ui(|ui| {
                            ui.label(net);
                            membership_mark(ui, net, pairs, paths);
                        });
                    }
                    None => {
                        cells.text(net);
                    }
                }
                let count = row.tracks.to_string();
                let label = tr!("nav-tracks", net = net, count = count.as_str());
                readout(cells, &count, &label);
                let length = format_length(row.length, look.units);
                let label = tr!("nav-length", net = net, length = length.as_str());
                readout(cells, &length, &label);
            });
            name_row(&response, selected, &tr!("nav-net", net = net));
            if response.clicked() {
                clicked = Some(Target::Net(row.uuid));
            }
            if open && !patterns.is_empty() {
                let layout = tuning::Cells {
                    kind: false,
                    before: 1,
                    after: 0,
                };
                let picked = tuning::rows(
                    table, &patterns, net, layout, selection, look, more.view, more.asked,
                );
                if picked.is_some() {
                    clicked = picked;
                }
            }
        }
    });
    if let Some((net, open)) = toggled {
        if open {
            more.open.insert(net);
        } else {
            more.open.remove(&net);
        }
    }
    clicked
}

/// The Net colour swatch of `net`: a click opens the palette. Returns the colour picked,
/// `Some(None)` for No colour.
fn swatch(ui: &mut Ui, net: Uuid, name: &str, color: Option<&str>) -> Option<Option<String>> {
    let t = ui.tokens();
    let shown = color.map_or_else(|| tr!("nav-colour-none"), str::to_owned);
    let label = tr!("nav-colour", net = name, colour = shown.as_str());
    let response = match color.and_then(parse_hex) {
        Some(Rgba([r, g, b, _])) => ui.add(widgets::swatch_rgb(r, g, b).button(label)),
        None => ui.add(widgets::swatch_none().button(label)),
    };
    let mut picked = None;
    let pending_id = Id::NULL.with(("nav-net-colour", net));
    let open = widgets::menu(&response).stay_open().show(|ui| {
        for line in NET_COLOURS.chunks(PALETTE_ROW) {
            ui.horizontal(|ui| {
                for &hex in line {
                    let Some(Rgba([r, g, b, _])) = parse_hex(hex) else {
                        continue;
                    };
                    let label = tr!("nav-colour-pick", colour = hex);
                    let chip = ui.add(widgets::swatch_rgb(r, g, b).button(label));
                    if color == Some(hex) {
                        // The Net's colour is ringed.
                        let ring = Stroke::new(t.stroke.accent_line, t.color.accent.text);
                        let at = chip.rect.expand(t.stroke.accent_line);
                        let radius = t.radius.mark + t.stroke.accent_line;
                        ui.painter()
                            .rect_stroke(at, radius, ring, egui::StrokeKind::Inside);
                    }
                    if chip.clicked() {
                        picked = Some(Some(hex.to_owned()));
                        ui.close();
                    }
                }
            });
            ui.add_space(t.space.gap / 2.0);
        }
        if ui
            .add(widgets::menu_item(tr!("nav-colour-clear")))
            .clicked()
        {
            picked = Some(None);
            ui.close();
        }
        widgets::menu_separator(ui);
        // Any other colour, typed as #rrggbb and written on Enter.
        let mut text: String = ui
            .data(|d| d.get_temp(pending_id))
            .unwrap_or_else(|| color.unwrap_or_default().to_owned());
        let field = ui.add(
            widgets::text_field(&mut text)
                .hint("#rrggbb")
                .width(HEX_WIDTH),
        );
        let label = tr!("nav-colour-hex", net = name);
        field.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, &label));
        let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let typed = text.trim().to_lowercase();
        if entered && parse_hex(&typed).is_some() {
            ui.data_mut(|d| d.remove::<String>(pending_id));
            picked = Some(Some(typed));
            ui.close();
        } else {
            ui.data_mut(|d| d.insert_temp(pending_id, text));
        }
    });
    if open.is_none() {
        // A closed palette forgets what was typed.
        ui.data_mut(|d| d.remove::<String>(pending_id));
    }
    picked
}

fn footprints(
    ui: &mut Ui,
    shell: &Shell,
    pcb: &PcbDocument,
    search: &str,
    look: Look,
    out: &mut Vec<Invocation>,
) -> Option<Target> {
    let rows = rows::footprints(pcb, search);
    if rows.is_empty() {
        nothing(ui);
        return None;
    }
    let selection = shell.selection();
    let mut clicked = None;
    let columns = [
        Column::fill(),
        Column::auto(),
        Column::auto(),
        Column::auto(),
    ];
    let table = widgets::table("nav-footprints").columns(columns);
    table.show(ui, |table| {
        table.header(|h| {
            h.text(tr!("nav-column-designator"));
            h.text(tr!("nav-column-side"));
            h.text(tr!("nav-column-locked"));
            h.text(tr!("nav-column-not-fitted"));
        });
        for row in rows {
            let d = row.designator.as_str();
            let selected = selection.objects.contains(&row.uuid);
            let response = table.row_with(look.row(selected), |cells| {
                cells.text(d);
                let side = match row.side {
                    Side::Top => tr!("nav-side-top"),
                    Side::Bottom => tr!("nav-side-bottom"),
                };
                let label = tr!("nav-side", designator = d, side = side.as_str());
                readout(cells, &side, &label);
                let label = tr!("nav-locked", designator = d);
                if let Some(locked) = check(cells, row.locked, &label, None) {
                    out.push((
                        "pcb.lock".to_owned(),
                        json!({"objects": [row.uuid], "locked": locked}),
                    ));
                }
                let label = tr!("nav-not-fitted", designator = d);
                if let Some(not_fitted) = check(cells, row.not_fitted, &label, None) {
                    out.push((
                        "pcb.footprint.set".to_owned(),
                        json!({"footprints": [row.uuid], "not_fitted": not_fitted}),
                    ));
                }
            });
            name_row(&response, selected, &tr!("nav-footprint", designator = d));
            if response.clicked() {
                clicked = Some(Target::Object(row.uuid));
            }
        }
    });
    clicked
}

/// An area in square millimetres or square mils.
pub(crate) fn format_area(area: i64, units: Units) -> String {
    let (value, unit) = match units {
        Units::Mm => (area as f64 / 1e12, "mm²"),
        Units::Mil => (area as f64 / (25_400.0 * 25_400.0), "mil²"),
    };
    let mut text = format!("{value:.2}");
    if text.contains('.') {
        text = text.trim_end_matches('0').trim_end_matches('.').to_owned();
    }
    format!("{text} {unit}")
}

fn zones(
    ui: &mut Ui,
    shell: &Shell,
    pcb: &PcbDocument,
    layers: &[LayerZones],
    look: Look,
    out: &mut Vec<Invocation>,
) -> Option<Target> {
    let t = ui.tokens();
    ui.horizontal(|ui| {
        let auto = ui
            .add(widgets::button(tr!("nav-auto-order")))
            .tooltip(tr!("nav-auto-order-hint"));
        if auto.clicked() {
            out.push(("pcb.zone.auto_order".to_owned(), json!({})));
        }
        if pcb.zones().any(|z| z.shelved)
            && ui.add(widgets::button(tr!("nav-restore-all"))).clicked()
        {
            out.push(("pcb.zone.restore".to_owned(), json!({})));
        }
    });
    if layers.is_empty() {
        nothing(ui);
        return None;
    }
    let selection = shell.selection();
    let mut clicked = None;
    let mut dropped = None;
    // The drag handle, the shelve box and the stale mark share the first column, so the
    // name has the room; then the name, the Net and the area.
    let columns = [
        Column::auto(),
        Column::fill(),
        Column::auto(),
        Column::auto().number(),
    ];
    for layer in layers {
        let title = pcb
            .layers()
            .layers
            .iter()
            .find(|l| l.uuid == layer.layer)
            .map(|l| layer_name(pcb, l))
            .unwrap_or_default();
        ui.add_space(t.space.gap / 2.0);
        ui.label(t.ty.body_strong.rich(title).color(t.color.text.primary));
        let table = widgets::table(("nav-zones", layer.layer)).columns(columns);
        table.show(ui, |table| {
            for zone in &layer.zones {
                let z = zone.name.as_str();
                let selected = selection.objects.contains(&zone.uuid);
                let row = table.row_with(look.row(selected), |cells| {
                    let drag = ZoneDrag {
                        layer: layer.layer,
                        zone: zone.uuid,
                    };
                    let id = Id::NULL.with(("nav-zone-drag", zone.uuid));
                    let shelve = cells.ui(|ui| {
                        let grip = ui
                            .dnd_drag_source(id, drag, |ui| {
                                let size = egui::vec2(GRIP_WIDTH, widgets::glyph::BOX);
                                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                                grip_lines(ui, rect);
                            })
                            .response;
                        let label = tr!("nav-zone-drag", zone = z);
                        grip.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
                        let small = ui.tokens().space.gap / 2.0;
                        ui.add_space(small);
                        let mut shelved = zone.shelved;
                        let label = tr!("nav-zone-shelve", zone = z);
                        let check = ui
                            .add(widgets::checkbox(&mut shelved, ""))
                            .tooltip(tr!("nav-zone-shelve-hint"));
                        check.widget_info(|| {
                            WidgetInfo::selected(Role::CheckBox, true, shelved, &label)
                        });
                        ui.add_space(small);
                        stale_marker(ui, zone.state == FillState::Stale, z);
                        check.changed().then_some(shelved)
                    });
                    if let Some(shelve) = shelve {
                        let id = if shelve {
                            "pcb.zone.shelve"
                        } else {
                            "pcb.zone.restore"
                        };
                        out.push((id.to_owned(), json!({ "zones": [zone.uuid] })));
                    }
                    cells.text(z);
                    let net = zone
                        .net
                        .and_then(|n| pcb.net(n))
                        .map_or_else(|| tr!("nav-zone-no-net"), |n| n.name.clone());
                    let label = tr!("nav-zone-net", zone = z, net = net.as_str());
                    readout(cells, &net, &label);
                    let area = format_area(zone.outline_area, look.units);
                    let label = tr!("nav-zone-area", zone = z, area = area.as_str());
                    readout(cells, &area, &label);
                });
                name_row(&row, selected, &tr!("nav-zone", zone = z));
                if row.clicked() {
                    clicked = Some(Target::Object(zone.uuid));
                }
                if let Some(drag) = row.dnd_hover_payload::<ZoneDrag>()
                    && drag.layer == layer.layer
                {
                    let after = pointer_below_middle(&row);
                    let y = if after {
                        row.rect.bottom()
                    } else {
                        row.rect.top()
                    };
                    let stroke = Stroke::new(t.stroke.accent_line, t.color.accent.text);
                    row.ctx
                        .layer_painter(row.layer_id)
                        .hline(row.rect.x_range(), y, stroke);
                }
                if let Some(drag) = row.dnd_release_payload::<ZoneDrag>()
                    && drag.layer == layer.layer
                {
                    let after = pointer_below_middle(&row);
                    dropped = Some((layer, drag.zone, zone.uuid, after));
                }
            }
        });
    }
    if let Some((layer, moved, target, after)) = dropped {
        // The full order on the Layer, shelved and filtered-out Zones too.
        let order: Vec<Uuid> = reda_engine::pcb::zone::layer_order(pcb, layer.layer)
            .into_iter()
            .map(|z| z.uuid)
            .collect();
        let new = rows::reordered(&order, moved, target, after);
        if new != order {
            out.push((
                "pcb.zone.reorder".to_owned(),
                json!({"layer": layer.layer, "order": new}),
            ));
        }
    }
    clicked
}

/// Whether the pointer is in the lower half of `row`.
fn pointer_below_middle(row: &egui::Response) -> bool {
    let rect: Rect = row.rect;
    row.ctx
        .input(|i| i.pointer.interact_pos())
        .is_some_and(|p| p.y > rect.center().y)
}

/// The drag handle: three short lines.
fn grip_lines(ui: &Ui, rect: Rect) {
    let t = ui.tokens();
    let stroke = Stroke::new(t.stroke.hairline, t.color.text.muted);
    for dy in [-3.0, 0.0, 3.0] {
        let y = rect.center().y + dy;
        ui.painter()
            .hline(rect.left() + 1.0..=rect.right() - 1.0, y, stroke);
    }
}

/// The stale mark: a warning mark while the Zone needs refilling, else a blank of the
/// same size.
fn stale_marker(ui: &mut Ui, stale: bool, zone: &str) {
    if !stale {
        ui.allocate_exact_size(egui::Vec2::splat(widgets::glyph::BOX), Sense::hover());
        return;
    }
    let response = ui.add(widgets::status_mark(Status::Warning));
    let label = tr!("nav-zone-stale", zone = zone);
    response.widget_info(|| WidgetInfo::labeled(Role::Group, true, &label));
    response.tooltip(label);
}
