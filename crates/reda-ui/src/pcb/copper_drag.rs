//! Dragging routed copper on the board: the
//! gestures of the select Tool over the drag Commands of `reda_pcb`.
//!
//! - Every drag reads the obstacle mode (`pcb.route.obstacle_mode`, shared with routing): in `stop` (and `walkaround`) it stops at
//!   the last clear position; in `push` (and `hug_push`, `auto`, `auto_multilayer`) the
//!   dragged copper pushes other-Net Tracks aside, previewed as in routing, and where a
//!   move finds no legal result the last good position stays on screen.
//! - A plain drag on a segment slides it (`pcb.track.drag`).
//! - A drag that starts on a Track's end moves that end or corner (`pcb.track.drag_end`);
//!   `Space` picks Deform, Scale or Smooth. On an arc it changes its radius.
//! - A drag on a selected segment's midpoint handle, or a `Mod`+Shift press anywhere on a
//!   segment or Arc Track, breaks it there and drags the new vertex (`pcb.track.break`).
//! - A drag on a Via, or on a Free Pad that is not part of a larger selection, keeps
//!   every Track attached (`pcb.copper.drag`).
//! - With several Tracks selected, a slide takes the selected segments parallel to it
//!   along and an end drag the other selected ends ([`several`]).
//! - `Mod`+drag detaches; `pcb.drag.preserve_angle` turns angle keeping off, and
//!   `pcb.drag.keep_coupled`
//!   a pair's partner moving along. While a drag is in flight the keys of the `tool:drag`
//!   context apply: `C` Include Miters, `R` Merge Collinear, `Space` the corner mode,
//!   Shift+R the obstacle mode, `S` the smoothing, `/` the Hugging Style, `Z` Keep Coupled,
//!   and `B` and Shift+B the gaps of a slide of several segments (`pcb.drag.mode`).
//!
//! The preview is drawn from the same plan the Command runs, and nothing commits until
//! release, which runs one Command; in the push modes it is one `batch` of the edits the
//! preview showed, the pushed neighbours included, and so it is with several Tracks.

use std::sync::Arc;

use reda_engine::command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Preset, Registry, Unavailable,
};
use reda_engine::model::geom::{Nm, Point};
use reda_engine::model::{InDocument, Object, PcbDocument, Scope, TrackGeometry, Uuid};
use reda_engine::pcb::drag::{self, Corner, Obstacles, Plan, TrackEnd};
use reda_engine::pcb::route::{self, FellBack, Hugging, ObstacleMode, Pushed};
use reda_engine::pcb::{Copper, Item};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::route::PreviewStroke;
use crate::shell::{Shell, ToolPreview};
use crate::snap::{self, Target};
use several::Also;

mod several;

/// What part of the copper the press took hold of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    /// The middle of a segment: slides it.
    Slide,
    /// One end of a segment: moves that end, or the corner it shares.
    End(TrackEnd),
    /// A new vertex at this point on the segment.
    Break(Point),
    /// A Via or Free Pad, with its Tracks.
    Object,
}

/// A copper drag in flight.
#[derive(Debug)]
pub struct CopperDrag {
    pub document: Uuid,
    /// The Track segment, Via or Free Pad grabbed.
    pub target: Uuid,
    pub grab: Grab,
    /// What moves with it from the selection.
    also: Also,
    /// How much the gaps between the segments of a slide of several change, as the keys
    /// asked, and as it is at `by`: 0 where the changed gaps fit nowhere on the way.
    gap: Nm,
    kept_gap: Nm,
    /// The press.
    press: Point,
    /// The point that snaps: the end, new vertex or object; for a slide the press on the
    /// grid.
    anchor: Point,
    pub detach: bool,
    pub preserve_angle: bool,
    pub miter: bool,
    pub merge_collinear: bool,
    /// Keep Coupled, as `pcb.drag.keep_coupled` holds it now: always off for a vertex or
    /// end drag, which moves one Track only.
    pub keep_coupled: bool,
    pub corner: Corner,
    /// How the corners of slid Tracks are made, as `pcb.route.hugging_style` holds it now.
    hugging: Hugging,
    /// The unit normal of a straight slid segment.
    normal: Option<(f64, f64)>,
    /// How far the pointer asks the copper to move: snapped, and across a slid segment.
    want: Point,
    /// How far the copper moves now: `want`, or short of it where the obstacle mode
    /// stopped it, or the last good position where a push found no legal result.
    pub by: Point,
    /// The neighbours a push moved, each in its new shape, at `by`.
    pushed: Vec<Pushed>,
    /// Set while a push finds no legal result at `want` and the drag stays at `by`.
    fell_back: Option<FellBack>,
    /// The drag at `by` as the last push that worked left it, its copper smoothed.
    smoothed: Option<Plan>,
    /// What the moving point can snap to.
    targets: Vec<Target>,
    copper: Arc<Copper>,
    /// Where the copper taken hold of was, by object, and the undo states of the board that
    /// says so: an edit made elsewhere in mid-drag moves them on ([`CopperDrag::sync`]).
    held_at: Vec<(Uuid, Option<Place>)>,
    board_seen: Vec<(Scope, u64)>,
    /// The Net of the copper dragged, which the length gauge follows.
    net: Option<Uuid>,
    /// The length gauge of the board as the drag leaves it now.
    gauge: Option<Box<reda_engine::pcb::length::gauge::Gauge>>,
}

/// Where an object of copper is on the board: a Track's centreline, or a Via's or Free
/// Pad's point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Track(TrackGeometry),
    At(Point),
}

impl Place {
    fn of(pcb: &PcbDocument, object: Uuid) -> Option<Place> {
        (pcb.track(object).map(|t| Place::Track(t.geometry)))
            .or_else(|| pcb.via(object).map(|v| Place::At(v.at)))
            .or_else(|| pcb.free_pad(object).map(|p| Place::At(p.at)))
    }
}

/// The gesture a press at `at` on `hit` (with `modifiers`) starts, if it is copper the
/// drag gestures handle. A Free Pad in a larger selection moves with it instead.
pub fn grab_at(
    shell: &Shell,
    pcb: &PcbDocument,
    hit: Uuid,
    at: Point,
    modifiers: egui::Modifiers,
    tolerance: Nm,
) -> Option<Grab> {
    if pcb.via(hit).is_some() {
        return Some(Grab::Object);
    }
    if pcb.free_pad(hit).is_some() {
        let selection = &shell.selection().objects;
        let alone = !selection.contains(&hit) || selection.len() == 1;
        return alone.then_some(Grab::Object);
    }
    let track = pcb.track(hit)?;
    let (from, to) = track.geometry.ends();
    let straight = matches!(track.geometry, TrackGeometry::Line { .. });
    if modifiers.command && modifiers.shift {
        return Some(Grab::Break(match track.geometry.arc() {
            Some(arc) => on_arc(&arc, at),
            None => on_segment(from, to, at),
        }));
    }
    let near = |p: Point| distance(p, at) <= tolerance.0 as f64;
    if straight && shell.selection().objects.contains(&hit) && near(midpoint(from, to)) {
        return Some(Grab::Break(midpoint(from, to)));
    }
    if near(from) {
        return Some(Grab::End(TrackEnd::From));
    }
    if near(to) {
        return Some(Grab::End(TrackEnd::To));
    }
    Some(Grab::Slide)
}

/// The T-junction within `tolerance` of `at` on the Track `hit`, which runs on past it: the
/// branch ending there and which end, so a press on the junction drags the joint whichever
/// Track is on top.
pub fn junction_at(
    shell: &Shell,
    pcb: &PcbDocument,
    hit: Uuid,
    at: Point,
    tolerance: Nm,
) -> Option<(Uuid, TrackEnd)> {
    let copper = Copper::of(shell.engine().project()?)?;
    let near = |p: Point| distance(p, at) <= tolerance.0 as f64;
    drag::branches_on(pcb, &copper, hit)
        .into_iter()
        .filter(|(_, _, p)| near(*p))
        .min_by(|a, b| distance(a.2, at).total_cmp(&distance(b.2, at)))
        .map(|(track, end, _)| (track, end))
}

/// The point on the segment `a`–`b` nearest `p`.
pub fn on_segment(a: Point, b: Point, p: Point) -> Point {
    let (ux, uy) = ((b.x.0 - a.x.0) as f64, (b.y.0 - a.y.0) as f64);
    let len2 = ux * ux + uy * uy;
    if len2 == 0.0 {
        return a;
    }
    let s = (((p.x.0 - a.x.0) as f64 * ux + (p.y.0 - a.y.0) as f64 * uy) / len2).clamp(0.0, 1.0);
    Point::new(
        Nm(a.x.0 + (ux * s).round() as i64),
        Nm(a.y.0 + (uy * s).round() as i64),
    )
}

/// The point on `arc` nearest `p`, rounded to the grid of nanometres.
fn on_arc(arc: &reda_engine::model::geom::grown::ArcCore, p: Point) -> Point {
    let (t, _) = arc.nearest([p.x.0 as f64, p.y.0 as f64]);
    let q = arc.at(t);
    Point::new(Nm(q[0].round() as i64), Nm(q[1].round() as i64))
}

fn midpoint(a: Point, b: Point) -> Point {
    Point::new(Nm((a.x.0 + b.x.0) / 2), Nm((a.y.0 + b.y.0) / 2))
}

fn distance(a: Point, b: Point) -> f64 {
    ((a.x.0 - b.x.0) as f64).hypot((a.y.0 - b.y.0) as f64)
}

impl CopperDrag {
    /// Starts the drag `grab` of `target` pressed at `at` (`detach` for `Mod`), selecting
    /// the target, then follows the pointer to `to`.
    pub fn start(
        shell: &mut Shell,
        document: Uuid,
        target: Uuid,
        grab: Grab,
        at: Point,
        detach: bool,
    ) -> Option<CopperDrag> {
        let project = shell.engine().project()?;
        let pcb = project.pcb()?;
        let copper = Copper::of_with_fonts(project, shell.engine().fonts())?;
        let (anchor, normal) = match grab {
            Grab::Slide => {
                let geometry = pcb.track(target)?.geometry;
                let normal = match geometry {
                    TrackGeometry::Line { from, to } => {
                        let (dx, dy) = ((to.x.0 - from.x.0) as f64, (to.y.0 - from.y.0) as f64);
                        let len = dx.hypot(dy);
                        (len > 0.0).then(|| (-dy / len, dx / len))
                    }
                    TrackGeometry::Arc { .. } => None,
                };
                (super::tool::board_to_grid(shell, at), normal)
            }
            Grab::End(end) => {
                let (from, to) = pcb.track(target)?.geometry.ends();
                (if end == TrackEnd::From { from } else { to }, None)
            }
            Grab::Break(vertex) => (vertex, None),
            Grab::Object => (
                pcb.via(target)
                    .map(|v| v.at)
                    .or_else(|| pcb.free_pad(target).map(|p| p.at))?,
                None,
            ),
        };
        let net = pcb
            .track(target)
            .and_then(|t| t.net)
            .or_else(|| pcb.via(target).and_then(|v| v.net));
        let gauge = net
            .and_then(|n| super::gauge::of_board(project, shell.engine().fonts(), n).map(Box::new));
        let (also, stayed) = Also::of(shell, pcb, target, grab, anchor);
        let moving: Vec<Uuid> = std::iter::once(target)
            .chain(also.tracks())
            .flat_map(|t| std::iter::once(t).chain(attached(pcb, &copper, t, grab)))
            .collect();
        let targets = snap::hotspots::without(super::tool::board_hotspots(shell).to_vec(), &moving);
        let held_at = (std::iter::once(target).chain(also.tracks()))
            .map(|o| (o, Place::of(pcb, o)))
            .collect();
        if also.is_none() && shell.selection().objects != [target] {
            let (id, params) =
                crate::selection::picking::set_command(&crate::selection::Selection {
                    objects: vec![target],
                    ..Default::default()
                });
            let _ = shell.run_reporting(&id, params);
        }
        let dragged = std::iter::once(target).chain(also.tracks());
        shell.begin_tool(ToolPreview::new(crate::tr!("tool-drag-track"), dragged));
        if stayed > 0 {
            shell.set_note(crate::tr!("drag-stay-put", count = stayed));
        }
        Some(CopperDrag {
            document,
            target,
            grab,
            also,
            gap: Nm::ZERO,
            kept_gap: Nm::ZERO,
            press: at,
            anchor,
            detach,
            preserve_angle: shell.preferences().pcb.drag.preserve_angle,
            miter: true,
            merge_collinear: true,
            keep_coupled: keeps_coupled(shell, grab),
            corner: Corner::default(),
            hugging: shell
                .preferences()
                .pcb
                .route
                .settings()
                .drag()
                .smoothing
                .hugging,
            normal,
            want: Point::default(),
            by: Point::default(),
            pushed: Vec::new(),
            fell_back: None,
            smoothed: None,
            targets,
            copper,
            held_at,
            board_seen: shell.engine().history().states(),
            net,
            gauge,
        })
    }

    /// Works the drag again where the pointer is held (`to`, if known) after the board
    /// changed by an edit, undo or redo made elsewhere (an agent, Board Setup, the Edit
    /// menu). `false` where that took or moved the copper held: there is nothing left to
    /// drag.
    pub fn sync(&mut self, shell: &mut Shell, to: Option<Point>) -> bool {
        let states = shell.engine().history().states();
        if states == self.board_seen {
            return true;
        }
        self.board_seen = states;
        let Some(project) = shell.engine().project() else {
            return false;
        };
        let (Some(pcb), Some(copper)) = (
            project.pcb(),
            Copper::of_with_fonts(project, shell.engine().fonts()),
        ) else {
            return false;
        };
        if (self.held_at.iter()).any(|(o, at)| Place::of(pcb, *o) != *at) {
            return false;
        }
        self.copper = copper;
        // A push of the board as it was says nothing of the board as it is.
        self.pushed.clear();
        self.smoothed = None;
        self.by = Point::default();
        self.kept_gap = Nm::ZERO;
        self.refresh(shell, to);
        true
    }

    /// Follows the pointer at `to`, redrawing the preview when the drag changed.
    pub fn follow(&mut self, shell: &mut Shell, to: Point) {
        let want = self.wanted(shell, to);
        if want != self.want {
            self.want = want;
            self.settle(shell);
            self.show(shell);
        }
    }

    /// Where the copper goes for the pointer's `want` in the obstacle mode: no further
    /// than the last clear position in `stop`; pushing in `push`, or staying at the last
    /// good position where the push finds no legal result; through in `ignore`.
    fn settle(&mut self, shell: &Shell) {
        self.keep_coupled = keeps_coupled(shell, self.grab);
        let want = self.want;
        let obstacles = self.obstacles(shell);
        self.hugging = obstacles.smoothing.hugging;
        let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
            self.by = want;
            return;
        };
        if matches!(self.also, Also::Slide(_)) {
            if let Some(now) = self.settle_several(pcb, obstacles, self.hint(shell)) {
                (self.by, self.kept_gap) = (now.by, now.gap);
                self.pushed = now.pushed;
                self.smoothed = now.smoothed;
                self.fell_back = None;
            } else {
                // A push with no legal result: the last good position stays.
                self.fell_back = Some(several::blocked());
            }
            return;
        }
        match obstacles.mode() {
            ObstacleMode::Stop => {
                self.by = drag::last_clear(pcb, &self.copper, want, |b| self.plan(pcb, b).ok());
                self.pushed.clear();
                self.fell_back = None;
                self.smoothed = None;
            }
            ObstacleMode::Push if want == Point::default() => {
                self.by = want;
                self.pushed.clear();
                self.fell_back = None;
                self.smoothed = None;
            }
            ObstacleMode::Push => {
                let Ok(plan) = self.plan(pcb, want) else {
                    return;
                };
                let held = self.held().points(&plan);
                let push = route::push_drag(
                    &self.copper,
                    pcb,
                    &plan,
                    &held,
                    obstacles.smoothing,
                    self.hint(shell),
                );
                match push.pushed {
                    Ok(pushed) => {
                        self.by = want;
                        self.pushed = pushed;
                        self.fell_back = None;
                        self.smoothed = Some(push.plan);
                    }
                    Err(reason) => {
                        self.fell_back = Some(FellBack {
                            to: ObstacleMode::Stop,
                            reason,
                        });
                    }
                }
            }
            _ => {
                self.by = want;
                self.pushed.clear();
                self.fell_back = None;
                self.smoothed = None;
            }
        }
    }

    /// What the pointer holds, which smoothing leaves where the pointer put it.
    fn held(&self) -> drag::Held {
        match self.grab {
            Grab::Slide | Grab::Break(_) => drag::Held::Track(self.target),
            Grab::End(_) | Grab::Object => drag::Held::Point(self.anchor),
        }
    }

    /// The drag at `by` as it would commit: the last push's smoothed plan, else the plan.
    fn current(&self, pcb: &PcbDocument) -> Option<Plan> {
        match &self.smoothed {
            Some(plan) => Some(plan.clone()),
            None => self.plan(pcb, self.by).ok(),
        }
    }

    /// The neighbours the drag pushes at its position now, each in its new shape.
    pub fn pushed(&self) -> &[Pushed] {
        &self.pushed
    }

    /// Set while a push finds no legal result where the pointer is, and the drag stays at
    /// its last good position: why.
    pub fn fell_back(&self) -> Option<FellBack> {
        self.fell_back
    }

    /// Where the pointer at `to` takes the copper: snapped, and across a slid segment.
    fn wanted(&self, shell: &Shell, to: Point) -> Point {
        let raw = to - self.press;
        match self.grab {
            Grab::Slide => {
                let raw = super::tool::board_to_grid(shell, to) - self.anchor;
                match (self.detach || !self.preserve_angle, self.normal) {
                    (false, Some((nx, ny))) => {
                        let along = raw.x.0 as f64 * nx + raw.y.0 as f64 * ny;
                        Point::new(
                            Nm((along * nx).round() as i64),
                            Nm((along * ny).round() as i64),
                        )
                    }
                    _ => raw,
                }
            }
            _ => super::tool::snap_board(shell, self.anchor + raw, &self.targets).at - self.anchor,
        }
    }

    /// The obstacle mode and smoothing, as the Preferences hold them now.
    fn obstacles(&self, shell: &Shell) -> Obstacles {
        shell.preferences().pcb.route.settings().drag()
    }

    /// The last result, for a push to keep each neighbour on the side it was on, with
    /// `pcb.route.follow_previous` on. Without it every move is worked from scratch, so
    /// where the drag ends never depends on the pointer's way there.
    fn hint(&self, shell: &Shell) -> &[Pushed] {
        if shell.preferences().pcb.route.follow_previous {
            &self.pushed
        } else {
            &[]
        }
    }

    fn options(&self) -> drag::Options {
        drag::Options {
            detach: self.detach,
            preserve_angle: self.preserve_angle,
            miter: self.miter,
            merge_collinear: self.merge_collinear,
            keep_coupled: self.keep_coupled,
            hugging: self.hugging,
        }
    }

    /// The plan for moving by `by`, with placeholder UUIDs for new segments.
    fn plan(&self, pcb: &PcbDocument, by: Point) -> Result<Plan, String> {
        let mut n = 0u128;
        let new_id = || {
            n += 1;
            Uuid::v4_from_bits(u128::MAX - n)
        };
        let options = self.options();
        match &self.also {
            Also::None => {}
            Also::Slide(_) => return self.plan_several(pcb, by, self.kept_gap),
            Also::Ends(ends) => {
                let copper = &self.copper;
                return drag::several::ends(pcb, copper, ends, by, self.corner, options, new_id);
            }
        }
        match self.grab {
            Grab::Slide => drag::segment(pcb, &self.copper, self.target, by, options, new_id),
            Grab::End(end) => drag::end(
                pcb,
                &self.copper,
                self.target,
                end,
                by,
                self.corner,
                options,
                new_id,
            ),
            Grab::Break(at) => drag::split(pcb, &self.copper, self.target, at, by, options, new_id),
            Grab::Object => drag::object(pcb, &self.copper, self.target, by, options, new_id),
        }
    }

    /// The length gauge of the board as the drag leaves it, where a `length` record or a
    /// Matched Group covers the dragged copper's Net.
    pub fn gauge(&self) -> Option<&reda_engine::pcb::length::gauge::Gauge> {
        self.gauge.as_deref()
    }

    /// Draws the board as the drag would leave it, and measures it for the gauge.
    fn show(&mut self, shell: &mut Shell) {
        if !self.moved() && !matches!(self.grab, Grab::Break(_)) {
            if let (Some(project), Some(net)) = (shell.engine().project(), self.net) {
                self.gauge =
                    super::gauge::of_board(project, shell.engine().fonts(), net).map(Box::new);
            }
            shell.redraw(self.document);
            return;
        }
        let Some(project) = shell.engine().project() else {
            return;
        };
        let Some(pcb) = project.pcb() else {
            return;
        };
        let Some(plan) = self.current(pcb) else {
            return;
        };
        let mut project = project.clone();
        let document = self.document;
        let mut tx = project.transaction();
        let objects = plan
            .modified
            .into_iter()
            .map(|t| (false, Object::Track(InDocument::new(document, t))))
            .chain(
                plan.created
                    .into_iter()
                    .map(|t| (true, Object::Track(InDocument::new(document, t)))),
            )
            .chain(
                plan.vias
                    .into_iter()
                    .map(|v| (false, Object::Via(InDocument::new(document, v)))),
            )
            .chain(
                plan.free_pads
                    .into_iter()
                    .map(|p| (false, Object::FreePad(InDocument::new(document, p)))),
            );
        for (new, object) in objects {
            let done = if new {
                tx.insert(object)
            } else {
                tx.replace(object)
            };
            if done.is_err() {
                return;
            }
        }
        for uuid in plan.deleted {
            if tx.remove(uuid).is_err() {
                return;
            }
        }
        if tx.commit().is_err() {
            return;
        }
        if let Some(net) = self.net {
            self.gauge =
                super::gauge::of_board(&project, shell.engine().fonts(), net).map(Box::new);
        }
        shell.show_preview(document, &project);
    }

    /// A key while dragging: flips Include Miters, Merge Collinear or the corner mode and
    /// redraws. (The obstacle mode and smoothing are Preferences the Shell sets.)
    pub fn change_mode(&mut self, shell: &mut Shell, mode: DragMode) {
        match mode {
            DragMode::Miter => self.miter = !self.miter,
            DragMode::MergeCollinear => self.merge_collinear = !self.merge_collinear,
            DragMode::Corner => {
                self.corner = self.corner.next();
            }
            DragMode::ObstacleMode
            | DragMode::Smoothing
            | DragMode::ShowGauge
            | DragMode::KeepCoupled
            | DragMode::HuggingStyle => {}
            DragMode::GapClose => return self.step_gap(shell, -1),
            DragMode::GapOpen => return self.step_gap(shell, 1),
        }
        self.settle(shell);
        self.show(shell);
    }

    /// Works the drag again at the pointer `to` (where it is held, if known) after a
    /// Preference it reads changed, and redraws.
    pub fn refresh(&mut self, shell: &mut Shell, to: Option<Point>) {
        if let Some(to) = to {
            self.want = self.wanted(shell, to);
        }
        self.settle(shell);
        self.show(shell);
    }

    /// The one Command the drag runs on release; `None` when it went nowhere. A drag that
    /// pushed neighbours runs one `batch`: the dragged copper's `pcb.track.set`, `.add`
    /// and `.delete`, `pcb.via.set` and `pcb.move` (a Free Pad), then the pushed
    /// neighbours' Track edits, exactly as previewed, and so does a drag of several Tracks.
    /// Any other that pushed nothing runs its
    /// drag Command with the obstacle mode, and in `push` the smoothing too, which gives
    /// the same.
    pub fn command(&self, shell: &Shell) -> Option<(&'static str, Value)> {
        let moved = self.moved();
        if moved && (!self.pushed.is_empty() || !self.also.is_none()) {
            let pcb = shell.engine().project()?.pcb()?;
            let plan = self.current(pcb)?;
            let mut commands = drag::commit(pcb, &plan);
            commands.extend(route::commit_pushed(&self.pushed));
            return Some(("batch", json!({ "commands": commands })));
        }
        let (id, target) = match self.grab {
            Grab::Slide if moved => ("pcb.track.drag", json!({ "track": self.target })),
            Grab::End(end) if moved => (
                "pcb.track.drag_end",
                json!({"track": self.target, "end": end, "corner": self.corner}),
            ),
            Grab::Object if moved => ("pcb.copper.drag", json!({ "object": self.target })),
            Grab::Break(at) => (
                "pcb.track.break",
                json!({"track": self.target, "at": {"x": at.x, "y": at.y}}),
            ),
            _ => return None,
        };
        let params = drag_params(id, target, self.by, self.options(), self.obstacles(shell));
        Some((id, params))
    }
}

/// The params of the drag Command `id` that drags `target` (what it takes hold of) by `by`:
/// each option and each routing setting the Command has, so a mouse drag and an arrow-key
/// nudge of the same copper give the same.
pub(crate) fn drag_params(
    id: &str,
    target: Value,
    by: Point,
    options: drag::Options,
    obstacles: Obstacles,
) -> Value {
    let drag::Options {
        detach,
        preserve_angle,
        miter,
        merge_collinear,
        keep_coupled,
        hugging,
    } = options;
    let mut params = target;
    params["merge_collinear"] = json!(merge_collinear);
    let breaks = id == "pcb.track.break";
    if !breaks {
        params["detach"] = json!(detach);
        params["preserve_angle"] = json!(preserve_angle);
        params["miter"] = json!(miter);
    }
    // A vertex or end drag moves one Track only.
    if matches!(id, "pcb.track.drag" | "pcb.copper.drag") {
        params["keep_coupled"] = json!(keep_coupled);
    }
    if breaks && by == Point::default() {
        return params;
    }
    params["by"] = json!({"x": by.x, "y": by.y});
    params["obstacle_mode"] = json!(obstacles.obstacle_mode);
    if obstacles.mode() == ObstacleMode::Push {
        let route::SmoothingOptions {
            route,
            neighbours,
            pad_entry_stability,
            push_vias,
            hugging: _,
        } = obstacles.smoothing;
        params["smoothing"] = json!(route);
        params["smoothing_neighbours"] = json!(neighbours);
        params["pad_entry_stability"] = json!(pad_entry_stability);
        params["push_vias"] = json!(push_vias);
    }
    params["hugging_style"] = json!(hugging.style);
    params["min_arc_ratio"] = json!(hugging.min_arc_ratio);
    params["arc_radius"] = json!(hugging.arc_radius.0);
    params
}

/// The Tracks a drag of `target` carries along, whose Hotspots can't be snap targets.
fn attached(pcb: &PcbDocument, copper: &Copper, target: Uuid, grab: Grab) -> Vec<Uuid> {
    let item = match grab {
        Grab::Object if pcb.via(target).is_some() => Item::Via { uuid: target },
        Grab::Object => Item::FreePad { uuid: target },
        _ => Item::Track { uuid: target },
    };
    copper
        .contacts(item)
        .filter(|i| matches!(i, Item::Track { .. } | Item::Via { .. }))
        .map(|i| i.object())
        .collect()
}

/// A key in flight: the drag option it flips.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DragMode {
    /// Include Miters (`C`).
    Miter,
    /// Merge Collinear (`R`).
    MergeCollinear,
    /// Deform, Scale or Smooth for a corner (`Space`).
    Corner,
    /// The obstacle mode shared with routing (Shift+R), kept in `pcb.route.obstacle_mode`.
    ObstacleMode,
    /// The smoothing shared with routing (`S`), kept in `pcb.route.smoothing`.
    Smoothing,
    /// The length gauge and its cursor tag (Shift+M), kept in `pcb.route.show_gauge`.
    ShowGauge,
    /// Keep Coupled (`Z`), kept in `pcb.drag.keep_coupled`.
    KeepCoupled,
    /// How slid and pushed Tracks corner (`/`), kept in `pcb.route.hugging_style`.
    HuggingStyle,
    /// The gaps between the segments of a slide of several, a grid step closer (`B`).
    GapClose,
    /// A grid step wider (Shift+B).
    GapOpen,
}

impl DragMode {
    const ALL: [DragMode; 10] = [
        DragMode::Miter,
        DragMode::MergeCollinear,
        DragMode::Corner,
        DragMode::ObstacleMode,
        DragMode::Smoothing,
        DragMode::ShowGauge,
        DragMode::KeepCoupled,
        DragMode::HuggingStyle,
        DragMode::GapClose,
        DragMode::GapOpen,
    ];

    fn preset(self) -> (&'static str, &'static str, &'static str) {
        match self {
            DragMode::Miter => ("miter", "Toggle Include Miters", "drag"),
            DragMode::MergeCollinear => ("merge_collinear", "Toggle Merge Collinear", "drag"),
            DragMode::Corner => ("corner", "Deform, Scale or Smooth Corner", "drag"),
            DragMode::ObstacleMode => {
                ("obstacle_mode", "Next Obstacle Mode", "route_obstacle_stop")
            }
            DragMode::Smoothing => ("smoothing", "Next Smoothing", "route_smoothing_strong"),
            DragMode::ShowGauge => ("show_gauge", "Toggle Length Gauge", "measure"),
            DragMode::KeepCoupled => ("keep_coupled", "Toggle Keep Coupled", "drag"),
            DragMode::HuggingStyle => ("hugging_style", "Next Hugging Style", "drag"),
            DragMode::GapClose => ("gap_close", "Close Track Gaps", "drag"),
            DragMode::GapOpen => ("gap_open", "Open Track Gaps", "drag"),
        }
    }
}

/// Keep Coupled for a drag of `grab`: `pcb.drag.keep_coupled` for a slide or a Via, off
/// for a vertex or end drag, which moves one Track only.
fn keeps_coupled(shell: &Shell, grab: Grab) -> bool {
    matches!(grab, Grab::Slide | Grab::Object) && shell.preferences().pcb.drag.keep_coupled
}

/// Whether a copper drag is in flight: the Tool keeps it current for `pcb.drag.mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragFlight(pub bool);

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DragModeParams {
    pub mode: DragMode,
}

/// What was asked for.
#[derive(Serialize, JsonSchema)]
pub struct DragModeAsked {
    pub mode: DragMode,
}

struct DragModeCommand;

impl Command for DragModeCommand {
    const META: Meta = Meta {
        id: "pcb.drag.mode",
        title: "Drag Mode",
        description: "While dragging copper: toggles Include Miters or Merge Collinear, \
                      picks Deform, Scale or Smooth for a corner, steps the obstacle mode or \
                      the smoothing shared with routing (kept in \
                      `pcb.route.obstacle_mode` and `pcb.route.smoothing`), shows \
                      and hides the length gauge (`pcb.route.show_gauge`), toggles \
                      Keep Coupled (`pcb.drag.keep_coupled`), steps the Hugging Style \
                      (`pcb.route.hugging_style`), or closes and opens the gaps between \
                      several slid segments by a grid step.",
        category: "tool",
        icon: "drag",
        kind: Kind::View,
    };
    type Params = DragModeParams;
    type Output = DragModeAsked;

    fn presets(&self) -> Vec<Preset> {
        DragMode::ALL
            .iter()
            .map(|m| {
                let (name, title, icon) = m.preset();
                Preset::new(name, title, icon, json!({ "mode": name }))
            })
            .collect()
    }

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        match cx.project {
            Some(p) if p.pcb().is_some() => Ok(()),
            _ => Err(Unavailable {
                reason: "no PCB is open".into(),
            }),
        }
    }

    fn run(&self, cx: &mut Context<'_>, p: DragModeParams) -> Result<DragModeAsked, CommandError> {
        if !cx.view::<DragFlight>()?.0 {
            return Err(CommandError::rejected("only while dragging copper"));
        }
        Ok(DragModeAsked { mode: p.mode })
    }
}

/// Adds `pcb.drag.mode` to `registry`.
pub fn register_all(registry: &mut Registry) {
    registry.add(DragModeCommand);
}

/// Draws the midpoint handle of each selected straight Track segment, which a drag
/// breaks the segment at.
pub fn draw(ui: &egui::Ui, shell: &Shell, input: &crate::canvas::CanvasInputs) {
    if shell.tool() != crate::tools::Tool::Select {
        return;
    }
    let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
        return;
    };
    let painter = ui.painter_at(input.rect);
    let crate::theme::CanvasInks {
        accent,
        refused,
        background,
    } = crate::theme::canvas_inks(ui);
    if let Some(d) = shell.pcb_tool().copper_drag() {
        let screen = |p: Point| input.screen_point((p.x.0 as f64, p.y.0 as f64));
        for stroke in strokes(d, pcb) {
            let color = stroke.look.color(accent, refused, background);
            let width = (stroke.width.0 as f64 / input.camera.nm_per_point).max(1.0) as f32;
            for pair in stroke.points.windows(2) {
                if pair[0] == pair[1] {
                    painter.circle_filled(screen(pair[0]), width / 2.0, color);
                    continue;
                }
                painter.line_segment(
                    [screen(pair[0]), screen(pair[1])],
                    egui::Stroke::new(width, color),
                );
            }
        }
        return;
    }
    for track in handles(shell, pcb) {
        let pos = input.screen_point((track.x.0 as f64, track.y.0 as f64));
        painter.circle(pos, 3.5, background, egui::Stroke::new(1.5, accent));
    }
}

/// What the canvas draws over the board for a drag in flight, as routing draws a push:
/// each pushed neighbour where the
/// board has it, dimmed, then at its new place, translucent.
pub fn strokes(drag: &CopperDrag, pcb: &PcbDocument) -> Vec<PreviewStroke> {
    super::route::PreviewCommon {
        pushed_from: &super::route::pushed_from(pcb, &drag.pushed),
        pushed: &drag.pushed,
        removes: None,
        blocked: &[],
        status: route::Status::Clear,
    }
    .under()
}

/// Where the midpoint handles are: one per selected straight Track segment.
pub fn handles(shell: &Shell, pcb: &PcbDocument) -> Vec<Point> {
    shell
        .selection()
        .objects
        .iter()
        .filter_map(|o| pcb.track(*o))
        .filter_map(|t| match t.geometry {
            TrackGeometry::Line { from, to } => Some(midpoint(from, to)),
            TrackGeometry::Arc { .. } => None,
        })
        .collect()
}
