//! The Board navigator's Pairs mode: one
//! row per Differential Pair in the layout of the Nets mode, a table whose rows expand to
//! the pair's two Nets, positive first.
//!
//! The figures are [`reda_engine::pcb::diff_pair::list`]'s, the same rows
//! `pcb.diff_pair.list` returns, built from the committed board once per change of it
//! ([`listing`]): they follow every committed Command and stay still during a drag or a
//! route in flight, which only preview copper. The list adds no Command of its own: its
//! toolbar and each row's context menu run the pair Commands, and a Matched Group badge
//! opens Board Setup ▸ Matched Groups at that group.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::sync::Arc;

use egui::{Align, Role, Ui, WidgetInfo};
use reda_engine::model::{Member, MemberKind, PairOrigin, Project, Uuid};
use reda_engine::pcb::diff_pair::list::{PairMark, PairRow};
use reda_engine::pcb::length::Meter;
use reda_engine::pcb::{Copper, natural_cmp};
use reda_engine::preferences::Units;
use serde_json::json;

use super::cells::{self as cell, amount, figure};
use super::rows::{Target, matches};
use super::{Look, Out};
use crate::pcb::view::format_length;
use crate::selection::Selection;
use crate::settings::board_setup::matched_groups::chart::spaced;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Column, Sorted, Status, Tooltip as _};

/// The Command the empty mode's button and the toolbar open.
pub const CREATE_FROM_NAMES: &str = crate::pcb::pair_names::COMMAND;

/// Every pair's row, built once per change of the board.
#[derive(Default)]
pub struct Listing(pub Vec<PairRow>);

/// `project`'s pairs, as `pcb.diff_pair.list` gives them, from the committed board.
pub fn listing(project: &Project) -> Arc<Listing> {
    let Some(pcb) = project.pcb() else {
        return Arc::default();
    };
    project.derived(pcb.uuid, || {
        let Some(copper) = Copper::of(project) else {
            return Listing::default();
        };
        let meter = Meter::new(pcb, &copper);
        Listing(reda_engine::pcb::diff_pair::list::pairs(pcb, &meter))
    })
}

/// What a column sorts by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PairColumn {
    Mark,
    #[default]
    Name,
    Origin,
    Nets,
    Routed,
    Skew,
    Uncoupled,
    Groups,
}

/// What this viewer set in Pairs mode.
#[derive(Clone, Debug)]
pub struct View {
    pub sort: PairColumn,
    pub ascending: bool,
    /// Problems only: keep the rows marked failing or incomplete.
    pub problems_only: bool,
    /// The pairs whose rows are expanded.
    pub open: BTreeSet<Uuid>,
    /// The pair selected on the canvas when last drawn, so a new one scrolls into view.
    pub selected: Option<Uuid>,
    /// The row to scroll to.
    pub scroll_to: Option<Uuid>,
    /// Show in navigator: the row to show, clearing a search that hides it.
    pub show: Option<Uuid>,
    /// The pair being renamed in its row, with the name typed so far; the field takes the
    /// keyboard while `true`.
    pub renaming: Option<(Uuid, String, bool)>,
}

impl Default for View {
    fn default() -> View {
        View {
            sort: PairColumn::Name,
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

/// Whether `row` matches the search box: by the pair's name or either Net's.
pub fn found(row: &PairRow, search: &str) -> bool {
    matches(row.name(), search)
        || matches(&row.positive.name, search)
        || matches(&row.negative.name, search)
}

fn origin_text(origin: PairOrigin) -> String {
    match origin {
        PairOrigin::Schematic => tr!("properties-diff-pair-origin-schematic"),
        PairOrigin::Board => tr!("properties-diff-pair-origin-board"),
    }
}

/// The rows to show, in the order `view` sorts them: by `view.sort`, then by name.
pub fn shown<'a>(rows: &'a [PairRow], search: &str, view: &View) -> Vec<&'a PairRow> {
    let mut out: Vec<&PairRow> = rows
        .iter()
        .filter(|r| found(r, search))
        .filter(|r| !view.problems_only || r.mark.is_problem())
        .collect();
    let by_name =
        |a: &PairRow, b: &PairRow| natural_cmp(a.name(), b.name()).then(a.id().cmp(&b.id()));
    let key = |a: &PairRow, b: &PairRow| -> Ordering {
        match view.sort {
            PairColumn::Mark => a.mark.cmp(&b.mark),
            PairColumn::Name => Ordering::Equal,
            PairColumn::Origin => origin_text(a.origin).cmp(&origin_text(b.origin)),
            PairColumn::Nets => natural_cmp(&a.positive.name, &b.positive.name),
            PairColumn::Routed => a
                .report
                .lengths
                .routed_length
                .cmp(&b.report.lengths.routed_length),
            PairColumn::Skew => {
                let s = |r: &PairRow| r.skew.value.as_ref().map(amount);
                s(a).cmp(&s(b))
            }
            PairColumn::Uncoupled => a.uncoupled.value.cmp(&b.uncoupled.value),
            PairColumn::Groups => {
                cell::groups_key(&a.report.groups).cmp(&cell::groups_key(&b.report.groups))
            }
        }
    };
    out.sort_by(|a, b| {
        let first = if view.ascending { key(a, b) } else { key(b, a) };
        let named = if view.ascending || view.sort != PairColumn::Name {
            by_name(a, b)
        } else {
            by_name(b, a)
        };
        first.then(named)
    });
    out
}

/// The pair the selection holds: the pair itself, or both its Nets.
fn selected_pair(shell: &crate::shell::Shell, rows: &[PairRow]) -> Option<Uuid> {
    let selection = shell.selection();
    rows.iter()
        .find(|r| is_selected(selection, r))
        .map(|r| r.id())
}

fn is_selected(selection: &Selection, row: &PairRow) -> bool {
    selection.objects.contains(&row.id())
        || (selection.nets.contains(&row.positive.id) && selection.nets.contains(&row.negative.id))
}

/// What the mode draws from: this viewer's settings and the Tuning Patterns, listed
/// under each pair.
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
            ui.weak(tr!("nav-pairs-none"));
            if ui
                .add(widgets::button(tr!("nav-pairs-create-from-names")))
                .clicked()
            {
                out.push(Out::Call(CREATE_FROM_NAMES.to_owned(), json!({})));
            }
        });
        return None;
    }
    // From the canvas to the list: a newly selected pair scrolls into view; the mode
    // never switches by itself.
    let now = selected_pair(shell, all);
    if now != view.selected {
        view.selected = now;
        if now.is_some() {
            view.scroll_to = now;
        }
    }
    if let Some(pair) = view.show.take() {
        if all.iter().any(|r| r.id() == pair)
            && !shown(all, search, view).iter().any(|r| r.id() == pair)
        {
            search.clear();
            view.problems_only = false;
        }
        view.scroll_to = Some(pair);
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
        Column::auto(),
        Column::auto().number(),
        Column::auto().number(),
        Column::auto().number(),
        Column::auto(),
    ];
    let mut sort = None;
    let mut toggled = None;
    let error_ink = ui.tokens().color.error.text;
    widgets::table("nav-pairs")
        .columns(columns)
        .show(ui, |table| {
            table.header(|h| {
                for (column, title) in [
                    (PairColumn::Mark, tr!("nav-column-mark")),
                    (PairColumn::Name, tr!("nav-column-pair")),
                    (PairColumn::Origin, tr!("nav-column-origin")),
                    (PairColumn::Nets, tr!("nav-column-nets")),
                    (PairColumn::Routed, tr!("nav-column-routed")),
                    (PairColumn::Skew, tr!("nav-column-skew")),
                    (PairColumn::Uncoupled, tr!("nav-column-uncoupled")),
                    (PairColumn::Groups, tr!("nav-column-groups")),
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
                    if let Some(open) = cell::lead(cells, name, pair_mark(row), open) {
                        toggled = Some((row.id(), open));
                    }
                    match view.renaming.as_mut().filter(|(p, ..)| *p == row.id()) {
                        Some((_, text, focus)) => {
                            if let Some(done) = cell::rename_field(cells, name, text, focus) {
                                if let Some(new) = done.filter(|n| !n.is_empty() && n != name) {
                                    out.push(Out::Run(
                                        "pcb.diff_pair.set".to_owned(),
                                        json!({"pair": row.id(), "name": new}),
                                    ));
                                }
                                rename_done = true;
                            }
                        }
                        None => {
                            cells.text(name);
                        }
                    }
                    let origin = origin_text(row.origin);
                    let label = tr!("nav-pair-origin", pair = name, origin = origin.as_str());
                    super::readout(cells, &origin, &label);
                    let nets = format!("{} / {}", row.positive.name, row.negative.name);
                    let label = tr!(
                        "nav-pair-nets",
                        pair = name,
                        positive = row.positive.name.as_str(),
                        negative = row.negative.name.as_str()
                    );
                    super::readout(cells, &nets, &label);
                    let routed = |l: &reda_engine::pcb::length::MemberLengths| {
                        l.routed_length
                            .map_or_else(|| "—".to_owned(), |n| format_length(n, look.units))
                    };
                    let (p, n) = (routed(&row.positive), routed(&row.negative));
                    let label = tr!(
                        "nav-pair-routed",
                        pair = name,
                        positive = row.positive.name.as_str(),
                        positive_length = p.as_str(),
                        negative = row.negative.name.as_str(),
                        negative_length = n.as_str()
                    );
                    super::readout(cells, &format!("{p} / {n}"), &label);
                    skew_cell(cells, row, look.units, error_ink);
                    uncoupled_cell(cells, row, look.units, error_ink);
                    badge_clicked = cell::badges(cells, name, &row.report.groups, out);
                });
                super::name_row(&response, selected, &tr!("nav-pair", pair = name));
                if view.scroll_to == Some(row.id()) {
                    response.scroll_to_me(Some(Align::Center));
                    view.scroll_to = None;
                }
                if response.clicked() && !badge_clicked {
                    clicked = Some(Target::Nets(vec![row.positive.id, row.negative.id]));
                }
                if rename_done {
                    view.renaming = None;
                }
                if context_menu(&response, row, &groups, out) {
                    view.renaming = Some((row.id(), name.to_owned(), true));
                }
                if open {
                    for (net, polarity) in [
                        (&row.positive, tr!("properties-diff-pair-positive")),
                        (&row.negative, tr!("properties-diff-pair-negative")),
                    ] {
                        let selected = selection.nets.contains(&net.id)
                            && !selection.nets.contains(&other(row, net.id));
                        let response = table.row_with(look.row(selected), |cells| {
                            cells.empty();
                            cells.ui(|ui| {
                                ui.add_space(widgets::TREE_INDENT);
                                ui.label(net.name.as_str());
                            });
                            cells.muted(polarity.as_str());
                            cells.empty();
                            let length = net
                                .routed_length
                                .map_or_else(|| "—".to_owned(), |n| format_length(n, look.units));
                            let label = tr!(
                                "nav-length",
                                net = net.name.as_str(),
                                length = length.as_str()
                            );
                            super::readout(cells, &length, &label);
                            cells.empty();
                            cells.empty();
                            cells.empty();
                        });
                        let label = tr!("nav-pair-net", net = net.name.as_str(), pair = name);
                        super::name_row(&response, selected, &label);
                        if response.clicked() {
                            clicked = Some(Target::Net(net.id));
                        }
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
    if let Some((pair, open)) = toggled {
        if open {
            view.open.insert(pair);
        } else {
            view.open.remove(&pair);
        }
    }
    clicked
}

/// The pair's other Net.
fn other(row: &PairRow, net: Uuid) -> Uuid {
    if row.positive.id == net {
        row.negative.id
    } else {
        row.positive.id
    }
}

/// Add and Create from Net names…, above the table.
pub(super) fn toolbar(ui: &mut Ui, out: &mut Vec<Out>) {
    ui.horizontal_wrapped(|ui| {
        let add = ui
            .add(widgets::button(tr!("nav-pairs-add")))
            .tooltip(tr!("nav-pairs-add-hint"));
        if add.clicked() {
            out.push(Out::Call("pcb.diff_pair.add".to_owned(), json!({})));
        }
        if ui
            .add(widgets::button(tr!("nav-pairs-from-names")))
            .clicked()
        {
            out.push(Out::Call(CREATE_FROM_NAMES.to_owned(), json!({})));
        }
    });
}

/// The row's mark and its label.
fn pair_mark(row: &PairRow) -> Option<(Status, String)> {
    let pair = row.name();
    match row.mark {
        PairMark::Failing => Some((Status::Error, tr!("nav-pair-failing", pair = pair))),
        PairMark::Incomplete => Some((Status::Warning, tr!("nav-pair-incomplete", pair = pair))),
        PairMark::None => None,
    }
}

/// A figure against its limit: "2 mm / 1 mm", in the error colour when over it.
fn against(
    cells: &mut widgets::TableRow<'_>,
    value: Option<String>,
    limit: Option<String>,
    over: Option<egui::Color32>,
    label: &str,
) {
    let value = value.unwrap_or_else(|| "—".to_owned());
    let text = match &limit {
        Some(limit) => format!("{value} / {limit}"),
        None => value,
    };
    let response = if let Some(ink) = over {
        cells.colored(text, ink)
    } else {
        cells.text(text)
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Group, true, label));
}

fn skew_cell(cells: &mut widgets::TableRow<'_>, row: &PairRow, units: Units, ink: egui::Color32) {
    let value = row.skew.value.as_ref().map(|m| figure(m, units));
    let limit = row.skew.max.as_ref().map(|m| spaced(m.value));
    let over = (row.mark == PairMark::Failing
        && row
            .skew
            .max
            .as_ref()
            .and_then(|m| m.margin)
            .is_some_and(|m| amount(&m) < 0))
    .then_some(ink);
    let label = limit_label(
        tr!("nav-pair-skew", pair = row.name()),
        value.as_deref(),
        limit.as_deref(),
    );
    against(cells, value, limit, over, &label);
}

fn uncoupled_cell(
    cells: &mut widgets::TableRow<'_>,
    row: &PairRow,
    units: Units,
    ink: egui::Color32,
) {
    let value = Some(format_length(row.uncoupled.value, units));
    let limit = row
        .uncoupled
        .max
        .as_ref()
        .map(|m| format_length(m.value, units));
    let over = row
        .uncoupled
        .max
        .as_ref()
        .is_some_and(|m| m.margin.0 < 0)
        .then_some(ink);
    let label = limit_label(
        tr!("nav-pair-uncoupled", pair = row.name()),
        value.as_deref(),
        limit.as_deref(),
    );
    against(cells, value, limit, over, &label);
}

/// "Skew of CLK: 2 mm, limit 1 mm".
fn limit_label(what: String, value: Option<&str>, limit: Option<&str>) -> String {
    let value = value.map_or_else(|| tr!("nav-pair-no-figure"), str::to_owned);
    match limit {
        Some(limit) => tr!(
            "nav-pair-against",
            what = what.as_str(),
            value = value.as_str(),
            limit = limit
        ),
        None => format!("{what}: {value}"),
    }
}

/// The row's context menu: rename, swap polarity and remove (disabled on a schematic
/// pair, saying why), Retrace, and Add to Matched Group. Returns whether Rename… was picked,
/// which turns the row's name into a field.
fn context_menu(
    response: &egui::Response,
    row: &PairRow,
    groups: &[(Uuid, String)],
    out: &mut Vec<Out>,
) -> bool {
    let pair = row.id();
    let own = row.origin == PairOrigin::Board;
    let mut renamed = false;
    widgets::row_context_menu(response, |ui| {
        let rename = ui.add(
            widgets::menu_item(tr!("nav-pair-rename"))
                .refused((!own).then(|| tr!("nav-pair-why-rename"))),
        );
        if rename.clicked() {
            renamed = true;
        }
        let swap = ui.add(
            widgets::menu_item(tr!("properties-diff-pair-swap"))
                .refused((!own).then(|| tr!("properties-diff-pair-why-swap"))),
        );
        if swap.clicked() {
            out.push(Out::Run(
                "pcb.diff_pair.swap_polarity".to_owned(),
                json!({"pair": pair}),
            ));
        }
        if ui
            .add(widgets::menu_item(tr!("navigator-retrace-pair")))
            .clicked()
        {
            out.push(Out::Run(
                "pcb.diff_pair.retrace".to_owned(),
                json!({"pairs": [pair]}),
            ));
        }
        let remove = ui.add(
            widgets::menu_item(tr!("properties-diff-pair-remove"))
                .refused((!own).then(|| tr!("properties-diff-pair-why-remove"))),
        );
        if remove.clicked() {
            out.push(Out::Run(
                "pcb.diff_pair.remove".to_owned(),
                json!({"pairs": [pair]}),
            ));
        }
        widgets::menu_separator(ui);
        let member = Member {
            kind: MemberKind::DiffPair,
            id: pair,
        };
        let member_of: BTreeSet<Uuid> = row.report.groups.iter().map(|g| g.group).collect();
        let free: Vec<&(Uuid, String)> = groups
            .iter()
            .filter(|(g, _)| !member_of.contains(g))
            .collect();
        if free.is_empty() {
            ui.add(
                widgets::menu_item(tr!("nav-pair-add-to-group"))
                    .refused(Some(tr!("nav-pair-no-group"))),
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

/// Show in navigator, on the pair's Properties card: Pairs mode at the pair's row.
pub fn show_in_navigator(state: &mut View, pair: Uuid) {
    state.show = Some(pair);
}
