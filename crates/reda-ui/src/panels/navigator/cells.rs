//! The cells the expanding modes share: the chevron with the row's mark, a
//! figure against its limit, the Matched Group badges, the name field of a row being
//! renamed, and the Problems only toggle.

use egui::{Role, Sense, Ui, WidgetInfo};
use reda_engine::model::Measurement;
use reda_engine::pcb::length::report::GroupRow;
use reda_engine::pcb::length::rules::MatchResult;
use reda_engine::preferences::Units;

use super::Out;
use crate::panels::messages::Action;
use crate::pcb::view::format_length;
use crate::tr;
use crate::widgets::{self, Glyph, Status, Tooltip as _};

/// The width of a row's name field while it is renamed.
const RENAME_WIDTH: f32 = 120.0;

/// A measured figure as a number to sort by: nm or fs.
pub(super) fn amount(m: &Measurement) -> i64 {
    match *m {
        Measurement::Length(n) => n.0,
        Measurement::Delay(d) => d,
        _ => 0,
    }
}

/// A length, or a delay in ps, as text.
pub(super) fn figure(m: &Measurement, units: Units) -> String {
    match *m {
        Measurement::Delay(fs) => {
            format!("{} ps", reda_engine::model::geom::exact_decimal(fs, 1_000))
        }
        Measurement::Length(n) => format_length(n, units),
        ref other => crate::messages::measurement(other),
    }
}

/// A member's delay in fs as ps text to one place, as its Properties card gives it.
pub(super) fn delay(fs: u64) -> String {
    format!("{:.1} ps", fs as f64 / 1_000.0)
}

/// The Problems only toggle, beside the search box: keeps the rows with a mark.
pub(super) fn problems_toggle(ui: &mut Ui, problems_only: &mut bool) {
    let title = tr!("nav-problems-only");
    let response = ui
        .add(widgets::button(title.as_str()).on(*problems_only))
        .tooltip(tr!("nav-problems-only-hint"));
    let on = *problems_only;
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, on, &title));
    if response.clicked() {
        *problems_only = !on;
    }
}

/// The first cell: the chevron that expands the row named `name`, and its mark, with the
/// mark's label. Returns the new open state when the chevron was clicked.
pub(super) fn lead(
    cells: &mut widgets::TableRow<'_>,
    name: &str,
    mark: Option<(Status, String)>,
    open: bool,
) -> Option<bool> {
    cells.ui(|ui| {
        let toggled = chevron(ui, name, open);
        status_mark(ui, mark);
        toggled
    })
}

/// The chevron that expands the row named `name`. Returns the new open state when it
/// was clicked.
pub(super) fn chevron(ui: &mut Ui, name: &str, open: bool) -> Option<bool> {
    let glyph = if open {
        Glyph::ChevronDown
    } else {
        Glyph::ChevronRight
    };
    let label = if open {
        tr!("nav-pair-collapse", pair = name)
    } else {
        tr!("nav-pair-expand", pair = name)
    };
    let chevron = ui.add(widgets::glyph_button(glyph));
    chevron.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    chevron.clicked().then_some(!open)
}

/// A status mark named `label` with it as its tooltip, or a blank of the same size.
pub(super) fn status_mark(ui: &mut Ui, mark: Option<(Status, String)>) {
    match mark {
        Some((status, label)) => {
            let mark = ui.add(widgets::status_mark(status));
            mark.widget_info(|| WidgetInfo::labeled(Role::Group, true, &label));
            mark.tooltip(label);
        }
        None => {
            ui.allocate_exact_size(egui::Vec2::splat(widgets::glyph::BOX), Sense::hover());
        }
    }
}

/// A badge per Matched Group of the row named `name`; a click opens the group's page.
/// Returns whether one was clicked.
pub(super) fn badges(
    cells: &mut widgets::TableRow<'_>,
    name: &str,
    groups: &[GroupRow],
    out: &mut Vec<Out>,
) -> bool {
    cells.ui(|ui| {
        let mut clicked = false;
        for group in groups {
            // A group the row is outside of shows in the error tone.
            let outside =
                group.enabled && matches!(group.result, MatchResult::Short | MatchResult::Long);
            let tone = if outside {
                widgets::BadgeTone::Error
            } else {
                widgets::BadgeTone::Neutral
            };
            let badge = ui
                .add(widgets::badge(group.name.as_str()).tone(tone))
                .interact(Sense::click());
            let label = tr!("nav-pair-group", group = group.name.as_str(), pair = name);
            badge.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
            let badge = badge.tooltip(tr!("nav-pair-group-hint"));
            if badge.clicked() {
                clicked = true;
                out.push(Out::Messages(Action::ShowGroup(group.group)));
            }
        }
        clicked
    })
}

/// The groups as text to sort by: rows in no group last.
pub(super) fn groups_key(groups: &[GroupRow]) -> (bool, String) {
    let names: Vec<&str> = groups.iter().map(|g| g.name.as_str()).collect();
    (names.is_empty(), names.join(","))
}

/// The name field of a row named `name` being renamed. Returns `Some` when it is done:
/// the trimmed name on Enter, `None` when it was left another way (Escape, a click
/// elsewhere).
pub(super) fn rename_field(
    cells: &mut widgets::TableRow<'_>,
    name: &str,
    text: &mut String,
    focus: &mut bool,
) -> Option<Option<String>> {
    cells.ui(|ui| {
        let field = ui.add(widgets::text_field(text).width(RENAME_WIDTH));
        let label = tr!("nav-pair-name", pair = name);
        field.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, &label));
        if std::mem::take(focus) {
            field.request_focus();
            return None;
        }
        if field.lost_focus() {
            let entered = ui.input(|i| i.key_pressed(egui::Key::Enter));
            return Some(entered.then(|| text.trim().to_owned()));
        }
        None
    })
}
