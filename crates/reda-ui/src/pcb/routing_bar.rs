//! The Routing Bar: while the Track or the
//! Differential Pair Tool is active,
//! a bar at the bottom centre of the board canvas in the Active Bar's style, in two tiers.
//! The upper tier is the readout strip ([`strip`]): what is being routed and its figures,
//! with a route in flight. The lower tier is the mode row, read from the `tool_bars.route`
//! list of `bars/pcb.json`. Each button runs the Command its key runs; this module only
//! says how each shows the mode in force: the corner, obstacle, smoothing and Via stagger
//! modes by their icon, the toggles toggled, and an obstacle mode that fell back as
//! "Walk around → Stop" in the warning colour. The obstacle mode, the route's smoothing and
//! the neighbours' smoothing open a drop-down of their values instead; their keys step. The Tool's note shows just above the bar, and the width or Via
//! size chooser above that. The length gauge ([`super::gauge`]) docks at its right end.

use std::collections::BTreeMap;

use egui::{Align2, Id, Order, Rect, Role, Ui};
use reda_engine::model::geom::Nm;
use reda_engine::model::{CornerStyle, TuningSettings, TuningShape};
use reda_engine::pcb::route::bundle::BundleViaPattern;
use reda_engine::pcb::route::pair::PairViaPattern;
use reda_engine::pcb::route::{CornerMode, ObstacleMode, Smoothing, ViaStagger, WidthSource};
use reda_engine::preferences::ClearanceDisplay;
use serde_json::json;

use super::route::Chooser;
use crate::a11y;
use crate::bars::draw::{
    BarChoice, BarMenu, Cx, Invocation, ToolBarItem, ToolNote, tool_bar_anchor, tool_bar_tiers,
};
use crate::bars::{self, Action, Binding, DocumentType};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tools::Tool;
use crate::widgets::Tooltip as _;
use crate::{tr, widgets};

pub mod strip;

/// The least width of the chooser's typed field.
const CHOOSER_FIELD_WIDTH: f32 = 160.0;

/// How the item bound to `action` shows now.
pub fn item_state(shell: &Shell, action: &Action) -> ToolBarItem {
    let id = match &action.binding {
        Binding::Command(id) | Binding::Preset(id) => id.as_str(),
        Binding::Raw { command, .. } => command.as_str(),
    };
    let router = shell.router();
    let prefs = &shell.preferences().pcb.route;
    let icon = |key: &str| Some(key.to_owned());
    match id {
        "tool.cycle_corner" => ToolBarItem {
            icon: icon(match router.corner() {
                CornerMode::Deg45 => "route_corner_45",
                CornerMode::Deg45Arc => "route_corner_45_arc",
                CornerMode::Deg90 => "route_corner_90",
                CornerMode::Deg90Arc => "route_corner_90_arc",
                CornerMode::Any => "route_corner_any",
            }),
            ..ToolBarItem::default()
        },
        "pcb.route.mode:lookahead" => toggle(router.lookahead()),
        "pcb.route.mode:obstacle_mode" => {
            let paired = matches!(shell.tool(), Tool::DiffPair | Tool::MultiTrack);
            // The pair Tools show the mode they act in: `push` for the automatic ones,
            // which they don't offer. With none of theirs enabled they offer all of
            // theirs, as `Shift+R` steps through them.
            let (mode, offered) = if paired {
                let pair_modes = reda_engine::pcb::route::pair::MODES;
                let mut offered = prefs.enabled_obstacle_modes();
                offered.retain(|m| pair_modes.contains(m));
                if offered.is_empty() {
                    offered = pair_modes.to_vec();
                }
                let acting = reda_engine::pcb::route::pair::acting(prefs.obstacle_mode);
                (acting, offered)
            } else {
                (prefs.obstacle_mode, prefs.enabled_obstacle_modes())
            };
            let name = super::route::obstacle_mode_label;
            let choices = offered.into_iter().map(|m| BarChoice {
                label: name(m),
                icon: obstacle_icon(m).to_owned(),
                current: m == mode,
                run: set_route("obstacle_mode", json!(m)),
            });
            let mut item = match router.fell_back().filter(|_| router.routing()) {
                Some(fell) => ToolBarItem {
                    text: Some(tr!(
                        "route-fallback",
                        mode = name(mode).as_str(),
                        to = name(fell.to).as_str()
                    )),
                    warning: true,
                    ..ToolBarItem::default()
                },
                None => obstacle_mode(mode),
            };
            item.menu = Some(BarMenu {
                name: tr!("pref-pcb-route-obstacle-mode"),
                value: item.text.clone().unwrap_or_else(|| name(mode)),
                choices: choices.collect(),
            });
            item
        }
        "pcb.route.mode:smoothing" => smoothing(
            tr!("pref-pcb-route-smoothing"),
            "smoothing",
            prefs.smoothing,
            |v| match v {
                Smoothing::Off => "route_smoothing_off",
                Smoothing::Weak => "route_smoothing_weak",
                Smoothing::Strong => "route_smoothing_strong",
            },
        ),
        "pcb.route.mode:smoothing_neighbours" => smoothing(
            tr!("pref-pcb-route-smoothing-neighbours"),
            "smoothing_neighbours",
            prefs.smoothing_neighbours,
            |v| match v {
                Smoothing::Off => "route_neighbour_smoothing_off",
                Smoothing::Weak => "route_neighbour_smoothing_weak",
                Smoothing::Strong => "route_neighbour_smoothing_strong",
            },
        ),
        "pcb.route.mode:via_stagger" => ToolBarItem {
            icon: icon(match prefs.via_stagger {
                ViaStagger::Off => "route_via_stagger_off",
                ViaStagger::Auto => "route_via_stagger_auto",
                ViaStagger::Always => "route_via_stagger_always",
            }),
            ..ToolBarItem::default()
        },
        // Only the pair Tool places two Vias at a Layer change.
        "pcb.route.mode:pair_via_pattern" => ToolBarItem {
            hidden: shell.tool() != Tool::DiffPair,
            icon: icon(match prefs.pair_via_pattern {
                PairViaPattern::SideBySide => "route_pair_via_side_by_side",
                PairViaPattern::Staggered => "route_pair_via_staggered",
            }),
            ..ToolBarItem::default()
        },
        // Only a pair splits round what it can't push.
        "pcb.route.mode:pair_split" => ToolBarItem {
            hidden: shell.tool() != Tool::DiffPair,
            text: Some(tr!("route-bar-split")),
            toggled: Some(prefs.pair_split),
            ..ToolBarItem::default()
        },
        // The Multi-Track Tool places one Via per Track at a Layer change.
        "pcb.route.mode:bundle_via_pattern" => ToolBarItem {
            hidden: shell.tool() != Tool::MultiTrack,
            icon: icon(match prefs.bundle_via_pattern {
                BundleViaPattern::SideBySide => "route_bundle_via_side_by_side",
                BundleViaPattern::Staggered => "route_bundle_via_staggered",
                BundleViaPattern::DiagonalLeft => "route_bundle_via_diagonal_left",
                BundleViaPattern::DiagonalRight => "route_bundle_via_diagonal_right",
            }),
            ..ToolBarItem::default()
        },
        "pcb.route.mode:auto_terminate" => toggle(prefs.auto_terminate),
        "pcb.route.mode:loop_removal" => toggle(prefs.loop_removal),
        "pcb.route.mode:clearance_display" => ToolBarItem {
            icon: icon(match prefs.clearance_display {
                ClearanceDisplay::All => "route_clearance_all",
                _ => "route_clearance_near",
            }),
            toggled: Some(prefs.clearance_display != ClearanceDisplay::Off),
            ..ToolBarItem::default()
        },
        "pcb.tuning.mode:shape" => ToolBarItem {
            icon: icon(match tuning_settings(shell).shape() {
                TuningShape::Accordion => "tuning_accordion",
                TuningShape::Trombone => "tuning_trombone",
                TuningShape::Sawtooth => "tuning_sawtooth",
            }),
            ..ToolBarItem::default()
        },
        "pcb.tuning.mode:corner_next" => match corner_style(&tuning_settings(shell)) {
            Some(style) => ToolBarItem {
                text: Some(tr!(
                    "tuning-bar-corners",
                    style = super::tuning::corner_style_word(style).as_str()
                )),
                ..ToolBarItem::default()
            },
            // A sawtooth has no corner style.
            None => ToolBarItem {
                hidden: true,
                ..ToolBarItem::default()
            },
        },
        "pcb.tuning.mode:single_side" => toggle(single_side(&tuning_settings(shell))),
        "pcb.tuning.mode:gauge" => toggle(prefs.show_gauge),
        "pcb.tuning.mode:one_track" => ToolBarItem {
            text: Some(tr!("tuning-bar-one-track")),
            toggled: Some(shell.tuner().one_track()),
            ..ToolBarItem::default()
        },
        "view.keys_card.toggle" => ToolBarItem {
            icon: icon("route_keys"),
            ..ToolBarItem::default()
        },
        _ => ToolBarItem::default(),
    }
}

/// The Tuning Tool's settings now: the pattern in flight's, else the record's.
fn tuning_settings(shell: &Shell) -> TuningSettings {
    shell
        .tuner()
        .laid_settings()
        .copied()
        .unwrap_or_else(|| super::tuning::record(shell).current())
}

fn corner_style(settings: &TuningSettings) -> Option<CornerStyle> {
    match settings {
        TuningSettings::Accordion(s) => Some(s.corner_style),
        TuningSettings::Trombone(s) => Some(s.corner_style),
        TuningSettings::Sawtooth(_) => None,
    }
}

fn single_side(settings: &TuningSettings) -> bool {
    match settings {
        TuningSettings::Accordion(s) => s.single_side,
        TuningSettings::Trombone(s) => s.single_side,
        TuningSettings::Sawtooth(s) => s.single_side,
    }
}

/// The obstacle mode's button: its icon, toggled in the modes that keep clear of copper.
fn obstacle_mode(mode: ObstacleMode) -> ToolBarItem {
    ToolBarItem {
        icon: Some(obstacle_icon(mode).to_owned()),
        toggled: Some(!matches!(
            mode,
            ObstacleMode::Ignore | ObstacleMode::Highlight
        )),
        ..ToolBarItem::default()
    }
}

fn obstacle_icon(mode: ObstacleMode) -> &'static str {
    match mode {
        ObstacleMode::Push => "route_obstacle_push",
        ObstacleMode::HugPush => "route_obstacle_hug_push",
        ObstacleMode::Walkaround => "route_obstacle_walkaround",
        ObstacleMode::Stop => "route_obstacle_stop",
        ObstacleMode::Ignore => "route_obstacle_ignore",
        ObstacleMode::Auto => "route_obstacle_auto",
        ObstacleMode::AutoMultilayer => "route_obstacle_auto_multilayer",
        ObstacleMode::Highlight => "route_obstacle_highlight",
    }
}

/// The button of a smoothing Preference `pcb.route.{key}` named `name`: `current`'s icon,
/// and a menu of off, weak and strong.
fn smoothing(
    name: String,
    key: &str,
    current: Smoothing,
    icon: fn(Smoothing) -> &'static str,
) -> ToolBarItem {
    let label = |v: Smoothing| match v {
        Smoothing::Off => tr!("pref-pcb-route-smoothing-off"),
        Smoothing::Weak => tr!("pref-pcb-route-smoothing-weak"),
        Smoothing::Strong => tr!("pref-pcb-route-smoothing-strong"),
    };
    let choices = [Smoothing::Off, Smoothing::Weak, Smoothing::Strong].map(|v| BarChoice {
        label: label(v),
        icon: icon(v).to_owned(),
        current: v == current,
        run: set_route(key, json!(v)),
    });
    ToolBarItem {
        icon: Some(icon(current).to_owned()),
        menu: Some(BarMenu {
            name,
            value: label(current),
            choices: choices.into(),
        }),
        ..ToolBarItem::default()
    }
}

/// Sets the Preference `pcb.route.{key}`.
fn set_route(key: &str, value: serde_json::Value) -> Invocation {
    (
        "app.preferences.set".to_owned(),
        json!({"key": format!("pcb.route.{key}"), "value": value}),
    )
}

fn toggle(on: bool) -> ToolBarItem {
    ToolBarItem {
        toggled: Some(on),
        ..ToolBarItem::default()
    }
}

/// Draws the Routing Bar, its note and an open chooser over the board canvas `canvas`
/// (`id` is the canvas's), while the Track or the Differential Pair Tool is active. Returns
/// what was clicked.
pub fn show(ui: &Ui, shell: &Shell, id: Id, canvas: Rect) -> Vec<Invocation> {
    let mut out = Vec::new();
    let bar = match shell.tool() {
        Tool::Route | Tool::DiffPair | Tool::MultiTrack => "route",
        Tool::Tuning => "tuning",
        _ => return out,
    };
    let Some(items) = bars::for_document(Some(DocumentType::Pcb))
        .tool_bars
        .get(bar)
    else {
        return out;
    };
    let checked = BTreeMap::new();
    let document = shell
        .engine()
        .project()
        .and_then(|p| p.pcb())
        .map(|p| p.uuid);
    let cx = Cx {
        shell,
        checked: &checked,
        document,
    };
    let anchor = tool_bar_anchor(canvas, super::layer_control::strip_inset(ui, shell));
    let state = |action: &Action| item_state(shell, action);
    let router = shell.router();
    let note = match shell.tool() {
        Tool::Tuning => shell.tuner().note().map(|text| ToolNote {
            text,
            warning: true,
        }),
        _ => router.note().map(|text| ToolNote {
            text,
            warning: router.fell_back().is_some(),
        }),
    };
    let readout = match shell.tool() {
        Tool::DiffPair => strip::pair(shell),
        Tool::MultiTrack => strip::bundle(shell),
        Tool::Tuning => strip::tuning(shell),
        _ => strip::track(shell),
    };
    let mut draw_strip = |ui: &mut Ui| strip::show(ui, &cx, readout.as_ref()?);
    // The gauge docked at the right end, across both tiers.
    let units = shell.board_view().units;
    let gauge = super::gauge::shown(shell).map(|g| super::gauge::view(g, units));
    let mut dock = |ui: &mut Ui| {
        if let Some(view) = &gauge {
            widgets::gauge_docked(ui, view);
        }
    };
    let (clicked, bar) = tool_bar_tiers(
        ui,
        &cx,
        items,
        id.with("routing-bar"),
        anchor,
        note,
        &state,
        readout.is_some().then_some(&mut draw_strip as _),
        gauge.is_some().then_some(&mut dock as _),
    );
    out.extend(clicked);
    if let Some(chooser) = router.chooser() {
        // Above the bar and its note.
        let note = widgets::bar_button_side(&ui.tokens()) + 12.0;
        let above = egui::pos2(anchor.x, bar.top() - note);
        out.extend(chooser_ui(
            ui,
            shell,
            chooser,
            id.with("route-chooser"),
            above,
        ));
    }
    out
}

/// The width, gap or Via size chooser: a list and a typed field. A row or Enter in the
/// field runs `pcb.route.width`, `pcb.route.gap` or `pcb.route.via_size`.
fn chooser_ui(
    ui: &Ui,
    shell: &Shell,
    chooser: &Chooser,
    id: Id,
    at: egui::Pos2,
) -> Option<Invocation> {
    let units = shell.board_view().units;
    let length = |n: Nm| super::view::format_length(n, units);
    let source = |s: WidthSource| match s {
        WidthSource::Min => tr!("route-chooser-min"),
        WidthSource::Preferred => tr!("route-chooser-preferred"),
        WidthSource::Max => tr!("route-chooser-max"),
        WidthSource::Favourite => tr!("route-chooser-favourite"),
        WidthSource::Board => tr!("route-chooser-board"),
    };
    // Each row's text and what it runs.
    let rows: Vec<(String, Invocation)> = match chooser {
        Chooser::Candidates {
            target,
            selected,
            page,
            count,
        } => return candidate_list(ui, shell, id, at, *target, *selected, *page, *count),
        Chooser::Width(rows) => rows
            .iter()
            .map(|row| {
                (
                    format!("{}  {}", length(row.width), source(row.source)),
                    (
                        "pcb.route.width".to_owned(),
                        json!({ "width": row.width.0 }),
                    ),
                )
            })
            .collect(),
        Chooser::Gap(rows) => rows
            .iter()
            .map(|row| {
                (
                    format!("{}  {}", length(row.width), source(row.source)),
                    ("pcb.route.gap".to_owned(), json!({ "gap": row.width.0 })),
                )
            })
            .collect(),
        Chooser::Via(rows) => rows
            .iter()
            .map(|row| {
                (
                    format!(
                        "{} / {}  {}",
                        length(row.size.diameter),
                        length(row.size.hole),
                        source(row.source)
                    ),
                    (
                        "pcb.route.via_size".to_owned(),
                        json!({ "diameter": row.size.diameter.0,
                                "hole": row.size.hole.0 }),
                    ),
                )
            })
            .collect(),
    };
    let (title, hint) = match chooser {
        Chooser::Candidates { .. } => unreachable!("candidate list returned above"),
        Chooser::Width(_) => (tr!("route-chooser-width"), tr!("route-chooser-type-width")),
        Chooser::Via(_) => (tr!("route-chooser-via"), tr!("route-chooser-type-via")),
        Chooser::Gap(_) => (tr!("route-chooser-gap"), tr!("route-chooser-type-gap")),
    };
    let field_id = id.with("typed");
    let t = ui.tokens();
    egui::Area::new(id)
        .order(Order::Foreground)
        .fixed_pos(at)
        .pivot(Align2::CENTER_BOTTOM)
        .show(ui.ctx(), |ui| {
            widgets::floating_frame(&t)
                .show(ui, |ui| {
                    // The rows and the field are one width: the widest row's, or the
                    // field's with its hint, and no narrower than the field's own.
                    let field = text_width(ui, &t.ty.body, &hint) + 2.0 * t.space.control_x;
                    let width = rows
                        .iter()
                        .map(|(text, _)| text_width(ui, &t.ty.body, text) + 2.0 * t.space.row_x)
                        .fold(CHOOSER_FIELD_WIDTH.max(field + t.space.gap), f32::max);
                    let mut clicked = None;
                    ui.label(t.ty.body_strong.rich(&title).color(t.color.text.primary));
                    widgets::rows(ui, |ui| {
                        for (label, invocation) in &rows {
                            let response = ui.add(widgets::list_row(label.as_str()).width(width));
                            a11y::name(&response, Role::ListItem, true, label, None, None);
                            if response.clicked() {
                                clicked = Some(invocation.clone());
                            }
                        }
                    });
                    let mut typed: String = ui.data(|d| d.get_temp(field_id)).unwrap_or_default();
                    let response = ui.add(widgets::text_field(&mut typed).hint(&hint).width(width));
                    a11y::name(&response, Role::TextInput, true, &hint, None, None);
                    let entered =
                        response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if entered && !typed.trim().is_empty() {
                        clicked = typed_invocation(chooser, typed.trim());
                        typed.clear();
                    }
                    ui.data_mut(|d| d.insert_temp(field_id, typed));
                    clicked
                })
                .inner
        })
        .inner
}

/// The width of `text` on one line in `style`.
fn text_width(ui: &Ui, style: &crate::theme::Text, text: &str) -> f32 {
    let galley = ui
        .painter()
        .layout_job(style.job(text, egui::Color32::TRANSPARENT));
    galley.size().x.ceil()
}

/// What a typed value runs: a width or gap (`0.3mm`), or a Via size as diameter and hole
/// (`0.6mm 0.3mm`).
fn typed_invocation(chooser: &Chooser, typed: &str) -> Option<Invocation> {
    match chooser {
        Chooser::Candidates { .. } => None,
        Chooser::Width(_) => Some(("pcb.route.width".to_owned(), json!({ "width": typed }))),
        Chooser::Gap(_) => Some(("pcb.route.gap".to_owned(), json!({ "gap": typed }))),
        Chooser::Via(_) => {
            let mut parts = typed.split(|c: char| c == '/' || c.is_whitespace());
            let mut next = || parts.find(|p| !p.is_empty()).map(str::to_owned);
            let (diameter, hole) = (next()?, next()?);
            Some((
                "pcb.route.via_size".to_owned(),
                json!({ "diameter": diameter, "hole": hole }),
            ))
        }
    }
}

/// Page the ranked DAG so even a dense 32-Layer board can show its last choice.
#[allow(clippy::too_many_arguments)]
fn candidate_list(
    ui: &Ui,
    shell: &Shell,
    id: Id,
    at: egui::Pos2,
    target: reda_engine::model::Uuid,
    selected: usize,
    page: usize,
    count: usize,
) -> Option<Invocation> {
    use super::route::PAGE_SIZE;
    let project = shell.engine().project()?;
    let pcb = project.pcb()?;
    let layer = pcb.layers().layer(target)?;
    let from = shell.router().routing_layer()?;
    let name = super::layer_control::chip_name(pcb, layer);
    let t = ui.tokens();
    let mut action = None;
    let invoke = |params| ("pcb.route.pick_via".to_string(), params);
    egui::Area::new(id)
        .order(Order::Foreground)
        .fixed_pos(at)
        .pivot(Align2::CENTER_BOTTOM)
        .show(ui.ctx(), |ui| {
            widgets::floating_frame(&t).show(ui, |ui| {
                let width = (ui.ctx().content_rect().width() * 0.55).clamp(180., 440.);
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.label(tr!("route-via-destination"));
                    let mut to = target;
                    let dropdown = widgets::dropdown(id.with("layer"), &name).show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(10.0 * t.row_height())
                            .show(ui, |ui| {
                                for layer in pcb.copper_layers().filter(|l| l.uuid != from) {
                                    widgets::choice_value(
                                        ui,
                                        &mut to,
                                        layer.uuid,
                                        super::layer_control::chip_name(pcb, layer),
                                    );
                                }
                            });
                    });
                    a11y::name(
                        &dropdown.response,
                        Role::ComboBox,
                        true,
                        &tr!("route-via-destination"),
                        None,
                        None,
                    );
                    if to != target {
                        action = Some(invoke(json!({"target":to})));
                    }
                });
                if count == 0 {
                    ui.label(tr!("route-no-via"));
                }
                egui::ScrollArea::vertical()
                    .id_salt((target, page))
                    .max_height(8.0 * t.row_height())
                    .show(ui, |ui| {
                        for rank in page * PAGE_SIZE..((page + 1) * PAGE_SIZE).min(count) {
                            if let Some(label) = shell.router().candidate_label(pcb, rank) {
                                let row = ui.add(
                                    widgets::list_row(&label)
                                        .selected(selected == rank)
                                        .width(width),
                                );
                                a11y::name(&row, Role::ListItem, true, &label, None, None);
                                if row.clicked() {
                                    action = Some(invoke(json!({"target":target,"index":rank})));
                                }
                                row.tooltip(label);
                            }
                        }
                    });
                if count > PAGE_SIZE {
                    ui.horizontal(|ui| {
                        let pages = count.div_ceil(PAGE_SIZE);
                        if ui
                            .add_enabled(page > 0, widgets::button(tr!("route-via-previous-page")))
                            .clicked()
                        {
                            action = Some(invoke(json!({"target":target,"page":page-1})));
                        }
                        let key = id.with(("page", target, page));
                        let mut number = ui
                            .data(|d| d.get_temp::<String>(key))
                            .unwrap_or_else(|| (page + 1).to_string());
                        let field = ui.add(widgets::text_field(&mut number).width(72.));
                        a11y::name(
                            &field,
                            Role::TextInput,
                            true,
                            &tr!("route-via-page"),
                            None,
                            None,
                        );
                        if field.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            && let Ok(n) = number.parse::<usize>()
                            && (1..=pages).contains(&n)
                        {
                            action = Some(invoke(json!({"target":target,"page":n-1})));
                        }
                        ui.data_mut(|d| d.insert_temp(key, number));
                        ui.label(format!("/ {pages}"));
                        if ui
                            .add_enabled(
                                page + 1 < pages,
                                widgets::button(tr!("route-via-next-page")),
                            )
                            .clicked()
                        {
                            action = Some(invoke(json!({"target":target,"page":page+1})));
                        }
                    });
                }
            })
        });
    action
}
