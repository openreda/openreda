//! The Fanout window itself: prototype scene `fanout-dialog`, variant A ("Form +
//! thumbnails"). A name column and the controls beside it, every choice a row of drawn
//! tiles, the counts and the skip reasons in the footer.

use std::collections::HashMap;

use egui::{Align, Align2, Context, CursorIcon, Id, Layout, Role, Sense, Ui, Vec2, vec2};
use reda_engine::model::geom::Nm;
use reda_engine::model::{PadRef, PcbDocument, Side, Uuid};
use reda_engine::pcb::fanout::{
    AutoPick, BgaDirection, Direction, NetsFilter, PadLayout, PickGroup, Reason, Style,
};

use super::{
    FanoutWindow, Planned, REASONS, Target, apply_held, close, drawings, poll, press_apply,
    reason_short,
};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{
    self, BadgeTone, Glyph, TilePick, Tooltip as _, picture_tile, tile_row, tile_size,
};

/// The width of the form's name column, and of its controls.
const NAME: f32 = 72.0;
const CONTROLS: f32 = 400.0;
/// The heights of the style tiles, and of the other rows of tiles.
const STYLE_TILE: f32 = 76.0;
const TILE: f32 = 68.0;
/// A small picture beside a check box or a choice.
const PICTURE: Vec2 = vec2(40.0, 28.0);
/// A Footprint's picture in the Auto picks list.
const MINI: Vec2 = vec2(30.0, 24.0);

/// The window's id: its place and size are kept under it.
pub fn id() -> Id {
    Id::NULL.with("pcb-fanout-window")
}

/// A Via Type the window offers.
struct ViaChoice {
    uuid: Uuid,
    name: String,
    /// Diameter and hole, in mm.
    size: String,
    /// The copper Layers it joins, counted from 0 at the top.
    span: (usize, usize),
    /// Why it cannot be picked: it does not start on the Pads' Layer.
    refused: Option<String>,
}

/// What the window shows about the board.
struct Facts {
    pads: usize,
    footprints: usize,
    designators: HashMap<Uuid, String>,
    numbers: HashMap<PadRef, String>,
    layers: usize,
    /// The copper Layer of the first Pad, counted from 0 at the top.
    pad_layer: usize,
    pad_layer_name: String,
    vias: Vec<ViaChoice>,
}

/// The Pads `targets` stand for, with the copper Layer each is on.
fn target_pads(pcb: &PcbDocument, targets: &[Target]) -> Vec<(PadRef, Uuid)> {
    let copper: Vec<Uuid> = pcb.copper_layers().map(|l| l.uuid).collect();
    let (Some(&top), Some(&bottom)) = (copper.first(), copper.last()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for target in targets {
        let Some(instance) = pcb.footprint(target.footprint()) else {
            continue;
        };
        for pad in reda_engine::pcb::placed::placed_pads(pcb, instance) {
            let pad_ref = PadRef {
                footprint: instance.uuid,
                pad: pad.pad,
            };
            if matches!(*target, Target::Pad(p) if p != pad_ref) {
                continue;
            }
            let layer = if pad.side == Some(Side::Bottom) {
                bottom
            } else {
                top
            };
            out.push((pad_ref, layer));
        }
    }
    out
}

fn facts(pcb: &PcbDocument, targets: &[Target]) -> Facts {
    let pads = target_pads(pcb, targets);
    let copper: Vec<Uuid> = pcb.copper_layers().map(|l| l.uuid).collect();
    let index = |layer: Uuid| copper.iter().position(|l| *l == layer).unwrap_or(0);
    let layer_name = |layer: Uuid| {
        (pcb.layers().layer(layer))
            .map(|l| crate::panels::layers::layer_name(pcb, l))
            .unwrap_or_default()
    };
    let first = pads.first().map_or(copper.first().copied(), |p| Some(p.1));
    let mut footprints: Vec<Uuid> = pads.iter().map(|p| p.0.footprint).collect();
    footprints.dedup();
    let vias = (pcb.stackup().via_types.iter())
        .map(|kind| {
            let off = pads
                .iter()
                .find(|(_, layer)| !reda_engine::pcb::fanout::starts_on(kind, *layer));
            let name = crate::pcb::via_type_name(pcb, kind);
            let refused = off.map(|(_, layer)| {
                tr!(
                    "fanout-via-refused",
                    via = name.clone(),
                    layer = layer_name(kind.from),
                    pads = layer_name(*layer)
                )
            });
            ViaChoice {
                uuid: kind.uuid,
                size: format!("{}/{}", mm(kind.diameter.start), mm(kind.hole)),
                name,
                span: (
                    index(kind.from).min(index(kind.to)),
                    index(kind.from).max(index(kind.to)),
                ),
                refused,
            }
        })
        .collect();
    Facts {
        pads: pads.len(),
        footprints: footprints.len(),
        designators: (pcb.footprints())
            .map(|f| (f.uuid, f.designator.clone()))
            .collect(),
        numbers: pads
            .iter()
            .filter_map(|(p, _)| Some((*p, pcb.footprint_pad(*p)?.number.clone())))
            .collect(),
        layers: copper.len(),
        pad_layer: first.map_or(0, index),
        pad_layer_name: first.map(layer_name).unwrap_or_default(),
        vias,
    }
}

/// A length in mm, as the window writes it.
fn mm(length: Nm) -> String {
    let text = format!("{:.3}", length.0 as f64 / 1e6);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// A typed distance in mm, if it is one.
fn parse_mm(text: &str) -> Option<Nm> {
    let value: f64 = text.trim().replace(',', ".").parse().ok()?;
    (value.is_finite() && value >= 0.0).then(|| Nm((value * 1e6).round() as i64))
}

fn style_label(style: Style) -> String {
    match style {
        Style::Auto => tr!("fanout-style-auto"),
        Style::Rows => tr!("fanout-style-rows"),
        Style::Bga => tr!("fanout-style-bga"),
        Style::UnderPad => tr!("fanout-style-under-pad"),
    }
}

const STYLES: [Style; 4] = [Style::Auto, Style::Rows, Style::Bga, Style::UnderPad];

const DIRECTIONS: [Direction; 5] = [
    Direction::Out,
    Direction::In,
    Direction::OutThenIn,
    Direction::InThenOut,
    Direction::Alternating,
];

/// A `rows` direction in full, and as a tile's label.
fn direction_label(direction: Direction) -> (String, String) {
    match direction {
        Direction::Out => (tr!("fanout-rows-out"), tr!("fanout-rows-out")),
        Direction::In => (tr!("fanout-rows-in"), tr!("fanout-rows-in")),
        Direction::OutThenIn => (tr!("fanout-rows-out-then-in"), tr!("fanout-rows-out-in")),
        Direction::InThenOut => (tr!("fanout-rows-in-then-out"), tr!("fanout-rows-in-out")),
        Direction::Alternating => (tr!("fanout-rows-alternating"), tr!("fanout-rows-alternate")),
    }
}

const BGA_DIRECTIONS: [BgaDirection; 6] = [
    BgaDirection::AwayFromCenter,
    BgaDirection::TowardCenter,
    BgaDirection::NorthEast,
    BgaDirection::SouthEast,
    BgaDirection::SouthWest,
    BgaDirection::NorthWest,
];

/// A `bga` direction in full, and as a tile's label.
fn bga_label(direction: BgaDirection) -> (String, String) {
    match direction {
        BgaDirection::AwayFromCenter => (tr!("fanout-bga-away"), tr!("fanout-bga-away-short")),
        BgaDirection::TowardCenter => (tr!("fanout-bga-toward"), tr!("fanout-bga-toward-short")),
        BgaDirection::NorthEast => (tr!("fanout-bga-north-east"), tr!("fanout-bga-ne")),
        BgaDirection::SouthEast => (tr!("fanout-bga-south-east"), tr!("fanout-bga-se")),
        BgaDirection::SouthWest => (tr!("fanout-bga-south-west"), tr!("fanout-bga-sw")),
        BgaDirection::NorthWest => (tr!("fanout-bga-north-west"), tr!("fanout-bga-nw")),
    }
}

fn layout_text(layout: PadLayout) -> String {
    match layout {
        PadLayout::Grid { rows, columns } => {
            tr!("fanout-layout-grid", rows = rows, columns = columns)
        }
        PadLayout::Few { pads } => tr!("fanout-layout-few", pads = pads),
        PadLayout::Rows { sides } => tr!("fanout-layout-rows", sides = sides),
        PadLayout::Other { .. } => tr!("fanout-layout-other"),
    }
}

fn pick_text(group: &PickGroup) -> String {
    match (group.style, group.direction) {
        (Style::Rows, Some(direction)) => tr!(
            "fanout-pick-rows",
            direction = direction_label(direction).0.to_lowercase()
        ),
        (style, _) => style_label(style),
    }
}

/// Text in the small style, muted.
fn small(ui: &mut Ui, text: impl Into<String>) -> egui::Response {
    let t = ui.tokens();
    ui.label(t.ty.small.rich(text.into()).color(t.color.text.muted))
}

/// A hairline across the width, with `stack` above and below.
fn rule(ui: &mut Ui) {
    let t = ui.tokens();
    ui.add_space(t.space.stack);
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), t.stroke.hairline),
        Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::ZERO, t.color.stroke.hairline);
    ui.add_space(t.space.stack);
}

/// One named row of the form: the name in muted text, the controls beside it.
fn field(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui)) {
    let t = ui.tokens();
    ui.horizontal_top(|ui| {
        let (rect, response) =
            ui.allocate_exact_size(vec2(NAME, t.control_height()), Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(Role::Label, true, name));
        ui.painter().text(
            rect.left_center(),
            Align2::LEFT_CENTER,
            name,
            t.ty.body.font_id(),
            t.color.text.muted,
        );
        ui.vertical(add);
    });
    ui.add_space(t.space.stack);
}

/// Shows the window while it is open, keeps its preview up to date and runs Apply. The
/// window calls it every frame.
pub fn show(ctx: &Context, shell: &mut Shell) {
    let now = ctx.input(|i| i.time);
    if apply_held(shell) {
        return;
    }
    if let Some(wait) = poll(shell, now) {
        ctx.request_repaint_after(wait);
    }
    let Some(mut w) = super::state_mut(shell).and_then(|s| s.window.take()) else {
        return;
    };
    let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
        return;
    };
    if pcb.uuid != w.document {
        return;
    }
    let facts = facts(pcb, &w.targets);
    let before = w.settings.clone();
    let mut action = None;
    let mut open = true;
    widgets::window(id(), tr!("fanout-title"))
        .open(&mut open)
        .resizable(true)
        .default_pos(egui::pos2(24.0, 96.0))
        .show(ctx, |ui| action = content(ui, &mut w, &facts));
    if w.settings != before {
        w.changed_at(now);
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(super::PAUSE));
    }
    let waiting = w.apply_next;
    if let Some(state) = super::state_mut(shell) {
        state.window = Some(w);
    }
    if waiting {
        ctx.set_cursor_icon(CursorIcon::Wait);
    }
    if !open || matches!(action, Some(Action::Cancel)) {
        close(shell);
    } else if matches!(action, Some(Action::Apply)) && press_apply(shell) {
        // Expected to be slow: the wait cursor shows this frame, the add runs next.
        ctx.set_cursor_icon(CursorIcon::Wait);
        ctx.request_repaint();
    }
}

enum Action {
    Apply,
    Cancel,
}

fn content(ui: &mut Ui, w: &mut FanoutWindow, facts: &Facts) -> Option<Action> {
    let t = ui.tokens();
    ui.set_min_width(NAME + t.space.gap + CONTROLS);
    let shown = w.shown().cloned();
    field(ui, &tr!("fanout-nets"), |ui| {
        ui.horizontal(|ui| {
            let options = [
                (NetsFilter::All, tr!("fanout-nets-all")),
                (NetsFilter::Power, tr!("fanout-nets-power")),
                (NetsFilter::Signal, tr!("fanout-nets-signal")),
            ];
            ui.add(widgets::segmented(&mut w.settings.nets, &options));
            small(
                ui,
                tr!(
                    "fanout-of-pads",
                    pads = facts.pads,
                    footprints = facts.footprints
                ),
            );
        });
    });
    field(ui, &tr!("fanout-style"), |ui| {
        let size = tile_size(CONTROLS, STYLES.len(), STYLE_TILE);
        tile_row(ui, |ui| {
            for style in STYLES {
                let pick = pick(w.settings.style == style);
                let label = style_label(style);
                let r = picture_tile(ui, size, pick, Some(&label), &label, drawings::style(style));
                if r.clicked() {
                    w.settings.style = style;
                }
            }
        });
    });
    let style = w.settings.style;
    if style == Style::Auto {
        field(ui, &tr!("fanout-auto-picks"), |ui| {
            auto_picks(ui, shown.as_ref(), facts);
        });
    }
    if matches!(style, Style::Auto | Style::Rows) {
        field(ui, &tr!("fanout-rows"), |ui| rows(ui, w));
    }
    if matches!(style, Style::Auto | Style::Bga) {
        field(ui, &tr!("fanout-bga"), |ui| bga(ui, w));
    }
    if style == Style::UnderPad {
        field(ui, &tr!("fanout-style-under-pad"), |ui| {
            small(ui, tr!("fanout-under-pad-note"));
        });
    }
    field(ui, &tr!("fanout-via-type"), |ui| via_types(ui, w, facts));
    rule(ui);
    footer(ui, w, shown.as_ref());
    let mut action = None;
    // A refused run cannot be applied; before the first preview ends, Apply runs as is.
    let params = w.params();
    let refused = (w.preview.as_ref()).is_some_and(|p| p.params == params && p.outcome.is_err());
    let apply_on = !refused;
    widgets::button_row(ui, |ui| {
        let apply = ui.add_enabled(apply_on, widgets::button(tr!("fanout-apply")).primary());
        if apply.clicked() {
            action = Some(Action::Apply);
        }
        if ui.add(widgets::button(tr!("dialog-cancel"))).clicked() {
            action = Some(Action::Cancel);
        }
    });
    action
}

fn pick(on: bool) -> TilePick {
    if on { TilePick::Yes } else { TilePick::No }
}

fn rows(ui: &mut Ui, w: &mut FanoutWindow) {
    if w.settings.style == Style::Rows {
        let size = tile_size(CONTROLS, DIRECTIONS.len(), TILE);
        tile_row(ui, |ui| {
            for direction in DIRECTIONS {
                let (long, short) = direction_label(direction);
                let pick = pick(w.settings.rows_direction == direction);
                let r = picture_tile(
                    ui,
                    size,
                    pick,
                    Some(&short),
                    &long,
                    drawings::rows(direction),
                );
                if r.tooltip(long).clicked() {
                    w.settings.rows_direction = direction;
                }
            }
        });
    }
    // The Pad-to-Via distance: `minimum`, or a typed length.
    ui.horizontal(|ui| {
        let mut minimum = w.settings.distance.is_none();
        let name = tr!("fanout-distance");
        widgets::picture(ui, PICTURE, drawings::distance(minimum));
        let options = [
            (true, tr!("fanout-distance-minimum")),
            (false, tr!("fanout-distance-typed")),
        ];
        ui.add(widgets::segmented(&mut minimum, &options));
        let typed = parse_mm(&w.typed);
        let field = ui.add_enabled(
            !minimum,
            widgets::number_field(&mut w.typed)
                .unit("mm")
                .width(88.0)
                .invalid(!minimum && typed.is_none()),
        );
        field.widget_info(|| egui::WidgetInfo::labeled(Role::TextInput, !minimum, &name));
        w.settings.distance = if minimum {
            None
        } else {
            parse_mm(&w.typed)
                .or(w.settings.distance)
                .or(typed)
                .or(Some(super::TYPED))
        };
    });
    ui.horizontal(|ui| {
        let name = tr!("fanout-stagger");
        widgets::picture(ui, PICTURE, drawings::stagger(w.settings.stagger));
        ui.add(widgets::checkbox(&mut w.settings.stagger, name));
    });
}

fn bga(ui: &mut Ui, w: &mut FanoutWindow) {
    let size = tile_size(CONTROLS, BGA_DIRECTIONS.len(), TILE);
    tile_row(ui, |ui| {
        for direction in BGA_DIRECTIONS {
            let (long, short) = bga_label(direction);
            let pick = pick(w.settings.bga_direction == direction);
            let r = picture_tile(
                ui,
                size,
                pick,
                Some(&short),
                &long,
                drawings::bga(direction),
            );
            if r.tooltip(long).clicked() {
                w.settings.bga_direction = direction;
            }
        }
    });
    ui.horizontal(|ui| {
        let name = tr!("fanout-skip-outer-rows");
        let paint = drawings::outer_rows(w.settings.skip_outer_rows);
        widgets::picture(ui, PICTURE, paint);
        ui.add(widgets::checkbox(&mut w.settings.skip_outer_rows, name));
    });
}

fn via_types(ui: &mut Ui, w: &mut FanoutWindow, facts: &Facts) {
    let size = tile_size(CONTROLS, (facts.vias.len() + 1).max(5), TILE);
    tile_row(ui, |ui| {
        let label = tr!("fanout-via-track-tool");
        let paint = drawings::via_span(facts.layers, facts.pad_layer, None);
        let r = picture_tile(
            ui,
            size,
            pick(w.settings.via_type.is_none()),
            Some(&label),
            &label,
            paint,
        );
        if r.tooltip(tr!("fanout-via-track-tool-note")).clicked() {
            w.settings.via_type = None;
        }
        for via in &facts.vias {
            let pick = match (&via.refused, w.settings.via_type == Some(via.uuid)) {
                (Some(_), _) => TilePick::Refused,
                (None, on) => pick(on),
            };
            let paint = drawings::via_span(facts.layers, facts.pad_layer, Some(via.span));
            let r = picture_tile(ui, size, pick, Some(&via.name), &via.name, paint);
            let hover = via
                .refused
                .clone()
                .unwrap_or_else(|| format!("{} · {} mm", via.name, via.size));
            if r.tooltip(hover).clicked() {
                w.settings.via_type = Some(via.uuid);
            }
        }
    });
    let caption = match (w.settings.via_type).and_then(|v| facts.vias.iter().find(|c| c.uuid == v))
    {
        None => tr!("fanout-via-track-tool-note"),
        Some(via) => format!("{} · {} mm", via.name, via.size),
    };
    small(ui, caption);
    let refused: Vec<&str> = (facts.vias.iter())
        .filter(|v| v.refused.is_some())
        .map(|v| v.name.as_str())
        .collect();
    if !refused.is_empty() {
        ui.add(widgets::invalid_message(tr!(
            "fanout-via-refused-all",
            count = refused.len(),
            names = join(&refused),
            layer = facts.pad_layer_name.clone()
        )));
    }
}

/// "A", "A and B", "A, B and C".
fn join(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => tr!("fanout-and", first = rest.join(", "), last = *last),
    }
}

/// What `auto` picked for each selected Footprint, drawn and written.
fn auto_picks(ui: &mut Ui, shown: Option<&Planned>, facts: &Facts) {
    let Some(plan) = shown else {
        small(ui, tr!("fanout-previewing"));
        return;
    };
    let fanned: std::collections::HashSet<PadRef> = plan.fanned_out.iter().copied().collect();
    for AutoPick {
        footprint,
        layout,
        picks,
    } in &plan.auto
    {
        let designator = facts
            .designators
            .get(footprint)
            .cloned()
            .unwrap_or_default();
        for (i, group) in picks.iter().enumerate() {
            let (who, why) = if i == 0 {
                (designator.clone(), layout_text(*layout))
            } else {
                let who = match group.pads.as_slice() {
                    [pad] => {
                        let pad = PadRef {
                            footprint: *footprint,
                            pad: *pad,
                        };
                        let number = facts.numbers.get(&pad).cloned().unwrap_or_default();
                        tr!(
                            "fanout-auto-pad",
                            designator = designator.clone(),
                            pad = number
                        )
                    }
                    pads => tr!(
                        "fanout-auto-pads",
                        designator = designator.clone(),
                        count = pads.len()
                    ),
                };
                (who, tr!("fanout-layout-other"))
            };
            let done = (group.pads.iter())
                .filter(|p| {
                    fanned.contains(&PadRef {
                        footprint: *footprint,
                        pad: **p,
                    })
                })
                .count();
            pick_line(ui, &who, &why, group, done);
        }
    }
}

fn pick_line(ui: &mut Ui, who: &str, why: &str, group: &PickGroup, done: usize) {
    let t = ui.tokens();
    let what = pick_text(group);
    let count = tr!("fanout-auto-count", done = done, total = group.pads.len());
    let line = ui.horizontal(|ui| {
        match group.direction {
            Some(direction) => widgets::picture(ui, MINI, drawings::rows(direction)),
            None => widgets::picture(ui, MINI, drawings::style(group.style)),
        };
        let cell = |ui: &mut Ui, width: f32, text: &str, strong: bool| {
            let (rect, response) = ui.allocate_exact_size(vec2(width, MINI.y), Sense::hover());
            response.widget_info(|| egui::WidgetInfo::labeled(Role::Label, true, text));
            let (style, ink) = if strong {
                (&t.ty.body_strong, t.color.text.primary)
            } else {
                (&t.ty.body, t.color.text.muted)
            };
            ui.painter().text(
                rect.left_center(),
                Align2::LEFT_CENTER,
                text,
                style.font_id(),
                ink,
            );
        };
        cell(ui, 66.0, who, true);
        cell(ui, 112.0, why, false);
        ui.add(widgets::glyph(Glyph::Arrow));
        ui.label(t.ty.body.rich(what.clone()).color(t.color.text.primary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            small(ui, count.clone());
        });
    });
    // To assistive technology the line is one label.
    let text = tr!(
        "fanout-auto-line",
        who = who,
        why = why,
        what = what,
        count = count
    );
    let id = ui.scope_id().with(("fanout-auto-line", who));
    let response = ui.interact(line.response.rect, id, Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(Role::Label, true, &text));
}

/// The counts, and the reasons that apply with their marks.
fn footer(ui: &mut Ui, w: &FanoutWindow, shown: Option<&Planned>) {
    if let Some(error) =
        (w.error.clone()).or_else(|| w.preview.as_ref().and_then(|p| p.outcome.clone().err()))
    {
        ui.add(widgets::invalid_message(error));
    }
    let Some(plan) = shown else {
        small(ui, tr!("fanout-previewing"));
        return;
    };
    ui.horizontal(|ui| {
        let fanned = plan.fanned_out.len();
        ui.add(widgets::badge(tr!("fanout-to-fan-out", count = fanned)).tone(BadgeTone::Accent));
        ui.add(widgets::badge(tr!(
            "fanout-skipped",
            count = plan.skipped.len()
        )));
    });
    legend(ui, &counts(&plan.skipped));
}

/// The skipped Pads by reason, in [`REASONS`] order, the empty ones left out.
pub fn counts(skipped: &[reda_engine::pcb::fanout::Skipped]) -> Vec<(Reason, usize)> {
    REASONS
        .into_iter()
        .map(|r| (r, skipped.iter().filter(|s| s.reason == r).count()))
        .filter(|(_, n)| *n > 0)
        .collect()
}

/// The skip reasons that apply, each with its mark and count, wrapped to the width.
fn legend(ui: &mut Ui, counts: &[(Reason, usize)]) {
    let t = ui.tokens();
    let font = t.ty.small.font_id();
    let width = ui.available_width();
    let line = t.ty.small.line + t.space.gap / 4.0;
    // The mark's room, with a gap before the text.
    let lead = t.ty.small.line + t.space.gap / 2.0;
    let (mut x, mut y) = (0.0_f32, 0.0_f32);
    let mut items = Vec::new();
    for &(reason, count) in counts {
        let text = tr!(
            "fanout-legend",
            count = count,
            reason = reason_short(reason)
        );
        let galley = ui
            .painter()
            .layout_no_wrap(text.clone(), font.clone(), t.color.text.muted);
        let w = lead + galley.size().x + t.space.panel;
        if x > 0.0 && x + w - t.space.panel > width {
            x = 0.0;
            y += line;
        }
        items.push((vec2(x, y), vec2(w, line), reason, galley, text));
        x += w;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(width, y + line), Sense::hover());
    for (at, size, reason, galley, text) in items {
        let min = rect.min + at;
        let item = egui::Rect::from_min_size(min, size);
        let response = ui.interact(
            item,
            ui.scope_id().with(("fanout-legend", text.as_str())),
            Sense::hover(),
        );
        response.widget_info(|| egui::WidgetInfo::labeled(Role::Label, true, &text));
        let mark = min + vec2(t.ty.small.line / 2.0, line / 2.0);
        drawings::reason_glyph(ui.painter(), mark, reason, &t);
        let text_at = min + vec2(lead, (line - galley.size().y) / 2.0);
        ui.painter().galley(text_at, galley, t.color.text.muted);
    }
}
