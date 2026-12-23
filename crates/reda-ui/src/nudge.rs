//! Nudging the selection: `Mod`+arrows
//! move it one grid step and Shift+`Mod`+arrows ten, in the PCB, Footprint and Symbol
//! editors as in the Schematic editor (`schematic.nudge`, in
//! [`crate::schematic_editor`]).
//!
//! - `pcb.nudge`, `library.footprint.nudge` and `library.symbol.nudge {dx, dy}` are view
//!   Commands on the active canvas's selection. Each works out the move and returns it
//!   ([`Nudged`]); the Shell then runs it as the one edit Command a drag would run
//!   ([`after_run`]), so a press is one undo step.
//! - **The step** follows the Edit Cursor's ([`crate::edit_cursor`]), measured at the
//!   selection's first object: from off the grid the first press puts that object on the
//!   next grid line in that direction, and the rest of the selection keeps its distance.
//!   `dx` is screen-right, so on a board seen from below it goes towards smaller x.
//! - **As in a drag:** on a board a lone Via or Free Pad is dragged with its Tracks
//!   (`pcb.copper.drag`) and a lone Track segment slides (`pcb.track.drag`). The arrow keys
//!   give `as_drag`, so both follow the drag and routing Preferences as a mouse drag does;
//!   without it (an agent) they take the drag Commands' own defaults. Anything else moves in one `pcb.move`, as a mouse move moves it:
//!   Footprints, Free Pads, Dimensions, the Output Origin, the Board Outline and Board
//!   Cutouts, Track segments and Vias (the Tracks left behind keeping their ends on them),
//!   free text, board graphics, Zones, Zone Cutouts, Keepouts and Rule Areas. A Zone that
//!   follows the Board Outline stays. A Footprint's or Symbol's parts move with `library.*.move`.
//! - **Locked objects stay put**: they are left behind
//!   whatever Protect Locked Objects says, since a key press asks nothing.

use reda_engine::command::{Command, CommandError, Context, Kind, Meta, Registry};
use reda_engine::model::geom::{Point, Vertex};
use reda_engine::model::{
    Footprint, GraphicShape, LibraryElement, PcbDocument, Shape, Symbol, Uuid,
};
use reda_engine::pcb::PlacementOp;
use reda_engine::pcb::drag::Options;
use reda_engine::pcb::lock::is_locked;
use reda_engine::pcb::place::{self, Fallback, ObstacleMode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::bars::DocumentType;
use crate::pcb::copper_drag::drag_params;
use crate::pcb::placing::tracks::{Along, Moved};
use crate::selection::Selection;
use crate::shell::Shell;

/// Adds the Commands to `registry`.
pub fn register_all(registry: &mut Registry) {
    registry.add(PcbNudge);
    registry.add(FootprintNudge);
    registry.add(SymbolNudge);
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NudgeParams {
    /// Grid steps to the right as the canvas shows it; negative goes left. On a board
    /// seen from below, right is towards smaller x.
    #[schemars(range(min = -1000, max = 1000))]
    dx: i64,
    /// Grid steps up; negative goes down.
    #[schemars(range(min = -1000, max = 1000))]
    dy: i64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbNudgeParams {
    /// Grid steps to the right as the canvas shows it; negative goes left. On a board
    /// seen from below, right is towards smaller x.
    #[schemars(range(min = -1000, max = 1000))]
    dx: i64,
    /// Grid steps up; negative goes down.
    #[schemars(range(min = -1000, max = 1000))]
    dy: i64,
    /// What a nudge of only Footprints does at other Footprints, as `pcb.move`'s:
    /// `ignore` (the default), `avoid` or `push`. Never read from the
    /// `pcb.place.obstacle_mode` Preference.
    #[serde(default)]
    obstacle_mode: ObstacleMode,
    /// Moves the Tracks of moved Footprints as a drag does: the copper between them goes
    /// along, and the router reconnects the other Track ends, smoothed by the Smoothing
    /// Preferences. Default false. Never read from the `pcb.place.reconnect` Preference.
    #[serde(default)]
    reconnect: bool,
    /// A nudge of one Footprint takes its relevant routing along, as `pcb.move`'s; refused
    /// for more than one. Default false. Never read from the `pcb.place.move_with_routing`
    /// Preference.
    #[serde(default)]
    move_with_routing: bool,
    /// Treats copper as a mouse drag in the window does (the arrow keys pass it): a lone
    /// Track, Via or Free Pad follows the drag and routing Preferences (the obstacle mode,
    /// the smoothing, the Hugging Style, pushed Vias, angle keeping and Keep Coupled), and
    /// copper between two moved Footprints goes along. Default false: lone copper takes the
    /// defaults of `pcb.track.drag` and `pcb.copper.drag`, whose obstacle mode is `ignore`,
    /// so nothing else on the board changes.
    #[serde(default)]
    as_drag: bool,
}

/// The move a nudge makes, which the Shell runs as `edit`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Nudged {
    /// The board, or open Footprint or Symbol, whose selection moves.
    pub document: Uuid,
    /// The objects that move, in selection order; locked ones are left out.
    pub objects: Vec<Uuid>,
    /// How far they move (nm).
    pub by: Point,
    /// The edit Command that moves them: `pcb.move`, `pcb.copper.drag` or
    /// `pcb.track.drag` on a board, `library.footprint.move` or `library.symbol.move`.
    pub edit: String,
    /// The `obstacle_mode` `pcb.move` is given; left out when it is `ignore`.
    #[serde(default, skip_serializing_if = "ObstacleMode::is_ignore")]
    pub obstacle_mode: ObstacleMode,
    /// The Footprints `push` slides out of the way, as `pcb.move` will push them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pushed: Vec<Uuid>,
    /// Set when `push` gives up and the nudge acts as in `avoid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fell_back: Option<Fallback>,
    /// The Tracks of the moved Footprints are reconnected; left out when not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reconnect: bool,
    /// The one Footprint moved takes its relevant routing along; left out when not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub move_with_routing: bool,
    /// Copper is treated as a mouse drag does; left out when not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub as_drag: bool,
}

/// How a board nudge moves Footprints and copper.
#[derive(Clone, Copy, Default)]
struct How {
    obstacle_mode: ObstacleMode,
    reconnect: bool,
    move_with_routing: bool,
    as_drag: bool,
}

/// What a board nudge moves, and how.
#[derive(Clone, Debug, PartialEq, Eq)]
enum BoardMove {
    /// A lone Via or Free Pad, dragged with its Tracks.
    Copper(Uuid),
    /// A lone Track segment, slid across itself.
    Slide(Uuid),
    /// Everything else, in one `pcb.move`.
    Place(Vec<Uuid>),
}

impl BoardMove {
    /// How the unlocked objects of `selected` move on `pcb`.
    fn of(pcb: &PcbDocument, selected: &[Uuid]) -> BoardMove {
        let unlocked: Vec<Uuid> = (selected.iter().copied())
            .filter(|o| !is_locked(pcb, *o))
            .collect();
        match unlocked[..] {
            [o] if pcb.via(o).is_some() || pcb.free_pad(o).is_some() => BoardMove::Copper(o),
            [o] if pcb.track(o).is_some() => BoardMove::Slide(o),
            _ => BoardMove::Place(
                unlocked
                    .into_iter()
                    .filter(|o| board_anchor(pcb, *o).is_some())
                    .collect(),
            ),
        }
    }

    fn objects(&self) -> Vec<Uuid> {
        match self {
            BoardMove::Copper(o) | BoardMove::Slide(o) => vec![*o],
            BoardMove::Place(objects) => objects.clone(),
        }
    }

    fn edit(&self) -> &'static str {
        match self {
            BoardMove::Copper(_) => "pcb.copper.drag",
            BoardMove::Slide(_) => "pcb.track.drag",
            BoardMove::Place(_) => "pcb.move",
        }
    }
}

fn first_vertex(vertices: &[Vertex]) -> Option<Point> {
    vertices.first().map(Vertex::point)
}

/// The point of `object` on `pcb` that a nudge puts on the grid; `None` for what
/// `pcb.move` doesn't move.
fn board_anchor(pcb: &PcbDocument, object: Uuid) -> Option<Point> {
    (pcb.footprint(object).map(|f| f.at))
        .or_else(|| pcb.free_pad(object).map(|p| p.at))
        .or_else(|| pcb.via(object).map(|v| v.at))
        .or_else(|| pcb.track(object).map(|t| t.geometry.ends().0))
        .or_else(|| pcb.dimension(object).map(|d| d.a.point))
        .or_else(|| pcb.text(object).map(|t| t.position))
        .or_else(|| {
            pcb.graphic(object).map(|g| match g.shape {
                GraphicShape::Line { from, .. }
                | GraphicShape::Arc { from, .. }
                | GraphicShape::Rect { from, .. } => from,
            })
        })
        .or_else(|| {
            (pcb.zone(object))
                .filter(|z| !z.follows_outline)
                .and_then(|z| first_vertex(&z.vertices))
        })
        .or_else(|| {
            pcb.zone_cutout(object)
                .and_then(|c| first_vertex(&c.vertices))
        })
        .or_else(|| pcb.keepout(object).and_then(|k| first_vertex(k.vertices())))
        .or_else(|| {
            pcb.rule_area(object)
                .and_then(|a| first_vertex(&a.vertices))
        })
        .or_else(|| pcb.cutout(object).and_then(|c| first_vertex(&c.vertices)))
        .or_else(|| {
            (pcb.outline())
                .filter(|o| o.uuid == object)
                .and_then(|o| first_vertex(&o.vertices))
        })
        .or_else(|| {
            (pcb.output_origin())
                .filter(|o| o.uuid == object)
                .map(|o| o.at)
        })
        .or_else(|| pcb.guide(object).map(|g| g.at))
        .or_else(|| pcb.local_grid(object).map(|g| g.at()))
}

/// The point of a library shape that a nudge puts on the grid.
fn shape_anchor(shape: &Shape) -> Point {
    match shape {
        Shape::Line { start, .. } | Shape::Rect { start, .. } => *start,
        Shape::Arc { center, .. } | Shape::Circle { center, .. } => *center,
        Shape::Polygon { points } => points.first().copied().unwrap_or_default(),
        Shape::Text { at, .. } => *at,
    }
}

fn footprint_anchor(footprint: &Footprint, object: Uuid) -> Option<Point> {
    (footprint
        .pads
        .iter()
        .find(|p| p.uuid == object)
        .map(|p| p.at))
    .or_else(|| {
        (footprint.graphics.iter())
            .find(|g| g.uuid == object)
            .map(|g| shape_anchor(&g.shape))
    })
    .or_else(|| {
        footprint
            .texts
            .iter()
            .find(|t| t.uuid == object)
            .map(|t| t.at)
    })
}

fn symbol_anchor(symbol: &Symbol, object: Uuid) -> Option<Point> {
    (symbol.pins.iter().find(|p| p.uuid == object).map(|p| p.at)).or_else(|| {
        (symbol.graphics.iter())
            .find(|g| g.uuid == object)
            .map(|g| shape_anchor(&g.shape))
    })
}

/// The objects `selected` that `kind`'s nudge moves on `document`, the edit that moves
/// them and the point that steps on the grid (the first one's).
fn plan(
    cx: &mut Context<'_>,
    kind: DocumentType,
    document: Uuid,
    selected: &[Uuid],
) -> Result<(Vec<Uuid>, &'static str, Option<Point>), CommandError> {
    let project = cx.project()?;
    let not_here = || {
        CommandError::unavailable(match kind {
            DocumentType::Pcb => "the active canvas is not the board",
            DocumentType::Footprint => "the active canvas is not an open Footprint",
            _ => "the active canvas is not an open Symbol",
        })
    };
    Ok(match kind {
        DocumentType::Pcb => {
            let pcb = project.pcb_document(document).ok_or_else(not_here)?;
            let moved = BoardMove::of(pcb, selected);
            let objects = moved.objects();
            let anchor = objects.first().and_then(|o| board_anchor(pcb, *o));
            (objects, moved.edit(), anchor)
        }
        DocumentType::Footprint => {
            let Some(LibraryElement::Footprint(f)) = project.element(document) else {
                return Err(not_here());
            };
            let objects: Vec<Uuid> = (selected.iter().copied())
                .filter(|o| footprint_anchor(f, *o).is_some())
                .collect();
            let anchor = objects.first().and_then(|o| footprint_anchor(f, *o));
            (objects, "library.footprint.move", anchor)
        }
        _ => {
            let Some(LibraryElement::Symbol(s)) = project.element(document) else {
                return Err(not_here());
            };
            let objects: Vec<Uuid> = (selected.iter().copied())
                .filter(|o| symbol_anchor(s, *o).is_some())
                .collect();
            let anchor = objects.first().and_then(|o| symbol_anchor(s, *o));
            (objects, "library.symbol.move", anchor)
        }
    })
}

/// Runs `kind`'s nudge on the active canvas.
fn nudge(cx: &mut Context<'_>, kind: DocumentType, p: NudgeParams) -> Result<Nudged, CommandError> {
    nudge_in(cx, kind, p, How::default())
}

/// [`nudge`] with the obstacle mode a board's `pcb.move` gets: the Footprints it would
/// push are worked out here, as `pcb.move` will push them.
fn nudge_in(
    cx: &mut Context<'_>,
    kind: DocumentType,
    p: NudgeParams,
    how: How,
) -> Result<Nudged, CommandError> {
    let obstacle_mode = how.obstacle_mode;
    if p.dx == 0 && p.dy == 0 {
        return Err(CommandError::invalid_params(
            "/dx",
            "a nudge moves at least one grid step",
        ));
    }
    let document = crate::navigation::canvas_of(cx, None)?;
    let selected = cx.view::<Selection>()?.objects.clone();
    let (objects, edit, anchor) = plan(cx, kind, document, &selected)?;
    let Some(anchor) = anchor else {
        return Err(CommandError::rejected(
            "nothing is selected that can be nudged",
        ));
    };
    // A Component nudged inside a Local Grid steps on it when it applies to Components.
    let component = (cx.project().ok())
        .and_then(|p| p.pcb_document(document))
        .is_some_and(|pcb| objects.first().is_some_and(|o| pcb.footprint(*o).is_some()));
    let (grid, _, mirrored) = crate::edit_cursor::step_grid(cx, document, Some(anchor), component)?;
    let (dx, dy) = grid.keys(p.dx, p.dy, mirrored);
    let by = grid.step(anchor, dx, dy, false) - anchor;
    if how.move_with_routing
        && let Some(pcb) = cx.project().ok().and_then(|p| p.pcb_document(document))
        && (objects.iter())
            .filter(|o| pcb.footprint(**o).is_some())
            .count()
            != 1
    {
        return Err(CommandError::invalid_params(
            "/move_with_routing",
            "only a move of one Footprint takes its relevant routing along",
        ));
    }
    let (mut pushed, mut fell_back) = (Vec::new(), None);
    if edit == "pcb.move"
        && obstacle_mode != ObstacleMode::Ignore
        && let Some(pcb) = cx.project().ok().and_then(|p| p.pcb_document(document))
        && objects.iter().all(|o| pcb.footprint(*o).is_some())
    {
        let moves: Vec<(Uuid, Point)> = objects.iter().map(|o| (*o, by)).collect();
        let resolved = place::resolve(pcb, &objects, &moves, obstacle_mode);
        pushed = resolved.pushed.iter().map(|p| p.footprint).collect();
        fell_back = resolved.fell_back;
    }
    Ok(Nudged {
        document,
        objects,
        by,
        edit: edit.to_owned(),
        obstacle_mode,
        pushed,
        fell_back,
        reconnect: how.reconnect,
        move_with_routing: how.move_with_routing,
        as_drag: how.as_drag,
    })
}

/// The description the three nudges share, after `$what`.
macro_rules! described {
    ($what:literal) => {
        concat!(
            $what,
            " `dx` grid steps right and `dy` up, rubber-banding as a drag does: one edit, so \
             one undo step per press. The step is measured at the first selected object, \
             which lands on the next grid line when it is off the grid. Locked objects stay \
             put. Mod+arrows nudge by 1 step, Shift+Mod+arrows by 10."
        )
    };
}

/// `pcb.nudge`.
struct PcbNudge;

impl Command for PcbNudge {
    const META: Meta = Meta {
        id: "pcb.nudge",
        title: "Nudge",
        description: concat!(
            described!("Moves the board's selection"),
            " A lone Via or Free Pad keeps its Tracks attached and a lone Track segment \
             slides. Otherwise everything `pcb.move` takes moves with it, as a mouse move \
             moves it, with `obstacle_mode` passed on: a nudge of only Footprints in `avoid` \
             stops short of `courtyard_clearance` and in `push` slides other unlocked \
             Footprints out of the way (listed in `pushed`). With `reconnect` the Tracks of \
             moved Footprints stay joined to them, and with `move_with_routing` one \
             Footprint takes its relevant routing along. With `as_drag` lone copper follows \
             the drag and routing Preferences as a mouse drag does; without it nothing but \
             the copper nudged changes."
        ),
        category: "pcb",
        icon: "drag",
        kind: Kind::View,
    };
    type Params = PcbNudgeParams;
    type Output = Nudged;

    fn run(&self, cx: &mut Context<'_>, p: PcbNudgeParams) -> Result<Nudged, CommandError> {
        let steps = NudgeParams { dx: p.dx, dy: p.dy };
        let how = How {
            obstacle_mode: p.obstacle_mode,
            reconnect: p.reconnect,
            move_with_routing: p.move_with_routing,
            as_drag: p.as_drag,
        };
        nudge_in(cx, DocumentType::Pcb, steps, how)
    }
}

/// `library.footprint.nudge`.
struct FootprintNudge;

impl Command for FootprintNudge {
    const META: Meta = Meta {
        id: "library.footprint.nudge",
        title: "Nudge",
        description: described!(
            "Moves the selected Pads, graphics and texts of the active open Footprint"
        ),
        category: "library",
        icon: "drag",
        kind: Kind::View,
    };
    type Params = NudgeParams;
    type Output = Nudged;

    fn run(&self, cx: &mut Context<'_>, p: NudgeParams) -> Result<Nudged, CommandError> {
        nudge(cx, DocumentType::Footprint, p)
    }
}

/// `library.symbol.nudge`.
struct SymbolNudge;

impl Command for SymbolNudge {
    const META: Meta = Meta {
        id: "library.symbol.nudge",
        title: "Nudge",
        description: described!("Moves the selected Pins and graphics of the active open Symbol"),
        category: "library",
        icon: "drag",
        kind: Kind::View,
    };
    type Params = NudgeParams;
    type Output = Nudged;

    fn run(&self, cx: &mut Context<'_>, p: NudgeParams) -> Result<Nudged, CommandError> {
        nudge(cx, DocumentType::Symbol, p)
    }
}

/// The edit Command that carries out the nudge `n`, with its params.
fn edit_of(shell: &Shell, n: &Nudged) -> (String, Value) {
    let by = json!({"x": n.by.x, "y": n.by.y});
    let one = n.objects.first().copied();
    let params = match n.edit.as_str() {
        id @ ("pcb.copper.drag" | "pcb.track.drag") => {
            let held = if id == "pcb.track.drag" {
                json!({ "track": one })
            } else {
                json!({ "object": one })
            };
            if n.as_drag {
                let prefs = &shell.preferences().pcb;
                let obstacles = prefs.route.settings().drag();
                let options = Options {
                    preserve_angle: prefs.drag.preserve_angle,
                    keep_coupled: prefs.drag.keep_coupled,
                    hugging: obstacles.smoothing.hugging,
                    ..Options::default()
                };
                drag_params(id, held, n.by, options, obstacles)
            } else {
                let mut params = held;
                params["by"] = by;
                params
            }
        }
        "library.footprint.move" => {
            json!({"footprint": n.document, "objects": n.objects, "by": by})
        }
        "library.symbol.move" => json!({"symbol": n.document, "objects": n.objects, "by": by}),
        _ if n.obstacle_mode != ObstacleMode::Ignore => {
            json!({"objects": n.objects, "by": by, "obstacle_mode": n.obstacle_mode})
        }
        _ => json!({"objects": n.objects, "by": by}),
    };
    (n.edit.clone(), params)
}

/// Runs the move a nudge Command returned (`out`), as one edit Command.
pub(crate) fn after_run(shell: &mut Shell, out: &Value) {
    let Ok(n) = serde_json::from_value::<Nudged>(out.clone()) else {
        return;
    };
    if n.by == Point::default() || n.objects.is_empty() {
        return;
    }
    if (n.reconnect || n.move_with_routing || n.as_drag) && n.edit == "pcb.move" {
        let commands = move_with_tracks(shell, &n);
        crate::pcb::placing::commit(shell, commands);
        return;
    }
    let (id, params) = edit_of(shell, &n);
    let _ = shell.run_reporting(&id, params);
}

/// The Commands of the board nudge `n` with its Footprints' Tracks, as a drag's.
fn move_with_tracks(shell: &Shell, n: &Nudged) -> Vec<(String, Value)> {
    let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
        return Vec::new();
    };
    let (mut by, mut pushed) = (n.by, Vec::new());
    if n.obstacle_mode != ObstacleMode::Ignore
        && n.objects.iter().all(|o| pcb.footprint(*o).is_some())
    {
        let moves: Vec<(Uuid, Point)> = n.objects.iter().map(|o| (*o, by)).collect();
        let resolved = place::resolve(pcb, &n.objects, &moves, n.obstacle_mode);
        by = resolved.by.first().copied().unwrap_or(by);
        pushed = resolved.pushed;
    }
    if by == Point::default() {
        return Vec::new();
    }
    let moved = Moved {
        objects: &n.objects,
        ops: &[PlacementOp::Translate(by)],
        pushed: &pushed,
        along: if n.move_with_routing {
            Along::Routing
        } else {
            Along::Selection
        },
        reconnect: n.reconnect,
    };
    moved.commands(shell)
}
