//! One Matched Group's card (prototype `groups-page`, variant C): a header with the
//! enable switch, the name, the tolerance, the target, the `length` record's badge and
//! the count badges, and, while open, the chart of its members against the window.
//!
//! The chart has one row per member: the member's kind mark and name, a bar from the
//! reference to the member's figure over the window band that runs down every row, the
//! figure the group is matched in, the result, the Routed Length and the other of Signal
//! Length and delay. The reference is a diamond on its own line. A member with an offset
//! is placed at its figure less its offset; its bar runs on to the figure, and that part
//! is hatched, with the offset written beside it.
//!
//! Drawing only: what a click asks for comes back as [`CardAction`]s for the page to run.

use egui::{
    Align, Align2, Color32, Id, Layout, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, UiBuilder,
    WidgetInfo, pos2, vec2,
};
use reda_engine::model::{Member, MemberKind};
use reda_engine::pcb::length::rules::MatchResult;

use super::chart::{ChartRow, GroupChart, Tone, spaced};
use crate::theme::{Text, Tokens, TokensExt as _};
use crate::tr;
use crate::widgets::{self, BadgeTone, Glyph, Tooltip as _};

/// A chart row's height.
const ROW: f32 = 18.0;
/// Between the chart's columns.
const GAP: f32 = 8.0;
/// The columns: name, plot (what is left), the matched figure, the result, and the two
/// other figures. Given at the default text size.
const NAME: f32 = 124.0;
const FIGURE: f32 = 50.0;
const RESULT: f32 = 88.0;
const OTHER: f32 = 44.0;
/// The plot is never narrower than this.
const PLOT_MIN: f32 = 120.0;
/// The plot's inset from its column's ends.
const PLOT_INSET: f32 = 8.0;
/// A bar's half height, and its end dot's radius.
const BAR: f32 = 4.0;
const DOT: f32 = 4.5;
/// The reference's diamond, from its centre to a corner.
const DIAMOND: f32 = 6.0;
/// The kind mark's half width, and its strokes.
const MARK: f32 = 6.0;
const MARK_STROKE: f32 = 1.5;
/// The reference's line and a limit's dashes.
const LINE: f32 = 1.5;
/// A dash and its gap, along a limit's line; the spacing of the offset's hatching.
const DASH: f32 = 3.0;
const HATCH: f32 = 4.0;
/// The header's tolerance field and target dropdown.
const TOLERANCE_WIDTH: f32 = 76.0;
const TARGET_WIDTH: f32 = 136.0;
const LIMIT_WIDTH: f32 = 72.0;

/// What a click on a card asks the page to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardAction {
    /// The enable switch.
    Enable(bool),
    /// The tolerance field, as typed.
    Tolerance(String),
    /// The target dropdown: a member, or the longest member.
    Target(Option<Member>),
    /// The chevron.
    Open(bool),
    /// A member's row was clicked.
    Select(Member),
    /// Add members…: one member picked.
    AddMember(Member),
    /// Add members… ▸ Make Signal Paths Between Components…
    MakePaths,
    /// A Net's Make Signal Path… link, by the Net's name.
    MakePath(String),
    /// A row's Set offset…
    SetOffset(Member),
    /// A row's Remove from group.
    RemoveMember(Member),
    /// Rename, as typed.
    Rename(String),
    /// Length limits: min and max as typed, empty for none.
    Limits(String, String),
    /// Remove group.
    Remove,
}

/// The members a group can take, by kind, each with its name.
#[derive(Clone, Debug, Default)]
pub struct Candidates {
    pub nets: Vec<(Member, String)>,
    pub pairs: Vec<(Member, String)>,
    pub paths: Vec<(Member, String)>,
}

/// What the page keeps of a card between frames.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardView {
    pub open: bool,
    /// The member row last clicked.
    pub selected: Option<Member>,
}

/// Draws `chart`'s card the page's width; returns what was asked for.
pub fn card(
    ui: &mut Ui,
    chart: &GroupChart,
    view: &CardView,
    candidates: &Candidates,
) -> Vec<CardAction> {
    let t = ui.tokens();
    let mut out = Vec::new();
    egui::Frame::new()
        .fill(t.color.surface.card)
        .stroke(Stroke::new(t.stroke.hairline, t.color.stroke.hairline))
        .corner_radius(t.radius.card)
        .inner_margin(egui::Margin::symmetric(
            t.space.panel as i8,
            t.space.row_y as i8,
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            header(ui, chart, view, &mut out);
            limits_editor(ui, chart, &mut out);
            if view.open {
                body(ui, chart, view, candidates, &mut out);
            }
        });
    out
}

/// The key of a card's temporary state (its rename and limits editors).
fn key(chart: &GroupChart, what: &str) -> Id {
    Id::NULL.with(("matched-group-card", chart.uuid, what))
}

fn header(ui: &mut Ui, chart: &GroupChart, view: &CardView, out: &mut Vec<CardAction>) {
    let t = ui.tokens();
    let shown = ui.horizontal(|ui| {
        let mut on = chart.enabled;
        let switch = ui.add(widgets::switch(&mut on, ""));
        let label = tr!("matched-groups-enabled-of", name = chart.name.as_str());
        switch.widget_info(|| WidgetInfo::selected(Role::Switch, true, chart.enabled, &label));
        let switch = switch.tooltip(tr!("matched-groups-enabled-tip"));
        if switch.clicked() && on != chart.enabled {
            out.push(CardAction::Enable(on));
        }
        name(ui, chart, out);
        let label = tr!("matched-groups-tolerance-of", name = chart.name.as_str());
        let key = format!("matched-group-tolerance-{}", chart.uuid);
        let width = t.size.of(TOLERANCE_WIDTH);
        let shown = Some(spaced(chart.tolerance));
        let (field, committed) =
            crate::panels::properties::draft_field(ui, &key, shown, None, width, true);
        field.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, &label));
        if let Some(text) = committed {
            out.push(CardAction::Tolerance(text));
        }
        target(ui, chart, out);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let glyph = if view.open {
                Glyph::ChevronDown
            } else {
                Glyph::ChevronRight
            };
            let label = if view.open {
                tr!("matched-groups-collapse", name = chart.name.as_str())
            } else {
                tr!("matched-groups-expand", name = chart.name.as_str())
            };
            let chevron = ui.add(widgets::glyph_button(glyph));
            chevron.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
            if chevron.clicked() {
                out.push(CardAction::Open(!view.open));
            }
            badges(ui, chart);
            // The record's badge, leftmost of the badges when it fits beside the
            // fields, else on a line of its own under them.
            let record = chart.record_text().map(widgets::badge)?;
            if record.size(ui).x + t.space.gap <= ui.available_width() {
                record_badge(ui, record);
                return None;
            }
            Some(record)
        })
        .inner
    });
    if let Some(record) = shown.inner {
        ui.horizontal(|ui| record_badge(ui, record));
    }
    let response = shown.response;
    let response = response.interact(Sense::click());
    widgets::row_context_menu(&response, |ui| {
        if ui
            .add(widgets::menu_item(tr!("matched-groups-rename")))
            .clicked()
        {
            ui.data_mut(|d| d.insert_temp(key(chart, "rename"), chart.name.clone()));
        }
        if ui
            .add(widgets::menu_item(tr!("matched-groups-limits")))
            .clicked()
        {
            let text = |v: Option<reda_engine::model::geom::LengthOrTime>| {
                v.map(spaced).unwrap_or_default()
            };
            let record = chart.record.as_ref();
            let limits = (
                text(record.and_then(|r| r.min)),
                text(record.and_then(|r| r.max)),
            );
            ui.data_mut(|d| d.insert_temp(key(chart, "limits"), limits));
        }
        widgets::menu_separator(ui);
        let remove = widgets::menu_item(tr!("matched-groups-remove"));
        if ui.add(remove).clicked() {
            out.push(CardAction::Remove);
        }
    });
}

/// The badge of the group's `length` record.
fn record_badge(ui: &mut Ui, badge: widgets::Badge) {
    ui.add(badge).tooltip(tr!("matched-groups-record-tip"));
}

/// The group's name, or the field that renames it.
fn name(ui: &mut Ui, chart: &GroupChart, out: &mut Vec<CardAction>) {
    let t = ui.tokens();
    let id = key(chart, "rename");
    let Some(mut text) = ui.data(|d| d.get_temp::<String>(id)) else {
        let ink = if chart.enabled {
            t.color.text.primary
        } else {
            t.color.text.muted
        };
        let label =
            ui.add(egui::Label::new(t.ty.title.rich(&chart.name).color(ink)).sense(Sense::click()));
        if label.double_clicked() {
            ui.data_mut(|d| d.insert_temp(id, chart.name.clone()));
        }
        return;
    };
    let field_id = id.with("field");
    let field = ui.add(
        widgets::text_field(&mut text)
            .id(field_id)
            .width(t.size.of(NAME)),
    );
    let label = tr!("matched-groups-name-of", name = chart.name.as_str());
    field.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, &label));
    if !field.has_focus() && !field.lost_focus() {
        field.request_focus();
    }
    if field.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(id));
        let escaped = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if !escaped && text.trim() != chart.name && !text.trim().is_empty() {
            out.push(CardAction::Rename(text.trim().to_owned()));
        }
    } else {
        ui.data_mut(|d| d.insert_temp(id, text));
    }
}

/// The dropdown that says what the group is matched against.
fn target(ui: &mut Ui, chart: &GroupChart, out: &mut Vec<CardAction>) {
    let t = ui.tokens();
    let width = t.size.of(TARGET_WIDTH);
    let shown = chart.target_text();
    let label = tr!("matched-groups-target-label", name = chart.name.as_str());
    let picked = widgets::dropdown(("matched-group-target", chart.uuid), shown)
        .width(width)
        .show(ui, |ui| {
            let mut picked = None;
            let longest = widgets::choice(chart.target.is_none(), tr!("matched-groups-longest"));
            if ui.add(longest).clicked() {
                picked = Some(None);
            }
            for row in &chart.rows {
                let choice = widgets::choice(chart.target == Some(row.member), &row.name);
                if ui.add(choice).clicked() {
                    picked = Some(Some(row.member));
                }
            }
            picked
        });
    picked
        .response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &label));
    if let Some(Some(target)) = picked.inner
        && target != chart.target
    {
        out.push(CardAction::Target(target));
    }
}

/// The count badges, trailing first; "Not checked" for a disabled group.
fn badges(ui: &mut Ui, chart: &GroupChart) {
    if !chart.enabled {
        ui.add(widgets::badge(tr!("matched-groups-not-checked")))
            .tooltip(tr!("matched-groups-not-checked-tip"));
        return;
    }
    let counts = chart.counts();
    if counts.unmeasured > 0 {
        let text = tr!("matched-groups-count-unmeasured", count = counts.unmeasured);
        ui.add(widgets::badge(text).tone(BadgeTone::Warning));
    }
    if counts.incomplete > 0 {
        let text = tr!("matched-groups-count-incomplete", count = counts.incomplete);
        ui.add(widgets::badge(text));
    }
    if counts.outside > 0 {
        let text = tr!("matched-groups-count-outside", count = counts.outside);
        ui.add(widgets::badge(text).tone(BadgeTone::Error));
    }
    if counts.outside + counts.incomplete + counts.unmeasured == 0 && !chart.rows.is_empty() {
        ui.add(widgets::badge(tr!("matched-groups-matched")).tone(BadgeTone::Success));
    }
}

/// The min and max fields of the group's `length` record, while they are being edited.
fn limits_editor(ui: &mut Ui, chart: &GroupChart, out: &mut Vec<CardAction>) {
    let id = key(chart, "limits");
    let Some((mut min, mut max)) = ui.data(|d| d.get_temp::<(String, String)>(id)) else {
        return;
    };
    let t = ui.tokens();
    let width = t.size.of(LIMIT_WIDTH);
    let mut done = None;
    ui.horizontal(|ui| {
        ui.label(
            t.ty.body
                .rich(tr!("matched-groups-limits-heading"))
                .color(t.color.text.primary),
        );
        for (text, word) in [(&mut min, "min"), (&mut max, "max")] {
            let name = if word == "min" {
                tr!("matched-groups-min")
            } else {
                tr!("matched-groups-max")
            };
            let label = ui.add(widgets::form_name(&name));
            let hint = tr!("matched-groups-limit-hint");
            ui.add(widgets::text_field(text).width(width).hint(hint))
                .labelled_by(label.id);
        }
        if ui
            .add(widgets::button(tr!("matched-groups-limits-set")).primary())
            .clicked()
        {
            done = Some(true);
        }
        if ui
            .add(widgets::button(tr!("matched-groups-limits-cancel")))
            .clicked()
        {
            done = Some(false);
        }
    });
    match done {
        Some(set) => {
            ui.data_mut(|d| {
                d.remove::<(String, String)>(id);
            });
            if set {
                out.push(CardAction::Limits(
                    min.trim().to_owned(),
                    max.trim().to_owned(),
                ));
            }
        }
        None => {
            ui.data_mut(|d| d.insert_temp(id, (min, max)));
        }
    }
}

/// The columns' widths across `width`: the plot takes what the others leave.
fn widths(t: &Tokens, width: f32) -> [f32; 6] {
    let of = |w: f32| t.size.of(w);
    let fixed = of(NAME) + of(FIGURE) + of(RESULT) + 2.0 * of(OTHER) + 5.0 * GAP;
    [
        of(NAME),
        (width - fixed).max(PLOT_MIN),
        of(FIGURE),
        of(RESULT),
        of(OTHER),
        of(OTHER),
    ]
}

/// Splits a row `rect` into cells `widths` wide, `GAP` apart, from its leading edge.
fn cells(rect: Rect, widths: &[f32; 6]) -> [Rect; 6] {
    let mut x = rect.left();
    widths.map(|w| {
        let cell = Rect::from_min_max(pos2(x, rect.top()), pos2(x + w, rect.bottom()));
        x += w + GAP;
        cell
    })
}

/// A step for the axis that gives about four ticks over `span`.
fn tick_step(span: f64) -> f64 {
    let raw = (span / 4.0).max(f64::EPSILON);
    let pow = 10f64.powf(raw.log10().floor());
    let unit = raw / pow;
    let nice = if unit < 1.5 {
        1.0
    } else if unit < 3.5 {
        2.0
    } else if unit < 7.5 {
        5.0
    } else {
        10.0
    };
    nice * pow
}

fn paint_text(ui: &Ui, at: Pos2, anchor: Align2, text: &str, style: &Text, ink: Color32) -> Rect {
    ui.painter()
        .text(at.round(), anchor, text, style.font_id(), ink)
}

fn left(ui: &Ui, cell: Rect, text: &str, style: &Text, ink: Color32) {
    paint_text(
        ui,
        cell.left_center(),
        Align2::LEFT_CENTER,
        text,
        style,
        ink,
    );
}

fn right(ui: &Ui, cell: Rect, text: &str, style: &Text, ink: Color32) {
    paint_text(
        ui,
        cell.right_center(),
        Align2::RIGHT_CENTER,
        text,
        style,
        ink,
    );
}

/// A figure to `places` places, `≈` before an estimate, a dash where there is none.
fn figure(value: Option<f64>, places: usize, estimate: bool) -> String {
    match value {
        Some(v) if estimate => format!("≈{v:.places$}"),
        Some(v) => format!("{v:.places$}"),
        None => "—".to_owned(),
    }
}

/// A row's three figures: the one the group is matched in, then the Routed Length and the
/// other of Signal Length and delay.
fn figures(chart: &GroupChart, row: &ChartRow) -> [String; 3] {
    let broken = row.result == MatchResult::Skipped && row.figure.is_none();
    let about = row.incomplete;
    let routed = if broken {
        "—".to_owned()
    } else {
        figure(row.routed, 2, false)
    };
    let signal = figure(row.signal, 2, about);
    let delay = figure(row.delay, 1, about);
    if chart.time {
        [delay, routed, signal]
    } else {
        [signal, routed, delay]
    }
}

fn ink_of(t: &Tokens, tone: Tone, enabled: bool) -> Color32 {
    if !enabled {
        return t.color.text.muted;
    }
    match tone {
        Tone::Plain => t.color.text.primary,
        Tone::Pass => t.color.success.solid,
        Tone::Fail => t.color.error.solid,
        Tone::Muted => t.color.text.muted,
    }
}

fn bar_fill(t: &Tokens, tone: Tone) -> Color32 {
    match tone {
        Tone::Pass => t.color.success.subtle,
        Tone::Fail => t.color.error.subtle,
        Tone::Plain | Tone::Muted => t.color.fill.control,
    }
}

/// The chart, with its header line: Add members…, the axis and the column heads.
fn body(
    ui: &mut Ui,
    chart: &GroupChart,
    view: &CardView,
    candidates: &Candidates,
    out: &mut Vec<CardAction>,
) {
    let t = ui.tokens();
    let width = ui.available_width();
    let widths = widths(&t, width);
    let muted = t.color.text.muted;
    widgets::rows(ui, |ui| {
        let (head, _) = ui.allocate_exact_size(vec2(width, t.ty.small.line + BAR), Sense::hover());
        let c = cells(head, &widths);
        let plot = c[1].shrink2(vec2(PLOT_INSET, 0.0));
        add_members(ui, c[0], chart, candidates, out);
        let (matched, others) = if chart.time {
            (
                tr!("matched-groups-delay"),
                [tr!("matched-groups-routed"), tr!("matched-groups-signal")],
            )
        } else {
            (
                tr!("matched-groups-signal"),
                [tr!("matched-groups-routed"), tr!("matched-groups-delay")],
            )
        };
        right(ui, c[2], &matched, &t.ty.small, muted);
        left(ui, c[3], &tr!("matched-groups-result"), &t.ty.small, muted);
        right(ui, c[4], &others[0], &t.ty.small, muted);
        right(ui, c[5], &others[1], &t.ty.small, muted);
        // The heads name no unit: the matched figure is in the axis's, and a tooltip
        // gives the others'.
        let figures = c[2].union(c[5]);
        let heads = ui.interact(figures, key(chart, "heads"), Sense::hover());
        heads.tooltip(tr!("matched-groups-units-tip"));

        let rows_height = ROW * chart.rows.len() as f32;
        let body = Rect::from_min_max(
            pos2(plot.left(), head.bottom()),
            pos2(plot.right(), head.bottom() + rows_height),
        );
        let span = chart.span();
        let x = |value: f64| match span {
            Some((from, to)) => plot.left() + ((value - from) / (to - from)) as f32 * plot.width(),
            None => plot.center().x,
        };
        if let Some((from, to)) = span {
            backdrop(ui, chart, plot, body, head, (from, to), &x);
        }
        // The plot, to assistive technology: what it shows in words.
        let plot_label = plot_text(chart);
        let plot_response = ui.interact(body.union(plot), key(chart, "plot"), Sense::hover());
        plot_response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &plot_label));

        for row in &chart.rows {
            member_row(ui, chart, view, row, &widths, plot, &x, out);
        }
    });
}

/// What sits behind the bars: the window band, the ticks and their labels with the unit,
/// the record's limits and the reference's line.
fn backdrop(
    ui: &Ui,
    chart: &GroupChart,
    plot: Rect,
    body: Rect,
    head: Rect,
    (from, to): (f64, f64),
    x: &dyn Fn(f64) -> f32,
) {
    let t = ui.tokens();
    let p = ui.painter().clone();
    let muted = t.color.text.muted;
    if let Some((lo, hi)) = chart.window() {
        let band = Rect::from_min_max(pos2(x(lo), body.top()), pos2(x(hi), body.bottom()));
        let fill = if chart.enabled {
            t.color.success.subtle
        } else {
            t.color.fill.control
        };
        p.rect_filled(band.intersect(body), 0.0, fill);
    }
    let step = tick_step(to - from);
    let decimals = if step < 1.0 {
        (-step.log10().floor()) as usize
    } else {
        0
    };
    let mut tick = (from / step).ceil() * step;
    let hairline = Stroke::new(t.stroke.hairline, t.color.stroke.hairline);
    while tick <= to {
        let at = x(tick);
        p.vline(at, body.y_range(), hairline);
        // The last tick carries the unit, and is kept inside the plot's cell.
        let text = if tick + step > to {
            format!("{tick:.decimals$} {}", chart.unit())
        } else {
            format!("{tick:.decimals$}")
        };
        let galley = p.layout_no_wrap(text, t.ty.numeric_small.font_id(), muted);
        let half = galley.size().x / 2.0;
        let left = (at - half).min(plot.right() + PLOT_INSET - 2.0 * half);
        let top = head.center().y - galley.size().y / 2.0;
        p.galley(pos2(left, top).round(), galley, muted);
        tick += step;
    }
    let (min, max) = chart.limits();
    for (limit, word) in [
        (min, tr!("matched-groups-min")),
        (max, tr!("matched-groups-max")),
    ] {
        let Some(limit) = limit else {
            continue;
        };
        let at = x(limit);
        let stroke = Stroke::new(LINE, t.color.warning.solid);
        let mut y = body.top();
        while y < body.bottom() {
            p.vline(at, y..=(y + DASH).min(body.bottom()), stroke);
            y += 2.0 * DASH;
        }
        paint_text(
            ui,
            pos2(at - BAR, body.bottom()),
            Align2::RIGHT_BOTTOM,
            &word,
            &t.ty.small,
            t.color.warning.text,
        );
    }
    if let Some(r) = chart.reference {
        p.vline(
            x(r),
            body.y_range(),
            Stroke::new(LINE, t.color.text.primary),
        );
    }
}

/// The chart in words: its unit, the window and the reference.
fn plot_text(chart: &GroupChart) -> String {
    let d = chart.decimals();
    match (chart.window(), chart.reference) {
        (Some((lo, hi)), Some(r)) => tr!(
            "matched-groups-chart-of",
            name = chart.name.as_str(),
            unit = chart.unit(),
            low = format!("{lo:.d$}"),
            high = format!("{hi:.d$}"),
            reference = format!("{r:.d$}")
        ),
        _ => tr!(
            "matched-groups-chart-no-reference",
            name = chart.name.as_str(),
            unit = chart.unit()
        ),
    }
}

/// The Add members… link and its menu: the Nets, pairs and paths not in the group yet,
/// and Make Signal Paths Between Components…
fn add_members(
    ui: &mut Ui,
    cell: Rect,
    chart: &GroupChart,
    candidates: &Candidates,
    out: &mut Vec<CardAction>,
) {
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(cell)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let link = child.add(widgets::link(tr!("matched-groups-add-members")));
    let label = tr!("matched-groups-add-members-of", name = chart.name.as_str());
    link.widget_info(|| WidgetInfo::labeled(Role::Link, true, &label));
    let has = |m: &Member| chart.rows.iter().any(|r| r.member == *m);
    widgets::menu(&link).show(|ui| {
        for (title, list) in [
            (tr!("matched-groups-add-nets"), &candidates.nets),
            (tr!("matched-groups-add-pairs"), &candidates.pairs),
            (tr!("matched-groups-add-paths"), &candidates.paths),
        ] {
            let free: Vec<&(Member, String)> = list.iter().filter(|(m, _)| !has(m)).collect();
            if free.is_empty() {
                ui.add_enabled(false, widgets::menu_item(title));
                continue;
            }
            widgets::menu_button(title).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(ui.ctx().content_rect().height() / 2.0)
                    .show(ui, |ui| {
                        for (member, name) in free {
                            if ui.add(widgets::menu_item(name)).clicked() {
                                out.push(CardAction::AddMember(*member));
                            }
                        }
                    });
            });
        }
        widgets::menu_separator(ui);
        if ui
            .add(widgets::menu_item(tr!("matched-groups-make-paths-between")))
            .clicked()
        {
            out.push(CardAction::MakePaths);
        }
    });
}

/// The kind of a member as a small mark: a Net is one line between two Pads, a
/// Differential Pair two lines, a Signal Path a line through a series Component.
fn kind_mark(ui: &Ui, center: Pos2, kind: MemberKind, ink: Color32) {
    let p = ui.painter();
    let stroke = Stroke::new(MARK_STROKE, ink);
    let (l, r) = (center.x - MARK, center.x + MARK);
    let half = MARK / 2.0;
    match kind {
        MemberKind::DiffPair => {
            for dy in [-half / 1.2, half / 1.2] {
                p.hline(l..=r, center.y + dy, stroke);
            }
        }
        MemberKind::SignalPath => {
            p.hline(l..=center.x - half, center.y, stroke);
            p.hline(center.x + half..=r, center.y, stroke);
            let body = Rect::from_center_size(center, vec2(MARK, MARK - 1.0));
            p.rect_stroke(body, t_radius(ui), stroke, StrokeKind::Inside);
        }
        MemberKind::Net => {
            p.hline(l + half / 1.5..=r - half / 1.5, center.y, stroke);
            p.circle_filled(pos2(l + half / 2.0, center.y), half / 1.5, ink);
            p.circle_filled(pos2(r - half / 2.0, center.y), half / 1.5, ink);
        }
    }
}

fn t_radius(ui: &Ui) -> f32 {
    ui.tokens().radius.mark
}

/// A diamond: the reference.
fn diamond(ui: &Ui, center: Pos2, ink: Color32) {
    let r = DIAMOND;
    let points = vec![
        pos2(center.x, center.y - r),
        pos2(center.x + r, center.y),
        pos2(center.x, center.y + r),
        pos2(center.x - r, center.y),
    ];
    ui.painter()
        .add(egui::Shape::convex_polygon(points, ink, Stroke::NONE));
}

/// Diagonal lines across `rect`: the offset's part of a bar.
fn hatch(ui: &Ui, rect: Rect, ink: Color32) {
    let t = ui.tokens();
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    p.rect_stroke(
        rect,
        0.0,
        Stroke::new(t.stroke.hairline, ink),
        StrokeKind::Inside,
    );
    let stroke = Stroke::new(t.stroke.hairline, ink);
    let mut x = rect.left() - rect.height();
    while x < rect.right() {
        p.line_segment(
            [pos2(x, rect.bottom()), pos2(x + rect.height(), rect.top())],
            stroke,
        );
        x += HATCH;
    }
}

/// One member's row: its name, its bar and its figures.
#[allow(clippy::too_many_arguments)]
fn member_row(
    ui: &mut Ui,
    chart: &GroupChart,
    view: &CardView,
    row: &ChartRow,
    widths: &[f32; 6],
    plot: Rect,
    x: &dyn Fn(f64) -> f32,
    out: &mut Vec<CardAction>,
) {
    let t = ui.tokens();
    let muted = t.color.text.muted;
    let width = widths.iter().sum::<f32>() + 5.0 * GAP;
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW), Sense::click());
    let c = cells(rect, widths);
    let p = ui.painter().clone();
    let selected = view.selected == Some(row.member);
    if selected || response.hovered() {
        let fill = if selected {
            t.color.accent.subtle
        } else {
            t.color.fill.hover
        };
        // Under the name and the figures only, never under the bars.
        p.rect_filled(c[0], t.radius.row, fill);
        p.rect_filled(c[2].union(c[5]), t.radius.row, fill);
    }
    let enabled = chart.enabled;
    let tone = row.tone();
    let ink = if !enabled || tone == Tone::Muted {
        muted
    } else {
        t.color.text.primary
    };
    kind_mark(
        ui,
        pos2(c[0].left() + MARK + BAR, rect.center().y),
        row.member.kind,
        muted,
    );
    left(
        ui,
        c[0].with_min_x(c[0].left() + 2.0 * (MARK + BAR) + BAR),
        &row.name,
        &t.ty.body,
        ink,
    );

    let y = rect.center().y;
    let mark_ink = ink_of(&t, tone, enabled);
    let text_at = c[1].with_min_x(plot.left() + BAR);
    let mut link = None;
    match (row.judged(), row.result) {
        (None, _) if row.no_signal_length => {
            // No figure: the row has no band, and offers a Signal Path instead.
            p.rect_filled(c[1], 0.0, t.color.surface.card);
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(text_at)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let made = child.add(widgets::link(tr!("matched-groups-make-path")));
            let label = tr!("matched-groups-make-path-of", name = row.name.as_str());
            made.widget_info(|| WidgetInfo::labeled(Role::Link, true, &label));
            let made = made.tooltip(tr!("matched-groups-make-path-tip"));
            if made.clicked() {
                out.push(CardAction::MakePath(row.name.clone()));
            }
            link = Some(made);
        }
        (None, _) => {
            p.rect_filled(c[1], 0.0, t.color.surface.card);
            let text = if row.member.kind == MemberKind::SignalPath {
                tr!("matched-groups-broken")
            } else {
                tr!("matched-groups-no-figure")
            };
            left(ui, text_at, &text, &t.ty.small, muted);
        }
        (Some(_), MatchResult::Reference) => {
            if let Some(r) = chart.reference {
                diamond(ui, pos2(x(r), y), mark_ink);
            }
        }
        (Some(judged), result) => {
            let at = x(judged);
            let zero = chart.reference.map_or(at, x);
            let bar = Rect::from_min_max(pos2(at.min(zero), y - BAR), pos2(at.max(zero), y + BAR));
            if result == MatchResult::Incomplete || !enabled {
                p.rect_stroke(
                    bar,
                    t.radius.mark,
                    Stroke::new(t.stroke.hairline, mark_ink),
                    StrokeKind::Inside,
                );
                p.circle(
                    pos2(at, y),
                    BAR,
                    t.color.surface.card,
                    Stroke::new(LINE, mark_ink),
                );
            } else {
                p.rect_filled(bar, t.radius.mark, bar_fill(&t, tone));
                p.circle_filled(pos2(at, y), DOT, mark_ink);
            }
            if row.offset != 0.0
                && let Some(f) = row.figure
            {
                let end = x(f);
                let part =
                    Rect::from_min_max(pos2(at.min(end), y - BAR), pos2(at.max(end), y + BAR));
                hatch(ui, part, mark_ink);
                let note = tr!("matched-groups-offset", offset = signed(row.offset, chart));
                let lead = part.left().min(bar.left()) - BAR;
                paint_text(
                    ui,
                    pos2(lead, y),
                    Align2::RIGHT_CENTER,
                    &note,
                    &t.ty.small,
                    muted,
                );
            }
        }
    }

    let [matched, routed, other] = figures(chart, row);
    right(ui, c[2], &matched, &t.ty.numeric, ink);
    let result = row.result_text(chart.decimals());
    let result_ink = if enabled {
        match tone {
            Tone::Pass => t.color.success.text,
            Tone::Fail => t.color.error.text,
            Tone::Plain => t.color.text.primary,
            // Not measured and Skipped want attention, as their badge does; an
            // incomplete member is only waiting for its route.
            Tone::Muted if row.result == MatchResult::Incomplete => muted,
            Tone::Muted => t.color.warning.text,
        }
    } else {
        muted
    };
    left(ui, c[3], &result, &t.ty.small, result_ink);
    right(ui, c[4], &routed, &t.ty.numeric_small, muted);
    right(ui, c[5], &other, &t.ty.numeric_small, muted);

    let label = tr!(
        "matched-groups-row",
        name = row.name.as_str(),
        figure = matched.as_str(),
        unit = chart.unit(),
        result = result.as_str()
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Row, true, &label));
    if response.clicked() && link.as_ref().is_none_or(|l| !l.clicked()) {
        out.push(CardAction::Select(row.member));
    }
    widgets::row_context_menu(&response, |ui| {
        if ui
            .add(widgets::menu_item(tr!("matched-groups-set-offset")))
            .clicked()
        {
            out.push(CardAction::SetOffset(row.member));
        }
        let target = chart.target == Some(row.member);
        if ui
            .add_enabled(
                !target,
                widgets::menu_item(tr!("matched-groups-make-target")),
            )
            .clicked()
        {
            out.push(CardAction::Target(Some(row.member)));
        }
        widgets::menu_separator(ui);
        if ui
            .add(widgets::menu_item(tr!("matched-groups-remove-member")))
            .clicked()
        {
            out.push(CardAction::RemoveMember(row.member));
        }
    });
}

/// An offset with its sign and unit: "+135 ps", "−1.80 mm".
fn signed(value: f64, chart: &GroupChart) -> String {
    let d = if value.fract() == 0.0 {
        0
    } else {
        chart.decimals()
    };
    let text = format!("{:.d$}", value.abs());
    let sign = if value < 0.0 { "\u{2212}" } else { "+" };
    format!("{sign}{text} {}", chart.unit())
}
