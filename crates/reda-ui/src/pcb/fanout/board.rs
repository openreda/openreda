//! What the fanout draws on the board (prototype scenes `fanout-dialog` and
//! `fanout-result`, variant C):
//!
//! - **While the window is open,** the preview: the Tracks and Vias it would add in the
//!   accent colour, each skipped Pad marked by its reason, and one tag per Footprint and
//!   reason ("6 × no room", or "Pad J9 · no room" for one).
//! - **After Apply,** until the board changes or the card is closed: each skipped Pad
//!   marked and tagged on its own, but for the reasons that are by design, which keep one
//!   tag per Footprint; and the result card in the canvas's corner, with the counts, Undo
//!   and List in Messages.
//!
//! Tags sit outside their Footprint, on the side nearest their Pad, spread so none lands
//! on another, each with a leader to its Pad. To assistive technology a tag is a label.

use std::collections::HashMap;

use egui::{
    Align, Align2, Area, Id, Layout, Order, Painter, Pos2, Rect, Role, Sense, Stroke, StrokeKind,
    Ui, Vec2, WidgetInfo, pos2, vec2,
};
use reda_engine::model::{PadRef, PcbDocument, Uuid};
use reda_engine::pcb::fanout::{Reason, Skipped};
use serde_json::{Value, json};

use super::{
    Planned, applied_now, by_design, dismiss, drawings, list_in_messages, reason_label,
    reason_short, window, window::counts,
};
use crate::canvas::CanvasInputs;
use crate::shell::Shell;
use crate::theme::{Tokens, TokensExt as _};
use crate::tr;
use crate::widgets::{self, Glyph, Status};

/// The result card's width (the prototype's).
const CARD: f32 = 248.0;

/// A Pad on screen.
#[derive(Clone, Copy)]
struct PadOnScreen {
    at: Pos2,
    /// Half its smaller side, at least a few points.
    radius: f32,
}

/// The Pads of the Footprints `footprints` on screen.
fn pads_on_screen(
    pcb: &PcbDocument,
    footprints: impl IntoIterator<Item = Uuid>,
    input: &CanvasInputs,
) -> HashMap<PadRef, PadOnScreen> {
    let scale = input.camera.nm_per_point.max(1.0);
    let mut out = HashMap::new();
    for footprint in footprints {
        let Some(instance) = pcb.footprint(footprint) else {
            continue;
        };
        for pad in reda_engine::pcb::placed::placed_pads(pcb, instance) {
            let at = input.screen_point((pad.at.x.0 as f64, pad.at.y.0 as f64));
            let side = pad.outline.width.0.min(pad.outline.height.0) as f64;
            let radius = ((side / 2.0 / scale) as f32).max(2.0);
            out.insert(
                PadRef {
                    footprint,
                    pad: pad.pad,
                },
                PadOnScreen { at, radius },
            );
        }
    }
    out
}

/// Draws the preview or the last result on the board's canvas, and the result card;
/// returns the Commands its buttons ask for.
pub fn draw(ui: &Ui, shell: &mut Shell, input: &CanvasInputs) -> Vec<(String, Value)> {
    let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
        return Vec::new();
    };
    let document = pcb.uuid;
    if let Some(w) = window(shell).filter(|w| w.document == document) {
        if let Some(plan) = w.shown() {
            let plan = plan.clone();
            preview(ui, pcb, &plan, input);
        }
        return Vec::new();
    }
    let Some(applied) = applied_now(shell)
        .filter(|a| a.document == document)
        .cloned()
    else {
        return Vec::new();
    };
    let footprints = footprints_of(&applied.skipped);
    let pads = pads_on_screen(pcb, footprints, input);
    let painter = ui.painter_at(input.rect);
    marks(&painter, &pads, &applied.skipped, &ui.tokens());
    let tags = tags(pcb, &applied.skipped, true);
    place_tags(ui, &painter, input, &pads, &tags);
    let mut out = Vec::new();
    match card(ui, input, applied.fanned, &applied.skipped) {
        Some(CardAction::Undo) => {
            dismiss(shell);
            out.push(("edit.undo".to_owned(), json!({"document": document})));
        }
        Some(CardAction::List) => list_in_messages(shell),
        Some(CardAction::Close) => dismiss(shell),
        None => {}
    }
    out
}

fn footprints_of(skipped: &[Skipped]) -> Vec<Uuid> {
    let mut out: Vec<Uuid> = Vec::new();
    for s in skipped {
        if !out.contains(&s.pad.footprint) {
            out.push(s.pad.footprint);
        }
    }
    out
}

/// The preview: what would be added, in the accent colour, and the skipped Pads.
fn preview(ui: &Ui, pcb: &PcbDocument, plan: &Planned, input: &CanvasInputs) {
    let t = ui.tokens();
    let painter = ui.painter_at(input.rect);
    let scale = input.camera.nm_per_point.max(1.0);
    let px = |nm: i64| (nm as f64 / scale) as f32;
    let at = |p: reda_engine::model::geom::Point| input.screen_point((p.x.0 as f64, p.y.0 as f64));
    let fan = t.color.accent.solid;
    for track in &plan.tracks {
        let width = px(track.width.0).max(t.stroke.hairline);
        painter.line_segment([at(track.from), at(track.to)], Stroke::new(width, fan));
    }
    for via in &plan.vias {
        let c = at(via.at);
        let r = px(via.diameter.start.0 / 2).max(t.stroke.accent_line);
        painter.circle_filled(c, r, fan);
        painter.circle_filled(c, px(via.hole.0 / 2).min(r / 2.0), t.color.surface.base);
    }
    let footprints = footprints_of(&plan.skipped);
    let pads = pads_on_screen(pcb, footprints, input);
    marks(&painter, &pads, &plan.skipped, &t);
    let tags = tags(pcb, &plan.skipped, false);
    place_tags(ui, &painter, input, &pads, &tags);
}

/// Each skipped Pad's mark; the Pads of the outer rows are dimmed instead.
fn marks(p: &Painter, pads: &HashMap<PadRef, PadOnScreen>, skipped: &[Skipped], t: &Tokens) {
    for s in skipped {
        let Some(pad) = pads.get(&s.pad) else {
            continue;
        };
        if s.reason == Reason::OuterRows {
            p.circle_filled(pad.at, pad.radius, t.color.surface.scrim);
        }
        drawings::reason_mark(p, pad.at, pad.radius, s.reason, t.color.text.primary, t);
    }
}

/// A tag: its text, its reason and the Pads it stands for, all on one Footprint. A tag
/// for several points at the one nearest the Footprint's edge.
struct Tag {
    pads: Vec<PadRef>,
    reason: Reason,
    text: String,
}

impl Tag {
    fn footprint(&self) -> Option<Uuid> {
        self.pads.first().map(|p| p.footprint)
    }
}

/// The tags of `skipped`: one per Footprint and reason, or with `each` one per Pad but
/// for the reasons that are by design.
fn tags(pcb: &PcbDocument, skipped: &[Skipped], each: bool) -> Vec<Tag> {
    let number = |pad: PadRef| {
        pcb.footprint_pad(pad)
            .map(|p| p.number.clone())
            .unwrap_or_default()
    };
    let mut out: Vec<Tag> = Vec::new();
    for footprint in footprints_of(skipped) {
        for reason in super::REASONS {
            let pads: Vec<PadRef> = (skipped.iter())
                .filter(|s| s.pad.footprint == footprint && s.reason == reason)
                .map(|s| s.pad)
                .collect();
            if pads.is_empty() {
                continue;
            }
            if pads.len() == 1 || (each && !by_design(reason)) {
                out.extend(pads.into_iter().map(|pad| Tag {
                    pads: vec![pad],
                    reason,
                    text: tr!(
                        "fanout-tag-pad",
                        pad = number(pad),
                        reason = reason_short(reason)
                    ),
                }));
            } else {
                out.push(Tag {
                    text: tr!(
                        "fanout-tag-many",
                        count = pads.len(),
                        reason = reason_short(reason)
                    ),
                    pads,
                    reason,
                });
            }
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

/// Lays the tags out round their Footprints and draws them.
fn place_tags(
    ui: &Ui,
    p: &Painter,
    input: &CanvasInputs,
    pads: &HashMap<PadRef, PadOnScreen>,
    tags: &[Tag],
) {
    let t = ui.tokens();
    let font = t.ty.small.font_id();
    let height = t.ty.small.line + t.space.gap / 2.0;
    let lead = t.ty.small.line;
    let pad_x = t.space.gap;
    let apart = t.space.gap / 2.0;
    let mut placed: Vec<(Rect, Pos2, &Tag)> = Vec::new();
    let mut footprints: Vec<Uuid> = Vec::new();
    for footprint in tags.iter().filter_map(Tag::footprint) {
        if !footprints.contains(&footprint) {
            footprints.push(footprint);
        }
    }
    for footprint in footprints {
        // The Footprint's box on screen, and room round it.
        let mut body = Rect::NOTHING;
        for (_, at) in pads.iter().filter(|(k, _)| k.footprint == footprint) {
            body = body.union(Rect::from_center_size(at.at, Vec2::splat(at.radius * 2.0)));
        }
        if !body.is_positive() {
            continue;
        }
        let body = body.expand(t.space.panel);
        let mut sides: HashMap<u8, Vec<(f32, f32, Pos2, &Tag)>> = HashMap::new();
        // The side of the box nearest `to`, and how near; on a tie the earlier of top,
        // bottom, left and right.
        let nearest = |to: Pos2| {
            [
                (Side::Top, to.y - body.top()),
                (Side::Bottom, body.bottom() - to.y),
                (Side::Left, to.x - body.left()),
                (Side::Right, body.right() - to.x),
            ]
            .into_iter()
            .reduce(|a, b| if b.1 < a.1 - 0.5 { b } else { a })
            .unwrap_or((Side::Top, 0.0))
        };
        for tag in tags.iter().filter(|tag| tag.footprint() == Some(footprint)) {
            // The Pad nearest the box's edge, the top left one of those.
            let anchor = (tag.pads.iter())
                .filter_map(|p| pads.get(p))
                .map(|p| {
                    (
                        nearest(p.at).1.round(),
                        p.at.y.round(),
                        p.at.x.round(),
                        p.at,
                    )
                })
                .min_by(|a, b| {
                    (a.0, a.1, a.2)
                        .partial_cmp(&(b.0, b.1, b.2))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            let Some((_, _, _, to)) = anchor else {
                continue;
            };
            let side = nearest(to).0;
            let width = p
                .layout_no_wrap(tag.text.clone(), font.clone(), t.color.text.primary)
                .size()
                .x
                + lead
                + pad_x * 1.5;
            let along = if matches!(side, Side::Left | Side::Right) {
                to.y
            } else {
                to.x
            };
            sides
                .entry(side as u8)
                .or_default()
                .push((along, width, to, tag));
        }
        for side in [Side::Left, Side::Right, Side::Top, Side::Bottom] {
            let Some(mut group) = sides.remove(&(side as u8)) else {
                continue;
            };
            group.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut last = f32::NEG_INFINITY;
            for (along, width, to, tag) in group {
                let rect = match side {
                    Side::Left | Side::Right => {
                        let y = (along - height / 2.0).max(last + apart);
                        last = y + height;
                        let x = if side == Side::Left {
                            body.left() - width
                        } else {
                            body.right()
                        };
                        Rect::from_min_size(pos2(x, y), vec2(width, height))
                    }
                    Side::Top | Side::Bottom => {
                        let x = (along - width / 2.0).max(last + apart);
                        last = x + width;
                        let y = if side == Side::Top {
                            body.top() - height
                        } else {
                            body.bottom()
                        };
                        Rect::from_min_size(pos2(x, y), vec2(width, height))
                    }
                };
                placed.push((rect, to, tag));
            }
        }
    }
    let leader = Stroke::new(t.stroke.hairline, t.color.text.muted);
    for (rect, to, _) in &placed {
        let from = pos2(
            to.x.clamp(rect.left(), rect.right()),
            to.y.clamp(rect.top(), rect.bottom()),
        );
        p.line_segment([from, *to], leader);
    }
    for (i, (rect, _, tag)) in placed.iter().enumerate() {
        p.rect_filled(*rect, t.radius.control, t.color.surface.floating);
        let rim = Stroke::new(t.stroke.hairline, t.color.stroke.strong);
        p.rect_stroke(*rect, t.radius.control, rim, StrokeKind::Inside);
        let mark = pos2(rect.left() + pad_x / 2.0 + lead / 2.0, rect.center().y);
        drawings::reason_glyph(p, mark, tag.reason, &t);
        p.text(
            pos2(rect.left() + pad_x / 2.0 + lead, rect.center().y),
            Align2::LEFT_CENTER,
            &tag.text,
            font.clone(),
            t.color.text.primary,
        );
        if input.rect.intersects(*rect) {
            let id = input.response.id.with(("fanout-tag", i));
            let response = ui.interact(*rect, id, Sense::hover());
            let text = tag.text.clone();
            response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
        }
    }
}

enum CardAction {
    Undo,
    List,
    Close,
}

/// The result card in the canvas's lower right corner.
fn card(ui: &Ui, input: &CanvasInputs, fanned: usize, skipped: &[Skipped]) -> Option<CardAction> {
    let t = ui.tokens();
    let mut action = None;
    let margin = t.space.panel;
    Area::new(Id::NULL.with("pcb-fanout-result"))
        .order(Order::Middle)
        .pivot(Align2::RIGHT_BOTTOM)
        .fixed_pos(input.rect.right_bottom() - Vec2::splat(margin))
        .show(ui.ctx(), |ui| {
            widgets::floating_frame(&t)
                .inner_margin(t.space.panel)
                .show(ui, |ui| {
                    ui.set_width(CARD);
                    ui.horizontal(|ui| {
                        ui.add(widgets::status_mark(Status::Success));
                        ui.label(
                            t.ty.body_strong
                                .rich(tr!("fanout-result-fanned", count = fanned))
                                .color(t.color.text.primary),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let close = ui.add(widgets::glyph_button(Glyph::Close));
                            crate::a11y::name(
                                &close,
                                Role::Button,
                                true,
                                &tr!("fanout-result-close"),
                                None,
                                None,
                            );
                            if close.clicked() {
                                action = Some(CardAction::Close);
                            }
                        });
                    });
                    if !skipped.is_empty() {
                        ui.label(
                            t.ty.body
                                .rich(tr!("fanout-result-skipped", count = skipped.len()))
                                .color(t.color.text.muted),
                        );
                        ui.add_space(t.space.stack);
                        for (reason, count) in counts(skipped) {
                            ui.horizontal(|ui| {
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::splat(t.ty.body.line),
                                    Sense::hover(),
                                );
                                drawings::reason_glyph(ui.painter(), rect.center(), reason, &t);
                                ui.label(
                                    t.ty.body
                                        .rich(reason_label(reason))
                                        .color(t.color.text.primary),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        t.ty.numeric
                                            .rich(count.to_string())
                                            .color(t.color.text.primary),
                                    );
                                });
                            });
                        }
                    }
                    ui.add_space(t.space.stack);
                    let (rect, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), t.stroke.hairline),
                        Sense::hover(),
                    );
                    ui.painter().rect_filled(
                        rect,
                        egui::CornerRadius::ZERO,
                        t.color.stroke.hairline,
                    );
                    ui.add_space(t.space.stack);
                    ui.horizontal(|ui| {
                        if ui.add(widgets::button(tr!("fanout-result-undo"))).clicked() {
                            action = Some(CardAction::Undo);
                        }
                        let list = ui.add_enabled(
                            !skipped.is_empty(),
                            widgets::button(tr!("fanout-result-list")),
                        );
                        if list.clicked() {
                            action = Some(CardAction::List);
                        }
                    });
                });
        });
    action
}
