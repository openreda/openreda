//! The structure the picked row solves, drawn under the profile's rows
//! (prototype scenes `imp-detail` and
//! `imp-detail-coplanar`, variant C): the Track or pair with its etch, the side copper of a
//! coplanar kind, the Dielectrics to its Reference Layers, and solder mask and finish on an
//! outer Layer, with W, S, G, H and T marked. The Reference Layer drop-downs sit where the
//! Reference Layers are drawn, and the Mask and Finish ticks beside the copper.
//!
//! Not to scale: the copper is drawn far thicker than life so its etch can be seen, and
//! the Dielectrics share the height by their thickness within limits.

use egui::{Align, Align2, Color32, Layout, Pos2, Rect, Role, Sense, Shape, Stroke, Ui};
use egui::{UiBuilder, WidgetInfo, pos2, vec2};
use reda_engine::model::geom::Nm;
use reda_engine::model::{
    DielectricKind, ImpedanceProfile, PcbDocument, ProfileRow, ProfileSolve, RowSolved,
    StackupEntry, StackupInfo, Uuid,
};
use serde_json::{Value, json};

use super::super::fields::Edits;
use super::super::preview::{COPPER, CORE, PREPREG, mask_color};
use super::SET_ROW;
use super::rows::{layer_name, short_mm};
use crate::theme::TokensExt as _;
use crate::{tr, widgets};

/// The drawing's height, with its dimension lines, at most and at least.
const HEIGHT: f32 = 168.0;
const MIN_HEIGHT: f32 = 114.0;
/// Room left of the drawing for the Reference Layer drop-downs.
const CONTROLS: f32 = 112.0;
/// Room right of the drawing for the heights and the Mask and Finish ticks.
const RIGHT: f32 = 88.0;
/// Room on the copper's face side for the W, S and G dimension lines.
const DIMENSIONS: f32 = 38.0;
/// A Reference Layer's plane, drawn.
const PLANE: f32 = 8.0;
/// The finish over the copper, drawn.
const FINISH: Color32 = widgets::data_color(0xd9, 0xb8, 0x4a);

/// One way from the row's copper: the Dielectric to its Reference Layer, or to the
/// stack's outer face when it has none that way.
struct Way {
    /// The Dielectric between the copper and the reference, nm, as the solver takes it:
    /// copper Layers passed through add nothing.
    height: f64,
    /// Whether there is any Dielectric that way; an outer Layer has air on its outer side.
    sheets: bool,
    reference: Option<Uuid>,
    /// The sheet against the copper is a core.
    on_core: bool,
}

/// The cross-section of a row, from the Stackup.
struct Section {
    up: Way,
    down: Way,
    /// The copper's thickness.
    thickness: Nm,
    /// Thousandths, and whether the narrow face lies on the base.
    etch: u32,
    inverted: bool,
    /// The copper's base lies on the sheet above: the bottom Layer, or an inner Layer
    /// etched on the core above it, as the solver places it.
    hangs: bool,
    outer: bool,
    /// The solder mask over the copper, when the row has it.
    mask: Option<Nm>,
    /// The finish thickness added to the copper, when the row has it.
    finish: Option<Nm>,
}

fn section(pcb: &PcbDocument, info: &StackupInfo, row: &ProfileRow) -> Option<Section> {
    let stack = pcb.stackup();
    let entries = &stack.entries;
    let i = entries
        .iter()
        .position(|e| matches!(e, StackupEntry::Copper(c) if c.layer == row.layer))?;
    let StackupEntry::Copper(copper) = &entries[i] else {
        return None;
    };
    let way = |indices: &mut dyn Iterator<Item = usize>, reference: Option<Uuid>| {
        let mut way = Way {
            height: 0.0,
            sheets: false,
            reference: None,
            on_core: false,
        };
        for j in indices {
            match &entries[j] {
                StackupEntry::Copper(c) if Some(c.layer) == reference => {
                    way.reference = reference;
                    break;
                }
                StackupEntry::Copper(_) => {}
                StackupEntry::Dielectric(d) => {
                    if !way.sheets {
                        way.on_core = d.kind == DielectricKind::Core;
                        way.sheets = true;
                    }
                    way.height += info.entries.get(j).map_or(0.0, |e| e.thickness);
                }
            }
        }
        way
    };
    let up = way(&mut (0..i).rev(), row.top_reference);
    let down = way(&mut (i + 1..entries.len()), row.bottom_reference);
    let (top, bottom) = (i == 0, i + 1 == entries.len());
    let outer = top || bottom;
    let hangs = bottom || (!top && up.on_core && !down.on_core);
    let mask = (outer && row.mask).then(|| {
        let side = if top {
            &stack.mask.top
        } else {
            &stack.mask.bottom
        };
        side.thickness_over_copper
    });
    let finish = (outer && row.finish).then(|| stack.finish_thickness.unwrap_or(Nm::ZERO));
    Some(Section {
        up,
        down,
        thickness: copper.thickness,
        etch: copper.etch,
        inverted: copper.etch_inverted,
        hangs,
        outer,
        mask,
        finish,
    })
}

/// How a row holds one of its dimensions, which sets the ink it is marked in.
#[derive(Clone, Copy, PartialEq)]
enum Hold {
    Solved,
    Typed,
    NoSolution,
}

/// The value of each dimension the drawing marks, and how it is held.
struct Dims {
    width: (Option<Nm>, Hold),
    gap: Option<(Option<Nm>, Hold)>,
    side_gap: Option<(Option<Nm>, Hold)>,
}

fn dims(pcb: &PcbDocument, profile: &ImpedanceProfile, row: &ProfileRow) -> Dims {
    let figures = row.solved.as_ref().and_then(RowSolved::figures);
    let unsolved = matches!(row.solved, Some(RowSolved::NoSolution(_)));
    let held = reda_engine::pcb::impedance::profiles::held(pcb, profile.kind, row.layer);
    let of = |dim: ProfileSolve, used: Option<Nm>, default: f64| {
        let typed = row.typed(dim);
        let solves = profile.solve == dim && typed.is_none();
        let hold = match (solves, unsolved) {
            (true, true) => Hold::NoSolution,
            (true, false) => Hold::Solved,
            (false, _) => Hold::Typed,
        };
        let value = used
            .or(typed)
            .or_else(|| (!solves && default > 0.0).then(|| Nm((default * 1e6).round() as i64)));
        (value, hold)
    };
    Dims {
        width: of(
            ProfileSolve::Width,
            figures.and_then(|f| f.width),
            held.width,
        ),
        gap: profile
            .kind
            .is_pair()
            .then(|| of(ProfileSolve::Gap, figures.and_then(|f| f.gap), held.gap)),
        side_gap: profile.kind.is_coplanar().then(|| {
            of(
                ProfileSolve::SideGap,
                figures.and_then(|f| f.side_gap),
                held.side_gap,
            )
        }),
    }
}

/// A thousandths ratio such as an etch factor, without trailing zeros.
fn ratio(thousandths: u32) -> String {
    let text = format!("{:.3}", f64::from(thousandths) / 1e3);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn mark(letter: &str, value: Option<Nm>) -> String {
    match value {
        Some(v) => format!("{letter} {}", short_mm(v)),
        None => format!("{letter} {}", tr!("stackup-profile-none")),
    }
}

/// What the drawing shows, in words: its accessible description.
fn describe(pcb: &PcbDocument, s: &Section, d: &Dims, coplanar: bool) -> String {
    let mm = |value: Option<Nm>| match value {
        Some(v) => format!("{} mm", short_mm(v)),
        None => tr!("stackup-profile-none"),
    };
    let mut parts = vec![format!("W {}", mm(d.width.0))];
    if let Some((gap, _)) = d.gap {
        parts.push(format!("S {}", mm(gap)));
    }
    if let Some((side, _)) = d.side_gap {
        parts.push(format!("G {}", mm(side)));
    }
    if coplanar {
        parts.push(tr!("stackup-profile-side-copper"));
    }
    parts.push(format!("T {}", mm(Some(s.thickness))));
    parts.push(format!("{} {}", tr!("stackup-profile-etch"), ratio(s.etch)));
    for (way, above) in [(&s.up, true), (&s.down, false)] {
        parts.push(match way.reference {
            Some(layer) => tr!(
                "stackup-profile-height-to",
                height = mm(Some(Nm(way.height.round() as i64))),
                layer = layer_name(pcb, layer)
            ),
            None if above => tr!("stackup-profile-no-reference-above"),
            None => tr!("stackup-profile-no-reference-below"),
        });
    }
    if let Some(mask) = s.mask {
        parts.push(format!(
            "{} {}",
            tr!("stackup-profile-mask-short"),
            mm(Some(mask))
        ));
    }
    if let Some(finish) = s.finish {
        let finish = mm(Some(finish));
        parts.push(format!("{} {finish}", tr!("stackup-profile-finish-short")));
    }
    parts.join(" · ")
}

/// The picked row's structure with its controls, then what the row reports under it,
/// as tall as fits above `bottom` within limits.
pub(super) fn show(
    ui: &mut Ui,
    pcb: &PcbDocument,
    profile: &ImpedanceProfile,
    row: &ProfileRow,
    bottom: f32,
    edits: &mut Edits,
) {
    let t = ui.tokens();
    let layer = layer_name(pcb, row.layer);
    let who = format!("{} {layer}", profile.name);
    let report = 2.0 * (t.ty.body.line + t.space.gap);
    let room = bottom - ui.cursor().top() - report;
    let height = room.clamp(t.size.of(MIN_HEIGHT), t.size.of(HEIGHT));
    let size = vec2(ui.available_width(), height);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let info = pcb.stackup().info();
    let section = section(pcb, &info, row);
    let Some(s) = section.filter(|_| row.included) else {
        let text = tr!(
            "stackup-profile-structure-excluded",
            layer = layer.as_str(),
            name = profile.name.as_str()
        );
        ui.painter_at(rect).text(
            rect.center(),
            Align2::CENTER_CENTER,
            &text,
            t.ty.small.font_id(),
            t.color.text.muted,
        );
        let label = tr!(
            "stackup-profile-structure-of",
            who = who.as_str(),
            what = text
        );
        response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &label));
        super::report::show(ui, profile, row);
        return;
    };
    let d = dims(pcb, profile, row);
    let description = describe(pcb, &s, &d, profile.kind.is_coplanar());
    let label = tr!(
        "stackup-profile-structure-of",
        who = who.as_str(),
        what = description
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &label));
    let anchors = paint(ui, rect, pcb, profile, row, &s, &d, &layer);
    controls(ui, pcb, profile, row, &who, &s, &anchors, edits);
    super::report::show(ui, profile, row);
}

/// Where the controls go: the Reference Layer drop-downs (left-centre of each) and the
/// Mask and Finish ticks.
struct Anchors {
    above: Pos2,
    below: Pos2,
    mask: Pos2,
    finish: Pos2,
}

#[expect(clippy::too_many_arguments)]
fn paint(
    ui: &Ui,
    rect: Rect,
    pcb: &PcbDocument,
    profile: &ImpedanceProfile,
    row: &ProfileRow,
    s: &Section,
    d: &Dims,
    layer: &str,
) -> Anchors {
    let t = ui.tokens();
    let painter = ui.painter_at(rect);
    let numeric = t.ty.numeric_small.font_id();
    let small = t.ty.small.font_id();
    let hangs = s.hangs;
    let up = if hangs { -1.0 } else { 1.0 };
    let (dims_above, dims_below) = if hangs {
        (t.size.of(6.0), t.size.of(DIMENSIONS))
    } else {
        (t.size.of(DIMENSIONS), t.size.of(6.0))
    };
    let area = Rect::from_min_max(
        pos2(rect.left() + t.size.of(CONTROLS), rect.top() + dims_above),
        pos2(rect.right() - t.size.of(RIGHT), rect.bottom() - dims_below),
    );
    let plane = t.size.of(PLANE);
    let planes = [s.up.reference, s.down.reference]
        .iter()
        .filter(|r| r.is_some())
        .count() as f32;
    let inner = (area.height() - planes * plane).max(1.0);
    let copper = (inner * 0.17).clamp(t.size.of(11.0), t.size.of(18.0));
    let rest = inner - copper;
    let share = if !s.up.sheets {
        0.38
    } else if !s.down.sheets {
        0.62
    } else {
        (s.up.height / (s.up.height + s.down.height).max(1.0)).clamp(0.3, 0.7) as f32
    };
    let top_plane = if s.up.reference.is_some() {
        Some(area.top()..=area.top() + plane)
    } else {
        None
    };
    let c0 = area.top() + top_plane.as_ref().map_or(0.0, |_| plane) + rest * share;
    let c1 = c0 + copper;
    let bottom_plane = s
        .down
        .reference
        .map(|_| area.bottom() - plane..=area.bottom());
    // The copper's base, and its face that way the Track stands.
    let (base, face) = if hangs { (c0, c1) } else { (c1, c0) };

    // Air, the Dielectrics and the Reference Layers' planes.
    let band = |from: f32, to: f32, fill: Color32| {
        let at = Rect::from_x_y_ranges(area.x_range(), from.min(to)..=from.max(to));
        painter.rect_filled(at, 0.0, fill);
    };
    band(area.top(), area.bottom(), t.color.surface.well);
    // A way with no Reference Layer runs to the stack's face: no plane ends it.
    let fill = |way: &Way| if way.on_core { CORE } else { PREPREG };
    let upper = top_plane.as_ref().map_or(area.top(), |p| *p.end());
    let lower = bottom_plane.as_ref().map_or(area.bottom(), |p| *p.start());
    // The sheet the copper does not stand on fills round it.
    let up_end = if hangs { c0 } else { c1 };
    let down_start = if hangs { c0 } else { c1 };
    if s.up.sheets {
        band(upper, up_end, fill(&s.up));
    }
    if s.down.sheets {
        band(down_start, lower, fill(&s.down));
    }
    for p in [&top_plane, &bottom_plane].into_iter().flatten() {
        band(*p.start(), *p.end(), COPPER);
    }

    // The copper on the row's Layer: one Track or two, and the side copper.
    let n = if profile.kind.is_pair() { 2.0 } else { 1.0 };
    let width_mm = d.width.0.map_or(0.1, |w| w.0 as f64 / 1e6) as f32;
    let gap_mm = d.gap.and_then(|g| g.0).map_or(0.0, |g| g.0 as f64 / 1e6) as f32;
    let side_mm = d
        .side_gap
        .and_then(|g| g.0)
        .map_or(0.0, |g| g.0 as f64 / 1e6) as f32;
    let coplanar = profile.kind.is_coplanar();
    let span = n * width_mm + (n - 1.0) * gap_mm + 2.0 * side_mm;
    let fraction = if coplanar { 0.62 } else { 0.5 };
    let scale = (area.width() * fraction / span.max(0.01)).min(t.size.of(600.0));
    let (w, gap, side) = (width_mm * scale, gap_mm * scale, side_mm * scale);
    let total = n * w + (n - 1.0) * gap;
    let first = area.center().x - total / 2.0;
    let slope = (s.etch as f32 / 1e3 * copper * 0.9).min(w * 0.3);
    // The base runs from `from` to `to`; each sloped end is narrowed by `slope` on the
    // narrow face.
    let trapezoid = |from: f32, to: f32, left: bool, right: bool| -> Vec<Pos2> {
        let (l, r) = (
            if left { slope } else { 0.0 },
            if right { slope } else { 0.0 },
        );
        let (base_l, base_r, face_l, face_r) = if s.inverted {
            (l, r, 0.0, 0.0)
        } else {
            (0.0, 0.0, l, r)
        };
        vec![
            pos2(from + base_l, base),
            pos2(to - base_r, base),
            pos2(to - face_r, face),
            pos2(from + face_l, face),
        ]
    };
    let mut shapes: Vec<(f32, f32, bool, bool)> = (0..n as usize)
        .map(|i| {
            let from = first + i as f32 * (w + gap);
            (from, from + w, true, true)
        })
        .collect();
    if coplanar {
        shapes.push((area.left(), first - side, false, true));
        shapes.push((first + total + side, area.right(), true, false));
    }
    if let Some(mask) = s.mask {
        let m = (mask.0 as f32 / s.thickness.0.max(1) as f32 * copper).clamp(3.0, copper * 0.6);
        let ink = mask_color(pcb.stackup().mask_color.as_deref());
        band(base, base - up * m, ink);
        for &(from, to, left, right) in &shapes {
            let mut points = trapezoid(from, to, left, right);
            let (grow_l, grow_r) = (if left { m } else { 0.0 }, if right { m } else { 0.0 });
            points[0].x -= grow_l;
            points[3].x -= grow_l;
            points[1].x += grow_r;
            points[2].x += grow_r;
            points[2].y -= up * m;
            points[3].y -= up * m;
            painter.add(Shape::convex_polygon(points, ink, Stroke::NONE));
        }
    }
    let unsolved = matches!(row.solved, Some(RowSolved::NoSolution(_)));
    for (i, &(from, to, left, right)) in shapes.iter().enumerate() {
        let track = (i as f32) < n;
        let (fill, stroke) = if unsolved && track {
            (
                t.color.warning.subtle,
                Stroke::new(t.stroke.accent_line, t.color.warning.solid),
            )
        } else {
            (COPPER, Stroke::NONE)
        };
        let points = trapezoid(from, to, left, right);
        if s.finish.is_some() {
            let stroke = Stroke::new(t.size.of(2.0), FINISH);
            painter.line_segment([points[3], points[2]], stroke);
        }
        painter.add(Shape::convex_polygon(points, fill, stroke));
    }
    let frame = Stroke::new(t.stroke.hairline, t.color.stroke.strong);
    painter.rect_stroke(area, 0.0, frame, egui::StrokeKind::Outside);

    // W, S and G: witness lines out of the drawing to a dimension line beside it.
    let edge = if hangs { area.bottom() } else { area.top() };
    let line_y = edge - up * t.size.of(9.0);
    let ink = |hold: Hold| match hold {
        Hold::Solved => t.color.accent.text,
        Hold::NoSolution => t.color.warning.text,
        Hold::Typed => t.color.text.primary,
    };
    let witness = Stroke::new(t.stroke.hairline, t.color.text.muted);
    let dimension = |from: f32, to: f32, tier: f32, text: String, ink: Color32| {
        for x in [from, to] {
            painter.line_segment([pos2(x, face), pos2(x, line_y - up * 3.0)], witness);
        }
        let stroke = Stroke::new(t.stroke.accent_line, ink);
        painter.line_segment([pos2(from, line_y), pos2(to, line_y)], stroke);
        let y = line_y - up * t.size.of(9.0 + tier * 12.0);
        painter.text(
            pos2((from + to) / 2.0, y),
            Align2::CENTER_CENTER,
            text,
            numeric.clone(),
            ink,
        );
    };
    dimension(first, first + w, 0.0, mark("W", d.width.0), ink(d.width.1));
    if let Some((value, hold)) = d.gap {
        dimension(first + w, first + w + gap, 1.0, mark("S", value), ink(hold));
    }
    if let Some((value, hold)) = d.side_gap {
        dimension(first - side, first, 1.0, mark("G", value), ink(hold));
    }

    // H to each Reference Layer, on the right.
    let x = area.right() + t.size.of(8.0);
    let height = |from: f32, to: f32, way: &Way| {
        let stroke = Stroke::new(t.stroke.hairline, t.color.text.muted);
        painter.line_segment([pos2(x, from), pos2(x, to)], stroke);
        for y in [from, to] {
            let tick = t.size.of(3.0);
            painter.line_segment([pos2(x - tick, y), pos2(x + tick, y)], stroke);
        }
        painter.text(
            pos2(x + t.size.of(7.0), (from + to) / 2.0),
            Align2::LEFT_CENTER,
            mark("H", Some(Nm(way.height.round() as i64))),
            numeric.clone(),
            t.color.text.primary,
        );
    };
    if s.up.reference.is_some() {
        height(upper, c0, &s.up);
    }
    if s.down.reference.is_some() {
        height(c1, lower, &s.down);
    }

    // The row's Layer, its copper thickness and etch, named on the left.
    let x = area.left() - t.size.of(8.0);
    let middle = (c0 + c1) / 2.0;
    let name = |y: f32, text: &str, ink: Color32| {
        painter.text(pos2(x, y), Align2::RIGHT_CENTER, text, small.clone(), ink);
    };
    name(middle - t.size.of(6.0), layer, t.color.text.primary);
    let detail = format!(
        "T {} · {} {}",
        short_mm(s.thickness),
        tr!("stackup-profile-etch"),
        ratio(s.etch)
    );
    name(middle + t.size.of(6.0), &detail, t.color.text.muted);

    let control = t.control_height();
    let at_plane = |plane: &Option<std::ops::RangeInclusive<f32>>, fallback: f32| {
        plane
            .as_ref()
            .map_or(fallback, |p| (p.start() + p.end()) / 2.0)
    };
    let above = at_plane(&top_plane, area.top() + control / 2.0);
    let below = at_plane(&bottom_plane, area.bottom() - control / 2.0);
    // The ticks go on the air side of an outer Layer, one over the other across the
    // drawing's edge on the copper's face side, so the height marked from the copper
    // starts clear of them.
    let ticks_x = area.right() + t.size.of(6.0);
    let (mask, finish) = if hangs {
        (
            pos2(ticks_x, area.bottom() - control / 2.0),
            pos2(ticks_x, area.bottom() + control / 2.0),
        )
    } else {
        (
            pos2(ticks_x, area.top() - control / 2.0),
            pos2(ticks_x, area.top() + control / 2.0),
        )
    };
    Anchors {
        above: pos2(rect.left(), above.max(rect.top() + control / 2.0)),
        below: pos2(rect.left(), below.min(rect.bottom() - control / 2.0)),
        mask,
        finish,
    }
}

/// The Reference Layer drop-downs at the planes, and an outer Layer's Mask and Finish
/// ticks beside its copper. Each change is one row Command.
#[expect(clippy::too_many_arguments)]
fn controls(
    ui: &mut Ui,
    pcb: &PcbDocument,
    profile: &ImpedanceProfile,
    row: &ProfileRow,
    who: &str,
    s: &Section,
    at: &Anchors,
    edits: &mut Edits,
) {
    let t = ui.tokens();
    let height = t.control_height();
    let width = t.size.of(CONTROLS - 10.0);
    let mut place = |at: Pos2, width: f32, salt: &str, add: &mut dyn FnMut(&mut Ui)| {
        let rect = Rect::from_min_size(at - vec2(0.0, height / 2.0), vec2(width, height));
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(("profile-structure", profile.uuid, row.layer, salt))
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        add(&mut child);
    };
    // An outer Layer has no copper on its outer side to name: no drop-down there.
    let first = profile.rows.first().map(|r| r.layer) == Some(row.layer);
    let last = profile.rows.last().map(|r| r.layer) == Some(row.layer);
    for (above, at) in [(true, at.above), (false, at.below)] {
        if (above && first) || (!above && last) {
            continue;
        }
        place(
            at,
            width,
            if above { "above" } else { "below" },
            &mut |ui| {
                reference(ui, pcb, profile, row, who, above, width, edits);
            },
        );
    }
    if s.outer {
        let width = t.size.of(RIGHT - 6.0);
        place(at.mask, width, "mask", &mut |ui| {
            flag(ui, profile, row, who, Flag::Mask, true, edits);
        });
        place(at.finish, width, "finish", &mut |ui| {
            flag(ui, profile, row, who, Flag::Finish, true, edits);
        });
    }
}

/// A row's Reference Layer drop-down, above or below: none, or any copper Layer that way.
#[expect(clippy::too_many_arguments)]
pub(super) fn reference(
    ui: &mut Ui,
    pcb: &PcbDocument,
    profile: &ImpedanceProfile,
    row: &ProfileRow,
    who: &str,
    above: bool,
    width: f32,
    edits: &mut Edits,
) {
    let at = profile.rows.iter().position(|r| r.layer == row.layer);
    let layers: Vec<Uuid> = match at {
        Some(i) if above => profile.rows[..i].iter().rev().map(|r| r.layer).collect(),
        Some(i) => profile.rows[i + 1..].iter().map(|r| r.layer).collect(),
        None => Vec::new(),
    };
    let mut options = vec![(None, tr!("stackup-profile-reference-none"))];
    options.extend(layers.into_iter().map(|l| (Some(l), layer_name(pcb, l))));
    let (current, key, label) = if above {
        (
            row.top_reference,
            "top_reference",
            tr!("stackup-profile-reference-above-of", who = who),
        )
    } else {
        (
            row.bottom_reference,
            "bottom_reference",
            tr!("stackup-profile-reference-below-of", who = who),
        )
    };
    let salt = ("profile-reference", profile.uuid, row.layer, above);
    ui.scope(|ui| {
        ui.set_width(width);
        if let Some(picked) = super::super::choice(ui, salt, &label, current, &options) {
            let value = picked.map_or(Value::Null, |l| json!(l));
            edits.commands.push((
                None,
                SET_ROW,
                json!({"profile": profile.uuid, "layer": row.layer, (key): value}),
            ));
        }
    });
}

/// A row's mask or finish switch.
#[derive(Clone, Copy)]
pub(super) enum Flag {
    Mask,
    Finish,
}

/// An outer row's Mask or Finish tick, with its name beside it when `named`.
pub(super) fn flag(
    ui: &mut Ui,
    profile: &ImpedanceProfile,
    row: &ProfileRow,
    who: &str,
    which: Flag,
    named: bool,
    edits: &mut Edits,
) {
    let (now, key, text, label) = match which {
        Flag::Mask => (
            row.mask,
            "mask",
            tr!("stackup-profile-mask"),
            tr!("stackup-profile-mask-of", who = who),
        ),
        Flag::Finish => (
            row.finish,
            "finish",
            tr!("stackup-profile-finish"),
            tr!("stackup-profile-finish-of", who = who),
        ),
    };
    let mut on = now;
    let text = if named { text } else { String::new() };
    let tick = ui.add(widgets::checkbox(&mut on, text));
    tick.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, now, &label));
    if on != now {
        edits.commands.push((
            None,
            SET_ROW,
            json!({"profile": profile.uuid, "layer": row.layer, (key): on}),
        ));
    }
}

/// Whether `row` is on an outer copper Layer, where mask and finish apply.
pub(super) fn outer(profile: &ImpedanceProfile, row: &ProfileRow) -> bool {
    let first = profile.rows.first().map(|r| r.layer);
    let last = profile.rows.last().map(|r| r.layer);
    first == Some(row.layer) || last == Some(row.layer)
}
