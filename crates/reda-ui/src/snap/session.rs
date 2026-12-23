//! The [`Rules`] in force on an open Document, and the keys held in flight.

use reda_engine::model::geom::{Nm, Point};
use reda_engine::model::{LayerKind, LocalGrid, Uuid};

use super::{Alignment, Grid, Objects, PlacedGuide, Rules, Snapped, Suspend, Target, snap};
use crate::bars::{self, DocumentType};
use crate::shell::Shell;
use crate::tools::Tool;
use crate::working_state::{SnapMode, WorkingState};

/// The Rules on `document`'s canvas: its working state's mode, Gridless and checklist,
/// its grid, the Snap Distance or Electrical Range, and the keys held in flight.
pub fn rules(shell: &Shell, document: Uuid) -> Rules {
    rules_on(shell, document, shell.grid(document))
}

/// [`rules`] on the grid `pitch` instead of the Document's (the Symbol editor's Pin Tool
/// keeps Pins on their own grid).
pub fn rules_on(shell: &Shell, document: Uuid, pitch: crate::grid::Step) -> Rules {
    let ty = bars::document_type(shell, document).unwrap_or(DocumentType::Schematic);
    let options = shell
        .engine()
        .view()
        .get::<WorkingState>()
        .map(|w| w.snap(document, ty))
        .unwrap_or_else(|| crate::working_state::SnapOptions::default_for(ty));
    let suspend = suspend(shell);
    let capture = match ty {
        DocumentType::Pcb | DocumentType::Footprint => shell.preferences().pcb.snap_distance.nm(),
        DocumentType::Schematic | DocumentType::Symbol if pitch == shell.grid(document) => {
            shell.electrical_range(document)
        }
        DocumentType::Schematic | DocumentType::Symbol => crate::grid::default_range(pitch.x),
    };
    let grid = (!options.gridless && !suspend.grid()).then(|| Grid {
        pitch,
        origin: shell.grid_origin(document),
    });
    let objects = match (suspend.objects(), options.mode) {
        (true, _) | (_, SnapMode::Off) => Objects::Off,
        (_, SnapMode::On | SnapMode::AllLayers) => Objects::All,
        (_, SnapMode::ActiveLayer) => active_layer(shell, document).unwrap_or(Objects::All),
    };
    // Arrow steps are an exact count of grid steps: no Hotspot or guide catches them.
    let keyed = crate::edit_cursor::keyed(shell, document);
    let placed = if options.guides && !suspend.objects() && !keyed {
        placed_guides(shell, document)
    } else {
        Vec::new()
    };
    // Local Grids are grids: Gridless and `Mod`+Shift turn them off with the everyday one.
    let local = if options.local_grids && grid.is_some() {
        local_grids(shell, document)
    } else {
        Vec::new()
    };
    let alignment = (options.alignment_guides && !suspend.objects() && !keyed).then(|| {
        let range = shell.preferences().canvas.alignment_range.clone();
        let range = match ty {
            DocumentType::Pcb | DocumentType::Footprint => range.board,
            DocumentType::Schematic | DocumentType::Symbol => range.sheet,
        };
        Alignment {
            range: range.map_or(capture, |r| r.nm()),
            view: crate::edit_cursor::of(shell, document).and_then(|c| c.view),
        }
    });
    Rules {
        capture,
        grid,
        objects: if keyed { Objects::Off } else { objects },
        off: options.hotspots_off,
        alignment,
        placed,
        local,
        component: false,
    }
}

/// The enabled Local Grids of `document` in priority order, shown or hidden: hidden ones
/// still snap.
pub(crate) fn local_grids(shell: &Shell, document: Uuid) -> Vec<LocalGrid> {
    shell
        .engine()
        .project()
        .and_then(|p| p.pcb_document(document))
        .map(|pcb| pcb.local_grids().filter(|g| g.enabled).cloned().collect())
        .unwrap_or_default()
}

/// The enabled Guides of `document`, a board or an open Footprint, shown or hidden:
/// hidden ones still snap.
fn placed_guides(shell: &Shell, document: Uuid) -> Vec<PlacedGuide> {
    crate::canvas::guides_of(shell, document)
        .into_iter()
        .filter(|g| g.enabled)
        .map(PlacedGuide::of)
        .collect()
}

/// How far from the cursor, on either axis, a Target can change the snap: the Hotspot
/// capture range or the Alignment Range, the larger.
pub(crate) fn reach(shell: &Shell, document: Uuid) -> Nm {
    let rules = rules(shell, document);
    let aligned = rules.alignment.map_or(Nm(0), |a| a.range);
    rules.capture.max(aligned)
}

/// `at` on `document` snapped onto `targets` by its [`rules`]: where a Tool or drag puts
/// the Edit Cursor, so the canvas draws the Alignment Guides it lies on.
pub fn snap_at(shell: &Shell, document: Uuid, at: (f64, f64), targets: &[Target]) -> Snapped {
    shown(shell, document, at, targets, &[], &rules(shell, document))
}

/// [`snap`] for a Tool or drag on `document`, which the canvas shows: it draws the
/// Alignment Guides the snap lies on. `guides` are the editor's own Alignment Guides
/// besides the Targets' (see [`super::alignment_guides`]).
pub fn shown(
    shell: &Shell,
    document: Uuid,
    at: (f64, f64),
    targets: &[Target],
    guides: &[super::Guide],
    rules: &Rules,
) -> Snapped {
    let snapped = snap(at, targets, guides, rules);
    shell.show_alignment(document, &snapped);
    snapped
}

/// `at` on `document`'s grid level alone (free when Gridless or suspended): where a
/// grabbed point or a dragged segment lands.
pub fn to_grid(shell: &Shell, document: Uuid, at: (f64, f64)) -> Point {
    rules(shell, document).to_grid(at)
}

/// The Active Layer mode on the open board: its active Layer.
fn active_layer(shell: &Shell, document: Uuid) -> Option<Objects> {
    let project = shell.engine().project()?;
    let pcb = project.pcb_document(document)?;
    let layer = shell.board_view().active_layer(project)?;
    let kind = pcb.layers().layer(layer)?.kind;
    Some(Objects::Layer {
        layer,
        copper: kind == LayerKind::Copper,
    })
}

/// The suspend keys as last fed.
pub fn suspend(shell: &Shell) -> Suspend {
    shell
        .engine()
        .view()
        .get::<Suspend>()
        .copied()
        .unwrap_or_default()
}

/// The suspend keys after this frame over `document`'s canvas: `Mod` and Shift held, and
/// whether the primary button is down. A Tool other than Select, a button held, or a move
/// carried means something is in flight. [`Shell::hold_snap_keys`] keeps the result.
pub fn held(shell: &Shell, document: Uuid, modifiers: egui::Modifiers, pressed: bool) -> Suspend {
    let in_flight = pressed || shell.tool() != Tool::Select || carrying(shell, document);
    let mut keys = suspend(shell);
    let suspend_key = shell.modifier_roles().snap_suspend.held(&modifiers);
    keys.update(in_flight, suspend_key, modifiers.shift);
    keys
}

fn carrying(shell: &Shell, document: Uuid) -> bool {
    if shell.pcb_tool().moving() {
        return true;
    }
    shell.document_tab(document).is_some_and(|tab| {
        matches!(
            tab.interaction,
            crate::schematic_editor::Interaction::Flight(_)
                | crate::schematic_editor::Interaction::Placing(_)
        )
    })
}
