//! A routing Tool in Properties: the Differential
//! Pair, Multi-Track and Tuning Tools. One Preference,
//! `pcb.properties.tool_layout`, picks one of two layouts for all three:
//!
//! - **`summary`** (prototype `props-*` variant B): the Tool's name, then a summary card
//!   with what is being routed, a drawing of it and its live figures as bar meters
//!   ([`Head`]), then the settings as collapsible sections of form rows, with drawn tile
//!   pickers.
//! - **`compact`** (variant C): the Tool's name with what is routed as a badge, the same
//!   figures as one-line meters (a status strip), then tabs of two-column cells
//!   ([`widgets::cells`]), each tab short enough to need no scrolling.
//!
//! The live figures are the ones the Tool already measured for the Routing Bar; this
//! module reads them and measures nothing. The obstacle mode and smoothing are not here:
//! they are on the Routing Bar ([`crate::pcb::routing_bar`]). The Track Tool has no
//! options here.
//!
//! A Tool's own file ([`pair`], [`multi`]) builds a [`Head`] and its settings for each layout from
//! the shared pieces here: [`summary`] and [`compact`] lay them out; [`mode_dropdown`],
//! [`length_field`] and [`pattern_tiles`] are the controls.

mod drawings;
mod multi;
pub(super) mod pair;
pub(super) mod tuning;
mod tuning_art;

use egui::{Align, Id, Layout, Ui, vec2};
use reda_engine::model::geom::Nm;
use reda_engine::pcb::route::WidthMode;
use serde_json::{Value, json};

use super::{Out, draft_number_field, parse_length, units};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tools::Tool;
use crate::{tr, widgets};

/// The options of the running routing Tool in its layout, or `None` for other Tools.
pub(super) fn tool_options(ui: &mut Ui, shell: &Shell) -> Option<Vec<Out>> {
    if !shell.board_is_active() {
        return None;
    }
    let layout = shell.preferences().pcb.properties.tool_layout;
    match shell.tool() {
        Tool::DiffPair => Some(pair::show(ui, shell, layout)),
        Tool::MultiTrack => Some(multi::show(ui, shell, layout)),
        Tool::Tuning => Some(tuning::show(ui, shell, layout)),
        _ => None,
    }
}

/// Draws what is routed across the `Ui`'s width, on the well's fill when told to.
pub(super) type Drawing<'a> = Box<dyn FnOnce(&mut Ui, bool) + 'a>;

/// The card's top part and the status strip: what is routed, its drawing and its figures.
pub(super) struct Head<'a> {
    /// The Tool's name.
    pub tool: String,
    /// What is being routed and on which Layer, while a route is in flight.
    pub subject: Option<(String, String)>,
    /// What the card says with nothing in flight.
    pub idle: String,
    /// The live figures, while a route is in flight.
    pub figures: Vec<widgets::MeterFigure>,
    /// Draws what is routed across the width given, `height` tall.
    pub drawing: Drawing<'a>,
    /// The length gauge, narrow, whenever the Routing Bar docks one.
    pub gauge: Option<CardGauge>,
}

/// The length gauge as a Tool's card shows it: the narrow gauge and its figure in words.
pub(super) struct CardGauge {
    pub view: widgets::GaugeView,
    pub passes: bool,
    pub words: String,
}

/// The gauge the Routing Bar docks now, for the card; `None` where it docks none.
pub(super) fn card_gauge(shell: &Shell) -> Option<CardGauge> {
    let g = crate::pcb::gauge::shown(shell)?;
    let units = units(shell);
    let (passes, words) = crate::pcb::gauge::words(g, units);
    Some(CardGauge {
        view: crate::pcb::gauge::view(g, units),
        passes,
        words,
    })
}

/// The narrow gauge and, under it, its figure in words led by a pass or fail mark.
pub(super) fn gauge_block(ui: &mut Ui, g: &CardGauge) {
    let t = ui.tokens();
    widgets::gauge_panel(ui, &g.view);
    let ink = if g.passes {
        t.color.success.text
    } else {
        t.color.error.text
    };
    ui.horizontal_wrapped(|ui| {
        // A tick inside the window, a cross outside it, drawn: the fonts have neither.
        let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
        let r = rect.shrink(1.5);
        let stroke = egui::Stroke::new(t.stroke.accent_line, ink);
        if g.passes {
            let points = vec![
                r.left_center(),
                egui::pos2(r.left() + r.width() * 0.4, r.bottom()),
                r.right_top(),
            ];
            ui.painter().add(egui::Shape::line(points, stroke));
        } else {
            ui.painter()
                .line_segment([r.left_top(), r.right_bottom()], stroke);
            ui.painter()
                .line_segment([r.right_top(), r.left_bottom()], stroke);
        }
        ui.add(egui::Label::new(t.ty.small.rich(&g.words).color(t.color.text.primary)).wrap());
    });
}

/// The panel's first line: "Tool" and the Tool's name, then, in the compact layout, what
/// is routed as a badge.
fn title(ui: &mut Ui, tool: &str, marks: impl FnOnce(&mut Ui)) {
    let t = ui.tokens();
    ui.horizontal_wrapped(|ui| {
        ui.label(
            t.ty.body
                .rich(tr!("properties-routing-tool"))
                .color(t.color.text.muted),
        );
        ui.label(t.ty.body_strong.rich(tool).color(t.color.text.primary));
        marks(ui);
    });
}

/// The summary layout: the title, the card, then `body`'s sections, all scrolling.
pub(super) fn summary(ui: &mut Ui, head: Head<'_>, body: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical()
        .id_salt("routing-tool-summary")
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            title(ui, &head.tool, |_| {});
            widgets::summary_card(ui, |ui| {
                let t = ui.tokens();
                match &head.subject {
                    Some((name, layer)) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(t.ty.body_strong.rich(name).color(t.color.text.primary));
                            ui.add(widgets::badge(layer).tone(widgets::BadgeTone::Neutral));
                        });
                    }
                    None => {
                        ui.label(t.ty.small.rich(&head.idle).color(t.color.text.muted));
                    }
                }
                if let Some(g) = &head.gauge {
                    gauge_block(ui, g);
                }
                (head.drawing)(ui, false);
                for f in &head.figures {
                    widgets::meter_block(ui, f);
                }
            });
            body(ui);
        });
}

/// The compact layout: the title with what is routed as a badge, the figures as a status
/// strip, the tabs, and the shown tab's cells from `tab`, which also gets the drawing
/// for the first tab.
pub(super) fn compact(
    ui: &mut Ui,
    key: &str,
    head: Head<'_>,
    tabs: &[String],
    tab: impl FnOnce(&mut Ui, usize, Drawing<'_>),
) {
    egui::ScrollArea::vertical()
        .id_salt(("routing-tool-compact", key))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            title(ui, &head.tool, |ui| {
                // One badge, as the Routing Bar names it, so that the Layer never wraps
                // apart from what is routed on it.
                if let Some((name, layer)) = &head.subject {
                    let subject = format!("{name} · {layer}");
                    ui.add(widgets::badge(subject).tone(widgets::BadgeTone::Neutral));
                }
            });
            if head.subject.is_none() {
                let t = ui.tokens();
                ui.label(t.ty.small.rich(&head.idle).color(t.color.text.muted));
            }
            if let Some(g) = &head.gauge {
                gauge_block(ui, g);
            }
            for f in &head.figures {
                widgets::meter_line(ui, f);
            }
            let id = Id::NULL.with(("routing-tool-tab", key));
            let mut shown: usize = ui.data(|d| d.get_temp(id)).unwrap_or(0);
            shown = shown.min(tabs.len().saturating_sub(1));
            widgets::panel_tabs(ui, &mut shown, tabs);
            ui.data_mut(|d| d.insert_temp(id, shown));
            tab(ui, shown, head.drawing);
        });
}

/// A section of the summary layout: collapsible, open at first, with `count` after its
/// title (`rule: …`, a limit) and its rows in a form.
pub(super) fn section(ui: &mut Ui, title: String, salt: &str, body: impl FnOnce(&mut Ui)) {
    widgets::section(title)
        .id_salt(("routing-tool-section", salt))
        .default_open(true)
        .show(ui, body);
}

/// The name column of a summary row at the default text size: one width for the panel,
/// so the values of every section line up.
const NAME_COLUMN: f32 = 64.0;

/// A row of a summary section: `name` in the name column, then `value` given the width
/// left.
pub(super) fn row(ui: &mut Ui, name: &str, value: impl FnOnce(&mut Ui, f32)) {
    let t = ui.tokens();
    ui.horizontal(|ui| {
        let w = t.size.of(NAME_COLUMN);
        let size = vec2(w, t.control_height());
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_width(w);
            ui.add(widgets::form_name(name));
        });
        let left = ui.available_width();
        value(ui, left);
    });
}

/// A small muted line under a section's rows: what a setting means.
pub(super) fn note(ui: &mut Ui, text: impl Into<String>) {
    let t = ui.tokens();
    ui.add(egui::Label::new(t.ty.small.rich(text.into()).color(t.color.text.muted)).wrap());
}

/// The word for a width or gap mode in a drop-down.
fn mode_text(mode: WidthMode) -> String {
    match mode {
        WidthMode::Min => tr!("properties-routing-mode-min"),
        WidthMode::Preferred => tr!("properties-routing-mode-preferred"),
        WidthMode::Max => tr!("properties-routing-mode-max"),
        WidthMode::User => tr!("properties-routing-mode-user"),
    }
}

/// A drop-down of `offered` modes showing `current`, named `label`: a pick sets the
/// Preference `key`.
#[allow(clippy::too_many_arguments)]
pub(super) fn mode_dropdown(
    ui: &mut Ui,
    salt: &str,
    label: &str,
    key: &'static str,
    current: WidthMode,
    offered: &[WidthMode],
    w: f32,
    out: &mut Vec<Out>,
) {
    let menu = widgets::dropdown(("routing-tool-mode", salt), mode_text(current))
        .width(w)
        .max_width(w)
        .show(ui, |ui| {
            for &mode in offered {
                if ui
                    .add(widgets::choice(mode == current, mode_text(mode)))
                    .clicked()
                    && mode != current
                {
                    out.push(set(key, json!(mode)));
                }
            }
        });
    crate::a11y::name(
        &menu.response,
        egui::Role::ComboBox,
        true,
        label,
        None,
        None,
    );
}

/// A typed length named `label`, showing `value`'s number with the unit muted beside it
/// (none with nothing in flight, when it is disabled): a committed length runs `command`
/// with it as `param`.
#[allow(clippy::too_many_arguments)]
pub(super) fn length_field(
    ui: &mut Ui,
    shell: &Shell,
    salt: &str,
    label: &str,
    value: Option<Nm>,
    command: &'static str,
    param: &str,
    w: f32,
    out: &mut Vec<Out>,
) {
    let units = units(shell);
    let shown = value.map(|v| number(v, units));
    let unit = match units {
        reda_engine::preferences::Units::Mm => "mm",
        reda_engine::preferences::Units::Mil => "mil",
    };
    let key = format!("routing-tool-{salt}");
    let hint = tr!("properties-routing-from-rule");
    let (response, committed) =
        draft_number_field(ui, &key, shown, Some(&hint), unit, w, value.is_some());
    let label = label.to_owned();
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_label(label);
    });
    if let Some(text) = committed
        && let Some(v) = parse_length(&text, units)
        && v > Nm::ZERO
    {
        let mut params = serde_json::Map::new();
        params.insert(param.to_owned(), json!(v.0));
        out.push(Out::Run(command, Value::Object(params)));
    }
}

/// `v` in `units` without the unit: "0.2" for 0.2 mm.
pub(super) fn number(v: Nm, units: reda_engine::preferences::Units) -> String {
    let text = crate::pcb::view::format_length(v, units);
    text.rsplit_once(' ')
        .map_or(text.clone(), |(n, _)| n.to_owned())
}

/// A tile picker of `options` showing `current`: a pick sets the Preference `key`.
pub(super) fn pattern_tiles<T: PartialEq + Clone + serde::Serialize>(
    ui: &mut Ui,
    key: &'static str,
    current: T,
    options: &[(T, String, widgets::TilePaint)],
    captions: bool,
    w: f32,
    out: &mut Vec<Out>,
) {
    let mut value = current.clone();
    let response = ui.add(
        widgets::tile_picker(&mut value, options)
            .width(w)
            .captions(captions),
    );
    if response.changed() && value != current {
        out.push(set(key, json!(value)));
    }
}

/// A check box for the Preference `key`.
pub(super) fn check(ui: &mut Ui, key: &'static str, on: bool, label: String, out: &mut Vec<Out>) {
    let mut value = on;
    if ui.add(widgets::checkbox(&mut value, label)).changed() && value != on {
        out.push(set(key, json!(value)));
    }
}

fn set(key: &'static str, value: Value) -> Out {
    Out::Run("app.preferences.set", json!({ "key": key, "value": value }))
}
