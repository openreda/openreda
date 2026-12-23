//! Impedance Profiles in the Stackup tab's cross-section pane
//! (prototype scenes `imp-table` and
//! `imp-detail`, variant C): a card per profile along the pane's top with Add profile
//! beside them, and the picked profile's values, the records that use it, its Solve
//! switch, its rows against the stack and the structure of the picked row, in place of
//! the cross-section. Its expanded view is a wide table in a pane under the editor. Every
//! edit is one profile Command.
mod report;
mod retrace;
mod rows;
mod structure;
pub(super) mod table;
mod used_by;

pub(super) use retrace::moved;

use egui::{Align2, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use reda_engine::model::{ImpedanceProfile, PcbDocument, ProfileKind, ProfileSolve};
use serde_json::{Value, json};

use super::fields::{Edits, Field, Look, ProfileField, View};
use super::preview::COPPER;
use crate::theme::TokensExt as _;
use crate::widgets::{Status, Tooltip as _};
use crate::{tr, widgets};

pub(super) const ADD: &str = "pcb.stackup.profile.add";
pub(super) const SET: &str = "pcb.stackup.profile.set";
pub(super) const SET_ROW: &str = "pcb.stackup.profile.set_row";
pub(super) const REMOVE: &str = "pcb.stackup.profile.remove";

/// A card's height.
const CARD: f32 = 42.0;
/// The narrowest a card is drawn before the cards wrap to another line.
const CARD_MIN: f32 = 96.0;
/// The widest a card is drawn when there are few.
const CARD_MAX: f32 = 180.0;

/// The three starting points Add profile offers: name, kind and target.
const STARTS: [(&str, ProfileKind, f64); 3] = [
    ("S50", ProfileKind::Single, 50.0),
    ("D90", ProfileKind::Differential, 90.0),
    ("D100", ProfileKind::Differential, 100.0),
];

/// Follows a profile Command's result: a new profile is picked, a removed one is not.
pub(super) fn settle(view: &mut View, command: &str, out: &Value) {
    match command {
        ADD => {
            if let Some(uuid) = out["result"]["uuid"].as_str().and_then(|s| s.parse().ok()) {
                view.profile = Some(uuid);
                view.profile_row = None;
            }
        }
        REMOVE => {
            view.profile = None;
            view.profile_row = None;
        }
        _ => {}
    }
}

/// An Ω or % figure without trailing zeros.
fn figure(value: f64) -> String {
    let text = format!("{value:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn target(profile: &ImpedanceProfile) -> f64 {
    profile.target as f64 / 1e3
}

fn tolerance(profile: &ImpedanceProfile) -> f64 {
    f64::from(profile.tolerance) / 100.0
}

/// Whether some included row of `profile` has no solution.
fn unsolved(profile: &ImpedanceProfile) -> bool {
    profile
        .rows
        .iter()
        .any(|r| r.included && r.solved.as_ref().is_some_and(|s| s.figures().is_none()))
}

fn kind_name(kind: ProfileKind) -> String {
    match kind {
        ProfileKind::Single => tr!("stackup-profile-single"),
        ProfileKind::Differential => tr!("stackup-profile-differential"),
        ProfileKind::CoplanarSingle => tr!("stackup-profile-coplanar-single"),
        ProfileKind::CoplanarDifferential => tr!("stackup-profile-coplanar-differential"),
    }
}

/// A name for a new profile from `base` that no profile has yet, ignoring case.
fn free_name(pcb: &PcbDocument, base: &str) -> String {
    let taken = |name: &str| {
        pcb.stackup()
            .impedance_profiles
            .iter()
            .any(|p| p.name.trim().eq_ignore_ascii_case(name))
    };
    (1..)
        .map(|n| {
            if n == 1 {
                base.to_owned()
            } else {
                format!("{base}-{n}")
            }
        })
        .find(|name| !taken(name))
        .expect("some suffix is free")
}

/// The cards along the pane's top, then Add profile with its three starting points.
/// Clicking a card picks its profile; clicking the picked one gives the pane back to
/// the cross-section.
pub(super) fn cards(ui: &mut Ui, pcb: &PcbDocument, view: &mut View, edits: &mut Edits) {
    let t = ui.tokens();
    let profiles = &pcb.stackup().impedance_profiles;
    if !profiles.is_empty() {
        let gap = t.space.gap;
        let available = ui.available_width();
        let fit = ((available + gap) / (t.size.of(CARD_MIN) + gap))
            .floor()
            .max(1.0);
        let across = (profiles.len() as f32).min(fit);
        let width = ((available - (across - 1.0) * gap) / across)
            .floor()
            .min(t.size.of(CARD_MAX));
        let lines = (profiles.len() as f32 / across).ceil();
        let height = t.size.of(CARD);
        let size = vec2(available, lines * height + (lines - 1.0) * gap);
        let (strip, _) = ui.allocate_exact_size(size, Sense::hover());
        for (i, profile) in profiles.iter().enumerate() {
            let (line, column) = ((i as f32 / across).floor(), i as f32 % across);
            let min = strip.min + vec2(column * (width + gap), line * (height + gap));
            let rect = Rect::from_min_size(min, vec2(width, height));
            if card(ui, rect, profile, view.profile == Some(profile.uuid)) {
                view.profile = (view.profile != Some(profile.uuid)).then_some(profile.uuid);
                view.profile_row = None;
            }
            let moved = (view.moved.as_ref()).and_then(|(_, moved)| moved.get(&profile.uuid));
            if let Some(moved) = moved {
                retrace::offer(ui, rect, pcb, profile, moved, edits);
            }
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(
            t.ty.small
                .rich(tr!("stackup-profile-add"))
                .color(t.color.text.muted),
        );
        for (i, (name, kind, ohms)) in STARTS.into_iter().enumerate() {
            if i > 0 {
                ui.label(t.ty.small.rich("·").color(t.color.text.muted));
            }
            let start = match kind {
                ProfileKind::Single => tr!("stackup-profile-start-single", ohms = figure(ohms)),
                _ => tr!("stackup-profile-start-differential", ohms = figure(ohms)),
            };
            let link = ui.add(widgets::link(&start));
            let label = tr!("stackup-profile-add-start", start = start.as_str());
            link.widget_info(|| WidgetInfo::labeled(Role::Link, true, &label));
            if link.clicked() {
                edits.commands.push((
                    None,
                    ADD,
                    json!({"name": free_name(pcb, name), "kind": kind, "target": ohms}),
                ));
            }
        }
    });
}

/// One profile's card alone, `width` wide, as the cards strip draws it; for its snapshot.
/// Returns whether it was clicked.
pub fn profile_card(ui: &mut Ui, profile: &ImpedanceProfile, picked: bool, width: f32) -> bool {
    let height = ui.tokens().size.of(CARD);
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    card(ui, rect, profile, picked)
}

/// One profile's card in `rect`: its name, target and tolerance, a picture of its kind,
/// and a warning mark when a row has no solution. Returns whether it was clicked.
fn card(ui: &mut Ui, rect: Rect, profile: &ImpedanceProfile, picked: bool) -> bool {
    let t = ui.tokens();
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("profile-card", profile.uuid)),
        Sense::click(),
    );
    let figures = tr!(
        "stackup-profile-figures",
        target = figure(target(profile)),
        tolerance = figure(tolerance(profile))
    );
    let unsolved = unsolved(profile);
    let mut label = tr!(
        "stackup-profile-card",
        name = profile.name.as_str(),
        figures = figures.as_str()
    );
    if unsolved {
        label = format!("{label} · {}", tr!("stackup-profile-unsolved"));
    }
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, picked, &label));
    let painter = ui.painter_at(rect.expand(t.stroke.accent_line));
    let (fill, rim) = if picked {
        (
            t.color.accent.subtle,
            Stroke::new(t.stroke.accent_line, t.color.accent.solid),
        )
    } else if response.hovered() {
        (
            t.color.fill.hover,
            Stroke::new(t.stroke.hairline, t.color.stroke.hairline),
        )
    } else {
        (
            t.color.fill.control,
            Stroke::new(t.stroke.hairline, t.color.stroke.hairline),
        )
    };
    painter.rect(rect, t.radius.control, fill, rim, StrokeKind::Inside);
    let x = rect.left() + t.space.control_x;
    let name = painter.text(
        pos2(x, rect.top() + t.size.of(13.0)),
        Align2::LEFT_CENTER,
        &profile.name,
        t.ty.body_strong.font_id(),
        t.color.text.primary,
    );
    painter.text(
        pos2(x, rect.top() + t.size.of(29.0)),
        Align2::LEFT_CENTER,
        &figures,
        t.ty.numeric_small.font_id(),
        t.color.text.primary,
    );
    // The kind, as a picture: one Track or two, and the copper beside them.
    let picture = Rect::from_min_size(
        pos2(rect.right() - t.size.of(30.0), rect.top() + t.size.of(9.0)),
        vec2(t.size.of(22.0), t.size.of(7.0)),
    );
    let n = if profile.kind.is_pair() { 2.0 } else { 1.0 };
    let (w, gap) = (t.size.of(5.0), t.size.of(3.0));
    let mut tx = picture.center().x - (n * w + (n - 1.0) * gap) / 2.0;
    if profile.kind.is_coplanar() {
        for (from, to) in [
            (picture.left(), tx - gap),
            (tx + n * w + gap, picture.right()),
        ] {
            let side = Rect::from_x_y_ranges(from..=to, picture.y_range());
            painter.rect_filled(side, 0.0, COPPER);
        }
    }
    for _ in 0..n as usize {
        let track = Rect::from_min_size(pos2(tx, picture.top()), vec2(w, picture.height()));
        painter.rect_filled(track, 0.0, COPPER);
        tx += w + gap;
    }
    painter.hline(
        picture.x_range(),
        picture.bottom() + t.stroke.hairline / 2.0,
        Stroke::new(t.stroke.hairline, t.color.stroke.strong),
    );
    if unsolved {
        let at = pos2(
            (name.right() + t.size.of(10.0)).min(picture.left() - t.size.of(10.0)),
            name.center().y,
        );
        Status::Warning.paint(&painter, at, &t);
    }
    let response = if unsolved {
        response.tooltip(tr!("stackup-profile-unsolved-tooltip"))
    } else {
        response
    };
    response.clicked()
}

/// The picked profile: its values, the Solve switch and its rows against the stack.
pub(super) fn show(ui: &mut Ui, pcb: &PcbDocument, view: &mut View, edits: &mut Edits) {
    let Some(profile) = view.profile.and_then(|uuid| {
        pcb.stackup()
            .impedance_profiles
            .iter()
            .find(|p| p.uuid == uuid)
    }) else {
        return;
    };
    let t = ui.tokens();
    // The structure takes what height is left above the pane's bottom, within limits.
    let bottom = ui.max_rect().bottom();
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            values(ui, profile, view, edits);
            used_by::show(ui, pcb, profile, edits);
            ui.horizontal(|ui| {
                let options: Vec<(ProfileSolve, String)> = [
                    (ProfileSolve::Width, tr!("stackup-profile-solve-width")),
                    (ProfileSolve::Gap, tr!("stackup-profile-solve-gap")),
                    (ProfileSolve::SideGap, tr!("stackup-profile-solve-side-gap")),
                ]
                .into_iter()
                .filter(|(solve, _)| profile.kind.has(*solve))
                .collect();
                let label = tr!("stackup-profile-solve");
                let (rect, _) = ui.allocate_exact_size(
                    vec2(rows::indent(&t), t.control_height()),
                    Sense::hover(),
                );
                ui.painter().text(
                    rect.right_center(),
                    Align2::RIGHT_CENTER,
                    &label,
                    t.ty.small.font_id(),
                    t.color.text.muted,
                );
                let mut solve = profile.solve;
                let switch = ui.add(widgets::segmented(&mut solve, &options));
                let name = format!("{} {label}", profile.name);
                switch.widget_info(|| WidgetInfo::labeled(Role::RadioGroup, true, &name));
                if solve != profile.solve {
                    edits.commands.push((
                        None,
                        SET,
                        json!({"profile": profile.uuid, "solve": solve}),
                    ));
                }
            });
            rows::show(ui, pcb, profile, view, edits);
            let row = rows::picked(profile, view)
                .and_then(|layer| profile.rows.iter().find(|r| r.layer == layer))
                .or_else(|| profile.rows.first());
            if let Some(row) = row {
                structure::show(ui, pcb, profile, row, bottom, edits);
            }
        });
}

/// The profile's own values: its target, tolerance and frequency and its kind in one
/// line, as the prototype has them, then its name and Remove.
fn values(ui: &mut Ui, profile: &ImpedanceProfile, view: &mut View, edits: &mut Edits) {
    let t = ui.tokens();
    let muted = |ui: &mut Ui, text: String| {
        ui.label(t.ty.small.rich(text).color(t.color.text.muted));
    };
    let name = profile.name.as_str();
    let field = |key| Field::Profile(profile.uuid, key);
    let look = |width: f32, unit| Look {
        numeric: true,
        unit,
        width: Some(t.size.of(width)),
        ..Default::default()
    };
    ui.horizontal_wrapped(|ui| {
        view.styled(
            ui,
            field(ProfileField::Target),
            &figure(target(profile)),
            "",
            &tr!("stackup-profile-target-of", name = name),
            edits,
            look(60.0, Some("Ω")),
        );
        muted(ui, "±".to_owned());
        view.styled(
            ui,
            field(ProfileField::Tolerance),
            &figure(tolerance(profile)),
            "",
            &tr!("stackup-profile-tolerance-of", name = name),
            edits,
            look(56.0, Some("%")),
        );
        muted(ui, tr!("stackup-profile-at"));
        view.styled(
            ui,
            field(ProfileField::Frequency),
            &figure(profile.frequency as f64 / 1e9),
            "",
            &tr!("stackup-profile-frequency-of", name = name),
            edits,
            look(76.0, Some("GHz")),
        );
        muted(ui, kind_name(profile.kind));
    });
    ui.horizontal_wrapped(|ui| {
        muted(ui, tr!("stackup-profile-name"));
        view.styled(
            ui,
            field(ProfileField::Name),
            name,
            "",
            &tr!("stackup-profile-name-of", name = name),
            edits,
            Look {
                width: Some(t.size.of(96.0)),
                ..Default::default()
            },
        );
        let remove = ui.add(widgets::button(tr!("stackup-profile-remove")));
        let label = tr!("stackup-profile-remove-of", name = name);
        remove.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
        if remove.clicked() {
            edits
                .commands
                .push((None, REMOVE, json!({"profile": profile.uuid})));
        }
        let wide = widgets::button(tr!("stackup-profile-table")).on(view.expanded);
        let wide = ui.add(wide);
        let label = tr!("stackup-profile-table-of", name = name);
        let open = view.expanded;
        wide.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &label));
        if wide.tooltip(tr!("stackup-profile-table-tooltip")).clicked() {
            view.expanded = !view.expanded;
        }
    });
    view.problems_of(ui, Field::is_profile);
}
