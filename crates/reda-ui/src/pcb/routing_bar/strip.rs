//! The Routing Bar's upper tier, the readout strip:
//! what is being routed, then each figure with a small label above it. A figure that a key
//! changes is a button that runs that key's Command. Marks are words in the label line,
//! and a figure over its limit is in the warning colour with the limit after a slash.
//!
//! [`Strip`] is what a routing Tool shows, built from its state ([`track`] for the Track
//! Tool, [`pair`] for the Differential Pair Tool); [`show`] draws it. Later Tools add their
//! own builders.

use egui::Ui;
use reda_engine::model::geom::{Nm, Point};
use reda_engine::model::{PcbDocument, Uuid};
use reda_engine::pcb::route::WidthMode;

use crate::bars::draw::{self, Cx, Invocation};
use crate::bars::{Action, Binding};
use crate::shell::Shell;
use crate::tr;
use crate::widgets::{self, Ink};

/// What a routing Tool's readout strip shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    /// What is being routed, and where: "SIG · Top".
    pub subject: String,
    pub figures: Vec<Figure>,
}

/// One labelled figure.
#[derive(Clone, Debug, PartialEq)]
pub struct Figure {
    pub label: String,
    /// Words after the label, in the label line.
    pub marks: Vec<Mark>,
    pub value: String,
    /// The Preset its key runs, which a click on the value runs too; `None` for a figure
    /// that is only read.
    pub runs: Option<&'static str>,
    /// The mode the value follows ("preferred"), with the Preset that steps it.
    pub mode: Option<(String, &'static str)>,
    /// The limit the value runs against.
    pub limit: Option<Limit>,
}

/// A figure's limit: "/ 5.00 mm" after the value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limit {
    pub text: String,
    /// The value is over it: shown in the warning colour.
    pub over: bool,
}

/// A mark on a figure, written as words in its label line.
#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    /// The value comes from this Impedance Profile.
    Profile(String),
    /// The Focus is in this Rule Area.
    Area(String),
    /// The value comes from the Net's routing memory; `clear` forgets it, and `name` is
    /// its clear button's.
    Remembered { clear: Invocation, name: String },
    /// The Net's Impedance Profile does not cover this Layer.
    NotImpedanceControlled,
    /// The figure holds a Manhattan estimate of what is not routed yet.
    Estimated,
}

impl Mark {
    /// The words the label line shows.
    pub fn word(&self) -> widgets::Word {
        match self {
            Mark::Profile(name) => widgets::word(name, Ink::Accent),
            Mark::Area(name) => {
                widgets::word(tr!("route-bar-in-area", area = name.as_str()), Ink::Plain)
            }
            Mark::Remembered { .. } => widgets::word(tr!("route-bar-remembered"), Ink::Accent),
            Mark::NotImpedanceControlled => {
                widgets::word(tr!("route-bar-not-impedance-controlled"), Ink::Warning)
            }
            Mark::Estimated => widgets::word(tr!("gauge-estimated"), Ink::Muted),
        }
    }
}

impl Figure {
    /// A figure that a key changes: a click on it runs `runs`, the key's Preset.
    pub fn new(label: impl Into<String>, value: impl Into<String>, runs: &'static str) -> Figure {
        Figure {
            label: label.into(),
            marks: Vec::new(),
            value: value.into(),
            runs: Some(runs),
            mode: None,
            limit: None,
        }
    }

    /// A figure that is only read, such as a running length.
    pub fn readout(label: impl Into<String>, value: impl Into<String>) -> Figure {
        Figure {
            runs: None,
            ..Figure::new(label, value, "")
        }
    }

    /// The value follows `mode`, which the Preset `steps` changes.
    pub fn mode(mut self, mode: impl Into<String>, steps: &'static str) -> Figure {
        self.mode = Some((mode.into(), steps));
        self
    }

    pub fn mark(mut self, mark: Mark) -> Figure {
        self.marks.push(mark);
        self
    }

    /// The value runs against `limit`; `over` when it is past it.
    pub fn limit(mut self, limit: impl Into<String>, over: bool) -> Figure {
        self.limit = Some(Limit {
            text: limit.into(),
            over,
        });
        self
    }

    /// The colour of its value: the warning colour over its limit.
    pub fn ink(&self) -> Ink {
        if self.limit.as_ref().is_some_and(|l| l.over) {
            Ink::Warning
        } else {
            Ink::Plain
        }
    }
}

/// The Track Tool's strip while a route is in flight: Net and Layer, the width and its
/// mode, the Via size and its mode, and the arc radius in `45_arc` and `90_arc`; with the
/// gauge hidden, its figure, aim and window.
pub fn track(shell: &Shell) -> Option<Strip> {
    let router = shell.router();
    let preview = shell.route_preview()?;
    let pcb = shell.engine().project()?.pcb()?;
    let units = shell.board_view().units;
    let length = |n: Nm| super::super::view::format_length(n, units);
    let net = preview
        .net
        .and_then(|n| pcb.net(n))
        .map_or_else(|| tr!("route-bar-no-net"), |n| n.name.clone());
    let layer = pcb
        .layers()
        .layer(preview.layer)
        .map(|l| super::super::layer_control::chip_name(pcb, l))
        .unwrap_or_default();
    // The width where the Focus is: across a Rule Area's edge, the new side's.
    let shown = (preview.proposed.as_ref())
        .and_then(|p| p.widths.last().copied().or(p.leg_width))
        .unwrap_or(preview.width);
    let mut width = Figure::new(tr!("route-bar-width"), length(shown), WIDTH)
        .mode(mode_word(router.width_mode(shell)), WIDTH_MODE);
    // A remembered width wins over the profile's, so it is marked as remembered and not
    // with the profile's name.
    let remembered_width = router.width_remembered(shell);
    if let Some(net) = remembered_width {
        width = width.mark(remembered(net, "width", tr!("route-bar-clear-remembered")));
    }
    let head = preview.ahead.last().or(preview.placed.last()).copied();
    width.marks.extend(width_marks(
        pcb,
        [preview.net],
        preview.layer,
        head,
        remembered_width.is_some(),
    ));
    let mut figures = vec![width];
    if let Some((diameter, hole)) = router.via_size_shown(shell) {
        let diameter = length(diameter);
        let number = diameter
            .rsplit_once(' ')
            .map_or(diameter.as_str(), |(n, _)| n);
        let mut via = Figure::new(
            tr!("route-bar-via"),
            format!("{number} / {}", length(hole)),
            VIA,
        )
        .mode(mode_word(router.via_mode()), VIA_MODE);
        if let Some(net) = router.via_remembered(shell) {
            via = via.mark(remembered(
                net,
                "via",
                tr!("route-bar-clear-remembered-via"),
            ));
        }
        figures.push(via);
    }
    // The arc radius in the arc Corner modes: the Preference, which `,` and `.` step.
    if router.corner().rounds() {
        let radius = shell.preferences().pcb.route.arc_radius.0;
        figures.push(Figure::new(
            tr!("route-bar-arc-radius"),
            length(radius),
            ARC_RADIUS_UP,
        ));
    }
    // With the gauge docked the strip does not repeat its figures; hidden, it gives them.
    if let Some(g) = router.gauge()
        && !shell.preferences().pcb.route.show_gauge
    {
        figures.extend(super::super::gauge::strip_figures(g, units));
    }
    Some(Strip {
        subject: tr!(
            "route-bar-subject",
            net = net.as_str(),
            layer = layer.as_str()
        ),
        figures,
    })
}

/// The "remembered" mark of a value `field` (`width` or `via`) of `net`'s memory, whose
/// clear button empties it with `pcb.net.set_routing`.
fn remembered(net: Uuid, field: &str, name: String) -> Mark {
    let mut params = serde_json::json!({ "nets": [net] });
    params[field] = serde_json::Value::Null;
    Mark::Remembered {
        clear: ("pcb.net.set_routing".to_owned(), params),
        name,
    }
}

/// The marks of a route's width, the same for every routing Tool: the Impedance Profile
/// its Nets follow, then the Rule Area the Focus is in.
/// `head` is where the route's head is, `None` before it has one; `remembered` says the
/// width comes from the Net's memory, which wins over a profile's.
fn width_marks(
    pcb: &PcbDocument,
    nets: impl IntoIterator<Item = Option<Uuid>>,
    layer: Uuid,
    head: Option<Point>,
    remembered: bool,
) -> Vec<Mark> {
    impedance_mark(pcb, nets, layer, head)
        .filter(|m| !remembered || *m == Mark::NotImpedanceControlled)
        .into_iter()
        .chain(head.and_then(|at| area_mark(pcb, at)))
        .collect()
}

/// "Not impedance-controlled" where a profile one of `nets` follows leaves `layer` out;
/// the profile's name where all of them follow the same one; else none. Judged at `head`,
/// inside any Rule Areas there.
fn impedance_mark(
    pcb: &PcbDocument,
    nets: impl IntoIterator<Item = Option<Uuid>>,
    layer: Uuid,
    head: Option<Point>,
) -> Option<Mark> {
    use reda_engine::model::RuleKind;
    use reda_engine::pcb::impedance::rules::{Control, control};
    let areas = head.map_or_else(Vec::new, |at| {
        reda_engine::pcb::rules::place::Areas::named_by(
            pcb,
            &[RuleKind::TrackWidth, RuleKind::DiffPair],
        )
        .at(at)
    });
    let controls: Vec<_> = nets
        .into_iter()
        .map(|net| control(pcb, net, layer, &areas))
        .collect();
    if controls
        .iter()
        .any(|c| matches!(c, Some(Control::Uncovered { .. })))
    {
        return Some(Mark::NotImpedanceControlled);
    }
    let name = |c: &Option<Control<'_>>| match c {
        Some(Control::Covered { profile, .. }) => Some(profile.name.clone()),
        _ => None,
    };
    let first = name(controls.first()?)?;
    controls
        .iter()
        .all(|c| name(c).as_ref() == Some(&first))
        .then_some(Mark::Profile(first))
}

/// The Rule Area the Focus is in: the highest
/// ranked one at `at` that a record of a kind the route reads names (width, pair, clearance
/// or Via size), as it sets what the route takes there.
pub(crate) fn area_mark(pcb: &PcbDocument, at: Point) -> Option<Mark> {
    use reda_engine::model::RuleKind;
    let areas = reda_engine::pcb::rules::place::Areas::named_by_cached(
        pcb,
        &[
            RuleKind::TrackWidth,
            RuleKind::DiffPair,
            RuleKind::Clearance,
            RuleKind::ViaSize,
            RuleKind::MicroviaSize,
        ],
    );
    let area = *areas.at(at).first()?;
    Some(Mark::Area(pcb.rule_area(area)?.name.clone()))
}

/// `Shift+W`: the width chooser.
const WIDTH: &str = "pcb.route.chooser:width";
/// `3`: the next width mode.
const WIDTH_MODE: &str = "pcb.route.mode:width_mode";
/// The pair Tool's gap chooser, which no key opens.
const GAP: &str = "pcb.route.chooser:gap";
/// `Shift+6` in the pair Tool: the next gap mode.
const GAP_MODE: &str = "pcb.route.mode:gap_mode";
/// `.`: the next larger arc radius.
const ARC_RADIUS_UP: &str = "pcb.route.arc_radius:up";
/// `Shift+V`: the Via size chooser.
const VIA: &str = "pcb.route.chooser:via";
/// `4`: the next Via size mode.
const VIA_MODE: &str = "pcb.route.mode:via_size";

/// A width or Via size mode as the strip writes it: "preferred".
fn mode_word(mode: WidthMode) -> String {
    match mode {
        WidthMode::Min => tr!("route-chooser-min"),
        WidthMode::Preferred => tr!("route-chooser-preferred"),
        WidthMode::Max => tr!("route-chooser-max"),
        WidthMode::User => tr!("route-bar-user"),
    }
}

/// The bar action that runs the Preset `preset`.
fn action(preset: &'static str) -> Action {
    Action {
        id: format!("route_bar.{preset}"),
        binding: Binding::Preset(preset.to_owned()),
        title: None,
        icon: None,
    }
}

/// Draws `strip` in a row of the bar; returns what was clicked: a figure's key, or a
/// mark's clear button.
pub fn show(ui: &mut Ui, cx: &Cx<'_>, strip: &Strip) -> Option<Invocation> {
    let mut clicked = None;
    widgets::readout_figure(ui, &tr!("route-bar-routing"), &[], None, |ui| {
        ui.add(widgets::bar_value(&strip.subject).strong().readout());
    });
    for figure in &strip.figures {
        let words: Vec<widgets::Word> = figure.marks.iter().map(Mark::word).collect();
        let (clear, name) = figure
            .marks
            .iter()
            .find_map(|m| match m {
                Mark::Remembered { clear, name } => Some((clear.clone(), name.as_str())),
                _ => None,
            })
            .unzip();
        let (cleared, hit) = widgets::readout_figure(ui, &figure.label, &words, name, |ui| {
            figure_values(ui, cx, figure)
        });
        if cleared.is_some_and(|r| r.clicked()) {
            clicked = clear;
        }
        clicked = clicked.or(hit);
    }
    clicked
}

/// A figure's value, its limit and its mode word.
fn figure_values(ui: &mut Ui, cx: &Cx<'_>, figure: &Figure) -> Option<Invocation> {
    let mut value = widgets::bar_value(&figure.value).ink(figure.ink());
    if let Some(limit) = &figure.limit {
        value = value.limit(&limit.text, limit.over);
    }
    let mut clicked = match figure.runs {
        Some(preset) => draw::figure_button(ui, cx, &action(preset), value, &figure.value),
        None => {
            ui.add(value.readout());
            None
        }
    };
    if let Some((mode, steps)) = &figure.mode {
        let word = widgets::bar_value(mode).small().ink(Ink::Muted);
        clicked = clicked.or(draw::figure_button(ui, cx, &action(steps), word, mode));
    }
    clicked
}

/// The Differential Pair Tool's strip while a pair is in flight: the pair and Layer, the
/// width both Tracks share and its mode, the gap and its mode, the Via size, and the
/// running uncoupled length and skew against their limits, in the warning colour over
/// one; with the gauge hidden, its figure, aim and window.
pub fn pair(shell: &Shell) -> Option<Strip> {
    use crate::pcb::route::pair::Dimension;
    let router = shell.router();
    let preview = router.pair_preview()?;
    let pcb = shell.engine().project()?.pcb()?;
    let units = shell.board_view().units;
    let length = |n: Nm| super::super::view::format_length(n, units);
    let name = pcb
        .diff_pair(preview.pair)
        .map(|p| p.name.clone())
        .unwrap_or_default();
    let layer = pcb
        .layers()
        .layer(preview.layer)
        .map(|l| super::super::layer_control::chip_name(pcb, l))
        .unwrap_or_default();
    let mut width = Figure::new(tr!("route-bar-width"), length(preview.width), WIDTH).mode(
        mode_word(router.pair_mode(shell, Dimension::Width)),
        WIDTH_MODE,
    );
    let head = (preview.proposed.as_ref())
        .and_then(|p| p.look_ahead.last().or(p.place.last()))
        .or(preview.placed[0].last())
        .copied();
    let nets = preview.nets.map(Some);
    width.marks = width_marks(pcb, nets, preview.layer, head, false);
    let mut figures = vec![
        width,
        Figure::new(tr!("route-bar-gap"), length(preview.gap), GAP)
            .mode(mode_word(router.pair_mode(shell, Dimension::Gap)), GAP_MODE),
    ];
    // Both Vias' size; `4` and `Shift+V` reach the pair with its Layer changes.
    if let Some((diameter, hole)) = router.pair_via_size(shell) {
        let diameter = length(diameter);
        let number = diameter
            .rsplit_once(' ')
            .map_or(diameter.as_str(), |(n, _)| n);
        figures.push(Figure::readout(
            tr!("route-bar-via"),
            format!("{number} / {}", length(hole)),
        ));
    }
    // The running figures to the gauge's places, as its own figures show.
    if let Some(r) = router.pair_readout() {
        let run_length = |n: Nm| super::super::gauge::figure(n.0, false, units);
        let mut uncoupled = Figure::readout(tr!("route-bar-uncoupled"), run_length(r.uncoupled));
        if let Some(max) = r.uncoupled_max {
            uncoupled = uncoupled.limit(run_length(max), r.uncoupled_over());
        }
        let figure = |v: i64| super::super::gauge::figure(v, r.skew_time, units);
        let mut skew = Figure::readout(
            tr!("route-bar-skew"),
            r.skew.map_or_else(|| tr!("gauge-unknown"), figure),
        );
        if let Some(max) = r.skew_max {
            skew = skew.limit(figure(max), r.skew_over());
        }
        figures.extend([uncoupled, skew]);
    }
    if let Some(g) = router.gauge()
        && !shell.preferences().pcb.route.show_gauge
    {
        figures.extend(super::super::gauge::strip_figures(g, units));
    }
    Some(Strip {
        subject: tr!(
            "route-bar-subject",
            net = name.as_str(),
            layer = layer.as_str()
        ),
        figures,
    })
}

/// `B` and `Shift+B`, and `Mod+B` in the Multi-Track Tool: the Bundle's spacing a grid
/// step closer, and from the rule.
const SPACING_UP: &str = "pcb.route.mode:spacing_up";
const SPACING_RULE: &str = "pcb.route.mode:spacing_rule";

/// The Multi-Track Tool's strip: the Bundle's Layer and its Track count, picked or in
/// flight; then the spacing and its mode (or that it was picked up), the width mode every
/// Track follows with the widths it gives, and the Vias' size. Read from the route in
/// flight: nothing is measured on a board copy.
pub fn bundle(shell: &Shell) -> Option<Strip> {
    use reda_engine::pcb::route::bundle::sizing::SpacingMode;
    let router = shell.router();
    let preview = router.bundle_preview()?;
    let pcb = shell.engine().project()?.pcb()?;
    let units = shell.board_view().units;
    let length = |n: Nm| super::super::view::format_length(n, units);
    let layer = pcb
        .layers()
        .layer(preview.layer)
        .map(|l| super::super::layer_control::chip_name(pcb, l))
        .unwrap_or_default();
    let mut figures = vec![Figure::readout(
        tr!("route-bar-tracks"),
        tr!("route-bar-track-count", count = preview.starts.len() as i64),
    )];
    if let Some(r) = router.bundle_readout(shell).filter(|_| preview.routing) {
        let mode = match (r.picked, r.spacing_mode) {
            (true, _) => tr!("route-bar-picked-up"),
            (false, SpacingMode::Rule) => tr!("route-bar-rule"),
            (false, SpacingMode::User) => tr!("route-bar-user"),
        };
        figures.push(
            Figure::new(tr!("route-bar-spacing"), length(r.spacing), SPACING_UP)
                .mode(mode, SPACING_RULE),
        );
        let least = r.widths.iter().min().copied().unwrap_or_default();
        let most = r.widths.iter().max().copied().unwrap_or_default();
        let widths = if least == most {
            length(least)
        } else {
            let low = length(least);
            let low = low.rsplit_once(' ').map_or(low.as_str(), |(n, _)| n);
            format!("{low}–{}", length(most))
        };
        let mut width = Figure::readout(tr!("route-bar-width"), widths)
            .mode(mode_word(r.width_mode), WIDTH_MODE);
        let head = (preview.proposed.as_ref())
            .and_then(|p| p.look_ahead.last().or(p.place.last()))
            .or(preview.placed.first().and_then(|t| t.last()))
            .copied();
        let nets = preview.starts.iter().map(|s| Some(s.net));
        width.marks = width_marks(pcb, nets, preview.layer, head, false);
        figures.push(width);
        if let Some((diameter, hole)) = r.via {
            let diameter = length(diameter);
            let number = diameter
                .rsplit_once(' ')
                .map_or(diameter.as_str(), |(n, _)| n);
            figures.push(Figure::readout(
                tr!("route-bar-via"),
                format!("{number} / {}", length(hole)),
            ));
        }
    }
    Some(Strip {
        subject: tr!(
            "route-bar-subject",
            net = tr!("route-bar-bundle").as_str(),
            layer = layer.as_str()
        ),
        figures,
    })
}

/// `,` `.`, `3` `4` and `1` `2` in the Tuning Tool.
const AMPLITUDE_UP: &str = "pcb.tuning.mode:amplitude_up";
const SPACE_UP: &str = "pcb.tuning.mode:space_up";
const MITER_UP: &str = "pcb.tuning.mode:miter_up";

/// The Tuning Tool's strip: what is tuned and on which Layer once a Track is picked, the
/// shape's settings (a figure a key steps runs that key), then the member's figure, the
/// aim and the window. With the gauge docked the strip still gives these: the Tuning Tool
/// is the exception.
pub fn tuning(shell: &Shell) -> Option<Strip> {
    use reda_engine::model::TuningSettings;
    let tuner = shell.tuner();
    let pcb = shell.engine().project()?.pcb()?;
    let units = shell.board_view().units;
    let length = |n: Nm| super::super::view::format_length(n, units);
    let settings = tuner
        .laid_settings()
        .copied()
        .unwrap_or_else(|| super::super::tuning::record(shell).current());
    let mut figures = Vec::new();
    match settings {
        TuningSettings::Accordion(s) => {
            figures.push(Figure::new(
                tr!("tuning-bar-amplitude"),
                length(s.amplitude.max),
                AMPLITUDE_UP,
            ));
            figures.push(Figure::new(
                tr!("tuning-bar-space"),
                length(s.space),
                SPACE_UP,
            ));
            figures.push(Figure::new(
                tr!("tuning-bar-miter"),
                format!("{} %", s.miter),
                MITER_UP,
            ));
        }
        TuningSettings::Trombone(s) => {
            figures.push(Figure::new(
                tr!("tuning-bar-space"),
                length(s.space),
                SPACE_UP,
            ));
            figures.push(Figure::new(
                tr!("tuning-bar-miter"),
                format!("{} %", s.miter),
                MITER_UP,
            ));
        }
        TuningSettings::Sawtooth(s) => {
            figures.push(Figure::new(
                tr!("tuning-bar-height"),
                length(s.height.max),
                AMPLITUDE_UP,
            ));
            figures.push(Figure::readout(
                tr!("tuning-bar-tooth"),
                length(s.tooth_width),
            ));
        }
    }
    let subject = match tuner.picked() {
        Some(picked) => {
            let layer = pcb
                .layers()
                .layer(picked.track.layer)
                .map(|l| super::super::layer_control::chip_name(pcb, l))
                .unwrap_or_default();
            tr!(
                "route-bar-subject",
                net = picked.aim.name.as_str(),
                layer = layer.as_str()
            )
        }
        None => tr!("tuning-bar-pick"),
    };
    if let Some(g) = tuner.gauge() {
        figures.extend(super::super::gauge::strip_figures(g, units));
    }
    // A pair member's skew, as the pattern in flight leaves it: each corner makes the outer
    // Track longer, and One Track tunes it.
    if let Some((skew, max, time)) = tuner.skew() {
        let figure = |v: i64| super::super::gauge::figure(v, time, units);
        let mut shown = Figure::readout(tr!("route-bar-skew"), figure(skew));
        if let Some(max) = max {
            shown = shown.limit(figure(max), skew > max);
        }
        figures.push(shown);
    }
    Some(Strip { subject, figures })
}
