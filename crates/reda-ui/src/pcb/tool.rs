//! The PCB select-and-place Tool: what pointer presses, drags and the Space / L keys do
//! on the board.
//!
//! - A click picks from the stack under it (`selection.set`, see `selection::picking`);
//!   Shift+click toggles it; a click on nothing clears the selection unless Click Clears
//!   Selection is off.
//! - Dragging a Footprint, Free Pad, the Output Origin, free text, a board graphic, Zone,
//!   Zone Cutout, Keepout or Rule Area moves it (with the rest of the selection when it is selected,
//!   its Tracks and Vias too). The move is drawn from a preview of the board
//!   (`reda_pcb::placement_preview`) and runs nothing until release, when it becomes one
//!   Command (`pcb.move`), or one `batch` when it was also turned or flipped in flight.
//! - Dragging routed copper (a Track segment, end or corner, a midpoint handle, a Via or a
//!   lone Free Pad) runs the drag gestures of [`super::copper_drag`]: drawn from the same
//!   plan as the drag Command and run as that one Command on release.
//! - Dragging from nothing draws a rubber band: left to right (as seen on screen) it
//!   selects what it encloses, right to left what it touches, unless Directional
//!   Rectangle is off.
//! - Space turns by 90° and L flips to the other side: in flight they join the move,
//!   otherwise they run `pcb.rotate` / `pcb.flip` on the selection.
//! - Moves snap the grabbed point (a Hotspot of the moved objects near the grab, else
//!   the object's position) by the shared [`crate::snap`] model: to the other objects'
//!   Hotspots, else across the Alignment Guides level with them, else to the snap grid.
//! - A Component held over a Local Grid with Rotate Components to grid is turned to it:
//!   to a Cartesian grid's rotation, or by
//!   the angle of its position round a polar grid's centre. Space turns it on from
//!   there; off such a grid it has its own rotation and the Space turns.
//!
//! - A Footprint move also snaps across
//!   Alignment Guides that put its Pad centres and Courtyard edges on its neighbours',
//!   under the board's Alignment Guides switch, stops short of
//!   `courtyard_clearance` in `avoid`, shows the Courtyards it comes too close to, and
//!   draws the Ratsnest by `pcb.place.ratsnest_mode` (see [`super::placing`]).
//! - In `push` a Footprint-only
//!   move slides the Footprints in its way ([`place::Field`], worked from the board as the
//!   move found it on every cursor move). They show translucent at their new place over
//!   their dimmed originals, and the release adds a `pcb.move` for each to the move's
//!   `batch`. When the push gives up the move acts as in `avoid` and the Placement Bar
//!   says so.
//! - Reposition Selected brings queued Footprints to the cursor one at a time; with Move
//!   active a click picks a Footprint up, or on empty space opens Choose Component.
//!
//! Points are board nm. The Tool talks to the Shell only through its public API, so the
//! canvas and the tests drive it the same way.

use reda_engine::model::geom::{Millideg, Nm, Point};
use reda_engine::model::{InDocument, Object, ObjectType, Project, Uuid};
use reda_engine::pcb::height::{self, AreaBreak};
use reda_engine::pcb::place::tracks::Carried;
use reda_engine::pcb::place::{self, Fallback, Field, ObstacleMode, Overlap, Pushed, RatsnestMode};
use reda_engine::pcb::{
    Copper, Item, PlacementOp, placement_anchor, placement_preview,
    placement_preview_including_locked,
};
use reda_engine::render::{BoardColor, ColorKey, Primitive, Scene, SceneLayer};
use serde_json::json;

use super::copper_drag::{self, CopperDrag, DragMode};
use super::dimension_edit::{self, DimensionEdit};
use super::local_grid_edit::{self, LocalGridEdit};
use super::pattern_edit::{self, PatternEdit};
use super::placing::tracks::{self, Along, Moved};
use super::polygon_edit::{self, Grab, PolygonEdit};
use crate::shell::Shell;
use crate::snap::hotspots::Indexed;
use crate::snap::{self, Guide, Snapped, Target};
use crate::tools::Tool;

/// The Tool's state between events.
#[derive(Debug, Default)]
pub struct SelectTool {
    state: State,
    /// Where the cursor last snapped, for the snap marker.
    snap: Option<Snapped>,
    modifiers: egui::Modifiers,
    tolerance: Nm,
    dragged: bool,
    /// Where the pointer last was on the board.
    cursor: Option<Point>,
    /// Reposition Selected: the Footprints queued and the one on the cursor.
    queue: Option<Queue>,
}

#[derive(Debug)]
struct Queue {
    footprints: Vec<Uuid>,
    index: usize,
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Idle,
    /// A button is down and has not moved yet.
    Pressed {
        at: Point,
        hit: Option<Uuid>,
        toggle: bool,
    },
    Band {
        from: Point,
        to: Point,
    },
    Moving(Move),
    CopperDrag(CopperDrag),
    /// A press on the selected polygon's handles or edges (see [`super::polygon_edit`]).
    Polygon(PolygonPress),
    /// A press on the selected Dimension's handles (see [`super::dimension_edit`]).
    Dimension {
        edit: Box<DimensionEdit>,
        at: Point,
        dragged: bool,
    },
    /// A press on the selected Local Grid's handles (see [`super::local_grid_edit`]).
    LocalGrid {
        edit: Box<LocalGridEdit>,
        at: Point,
        dragged: bool,
    },
    /// A press on the selected Tuning Pattern's handles, or a drag of its copper (see
    /// [`super::pattern_edit`]).
    Pattern {
        edit: Box<PatternEdit>,
        at: Point,
        dragged: bool,
    },
    /// The press can do nothing more until release (a refused move, a cancel).
    Spent,
    /// A press while Track Properties waits for a Net pick: release picks there.
    Picking {
        at: Point,
    },
}

#[derive(Debug)]
struct Move {
    document: Uuid,
    objects: Vec<Uuid>,
    /// Every object picked up: `objects`, but for a move Shift+Tab narrowed to its
    /// Footprint.
    initial: Vec<Uuid>,
    /// What goes along with the Footprint.
    along: Along,
    /// The carried copper that breaks a rule where the move now stands.
    broken: Broken,
    /// The grab minus the reference point that snaps.
    offset: Point,
    /// Where the reference point is after `ops`.
    base: Point,
    /// Where the reference point is now (snapped).
    current: Point,
    /// The ops so far, before the final translation to `current`.
    ops: Vec<PlacementOp>,
    /// What the reference point can snap to: everything but the moved objects.
    targets: Vec<Target>,
    /// Picked up without a button held (Move Board Shape, Move, the queue): the pointer
    /// carries it until a click puts it down.
    carried: bool,
    /// The press that picked a carried move up is still down: its release keeps it.
    fresh: bool,
    /// Move Board: the click moves the whole board (`pcb.board.move`).
    whole_board: bool,
    /// The Footprints among `objects`, which guides, `avoid`, the live overlap and the
    /// Ratsnest mode work on.
    footprints: Vec<Uuid>,
    /// Alignment guides for the reference point.
    guides: Vec<Guide>,
    /// Pairs closer than `courtyard_clearance` where the move now stands.
    overlaps: Vec<Overlap>,
    /// Moved Components over a Height Area they are too tall for, where the move now
    /// stands: `component_height` shown live.
    height_breaks: Vec<AreaBreak>,
    /// The outlines of the Footprints in `overlaps` and `height_breaks`, where they now
    /// stand.
    overlap_outlines: Vec<Vec<Point>>,
    /// The object held is a Component: Local Grids for Components snap it, those for All
    /// but Components don't.
    component: bool,
    /// The Component held, which Rotate Components to grid turns.
    held: Option<Uuid>,
    /// Its rotation after `ops`.
    held_rotation: Millideg,
    /// The turns Space added in flight.
    spin: Millideg,
    /// The turn a Local Grid with Rotate Components to grid gives where the move now
    /// stands: about `current`, after everything else.
    grid_turn: Millideg,
    /// What `push` does where the move now stands.
    push: Box<Pushing>,
}

/// Carried copper that breaks a rule, as it is drawn: each Track's points and width, and
/// each Via's place and diameter.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Broken {
    pub tracks: Vec<(Vec<Point>, Nm)>,
    pub vias: Vec<(Point, Nm)>,
}

/// The `push` state of a Footprint move.
#[derive(Debug, Default)]
struct Pushing {
    /// The Footprints as the move found them, built at the first push.
    field: Option<Field>,
    /// The Footprints pushed where the move now stands.
    pushed: Vec<Pushed>,
    /// Set while the push gives up and the move acts as in `avoid`.
    fell_back: Option<Fallback>,
    /// The board's Scene as the move found it: the pushed Footprints' originals are drawn
    /// dimmed from it.
    board: Option<std::sync::Arc<Scene>>,
}

/// How transparent a pushed Footprint is at its new place, in percent.
const PUSHED_TRANSPARENCY: u8 = 50;
/// How transparent a pushed Footprint's original is, in percent: dimmed.
const ORIGINAL_TRANSPARENCY: u8 = 80;

impl Move {
    /// The ops so far and the move to the cursor.
    fn moved_ops(&self) -> Vec<PlacementOp> {
        let mut ops = self.ops.clone();
        let by = self.current - self.base;
        if by != Point::new(Nm(0), Nm(0)) {
            ops.push(PlacementOp::Translate(by));
        }
        ops
    }

    /// The move done by `ops`, with the Footprints it pushes, its Tracks joined to them
    /// again with `reconnect`.
    fn moved<'a>(&'a self, ops: &'a [PlacementOp], reconnect: bool) -> Moved<'a> {
        Moved {
            objects: &self.objects,
            ops,
            pushed: &self.push.pushed,
            along: self.along,
            reconnect,
        }
    }

    /// Every op: the move to the cursor and the Local Grid's turn included.
    fn all_ops(&self) -> Vec<PlacementOp> {
        let mut ops = self.moved_ops();
        if self.grid_turn != Millideg::ZERO {
            ops.push(PlacementOp::Rotate(self.current, self.grid_turn));
        }
        ops
    }

    /// Ends the move so far at the current point, so a turn or flip can follow. The
    /// Local Grid's turn stays last.
    fn settle(&mut self) {
        self.ops = self.moved_ops();
        self.base = self.current;
    }

    /// The turn Rotate Components to grid gives the held Component at `at` by `rules`:
    /// from its rotation after `ops` to the grid's plus the Space turns; none off such a
    /// grid.
    fn grid_turn_at(&self, rules: &snap::Rules, at: Point) -> Millideg {
        let target = self.held.and_then(|_| {
            let grid = rules.local_at(xy(at))?;
            grid.component_rotation(at)
        });
        match target {
            Some(target) => (target + self.spin - self.held_rotation).normalized(),
            None => Millideg::ZERO,
        }
    }
}

/// The Component a move grabbed by `object` holds, if it is one, and its rotation.
fn held_component(pcb: &reda_engine::model::PcbDocument, object: Uuid) -> (Option<Uuid>, Millideg) {
    match pcb.footprint(object) {
        Some(f) => (Some(object), f.rotation),
        None => (None, Millideg::ZERO),
    }
}

/// A press on the selected polygon: a reshape once it drags.
#[derive(Debug)]
struct PolygonPress {
    edit: PolygonEdit,
    at: Point,
    /// `Mod` on an edge: a click inserts a vertex.
    insert: bool,
    dragged: bool,
}

/// The kinds of object the Tool can move.
fn movable(kind: ObjectType) -> bool {
    matches!(
        kind,
        ObjectType::FootprintInstance
            | ObjectType::FreePad
            | ObjectType::OutputOrigin
            | ObjectType::Guide
            | ObjectType::LocalGrid
            | ObjectType::PcbText
            | ObjectType::PcbGraphic
            | ObjectType::Zone
            | ObjectType::ZoneCutout
            | ObjectType::Keepout
            | ObjectType::RuleArea
            | ObjectType::Track
            | ObjectType::Via
    )
}

/// The objects Move Board Shape picks up: the Board Outline and the selected Board
/// Cutouts.
fn board_shape(shell: &Shell) -> Vec<Uuid> {
    let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
        return Vec::new();
    };
    let Some(outline) = pcb.outline() else {
        return Vec::new();
    };
    let mut objects = vec![outline.uuid];
    objects.extend(
        shell
            .selection()
            .objects
            .iter()
            .copied()
            .filter(|o| pcb.cutout(*o).is_some()),
    );
    objects
}

/// The PCB Document and the board's project, when one is open.
fn board(shell: &Shell) -> Option<(&Project, Uuid)> {
    let project = shell.engine().project()?;
    Some((project, project.pcb()?.uuid))
}

impl SelectTool {
    /// Where the cursor last snapped to, while a move is in flight or after a hover.
    pub fn snap(&self) -> Option<Snapped> {
        self.snap
    }

    /// The rubber band's corners while one is drawn.
    pub fn band(&self) -> Option<(Point, Point)> {
        match self.state {
            State::Band { from, to } => Some((from, to)),
            _ => None,
        }
    }

    pub(crate) fn in_progress(&self) -> bool {
        !matches!(self.state, State::Idle) || self.queue.is_some()
    }

    /// Whether a move is in flight.
    pub fn moving(&self) -> bool {
        matches!(self.state, State::Moving(_))
    }

    /// The ops of the move in flight, as a release would run them.
    pub fn move_ops(&self) -> Option<Vec<PlacementOp>> {
        match &self.state {
            State::Moving(m) => Some(m.all_ops()),
            _ => None,
        }
    }

    /// Whether the move in flight holds a Component, which Local Grids for Components
    /// snap.
    pub fn carrying_component(&self) -> bool {
        matches!(&self.state, State::Moving(m) if m.component)
    }

    /// The objects the move in flight carries; `None` with no move in flight.
    pub fn carried(&self) -> Option<&[Uuid]> {
        match &self.state {
            State::Moving(m) => Some(&m.objects),
            _ => None,
        }
    }

    /// Whether the move in flight carries Footprints.
    pub fn carries_footprints(&self, _shell: &Shell) -> bool {
        matches!(&self.state, State::Moving(m) if !m.footprints.is_empty())
    }

    /// Reposition Selected: the Footprint on the cursor (1-based) and how many are queued.
    pub fn queue(&self) -> Option<(usize, usize)> {
        self.queue
            .as_ref()
            .map(|q| (q.index + 1, q.footprints.len()))
    }

    /// The pairs of Footprints closer than `courtyard_clearance` where the move now stands
    /// (the live overlap), with the outlines to draw in the violation colour.
    pub fn overlaps(&self) -> (&[Overlap], &[Vec<Point>]) {
        match &self.state {
            State::Moving(m) => (&m.overlaps, &m.overlap_outlines),
            _ => (&[], &[]),
        }
    }

    /// The moved Components over a Height Area they are too tall for where the move now
    /// stands (`component_height` live); their outlines are among [`SelectTool::overlaps`]'.
    pub fn height_breaks(&self) -> &[AreaBreak] {
        match &self.state {
            State::Moving(m) => &m.height_breaks,
            _ => &[],
        }
    }

    /// The carried copper that breaks a rule where the move in flight now stands, to draw
    /// in the violation colour.
    pub fn broken_copper(&self) -> Option<&Broken> {
        match &self.state {
            State::Moving(m) => Some(&m.broken),
            _ => None,
        }
    }

    /// What goes along with the Footprint the move in flight carries.
    pub fn along(&self) -> Option<Along> {
        match &self.state {
            State::Moving(m) if !m.footprints.is_empty() => Some(m.along),
            _ => None,
        }
    }

    /// Shift+Tab: steps what goes along with the one Footprint of the move in flight.
    /// Nothing happens where it may not take its routing along ([`tracks::routed`]).
    pub fn next_along(&mut self, shell: &mut Shell) {
        let State::Moving(m) = &mut self.state else {
            return;
        };
        let Some(footprint) = tracks::routed(shell, &m.initial) else {
            return;
        };
        m.along = m.along.next();
        m.objects = match m.along {
            Along::Selection => m.initial.clone(),
            _ => vec![footprint],
        };
        retarget(shell, m);
        self.refresh(shell);
    }

    /// The Footprints `push` slides out of the way where the move in flight now stands.
    pub fn pushed(&self) -> &[Pushed] {
        match &self.state {
            State::Moving(m) => &m.push.pushed,
            _ => &[],
        }
    }

    /// Why `push` gave up where the move in flight now stands, so it acts as in `avoid`.
    pub fn place_fell_back(&self) -> Option<Fallback> {
        match &self.state {
            State::Moving(m) => m.push.fell_back,
            _ => None,
        }
    }

    /// Draws the move in flight anew, after a placement mode changed.
    pub fn refresh(&mut self, shell: &mut Shell) {
        if let State::Moving(mut m) = std::mem::take(&mut self.state) {
            m.guides = guides(shell, &m, None);
            let to = self.cursor.unwrap_or(m.current + m.offset);
            self.track(shell, &mut m, to, true);
            self.state = State::Moving(m);
        }
    }

    /// Reposition Selected: queues `footprints` and brings the first to the cursor.
    pub fn start_queue(&mut self, shell: &mut Shell, footprints: Vec<Uuid>) {
        self.cancel(shell);
        self.state = State::Idle;
        self.queue = Some(Queue {
            footprints,
            index: 0,
        });
        self.bring(shell);
    }

    /// Tab during Reposition Selected: leaves the Footprint on the cursor where it was and
    /// brings the next.
    pub fn skip(&mut self, shell: &mut Shell) {
        if self.queue.is_none() {
            return;
        }
        if let State::Moving(m) = std::mem::take(&mut self.state) {
            shell.redraw(m.document);
        }
        self.next_in_queue(shell);
    }

    fn next_in_queue(&mut self, shell: &mut Shell) {
        if let Some(q) = &mut self.queue {
            q.index += 1;
        }
        self.bring(shell);
    }

    /// Carries the queue's current Footprint at the cursor; ends the queue past its last.
    fn bring(&mut self, shell: &mut Shell) {
        loop {
            let Some(q) = &self.queue else {
                return;
            };
            let Some(&footprint) = q.footprints.get(q.index) else {
                self.queue = None;
                return;
            };
            if self.carry(shell, footprint, false) {
                return;
            }
            if let Some(q) = &mut self.queue {
                q.index += 1;
            }
        }
    }

    /// Choose Component's buttons: floats `footprint` on the cursor, from where it stands
    /// (`jump`) or moved to the cursor.
    pub fn pick_up(&mut self, shell: &mut Shell, footprint: Uuid, jump: bool) {
        self.cancel(shell);
        self.state = State::Idle;
        self.queue = None;
        if jump {
            self.cursor = board(shell)
                .and_then(|(p, _)| p.pcb())
                .and_then(|pcb| pcb.footprint(footprint))
                .map(|f| f.at);
        }
        self.carry(shell, footprint, false);
    }

    /// Picks up `footprint` by its origin, carried until a click puts it down, at the
    /// cursor. Returns whether it is in flight.
    fn carry(&mut self, shell: &mut Shell, footprint: Uuid, fresh: bool) -> bool {
        let Some((project, document)) = board(shell) else {
            return false;
        };
        let pcb = project.pcb().expect("a board");
        let Some(at) = pcb.footprint(footprint).map(|f| f.at) else {
            return false;
        };
        let (held, held_rotation) = held_component(pcb, footprint);
        let mut m = Move {
            document,
            objects: vec![footprint],
            initial: vec![footprint],
            along: Along::start(shell, &[footprint]),
            broken: Broken::default(),
            offset: Point::default(),
            base: at,
            current: at,
            ops: Vec::new(),
            targets: Vec::new(),
            carried: true,
            fresh,
            whole_board: false,
            footprints: vec![footprint],
            guides: Vec::new(),
            overlaps: Vec::new(),
            height_breaks: Vec::new(),
            overlap_outlines: Vec::new(),
            component: true,
            held,
            held_rotation,
            spin: Millideg::ZERO,
            grid_turn: Millideg::ZERO,
            push: Box::default(),
        };
        retarget(shell, &mut m);
        m.guides = guides(shell, &m, None);
        let to = self.cursor.unwrap_or(at);
        self.track(shell, &mut m, to, true);
        self.state = State::Moving(m);
        true
    }

    /// Move Board Shape: picks up the Board Outline (with the selected Board Cutouts) by
    /// the middle of the outline's box, which then follows the pointer until a click puts
    /// it down.
    ///
    /// With `whole` (Move Board) every Board Cutout comes too, turns are left out, and
    /// the click runs `pcb.board.move`, which moves everything on the board.
    pub fn carry_board_shape(&mut self, shell: &mut Shell, whole: bool) {
        let mut objects = board_shape(shell);
        if whole && let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) {
            objects.truncate(1);
            objects.extend(pcb.cutouts().map(|c| c.uuid));
        }
        let Some((project, document)) = board(shell) else {
            return;
        };
        let Some(pcb) = project.pcb() else {
            return;
        };
        if objects.is_empty() {
            return;
        }
        let Ok(middle) = placement_anchor(pcb, &objects[..1]) else {
            return;
        };
        let at = middle;
        let targets = snap::hotspots::without(snap::hotspots::board(pcb), &objects);
        self.state = State::Moving(Move {
            document,
            initial: objects.clone(),
            objects,
            along: Along::Selection,
            broken: Broken::default(),
            offset: Point::default(),
            base: at,
            current: at,
            ops: Vec::new(),
            targets,
            carried: true,
            fresh: false,
            whole_board: whole,
            footprints: Vec::new(),
            guides: Vec::new(),
            overlaps: Vec::new(),
            height_breaks: Vec::new(),
            overlap_outlines: Vec::new(),
            component: false,
            held: None,
            held_rotation: Millideg::ZERO,
            spin: Millideg::ZERO,
            grid_turn: Millideg::ZERO,
            push: Box::default(),
        });
        let State::Moving(m) = &mut self.state else {
            unreachable!("just set");
        };
        show(shell, m);
    }

    /// The cursor is at `at` with no button down: snaps it for the marker, and moves what
    /// it carries.
    pub fn hover_mut(&mut self, shell: &mut Shell, at: Point) -> Snapped {
        self.cursor = Some(at);
        if let State::Moving(mut m) = std::mem::take(&mut self.state) {
            self.track(shell, &mut m, at, false);
            self.state = State::Moving(m);
            return self.snap.expect("tracking snaps");
        }
        self.hover(shell, at)
    }

    /// The cursor is at `at` with no button down: snaps it for the marker.
    pub fn hover(&mut self, shell: &Shell, at: Point) -> Snapped {
        let snapped = snap_board_near(shell, at);
        self.snap = Some(snapped);
        snapped
    }

    /// A button went down at `at`; `tolerance` is how near counts as on an object.
    pub fn press(&mut self, shell: &Shell, at: Point, modifiers: egui::Modifiers, tolerance: Nm) {
        if matches!(&self.state, State::Moving(m) if m.carried) {
            // The click that puts a carried move down: release places it.
            return;
        }
        self.modifiers = modifiers;
        self.tolerance = tolerance;
        self.dragged = false;
        self.cursor = Some(at);
        if !shell.net_pick().is_empty() {
            // The Net row's canvas pick takes this press.
            self.state = State::Picking { at };
            return;
        }
        if shell.tool() == Tool::Select
            && let Some(edit) = dimension_edit::grab_at(shell, at, tolerance)
        {
            self.state = State::Dimension {
                edit: Box::new(edit),
                at,
                dragged: false,
            };
            return;
        }
        if shell.tool() == Tool::Select
            && let Some(edit) = local_grid_edit::grab_at(shell, at, tolerance)
        {
            self.state = State::LocalGrid {
                edit: Box::new(edit),
                at,
                dragged: false,
            };
            return;
        }
        if shell.tool() == Tool::Select
            && let Some(edit) = pattern_edit::grab_at(shell, at, tolerance)
        {
            self.state = State::Pattern {
                edit: Box::new(edit),
                at,
                dragged: false,
            };
            return;
        }
        if shell.tool() == Tool::Select
            && let Some((object, vertices)) = polygon_edit::selected(shell)
            && let Some(grab) = polygon_edit::grab_at(&vertices, at, tolerance)
            && let Some((_, document)) = board(shell)
        {
            let insert = modifiers.command && !matches!(grab, Grab::Corner(_));
            let edit = polygon_edit::start(shell, document, object, vertices, grab, at);
            self.state = State::Polygon(PolygonPress {
                edit,
                at,
                insert,
                dragged: false,
            });
            return;
        }
        let hit = board(shell).and_then(|(_, pcb)| {
            crate::selection::picking::hit(shell, pcb, xy(at), tolerance.0 as f64)
        });
        if shell.tool() == Tool::Move {
            self.state = State::Pressed {
                at,
                hit,
                toggle: modifiers.command,
            };
            return;
        }
        self.state = State::Pressed {
            at,
            hit,
            toggle: modifiers.command,
        };
    }

    /// The pointer moved to `to` with the button down.
    pub fn drag(&mut self, shell: &mut Shell, to: Point) {
        self.dragged = true;
        self.cursor = Some(to);
        if shell.tool() == Tool::Move
            && let State::Pressed { at, hit, .. } = self.state
        {
            self.state = State::Spent;
            self.move_tool_pick(shell, at, hit);
            if let State::Moving(mut m) = std::mem::take(&mut self.state) {
                self.track(shell, &mut m, to, false);
                self.state = State::Moving(m);
            }
            return;
        }
        match std::mem::take(&mut self.state) {
            State::Pressed { at, hit, toggle } => match hit.map(|id| {
                board(shell)
                    .and_then(|(_, doc)| crate::selection::rules::child(shell, doc, id))
                    .map_or(id, |c| c.owner())
            }) {
                None => self.state = State::Band { from: at, to },
                Some(object)
                    if shell.tool() == Tool::Select
                        && let Some(edit) = pattern_edit::grab_body(shell, object, at) =>
                {
                    // A drag selects what it slides first, as it does a Track.
                    if shell.selection().objects != [object] {
                        let _ = shell.run_reporting("selection.set", json!({"objects": [object]}));
                    }
                    self.state = State::Pattern {
                        edit: Box::new(edit),
                        at,
                        dragged: true,
                    };
                    self.drag(shell, to);
                }
                Some(object) => match self.copper_grab(shell, object, at) {
                    Some((object, grab)) => {
                        self.start_copper_drag(shell, at, object, grab, to);
                    }
                    None => self.start_move(shell, at, object, toggle, to),
                },
            },
            State::CopperDrag(mut d) => {
                d.follow(shell, to);
                self.state = State::CopperDrag(d);
            }
            State::Polygon(mut p) => {
                p.dragged = true;
                p.edit.follow(shell, to);
                self.snap = p.edit.snap().or(self.snap);
                self.state = State::Polygon(p);
            }
            State::Dimension { mut edit, at, .. } => {
                self.snap = Some(edit.follow(shell, to));
                self.state = State::Dimension {
                    edit,
                    at,
                    dragged: true,
                };
            }
            State::LocalGrid { mut edit, at, .. } => {
                self.snap = Some(edit.follow(shell, to));
                self.state = State::LocalGrid {
                    edit,
                    at,
                    dragged: true,
                };
            }
            State::Pattern { mut edit, at, .. } => {
                self.snap = Some(edit.follow(shell, to));
                self.state = State::Pattern {
                    edit,
                    at,
                    dragged: true,
                };
            }
            State::Band { from, .. } => self.state = State::Band { from, to },
            State::Moving(mut m) => {
                self.track(shell, &mut m, to, false);
                self.state = State::Moving(m);
            }
            other => self.state = other,
        }
    }

    /// The button came up.
    pub fn release(&mut self, shell: &mut Shell) {
        match std::mem::take(&mut self.state) {
            State::Pressed { at, hit, .. } if shell.tool() == Tool::Move => {
                self.move_tool_pick(shell, at, hit);
                if let State::Moving(m) = &mut self.state {
                    m.fresh = false;
                }
            }
            State::Pressed { at, hit, .. } => {
                let Some((_, document)) = board(shell) else {
                    return;
                };
                if self.dragged {
                    // Dragging what cannot move just selects it, as a drag selects first.
                    let select = hit.and_then(|hit| {
                        crate::selection::picking::drag_start(
                            shell,
                            document,
                            hit,
                            self.modifiers,
                            |_| false,
                        )
                        .select
                    });
                    if let Some((id, params)) = select {
                        let _ = shell.run_reporting(&id, params);
                    }
                } else if (shell.modifier_roles().net_highlight_board).held(&self.modifiers) {
                    self.highlight_net(shell, document, hit);
                } else {
                    self.click(shell, document, at);
                }
            }
            State::Polygon(p) => self.release_polygon(shell, p),
            State::Dimension { edit, at, dragged } => {
                if !dragged {
                    self.click(shell, edit.document, at);
                } else {
                    let ran = edit
                        .command()
                        .is_some_and(|(id, params)| shell.run_reporting(id, params).is_ok());
                    if !ran {
                        shell.redraw(edit.document);
                    }
                }
            }
            State::Pattern { edit, at, dragged } => {
                if !dragged {
                    self.click(shell, edit.document, at);
                } else {
                    self.snap = None;
                    if let Some((id, params)) = edit.command() {
                        let _ = shell.run_reporting(id, params);
                    }
                }
            }
            State::LocalGrid { edit, at, dragged } => {
                if !dragged {
                    self.click(shell, edit.document, at);
                } else {
                    let ran = edit
                        .command()
                        .is_some_and(|(id, params)| shell.run_reporting(id, params).is_ok());
                    if !ran {
                        shell.redraw(edit.document);
                    }
                }
            }
            State::Band { from, to } => {
                let Some((_, document)) = board(shell) else {
                    return;
                };
                if let Some((id, params)) = crate::selection::picking::box_selection(
                    shell,
                    document,
                    xy(from),
                    xy(to),
                    self.modifiers,
                ) {
                    let _ = shell.run_reporting(&id, params);
                }
            }
            State::Moving(mut m) if m.fresh => {
                m.fresh = false;
                self.state = State::Moving(m);
            }
            State::Moving(m) if m.whole_board => {
                self.snap = None;
                let by = m.current - m.base;
                let params = json!({"dx": by.x.0, "dy": by.y.0});
                if by == Point::default() || shell.run_reporting("pcb.board.move", params).is_err()
                {
                    shell.redraw(m.document);
                }
            }
            State::Moving(m) => {
                self.snap = None;
                shell.clear_alignment(m.document);
                // The move, a `pcb.move` for each Footprint it pushed, and the Tracks the
                // router joined to them again: one `batch`.
                let ops = m.all_ops();
                let reconnect = shell.preferences().pcb.place.reconnect;
                let steps = m.moved(&ops, reconnect).commands(shell);
                if !super::placing::commit(shell, steps) {
                    shell.redraw(m.document);
                }
                if self.queue.is_some() {
                    self.next_in_queue(shell);
                } else if shell.tool() == Tool::Move {
                    let _ = shell.run_reporting("tool.activate", json!({"tool": "select"}));
                }
            }
            State::CopperDrag(d) => {
                shell.end_tool();
                let ran = d
                    .command(shell)
                    .is_some_and(|(id, params)| shell.run_reporting(id, params).is_ok());
                if !ran {
                    shell.redraw(d.document);
                }
            }
            State::Picking { at } => {
                let tracks = shell.net_pick().to_vec();
                let net = shell
                    .engine()
                    .project()
                    .and_then(|p| crate::properties::track::net_at(p, &tracks, at));
                let _ = shell.run_reporting("view.properties.pick_net", json!({"tracks": []}));
                match net {
                    Some(net) => {
                        let params = json!({"tracks": tracks, "net": net});
                        let _ = shell.run_reporting("pcb.track.set", params);
                    }
                    None => shell.report(crate::tr!("properties-pick-net-none")),
                }
            }
            State::Idle | State::Spent => {}
        }
    }

    /// A click at `at` on `document`: picks from the stack there.
    fn click(&mut self, shell: &mut Shell, document: Uuid, at: Point) {
        if let Some((id, params)) = crate::selection::picking::click(
            shell,
            document,
            xy(at),
            self.tolerance.0 as f64,
            self.modifiers,
        ) {
            let _ = shell.run_reporting(&id, params);
        }
    }

    /// The release ending press `p` on the selected polygon: a click picks (or with `Mod`
    /// on an edge inserts a vertex); a drag runs its one Command, or puts back a shape
    /// that crosses itself.
    fn release_polygon(&mut self, shell: &mut Shell, p: PolygonPress) {
        let document = p.edit.document;
        shell.clear_alignment(document);
        if !p.dragged {
            let board_contour = shell
                .engine()
                .project()
                .and_then(|project| project.pcb())
                .is_some_and(|pcb| polygon_edit::is_board_contour(pcb, p.edit.object()));
            if p.insert
                && let Grab::Edge(i) | Grab::Midpoint(i) = p.edit.grab()
            {
                let (id, params) = polygon_edit::insert(&p.edit, i, p.at);
                let _ = shell.run_reporting(id, params);
            } else if board_contour && let Grab::Edge(i) | Grab::Midpoint(i) = p.edit.grab() {
                // Clicking an edge of the Board Outline or a Board Cutout selects the edge.
                let contour = p.edit.object();
                let _ = shell.run_reporting(
                    "selection.set",
                    json!({"edges": [{"contour": contour, "edge": i}]}),
                );
            } else {
                self.click(shell, document, p.at);
            }
            return;
        }
        match p.edit.command() {
            Some((id, params)) => {
                if shell.run_reporting(id, params).is_err() {
                    shell.redraw(document);
                }
            }
            None => {
                shell.redraw(document);
                if !p.edit.valid() {
                    shell.report(crate::tr!("pcb-polygon-reverted"));
                }
            }
        }
    }

    /// The Tuning Pattern drag in flight, once the press has dragged.
    pub fn pattern_edit(&self) -> Option<&PatternEdit> {
        match &self.state {
            State::Pattern {
                edit,
                dragged: true,
                ..
            } => Some(edit.as_ref()),
            _ => None,
        }
    }

    /// The Local Grid handle drag in flight, once the press has dragged.
    pub fn local_grid_edit(&self) -> Option<&LocalGridEdit> {
        match &self.state {
            State::LocalGrid {
                edit,
                dragged: true,
                ..
            } => Some(edit.as_ref()),
            _ => None,
        }
    }

    /// The Dimension handle drag in flight, once the press has dragged.
    pub fn dimension_edit(&self) -> Option<&DimensionEdit> {
        match &self.state {
            State::Dimension {
                edit,
                dragged: true,
                ..
            } => Some(edit.as_ref()),
            _ => None,
        }
    }

    /// The polygon reshape in flight, once the press has dragged.
    pub fn polygon_edit(&self) -> Option<&PolygonEdit> {
        match &self.state {
            State::Polygon(p) if p.dragged => Some(&p.edit),
            _ => None,
        }
    }

    /// Del while holding a polygon's vertex: removes it (one Command) and ends the drag.
    /// Returns whether a vertex was held.
    pub fn delete_held_vertex(&mut self, shell: &mut Shell) -> bool {
        let State::Polygon(p) = &self.state else {
            return false;
        };
        if !p.edit.holds_vertex() {
            return false;
        }
        let State::Polygon(p) = std::mem::replace(&mut self.state, State::Spent) else {
            unreachable!("checked above");
        };
        shell.clear_alignment(p.edit.document);
        shell.redraw(p.edit.document);
        match p.edit.without_held() {
            Some((id, params)) => {
                let _ = shell.run_reporting(id, params);
            }
            None => shell.report(crate::tr!("pcb-polygon-too-few")),
        }
        true
    }

    /// Esc: drops a move or rubber band in flight, leaving the board as it was.
    pub fn cancel(&mut self, shell: &mut Shell) {
        if !shell.net_pick().is_empty() {
            let _ = shell.run_reporting("view.properties.pick_net", json!({"tracks": []}));
        }
        if let State::Moving(m) = &self.state {
            shell.redraw(m.document);
        }
        if let State::Polygon(p) = &self.state {
            shell.redraw(p.edit.document);
        }
        if let State::Dimension { edit, .. } = &self.state {
            shell.redraw(edit.document);
        }
        if let State::LocalGrid { edit, .. } = &self.state {
            shell.redraw(edit.document);
        }
        if let State::CopperDrag(d) = &self.state {
            shell.end_tool();
            shell.redraw(d.document);
        }
        if !matches!(self.state, State::Idle) {
            self.state = State::Spent;
        }
        self.snap = None;
        self.queue = None;
        if let Some((_, document)) = board(shell) {
            shell.clear_alignment(document);
        }
    }

    /// Space: turns the move in flight by 90°, or else the selection (`pcb.rotate`).
    pub fn rotate(&mut self, shell: &mut Shell) {
        if let State::Polygon(p) = &mut self.state {
            // Space while reshaping a polygon cycles the handle's modes.
            if p.dragged {
                p.edit.cycle(shell);
            }
            return;
        }
        self.turn(shell, |at| PlacementOp::Rotate(at, Millideg::from_deg(90)));
    }

    /// L: flips the move in flight to the other side, or else the selection (`pcb.flip`).
    pub fn flip(&mut self, shell: &mut Shell) {
        self.turn(shell, |at| PlacementOp::Flip(at.x));
    }

    /// Adds `op` (made for the point it turns about) to the move in flight, or runs it on
    /// the selection about its anchor.
    fn turn(&mut self, shell: &mut Shell, op: impl Fn(Point) -> PlacementOp) {
        match &mut self.state {
            // `pcb.board.move` only translates.
            State::Moving(m) if m.whole_board => {}
            State::Moving(m) => {
                m.settle();
                let op = op(m.current);
                // Copper, text and drawing don't flip, and a board rectangle turns only
                // by quarter turns: say so and carry on as it was.
                let mut ops = m.all_ops();
                ops.push(op);
                if let Some(pcb) = shell.engine().project().and_then(|p| p.pcb())
                    && let Err(e) = placement_preview_including_locked(pcb, &m.objects, &ops)
                {
                    shell.report(crate::tr!("error-command", error = e.message));
                    return;
                }
                m.ops.push(op);
                if let PlacementOp::Rotate(_, angle) = op {
                    m.spin = (m.spin + angle).normalized();
                }
                if let Some(held) = m.held {
                    let after = applied(shell, &m.objects, &m.ops);
                    let pcb = after.as_ref().and_then(|p| p.pcb());
                    if let Some(f) = pcb.and_then(|pcb| pcb.footprint(held)) {
                        m.held_rotation = f.rotation;
                    }
                    if let Some(rules) = move_rules(shell, m) {
                        m.grid_turn = m.grid_turn_at(&rules, m.current);
                    }
                }
                let ops = m.all_ops();
                let turned = applied(shell, &m.objects, &ops);
                m.guides = guides(shell, m, turned.as_ref());
                show(shell, m);
            }
            _ => {
                let objects = placeable_selection(shell);
                if objects.is_empty() {
                    return;
                }
                let Some(anchor) = board(shell)
                    .and_then(|(p, _)| p.pcb())
                    .and_then(|pcb| placement_anchor(pcb, &objects).ok())
                else {
                    return;
                };
                let moved = Moved {
                    objects: &objects,
                    ops: &[op(anchor)],
                    pushed: &[],
                    along: Along::start(shell, &objects),
                    reconnect: shell.preferences().pcb.place.reconnect,
                };
                let commands = moved.commands(shell);
                super::placing::commit(shell, commands);
            }
        }
    }

    fn start_move(&mut self, shell: &mut Shell, at: Point, object: Uuid, toggle: bool, to: Point) {
        let Some((project, document)) = board(shell) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let kind = project.object(object).map(|o| o.object_type());
        let drag =
            crate::selection::picking::drag_start(shell, document, object, self.modifiers, |id| {
                project.object(id).is_some_and(|x| movable(x.object_type()))
            });
        let objects = drag.objects;
        if !kind.is_some_and(movable) || objects.is_empty() {
            // Dragging what cannot move just selects it.
            self.state = State::Pressed {
                at,
                hit: Some(object),
                toggle,
            };
            return;
        }
        let own: Vec<Target> = (snap::hotspots::board(pcb).into_iter())
            .filter(|t| objects.contains(&t.object))
            .collect();
        let capture = shell.preferences().pcb.snap_distance.nm();
        let reference = snap::nearest(&own, at, capture)
            .map(|t| t.at())
            .or_else(|| match project.object(object) {
                Some(Object::FootprintInstance(f)) => Some(f.object.at),
                Some(Object::FreePad(p)) => Some(p.object.at),
                Some(Object::OutputOrigin(o)) => Some(o.object.at),
                // A line Guide is held where the press is on it, so it doesn't jump.
                Some(Object::Guide(g)) => Some(snap::PlacedGuide::of(&g.object).nearest(at)),
                // A Local Grid is held by its origin or centre, which lands on a grid
                // point.
                Some(Object::LocalGrid(g)) => Some(g.object.at()),
                _ => None,
            })
            .unwrap_or(at);
        let protect = shell.preferences().editing.protect_locked_objects;
        let failed = if protect {
            placement_preview(pcb, &objects, &[]).err()
        } else {
            placement_preview_including_locked(pcb, &objects, &[]).err()
        };
        let footprints: Vec<Uuid> = objects
            .iter()
            .copied()
            .filter(|o| pcb.footprint(*o).is_some())
            .collect();
        let (held, held_rotation) = held_component(pcb, object);
        if let Some((id, params)) = drag.select {
            let _ = shell.run_reporting(&id, params);
        }
        if let Some(e) = failed {
            shell.report(crate::tr!("error-command", error = e.message));
            self.state = State::Spent;
            return;
        }
        let along = Along::start(shell, &objects);
        let mut m = Move {
            document,
            initial: objects.clone(),
            objects,
            along,
            broken: Broken::default(),
            offset: at - reference,
            base: reference,
            current: reference,
            ops: Vec::new(),
            targets: Vec::new(),
            carried: false,
            fresh: false,
            whole_board: false,
            footprints,
            guides: Vec::new(),
            overlaps: Vec::new(),
            height_breaks: Vec::new(),
            overlap_outlines: Vec::new(),
            component: kind == Some(ObjectType::FootprintInstance),
            held,
            held_rotation,
            spin: Millideg::ZERO,
            grid_turn: Millideg::ZERO,
            push: Box::default(),
        };
        retarget(shell, &mut m);
        m.guides = guides(shell, &m, None);
        self.track(shell, &mut m, to, true);
        self.state = State::Moving(m);
    }

    /// The Move Tool's press at `at` on `hit`: picks up what it hits (with the selection
    /// when it is selected), carried until the next click; on empty space it opens Choose
    /// Component.
    fn move_tool_pick(&mut self, shell: &mut Shell, at: Point, hit: Option<Uuid>) {
        let owner = hit.map(|id| {
            board(shell)
                .and_then(|(_, doc)| crate::selection::rules::child(shell, doc, id))
                .map_or(id, |c| c.owner())
        });
        let movable_hit = owner.filter(|o| {
            board(shell)
                .and_then(|(p, _)| p.object(*o))
                .is_some_and(|x| movable(x.object_type()))
                && board(shell)
                    .is_some_and(|(_, doc)| crate::selection::rules::pickable(shell, doc, *o))
        });
        let Some(object) = movable_hit else {
            self.state = State::Spent;
            let _ = shell.run_reporting("pcb.place.choose", json!({}));
            return;
        };
        self.start_move(shell, at, object, false, at);
        if let State::Moving(m) = &mut self.state {
            m.carried = true;
            m.fresh = true;
        }
    }

    /// Follows the cursor at `to` with the move `m`, redrawing the preview when it changed
    /// (or when `force`d). The reference point snaps to Hotspots, the alignment guides and
    /// the grid; in `avoid` a Footprint-only move stops at the last clear point.
    fn track(&mut self, shell: &mut Shell, m: &mut Move, to: Point, force: bool) {
        let Some((project, _)) = board(shell) else {
            return;
        };
        let Some(rules) = move_rules(shell, m) else {
            return;
        };
        let snapped = snap::shown(
            shell,
            m.document,
            xy(to - m.offset),
            &m.targets,
            &m.guides,
            &rules,
        );
        let mut current = snapped.at;
        let mode = shell.preferences().pcb.place.obstacle_mode;
        let only_footprints = !m.footprints.is_empty() && m.footprints.len() == m.objects.len();
        let (mut pushed, mut fell_back) = (Vec::new(), None);
        if m.push.board.is_none() {
            m.push.board = shell
                .document_tab(m.document)
                .map(|t| t.scene.scene.clone());
        }
        if only_footprints && mode == ObstacleMode::Push {
            let turn = m.grid_turn_at(&rules, current);
            let push = push_at(project, m, current, turn);
            match push.fell_back {
                None => pushed = push.pushed,
                Some(f) => fell_back = Some(f),
            }
        }
        if only_footprints && (mode == ObstacleMode::Avoid || fell_back.is_some()) {
            let settled = (!m.ops.is_empty())
                .then(|| applied(shell, &m.objects, &m.ops))
                .flatten();
            let pcb = settled
                .as_ref()
                .and_then(|p| p.pcb())
                .or_else(|| project.pcb());
            if let Some(pcb) = pcb {
                current = m.base + place::avoid(pcb, &m.footprints, current - m.base);
            }
        }
        self.snap = Some(snapped);
        let grid_turn = m.grid_turn_at(&rules, current);
        let changed = current != m.current
            || grid_turn != m.grid_turn
            || pushed != m.push.pushed
            || fell_back != m.push.fell_back;
        if force || changed {
            m.current = current;
            m.grid_turn = grid_turn;
            m.push.pushed = pushed;
            m.push.fell_back = fell_back;
            show(shell, m);
        }
    }
}

/// The push the Footprint move `m` makes with its reference point at `current` and the
/// Local Grid's turn `grid_turn`, worked from the board as the move found it.
fn push_at(project: &Project, m: &mut Move, current: Point, grid_turn: Millideg) -> place::Push {
    let empty = place::Push {
        pushed: Vec::new(),
        fell_back: None,
        steps: 0,
    };
    let Some(pcb) = project.pcb() else {
        return empty;
    };
    let mut ops = m.ops.clone();
    let by = current - m.base;
    if by != Point::default() {
        ops.push(PlacementOp::Translate(by));
    }
    if grid_turn != Millideg::ZERO {
        ops.push(PlacementOp::Rotate(current, grid_turn));
    }
    let Ok(placed) = placement_preview_including_locked(pcb, &m.objects, &ops) else {
        return empty;
    };
    let moved: Vec<reda_engine::model::FootprintInstance> = placed
        .into_iter()
        .filter_map(|o| match o {
            Object::FootprintInstance(f) => Some(f.object),
            _ => None,
        })
        .collect();
    let field = (m.push.field).get_or_insert_with(|| Field::new(pcb, &m.footprints));
    field.push(pcb, &moved)
}

/// How the move `m`'s reference point snaps: as the cursor does on its board, but a Guide
/// or Local Grid in flight is nothing to snap to, Move Board Shape carries every Local
/// Grid, and a held Component snaps to the Local Grids for Components.
fn move_rules(shell: &Shell, m: &Move) -> Option<snap::Rules> {
    let (project, _) = board(shell)?;
    let mut rules = snap::rules(shell, m.document);
    rules.placed.retain(|g| !m.objects.contains(&g.object));
    let shape = (project.pcb()).and_then(|p| p.outline()).map(|o| o.uuid);
    if shape.is_some_and(|o| m.objects.contains(&o)) {
        rules.local.clear();
    }
    rules.local.retain(|g| !m.objects.contains(&g.uuid));
    rules.component = m.component;
    Some(rules)
}

impl SelectTool {
    /// The copper drag gesture a press at `at` on `object` starts, if any, and the object it
    /// is of: `object`, or a branch ending there on it.
    fn copper_grab(
        &self,
        shell: &Shell,
        object: Uuid,
        at: Point,
    ) -> Option<(Uuid, copper_drag::Grab)> {
        if shell.tool() != Tool::Select {
            return None;
        }
        let pcb = board(shell)?.0.pcb()?;
        let grab = copper_drag::grab_at(shell, pcb, object, at, self.modifiers, self.tolerance)?;
        if grab == copper_drag::Grab::Slide
            && let Some((branch, end)) =
                copper_drag::junction_at(shell, pcb, object, at, self.tolerance)
        {
            return Some((branch, copper_drag::Grab::End(end)));
        }
        Some((object, grab))
    }

    fn start_copper_drag(
        &mut self,
        shell: &mut Shell,
        at: Point,
        target: Uuid,
        grab: copper_drag::Grab,
        to: Point,
    ) {
        let Some((_, document)) = board(shell) else {
            return;
        };
        let detach = self.modifiers.command && !self.modifiers.shift;
        let Some(mut d) = CopperDrag::start(shell, document, target, grab, at, detach) else {
            self.state = State::Spent;
            return;
        };
        d.follow(shell, to);
        self.state = State::CopperDrag(d);
    }

    /// The copper drag in flight.
    pub fn copper_drag(&self) -> Option<&CopperDrag> {
        match &self.state {
            State::CopperDrag(d) => Some(d),
            _ => None,
        }
    }

    /// A drag key (`pcb.drag.mode`): flips the option on the copper drag in flight, or
    /// steps the obstacle mode or smoothing shared with routing.
    pub fn drag_mode(&mut self, shell: &mut Shell, mode: DragMode) {
        let State::CopperDrag(mut d) = std::mem::take(&mut self.state) else {
            return;
        };
        if mode == DragMode::ShowGauge {
            let show = !shell.preferences().pcb.route.show_gauge;
            let _ = shell.run_reporting(
                "app.preferences.set",
                json!({"key": "pcb.route.show_gauge", "value": show}),
            );
        } else if mode == DragMode::ObstacleMode {
            let next = shell.preferences().pcb.route.next_obstacle_mode();
            let _ = shell.run_reporting(
                "app.preferences.set",
                json!({"key": "pcb.route.obstacle_mode", "value": next}),
            );
            d.refresh(shell, self.cursor);
        } else if mode == DragMode::KeepCoupled {
            let keep = !shell.preferences().pcb.drag.keep_coupled;
            let _ = shell.run_reporting(
                "app.preferences.set",
                json!({"key": "pcb.drag.keep_coupled", "value": keep}),
            );
            d.refresh(shell, self.cursor);
        } else if mode == DragMode::HuggingStyle {
            let next = shell.preferences().pcb.route.hugging_style.next();
            let _ = shell.run_reporting(
                "app.preferences.set",
                json!({"key": "pcb.route.hugging_style", "value": next}),
            );
            d.refresh(shell, self.cursor);
        } else if mode == DragMode::Smoothing {
            let next = shell.preferences().pcb.route.smoothing.next();
            let _ = shell.run_reporting(
                "app.preferences.set",
                json!({"key": "pcb.route.smoothing", "value": next}),
            );
            d.refresh(shell, self.cursor);
        } else {
            d.change_mode(shell, mode);
        }
        self.state = State::CopperDrag(d);
    }

    /// Once a frame, before the canvas draws: the copper drag in flight is worked again
    /// where the pointer is if the board changed since its last check, whoever changed it,
    /// and dropped if the copper it holds is gone or elsewhere.
    pub fn sync(&mut self, shell: &mut Shell) {
        let cursor = self.cursor;
        if let State::CopperDrag(d) = &mut self.state
            && !d.sync(shell, cursor)
        {
            self.cancel(shell);
        }
    }

    /// The Preferences changed while a copper drag is in flight, from anywhere: the
    /// still drag moves as the obstacle mode and smoothing now say.
    pub fn preferences_changed(&mut self, shell: &mut Shell) {
        if let State::CopperDrag(d) = &mut self.state {
            d.refresh(shell, self.cursor);
        }
    }

    /// A `Mod`+click (the `net_highlight_board` role) without movement: highlights the
    /// Net of what is under the pointer, or with Shift adds it; on empty space it clears
    /// the highlight. A `Mod`+drag still detaches, and `Mod`+Shift+drag breaks a Track.
    fn highlight_net(&self, shell: &mut Shell, document: Uuid, hit: Option<Uuid>) {
        let add = self.modifiers.shift;
        let Some(hit) = hit else {
            if !add {
                let _ = shell.run_reporting("view.highlight.clear", json!({}));
            }
            return;
        };
        let params = match crate::selection::rules::child(shell, document, hit) {
            Some(reda_engine::render::Child::Pad { footprint, pad }) => {
                json!({"objects": [], "pads": [{"footprint": footprint, "pad": pad}], "add": add})
            }
            _ => json!({"objects": [hit], "add": add}),
        };
        // An object on no Net (a Footprint's body, the outline) highlights nothing.
        let _ = shell.run("view.highlight.net_of", params);
    }
}

/// `p` as the shared canvas functions take it: nm, y up.
fn xy(p: Point) -> (f64, f64) {
    (p.x.0 as f64, p.y.0 as f64)
}

/// Every Hotspot of the open board, gathered once per board state.
pub(crate) fn board_hotspots(shell: &Shell) -> std::sync::Arc<Indexed> {
    let Some((project, pcb)) = board(shell).and_then(|(p, _)| Some((p, p.pcb()?))) else {
        return std::sync::Arc::default();
    };
    project.derived(pcb.uuid, || Indexed::of(snap::hotspots::board(pcb)))
}

/// `at` snapped on the board by its Rules onto its Hotspots, as [`snap_board`] onto all of
/// them, reading only those near the cursor's column and row.
pub(crate) fn snap_board_near(shell: &Shell, at: Point) -> Snapped {
    let Some((_, document)) = board(shell) else {
        return snap_board(shell, at, &[]);
    };
    let near = board_hotspots(shell).near(at, snap::reach(shell, document));
    snap_board(shell, at, &near)
}

/// `at` snapped on the board by its Rules onto `targets`.
pub(crate) fn snap_board(shell: &Shell, at: Point, targets: &[Target]) -> Snapped {
    let xy = (at.x.0 as f64, at.y.0 as f64);
    match board(shell) {
        Some((_, document)) => snap::snap_at(shell, document, xy, targets),
        None => snap::snap(
            xy,
            &[],
            &[],
            &snap::Rules::grid_only(Some(snap::Grid::square(
                crate::grid::pcb_default(shell.board_view().units),
                Point::default(),
            ))),
        ),
    }
}

/// `at` on the board's grid level alone.
pub(crate) fn board_to_grid(shell: &Shell, at: Point) -> Point {
    let xy = (at.x.0 as f64, at.y.0 as f64);
    match board(shell) {
        Some((_, document)) => snap::to_grid(shell, document, xy),
        None => snap_board(shell, at, &[]).at,
    }
}

/// The selected objects that can be placed.
fn placeable_selection(shell: &Shell) -> Vec<Uuid> {
    let Some(project) = shell.engine().project() else {
        return Vec::new();
    };
    shell
        .selection()
        .objects
        .iter()
        .copied()
        .filter(|o| project.object(*o).is_some_and(|x| movable(x.object_type())))
        .collect()
}

/// The open Project with `objects` after `ops`.
fn applied(shell: &Shell, objects: &[Uuid], ops: &[PlacementOp]) -> Option<Project> {
    let moved = Moved {
        objects,
        ops,
        pushed: &[],
        along: Along::Selection,
        reconnect: false,
    };
    applied_with(shell, &moved, &[])
}

/// The open Project after the move `moved`, with the copper `carried` along.
fn applied_with(shell: &Shell, moved: &Moved<'_>, carried: &[Carried]) -> Option<Project> {
    let project = shell.engine().project()?;
    let pcb = project.pcb()?;
    let mut placed = moved.placed(pcb)?;
    for plan in carried.iter().map(|c| c.plan(pcb)) {
        let tracks = plan.modified.into_iter();
        placed.extend(tracks.map(|t| Object::Track(InDocument::new(pcb.uuid, t))));
        let vias = plan.vias.into_iter();
        placed.extend(vias.map(|v| Object::Via(InDocument::new(pcb.uuid, v))));
    }
    let mut project = project.clone();
    let mut tx = project.transaction();
    for object in placed {
        tx.replace(object).ok()?;
    }
    tx.commit().ok()?;
    Some(project)
}

/// Gives the move `m` everything on its board to snap to but what moves with it.
fn retarget(shell: &Shell, m: &mut Move) {
    let Some((project, _)) = board(shell) else {
        return;
    };
    let Some(pcb) = project.pcb() else {
        return;
    };
    let mut moved: Vec<Uuid> = (m.moved(&[], false).carried(project).iter())
        .flat_map(Carried::objects)
        .collect();
    moved.extend(&m.objects);
    m.targets = snap::hotspots::without(snap::hotspots::board(pcb), &moved);
}

/// The `objects` of carried copper that break a rule on `project`, as they are drawn.
fn broken(project: &Project, objects: &[Uuid]) -> Broken {
    let mut out = Broken::default();
    if objects.is_empty() {
        return out;
    }
    let Some((pcb, copper)) = project.pcb().zip(Copper::of(project)) else {
        return out;
    };
    for uuid in place::tracks::broken(pcb, &copper, objects) {
        if let Some(t) = pcb.track(uuid) {
            let points = super::route::curve(std::slice::from_ref(&t.geometry));
            out.tracks.push((points, t.width));
        }
        if let Some(v) = pcb.via(uuid) {
            out.vias.push((v.at, v.diameter.start));
        }
    }
    out
}

/// Draws the board with the move `m` where it now stands, with the live overlap and the
/// Ratsnest of a Footprint move.
fn show(shell: &mut Shell, m: &mut Move) {
    let ops = m.all_ops();
    let moved = m.moved(&ops, false);
    let carried = (shell.engine().project()).map_or_else(Vec::new, |p| moved.carried(p));
    let Some(project) = applied_with(shell, &moved, &carried) else {
        return;
    };
    shell.show_preview(m.document, &project);
    if m.footprints.is_empty() {
        return;
    }
    let copper: Vec<Uuid> = carried.iter().flat_map(Carried::objects).collect();
    m.broken = broken(&project, &copper);
    show_pushed(shell, m);
    let Some(pcb) = project.pcb() else {
        return;
    };
    m.overlaps = place::overlaps(pcb, &m.footprints, Point::default());
    m.height_breaks = height::area_breaks(pcb, &m.footprints);
    let mut shown: Vec<Uuid> = m.overlaps.iter().flat_map(|o| [o.moved, o.other]).collect();
    shown.extend(m.height_breaks.iter().map(|b| b.footprint));
    shown.sort();
    shown.dedup();
    m.overlap_outlines = shown
        .iter()
        .flat_map(|f| place::selection_outlines(pcb, *f))
        .collect();
    ratsnest_in_move(shell, m.document, &project, &m.footprints);
}

/// Draws the Footprints the move `m` pushes translucent at their new place, and their
/// originals dimmed from the board's Scene as the move found it.
fn show_pushed(shell: &mut Shell, m: &Move) {
    if m.push.pushed.is_empty() {
        return;
    }
    let pushed = |object: Uuid| m.push.pushed.iter().any(|p| p.footprint == object);
    let originals: Vec<reda_engine::render::Item> = (m.push.board.iter())
        .flat_map(|scene| scene.items.iter())
        .filter(|item| pushed(item.object))
        .cloned()
        .map(|mut item| {
            item.look.transparency = item.look.transparency.max(ORIGINAL_TRANSPARENCY);
            item
        })
        .collect();
    for tab in shell.views_mut(m.document) {
        let scene = std::sync::Arc::make_mut(&mut tab.scene.scene);
        for item in scene.items.iter_mut().filter(|i| pushed(i.object)) {
            item.look.transparency = item.look.transparency.max(PUSHED_TRANSPARENCY);
        }
        scene.items.extend(originals.iter().cloned());
    }
}

/// The alignment guides of the move `m` held at its current point, from `turned` (the
/// board after its turns) or else the open board. None unless it carries Footprints.
fn guides(shell: &Shell, m: &Move, turned: Option<&Project>) -> Vec<Guide> {
    if m.footprints.is_empty() {
        return Vec::new();
    }
    let Some(pcb) = turned
        .and_then(|p| p.pcb())
        .or_else(|| shell.engine().project().and_then(|p| p.pcb()))
    else {
        return Vec::new();
    };
    let g = place::alignment_guides(pcb, &m.footprints, m.current);
    g.x.into_iter()
        .map(Guide::X)
        .chain(g.y.into_iter().map(Guide::Y))
        .collect()
}

/// During a Footprint move the Ratsnest shows by `pcb.place.ratsnest_mode`: Breaks keeps
/// only the lines with an end on a moved Footprint, Hidden none, and Pad To Pad draws a
/// line from each moved Pad to the nearest Pad on its Net (see [`place::pad_to_pad`]).
fn ratsnest_in_move(shell: &mut Shell, document: Uuid, project: &Project, footprints: &[Uuid]) {
    let mode = shell.preferences().pcb.place.ratsnest_mode;
    let smart = shell.preferences().pcb.ratsnest.smart_track_ends;
    let keep: Vec<(Point, Point)> = match mode {
        RatsnestMode::Breaks => {
            let ends = if smart {
                reda_engine::pcb::RatsnestEnds::SmartTrackEnds
            } else {
                reda_engine::pcb::RatsnestEnds::Pads
            };
            let moved = |item: Item| matches!(item, Item::Pad { footprint, .. } if footprints.contains(&footprint));
            Copper::of(project)
                .map(|c| c.ratsnest_with(ends))
                .unwrap_or_default()
                .into_iter()
                .filter(|l| moved(l.from_item) || moved(l.to_item))
                .map(|l| (l.from, l.to))
                .collect()
        }
        RatsnestMode::Hidden | RatsnestMode::PadToPad => Vec::new(),
    };
    let added: Vec<place::PadLine> = match (mode, project.pcb()) {
        (RatsnestMode::PadToPad, Some(pcb)) => place::pad_to_pad(pcb, footprints),
        _ => Vec::new(),
    };
    let Some(tab) = shell.document_tab_mut(document) else {
        return;
    };
    let scene = std::sync::Arc::make_mut(&mut tab.scene.scene);
    scene.items.retain(|item| {
        item.layer != SceneLayer::Ratsnest
            || matches!(item.primitive, Primitive::Hairline { a, b }
                if keep.contains(&(a, b)) || keep.contains(&(b, a)))
    });
    for line in added {
        scene.items.push(reda_engine::render::Item {
            object: line.net,
            child: None,
            layer: SceneLayer::Ratsnest,
            color: ColorKey::Board(BoardColor::Ratsnest),
            primitive: Primitive::Hairline {
                a: line.from,
                b: line.to,
            },
            look: Default::default(),
        });
    }
}
