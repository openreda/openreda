//! The Properties panel: the selection's shared properties ([`Properties`]), with
//! `<mixed>` where the selected objects differ, in collapsible regions (General,
//! Location, Graphical, Rules, Checks) under kind chips that narrow the selection. With
//! nothing selected it shows the Document's overview ([`overview`]). Every edit becomes
//! one Command that applies to everything selected; nothing here changes the Project
//! directly.

mod annotation;
mod arc_tool;
mod diff_pair;
mod guides;
pub(crate) use guides::degrees;
mod library;
pub(crate) mod local_grids;
mod member_groups;
mod net_memory;
mod overview;
mod plated_edge;
mod routing_tool;
mod rule_area;
pub(crate) mod rules;
mod sheet_frame;
pub mod signal_path;
mod teardrops;
mod tool_defaults;
mod track;
mod tuning_pattern;
mod unit;
mod via;
mod zone;

use std::collections::BTreeSet;
use std::sync::Arc;

use egui::{Id, Key, Role, Ui, WidgetInfo};
use reda_engine::model::Uuid;
use serde_json::{Value, json};

use crate::placement::Placing;
use reda_engine::model::geom::{Nm, Point};
use reda_engine::preferences::Units;

use crate::keymap::Chord;
use crate::panels::messages::Action;
use crate::properties::{
    ComponentProperties, Edit, Kind, MIXED, NetClassProperty, Numbers, Properties, Region, Shared,
    WireVertices,
};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Column, Tooltip as _};

/// The most a property's text field is wide. In a narrow Dock it takes what its row has
/// left, down to [`MIN_FIELD_WIDTH`].
const FIELD_WIDTH: f32 = 160.0;
const MIN_FIELD_WIDTH: f32 = 72.0;
/// The width of a short field: a new field's name or value.
const SHORT_FIELD_WIDTH: f32 = 80.0;
/// The width of a vertex's coordinate field.
const VERTEX_FIELD_WIDTH: f32 = 70.0;

/// What the panel asks for after a frame.
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    /// Runs this Command.
    Run(&'static str, Value),
    /// Calls this Command: its dialog, or a form for the params it lacks.
    Call(&'static str, Value),
    /// What a Messages click would ask for: a check run, or a settings page.
    Messages(Action),
    /// Shows the panel's lengths in these units: `Ctrl+Q` with the panel focused, which
    /// leaves the canvas's units alone.
    Units(Units),
    /// Show in navigator: the Board navigator in the mode that lists this row, at it.
    ShowInNavigator(crate::panels::navigator::Row),
}

/// Draws the panel for the Shell's selection; returns what its clicks and edits ask for.
pub fn show(ui: &mut Ui, shell: &Shell) -> Vec<Out> {
    // The units key goes where the layout's focus is, not where selections look live.
    let focused = shell.layout().focus
        == Some(crate::layout::TabKey::Panel(
            crate::layout::PanelId::Properties,
        ));
    let toggle = focused && ui.input_mut(take_units_toggle);
    let mut out = content(ui, shell);
    // Tab with a Tool that places from Object Defaults: the keyboard goes to its options,
    // once per press.
    if let Some(request) = shell
        .engine()
        .view()
        .get::<crate::object_defaults::FocusRequest>()
    {
        let id = Id::NULL.with("properties-tool-options-focus");
        let seen: u64 = ui.data(|d| d.get_temp(id)).unwrap_or_default();
        if request.0 != seen {
            ui.data_mut(|d| d.insert_temp(id, request.0));
            tool_defaults::focus_first(ui.ctx(), shell);
        }
    }
    if toggle {
        out.push(Out::Units(match units(shell) {
            Units::Mm => Units::Mil,
            Units::Mil => Units::Mm,
        }));
    }
    out
}

/// Takes the units toggle, Ctrl+Q as the `pcb` keymap writes it (Mod+Q off macOS, but Ctrl
/// on macOS, where Cmd+Q quits): whether it was pressed.
fn take_units_toggle(input: &mut egui::InputState) -> bool {
    let toggle = Chord::parse("Ctrl+Q").expect("a valid chord");
    let before = input.events.len();
    input
        .events
        .retain(|event| !Chord::from_event(event).contains(&toggle));
    input.events.len() != before
}

fn content(ui: &mut Ui, shell: &Shell) -> Vec<Out> {
    let run = |commands: Vec<(&'static str, Value)>| {
        commands
            .into_iter()
            .map(|(id, params)| Out::Run(id, params))
            .collect()
    };
    if let Some(placing) = crate::placement::placing(shell) {
        return run(placing_section(ui, placing));
    }
    if let Some(commands) = via::tool_options(ui, shell) {
        return commands;
    }
    if let Some(commands) = routing_tool::tool_options(ui, shell) {
        return commands;
    }
    if let Some(commands) = zone::tool_options(ui, shell) {
        return run(commands);
    }
    if let Some(commands) = arc_tool::tool_options(ui, shell) {
        return run(commands);
    }
    if let Some(commands) = tool_defaults::show(ui, shell) {
        return run(commands);
    }
    // A running Tool's options replace the overview.
    let tool = shell.tool();
    if tool == crate::tools::Tool::Route && shell.selection().is_empty() {
        ui.weak(tr!("properties-track-tool-running"));
        return Vec::new();
    }
    if tool != crate::tools::Tool::Select && shell.selection().is_empty() {
        ui.weak(tr!("properties-tool-running", tool = tool.id()));
        return Vec::new();
    }
    if shell.selection().is_empty()
        && shell
            .active_document()
            .is_some_and(|d| crate::bars::document_type(shell, d.document).is_some())
    {
        return overview::show(ui, shell);
    }
    // A Footprint's own Guide, which no Project holds.
    if let Some(host) = guides::Host::footprint(shell) {
        let mut out = Vec::new();
        if guides::selected(ui, shell, Some(host), units(shell), &mut out) {
            return out;
        }
    }
    let Some(project) = shell.engine().project() else {
        ui.weak(tr!("properties-nothing-selected"));
        return Vec::new();
    };
    // A Differential Pair, a Rule Area, a Signal Path and a Tuning Pattern have summary
    // cards of their own.
    if let Some(out) = diff_pair::show(ui, shell, project) {
        return out;
    }
    if let Some(out) = rule_area::show(ui, shell, project) {
        return out;
    }
    if let Some(out) = signal_path::show(ui, shell, project) {
        return out;
    }
    if let Some(out) = tuning_pattern::show(ui, shell, project) {
        return out;
    }
    let properties = Properties::of(project, shell.selection());
    if properties.count == 0 {
        ui.weak(tr!("properties-nothing-selected"));
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut edits = Vec::new();
    let mut numbers = Vec::new();
    // An always-shown bar keeps the width steady, so wrapped values can't make the bar
    // come and go from frame to frame.
    egui::ScrollArea::vertical()
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .show(ui, |ui| {
            ui.label(tr!("properties-selected", count = properties.count));
            chips(ui, shell, &properties, &mut out);
            out.extend(teardrops::show(ui, project, shell.selection()));
            out.extend(crate::pcb::unused_layers::properties(ui, shell));
            for uuid in &shell.selection().objects {
                if let Some(reda_engine::model::Object::PcbText(text)) = project.object(*uuid) {
                    let omitted = reda_engine::pcb::text_geometry(&text, shell.engine().fonts())
                        .dropped_lines;
                    if omitted > 0 {
                        ui.colored_label(
                            ui.tokens().color.warning.text,
                            tr!("properties-text-frame-omitted", count = omitted),
                        );
                    }
                }
            }
            let selected_via = match shell.selection().objects.as_slice() {
                [id] => project
                    .pcb()
                    .and_then(|pcb| pcb.via(*id).map(|via| (pcb, via))),
                _ => None,
            };
            let general = selected_via.is_some()
                || properties.component.is_some()
                || properties.net_class.is_some()
                || properties.local_edits.is_some();
            if general {
                region(
                    ui,
                    shell,
                    "general",
                    tr!("properties-region-general"),
                    |ui| {
                        if let Some((pcb, v)) = selected_via {
                            via::selected(ui, shell, pcb, v, &mut out);
                        }
                        if let Some(component) = &properties.component {
                            component_section(ui, shell, component, &mut edits, &mut out);
                        }
                        if let Some(rows) = unit::rows(project, &shell.selection().objects) {
                            numbers.extend(unit::section(ui, &rows, field_label));
                        }
                        if let Some(class) = &properties.net_class {
                            net_class_row(ui, class, &mut edits);
                        }
                        if let Some(local) = &properties.local_edits
                            && let Some(revert) = rules::local_edits(ui, local)
                        {
                            out.push(Out::Run(revert.0, revert.1));
                        }
                    },
                );
            }
            for (key, title, region_of) in [
                (
                    "location",
                    tr!("properties-region-location"),
                    Region::Location,
                ),
                (
                    "graphical",
                    tr!("properties-region-graphical"),
                    Region::Graphical,
                ),
            ] {
                if properties
                    .numbers
                    .rows
                    .iter()
                    .any(|r| r.region == region_of)
                {
                    region(ui, shell, key, title, |ui| {
                        numbers_section(
                            ui,
                            key,
                            &properties.numbers,
                            region_of,
                            units(shell),
                            &mut numbers,
                        );
                        if region_of == Region::Graphical
                            && let Some((pcb, via)) = selected_via
                        {
                            widgets::form(("via-diameters", via.uuid))
                                .show(ui, |ui| via::diameter_rows(ui, shell, pcb, via, &mut out));
                        }
                    });
                }
            }
            if let Some(list) = &properties.vertices {
                region(
                    ui,
                    shell,
                    "vertices",
                    tr!("properties-region-vertices"),
                    |ui| {
                        let grid = shell
                            .active_document()
                            .map_or(crate::grid::SCHEMATIC_DEFAULT, |t| shell.grid(t.document).x);
                        vertex_section(ui, list, units(shell), grid, &mut edits);
                    },
                );
            }
            let board = guides::Host::board(project);
            let guide = guides::selected(ui, shell, board, units(shell), &mut out)
                || local_grids::selected(ui, shell, project, units(shell), &mut out);
            track::show(ui, shell, project, units(shell), &mut out);
            plated_edge::show(ui, shell, project, &mut out);
            annotation::show(ui, shell, project, units(shell), &mut out);
            zone::zones_section(ui, shell, &mut numbers);
            zone::keepouts_section(ui, shell, &mut numbers);
            if let Some(found) = &properties.rules {
                rules::show(ui, shell, found, units(shell), &mut out);
            }
            let mut objects = shell.selection().objects.clone();
            objects.extend(shell.selection().pads.iter().map(|p| p.footprint));
            let violations = crate::properties::overview::violations_on(shell, &objects);
            if !violations.is_empty() {
                region(ui, shell, "checks", tr!("properties-region-checks"), |ui| {
                    for (_, severity, text) in &violations {
                        ui.horizontal(|ui| {
                            overview::severity_dot(ui, *severity);
                            ui.label(text);
                        });
                    }
                });
            }
            if properties.component.is_none()
                && !guide
                && properties.vertices.is_none()
                && !properties.details.is_empty()
            {
                region(ui, shell, "stored", tr!("properties-region-stored"), |ui| {
                    widgets::form("properties-details").show(ui, |ui| {
                        for (name, value) in &properties.details {
                            widgets::form_row(ui, name, |ui| ui.label(value));
                        }
                    });
                });
            }
        });
    out.extend(
        edits
            .iter()
            .filter_map(|edit| properties.command(edit))
            .chain(numbers)
            .map(|(id, params)| Out::Run(id, params)),
    );
    out
}

/// The kind chips of a mixed selection, "Track (12) · Via (3)": a click narrows the
/// selection to that kind, and the clear button puts back the selection it narrowed.
fn chips(ui: &mut Ui, shell: &Shell, properties: &Properties, out: &mut Vec<Out>) {
    let id = Id::NULL.with("properties-narrowed-from");
    let saved: Option<Arc<crate::selection::Selection>> = ui.data(|d| d.get_temp(id));
    if properties.kinds.len() < 2 && saved.is_none() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for (i, (kind, n)) in properties.kinds.iter().enumerate() {
            if i > 0 {
                ui.weak("·");
            }
            let label = format!("{} ({n})", kind_title(kind));
            if ui.add(widgets::button(label)).clicked()
                && properties.kinds.len() > 1
                && let Some((cmd, params)) = properties.narrow(kind)
            {
                let before = Arc::new(shell.selection().clone());
                ui.data_mut(|d| d.insert_temp(id, before));
                out.push(Out::Run(cmd, params));
            }
        }
        if let Some(before) = &saved {
            let clear = ui.add(widgets::button(tr!("properties-chips-clear")));
            if clear.clicked() {
                let params = serde_json::to_value(before.as_ref()).unwrap_or_default();
                out.push(Out::Run("selection.set", params));
                ui.data_mut(|d| d.remove::<Arc<crate::selection::Selection>>(id));
            }
        }
    });
    // A selection made elsewhere forgets what the chips narrowed.
    if let Some(before) = saved
        && properties.kinds.len() > 1
        && *before != *shell.selection()
    {
        ui.data_mut(|d| d.remove::<Arc<crate::selection::Selection>>(id));
    }
}

/// An object kind's name for people: `sheet_text` reads "Sheet Text".
fn kind_title(kind: &str) -> String {
    kind.split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The regions the user collapsed, as `state.json` keeps them; read once per window.
fn collapsed(ui: &Ui, shell: &Shell) -> Arc<BTreeSet<String>> {
    let id = Id::NULL.with("properties-collapsed");
    if let Some(set) = ui.data(|d| d.get_temp::<Arc<BTreeSet<String>>>(id)) {
        return set;
    }
    let set = Arc::new(
        shell
            .engine()
            .user_dirs()
            .map(|dirs| reda_engine::state::read(dirs).properties_collapsed)
            .unwrap_or_default(),
    );
    ui.data_mut(|d| d.insert_temp(id, set.clone()));
    set
}

/// Opens `key` (`open`) or collapses it, and keeps that in `state.json`.
fn set_open(ui: &Ui, shell: &Shell, key: &str, open: bool) {
    let mut set = (*collapsed(ui, shell)).clone();
    match open {
        true => set.remove(key),
        false => set.insert(key.to_owned()),
    };
    ui.data_mut(|d| d.insert_temp(Id::NULL.with("properties-collapsed"), Arc::new(set)));
    if let Some(dirs) = shell.engine().user_dirs() {
        let key = key.to_owned();
        let _ = reda_engine::state::update(dirs, |s| match open {
            true => {
                s.properties_collapsed.remove(&key);
            }
            false => {
                s.properties_collapsed.insert(key);
            }
        });
    }
}

/// One collapsible region, `key` naming it in `state.json`; open unless the user
/// collapsed it.
fn region<R>(
    ui: &mut Ui,
    shell: &Shell,
    key: &str,
    title: String,
    add: impl FnOnce(&mut Ui) -> R,
) -> widgets::SectionResponse<R> {
    let open = !collapsed(ui, shell).contains(key);
    let header = ui
        .push_id(("properties-region", key), |ui| {
            ui.add(widgets::section_header(title, open))
        })
        .inner;
    if header.clicked() {
        set_open(ui, shell, key, !open);
    }
    let body = open.then(|| add(ui));
    widgets::SectionResponse { header, body }
}

/// The vertex list of the one Wire selected: Index, X and Y for each vertex (X and Y
/// typed as lengths, a bare number in `units`), a Remove button on each row while more
/// than two are left, and Add, which puts a new end one snap grid (`grid`) on.
fn vertex_section(ui: &mut Ui, list: &WireVertices, units: Units, grid: Nm, edits: &mut Vec<Edit>) {
    ui.label(tr!("properties-vertices"));
    let removable = list.vertices.len() > 2;
    let columns = [
        Column::auto().number(),
        Column::auto(),
        Column::auto(),
        Column::auto(),
    ];
    let table = widgets::table("properties-vertices").columns(columns);
    table.show(ui, |table| {
        table.header(|h| {
            h.text(tr!("properties-vertex-index"));
            h.text(tr!("properties-vertex-x"));
            h.text(tr!("properties-vertex-y"));
            h.empty();
        });
        for (i, at) in list.vertices.iter().enumerate() {
            table.row(|row| {
                row.text(i.to_string());
                let axes = [("x", at.x), ("y", at.y)];
                for (axis, value) in axes {
                    let key = format!("vertex-{}-{i}-{axis}", list.wire);
                    let shown = Shared::Same(crate::pcb::view::format_length(value, units));
                    let label = tr!("properties-vertex-field", index = i as i64, axis = axis);
                    if let Some(text) = row.ui(|ui| vertex_field(ui, &key, &label, &shown))
                        && let Some(length) = parse_length(&text, units)
                    {
                        let to = match axis {
                            "x" => Point::new(length, at.y),
                            _ => Point::new(at.x, length),
                        };
                        edits.push(Edit::Vertex(i, to));
                    }
                }
                // A small × named Remove: the row has no room for the word.
                let remove = row.ui_enabled(removable, |ui| {
                    let side = ui.tokens().row_height();
                    ui.add(widgets::glyph_button(widgets::Glyph::Close).side(side))
                });
                let name = tr!("properties-vertex-remove");
                remove.widget_info(|| WidgetInfo::labeled(Role::Button, removable, name.clone()));
                let tip = tr!("properties-vertex-remove-tip", index = i as i64);
                if remove.tooltip(tip).clicked() {
                    edits.push(Edit::RemoveVertex(i));
                }
            });
        }
    });
    if ui
        .add(widgets::button(tr!("properties-vertex-add")))
        .clicked()
    {
        edits.push(Edit::AddVertex(grid));
    }
}

/// A coordinate field in the vertex list, labelled for accessibility but drawn without
/// its own label (the column headers name it).
fn vertex_field(ui: &mut Ui, key: &str, label: &str, value: &Shared<String>) -> Option<String> {
    let id = Id::NULL.with(("properties-field", key));
    let shown = value.same().cloned().unwrap_or_default();
    let mut draft: Draft = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let focused = ui.memory(|m| m.has_focus(id));
    if draft.shown.as_ref() != Some(&shown) && !focused {
        draft = Draft {
            text: shown.clone(),
            shown: Some(shown.clone()),
            committed: None,
        };
    }
    let field = widgets::text_field(&mut draft.text).id(id);
    let response = ui.add(field.width(VERTEX_FIELD_WIDTH));
    let name = label.to_owned();
    response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, name.as_str()));
    if response.changed() {
        draft.committed = None;
    }
    let mut committed = None;
    if response.lost_focus() && draft.text != shown && draft.committed.as_ref() != Some(&draft.text)
    {
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            draft.text = shown.clone();
        } else {
            draft.committed = Some(draft.text.clone());
            committed = Some(draft.text.clone());
        }
    }
    ui.data_mut(|d| d.insert_temp(id, draft));
    committed
}

/// `text` as a length: a bare number in `units`, else a length with its unit.
fn parse_length(text: &str, units: Units) -> Option<Nm> {
    let text = text.trim();
    match text.parse::<f64>() {
        Ok(v) => Some(Nm(match units {
            Units::Mm => (v * 1e6).round() as i64,
            Units::Mil => (v * 25_400.0).round() as i64,
        })),
        Err(_) => Nm::parse(&text.replace(' ', "")).ok(),
    }
}

/// The units the panel shows lengths in, and reads a bare number typed into a length field
/// in: its own after `Ctrl+Q` there, else the board's units on a PCB, else those of the
/// sheet's grid.
fn units(shell: &Shell) -> Units {
    if let Some(units) = shell.properties_units() {
        return units;
    }
    let Some(tab) = shell.active_document() else {
        return Units::Mm;
    };
    if shell.is_pcb(tab.document) {
        shell.board_view().units
    } else if crate::grid::is_imperial(shell.grid(tab.document).x) {
        Units::Mil
    } else {
        Units::Mm
    }
}

/// A numeric property's label.
fn number_label(name: &str) -> String {
    match name {
        "height" => tr!("properties-height"),
        "thickness" => tr!("properties-thickness"),
        "rotation" => tr!("properties-rotation"),
        "clearance" => tr!("properties-clearance"),
        "min_width" => tr!("properties-min-width"),
        "x" => tr!("properties-x"),
        "y" => tr!("properties-y"),
        "width" => tr!("properties-width"),
        "length" => tr!("properties-length"),
        "radius" => tr!("properties-track-radius"),
        "diameter" => tr!("via-start-diameter"),
        "hole" => tr!("via-hole-size"),
        "offset" => tr!("properties-dimension-offset"),
        "extension_width" => tr!("properties-dimension-extension-width"),
        "gap" => tr!("properties-dimension-gap"),
        "text_gap" => tr!("properties-dimension-text-gap"),
        "arrow_size" => tr!("properties-dimension-arrow-size"),
        "arrow_length" => tr!("properties-dimension-arrow-length"),
        other => other.to_owned(),
    }
}

/// The selection's numeric properties. Each field takes a numeric expression; it runs per
/// object and commits as one Command (a `batch` for several objects), or, when it fails
/// for any object, commits nothing and says why under the field.
fn numbers_section(
    ui: &mut Ui,
    key: &str,
    numbers: &Numbers,
    region: Region,
    units: Units,
    out: &mut Vec<(&'static str, Value)>,
) {
    widgets::form(("properties-numbers", key)).show(ui, |ui| {
        for row in numbers.rows.iter().filter(|r| r.region == region) {
            let error_id = Id::NULL.with(("properties-number-error", row.name));
            let value = match &row.value {
                Shared::Mixed => Shared::Mixed,
                Shared::Same(None) => Shared::Same(String::new()),
                Shared::Same(Some(v)) => Shared::Same(match row.kind {
                    Kind::Length => crate::pcb::view::format_length(Nm(*v), units),
                    Kind::Angle => format!("{} deg", *v as f64 / 1000.0),
                }),
            };
            let key = format!("number-{}", row.name);
            let label = number_label(row.name);
            if let Some(text) = text_field(ui, &key, &label, &value, true) {
                match numbers.command(row.name, &text, units) {
                    Ok(command) => {
                        out.extend(command);
                        ui.data_mut(|d| d.remove::<String>(error_id));
                    }
                    Err(why) => ui.data_mut(|d| {
                        d.insert_temp(error_id, why);
                    }),
                }
            }
            ui.end_row();
            if let Some(why) = ui.data(|d| d.get_temp::<String>(error_id)) {
                ui.label("");
                ui.add(widgets::invalid_message(why));
                ui.end_row();
            }
        }
    });
}

/// While a Part is being placed (Tab opens the panel then): its Designator, value and
/// Footprint, which `tool.place.set` changes for this and later placements.
fn placing_section(ui: &mut Ui, placing: &Placing) -> Vec<(&'static str, Value)> {
    let mut out = Vec::new();
    ui.label(tr!(
        "properties-placing",
        part = placing.copy.part.name.clone()
    ));
    ui.separator();
    widgets::form("properties-placing").show(ui, |ui| {
        let designator = Shared::Same(placing.designator.clone().unwrap_or_default());
        let label = field_label("designator");
        if let Some(text) = text_field(ui, "placing-designator", &label, &designator, true) {
            out.push(("tool.place.set", json!({ "designator": text })));
        }
        ui.end_row();
        let value = placing
            .fields
            .get("value")
            .cloned()
            .unwrap_or_else(|| placing.copy.part.fields.value.clone());
        let label = field_label("value");
        if let Some(text) = text_field(ui, "placing-value", &label, &Shared::Same(value), true) {
            out.push(("tool.place.set", json!({ "fields": {"value": text} })));
        }
        ui.end_row();
        ui.add(widgets::form_name(tr!("properties-footprint")));
        let current = placing
            .footprint
            .or_else(|| placing.copy.part.footprints.first().copied());
        let name = |uuid: Uuid| {
            placing
                .copy
                .footprints
                .iter()
                .find(|f| f.footprint.uuid == uuid)
                .map_or_else(|| uuid.to_string(), |f| f.footprint.name.clone())
        };
        let selected = current.map_or_else(|| tr!("properties-no-footprint"), name);
        let width = unlocked_value_width(ui);
        let response = widgets::dropdown("properties-placing-footprint", selected)
            .width(width)
            .max_width(width)
            .show(ui, |ui| {
                for f in &placing.copy.footprints {
                    let uuid = f.footprint.uuid;
                    let chosen = current == Some(uuid);
                    let row = widgets::choice(chosen, f.footprint.name.as_str());
                    if ui.add(row).clicked() && !chosen {
                        out.push(("tool.place.set", json!({ "footprint": uuid })));
                    }
                }
            })
            .response;
        let label = tr!("properties-footprint");
        response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label.clone()));
        ui.end_row();
    });
    out
}

/// A field's label: the built-in ones translated, free-form ones as named.
fn field_label(name: &str) -> String {
    match name {
        "designator" => tr!("properties-designator"),
        "value" => tr!("properties-value"),
        "description" => tr!("properties-description"),
        "datasheet" => tr!("properties-datasheet"),
        "manufacturer" => tr!("properties-manufacturer"),
        "mpn" => tr!("properties-mpn"),
        "keywords" => tr!("properties-keywords"),
        other => other.to_owned(),
    }
}

fn component_section(
    ui: &mut Ui,
    shell: &Shell,
    component: &ComponentProperties,
    edits: &mut Vec<Edit>,
    out: &mut Vec<Out>,
) {
    library::rows(ui, shell, component, out);
    widgets::form("properties-component").show(ui, |ui| {
        for row in &component.fields {
            let label = field_label(&row.name);
            // Edited from the board, which fields show on the sheet is not set here.
            let on_sheet = component.footprints.is_empty();
            let mut visible = None;
            let typed = text_field_then(ui, &row.name, &label, &row.value, row.editable, |ui| {
                if !on_sheet {
                    return;
                }
                let mixed = row.visible == Shared::Mixed;
                let mut shown = row.visible.same().copied().unwrap_or(false);
                let check = widgets::checkbox(&mut shown, "").indeterminate(mixed);
                let response = ui.add(check);
                let name = tr!("properties-show-field", field = label.clone());
                response.widget_info(|| WidgetInfo::labeled(Role::CheckBox, true, name.clone()));
                if response
                    .tooltip(tr!("properties-show-field-hint"))
                    .clicked()
                {
                    visible = Some(shown);
                }
            });
            if let Some(text) = typed {
                edits.push(Edit::Field(row.name.clone(), text));
            }
            if let Some(shown) = visible {
                edits.push(Edit::Visible(row.name.clone(), shown));
            }
            ui.end_row();
        }

        ui.add(widgets::form_name(tr!("properties-footprint")));
        footprint_combo(ui, component, edits);
        ui.end_row();
    });
    if component.footprints.is_empty() {
        field_locks(ui, component, edits);
    }

    flag(
        ui,
        &component.in_bom,
        tr!("properties-in-bom"),
        Edit::InBom,
        edits,
    );
    flag(
        ui,
        &component.in_cpl,
        tr!("properties-in-cpl"),
        Edit::InCpl,
        edits,
    );
    flag(
        ui,
        &component.not_fitted,
        tr!("properties-not-fitted"),
        Edit::NotFitted,
        edits,
    );

    new_field(ui, edits);
}

/// A lock per field, wrapped under the fields: a Locked Field can still be edited here,
/// and Update from Library leaves it alone.
fn field_locks(ui: &mut Ui, component: &ComponentProperties, edits: &mut Vec<Edit>) {
    ui.horizontal_wrapped(|ui| {
        ui.add(widgets::form_name(tr!("properties-locked-fields")))
            .tooltip(tr!("properties-lock-field-hint"));
        for row in component.fields.iter().filter(|r| r.name != "designator") {
            let label = field_label(&row.name);
            let mixed = row.locked == Shared::Mixed;
            let mut locked = row.locked.same().copied().unwrap_or(false);
            let check = widgets::checkbox(&mut locked, label.as_str()).indeterminate(mixed);
            let response = ui.add(check);
            let name = tr!("properties-lock-field", field = label.clone());
            response.widget_info(|| WidgetInfo::labeled(Role::CheckBox, true, name.clone()));
            if response
                .tooltip(tr!("properties-lock-field-hint"))
                .clicked()
            {
                edits.push(Edit::Locked(row.name.clone(), locked));
            }
        }
    });
}

/// A Component flag's tick box, indeterminate while the selection is mixed.
fn flag(
    ui: &mut Ui,
    value: &Shared<bool>,
    label: String,
    edit: fn(bool) -> Edit,
    edits: &mut Vec<Edit>,
) {
    let mixed = *value == Shared::Mixed;
    let mut on = value.same().copied().unwrap_or(false);
    if ui
        .add(widgets::checkbox(&mut on, label).indeterminate(mixed))
        .clicked()
    {
        edits.push(edit(on));
    }
}

fn footprint_combo(ui: &mut Ui, component: &ComponentProperties, edits: &mut Vec<Edit>) {
    let selected = match &component.footprint {
        Shared::Mixed => MIXED.to_owned(),
        Shared::Same(None) => tr!("properties-no-footprint"),
        Shared::Same(Some(uuid)) => component
            .alternates
            .iter()
            .find(|a| a.footprint == *uuid)
            .map_or_else(|| uuid.to_string(), |a| a.name.clone()),
    };
    let enabled = !component.alternates.is_empty();
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            let width = unlocked_value_width(ui);
            widgets::dropdown("properties-footprint", selected)
                .width(width)
                .max_width(width)
                .show(ui, |ui| {
                    for alternate in &component.alternates {
                        let current =
                            component.footprint.same() == Some(&Some(alternate.footprint));
                        let row = widgets::choice(current, alternate.name.as_str());
                        if ui.add(row).clicked() && !current {
                            edits.push(Edit::Footprint(alternate.footprint));
                        }
                    }
                })
                .response
        })
        .inner;
    let name = tr!("properties-footprint");
    response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, enabled, name.clone()));
    if !enabled {
        response.disabled_tooltip(tr!("properties-footprint-different-parts"));
    }
}

fn net_class_row(ui: &mut Ui, class: &NetClassProperty, edits: &mut Vec<Edit>) {
    let name_of = |uuid: &Uuid| {
        class
            .classes
            .iter()
            .find(|(u, _)| u == uuid)
            .map_or_else(|| uuid.to_string(), |(_, name)| name.clone())
    };
    let selected = match &class.class {
        Shared::Mixed => MIXED.to_owned(),
        Shared::Same(list) if list.is_empty() => tr!("properties-default-net-class"),
        Shared::Same(list) => list.iter().map(name_of).collect::<Vec<_>>().join(", "),
    };
    widgets::form("properties-net-class").show(ui, |ui| {
        ui.add(widgets::form_name(tr!("properties-net-class")));
        let width = value_width(ui);
        let response = widgets::dropdown("properties-net-class", selected)
            .width(width)
            .max_width(width)
            .show(ui, |ui| {
                for (uuid, name) in &class.classes {
                    let member = class.class.same().is_some_and(|c| c.contains(uuid));
                    if ui.add(widgets::choice(member, name.as_str())).clicked() {
                        edits.push(Edit::NetClass(*uuid));
                    }
                }
            })
            .response;
        let name = tr!("properties-net-class");
        response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, name.clone()));
        ui.end_row();
    });
}

/// What a text field holds between frames: the value it was showing and what the user has
/// typed since.
#[derive(Clone, Default)]
struct Draft {
    shown: Option<String>,
    text: String,
    /// The text last committed, until the user types again: focus can be reported lost
    /// on two frames running, and the second must not commit the same text again (an
    /// expression such as `! * 2` would apply twice).
    committed: Option<String>,
}

/// The width of a value's control in a form: what the row has left, less the room of a
/// box after it (a Component's fields have one), so every value of the Panel is as wide
/// and none runs past the Dock.
pub(super) fn value_width(ui: &Ui) -> f32 {
    let t = ui.tokens();
    let left = ui.available_width() - widgets::MARK - t.space.gap;
    left.clamp(MIN_FIELD_WIDTH, t.size.of(FIELD_WIDTH))
}

/// The width of a value on a row with no lock box after it (the Footprint): the value's
/// width and the lock box's column, so a Footprint name has room.
fn unlocked_value_width(ui: &Ui) -> f32 {
    let t = ui.tokens();
    let lock = widgets::MARK + t.space.gap;
    ui.available_width()
        .clamp(MIN_FIELD_WIDTH, t.size.of(FIELD_WIDTH) + lock)
}

/// A labelled one-line field for a value that may be mixed. It returns the new text when
/// the user commits an edit (Enter or leaving the field); Escape puts the value back.
fn text_field(
    ui: &mut Ui,
    key: &str,
    label: &str,
    value: &Shared<String>,
    enabled: bool,
) -> Option<String> {
    text_field_then(ui, key, label, value, enabled, |_| ())
}

/// [`text_field`] with whatever `after` adds beside the field, in the same cell of the
/// form: a Component field's box for showing it on the sheet.
fn text_field_then(
    ui: &mut Ui,
    key: &str,
    label: &str,
    value: &Shared<String>,
    enabled: bool,
    after: impl FnOnce(&mut Ui),
) -> Option<String> {
    let label = ui.add(widgets::form_name(label));
    let hint = value.same().is_none().then_some(MIXED);
    let width = value_width(ui);
    ui.horizontal(|ui| {
        let (response, committed) =
            draft_field(ui, key, value.same().cloned(), hint, width, enabled);
        response.labelled_by(label.id);
        after(ui);
        committed
    })
    .inner
}

/// A one-line field `width` wide that keeps what the user types between frames: it shows
/// `shown` (or `hint` when that is `None` or empty) until edited, and returns the new text
/// when the user commits an edit (Enter or leaving the field); Escape puts the value back.
pub(crate) fn draft_field(
    ui: &mut Ui,
    key: &str,
    shown: Option<String>,
    hint: Option<&str>,
    width: f32,
    enabled: bool,
) -> (egui::Response, Option<String>) {
    draft_field_in(ui, key, shown, hint, None, width, enabled)
}

/// [`draft_field`] as a number field, `unit` muted at its trailing end and `shown` the
/// number alone.
pub(crate) fn draft_number_field(
    ui: &mut Ui,
    key: &str,
    shown: Option<String>,
    hint: Option<&str>,
    unit: &str,
    width: f32,
    enabled: bool,
) -> (egui::Response, Option<String>) {
    draft_field_in(ui, key, shown, hint, Some(unit), width, enabled)
}

fn draft_field_in(
    ui: &mut Ui,
    key: &str,
    shown: Option<String>,
    hint: Option<&str>,
    unit: Option<&str>,
    width: f32,
    enabled: bool,
) -> (egui::Response, Option<String>) {
    let id = Id::NULL.with(("properties-field", key));
    let mut draft: Draft = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let focused = ui.memory(|m| m.has_focus(id));
    if draft.shown != shown && !focused {
        draft = Draft {
            text: shown.clone().unwrap_or_default(),
            shown: shown.clone(),
            committed: None,
        };
    }
    let mut edit = match unit {
        Some(unit) => widgets::number_field(&mut draft.text).unit(unit),
        None => widgets::text_field(&mut draft.text),
    }
    .id(id)
    .width(width);
    if let Some(hint) = hint {
        edit = edit.hint(hint);
    }
    let response = ui.add_enabled(enabled, edit);
    if response.changed() {
        draft.committed = None;
    }
    let mut committed = None;
    if response.lost_focus() && draft.committed.as_ref() != Some(&draft.text) {
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            draft.text = shown.clone().unwrap_or_default();
        } else {
            let changed = match &shown {
                Some(v) => draft.text != *v,
                None => !draft.text.is_empty(),
            };
            if changed {
                draft.committed = Some(draft.text.clone());
                committed = Some(draft.text.clone());
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(id, draft));
    (response, committed)
}

/// What the [`draft_field`] `key` holds now: what the user typed, or what it shows.
fn draft_text(ui: &Ui, key: &str) -> Option<String> {
    let id = Id::NULL.with(("properties-field", key));
    ui.data(|d| d.get_temp::<Draft>(id)).map(|d| d.text)
}

/// Adds a free-form field (MPN, `LCSC`, notes…) to every selected Component.
fn new_field(ui: &mut Ui, edits: &mut Vec<Edit>) {
    let id = Id::NULL.with("properties-new-field");
    let (mut name, mut value): (String, String) = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    ui.horizontal(|ui| {
        let name_label = ui.add(widgets::form_name(tr!("properties-new-field-name")));
        ui.add(widgets::text_field(&mut name).width(SHORT_FIELD_WIDTH))
            .labelled_by(name_label.id);
        let value_label = ui.add(widgets::form_name(tr!("properties-new-field-value")));
        ui.add(widgets::text_field(&mut value).width(SHORT_FIELD_WIDTH))
            .labelled_by(value_label.id);
        let ready = !name.trim().is_empty() && !value.is_empty();
        if ui
            .add_enabled(ready, widgets::button(tr!("properties-add-field")))
            .clicked()
        {
            edits.push(Edit::Field(name.trim().to_owned(), value.clone()));
            name.clear();
            value.clear();
        }
    });
    ui.data_mut(|d| d.insert_temp(id, (name, value)));
}
