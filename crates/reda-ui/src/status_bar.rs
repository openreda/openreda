//! The status bar's Document segments. From the left,
//! all flat buttons:
//!
//! 1. "Active: <Document kind>"
//! 2. the cursor's X and Y in the Document's units, at the display precision
//! 3. ΔX/ΔY from the last click ([`crate::delta`])
//! 4. the grid, which opens the grid menu
//! 5. the object snap mode, which cycles when clicked and is blank when off
//! 6. the active Layer swatch (boards)
//! 7. the Tool's prompt, or a summary of the object under the cursor with no Tool
//!
//! The window adds the notes, the out-of-sync badge, the bridge indicator and the Panels
//! button after these ([`crate::App`]). [`readout`] is the text, for tests; [`show`] draws.

use egui::{Role, Ui, WidgetInfo};
use reda_engine::model::{LocalGrid, Uuid};
use reda_engine::preferences::Units;
use serde_json::{Value, json};

use crate::bars::{self, DocumentType};
use crate::grid;
use crate::shell::Shell;
use crate::tools::Tool;
use crate::tr;
use crate::widgets;
use crate::working_state::{SnapMode, WorkingState};

/// The status bar's readout of the active Document; all `None` with no Document active.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Readout {
    /// "Active: Schematic Sheet".
    pub kind: Option<String>,
    /// "X 1.270 mm  Y 2.540 mm", once the pointer has been over the canvas.
    pub cursor: Option<String>,
    /// "ΔX 1.270 mm  ΔY 0.000 mm" from the last click, unless hidden.
    pub delta: Option<String>,
    /// "Grid: 50 mil".
    pub grid: Option<String>,
    /// The object snap mode: "Active Layer", or blank when off.
    pub snap: Option<String>,
    /// The active Layer on a board.
    pub layer: Option<String>,
    /// The Tool's prompt ("Wire: 45°", "Tool: Track"), or with no Tool the object under the
    /// cursor ("Unit R1").
    pub prompt: Option<String>,
}

/// What a click in the status bar asks the window to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    /// Run a Command.
    Run(String, Value),
    /// Call a Command from the GUI: one lacking params opens its dialog.
    Call(String, Value),
}

/// The units `document`'s coordinates show in: a board's own, else its grid's.
pub fn units(shell: &Shell, document: Uuid) -> Units {
    if shell.is_pcb(document) {
        shell.board_view().units
    } else if grid::is_imperial(shell.grid(document).x) {
        Units::Mil
    } else {
        Units::Mm
    }
}

/// Where the cursor is on `document`, in nm, as the status bar reads it. A
/// board reads where the cursor last snapped, from its Output Origin; a sheet or Library
/// element reads the pointer's last position. X is Document X, so on a board seen from
/// below it runs right to left.
pub fn cursor(shell: &Shell, document: Uuid) -> Option<(f64, f64)> {
    if shell.is_pcb(document) {
        let snapped = match shell.tool() {
            Tool::Route | Tool::DiffPair | Tool::MultiTrack | Tool::Via => shell.router().snap(),
            _ => shell.pcb_snap(),
        };
        snapped.map(|crate::snap::Snapped { at, .. }| {
            let at = shell.pcb_cursor_from_origin(at);
            (at.x.0 as f64, at.y.0 as f64)
        })
    } else {
        shell.document_tab(document).and_then(|t| t.cursor)
    }
}

/// One length (nm) in `units` at the display precision Preferences: 3 decimals for mm
/// and 1 for mil unless changed. Rounding is for display only.
pub fn length(shell: &Shell, nm: f64, units: Units) -> String {
    let precision = &shell.preferences().editing.display_precision;
    let text = match units {
        Units::Mm => format!("{:.*} mm", precision.mm as usize, nm / 1e6),
        Units::Mil => format!("{:.*} mil", precision.mil as usize, nm / 25_400.0),
    };
    // Rounding leaves no negative zero.
    match text.strip_prefix("-") {
        Some(rest) if rest.trim_start_matches(['0', '.']).starts_with(' ') => rest.to_owned(),
        _ => text,
    }
}

/// Whether `document` has a canvas (a Part's form has none).
fn has_canvas(shell: &Shell, document: Uuid) -> bool {
    crate::element_editor::has_canvas(shell.engine(), document)
        || !crate::element_editor::is_element(shell.engine(), document)
}

/// The grid readout: the grid in use, or inside a Local Grid that grid's name and step.
fn grid_text(shell: &Shell, document: Uuid) -> String {
    match local_grid_at_cursor(shell, document) {
        Some(local) => tr!(
            "status-local-grid",
            name = local.name.clone(),
            grid = grid::local_step_label(&local)
        ),
        None => tr!("status-grid", grid = grid::step_label(shell.grid(document))),
    }
}

/// The Local Grid in force where the cursor last snapped on the board `document`, if it
/// is inside one whose level is on.
pub fn local_grid_at_cursor(shell: &Shell, document: Uuid) -> Option<LocalGrid> {
    if !shell.is_pcb(document) {
        return None;
    }
    let snapped = match shell.tool() {
        Tool::Route | Tool::DiffPair | Tool::MultiTrack | Tool::Via => shell.router().snap(),
        _ => shell.pcb_snap(),
    }?;
    let mut rules = crate::snap::rules(shell, document);
    rules.component = shell.pcb_tool().carrying_component();
    let at = (snapped.at.x.0 as f64, snapped.at.y.0 as f64);
    rules.local_at(at).cloned()
}

/// The readout of the active Document.
pub fn readout(shell: &Shell) -> Readout {
    let Some(tab) = shell.active_document() else {
        return Readout::default();
    };
    let document = tab.document;
    let ty = bars::document_type(shell, document);
    let kind = match ty {
        Some(DocumentType::Schematic) => tr!("document-kind-schematic"),
        Some(DocumentType::Pcb) => tr!("document-kind-pcb"),
        Some(DocumentType::Symbol) => tr!("document-kind-symbol"),
        Some(DocumentType::Footprint) => tr!("document-kind-footprint"),
        None => tr!("document-kind-part"),
    };
    let canvas = has_canvas(shell, document);
    let units = units(shell, document);
    let cursor = cursor(shell, document).map(|(x, y)| {
        tr!(
            "status-cursor",
            x = length(shell, x, units),
            y = length(shell, y, units)
        )
    });
    let snap = ty.filter(|_| canvas).map(|ty| {
        let mode = shell
            .engine()
            .view()
            .get::<WorkingState>()
            .map(|w| w.snap(document, ty).mode)
            .unwrap_or_else(|| SnapMode::offered(ty)[0]);
        match mode {
            SnapMode::Off => String::new(),
            mode => crate::snap::mode_label(mode),
        }
    });
    let layer = (ty == Some(DocumentType::Pcb))
        .then(|| crate::pcb::layer_control::active_layer_name(shell))
        .flatten();
    Readout {
        kind: Some(tr!("status-active", kind = kind)),
        cursor: cursor.filter(|_| canvas),
        delta: crate::delta::text(shell, document).filter(|_| canvas),
        grid: canvas.then(|| grid_text(shell, document)),
        snap,
        layer,
        prompt: prompt(shell, document).filter(|_| canvas),
    }
}

/// The Tool's prompt, or the object under the cursor when no Tool runs.
fn prompt(shell: &Shell, document: Uuid) -> Option<String> {
    let tool = shell.tool();
    let sheet = (shell.engine().project()).is_some_and(|p| p.schematic_sheet(document).is_some());
    if tool == Tool::Wire && sheet {
        let mode = shell
            .engine()
            .view()
            .get::<crate::tools::WireTool>()
            .map(|t| t.mode)
            .unwrap_or_default();
        return Some(tr!("status-wire-mode", mode = mode.label()));
    }
    if tool != Tool::Select {
        let id = format!("tool.activate:{}", tool.id());
        let title = bars::command_title(&id, tool.id());
        return Some(tr!("status-tool", tool = title));
    }
    hovered(shell, document)
}

/// A summary of the topmost object under the cursor: its kind, for a Component its
/// Designator, and "Locked" when it is locked.
fn hovered(shell: &Shell, document: Uuid) -> Option<String> {
    let tab = shell.document_tab(document)?;
    let at = if shell.is_pcb(document) {
        shell
            .pcb_snap()
            .map(|s| (s.at.x.0 as f64, s.at.y.0 as f64))?
    } else {
        tab.cursor?
    };
    let tolerance = tab.camera.map_or(100_000.0, |c| c.nm_per_point * 4.0);
    let uuid = crate::selection::picking::hit(shell, document, at, tolerance)?;
    let object = shell.engine().project()?.object(uuid)?;
    let value = serde_json::to_value(&object).ok()?;
    let kind = value["type"].as_str().unwrap_or("object");
    let title = kind
        .split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ");
    let name = ["designator", "name", "text"]
        .iter()
        .find_map(|k| value[*k].as_str().filter(|s| !s.is_empty()));
    let summary = match name {
        Some(name) => format!("{title} {name}"),
        None => title,
    };
    Some(match value["locked"].as_bool() {
        Some(true) => tr!("status-hover-locked", summary = summary),
        _ => summary,
    })
}

/// A flat status bar item whose screen reader name is `name`.
fn item(ui: &mut Ui, item: widgets::StatusItem, name: String) -> egui::Response {
    let response = ui.add(item);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name.clone()));
    response
}

/// Draws segments 1 to 7 for the active Document, left to right; returns what was
/// clicked. Nothing with no Document active. Coordinates, deltas and the grid are in the
/// numeric style.
pub fn show(ui: &mut Ui, shell: &Shell) -> Vec<Out> {
    let mut out = Vec::new();
    let Some(document) = shell.active_document().map(|t| t.document) else {
        return out;
    };
    let readout = readout(shell);
    let text = |text: &str| widgets::status_item(text);
    let number = |text: &str| widgets::status_item(text).numeric();
    if let Some(kind) = &readout.kind {
        item(ui, text(kind), kind.clone());
    }
    if let Some(cursor) = &readout.cursor {
        let name = tr!("status-cursor-name", at = cursor.as_str());
        item(ui, number(cursor), name);
    }
    if let Some(delta) = &readout.delta {
        let name = tr!("status-delta-name", delta = delta.as_str());
        item(ui, number(delta), name);
    }
    if let Some(grid_text) = &readout.grid {
        let face = item(ui, number(grid_text), grid_text.clone());
        widgets::menu(&face).show(|ui| grid_menu(ui, shell, document, &mut out));
    }
    if let (Some(snap), Some(ty)) = (&readout.snap, bars::document_type(shell, document)) {
        let mode = if snap.is_empty() {
            tr!("snap-mode-off")
        } else {
            snap.clone()
        };
        let name = tr!("status-snap", mode = mode);
        if item(ui, text(snap), name).clicked() {
            let offered = SnapMode::offered(ty);
            let now = shell
                .engine()
                .view()
                .get::<WorkingState>()
                .map(|w| w.snap(document, ty).mode)
                .unwrap_or(offered[0]);
            let i = offered.iter().position(|m| *m == now).unwrap_or(0);
            let next = offered[(i + 1) % offered.len()];
            out.push(Out::Run(
                "view.snap.set".into(),
                json!({"document": document, "mode": next}),
            ));
        }
    }
    if readout.layer.is_some() {
        let mut calls = Vec::new();
        crate::pcb::layer_control::status_swatch(ui, shell, &mut calls);
        out.extend(calls.into_iter().map(|(id, p)| Out::Call(id, p)));
    }
    if let Some(prompt) = &readout.prompt {
        item(ui, text(prompt), prompt.clone());
    }
    out
}

/// The grid menu: the type's rows and a board's Board Grids, Custom… and the visible grid's switch. The grid in
/// force and a visible grid are ticked.
fn grid_menu(ui: &mut Ui, shell: &Shell, document: Uuid, out: &mut Vec<Out>) {
    let grids = shell.grids();
    let project = shell.engine().elements();
    let current = grids.of(project, document);
    let custom = grids.is_custom(document);
    for step in grids.offered(project, document, None) {
        let row = widgets::menu_item(grid::step_label(step)).checked(!custom && step == current);
        if ui.add(row).clicked() {
            out.push(Out::Run(
                "view.grid.set".into(),
                grid::set_params(document, step),
            ));
            ui.close();
        }
    }
    widgets::menu_separator(ui);
    let row = widgets::menu_item(tr!("status-grid-custom")).checked(custom);
    if ui.add(row).clicked() {
        out.push(Out::Call(
            "view.grid.custom".into(),
            json!({"document": document}),
        ));
        ui.close();
    }
    let shown = grids.visible(project, document).shown;
    let row = widgets::menu_item(tr!("status-grid-visible")).checked(shown);
    if ui.add(row).clicked() {
        out.push(Out::Run(
            "view.grid.show".into(),
            json!({"document": document, "visible": !shown}),
        ));
    }
}
