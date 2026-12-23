//! What the picked row reports, in two lines under its structure:
//! the impedance and its deviation, the
//! common-mode impedance of a pair, the delay per length, and the widths at the
//! tolerance's ends; for a row with no solution, the impedance range it can reach.

use egui::{Align2, Color32, Role, Sense, Ui, WidgetInfo, pos2, vec2};
use reda_engine::model::{ImpedanceProfile, ProfileRow, ProfileSolve, RowFigures, RowSolved};

use super::{figure, target, tolerance};
use crate::theme::TokensExt as _;
use crate::{tr, widgets};

/// A deviation in percent as the report shows it: one decimal with a real minus sign,
/// and no sign at all when it rounds to zero.
pub(super) fn deviation_text(deviation: f64) -> String {
    if deviation.abs() < 0.05 {
        "0.0 %".to_owned()
    } else {
        format!("{} %", super::rows::signed(deviation))
    }
}

/// The ink of a deviation: muted at zero, the warning colour inside the tolerance and the
/// error colour outside it.
pub(super) fn deviation_ink(ui: &Ui, profile: &ImpedanceProfile, deviation: f64) -> Color32 {
    let t = ui.tokens();
    if deviation.abs() < 0.05 {
        t.color.text.muted
    } else if deviation.abs() > tolerance(profile) {
        t.color.error.text
    } else {
        t.color.warning.text
    }
}

/// A row's delay per length in ps/mm; the record holds fs/mm.
pub(super) fn ps_per_mm(f: &RowFigures) -> f64 {
    f.delay as f64 / 1e3
}

/// A row's deviation from its profile's target, percent.
pub(super) fn deviation(profile: &ImpedanceProfile, f: &RowFigures) -> f64 {
    let goal = target(profile);
    (f.impedance as f64 / 1e3 - goal) / goal * 100.0
}

/// The name of a profile's impedance: differential for a pair.
pub(super) fn impedance_name(profile: &ImpedanceProfile) -> &'static str {
    if profile.kind.is_pair() { "Zdiff" } else { "Z" }
}

/// The widths at the tolerance's ends, in mm.
pub(super) fn limits(f: &RowFigures) -> String {
    format!(
        "{:.3} – {:.3}",
        f.width_min.0 as f64 / 1e6,
        f.width_max.0 as f64 / 1e6
    )
}

/// One item of a line: its name in small muted text, then its figures.
struct Item {
    name: String,
    value: String,
    /// A second figure in its own ink, after the value.
    more: Option<(String, Color32)>,
}

/// A line of items, painted, and read out as one label.
fn line(ui: &mut Ui, items: &[Item]) {
    let t = ui.tokens();
    let size = vec2(ui.available_width(), t.ty.body.line);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    let y = rect.center().y;
    let mut x = rect.left();
    let mut text = Vec::new();
    for item in items {
        let name = painter.text(
            pos2(x, y),
            Align2::LEFT_CENTER,
            &item.name,
            t.ty.small.font_id(),
            t.color.text.muted,
        );
        let value = painter.text(
            pos2(name.right() + t.size.of(4.0), y),
            Align2::LEFT_CENTER,
            &item.value,
            t.ty.numeric.font_id(),
            t.color.text.primary,
        );
        x = value.right();
        let mut said = format!("{} {}", item.name, item.value);
        if let Some((more, ink)) = &item.more {
            let drawn = painter.text(
                pos2(x + t.size.of(5.0), y),
                Align2::LEFT_CENTER,
                more,
                t.ty.numeric.font_id(),
                *ink,
            );
            x = drawn.right();
            said = format!("{said} {more}");
        }
        x += t.size.of(12.0);
        text.push(said);
    }
    let label = text.join(" · ");
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
}

pub(super) fn show(ui: &mut Ui, profile: &ImpedanceProfile, row: &ProfileRow) {
    let t = ui.tokens();
    let muted = |ui: &mut Ui, text: String| {
        ui.label(t.ty.small.rich(text).color(t.color.text.muted));
    };
    if !row.included {
        muted(ui, tr!("stackup-profile-sets-nothing"));
        return;
    }
    match &row.solved {
        Some(RowSolved::Figures(f)) => {
            let deviation = deviation(profile, f);
            let mut first = vec![Item {
                name: impedance_name(profile).to_owned(),
                value: format!("{:.1} Ω", f.impedance as f64 / 1e3),
                more: Some((
                    deviation_text(deviation),
                    deviation_ink(ui, profile, deviation),
                )),
            }];
            if let Some(common) = f.common_mode {
                first.push(Item {
                    name: "Zcommon".to_owned(),
                    value: format!("{:.1} Ω", common as f64 / 1e3),
                    more: None,
                });
            }
            first.push(Item {
                name: tr!("stackup-profile-delay"),
                value: format!("{:.2} ps/mm", ps_per_mm(f)),
                more: None,
            });
            line(ui, &first);
            let name = tr!(
                "stackup-profile-width-at",
                target = figure(target(profile)),
                tolerance = figure(tolerance(profile))
            );
            let value = format!("{} mm", limits(f));
            line(
                ui,
                &[Item {
                    name,
                    value,
                    more: None,
                }],
            );
        }
        Some(RowSolved::NoSolution(none)) => {
            let dimension = match profile.solve {
                ProfileSolve::Width => tr!("stackup-profile-width"),
                ProfileSolve::Gap => tr!("stackup-profile-gap"),
                ProfileSolve::SideGap => tr!("stackup-profile-side-gap"),
            };
            ui.horizontal(|ui| {
                let badge = widgets::badge(tr!("stackup-profile-no-solution"))
                    .tone(widgets::BadgeTone::Warning);
                ui.add(badge);
                let text = tr!(
                    "stackup-profile-unreached",
                    dimension = dimension,
                    target = figure(target(profile))
                );
                ui.label(t.ty.small.rich(text).color(t.color.text.primary));
            });
            match (&none.reachable, &none.reason) {
                (Some(range), _) => line(
                    ui,
                    &[Item {
                        name: tr!("stackup-profile-reachable"),
                        value: format!(
                            "{:.1} – {:.1} Ω",
                            range.min as f64 / 1e3,
                            range.max as f64 / 1e3
                        ),
                        more: None,
                    }],
                ),
                (None, Some(reason)) => muted(ui, reason.clone()),
                (None, None) => {}
            }
        }
        None => {}
    }
}
