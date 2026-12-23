//! The Matched Groups a selected member is in: a section per group, headed by its name and
//! tolerance, saying what it is matched against and listing each limit the group sets,
//! with the limit's source and the margin to it: the two ends of the group's window, then
//! the group's own `length` record. A row opens Board Setup ▸ Matched Groups.
//!
//! The figures are the Matched Groups page's ([`chart::charts`]), so the card and the
//! page agree.

use egui::{Role, Ui, WidgetInfo};
use reda_engine::model::{Member, Project};
use reda_engine::pcb::length::rules::{Bound, MatchResult, Owner, amount, limits};

use super::Out;
use crate::layout::SettingsWindow;
use crate::panels::messages::Action;
use crate::settings::board_setup::matched_groups::chart::{self, GroupChart, spaced};
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Status};

/// One limit as the section lists it.
struct Line {
    bound: Bound,
    value: f64,
    source: String,
}

/// Draws a section per group `member` is in.
pub(super) fn sections(ui: &mut Ui, project: &Project, member: Member, out: &mut Vec<Out>) {
    let Some(pcb) = project.pcb() else {
        return;
    };
    let charts = chart::charts(project);
    let applied = limits(pcb, member);
    for chart in charts
        .0
        .iter()
        .filter(|c| c.rows.iter().any(|r| r.member == member))
    {
        let row = chart
            .rows
            .iter()
            .find(|r| r.member == member)
            .expect("filtered on it");
        let count = if chart.enabled {
            format!("± {}", spaced(chart.tolerance))
        } else {
            tr!("member-groups-not-checked")
        };
        widgets::section(&chart.name)
            .id_salt(("member-group", chart.uuid))
            .count(count)
            .default_open(true)
            .show(ui, |ui| {
                let lines = lines(chart, member, &applied);
                body(ui, chart, row, &lines, out);
            });
    }
}

/// The group's limits on `member`: its window's ends, then its own `length` record in
/// the group's unit.
fn lines(
    chart: &GroupChart,
    member: Member,
    applied: &[reda_engine::pcb::length::rules::Applied],
) -> Vec<Line> {
    let mut lines = Vec::new();
    let row = chart.rows.iter().find(|r| r.member == member);
    let reference = (chart.rows.iter())
        .find(|r| r.result == MatchResult::Reference)
        .map(|r| r.name.clone())
        .or_else(|| {
            let target = chart.target?;
            chart
                .rows
                .iter()
                .find(|r| r.member == target)
                .map(|r| r.name.clone())
        });
    if let (Some((lo, hi)), Some(row), Some(reference)) = (chart.window(), row, reference) {
        let is_reference = row.result == MatchResult::Reference;
        if !is_reference {
            let tolerance = spaced(chart.tolerance);
            let offset = |text: String| {
                if row.offset == 0.0 {
                    text
                } else {
                    let d = chart.decimals();
                    let sign = if row.offset < 0.0 { "\u{2212}" } else { "+" };
                    format!("{text} {sign} {:.d$} {}", row.offset.abs(), chart.unit())
                }
            };
            let (min, max) = match chart.target {
                Some(_) => (
                    tr!(
                        "member-groups-minus",
                        reference = reference.as_str(),
                        tolerance = tolerance.as_str()
                    ),
                    tr!(
                        "member-groups-plus",
                        reference = reference.as_str(),
                        tolerance = tolerance.as_str()
                    ),
                ),
                None => (
                    tr!(
                        "member-groups-minus",
                        reference = reference.as_str(),
                        tolerance = tolerance.as_str()
                    ),
                    tr!("member-groups-longest", reference = reference.as_str()),
                ),
            };
            lines.push(Line {
                bound: Bound::Min,
                value: lo + row.offset,
                source: offset(min),
            });
            lines.push(Line {
                bound: Bound::Max,
                value: hi + row.offset,
                source: offset(max),
            });
        }
    }
    let scale = if chart.time { 1e3 } else { 1e6 };
    for a in applied.iter().filter(|a| {
        a.source.owner == Owner::MatchedGroup
            && a.source.id == chart.uuid
            && a.value.is_time() == chart.time
    }) {
        lines.push(Line {
            bound: a.bound,
            value: amount(a.value) as f64 / scale,
            source: tr!("member-groups-record"),
        });
    }
    lines
}

fn body(
    ui: &mut Ui,
    chart: &GroupChart,
    row: &chart::ChartRow,
    lines: &[Line],
    out: &mut Vec<Out>,
) {
    let t = ui.tokens();
    let d = chart.decimals();
    let unit = chart.unit();
    let against = match (chart.reference, chart.window()) {
        _ if row.result == MatchResult::Reference => tr!("member-groups-is-reference"),
        (Some(r), Some(_)) => {
            let name = (chart.rows.iter())
                .find(|r| r.result == MatchResult::Reference)
                .map_or(String::new(), |r| r.name.clone());
            let role = if chart.target.is_some() {
                tr!("member-groups-the-target")
            } else {
                tr!("member-groups-the-longest")
            };
            tr!(
                "member-groups-against",
                name = name.as_str(),
                role = role.as_str(),
                value = format!("{r:.d$}"),
                unit = unit
            )
        }
        _ => tr!("member-groups-no-reference"),
    };
    ui.label(t.ty.small.rich(against).color(t.color.text.muted));
    let judged = chart.enabled
        && matches!(
            row.result,
            MatchResult::Inside | MatchResult::Short | MatchResult::Long | MatchResult::Reference
        );
    // The figure the limits are set against: the member's own, its offset included.
    let own = row.figure;
    for line in lines {
        let margin = own.map(|f| match line.bound {
            Bound::Min => f - line.value,
            Bound::Max => line.value - f,
        });
        let status = match margin {
            Some(m) if judged && m < 0.0 => Status::Error,
            Some(_) if judged => Status::Success,
            _ => Status::Off,
        };
        let sign = match line.bound {
            Bound::Min => "≥",
            Bound::Max => "≤",
        };
        let text = format!("{sign} {:.d$} {unit} · {}", line.value, line.source);
        let trailing = margin.map_or_else(|| "—".to_owned(), |m| format!("{m:+.d$}"));
        let label = tr!(
            "member-groups-line",
            limit = text.as_str(),
            margin = trailing.as_str(),
            unit = unit
        );
        let shown = widgets::list_row(text.as_str())
            .status(status)
            .trailing(trailing)
            .show(ui);
        shown
            .response
            .widget_info(|| WidgetInfo::labeled(Role::ListItem, true, &label));
        if shown.response.clicked() {
            let page = tr!("board-setup-page-matched-groups");
            out.push(Out::Messages(Action::ShowPage(
                SettingsWindow::BoardSetup,
                page,
            )));
        }
    }
    if !judged {
        let note = if chart.enabled {
            tr!("member-groups-skipped")
        } else {
            tr!("member-groups-disabled")
        };
        ui.label(t.ty.small.rich(note).color(t.color.text.muted));
    }
}
