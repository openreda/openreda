//! The Board navigator's Signal Paths mode:
//! one row per Signal Path in the layout of the Pairs mode, a table whose rows expand to
//! the path's chain in order: Net, series Component, Net, and then its Tuning Patterns.
//!
//! The figures are [`reda_engine::pcb::signal_path::list`]'s, the same rows
//! `pcb.signal_path.list` returns, built from the committed board once per change of it
//! ([`listing`]): they follow every committed Command and stay still during a drag or a
//! route in flight, which only preview copper. A broken path shows a dash for its lengths,
//! and its chain marks the missing end or hop. The list adds no Command of its own: its
//! toolbar and each row's context menu run the path Commands, and Change ends or hops…
//! opens the same ends picker as the path's Properties card
//! ([`crate::pcb::path_ends`]).

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::sync::Arc;

use egui::{Align, Ui};
use reda_engine::model::{Member, MemberKind, PcbDocument, Project, Uuid};
use reda_engine::pcb::length::{MemberLengths, Meter};
use reda_engine::pcb::signal_path::list::{PathMark, PathRow};
use reda_engine::pcb::{Copper, natural_cmp};
use reda_engine::preferences::Units;
use serde_json::json;

use super::cells::{self as cell, delay};
use super::rows::{Target, matches};
use super::{Look, Out};
use crate::pcb::view::format_length;
use crate::selection::Selection;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Column, Sorted, Status, Tooltip as _};

/// The Command the empty mode's button and the toolbar open.
pub const MAKE_PATHS: &str = crate::pcb::paths_between::COMMAND;

/// Every path's row, built once per change of the board.
#[derive(Default)]
pub struct Listing(pub Vec<PathRow>);

/// `project`'s paths, as `pcb.signal_path.list` gives them, from the committed board.
pub fn listing(project: &Project) -> Arc<Listing> {
    let Some(pcb) = project.pcb() else {
        return Arc::default();
    };
    project.derived(pcb.uuid, || {
        let Some(copper) = Copper::of(project) else {
            return Listing::default();
        };
        let meter = Meter::new(pcb, &copper);
        Listing(reda_engine::pcb::signal_path::list::paths(
            pcb, &copper, &meter,
        ))
    })
}

/// What a column sorts by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PathColumn {
    Mark,
    #[default]
    Name,
    Ends,
    Hops,
    Routed,
    Signal,
    Delay,
    Groups,
}

/// What this viewer set in Signal Paths mode.
#[derive(Clone, Debug)]
pub struct View {
    pub sort: PathColumn,
    pub ascending: bool,
    /// Problems only: keep the rows marked broken, failing or incomplete.
    pub problems_only: bool,
    /// The paths whose rows are expanded.
    pub open: BTreeSet<Uuid>,
    /// The path selected on the canvas when last drawn, so a new one scrolls into view.
    pub selected: Option<Uuid>,
    /// The row to scroll to.
    pub scroll_to: Option<Uuid>,
    /// Show in navigator: the row to show, clearing a search that hides it.
    pub show: Option<Uuid>,
    /// The path being renamed in its row, with the name typed so far; the field takes the
    /// keyboard while `true`.
    pub renaming: Option<(Uuid, String, bool)>,
}

impl Default for View {
    fn default() -> View {
        View {
            sort: PathColumn::Name,
            ascending: true,
            problems_only: false,
            open: BTreeSet::new(),
            selected: None,
            scroll_to: None,
            show: None,
            renaming: None,
        }
    }
}

/// Whether `row` matches the search box: by the path's name or a Net's under it.
pub fn found(row: &PathRow, search: &str) -> bool {
    matches(row.name(), search)
        || row
            .nets
            .iter()
            .filter_map(|n| n.name.as_deref())
            .any(|n| matches(n, search))
}

/// An end as the Ends column shows it: `U1-6`, `Via`, or `removed`.
fn end_text(end: &reda_engine::pcb::signal_path::list::EndRow) -> String {
    end.name
        .clone()
        .unwrap_or_else(|| tr!("properties-signal-path-gone-short"))
}

fn ends_text(row: &PathRow) -> String {
    format!("{} → {}", end_text(&row.start), end_text(&row.end))
}

/// The rows to show, in the order `view` sorts them: by `view.sort`, then by name.
pub fn shown<'a>(rows: &'a [PathRow], search: &str, view: &View) -> Vec<&'a PathRow> {
    let mut out: Vec<&PathRow> = rows
        .iter()
        .filter(|r| found(r, search))
        .filter(|r| !view.problems_only || r.mark.is_problem())
        .collect();
    let by_name =
        |a: &PathRow, b: &PathRow| natural_cmp(a.name(), b.name()).then(a.id().cmp(&b.id()));
    fn lengths(r: &PathRow) -> &MemberLengths {
        &r.report.lengths
    }
    let key = |a: &PathRow, b: &PathRow| -> Ordering {
        match view.sort {
            PathColumn::Mark => a.mark.cmp(&b.mark),
            PathColumn::Name => Ordering::Equal,
            PathColumn::Ends => natural_cmp(&ends_text(a), &ends_text(b)),
            PathColumn::Hops => a.hops.len().cmp(&b.hops.len()),
            PathColumn::Routed => lengths(a).routed_length.cmp(&lengths(b).routed_length),
            PathColumn::Signal => lengths(a).signal_length.cmp(&lengths(b).signal_length),
            PathColumn::Delay => lengths(a).delay.cmp(&lengths(b).delay),
            PathColumn::Groups => {
                cell::groups_key(&a.report.groups).cmp(&cell::groups_key(&b.report.groups))
            }
        }
    };
    out.sort_by(|a, b| {
        let first = if view.ascending { key(a, b) } else { key(b, a) };
        let named = if view.ascending || view.sort != PathColumn::Name {
            by_name(a, b)
        } else {
            by_name(b, a)
        };
        first.then(named)
    });
    out
}

/// The known Nets of the path's chain.
fn chain_nets(row: &PathRow) -> Vec<Uuid> {
    let mut nets: Vec<Uuid> = Vec::new();
    for net in row.nets.iter().filter_map(|n| n.net) {
        if !nets.contains(&net) {
            nets.push(net);
        }
    }
    nets
}

/// The path the selection holds: the path itself, or every Net of its chain.
fn selected_path(shell: &crate::shell::Shell, rows: &[PathRow]) -> Option<Uuid> {
    let selection = shell.selection();
    rows.iter()
        .find(|r| is_selected(selection, r))
        .map(|r| r.id())
}

fn is_selected(selection: &Selection, row: &PathRow) -> bool {
    let nets = chain_nets(row);
    selection.objects.contains(&row.id())
        || (!nets.is_empty() && nets.iter().all(|n| selection.nets.contains(n)))
}

/// The row's mark and its label.
fn path_mark(row: &PathRow) -> Option<(Status, String)> {
    let path = row.name();
    match row.mark {
        PathMark::Broken => Some((Status::Error, tr!("nav-path-broken", path = path))),
        PathMark::Failing => Some((Status::Error, tr!("nav-pair-failing", pair = path))),
        PathMark::Incomplete => Some((Status::Warning, tr!("nav-pair-incomplete", pair = path))),
        PathMark::None => None,
    }
}

/// What the mode draws from: this viewer's settings and the Tuning Patterns, listed
/// under each path.
pub(super) struct Mode<'a> {
    pub view: &'a mut View,
    pub patterns: &'a super::tuning::Listing,
    pub tuning: &'a mut super::tuning::View,
}

/// Draws the mode; returns the row clicked.
pub(super) fn show(
    ui: &mut Ui,
    shell: &crate::shell::Shell,
    project: &Project,
    mode: Mode<'_>,
    search: &mut String,
    look: Look,
    out: &mut Vec<Out>,
) -> Option<Target> {
    let Mode {
        view,
        patterns,
        tuning,
    } = mode;
    let pcb = project.pcb()?;
    let listing = listing(project);
    let all = &listing.0;
    if all.is_empty() {
        ui.add_space(ui.tokens().space.gap);
        ui.vertical_centered(|ui| {
            ui.weak(tr!("nav-paths-none"));
            if ui.add(widgets::button(tr!("nav-paths-make"))).clicked() {
                out.push(Out::Call(MAKE_PATHS.to_owned(), json!({})));
            }
        });
        return None;
    }
    // From the canvas to the list: a newly selected path scrolls into view; the mode
    // never switches by itself.
    let now = selected_path(shell, all);
    if now != view.selected {
        view.selected = now;
        if now.is_some() {
            view.scroll_to = now;
        }
    }
    if let Some(path) = view.show.take() {
        if all.iter().any(|r| r.id() == path)
            && !shown(all, search, view).iter().any(|r| r.id() == path)
        {
            search.clear();
            view.problems_only = false;
        }
        view.scroll_to = Some(path);
    }
    let rows = shown(all, search, view);
    if rows.is_empty() {
        super::nothing(ui);
        return None;
    }
    let selection = shell.selection();
    let groups: Vec<(Uuid, String)> = {
        let mut g: Vec<(Uuid, String)> = pcb
            .matched_groups()
            .map(|g| (g.uuid, g.name.clone()))
            .collect();
        g.sort_by(|a, b| natural_cmp(&a.1, &b.1));
        g
    };
    let mut clicked = None;
    let columns = [
        Column::auto(),
        Column::auto(),
        Column::auto(),
        Column::auto().number(),
        Column::auto().number(),
        Column::auto().number(),
        Column::auto().number(),
        Column::auto(),
    ];
    let mut sort = None;
    let mut toggled = None;
    let error_ink = ui.tokens().color.error.text;
    widgets::table("nav-paths")
        .columns(columns)
        .show(ui, |table| {
            table.header(|h| {
                for (column, title) in [
                    (PathColumn::Mark, tr!("nav-column-mark")),
                    (PathColumn::Name, tr!("nav-column-path")),
                    (PathColumn::Ends, tr!("nav-column-ends")),
                    (PathColumn::Hops, tr!("nav-column-hops")),
                    (PathColumn::Routed, tr!("nav-column-routed")),
                    (PathColumn::Signal, tr!("nav-column-signal")),
                    (PathColumn::Delay, tr!("nav-column-delay")),
                    (PathColumn::Groups, tr!("nav-column-groups")),
                ] {
                    let sorted = (view.sort == column).then_some(Sorted {
                        ascending: view.ascending,
                        rank: None,
                    });
                    if h.sort(title, sorted).clicked() {
                        sort = Some(column);
                    }
                }
            });
            for row in rows {
                let name = row.name();
                let open = view.open.contains(&row.id());
                let selected = is_selected(selection, row);
                let mut badge_clicked = false;
                let mut rename_done = false;
                let response = table.row_with(look.row(selected), |cells| {
                    if let Some(open) = cell::lead(cells, name, path_mark(row), open) {
                        toggled = Some((row.id(), open));
                    }
                    match view.renaming.as_mut().filter(|(p, ..)| *p == row.id()) {
                        Some((_, text, focus)) => {
                            if let Some(done) = cell::rename_field(cells, name, text, focus) {
                                if let Some(new) = done.filter(|n| !n.is_empty() && n != name) {
                                    out.push(Out::Run(
                                        "pcb.signal_path.set".to_owned(),
                                        json!({"path": row.id(), "name": new}),
                                    ));
                                }
                                rename_done = true;
                            }
                        }
                        None => {
                            cells.text(name);
                        }
                    }
                    ends_cell(cells, row, error_ink);
                    let hops = row.hops.len().to_string();
                    let label = tr!("nav-path-hops", path = name, count = hops.as_str());
                    super::readout(cells, &hops, &label);
                    figures(cells, row, look.units);
                    badge_clicked = cell::badges(cells, name, &row.report.groups, out);
                });
                super::name_row(&response, selected, &tr!("nav-path", path = name));
                if view.scroll_to == Some(row.id()) {
                    response.scroll_to_me(Some(Align::Center));
                    view.scroll_to = None;
                }
                if response.clicked() && !badge_clicked {
                    clicked = Some(Target::Nets(chain_nets(row)));
                }
                if rename_done {
                    view.renaming = None;
                }
                if context_menu(&response, row, &groups, out) {
                    view.renaming = Some((row.id(), name.to_owned(), true));
                }
                if open {
                    if let Some(target) = chain(table, pcb, row, selection, look) {
                        clicked = Some(target);
                    }
                    let layout = super::tuning::Cells {
                        kind: true,
                        before: 1,
                        after: 3,
                    };
                    let rows = patterns.of(&row.tuning);
                    let picked = super::tuning::rows(
                        table, &rows, name, layout, selection, look, tuning, out,
                    );
                    if picked.is_some() {
                        clicked = picked;
                    }
                }
            }
        });
    if let Some(column) = sort {
        if view.sort == column {
            view.ascending = !view.ascending;
        } else {
            view.sort = column;
            view.ascending = true;
        }
    }
    if let Some((path, open)) = toggled {
        if open {
            view.open.insert(path);
        } else {
            view.open.remove(&path);
        }
    }
    clicked
}

/// The Ends cell: `U1-6 → U2-1`, in the error colour when an end is gone.
fn ends_cell(cells: &mut widgets::TableRow<'_>, row: &PathRow, ink: egui::Color32) {
    let text = ends_text(row);
    let label = tr!(
        "nav-path-ends",
        path = row.name(),
        start = end_text(&row.start),
        end = end_text(&row.end)
    );
    let response = if row.start.gone || row.end.gone {
        cells.colored(text, ink)
    } else {
        cells.text(text)
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, &label));
}

/// The Routed Length, Signal Length and delay: `≈` before an estimate, a dash where there
/// is none (a broken path, or a Layer with no speed).
fn figures(cells: &mut widgets::TableRow<'_>, row: &PathRow, units: Units) {
    let l = &row.report.lengths;
    let estimate = if l.incomplete { "≈ " } else { "" };
    let dash = || "—".to_owned();
    let routed = l
        .routed_length
        .map_or_else(dash, |n| format_length(n, units));
    let signal = l
        .signal_length
        .map_or_else(dash, |n| format!("{estimate}{}", format_length(n, units)));
    let time = l
        .delay
        .map_or_else(dash, |fs| format!("{estimate}{}", delay(fs)));
    let path = row.name();
    let label = tr!("nav-path-routed", path = path, value = routed.as_str());
    super::readout(cells, &routed, &label);
    let label = tr!("nav-path-signal", path = path, value = signal.as_str());
    super::readout(cells, &signal, &label);
    let label = tr!("nav-path-delay", path = path, value = time.as_str());
    super::readout(cells, &time, &label);
}

/// The chain rows under an expanded path: a gone start, then each stretch's Net and the
/// series Component after it, then a gone end. Returns what was clicked.
fn chain(
    table: &mut widgets::TableBody<'_>,
    pcb: &PcbDocument,
    row: &PathRow,
    selection: &Selection,
    look: Look,
) -> Option<Target> {
    let path = row.name();
    let stored = pcb.signal_path(row.id());
    let reason = |b: &reda_engine::pcb::signal_path::Break| {
        stored.map_or_else(String::new, |p| b.describe(pcb, p))
    };
    let mut clicked = None;
    let end_gone = |which: reda_engine::pcb::signal_path::Which| {
        row.breaks.iter().find(|b| {
            matches!(
                b,
                reda_engine::pcb::signal_path::Break::EndPadGone { end }
                    | reda_engine::pcb::signal_path::Break::EndViaGone { end } if *end == which
            )
        })
    };
    let gone_row = |table: &mut widgets::TableBody<'_>, which, title: String| {
        if let Some(b) = end_gone(which) {
            let why = reason(b);
            let response = table.row_with(look.row(false), |cells| {
                cells.ui(|ui| cell::status_mark(ui, Some((Status::Error, why.clone()))));
                cells.ui(|ui| {
                    ui.add_space(widgets::TREE_INDENT);
                    ui.label(title.as_str());
                });
                for _ in 0..6 {
                    cells.empty();
                }
            });
            let label = tr!("nav-path-end-row", end = title.as_str(), path = path);
            super::name_row(&response, false, &label);
        }
    };
    use reda_engine::pcb::signal_path::Which;
    gone_row(table, Which::Start, tr!("properties-signal-path-start"));
    for (i, stretch) in row.nets.iter().enumerate() {
        let net_name = stretch.name.clone().unwrap_or_else(|| "—".to_owned());
        let selected = stretch
            .net
            .is_some_and(|n| selection.nets.contains(&n) && !is_selected(selection, row));
        let unrouted = stretch.joined == Some(false);
        let response = table.row_with(look.row(selected), |cells| {
            let mark = unrouted.then(|| {
                (
                    Status::Warning,
                    tr!("nav-path-unrouted", net = net_name.as_str()),
                )
            });
            cells.ui(|ui| cell::status_mark(ui, mark));
            cells.ui(|ui| {
                ui.add_space(widgets::TREE_INDENT);
                ui.label(net_name.as_str());
            });
            cells.muted(tr!("nav-path-net"));
            for _ in 0..5 {
                cells.empty();
            }
        });
        let label = tr!("nav-pair-net", net = net_name.as_str(), pair = path);
        super::name_row(&response, selected, &label);
        if response.clicked()
            && let Some(net) = stretch.net
        {
            clicked = Some(Target::Net(net));
        }
        let Some(hop) = row.hops.get(i) else {
            continue;
        };
        let designator = hop
            .designator
            .clone()
            .unwrap_or_else(|| tr!("properties-signal-path-gone-component"));
        let selected = selection.objects.contains(&hop.component);
        let response = table.row_with(look.row(selected), |cells| {
            let mark = hop.broken.then(|| {
                let why = row
                    .breaks
                    .iter()
                    .filter(|b| {
                        use reda_engine::pcb::signal_path::Break::*;
                        matches!(b, HopComponentGone { hop } | HopOneNet { hop } | HopPadGone { hop, .. } if *hop == i)
                    })
                    .map(reason)
                    .collect::<Vec<_>>()
                    .join("; ");
                (Status::Error, why)
            });
            cells.ui(|ui| cell::status_mark(ui, mark));
            cells.ui(|ui| {
                ui.add_space(widgets::TREE_INDENT);
                ui.label(tr!(
                    "signal-path-add-hop",
                    component = designator.as_str(),
                    from = hop.from.as_str(),
                    to = hop.to.as_str()
                ));
            });
            cells.muted(tr!("nav-path-component"));
            for _ in 0..5 {
                cells.empty();
            }
        });
        let label = tr!("nav-path-hop", component = designator.as_str(), path = path);
        super::name_row(&response, selected, &label);
        if response.clicked() && hop.designator.is_some() {
            clicked = Some(Target::Object(hop.component));
        }
    }
    gone_row(table, Which::End, tr!("properties-signal-path-end"));
    clicked
}

/// Add from the two selected ends and Make Signal Paths…, above the table.
pub(super) fn toolbar(ui: &mut Ui, out: &mut Vec<Out>) {
    ui.horizontal_wrapped(|ui| {
        let add = ui
            .add(widgets::button(tr!("nav-paths-add")))
            .tooltip(tr!("nav-paths-add-hint"));
        if add.clicked() {
            out.push(Out::Call(
                crate::pcb::signal_path_add::COMMAND.to_owned(),
                json!({}),
            ));
        }
        if ui.add(widgets::button(tr!("nav-paths-make"))).clicked() {
            out.push(Out::Call(MAKE_PATHS.to_owned(), json!({})));
        }
    });
}

/// The row's context menu: rename, change ends or hops, remove, and Add to Matched
/// Group. Returns whether Rename… was picked, which turns the row's name into a field.
fn context_menu(
    response: &egui::Response,
    row: &PathRow,
    groups: &[(Uuid, String)],
    out: &mut Vec<Out>,
) -> bool {
    let path = row.id();
    let mut renamed = false;
    widgets::row_context_menu(response, |ui| {
        if ui.add(widgets::menu_item(tr!("nav-pair-rename"))).clicked() {
            renamed = true;
        }
        if ui
            .add(widgets::menu_item(tr!("nav-path-change-ends")))
            .clicked()
        {
            out.push(Out::Call(
                crate::pcb::path_ends::COMMAND.to_owned(),
                json!({ "path": path }),
            ));
        }
        if ui
            .add(widgets::menu_item(tr!("properties-signal-path-remove")))
            .clicked()
        {
            out.push(Out::Run(
                "pcb.signal_path.remove".to_owned(),
                json!({"paths": [path]}),
            ));
        }
        widgets::menu_separator(ui);
        let member = Member {
            kind: MemberKind::SignalPath,
            id: path,
        };
        let member_of: BTreeSet<Uuid> = row.report.groups.iter().map(|g| g.group).collect();
        let free: Vec<&(Uuid, String)> = groups
            .iter()
            .filter(|(g, _)| !member_of.contains(g))
            .collect();
        if free.is_empty() {
            ui.add(
                widgets::menu_item(tr!("nav-pair-add-to-group"))
                    .refused(Some(tr!("nav-path-no-group"))),
            );
        } else {
            widgets::menu_button(tr!("nav-pair-add-to-group")).show(ui, |ui| {
                for (group, name) in free {
                    if ui.add(widgets::menu_item(name.as_str())).clicked() {
                        out.push(Out::Run(
                            "pcb.matched_group.add_members".to_owned(),
                            json!({"group": group, "members": [member]}),
                        ));
                    }
                }
            });
        }
    });
    renamed
}

/// Show in navigator, on the path's Properties card: Signal Paths mode at the path's row.
pub fn show_in_navigator(state: &mut View, path: Uuid) {
    state.show = Some(path);
}
