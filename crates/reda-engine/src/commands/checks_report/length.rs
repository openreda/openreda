//! The length report as CSV and HTML: one line
//! per member, and per group for a member of several, with the group's name repeated.
//!
//! The figures are plain numbers, lengths in mm and delays in ps, as KiCad's Net
//! Inspector CSV has them. A limit is written as typed (`9mm`, `250ps`), and a margin,
//! window or skew with its unit, since a group or limit may be a length or a time.

use std::fmt::Write as _;

use reda_model::geom::exact_decimal;
use reda_model::{Measurement, Member};
use reda_pcb::length::report::{BoardReport, BoardRow, GroupRow, LimitRow, Skew};
use reda_pcb::length::rules::{Bound, MatchResult, Owner, Source};

use super::html::esc;

/// The CSV's columns.
const COLUMNS: [&str; 30] = [
    "group",
    "member",
    "kind",
    "routed_length_mm",
    "signal_length_mm",
    "delay_ps",
    "incomplete",
    "unmeasured",
    "length_min",
    "length_min_source",
    "length_min_margin",
    "length_max",
    "length_max_source",
    "length_max_margin",
    "delay_min",
    "delay_min_source",
    "delay_min_margin",
    "delay_max",
    "delay_max_source",
    "delay_max_margin",
    "group_tolerance",
    "group_reference",
    "group_min",
    "group_max",
    "group_margin_min",
    "group_margin_max",
    "group_result",
    "skew",
    "skew_max",
    "skew_margin",
];

/// One line of the report: a member, and the group it is listed under.
struct Line<'a> {
    group: Option<&'a GroupRow>,
    row: &'a BoardRow,
}

/// Each group's members with their row in that group, then every row in no group, in
/// the report's order.
fn lines(report: &BoardReport) -> (Vec<(String, Vec<Line<'_>>)>, Vec<Line<'_>>) {
    let find = |m: &Member| {
        report
            .members
            .iter()
            .find(|r| r.row.lengths.kind == m.kind && r.row.lengths.id == m.id)
    };
    let groups = report
        .groups
        .iter()
        .map(|g| {
            let lines = (g.members.iter())
                .filter_map(find)
                .map(|row| Line {
                    group: row.row.groups.iter().find(|r| r.group == g.group),
                    row,
                })
                .collect();
            (g.name.clone(), lines)
        })
        .collect();
    let rest = (report.members.iter())
        .filter(|r| r.row.groups.is_empty())
        .map(|row| Line { group: None, row })
        .collect();
    (groups, rest)
}

/// The name of `member`, from its row; its UUID if it has none.
fn name_of(report: &BoardReport, member: Member) -> String {
    (report.members.iter())
        .find(|r| r.row.lengths.kind == member.kind && r.row.lengths.id == member.id)
        .map_or_else(|| member.id.to_string(), |r| r.row.lengths.name.clone())
}

/// The whole CSV.
pub(super) fn csv(report: &BoardReport) -> String {
    let mut out = COLUMNS.join(",");
    out.push('\n');
    let (groups, rest) = lines(report);
    let all = (groups.iter())
        .flat_map(|(name, lines)| lines.iter().map(move |l| (name.as_str(), l)))
        .chain(rest.iter().map(|l| ("", l)));
    for (group, line) in all {
        let cells = cells(report, group, line);
        let quoted: Vec<String> = cells.iter().map(|c| quote(c)).collect();
        out.push_str(&quoted.join(","));
        out.push('\n');
    }
    out
}

/// One line's cells, in [`COLUMNS`] order.
fn cells(report: &BoardReport, group: &str, line: &Line<'_>) -> Vec<String> {
    let l = &line.row.row.lengths;
    let mut cells = vec![
        group.to_owned(),
        l.name.clone(),
        kind_id(l.kind).to_owned(),
        l.routed_length.map(|n| mm(n.0)).unwrap_or_default(),
        l.signal_length.map(|n| mm(n.0)).unwrap_or_default(),
        l.delay.map(|fs| ps(fs as i64)).unwrap_or_default(),
        l.incomplete.to_string(),
        l.unmeasured.map(|u| plain(&u)).unwrap_or_default(),
    ];
    for time in [false, true] {
        for bound in [Bound::Min, Bound::Max] {
            let limit = (line.row.row.limits.iter())
                .find(|a| a.bound == bound && a.value.is_time() == time);
            cells.extend(match limit {
                Some(a) => [
                    a.value.to_string(),
                    source(&a.source),
                    a.margin.map(|m| measure(&m)).unwrap_or_default(),
                ],
                None => Default::default(),
            });
        }
    }
    let g = line.group;
    let opt = |m: Option<Measurement>| m.map(|m| measure(&m)).unwrap_or_default();
    cells.extend([
        g.map(|g| g.tolerance.to_string()).unwrap_or_default(),
        (g.and_then(|g| g.reference))
            .map(|m| name_of(report, m))
            .unwrap_or_default(),
        opt(g.and_then(|g| g.min)),
        opt(g.and_then(|g| g.max)),
        opt(g.and_then(|g| g.margin_min)),
        opt(g.and_then(|g| g.margin_max)),
        g.map(|g| result(g.result)).unwrap_or_default(),
    ]);
    let skew = line.row.skew.as_ref();
    let max = skew.and_then(|s| s.max.as_ref());
    cells.extend([
        opt(skew.and_then(|s| s.value)),
        max.map(|m| m.value.to_string()).unwrap_or_default(),
        opt(max.and_then(|m| m.margin)),
    ]);
    debug_assert_eq!(cells.len(), COLUMNS.len());
    cells
}

/// A CSV cell, quoted where it holds a comma, a quote or a line break.
fn quote(cell: &str) -> String {
    if cell.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell.to_owned()
    }
}

/// A serde unit variant's name, such as `more_than_two_pads`.
fn plain(value: &impl serde::Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => s,
        _ => String::new(),
    }
}

fn kind_id(kind: reda_model::MemberKind) -> String {
    plain(&kind)
}

fn result(result: MatchResult) -> String {
    plain(&result)
}

/// Where a limit comes from, such as `Matched Group Bus`.
fn source(source: &Source) -> String {
    let owner = match source.owner {
        Owner::SignalPath => "Signal Path",
        Owner::DiffPair => "Differential Pair",
        Owner::MatchedGroup => "Matched Group",
        Owner::NetClass => "Net Class",
    };
    format!("{owner} {}", source.name)
}

/// `n` nm as a plain number of mm.
fn mm(n: i64) -> String {
    exact_decimal(n, 1_000_000)
}

/// `fs` as a plain number of ps.
fn ps(fs: i64) -> String {
    exact_decimal(fs, 1_000)
}

/// A length or delay with its unit, such as `-0.1mm` or `12ps`.
fn measure(m: &Measurement) -> String {
    match m {
        Measurement::Length(n) => format!("{}mm", mm(n.0)),
        Measurement::Delay(fs) => format!("{}ps", ps(*fs)),
        other => plain(other),
    }
}

/// The page's sections: the groups, the members under a record, and with `all` the
/// other Nets.
pub(super) fn html(out: &mut String, report: &BoardReport) {
    let (groups, rest) = lines(report);
    out.push_str("<section id=\"groups\">\n<h2>Matched Groups</h2>\n");
    if groups.is_empty() {
        out.push_str("<p>None.</p>\n");
    }
    for (listing, (_, lines)) in report.groups.iter().zip(&groups) {
        let against = match listing.target {
            Some(m) => format!("matched against {}", name_of(report, m)),
            None => "matched against its longest member".to_owned(),
        };
        let disabled = if listing.enabled { "" } else { ", disabled" };
        let _ = writeln!(
            out,
            "<h3>{}</h3>\n<p>Tolerance {}, {}{disabled}.</p>",
            esc(&listing.name),
            esc(&listing.tolerance.to_string()),
            esc(&against)
        );
        table(out, report, lines, true);
    }
    out.push_str("</section>\n");
    let (limited, others): (Vec<Line<'_>>, Vec<Line<'_>>) =
        rest.into_iter().partition(|l| !l.row.row.limits.is_empty());
    out.push_str("<section id=\"members\">\n<h2>Under a length rule, in no group</h2>\n");
    if limited.is_empty() {
        out.push_str("<p>None.</p>\n");
    } else {
        table(out, report, &limited, false);
    }
    out.push_str("</section>\n");
    if report.all {
        out.push_str("<section id=\"others\">\n<h2>Other Nets</h2>\n");
        if others.is_empty() {
            out.push_str("<p>None.</p>\n");
        } else {
            table(out, report, &others, false);
        }
        out.push_str("</section>\n");
    }
}

fn table(out: &mut String, report: &BoardReport, lines: &[Line<'_>], in_group: bool) {
    out.push_str(
        "<table>\n<tr><th>Member</th><th>Kind</th><th>Routed</th><th>Signal</th>\
         <th>Delay</th><th>Incomplete</th><th>Limits</th>",
    );
    if in_group {
        out.push_str("<th>Group</th>");
    }
    out.push_str("<th>Skew</th></tr>\n");
    for line in lines {
        let l = &line.row.row.lengths;
        let incomplete = match (l.incomplete, l.unmeasured) {
            (_, Some(u)) => plain(&u).replace('_', " "),
            (true, None) => "yes".to_owned(),
            (false, None) => String::new(),
        };
        let figure = |m: Option<Measurement>| m.map(|m| measure(&m)).unwrap_or_default();
        let _ = write!(
            out,
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td>",
            esc(&l.name),
            l.kind.title(),
            esc(&figure(l.routed_length.map(Measurement::Length))),
            esc(&figure(l.signal_length.map(Measurement::Length))),
            esc(&figure(l.delay.map(|d| Measurement::Delay(d as i64)))),
            esc(&incomplete),
            limits(&line.row.row.limits)
        );
        if in_group {
            let _ = write!(
                out,
                "<td>{}</td>",
                line.group.map(|g| group(report, g)).unwrap_or_default()
            );
        }
        let _ = writeln!(
            out,
            "<td>{}</td></tr>",
            line.row.skew.as_ref().map(skew).unwrap_or_default()
        );
    }
    out.push_str("</table>\n");
}

/// Each limit as `max 11mm (Signal Path SP), margin -1mm`, one a line.
fn limits(limits: &[LimitRow]) -> String {
    let parts: Vec<String> = (limits.iter())
        .map(|a| {
            let bound = match a.bound {
                Bound::Min => "min",
                Bound::Max => "max",
            };
            let margin = a
                .margin
                .map(|m| format!(", margin {}", measure(&m)))
                .unwrap_or_default();
            esc(&format!(
                "{bound} {} ({}){margin}",
                a.value,
                source(&a.source)
            ))
        })
        .collect();
    parts.join("<br>")
}

/// A member's matching in its group: its window, the margins to it and the result.
fn group(report: &BoardReport, g: &GroupRow) -> String {
    let mut text = String::new();
    if let (Some(lo), Some(hi)) = (g.min, g.max) {
        let _ = write!(text, "{} to {}", measure(&lo), measure(&hi));
        if let (Some(a), Some(b)) = (g.margin_min, g.margin_max) {
            let _ = write!(text, ", margins {} and {}", measure(&a), measure(&b));
        }
        if let Some(r) = g.reference {
            let _ = write!(text, ", against {}", name_of(report, r));
        }
        text.push_str(": ");
    }
    text.push_str(&result(g.result));
    esc(&text)
}

/// A pair's skew and its limit, such as `0.2mm, max 0.1mm, margin -0.1mm`.
fn skew(skew: &Skew) -> String {
    let mut parts = Vec::new();
    if let Some(v) = skew.value {
        parts.push(measure(&v));
    }
    if let Some(max) = &skew.max {
        parts.push(format!("max {}", max.value));
        if let Some(m) = max.margin {
            parts.push(format!("margin {}", measure(&m)));
        }
    }
    esc(&parts.join(", "))
}
