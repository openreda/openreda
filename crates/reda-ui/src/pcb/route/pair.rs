//! The Differential Pair Tool (P) on the Router:
//! both Tracks of a pair at once, from [`route::pair`] in `reda-pcb`.
//!
//! - **A click on either Net** of a pair starts both Tracks, on the start and its partner
//!   ([`pair::start_at`]); a Net in no pair, free space or no partner end is refused with a
//!   status note and nothing runs.
//! - **Each move** proposes again ([`pair::propose`]): the Lead-ins follow the cursor until
//!   the first click places them, then the coupled run goes on from its end. The preview
//!   draws as the Track Tool's does, per Net.
//! - **Ending:** reaching a target pair ends the route; Enter, a second click on the last
//!   corner, Esc or a right-click end it level. It commits as one `batch`
//!   ([`pair::commit`]). Backspace takes back the last click.
//! - **Width and gap** ([`pair::sized`]): `3` and `Shift+6` step `pcb.route.pair_width_mode`
//!   and `pcb.route.pair_gap_mode`; a typed width or gap is clipped to the pair's rule
//!   with a status note and is what `user` means for the session; a start on an existing
//!   pair picks up its width and gap there (`pcb.route.pickup_width`). Each check resolves
//!   both again for the route's Layer, and a change lays the pair in flight again
//!   ([`pair::resize`]). No Net routing memory is read. `L` before the first click moves
//!   the start to another Layer of the same Pads or Vias.
//! - **The readout** ([`PairReadout`]): the pair's running uncoupled length and skew, measured
//!   with the gauge on the board as the next click would leave it. Over a limit is only
//!   shown; the route is never refused for it.
//! - It reads the shared routing Preferences, and like the Track Tool records what it saw,
//!   so [`Router::sync`] proposes again when they or the board change.

use reda_engine::model::Measurement;
use reda_engine::model::geom::{Nm, Point};
use reda_engine::model::{LayerKind, Side, Uuid};
use reda_engine::pcb::diff_pair::list::PairRow;
use reda_engine::pcb::route::Status;
use reda_engine::pcb::route::pair::{
    self, ChangeRefused, PairChange, PairProposed, PairRoute, PairSettings, PairSizing, Refusal,
};
use reda_engine::pcb::route::{RouteVia, WidthChoice, WidthMode, WidthSource};
use reda_engine::pcb::rules::SizeRange;
use serde_json::json;

use super::{Chooser, Router, board, fallback_note, note_text};
use crate::pcb::route_commands::ChooserKind;
use crate::shell::{Shell, ToolPreview};
use crate::snap::Snapped;
use crate::tr;

/// A pair route in flight.
#[derive(Clone, Debug)]
pub(super) struct PairRun {
    route: PairRoute,
    /// The route before each click, for Backspace.
    marks: Vec<PairRoute>,
    /// What the preview depends on: the start copper, the stackup and the Layers.
    objects: Vec<Uuid>,
    /// The width and the gap a start on an existing pair picked up, until `3`, `Shift+6`,
    /// a typed value, a Layer change or a mode set anywhere else replaces it.
    picked: (Option<Nm>, Option<Nm>),
    /// The width and gap modes when they were picked up: a change of either (Properties,
    /// the Settings window, an agent) drops that pickup, as `3` and `Shift+6` do.
    picked_under: (WidthMode, WidthMode),
}

/// The pair's width or its gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dimension {
    Width,
    Gap,
}

impl Dimension {
    /// The Preference that keeps its mode.
    fn key(self) -> &'static str {
        match self {
            Dimension::Width => "pcb.route.pair_width_mode",
            Dimension::Gap => "pcb.route.pair_gap_mode",
        }
    }
}

/// The pair width and gap last typed or chosen: what `user` means.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Typed {
    pub width: Option<Nm>,
    pub gap: Option<Nm>,
}

impl Typed {
    fn of(&self, d: Dimension) -> Option<Nm> {
        match d {
            Dimension::Width => self.width,
            Dimension::Gap => self.gap,
        }
    }
}

/// The pair's running figures on the Routing Bar: its uncoupled length and skew as the
/// next click would leave the board, each with its `diff_pair` limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairReadout {
    /// The longer of the two Nets' uncoupled lengths, as `diff_pair_uncoupled` judges it.
    pub uncoupled: Nm,
    pub uncoupled_max: Option<Nm>,
    /// The skew: nm, or fs where the limit is a time; `None` where a Net has no figure.
    pub skew: Option<i64>,
    pub skew_max: Option<i64>,
    /// The skew and its limit are times.
    pub skew_time: bool,
}

impl PairReadout {
    /// The figures of `row`, as `pcb.diff_pair.list` gives them.
    pub fn of(row: &PairRow) -> PairReadout {
        let skew = row.skew.value.and_then(|m| match m {
            Measurement::Length(n) => Some(n.0),
            Measurement::Delay(fs) => Some(fs),
            _ => None,
        });
        let max = row.skew.max.as_ref().map(|m| m.value);
        PairReadout {
            uncoupled: row.uncoupled.value,
            uncoupled_max: row.uncoupled.max.as_ref().map(|m| m.value),
            skew,
            skew_max: max.and_then(|m| m.length().map(|n| n.0).or(m.time_fs())),
            skew_time: max.is_some_and(|m| m.is_time())
                || matches!(row.skew.value, Some(Measurement::Delay(_))),
        }
    }

    pub fn uncoupled_over(&self) -> bool {
        self.uncoupled_max.is_some_and(|m| self.uncoupled > m)
    }

    pub fn skew_over(&self) -> bool {
        matches!((self.skew, self.skew_max), (Some(v), Some(m)) if v > m)
    }
}

/// The pair route in flight, as the canvas draws it and tests read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairPreview {
    pub pair: Uuid,
    /// Positive first.
    pub nets: [Uuid; 2],
    pub layer: Uuid,
    /// The one width both Tracks have.
    pub width: Nm,
    pub gap: Nm,
    /// Each Net's Track as placed (its Lead-in and run), positive first.
    pub placed: [Vec<Point>; 2],
    /// Each Net's copper on the Layers the route has left at its Layer changes, each
    /// piece with its Layer and width, positive first.
    pub earlier: [Vec<(Uuid, Nm, Vec<Point>)>; 2],
    /// Each Net's Vias placed at the route's Layer changes, positive first.
    pub vias: [Vec<(Point, RouteVia)>; 2],
    /// What `propose` said at the cursor.
    pub proposed: Option<PairProposed>,
    /// Whether the path ahead breaks a rule (clipped in `stop`, violating otherwise).
    pub blocked: bool,
    /// Where each neighbour the pair pushes stands on the board now, and its width.
    pub pushed_from: Vec<(Vec<Point>, Nm)>,
}

/// The title of the pair route's [`ToolPreview`].
pub(super) fn title() -> String {
    tr!("tool-diff-pair")
}

/// The status note for a Layer change that places nothing.
fn change_refused_text(why: &ChangeRefused) -> String {
    match why {
        ChangeRefused::NotStarted => tr!("pair-via-not-started"),
        ChangeRefused::Blocked => tr!("pair-via-blocked"),
        ChangeRefused::Vias | ChangeRefused::OwnHole => tr!("pair-via-breaks-rules"),
        ChangeRefused::NoRoom => tr!("route-via-stagger-no-room"),
    }
}

/// The status note for a refused start.
fn refusal_text(refusal: Refusal) -> String {
    match refusal {
        Refusal::NoPair => tr!("pair-start-no-pair"),
        Refusal::FreeSpace => tr!("pair-start-free-space"),
        Refusal::NoPartner => tr!("pair-start-no-partner"),
        Refusal::Locked => tr!("pair-start-locked"),
    }
}

impl Router {
    /// The pair route in flight.
    pub fn pair_preview(&self) -> Option<PairPreview> {
        let run = self.pair.as_ref()?;
        let r = &run.route;
        Some(PairPreview {
            pair: r.pair,
            nets: r.nets,
            layer: r.layer,
            width: r.width,
            gap: r.gap,
            // The proposal's: the last corner mitred for the segment ahead.
            placed: match &self.pair_proposed {
                Some(p) => p.tracks.clone().map(|t| t.placed),
                None => r.tracks(),
            },
            earlier: r.left_tracks(),
            vias: r.placed_vias(),
            proposed: self.pair_proposed.clone(),
            blocked: self
                .pair_proposed
                .as_ref()
                .is_some_and(|p| p.status != Status::Clear),
            pushed_from: self.pushed_from.clone(),
        })
    }

    /// A click with the pair Tool: starts a pair, places the run to the cursor, or ends.
    pub(super) fn pair_click(&mut self, shell: &mut Shell, at: Point) {
        let Some(run) = &self.pair else {
            self.pair_start(shell, at);
            return;
        };
        if run.route.placed() && run.route.centre.last() == Some(&at) {
            self.pair_finish(shell);
            return;
        }
        self.pair_check(shell, at);
        let Some(proposed) = self.pair_proposed.clone() else {
            return;
        };
        if !proposed.places() {
            if let Some(note) = self.note.clone() {
                shell.report(note);
            }
            return;
        }
        let run = self.pair.as_mut().expect("routing a pair");
        run.marks.push(run.route.clone());
        pair::place(&mut run.route, &proposed);
        // Past each Rule Area edge the run crosses, each split and each tight spot, on to
        // the cursor with the values there: one click, which Backspace takes back whole.
        let mut proposed = proposed;
        for _ in 0..pair::MAX_STRETCHES {
            if !pair::is_edge(&proposed) {
                break;
            }
            self.pair_check(shell, at);
            let Some(next) = self.pair_proposed.clone().filter(|p| p.places()) else {
                break;
            };
            let run = self.pair.as_mut().expect("routing a pair");
            pair::place(&mut run.route, &next);
            proposed = next;
        }
        if proposed.ends_route {
            self.pair_finish(shell);
        } else {
            self.pair_check(shell, at);
        }
    }

    /// Starts a pair at `at` on the copper or Ratsnest line there, or says why not.
    fn pair_start(&mut self, shell: &mut Shell, at: Point) {
        let Some((project, _)) = board(shell) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let active = shell.board_view().active_layer(project).filter(|l| {
            pcb.layers()
                .layer(*l)
                .is_some_and(|x| x.kind == LayerKind::Copper)
        });
        let first = active.or_else(|| {
            pcb.layers()
                .find(LayerKind::Copper, Some(Side::Top))
                .map(|l| l.uuid)
        });
        let layers: Vec<Uuid> = first
            .into_iter()
            .chain(
                pcb.copper_layers()
                    .map(|l| l.uuid)
                    .filter(|l| Some(*l) != first),
            )
            .collect();
        let Some(copper) = self.copper(shell) else {
            return;
        };
        let start = match pair::start_at(pcb, &copper, &layers, at, self.pick) {
            Ok(start) => start,
            Err(refusal) => {
                shell.report(refusal_text(refusal));
                return;
            }
        };
        let Some(diff_pair) = pcb.diff_pair(start.pair) else {
            return;
        };
        let picked = if shell.preferences().pcb.route.pickup_width {
            pair::picked(pcb, &start)
        } else {
            (None, None)
        };
        let sizing = PairSizing {
            picked_width: picked.0,
            picked_gap: picked.1,
            ..self.pair_modes(shell)
        };
        // The values where the pair starts: inside a Rule Area that sets them, the area's.
        let areas = reda_engine::pcb::route::pair::stretch_areas(pcb, &start);
        let (width, gap) = pair::sized_in(pcb, diff_pair, start.layer, &areas, &sizing);
        let objects = start
            .objects
            .iter()
            .copied()
            .chain([pcb.stackup().uuid, pcb.layers().uuid])
            .collect();
        let layer = start.layer;
        drop(copper);
        self.pair = Some(PairRun {
            route: PairRoute::new(pcb, &start, width, gap),
            marks: Vec::new(),
            objects,
            picked,
            picked_under: (sizing.width_mode, sizing.gap_mode),
        });
        if shell.board_view().active_layer(project) != Some(layer) {
            let _ = shell.run_reporting("pcb.layer.activate", json!({ "layer": layer }));
        }
        let objects = self.pair.as_ref().expect("started").objects.clone();
        shell.begin_tool(ToolPreview::new(title(), objects));
        self.pair_check(shell, at);
    }

    /// Proposes the pair's next click at `at`.
    pub(super) fn pair_check(&mut self, shell: &Shell, at: Point) {
        self.preferences_seen = shell.preferences_generation();
        self.board_seen = shell.engine().history().states();
        self.hits.clear();
        self.keepouts.clear();
        self.halos = std::sync::Arc::default();
        self.pushed_from.clear();
        let prefs = &shell.preferences().pcb.route;
        if let Some(run) = self.pair.as_mut() {
            if run.picked_under.0 != prefs.pair_width_mode {
                run.picked.0 = None;
            }
            if run.picked_under.1 != prefs.pair_gap_mode {
                run.picked.1 = None;
            }
        }
        let Some(run) = &self.pair else {
            return;
        };
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let settings = self.pair_settings(shell);
        // Both resolved again for the route's Layer: a mode, a typed value, the rule or the
        // Layer changed lays the pair in flight again.
        let sizing = PairSizing {
            picked_width: run.picked.0,
            picked_gap: run.picked.1,
            ..self.pair_modes(shell)
        };
        // On the side of a Rule Area's edge the stretch runs in.
        let sized = pcb
            .diff_pair(run.route.pair)
            // Narrowed through a tight spot, the stretch keeps the rule's `min`.
            .filter(|_| !run.route.shrunk)
            .map(|p| pair::sized_in(pcb, p, run.route.layer, &run.route.areas, &sizing));
        if let Some((width, gap)) = sized
            && (width, gap) != (run.route.width, run.route.gap)
        {
            let resized = pair::resize(&copper, pcb, &run.route, width, gap, &settings);
            self.pair.as_mut().expect("routing a pair").route = resized;
        }
        self.pair.as_mut().expect("routing a pair").route.sizing = sizing;
        let run = self.pair.as_ref().expect("routing a pair");
        let proposed = pair::propose(&copper, pcb, &run.route, at, None, &settings);
        self.moves += 1;
        self.note = proposed
            .fell_back
            .map(|f| fallback_note(settings.mode(), f))
            .or(proposed.note.map(note_text));
        // Where the pushed neighbours stand on the board, drawn dimmed under their new
        // places.
        self.pushed_from = super::pushed_from(pcb, &proposed.pushed);
        self.hits = proposed.obstacles.copper.clone();
        self.keepouts = proposed.obstacles.keepouts.clone();
        self.pair_proposed = Some(proposed);
        drop(copper);
        let (gauge, readout) = match self.pair_preview() {
            Some(p) => self.gauge_board.measure_pair(shell, &p),
            None => (None, None),
        };
        self.gauge = gauge;
        self.pair_readout = readout;
    }

    /// The pair router's settings from the Preferences and the session.
    fn pair_settings(&self, shell: &Shell) -> PairSettings {
        let settings = shell.preferences().pcb.route.settings();
        settings.pair(self.steering())
    }

    /// The Layer the pair in flight is on.
    pub(super) fn pair_layer(&self) -> Option<Uuid> {
        Some(self.pair.as_ref()?.route.layer)
    }

    /// The pair's two Nets, positive first.
    pub(super) fn pair_nets(&self) -> Option<[Uuid; 2]> {
        Some(self.pair.as_ref()?.route.nets)
    }

    /// The size both of a pair's Vias of `kind` have: the larger of what the Via size mode
    /// (or the size chosen with Shift+V) gives each Net.
    pub(super) fn pair_via_for(
        &self,
        pcb: &reda_engine::model::PcbDocument,
        nets: [Uuid; 2],
        kind: &reda_engine::model::ViaType,
        at: Point,
    ) -> (reda_engine::model::ViaDiameter, Nm) {
        let [a, b] = nets.map(|net| self.via_for(pcb, Some(net), kind, at));
        if (b.0.start, b.1) > (a.0.start, a.1) {
            b
        } else {
            a
        }
    }

    /// `V`, `+`, `-`, `*`, `2` and `E` with a pair: two Vias at the cursor, one per Net, of
    /// one type and one size, set out by `pcb.route.pair_via_pattern` (and staggered by
    /// `pcb.route.via_stagger`); the run spreads into them and, with `switch`, the route
    /// goes on along `to` from them at that Layer's width and gap. Says why and places
    /// nothing when they can't be placed.
    pub(super) fn pair_jump(&mut self, shell: &mut Shell, to: Uuid, switch: bool) -> bool {
        self.notice_cancel(shell);
        let Some(Snapped { at, .. }) = self.cursor else {
            return false;
        };
        let Some(from) = self.pair_layer() else {
            return false;
        };
        if from == to {
            return false;
        }
        let Some(members) = self.members(shell, to).filter(|m| !m.is_empty()) else {
            let note = tr!("route-no-via");
            shell.report(note.clone());
            self.note = Some(note);
            return false;
        };
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return false;
        };
        let pcb = project.pcb().expect("a board");
        let run = self.pair.as_ref().expect("routing a pair");
        let Some(diff_pair) = pcb.diff_pair(run.route.pair) else {
            return false;
        };
        let sizing = self.pair_modes(shell);
        let areas = reda_engine::pcb::route::areas::width_areas(pcb).at(at);
        let sized = |layer: Uuid| pair::sized_in(pcb, diff_pair, layer, &areas, &sizing);
        let mut widths: Vec<(Uuid, Nm)> = Vec::new();
        for layer in members.iter().flat_map(|m| pcb.span_layers(m.span)) {
            if !widths.iter().any(|(l, _)| *l == layer) {
                widths.push((layer, sized(layer).0));
            }
        }
        let prefs = &shell.preferences().pcb.route;
        let change = PairChange {
            to_layer: to,
            members,
            pattern: prefs.pair_via_pattern,
            stagger: prefs.via_stagger,
            next: if switch {
                sized(to)
            } else {
                (run.route.width, run.route.gap)
            },
            widths,
            stay: !switch,
        };
        let settings = self.pair_settings(shell);
        // Past a split or a tight spot on the way to the Vias, then the change from there.
        let mut route = run.route.clone();
        let mut proposed = pair::propose_change(&copper, pcb, &route, at, &change, &settings);
        while (proposed.vias.is_none() || !proposed.places())
            && let Some(cut) = pair::before_change(&copper, pcb, &route, at, &settings)
        {
            pair::place(&mut route, &cut);
            proposed = pair::propose_change(&copper, pcb, &route, at, &change, &settings);
        }
        drop(copper);
        if proposed.vias.is_none() || !proposed.places() {
            let note = match &proposed.refused {
                Some(why) => change_refused_text(why),
                None => tr!("route-no-via"),
            };
            shell.report(note.clone());
            self.note = Some(note);
            self.pair_proposed = Some(proposed);
            return false;
        }
        let run = self.pair.as_mut().expect("routing a pair");
        run.marks.push(run.route.clone());
        run.route = route;
        pair::place(&mut run.route, &proposed);
        run.picked = (None, None);
        if switch {
            super::vias::activate(shell, to);
        }
        self.chooser = None;
        self.hovered_layer = None;
        self.picked_target = None;
        self.pair_check(shell, at);
        true
    }

    /// Backspace: takes back the last click; with nothing placed, drops the pair.
    pub(super) fn pair_undo(&mut self, shell: &mut Shell) {
        let Some(run) = self.pair.as_mut() else {
            return;
        };
        let Some(mark) = run.marks.pop() else {
            self.cancel(shell);
            return;
        };
        let layer = run.route.layer;
        run.route = mark;
        // Taking back a Layer change goes back to the Layer the pair was on.
        if run.route.layer != layer {
            let layer = run.route.layer;
            super::vias::activate(shell, layer);
        }
        if let Some(Snapped { at, .. }) = self.cursor {
            self.pair_check(shell, at);
        }
    }

    /// Esc or a right-click: ends the pair level at its last click; with nothing placed,
    /// drops it.
    pub(super) fn pair_end(&mut self, shell: &mut Shell) {
        match &self.pair {
            Some(run) if run.route.started() => self.pair_finish(shell),
            _ => self.cancel(shell),
        }
    }

    /// Enter: commits both Tracks as placed, as one `batch` (the path ahead is dropped).
    pub(super) fn pair_finish(&mut self, shell: &mut Shell) {
        let Some(run) = self.pair.take() else {
            return;
        };
        shell.end_tool();
        self.pair_proposed = None;
        self.hits.clear();
        self.keepouts.clear();
        self.halos = std::sync::Arc::default();
        self.gauge = None;
        self.pair_readout = None;
        self.gauge_board = Default::default();
        if !run.route.started() {
            self.note = None;
            return;
        }
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let loops = shell.preferences().pcb.route.loops();
        let plan = pair::commit(&copper, project.pcb().expect("a board"), &run.route, &loops);
        self.note = plan.note.map(note_text);
        if let Some(note) = &self.note {
            shell.report(note.clone());
        }
        // Nothing may hold the copper index while the commit runs.
        drop(copper);
        self.board_halos = None;
        if let Some((id, params)) = plan.command() {
            let _ = shell.run_reporting(&id, params);
        }
    }

    /// Drops the pair in flight unplaced.
    pub(super) fn pair_drop(&mut self, shell: &mut Shell) {
        if self.pair.take().is_some() && shell.tool_preview().is_some_and(|t| t.title == title()) {
            shell.end_tool();
        }
        self.pair_proposed = None;
        self.pair_readout = None;
        self.gauge_board = Default::default();
    }

    /// The pair's running uncoupled length and skew.
    pub fn pair_readout(&self) -> Option<&PairReadout> {
        self.pair_readout.as_ref().filter(|_| self.pair.is_some())
    }

    /// The width and gap modes and the typed values, from the Preferences and the session.
    fn pair_modes(&self, shell: &Shell) -> PairSizing {
        let prefs = &shell.preferences().pcb.route;
        PairSizing {
            width_mode: prefs.pair_width_mode,
            gap_mode: prefs.pair_gap_mode,
            user_width: self.pair_user.width,
            user_gap: self.pair_user.gap,
            ..PairSizing::default()
        }
    }

    /// The range of `d` for the pair in flight on its Layer.
    pub fn pair_range(&self, shell: &Shell, d: Dimension) -> Option<SizeRange> {
        let route = &self.pair.as_ref()?.route;
        let pcb = shell.engine().project()?.pcb()?;
        let pair = pcb.diff_pair(route.pair)?;
        let limits = pair::limits_in(pcb, pair, route.layer, &route.areas);
        Some(match d {
            Dimension::Width => limits.width,
            Dimension::Gap => limits.gap,
        })
    }

    /// The mode `d` follows now: its Preference, or `preferred` where that gives nothing.
    pub fn pair_mode(&self, shell: &Shell, d: Dimension) -> WidthMode {
        let prefs = &shell.preferences().pcb.route;
        let mode = match d {
            Dimension::Width => prefs.pair_width_mode,
            Dimension::Gap => prefs.pair_gap_mode,
        };
        match self.pair_range(shell, d) {
            Some(range) => pair::mode_in_force(&range, mode, self.pair_user.of(d)),
            None if mode == WidthMode::User && self.pair_user.of(d).is_none() => {
                WidthMode::Preferred
            }
            None => mode,
        }
    }

    /// The modes `d` can be set to: those that give a value for the pair in flight (a
    /// limit its rule sets, a typed `user`), in the order `3` steps them. With no pair in
    /// flight, all but an empty `user`.
    pub fn pair_modes_offered(&self, shell: &Shell, d: Dimension) -> Vec<WidthMode> {
        let user = self.pair_user.of(d);
        let modes = [
            WidthMode::Min,
            WidthMode::Preferred,
            WidthMode::Max,
            WidthMode::User,
        ];
        match self.pair_range(shell, d) {
            Some(range) => modes
                .into_iter()
                .filter(|m| pair::mode_value(&range, *m, user).is_some())
                .collect(),
            None => modes
                .into_iter()
                .filter(|m| *m != WidthMode::User || user.is_some())
                .collect(),
        }
    }

    /// `3` (`d` the width) or `Shift+6` (the gap): the next mode, skipping a limit the
    /// pair's rule does not set and an empty `user`, written to its Preference. With no
    /// pair in flight only an empty `user` is skipped.
    pub(super) fn pair_next_mode(&mut self, shell: &mut Shell, d: Dimension) {
        let user = self.pair_user.of(d);
        let any = SizeRange {
            min: Some(Nm(1)),
            preferred: Nm(1),
            max: Some(Nm(1)),
        };
        let range = self.pair_range(shell, d).unwrap_or(any);
        let next = pair::next_mode(&range, self.pair_mode(shell, d), user);
        let _ = shell.run_reporting(
            "app.preferences.set",
            json!({ "key": d.key(), "value": next }),
        );
        self.forget_picked(d);
    }

    /// A typed or chosen width or gap for the pair in flight: clipped to the pair's rule
    /// on its Layer with a status note, kept as what `user` means, and `user` set.
    pub(super) fn pair_type(&mut self, shell: &mut Shell, d: Dimension, value: Nm) {
        let Some(range) = self.pair_range(shell, d) else {
            return;
        };
        let (value, limit) = pair::clip(&range, value);
        match d {
            Dimension::Width => self.pair_user.width = Some(value),
            Dimension::Gap => self.pair_user.gap = Some(value),
        }
        let prefs = &shell.preferences().pcb.route;
        let mode = match d {
            Dimension::Width => prefs.pair_width_mode,
            Dimension::Gap => prefs.pair_gap_mode,
        };
        if mode != WidthMode::User {
            let _ = shell.run_reporting(
                "app.preferences.set",
                json!({ "key": d.key(), "value": WidthMode::User }),
            );
        }
        self.forget_picked(d);
        self.recheck(shell);
        if let Some(limit) = limit {
            let units = shell.board_view().units;
            let text = super::super::view::format_length(value, units);
            let limit = format!("{limit:?}").to_lowercase();
            shell.report(match d {
                Dimension::Width => tr!("route-pair-width-clipped", width = text, limit = limit),
                Dimension::Gap => tr!("route-pair-gap-clipped", gap = text, limit = limit),
            });
        }
    }

    fn forget_picked(&mut self, d: Dimension) {
        if let Some(run) = self.pair.as_mut() {
            match d {
                Dimension::Width => run.picked.0 = None,
                Dimension::Gap => run.picked.1 = None,
            }
        }
    }

    /// The width or gap chooser for the pair in flight: the pair's `min`, `preferred` and
    /// `max` on its Layer, and for the width the favourite widths.
    pub(super) fn pair_chooser(&self, shell: &Shell, kind: ChooserKind) -> Option<Chooser> {
        let d = match kind {
            ChooserKind::Width => Dimension::Width,
            ChooserKind::Gap => Dimension::Gap,
            ChooserKind::Via => return None,
        };
        let range = self.pair_range(shell, d)?;
        let mut rows: Vec<WidthChoice> = Vec::new();
        let mut push = |width: Nm, source| {
            if rows.iter().all(|r| r.width != width) {
                rows.push(WidthChoice { width, source });
            }
        };
        if let Some(min) = range.min {
            push(min, WidthSource::Min);
        }
        push(range.default_size(), WidthSource::Preferred);
        if let Some(max) = range.max {
            push(max, WidthSource::Max);
        }
        Some(match d {
            Dimension::Width => {
                let mut favourites = shell.preferences().pcb.route.favourites();
                favourites.sort();
                for width in favourites {
                    push(width, WidthSource::Favourite);
                }
                Chooser::Width(rows)
            }
            Dimension::Gap => Chooser::Gap(rows),
        })
    }

    /// `L` before the first click: the pair starts on the next copper Layer where both its
    /// start Pads or Vias have copper, and its width and gap are resolved for that Layer.
    pub(super) fn pair_start_layer(&mut self, shell: &mut Shell) {
        let Some(run) = self.pair.as_ref().filter(|r| !r.route.placed()) else {
            return;
        };
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let route = &run.route;
        let layers: Vec<Uuid> = pcb.copper_layers().map(|l| l.uuid).collect();
        let Some(at) = layers.iter().position(|&l| l == route.layer) else {
            return;
        };
        let on = |layer: Uuid, i: usize| {
            copper
                .items_at(layer, route.starts[i])
                .iter()
                .any(|item| route.objects.contains(&item.object()))
        };
        let Some(next) = layers
            .iter()
            .cycle()
            .skip(at + 1)
            .take(layers.len() - 1)
            .copied()
            .find(|&l| on(l, 0) && on(l, 1))
        else {
            return;
        };
        let floor = pair::least_gap(pcb, route.pair, next, &route.areas);
        drop(copper);
        let run = self.pair.as_mut().expect("routing a pair");
        run.route.layer = next;
        run.route.floor = floor;
        run.picked = (None, None);
        let _ = shell.run_reporting("pcb.layer.activate", json!({ "layer": next }));
        self.recheck(shell);
    }

    /// The size both Vias of the pair would have: the larger of its two Nets' starting
    /// sizes for a through Via, as diameter and hole.
    pub fn pair_via_size(&self, shell: &Shell) -> Option<(Nm, Nm)> {
        let route = &self.pair.as_ref()?.route;
        let pcb = shell.engine().project()?.pcb()?;
        let kind = pcb.stackup().through_type();
        let areas = self
            .cursor
            .map(|c| reda_engine::pcb::route::areas::via_areas(pcb).at(c.at))
            .unwrap_or_default();
        route
            .nets
            .iter()
            .map(|net| reda_engine::pcb::rules::via_starting_size_in(pcb, Some(*net), kind, &areas))
            .map(|(diameter, hole)| (diameter.start, hole))
            .max()
    }

    /// Whether an agent's edit cancelled the pair's preview.
    pub(super) fn pair_cancelled(&self, shell: &Shell) -> bool {
        self.pair.is_some() && shell.tool_preview().is_none_or(|t| t.title != title())
    }
}

/// What the canvas draws for the pair, per Net, in the Track Tool's looks.
pub fn strokes(preview: &PairPreview) -> Vec<super::PreviewStroke> {
    use super::{Look, PreviewStroke};
    let proposed = preview.proposed.as_ref();
    let common = super::PreviewCommon {
        pushed_from: &preview.pushed_from,
        pushed: proposed.map_or(&[], |p| &p.pushed),
        removes: proposed.map(|p| &p.removes),
        blocked: proposed.map_or(&[], |p| &p.blocked),
        status: proposed.map_or(Status::Clear, |p| p.status),
    };
    let mut out = common.under();
    let mut push = |look, points: &[Point], width| {
        if points.len() > 1 {
            out.push(PreviewStroke {
                look,
                points: points.to_vec(),
                width,
            });
        }
    };
    for (_, width, points) in preview.earlier.iter().flatten() {
        push(Look::Placed, points, *width);
    }
    for track in &preview.placed {
        push(Look::Placed, track, preview.width);
    }
    if let Some(proposed) = &preview.proposed {
        let look = common.next();
        for track in &proposed.tracks {
            push(look, &track.place, preview.width);
            push(Look::LookAhead, &track.look_ahead, preview.width);
        }
    }
    out.extend(common.over());
    out
}
