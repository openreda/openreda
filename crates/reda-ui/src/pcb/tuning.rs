//! The Tuning Tool (W): the first click picks a
//! Track and outlines the space a pattern has there, moving the cursor along the route
//! grows the pattern, and a second click commits it as one `pcb.tuning.add` in one
//! `batch`. Esc or a right-click drops it.
//!
//! What a move costs is the pattern alone: the members the Track serves, their window,
//! the aim and the gauge are worked out once, at the click
//! ([`reda_engine::pcb::tuning::tool::pick`]), and each move only lays the pattern on the
//! Project's copper index ([`tool::grow`]); the figure is the one at the click plus what
//! the pattern adds. Nothing copies the board.
//!
//! The shape and its settings are the Tuning Pattern record,
//! `defaults.pcb.tuning_pattern`, and Commands never read it: the commit writes every
//! setting into `pcb.tuning.add`'s params. The Tool raises `space` to the Net's own
//! clearance, as the Command refuses one under it. The aim and the member it is narrowed
//! to are the Tool's own until it is left (`pcb.tuning.aim`).

use reda_engine::model::geom::{LengthOrTime, Nm, Point};
use reda_engine::model::{
    AccordionSettings, CornerStyle, Member, Scope, TrackGeometry, TromboneSettings, TuningAim,
    TuningSettings, TuningShape, Uuid,
};
use reda_engine::pcb::Copper;
use reda_engine::pcb::length::gauge::Gauge;
use reda_engine::pcb::tuning::tool::{self, Grown, Picked, Space};
use reda_engine::preferences::{TuningPatternDefaults, Units};
use serde_json::{Value, json};

use super::tuning_commands::TuningMode;
use crate::shell::Shell;
use crate::tr;

/// What a key steps by: the amplitude or height, and the space, in each unit.
const REACH_STEP_MM: Nm = Nm(100_000);
const REACH_STEP_MIL: Nm = Nm(5 * 25_400);
const SPACE_STEP_MM: Nm = Nm(50_000);
const SPACE_STEP_MIL: Nm = Nm(2 * 25_400);
/// What `1` and `2` step the miter by, in percent.
const MITER_STEP: u32 = 10;

/// The Tuning Tool's state, kept by the Shell.
#[derive(Clone, Debug, Default)]
pub struct Tuner {
    flight: Option<Flight>,
    aim: TuningAim,
    member: Option<Member>,
    /// One Track (`5`): a click on a pair member tunes that Track alone against its
    /// partner. The Tool's own until it is left.
    one_track: bool,
    /// What the Tool says above its bar.
    note: Option<String>,
    /// How far from a Track a click still picks it.
    pick: Nm,
    /// What the pattern in flight was laid from: when it changes, the pattern is laid
    /// again, whoever changed it.
    seen: Option<Seen>,
}

/// The pattern being placed.
#[derive(Clone, Debug)]
struct Flight {
    picked: Picked,
    /// The point of the route the pattern runs to.
    to: Option<Point>,
    grown: Option<Grown>,
    /// The settings it was laid with: the record's, `space` raised to the clearance.
    settings: TuningSettings,
    space: Space,
    gauge: Gauge,
    /// Why the last move laid nothing, when it was refused.
    refused: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Seen {
    states: Vec<(Scope, u64)>,
    settings: TuningSettings,
    clip: bool,
    aim: TuningAim,
    member: Option<Member>,
    one_track: bool,
}

/// The pattern in flight as the canvas draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub layer: Uuid,
    pub width: Nm,
    /// The route a pattern may run along, and how far either side.
    pub space: Space,
    pub segments: Vec<TrackGeometry>,
    /// The pattern's outline, when one has grown.
    pub outline: Vec<Point>,
}

/// The record's settings for the shape the Tool places now, as `shell` keeps them (with
/// any Tool-option edits of this run).
pub fn record(shell: &Shell) -> TuningPatternDefaults {
    crate::object_defaults::current(shell).pcb.tuning_pattern
}

/// `settings` with `space` raised to `clearance`, as the Command takes it.
fn at_least(settings: TuningSettings, clearance: Nm) -> TuningSettings {
    match settings {
        TuningSettings::Accordion(s) => TuningSettings::Accordion(AccordionSettings {
            space: s.space.max(clearance),
            ..s
        }),
        TuningSettings::Trombone(s) => TuningSettings::Trombone(TromboneSettings {
            space: s.space.max(clearance),
            ..s
        }),
        s => s,
    }
}

impl Tuner {
    /// How far from a Track a click still picks it.
    pub fn set_pick(&mut self, pick: Nm) {
        self.pick = pick;
    }

    /// Whether a pattern is in flight: between the first click and the second.
    pub fn placing(&self) -> bool {
        self.flight.is_some()
    }

    pub fn aim(&self) -> &TuningAim {
        &self.aim
    }

    pub fn member(&self) -> Option<Member> {
        self.member
    }

    /// Whether One Track is on.
    pub fn one_track(&self) -> bool {
        self.one_track
    }

    /// The pair's skew with the pattern in flight, and `skew.max`, in the unit of
    /// `skew.max` (fs when it is a time): while a pair member is picked.
    pub fn skew(&self) -> Option<(i64, Option<i64>, bool)> {
        let f = self.flight.as_ref()?;
        let skew = f.picked.skew?;
        let now = f
            .grown
            .as_ref()
            .and_then(|g| g.skew)
            .unwrap_or_else(|| skew.with([0.0, 0.0]));
        Some((now, skew.max, skew.time))
    }

    /// What the Tool says above its bar: why the pattern in flight can't be laid, else a
    /// note on its aim.
    pub fn note(&self) -> Option<&str> {
        self.flight
            .as_ref()
            .and_then(|f| f.refused.as_deref())
            .or(self.note.as_deref())
    }

    /// Whether the note says why the pattern can't be laid.
    pub fn refused(&self) -> bool {
        self.flight.as_ref().is_some_and(|f| f.refused.is_some())
    }

    /// The Track picked and what it aims at, while a pattern is in flight.
    pub fn picked(&self) -> Option<&Picked> {
        self.flight.as_ref().map(|f| &f.picked)
    }

    /// The settings the pattern in flight is laid with.
    pub fn laid_settings(&self) -> Option<&TuningSettings> {
        self.flight.as_ref().map(|f| &f.settings)
    }

    /// The pattern in flight, if one has grown.
    pub fn grown(&self) -> Option<&Grown> {
        self.flight.as_ref().and_then(|f| f.grown.as_ref())
    }

    /// The gauge of the member tuned, with the pattern in flight.
    pub fn gauge(&self) -> Option<&Gauge> {
        self.flight.as_ref().map(|f| &f.gauge)
    }

    /// What the canvas draws.
    pub fn shown(&self) -> Option<Shown> {
        let f = self.flight.as_ref()?;
        Some(Shown {
            layer: f.picked.track.layer,
            width: f.picked.track.width,
            space: f.space.clone(),
            // On a pair, both Tracks.
            segments: f
                .grown
                .as_ref()
                .map(|g| {
                    let mut all = g.segments.clone();
                    all.extend(g.partner_segments.iter().flatten().copied());
                    all
                })
                .unwrap_or_default(),
            outline: f
                .grown
                .as_ref()
                .map(|g| g.outline.iter().map(|v| Point::new(v.x, v.y)).collect())
                .unwrap_or_default(),
        })
    }

    /// The Tool was left or another started: nothing in flight, the aim back to the rules.
    pub fn cancel(&mut self) {
        *self = Tuner {
            pick: self.pick,
            ..Tuner::default()
        };
    }

    /// A click at `at`: the first picks the Track there, the second commits the pattern.
    pub fn click(&mut self, shell: &mut Shell, at: Point) {
        if self.flight.is_some() {
            self.commit(shell);
        } else {
            self.start(shell, at);
        }
    }

    /// The cursor moved to `at`: the pattern grows to the route's point nearest it.
    pub fn hover(&mut self, shell: &Shell, at: Point) {
        let Some(flight) = &self.flight else { return };
        let (Some(project), Some(copper)) = (shell.engine().project(), copper(shell)) else {
            return;
        };
        let Some(pcb) = project.pcb() else { return };
        let to = flight.picked.nearest(pcb, &copper, &flight.settings, at);
        self.grow(shell, to);
    }

    /// Esc or a right-click: drops the pattern in flight, else goes back to Select.
    pub fn end(&mut self, shell: &mut Shell) {
        if self.flight.take().is_some() {
            self.note = None;
            self.seen = None;
        } else {
            let _ = shell.run_reporting("tool.activate", json!({"tool": "select"}));
        }
    }

    /// Once a frame: the pattern in flight is laid again if the board, the record, the
    /// Stop at the aim Preference or the aim changed since it was laid, whoever changed
    /// them.
    pub fn sync(&mut self, shell: &Shell) {
        let Some(flight) = &self.flight else { return };
        let seen = self.seen_now(shell);
        let Some(before) = self.seen.clone() else {
            self.seen = Some(seen);
            return;
        };
        if before == seen {
            return;
        }
        let (track, from, to) = (flight.picked.track.uuid, flight.picked.from, flight.to);
        if before.states != seen.states
            || before.aim != seen.aim
            || before.member != seen.member
            || before.one_track != seen.one_track
        {
            // The members and the aim are worked out at the click: work them out again.
            if let Err(why) = self.pick(shell, track, from) {
                self.flight = None;
                self.note = Some(why);
                self.seen = None;
                return;
            }
        }
        self.grow(shell, to);
    }

    /// `pcb.tuning.aim`: what the next pattern aims at, and the member it is narrowed to.
    pub fn set_aim(&mut self, shell: &Shell, aim: TuningAim, member: Option<Member>) {
        self.aim = aim;
        self.member = member;
        self.sync(shell);
    }

    /// A key of `pcb.tuning.mode`: the record's settings stepped, written as the Tool's
    /// options are; the gauge's Preference toggled.
    pub fn change_mode(&mut self, shell: &mut Shell, mode: TuningMode) {
        let units = shell.board_view().units;
        let record = record(shell);
        let mut settings = record.current();
        let (reach, space) = match units {
            Units::Mm => (REACH_STEP_MM, SPACE_STEP_MM),
            Units::Mil => (REACH_STEP_MIL, SPACE_STEP_MIL),
        };
        let edits: Vec<(String, Value)> = match mode {
            TuningMode::Gauge => {
                let on = shell.preferences().pcb.route.show_gauge;
                let _ = shell.run_reporting(
                    "app.preferences.set",
                    json!({"key": "pcb.route.show_gauge", "value": !on}),
                );
                return;
            }
            TuningMode::Shape => {
                // Before the first click only: the pattern in flight keeps its shape.
                if self.flight.is_some() {
                    return;
                }
                vec![(
                    "defaults.pcb.tuning_pattern.shape".to_owned(),
                    json!(record.shape.next()),
                )]
            }
            TuningMode::OneTrack => {
                // A pattern in flight is picked again for what the click now tunes.
                self.one_track = !self.one_track;
                // Sawtooth is One Track's starting shape: it disturbs the pair least.
                // Before the first click only; the other two can still be chosen.
                if !self.one_track || self.flight.is_some() || record.shape == TuningShape::Sawtooth
                {
                    return;
                }
                vec![(
                    "defaults.pcb.tuning_pattern.shape".to_owned(),
                    json!(TuningShape::Sawtooth),
                )]
            }
            _ => {
                if !step(&mut settings, mode, reach, space) {
                    return;
                }
                changed(&record.current(), &settings)
            }
        };
        for (key, value) in edits {
            let (id, params) = crate::object_defaults::edit(shell, &key, value);
            let _ = shell.run_reporting(id, params);
        }
    }

    fn seen_now(&self, shell: &Shell) -> Seen {
        Seen {
            states: shell.engine().history().states(),
            settings: record(shell).current(),
            clip: shell.preferences().pcb.tuning.clip_to_aim,
            aim: self.aim,
            member: self.member,
            one_track: self.one_track,
        }
    }

    /// The first click: the Track nearest `at`, preferring the active Layer.
    fn start(&mut self, shell: &mut Shell, at: Point) {
        let Some(track) = self.track_at(shell, at) else {
            shell.report(tr!("tuning-no-track"));
            return;
        };
        match self.pick(shell, track, at) {
            Ok(()) => {
                self.seen = Some(self.seen_now(shell));
                self.grow(shell, None);
            }
            Err(why) => {
                let no_rule = self.no_rule(shell, track, at);
                self.note = no_rule.clone();
                shell.report(no_rule.unwrap_or(why));
            }
        }
    }

    /// What the Tool says of a Track it can only tune to a typed aim, since no rule or
    /// Matched Group covers what measures it: the figure now, and how to tune it.
    /// `None` where something else is in the
    /// way.
    fn no_rule(&self, shell: &Shell, track: Uuid, at: Point) -> Option<String> {
        if self.aim != TuningAim::Rules {
            return None;
        }
        let pcb = shell.engine().project()?.pcb()?;
        let copper = copper(shell)?;
        // An aim far past any route: it is refused only for something else.
        let far = TuningAim::Value {
            value: LengthOrTime::parse("100000mm").ok()?,
        };
        let picked = tool::pick(pcb, &copper, track, at, &far, self.member, self.one_track).ok()?;
        if picked.aim.min.is_some() || picked.aim.max.is_some() {
            return None;
        }
        let now = super::gauge::figure(
            picked.aim.current,
            picked.aim.time,
            shell.board_view().units,
        );
        let now = if picked.aim.estimated {
            format!("≈ {now}")
        } else {
            now
        };
        Some(tr!(
            "tuning-no-rule",
            name = picked.aim.name.as_str(),
            figure = now.as_str()
        ))
    }

    /// Picks `track` at `at` for the aim in force: the pattern in flight starts there.
    fn pick(&mut self, shell: &Shell, track: Uuid, at: Point) -> Result<(), String> {
        let project = shell.engine().project().ok_or_default()?;
        let pcb = project.pcb().ok_or_default()?;
        let copper = copper(shell).ok_or_default()?;
        let picked = tool::pick(
            pcb,
            &copper,
            track,
            at,
            &self.aim,
            self.member,
            self.one_track,
        )
        .map_err(|e| e.message)?;
        let settings = at_least(record(shell).current(), picked.clearance);
        let space = tool::space(pcb, &copper, &picked, &settings);
        let units = shell.board_view().units;
        self.note = notes(&picked, units);
        let to = self.flight.as_ref().and_then(|f| f.to);
        self.flight = Some(Flight {
            gauge: picked.gauge_with(0.0),
            picked,
            to,
            grown: None,
            settings,
            space,
            refused: None,
        });
        Ok(())
    }

    /// Lays the pattern in flight to `to` with the settings in force.
    fn grow(&mut self, shell: &Shell, to: Option<Point>) {
        let Some(flight) = &mut self.flight else {
            return;
        };
        let clip = shell.preferences().pcb.tuning.clip_to_aim;
        let settings = at_least(record(shell).current(), flight.picked.clearance);
        let (Some(project), Some(copper)) = (shell.engine().project(), copper(shell)) else {
            return;
        };
        let Some(pcb) = project.pcb() else { return };
        if settings != flight.settings {
            flight.space = tool::space(pcb, &copper, &flight.picked, &settings);
        }
        flight.settings = settings;
        flight.to = to;
        let width = flight.picked.track.width.0 as f64;
        let laid = to
            .filter(|to| distance(*to, flight.picked.from) > width)
            .map(|to| tool::grow(pcb, &copper, &flight.picked, to, settings, clip));
        let (grown, refused) = match laid {
            Some(Ok(g)) => (Some(g), None),
            Some(Err(e)) => (None, Some(e.message)),
            None => (None, None),
        };
        flight.gauge = flight
            .picked
            .gauge_with(grown.as_ref().map_or(0.0, |g| g.extra));
        flight.grown = grown;
        flight.refused = refused;
        self.seen = Some(self.seen_now(shell));
    }

    /// The second click: one `pcb.tuning.add` in one `batch`, every setting written out.
    fn commit(&mut self, shell: &mut Shell) {
        let Some(flight) = &self.flight else { return };
        if let Some(why) = &flight.refused {
            shell.report(why.clone());
            return;
        }
        let Some(grown) = &flight.grown else {
            return;
        };
        let clip = shell.preferences().pcb.tuning.clip_to_aim;
        let params = tool::add_params(
            &flight.picked,
            grown.to,
            &flight.settings,
            &self.aim,
            self.member,
            clip,
        );
        let steps = json!({"commands": [{"id": "pcb.tuning.add", "params": params}]});
        if shell.run_reporting("batch", steps).is_ok() {
            self.flight = None;
            self.seen = None;
        }
    }

    /// The Track a click at `at` picks: within the pick distance of its centreline plus
    /// half its width, the active Layer's first, then the nearest.
    fn track_at(&self, shell: &Shell, at: Point) -> Option<Uuid> {
        let project = shell.engine().project()?;
        let pcb = project.pcb()?;
        let active = shell.board_view().active_layer(project);
        pcb.tracks()
            .filter_map(|t| {
                let d = match t.geometry {
                    TrackGeometry::Line { from, to } => to_segment(at, from, to),
                    TrackGeometry::Arc { .. } => return None,
                };
                (d <= (t.width.0 / 2 + self.pick.0) as f64).then_some((
                    Some(t.layer) != active,
                    d,
                    t.uuid,
                ))
            })
            .min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)))
            .map(|(_, _, uuid)| uuid)
    }
}

/// Draws the pattern in flight over the board: the space it has outlined, and its copper
/// in the pass colour once the member is inside its window.
pub fn draw(ui: &egui::Ui, shell: &Shell, input: &crate::canvas::CanvasInputs) {
    use egui::{Shape, Stroke};
    if shell.tool() != crate::tools::Tool::Tuning {
        return;
    }
    let Some(shown) = shell.tuner().shown() else {
        return;
    };
    let painter = ui.painter_at(input.rect);
    let t = crate::theme::TokensExt::tokens(ui);
    let screen = |p: Point| input.screen_point((p.x.0 as f64, p.y.0 as f64));
    let points = |n: Nm| (n.0 as f64 / input.camera.nm_per_point).max(1.0) as f32;
    // The space: a band either side of each Track of the route, out to the reach.
    let edge = Stroke::new(t.stroke.hairline.max(1.0), t.color.accent.solid);
    for geometry in &shown.space.tracks {
        let TrackGeometry::Line { from, to } = *geometry else {
            continue;
        };
        let (a, b) = (screen(from), screen(to));
        let along = (b - a).normalized();
        let side = egui::vec2(-along.y, along.x) * points(shown.space.reach);
        let corners = vec![a + side, b + side, b - side, a - side, a + side];
        painter.add(Shape::line(corners, edge));
    }
    let passes = shell.tuner().gauge().is_some_and(|g| g.main.inside());
    let ink = if passes {
        t.color.success.solid
    } else {
        t.color.accent.solid
    };
    let width = Stroke::new(points(shown.width), ink);
    for geometry in &shown.segments {
        match *geometry {
            TrackGeometry::Line { from, to } => {
                painter.line_segment([screen(from), screen(to)], width);
            }
            TrackGeometry::Arc { .. } => {
                let pts: Vec<egui::Pos2> =
                    geometry.chords(1_000.0).into_iter().map(screen).collect();
                painter.add(Shape::line(pts, width));
            }
        }
    }
}

/// A corner style as the bar and Properties name it: "mitered".
pub fn corner_style_word(style: CornerStyle) -> String {
    match style {
        CornerStyle::Mitered => tr!("tuning-corner-mitered"),
        CornerStyle::MiteredArcs => tr!("tuning-corner-mitered-arcs"),
        CornerStyle::Rounded => tr!("tuning-corner-rounded"),
    }
}

/// The steps of `mode` on `settings`; whether anything changed.
fn step(settings: &mut TuningSettings, mode: TuningMode, reach: Nm, space: Nm) -> bool {
    let before = *settings;
    let cycle = |style: CornerStyle, by: isize| {
        let all = [
            CornerStyle::Mitered,
            CornerStyle::MiteredArcs,
            CornerStyle::Rounded,
        ];
        let at = all.iter().position(|s| *s == style).unwrap_or(0) as isize;
        all[(at + by).rem_euclid(all.len() as isize) as usize]
    };
    let space_by = |s: Nm, by: Nm| Nm((s.0 + by.0).max(space.0));
    let miter_by = |m: u32, up: bool| {
        if up {
            (m + MITER_STEP).min(100)
        } else {
            m.saturating_sub(MITER_STEP)
        }
    };
    match (&mut *settings, mode) {
        (s, TuningMode::AmplitudeDown) => return s.step_reach(Nm(-reach.0)),
        (s, TuningMode::AmplitudeUp) => return s.step_reach(reach),
        (TuningSettings::Accordion(a), m) => match m {
            TuningMode::SpaceDown => a.space = space_by(a.space, Nm(-space.0)),
            TuningMode::SpaceUp => a.space = space_by(a.space, space),
            TuningMode::MiterDown => a.miter = miter_by(a.miter, false),
            TuningMode::MiterUp => a.miter = miter_by(a.miter, true),
            TuningMode::CornerNext => a.corner_style = cycle(a.corner_style, 1),
            TuningMode::CornerPrevious => a.corner_style = cycle(a.corner_style, -1),
            TuningMode::SingleSide => a.single_side = !a.single_side,
            _ => {}
        },
        (TuningSettings::Trombone(a), m) => match m {
            TuningMode::SpaceDown => a.space = space_by(a.space, Nm(-space.0)),
            TuningMode::SpaceUp => a.space = space_by(a.space, space),
            TuningMode::MiterDown => a.miter = miter_by(a.miter, false),
            TuningMode::MiterUp => a.miter = miter_by(a.miter, true),
            TuningMode::CornerNext => a.corner_style = cycle(a.corner_style, 1),
            TuningMode::CornerPrevious => a.corner_style = cycle(a.corner_style, -1),
            TuningMode::SingleSide => a.single_side = !a.single_side,
            _ => {}
        },
        // A sawtooth has no space, miter or corner style.
        (TuningSettings::Sawtooth(a), TuningMode::SingleSide) => a.single_side = !a.single_side,
        (TuningSettings::Sawtooth(_), _) => {}
    }
    before != *settings
}

/// The record's keys and values that differ between `before` and `after`.
pub fn changed(before: &TuningSettings, after: &TuningSettings) -> Vec<(String, Value)> {
    let was = TuningPatternDefaults::entries(before);
    TuningPatternDefaults::entries(after)
        .into_iter()
        .filter(|e| !was.contains(e))
        .collect()
}

/// What the Tool says above its bar about the picked Track's aim: a typed aim brought
/// inside the window, or a length window that can't be met inside the time window.
fn notes(picked: &Picked, units: Units) -> Option<String> {
    let figure = |v: i64, time: bool| super::gauge::figure(v, time, units);
    if picked.windows_disagree() {
        let second = picked.gauge.as_ref()?.second.as_ref()?;
        let window = super::gauge::window_text(second, units)?;
        return Some(tr!("tuning-windows-disagree", window = window.as_str()));
    }
    if picked.aim.clipped {
        let aim = figure(picked.aim.aim, picked.aim.time);
        return Some(tr!("tuning-aim-clipped", aim = aim.as_str()));
    }
    None
}

fn copper(shell: &Shell) -> Option<std::sync::Arc<Copper>> {
    Copper::of_with_fonts(shell.engine().project()?, shell.engine().fonts())
}

fn distance(a: Point, b: Point) -> f64 {
    ((a.x.0 - b.x.0) as f64).hypot((a.y.0 - b.y.0) as f64)
}

/// The distance from `p` to the segment `a`–`b`, nm.
fn to_segment(p: Point, a: Point, b: Point) -> f64 {
    let (ax, ay, bx, by) = (a.x.0 as f64, a.y.0 as f64, b.x.0 as f64, b.y.0 as f64);
    let (px, py) = (p.x.0 as f64, p.y.0 as f64);
    let (dx, dy) = (bx - ax, by - ay);
    let len = dx * dx + dy * dy;
    let k = if len == 0.0 {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / len).clamp(0.0, 1.0)
    };
    (px - ax - k * dx).hypot(py - ay - k * dy)
}

trait OrDefault<T> {
    fn ok_or_default(self) -> Result<T, String>;
}

impl<T> OrDefault<T> for Option<T> {
    fn ok_or_default(self) -> Result<T, String> {
        self.ok_or_else(|| tr!("tuning-no-board"))
    }
}
