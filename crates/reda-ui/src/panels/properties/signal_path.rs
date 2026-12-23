//! A selected Signal Path in Properties: the summary card of
//! the design notes. The
//! card names the path with its Broken or Incomplete mark, draws it as a chain (Pad, Net,
//! series Component, Net, Pad) with the missing or unrouted parts marked, and says what
//! the mark means, with Show in navigator. "Ends and hops" holds the name, the ends, the
//! hops, the Nets, **Change ends…** and Remove.
//!
//! Under the chain a stats row gives the Routed Length, Signal Length and delay from
//! [`Meter`], the figures `pcb.length.report` returns: marked `≈` while a stretch is
//! unrouted, a dash for a broken path. Under the card, a section per Matched Group the path
//! is in, with each limit the group sets, its source and the margin
//! ([`super::member_groups`]).
//!
//! **Change ends…** opens the ends picker ([`crate::pcb::path_ends`]), which repairs or
//! changes the path through `pcb.signal_path.set`; the Board navigator's row opens the
//! same picker.

use egui::{Align2, Painter, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use reda_engine::model::{Member, MemberKind, PathEnd, PcbDocument, Project, SignalPath, Uuid};
use reda_engine::pcb::Copper;
use reda_engine::pcb::length::{Lengths, Meter};
use reda_engine::pcb::signal_path::{Break, Which, breaks, nets, stretches_joined};
use serde_json::json;

use super::{Out, text_field};
use crate::properties::Shared;
use crate::shell::Shell;
use crate::theme::{Tokens, TokensExt as _};
use crate::tr;
use crate::widgets::{self, Status, Tooltip as _};

/// The height of the chain drawing.
const CHAIN_HEIGHT: f32 = 52.0;
/// The side of an end's Pad mark in the chain.
const PAD_MARK: f32 = 10.0;
/// A hop's body in the chain.
const HOP_BODY: egui::Vec2 = egui::vec2(20.0, 11.0);

/// The path's condition, as the card marks it.
pub struct Condition {
    /// Why it is broken; empty while it holds.
    pub breaks: Vec<Break>,
    /// Whether each stretch is joined by copper; empty while broken.
    pub joined: Vec<bool>,
    /// Its Routed Length, Signal Length and delay.
    pub lengths: Lengths,
}

impl Condition {
    pub fn of(project: &Project, pcb: &PcbDocument, path: &SignalPath) -> Condition {
        let copper = Copper::of(project);
        let joined = (copper.as_ref())
            .map(|copper| stretches_joined(copper, pcb, path))
            .unwrap_or_default();
        let lengths = (copper.as_ref())
            .map(|copper| Meter::new(pcb, copper).signal_path(path))
            .unwrap_or_default();
        Condition {
            breaks: breaks(pcb, path),
            joined,
            lengths,
        }
    }

    pub fn broken(&self) -> bool {
        !self.breaks.is_empty()
    }

    pub fn incomplete(&self) -> bool {
        self.joined.contains(&false)
    }
}

/// Draws the card when exactly one Signal Path is selected; returns what its edits ask
/// for, or `None` when the selection is something else.
pub(super) fn show(ui: &mut Ui, shell: &Shell, project: &Project) -> Option<Vec<Out>> {
    let [uuid] = shell.selection().objects[..] else {
        return None;
    };
    let pcb = project.pcb()?;
    let path = pcb.signal_path(uuid)?;
    let condition = Condition::of(project, pcb, path);
    let mut out = Vec::new();
    egui::ScrollArea::vertical().show(ui, |ui| {
        let t = ui.tokens();
        ui.label(
            t.ty.body
                .rich(tr!("properties-signal-path-title"))
                .color(t.color.text.muted),
        );
        widgets::summary_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    t.ty.body_strong
                        .rich(&path.name)
                        .color(t.color.text.primary),
                );
                mark(ui, &condition);
            });
            chain(ui, pcb, path, &condition);
            stats(ui, &condition);
            state(ui, pcb, path, &condition);
            // Opens the Board navigator in Signal Paths mode at this path's row.
            if ui
                .add(widgets::link(tr!("properties-show-in-navigator")))
                .clicked()
            {
                out.push(Out::ShowInNavigator(crate::panels::navigator::Row::Path(
                    path.uuid,
                )));
            }
        });
        let member = Member {
            kind: MemberKind::SignalPath,
            id: path.uuid,
        };
        super::member_groups::sections(ui, project, member, &mut out);
        widgets::section(tr!("properties-signal-path-section"))
            .default_open(true)
            .show(ui, |ui| identity(ui, pcb, path, &mut out));
    });
    Some(out)
}

/// The Broken or Incomplete badge.
fn mark(ui: &mut Ui, condition: &Condition) {
    if condition.broken() {
        let text = tr!("properties-signal-path-broken");
        ui.add(widgets::badge(text).status(Status::Error));
    } else if condition.incomplete() {
        let text = tr!("properties-signal-path-incomplete");
        ui.add(widgets::badge(text).status(Status::Warning));
    }
}

/// What the mark means, after its status mark.
fn state(ui: &mut Ui, pcb: &PcbDocument, path: &SignalPath, condition: &Condition) {
    if condition.broken() {
        let reasons: Vec<String> = condition
            .breaks
            .iter()
            .map(|b| b.describe(pcb, path))
            .collect();
        let text = tr!(
            "properties-signal-path-broken-note",
            reasons = reasons.join("; ")
        );
        note(ui, Status::Error, text);
    } else if condition.incomplete() {
        let estimate = format!("{:.2}", condition.lengths.unrouted / 1e6);
        note(
            ui,
            Status::Warning,
            tr!(
                "properties-signal-path-incomplete-note",
                estimate = estimate
            ),
        );
    }
}

/// The Routed / Signal / Delay figures side by side, each a small muted name over its
/// value: mm to two places and ps to one, `≈` before an estimate, a dash where there is
/// none.
fn stats(ui: &mut Ui, condition: &Condition) {
    let t = ui.tokens();
    let l = &condition.lengths;
    let estimate = if condition.incomplete() { "≈ " } else { "" };
    let figure = |value: Option<f64>, scale: f64, places: usize, mark: &str| {
        value.map_or_else(
            || "—".to_owned(),
            |v| format!("{mark}{:.*}", places, v / scale),
        )
    };
    let items = [
        (
            tr!("properties-signal-path-routed"),
            figure(l.routed, 1e6, 2, ""),
        ),
        (
            tr!("properties-signal-path-signal"),
            figure(l.signal, 1e6, 2, estimate),
        ),
        (
            tr!("properties-signal-path-delay"),
            figure(l.delay, 1e3, 1, estimate),
        ),
    ];
    ui.columns(items.len(), |columns| {
        for (ui, (name, value)) in columns.iter_mut().zip(items) {
            ui.label(t.ty.small.rich(name).color(t.color.text.muted));
            ui.label(t.ty.numeric.rich(value).color(t.color.text.primary));
        }
    });
}

/// A line of small text after a status mark.
fn note(ui: &mut Ui, status: Status, text: String) {
    let t = ui.tokens();
    ui.horizontal_top(|ui| {
        ui.add(widgets::status_mark(status));
        ui.add(egui::Label::new(t.ty.small.rich(text).color(t.color.text.primary)).wrap());
    });
}

/// An end as the card names it: `U1 · Pad 3`, or `Via`, or what is left of a gone one.
pub fn end_label(pcb: &PcbDocument, end: &PathEnd) -> String {
    match end {
        PathEnd::Pad(p) => match pcb.footprint(p.component) {
            Some(f) => tr!(
                "properties-signal-path-pad",
                designator = f.designator.clone(),
                pad = p.pad.clone()
            ),
            None => tr!("properties-signal-path-gone-pad", pad = p.pad.clone()),
        },
        PathEnd::Via(v) => match pcb.via(v.via) {
            Some(_) => tr!("properties-signal-path-via"),
            None => tr!("properties-signal-path-gone-via"),
        },
    }
}

/// An end as the chain names it: `U1 3`, `Via`, or `removed`.
fn short_label(pcb: &PcbDocument, end: &PathEnd) -> String {
    match end {
        PathEnd::Pad(p) => match pcb.footprint(p.component) {
            Some(f) => tr!(
                "properties-signal-path-pad-short",
                designator = f.designator.clone(),
                pad = p.pad.clone()
            ),
            None => tr!("properties-signal-path-gone-short"),
        },
        PathEnd::Via(v) => match pcb.via(v.via) {
            Some(_) => tr!("properties-signal-path-via"),
            None => tr!("properties-signal-path-gone-short"),
        },
    }
}

fn hop_label(pcb: &PcbDocument, component: Uuid) -> String {
    pcb.footprint(component).map_or_else(
        || tr!("properties-signal-path-gone-component"),
        |f| f.designator.clone(),
    )
}

fn net_label(pcb: &PcbDocument, net: Option<Uuid>) -> String {
    net.and_then(|n| pcb.net(n))
        .map_or_else(|| "—".to_owned(), |n| n.name.clone())
}

/// The path as a chain: the start Pad, a stretch per Net with its name under it, a body
/// per hop with its Designator over it, and the end Pad. A gone end is a cross, a gone or
/// one-Net hop is drawn in the error colour and its stretches dashed; an unrouted stretch
/// is dashed muted.
fn chain(ui: &mut Ui, pcb: &PcbDocument, path: &SignalPath, condition: &Condition) {
    let t = ui.tokens();
    let size = vec2(ui.available_width(), CHAIN_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    let start_gone = condition.breaks.iter().any(|b| {
        matches!(
            b,
            Break::EndPadGone { end: Which::Start } | Break::EndViaGone { end: Which::Start }
        )
    });
    let end_gone = condition.breaks.iter().any(|b| {
        matches!(
            b,
            Break::EndPadGone { end: Which::End } | Break::EndViaGone { end: Which::End }
        )
    });
    let bad_hop = |i: usize| {
        condition.breaks.iter().any(|b| match b {
            Break::HopComponentGone { hop } | Break::HopOneNet { hop } => *hop == i,
            Break::HopPadGone { hop, .. } => *hop == i,
            _ => false,
        })
    };
    let nets = nets(pcb, path);
    let r = rect.shrink(t.space.gap);
    let y = r.top() + t.ty.small.line + t.space.gap;
    let (x0, x1) = (r.left() + PAD_MARK, r.right() - PAD_MARK);
    let n = path.hops.len() + 1;
    let step = (x1 - x0) / n as f32;
    let copper = t.color.icon.copper;
    let wire = Stroke::new(t.stroke.accent_line + t.stroke.hairline, copper);
    let error = Stroke::new(t.stroke.accent_line, t.color.error.solid);
    let unrouted = Stroke::new(t.stroke.hairline, t.color.text.muted);
    for i in 0..n {
        let (a, b) = (x0 + step * i as f32, x0 + step * (i + 1) as f32);
        let broken_here = (i == 0 && start_gone)
            || (i + 1 == n && end_gone)
            || (i > 0 && bad_hop(i - 1))
            || (i + 1 < n && bad_hop(i));
        let line = [pos2(a, y), pos2(b, y)];
        if broken_here {
            painter.extend(egui::Shape::dashed_line(&line, error, 4.0, 3.0));
        } else if condition.joined.get(i) == Some(&false) {
            painter.extend(egui::Shape::dashed_line(&line, unrouted, 4.0, 3.0));
        } else {
            painter.line_segment(line, wire);
        }
        let net = net_label(pcb, nets.get(i).copied().flatten());
        text(
            &painter,
            &t,
            pos2((a + b) / 2.0, y + t.space.gap),
            Align2::CENTER_TOP,
            &net,
            t.color.text.muted,
        );
    }
    for (i, hop) in path.hops.iter().enumerate() {
        let at = pos2(x0 + step * (i + 1) as f32, y);
        let body = Rect::from_center_size(at, HOP_BODY);
        let ink = if bad_hop(i) {
            t.color.error.solid
        } else {
            t.color.text.primary
        };
        painter.rect(
            body,
            t.radius.control,
            t.color.surface.card,
            Stroke::new(t.stroke.accent_line, ink),
            egui::StrokeKind::Inside,
        );
        let name = hop_label(pcb, hop.component);
        text(
            &painter,
            &t,
            pos2(at.x, y - t.space.gap),
            Align2::CENTER_BOTTOM,
            &name,
            ink,
        );
    }
    let ends = [
        (
            pos2(x0, y),
            &path.start,
            start_gone,
            Align2::LEFT_BOTTOM,
            r.left(),
        ),
        (
            pos2(x1, y),
            &path.end,
            end_gone,
            Align2::RIGHT_BOTTOM,
            r.right(),
        ),
    ];
    for (at, end, gone, align, edge) in ends {
        let label = short_label(pcb, end);
        if gone {
            cross(&painter, at, error);
            text(
                &painter,
                &t,
                pos2(edge, y - t.space.gap),
                align,
                &label,
                t.color.error.text,
            );
        } else {
            let mark = Rect::from_center_size(at, vec2(PAD_MARK, PAD_MARK));
            painter.rect_filled(mark, t.radius.control, t.color.text.primary);
            text(
                &painter,
                &t,
                pos2(edge, y - t.space.gap),
                align,
                &label,
                t.color.text.primary,
            );
        }
    }
    let described = path_text(pcb, path);
    crate::a11y::name(&response, egui::Role::Image, true, &described, None, None);
}

/// The chain in words, for screen readers: `U1 · Pad 3, DQ3, R1, DQ3_R, U2 · Pad 1`.
pub fn path_text(pcb: &PcbDocument, path: &SignalPath) -> String {
    let nets = nets(pcb, path);
    let mut parts = vec![end_label(pcb, &path.start)];
    for (i, net) in nets.iter().enumerate() {
        parts.push(net_label(pcb, *net));
        if let Some(hop) = path.hops.get(i) {
            parts.push(hop_label(pcb, hop.component));
        }
    }
    parts.push(end_label(pcb, &path.end));
    parts.join(", ")
}

fn cross(painter: &Painter, at: Pos2, stroke: Stroke) {
    let d = PAD_MARK / 2.0;
    painter.line_segment([at - vec2(d, d), at + vec2(d, d)], stroke);
    painter.line_segment([at + vec2(-d, d), at + vec2(d, -d)], stroke);
}

fn text(painter: &Painter, t: &Tokens, at: Pos2, align: Align2, text: &str, ink: egui::Color32) {
    painter.text(at, align, text, t.ty.small.font_id(), ink);
}

/// The name, the ends, the hops, the Nets and Remove.
fn identity(ui: &mut Ui, pcb: &PcbDocument, path: &SignalPath, out: &mut Vec<Out>) {
    widgets::form(("signal-path-properties", path.uuid)).show(ui, |ui| {
        let key = format!("signal-path-name-{}", path.uuid);
        let label = tr!("properties-signal-path-name");
        let shown = Shared::Same(path.name.clone());
        if let Some(text) = text_field(ui, &key, &label, &shown, true)
            && !text.trim().is_empty()
            && text.trim() != path.name
        {
            out.push(Out::Run(
                "pcb.signal_path.set",
                json!({"path": path.uuid, "name": text.trim()}),
            ));
        }
        ui.end_row();
        widgets::form_row(ui, tr!("properties-signal-path-start"), |ui| {
            ui.label(end_label(pcb, &path.start))
        });
        widgets::form_row(ui, tr!("properties-signal-path-end"), |ui| {
            ui.label(end_label(pcb, &path.end))
        });
        widgets::form_row(ui, tr!("properties-signal-path-hops"), |ui| {
            if path.hops.is_empty() {
                ui.label(tr!("properties-signal-path-no-hops"))
            } else {
                let lines: Vec<String> = path
                    .hops
                    .iter()
                    .enumerate()
                    .map(|(i, hop)| {
                        tr!(
                            "properties-signal-path-hop",
                            index = i + 1,
                            component = hop_label(pcb, hop.component),
                            from = hop.from.clone(),
                            to = hop.to.clone()
                        )
                    })
                    .collect();
                ui.label(lines.join("\n"))
            }
        });
        widgets::form_row(ui, tr!("properties-signal-path-nets"), |ui| {
            let names: Vec<String> = nets(pcb, path)
                .into_iter()
                .map(|n| net_label(pcb, n))
                .collect();
            ui.add(egui::Label::new(names.join(" → ")).wrap())
        });
    });
    ui.horizontal_wrapped(|ui| {
        let change = ui
            .add(widgets::button(tr!("properties-signal-path-change-ends")))
            .tooltip(tr!("properties-signal-path-change-ends-hint"));
        if change.clicked() {
            out.push(Out::Call(
                crate::pcb::path_ends::COMMAND,
                json!({ "path": path.uuid }),
            ));
        }
        let remove = ui.add(widgets::button(tr!("properties-signal-path-remove")).danger());
        if remove.clicked() {
            out.push(Out::Run(
                "pcb.signal_path.remove",
                json!({"paths": [path.uuid]}),
            ));
        }
    });
}
