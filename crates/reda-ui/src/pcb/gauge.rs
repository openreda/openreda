//! The length gauge on the board:
//! while the Track or the Differential Pair Tool routes,
//! or a Track drag moves copper, of a member that a `length` record or a Matched Group
//! covers. A pair's in-flight copper is laid for both Nets ([`RouteBoard`]).
//!
//! - **What it measures** is the board as the route or drag would leave it: the route in
//!   flight (its placed legs, its Vias and the path to the cursor) is laid on a copy of the
//!   board, and the copy is measured as `pcb.length.report` measures
//!   ([`reda_engine::pcb::length::gauge`]). So while routing, the figure is the routed
//!   length plus the Manhattan distance left, marked estimated.
//! - **Where it shows**: docked at the right end of the Routing Bar across both tiers
//!   (`routing_bar`), or in a bar of its own at the Routing Bar's place during a drag, and
//!   a small tag at the cursor with the figure and the distance to the aim. `Shift+M`
//!   (`pcb.route.show_gauge`) hides both; the Routing Bar then gives the figure, the aim
//!   and the window as text ([`strip_figures`]).

use egui::{Align2, Id, Order, Ui, vec2};
use reda_engine::model::geom::{Nm, Point};
use reda_engine::model::{
    InDocument, Object, PcbDocument, Project, Track, TrackGeometry, Uuid, Via,
};
use reda_engine::pcb::Copper;
use reda_engine::pcb::length::Meter;
use reda_engine::pcb::length::gauge::{self, Bound, End, Gauge, Scale, Source};
use reda_engine::pcb::length::rules::Owner;
use reda_engine::pcb::route::{Leg, RouteVia};
use reda_engine::preferences::Units;

use super::route::pair::PairPreview;
use super::route::{Preview, rounded};
use super::routing_bar::strip::Figure;
use crate::canvas::CanvasInputs;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tools::Tool;
use crate::{tr, widgets};

/// Where the tag sits from the cursor: right of it and a little above, clear of the copper
/// under the cursor.
const TAG_OFFSET: egui::Vec2 = vec2(16.0, -8.0);

/// The copper of a route in flight as the next click would leave it, and each Net's head.
#[derive(Default)]
struct InFlight {
    tracks: Vec<Track>,
    vias: Vec<Via>,
    heads: Vec<(Uuid, Point)>,
}

impl InFlight {
    /// The straight Tracks through `points`.
    fn track(&mut self, net: Uuid, layer: Uuid, width: Nm, points: &[Point]) {
        for w in points.windows(2) {
            let (from, to) = (w[0], w[1]);
            self.piece(net, layer, width, TrackGeometry::Line { from, to });
        }
    }

    /// One Track, unless it has no length.
    fn piece(&mut self, net: Uuid, layer: Uuid, width: Nm, geometry: TrackGeometry) {
        let (from, to) = geometry.ends();
        if from == to {
            return;
        }
        self.tracks.push(Track {
            uuid: track_id(self.tracks.len() as u128 + 1),
            locked: false,
            teardrop: true,
            layer,
            net: Some(net),
            width,
            geometry,
        });
    }

    fn via(&mut self, net: Uuid, at: Point, m: &RouteVia) {
        self.vias.push(Via {
            uuid: via_id(self.vias.len() as u128 + 1),
            locked: false,
            at,
            net: Some(net),
            diameter: m.diameter,
            hole: m.hole,
            span: m.span,
            mask: None,
            unused_layers: m.unused_layers,
            zone_connection: None,
            teardrop: true,
        });
    }
}

/// The in-flight Tracks are numbered down from `u128::MAX`, the Vias from half of it.
fn track_id(n: u128) -> Uuid {
    Uuid::v4_from_bits(u128::MAX - n)
}

fn via_id(n: u128) -> Uuid {
    Uuid::v4_from_bits((u128::MAX >> 1) - n)
}

/// The Track Tool's route `preview` on `net`, its corners rounded as it commits them.
fn route_in_flight(net: Uuid, preview: &Preview) -> InFlight {
    let mut out = InFlight::default();
    let mut lay = |leg: &Leg| {
        for geometry in leg.geometry() {
            out.piece(net, leg.layer, leg.width, geometry);
        }
    };
    for leg in &preview.legs {
        lay(leg);
    }
    // The current leg: what is placed, then the path to the cursor, which ends at the head.
    let mut placed = Leg {
        layer: preview.layer,
        width: preview.width,
        points: preview.placed.clone(),
        arcs: preview.placed_arcs.clone(),
    };
    let head = match &preview.proposed {
        Some(p) => p.look_ahead.last().or(p.place.last()),
        None => preview.ahead.last(),
    }
    .or(preview.placed.last())
    .copied();
    let mut vias: Vec<(Point, Vec<RouteVia>)> = preview.via_stacks.clone();
    match &preview.proposed {
        Some(p) => {
            if let (Some(change), Some(at)) = (&p.via, p.place.first()) {
                lay(&placed);
                let chain = change.chain_at(*at);
                for join in &chain.joins {
                    lay(&Leg::new(join.layer, join.width, join.points.to_vec()));
                }
                vias.extend(chain.centres);
            }
            let layer = p.via.as_ref().map_or(preview.layer, |c| c.to_layer);
            for (_, width, geometry) in rounded(preview, p).pieces {
                out.piece(net, layer, width, geometry);
            }
        }
        None => {
            placed.points.extend(preview.ahead.iter().skip(1));
            lay(&placed);
        }
    }
    for (at, members) in &vias {
        for m in members {
            out.via(net, *at, m);
        }
    }
    out.heads = head.map(|h| (net, h)).into_iter().collect();
    out
}

/// The Differential Pair Tool's route `preview`, both Nets.
fn pair_in_flight(preview: &PairPreview) -> InFlight {
    let mut out = InFlight::default();
    for (i, net) in preview.nets.into_iter().enumerate() {
        let track = preview.proposed.as_ref().map(|p| &p.tracks[i]);
        // The Layers the route has left at its Layer changes first.
        for (layer, width, points) in &preview.earlier[i] {
            out.track(net, *layer, *width, points);
        }
        let here = [
            Some(&preview.placed[i]),
            track.map(|t| &t.place),
            track.map(|t| &t.look_ahead),
        ];
        for points in here.into_iter().flatten() {
            out.track(net, preview.layer, preview.width, points);
        }
        let head = track
            .and_then(|t| t.look_ahead.last().or(t.place.last()))
            .or(preview.placed[i].last());
        out.heads.extend(head.map(|h| (net, *h)));
        for (at, m) in &preview.vias[i] {
            out.via(net, *at, m);
        }
    }
    out
}

/// A copy of the board to measure a route in flight on, kept while the Track or the
/// Differential Pair Tool routes. Building a copy's copper index on every move took 150 ms
/// on performance.md's large board; this copy and its index are made once per board state,
/// and each move only lays the in-flight Tracks and Vias again
/// ([`RouteBoard::measure_route`], [`RouteBoard::measure_pair`]).
#[derive(Default)]
pub struct RouteBoard {
    laid: Option<Laid>,
}

struct Laid {
    /// The board's history states the copy was made at: an edit makes a new copy.
    states: Vec<(reda_engine::model::Scope, u64)>,
    copy: Project,
    copper: Copper,
    /// How many in-flight Tracks lie on the copy, ([`track_id`]).
    tracks: u128,
    /// How many of the route's Vias lie on the copy ([`via_id`]).
    vias: u128,
}

impl std::fmt::Debug for RouteBoard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouteBoard")
            .field("tracks", &self.laid.as_ref().map(|l| l.tracks))
            .finish()
    }
}

impl RouteBoard {
    /// The gauge of the Track Tool's route in flight, `preview`, on `net`: the board with
    /// the route laid on it, measured; `None` when nothing covers the Net.
    pub fn measure_route(&mut self, shell: &Shell, net: Uuid, preview: &Preview) -> Option<Gauge> {
        // Only a covered Net is measured, so an uncovered route costs nothing.
        let member = gauge::member_for_net(shell.engine().project()?.pcb()?, net)?;
        let (pcb, meter) = self.meter(shell, route_in_flight(net, preview))?;
        gauge::gauge(pcb, &meter, member)
    }

    /// The pair route in flight, `preview`, measured: both Nets' copper as the next click
    /// would leave it (placed, proposed and the look-ahead tail) laid on the copy. The
    /// gauge measures the pair's member, each Net's distance left from its own head, and
    /// is `None` when nothing covers the pair; the readout is the pair's uncoupled length
    /// and skew there, as `pcb.diff_pair.list` gives them.
    pub fn measure_pair(
        &mut self,
        shell: &Shell,
        preview: &PairPreview,
    ) -> (Option<Gauge>, Option<super::route::pair::PairReadout>) {
        let Some((pcb, meter)) = self.meter(shell, pair_in_flight(preview)) else {
            return (None, None);
        };
        let gauge = gauge::member_for_net(pcb, preview.nets[0])
            .and_then(|member| gauge::gauge(pcb, &meter, member));
        let readout = pcb
            .diff_pair(preview.pair)
            .and_then(|pair| reda_engine::pcb::diff_pair::list::pair(pcb, &meter, pair))
            .map(|row| super::route::pair::PairReadout::of(&row));
        (gauge, readout)
    }

    /// The copy with `route` laid on it, and a Meter of it that measures each Net's
    /// distance left from its head.
    fn meter(&mut self, shell: &Shell, route: InFlight) -> Option<(&PcbDocument, Meter<'_>)> {
        let heads = route.heads.clone();
        if self.lay(shell, route).is_none() {
            self.laid = None;
        }
        let laid = self.laid.as_ref()?;
        let pcb = laid.copy.pcb()?;
        Some((pcb, Meter::new(pcb, &laid.copper).with_head(&heads)))
    }

    /// Lays `route` on the copy, in place of what the last move laid. A new copy is made
    /// when the board has changed.
    fn lay(&mut self, shell: &Shell, route: InFlight) -> Option<()> {
        let project = shell.engine().project()?;
        let document = project.pcb()?.uuid;
        let states = shell.engine().history().states();
        if self.laid.as_ref().is_none_or(|l| l.states != states) {
            // The index the Project keeps, copied: indexing the copy afresh costs 30
            // times as much.
            let copper = Copper::of_with_fonts(project, shell.engine().fonts())?;
            self.laid = Some(Laid {
                states,
                copy: project.clone(),
                copper: (*copper).clone(),
                tracks: 0,
                vias: 0,
            });
        }
        let laid = self.laid.as_mut()?;
        let InFlight { tracks, vias, .. } = route;
        let count = tracks.len() as u128;
        let via_count = vias.len() as u128;
        if count == 0 && laid.tracks == 0 && via_count == 0 && laid.vias == 0 {
            return Some(());
        }
        let mut tx = laid.copy.transaction();
        for (n, track) in (1..).zip(tracks) {
            let object = Object::Track(InDocument::new(document, track));
            if n <= laid.tracks {
                tx.replace(object).ok()?;
            } else {
                tx.insert(object).ok()?;
            }
        }
        for n in count + 1..=laid.tracks {
            tx.remove(track_id(n)).ok()?;
        }
        for (n, via) in (1..).zip(vias) {
            let object = Object::Via(InDocument::new(document, via));
            if n <= laid.vias {
                tx.replace(object).ok()?;
            } else {
                tx.insert(object).ok()?;
            }
        }
        for n in via_count + 1..=laid.vias {
            tx.remove(via_id(n)).ok()?;
        }
        let changes = tx.commit().ok()?;
        laid.tracks = count;
        laid.vias = via_count;
        laid.copper.apply(laid.copy.pcb()?, &changes);
        Some(())
    }
}

/// The gauge for copper of `net` on `project`'s board as it stands (a drag's preview).
pub fn of_board(
    project: &Project,
    fonts: &reda_engine::command::Fonts,
    net: Uuid,
) -> Option<Gauge> {
    let pcb = project.pcb()?;
    let member = gauge::member_for_net(pcb, net)?;
    let copper = Copper::of_with_fonts(project, fonts)?;
    let meter = Meter::new(pcb, &copper);
    gauge::gauge(pcb, &meter, member)
}

/// The gauge in force: the route's while the Track or the Differential Pair Tool routes,
/// the pattern's while the Tuning Tool places one, else a copper drag's.
pub fn current(shell: &Shell) -> Option<&Gauge> {
    if matches!(shell.tool(), Tool::Route | Tool::DiffPair) {
        return shell.router().gauge();
    }
    if shell.tool() == Tool::Tuning {
        return shell.tuner().gauge();
    }
    shell.pcb_tool().copper_drag()?.gauge()
}

/// A figure in its unit for the gauge: mm to 2 places, mil to 1, ps to 1.
pub fn figure(v: i64, time: bool, units: Units) -> String {
    let (number, unit) = number(v, time, units);
    format!("{number} {unit}")
}

/// A figure's number and unit, apart.
pub fn number(v: i64, time: bool, units: Units) -> (String, &'static str) {
    if time {
        return (format!("{:.1}", v as f64 / 1e3), "ps");
    }
    match units {
        Units::Mm => (format!("{:.2}", v as f64 / 1e6), "mm"),
        Units::Mil => (format!("{:.1}", v as f64 / 25_400.0), "mil"),
    }
}

/// `v` with its sign as a word apart: "− 0.50", "+ 1.20".
fn signed(v: i64, time: bool, units: Units) -> String {
    let sign = if v < 0 { "−" } else { "+" };
    format!("{sign} {}", number(v.abs(), time, units).0)
}

/// The figure as the gauge and the tag show it: `≈` first when estimated.
fn current_text(scale: &Scale, estimated: bool, units: Units) -> String {
    let mark = if estimated { "≈" } else { "" };
    match scale.current {
        Some(v) => format!("{mark}{}", figure(v, scale.time, units)),
        None => tr!("gauge-unknown"),
    }
}

/// What sets an end of the window, as the gauge names it under that end.
pub fn source_text(source: &Source, time: bool, units: Units) -> String {
    match source {
        Source::Record {
            owner: Owner::NetClass,
            name,
        } => tr!("gauge-record-class", name = name.as_str()),
        Source::Record { name, .. } => tr!("gauge-record", name = name.as_str()),
        Source::Group {
            group,
            reference,
            tolerance,
            offset,
            target,
            bound,
        } => {
            let mut text = tr!(
                "gauge-group",
                group = group.as_str(),
                reference = reference.as_str()
            );
            match bound {
                Bound::Min => text += &format!(" {}", signed(-tolerance, time, units)),
                Bound::Max if *target => text += &format!(" {}", signed(*tolerance, time, units)),
                Bound::Max => {}
            }
            if *offset != 0 {
                text += &format!(" {}", signed(*offset, time, units));
            }
            text
        }
        Source::Skew { pair, partner } => tr!(
            "gauge-skew",
            pair = pair.as_str(),
            partner = partner.as_str()
        ),
    }
}

fn line(scale: &Scale, estimated: bool) -> widgets::GaugeLine {
    let f = |v: Option<i64>| v.map(|v| v as f64);
    widgets::GaugeLine {
        lowest: f(scale.lowest),
        highest: f(scale.highest),
        min: f(scale.min.as_ref().map(|e| e.value)),
        max: f(scale.max.as_ref().map(|e| e.value)),
        aim: f(scale.aim),
        current: f(scale.current),
        estimated,
    }
}

fn end(word: String, end: &Option<End>, time: bool, units: Units) -> Option<widgets::GaugeEnd> {
    end.as_ref().map(|e| widgets::GaugeEnd {
        word,
        value: number(e.value, time, units).0,
        source: source_text(&e.source, time, units),
    })
}

/// The window of `s` in words, open at an end nothing sets; `None` with neither end.
pub fn window_text(s: &Scale, units: Units) -> Option<String> {
    let figure = |e: &End| figure(e.value, s.time, units);
    match (&s.min, &s.max) {
        (Some(lo), Some(hi)) => Some(format!(
            "{} – {}",
            number(lo.value, s.time, units).0,
            figure(hi)
        )),
        (Some(lo), None) => Some(format!("≥ {}", figure(lo))),
        (None, Some(hi)) => Some(format!("≤ {}", figure(hi))),
        (None, None) => None,
    }
}

/// What the docked gauge shows for `g`, worded.
pub fn view(g: &Gauge, units: Units) -> widgets::GaugeView {
    let s = &g.main;
    let second = g.second.as_ref().map(|s2| {
        let window = window_text(s2, units).unwrap_or_default();
        widgets::GaugeSecond {
            rule: if s2.time {
                tr!("gauge-time-rule")
            } else {
                tr!("gauge-length-rule")
            },
            figure: current_text(s2, g.estimated, units),
            window: tr!("gauge-in-window", window = window.as_str()),
            line: line(s2, g.estimated),
        }
    });
    widgets::GaugeView {
        name: tr!("gauge-name", member = g.name.as_str()),
        figure: current_text(s, g.estimated, units),
        estimated: g.estimated.then(|| tr!("gauge-estimated")),
        aim: s.aim.map(|a| (tr!("gauge-aim"), figure(a, s.time, units))),
        line: line(s, g.estimated),
        min: end(tr!("gauge-min"), &s.min, s.time, units),
        max: end(tr!("gauge-max"), &s.max, s.time, units),
        second,
    }
}

/// How far the figure is from the aim: "−3.63 to aim".
pub fn to_aim(g: &Gauge, units: Units) -> Option<String> {
    let s = &g.main;
    let by = s.current? - s.aim?;
    let sign = if by < 0 { "−" } else { "+" };
    let by = format!("{sign}{}", number(by.abs(), s.time, units).0);
    Some(tr!("gauge-to-aim", by = by.as_str()))
}

/// The readout strip's figures for `g` while the gauge is hidden: the figure, the aim and
/// the window, as text. With the gauge docked the strip leaves them out.
pub fn strip_figures(g: &Gauge, units: Units) -> Vec<Figure> {
    let s = &g.main;
    let label = if s.time {
        tr!("route-bar-delay")
    } else {
        tr!("route-bar-length")
    };
    let mut current = Figure::readout(label, current_text(s, g.estimated, units));
    if g.estimated {
        current = current.mark(super::routing_bar::strip::Mark::Estimated);
    }
    let mut out = vec![current];
    if let Some(aim) = s.aim {
        out.push(Figure::readout(
            tr!("route-bar-aim"),
            figure(aim, s.time, units),
        ));
    }
    out.extend(window_text(s, units).map(|w| Figure::readout(tr!("route-bar-window"), w)));
    out
}

/// The figure in words, for a routing Tool's card: "40.84 mm now · 1.28 mm short of the
/// window", and whether it is inside the window.
pub fn words(g: &Gauge, units: Units) -> (bool, String) {
    let s = &g.main;
    let now = tr!(
        "gauge-now",
        figure = current_text(s, g.estimated, units).as_str()
    );
    let Some(current) = s.current else {
        return (false, now);
    };
    let by = |v: i64| figure(v, s.time, units);
    let verdict = match (&s.min, &s.max) {
        (Some(lo), _) if current < lo.value => {
            tr!("gauge-short", by = by(lo.value - current).as_str())
        }
        (_, Some(hi)) if current > hi.value => {
            tr!("gauge-over", by = by(current - hi.value).as_str())
        }
        (None, None) => return (true, now),
        _ => tr!("gauge-inside"),
    };
    (s.inside(), format!("{now} · {verdict}"))
}

/// [`words`] for a placed pattern: one aimed by a typed value or a member with no window
/// round it is judged by its aim, to the figure's last shown digit.
pub fn words_to_aim(g: &Gauge, units: Units) -> (bool, String) {
    let s = &g.main;
    let (inside, text) = words(g, units);
    let (None, None, Some(current), Some(aim)) = (&s.min, &s.max, s.current, s.aim) else {
        return (inside, text);
    };
    let by = |v: i64| figure(v, s.time, units);
    let verdict = match current - aim {
        off if by(off.abs()) == by(0) => {
            return (true, format!("{text} · {}", tr!("gauge-at-aim")));
        }
        off if off < 0 => tr!("gauge-under-aim", by = by(-off).as_str()),
        off => tr!("gauge-over-aim", by = by(off).as_str()),
    };
    (false, format!("{text} · {verdict}"))
}

/// Whether the gauge is shown docked and at the cursor: there is one, and `Shift+M` has
/// not hidden it.
pub fn shown(shell: &Shell) -> Option<&Gauge> {
    current(shell).filter(|_| shell.preferences().pcb.route.show_gauge)
}

/// Draws the cursor tag, and during a drag the gauge in a bar of its own where the
/// Routing Bar sits.
pub fn show(ui: &Ui, shell: &Shell, input: &CanvasInputs) {
    let Some(g) = shown(shell) else {
        return;
    };
    let units = shell.board_view().units;
    let t = ui.tokens();
    let id = input.response.id;
    let cursor = match shell.tool() {
        Tool::Route | Tool::DiffPair => shell
            .router()
            .snap()
            .map(|s| input.screen_point((s.at.x.0 as f64, s.at.y.0 as f64))),
        _ => ui.ctx().pointer_hover_pos(),
    };
    if let Some(cursor) = cursor {
        let figure = current_text(&g.main, g.estimated, units);
        let passes = g.main.inside();
        let to_aim = to_aim(g, units);
        egui::Area::new(id.with("gauge-tag"))
            .order(Order::Middle)
            .fixed_pos(cursor + TAG_OFFSET)
            .pivot(Align2::LEFT_BOTTOM)
            .interactable(false)
            .show(ui.ctx(), |ui| {
                widgets::bar_frame(&t).show(ui, |ui| {
                    widgets::gauge_tag(ui, &tr!("gauge-tag"), &figure, passes, to_aim.as_deref());
                });
            });
    }
    // The routing Tools dock it in their Routing Bar.
    if !matches!(shell.tool(), Tool::Route | Tool::DiffPair | Tool::Tuning) {
        let anchor = crate::bars::draw::tool_bar_anchor(
            input.rect,
            super::layer_control::strip_inset(ui, shell),
        );
        docked_alone(ui, id.with("gauge-bar"), anchor, &view(g, units));
    }
}

/// The gauge in a bar of its own, pivoted on its bottom centre at `anchor`.
fn docked_alone(ui: &Ui, id: Id, anchor: egui::Pos2, view: &widgets::GaugeView) {
    let t = ui.tokens();
    egui::Area::new(id)
        .order(Order::Middle)
        .fixed_pos(anchor)
        .pivot(Align2::CENTER_BOTTOM)
        .interactable(false)
        .show(ui.ctx(), |ui| {
            widgets::bar_frame(&t).show(ui, |ui| {
                widgets::gauge_docked(ui, view);
            });
        });
}
