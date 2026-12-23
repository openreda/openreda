//! Board Setup ▸ Matched Groups (prototype
//! `groups-page`, variant C): one card per group, each a chart of its members against the
//! window ([`card`]), with the figures `pcb.length.report` gives ([`chart`]).
//!
//! Unlike the rule pages, nothing here waits for Apply: the chart follows the board, so
//! each edit runs at once as one Command, one undo step.
//!
//! - **The page's actions:** Add Group (`pcb.matched_group.add`, named "Group N" with a
//!   0.5 mm tolerance, renamed in place), Make Signal Paths… (the
//!   `pcb.signal_path.create_between` dialog) and Highlight on Board (the copper of the
//!   members of the group last clicked, else of every group).
//! - **A card's header:** the enable switch, the tolerance and the target
//!   (`pcb.matched_group.set`); its context menu renames the group, edits its `length`
//!   record (`pcb.rules.set` scoped to the group) and removes it.
//! - **A card's chart:** Add members… (`pcb.matched_group.add_members`, one member a
//!   pick); a member row's context menu sets its offset (`pcb.matched_group.set_offset`,
//!   asked in the Command's form), makes it the target, or takes it out of the group
//!   (`pcb.matched_group.remove_members`). A Net with no Signal Length offers Make Signal
//!   Path…, the same dialog for that Net.
//! - **A disabled group** is a collapsed card marked "Not checked"; its chevron opens it.

use std::collections::BTreeMap;

use egui::Ui;
use reda_engine::model::{Member, MemberKind, PcbDocument, Project, Uuid};
use serde_json::{Value, json};

use crate::settings::{Page, PageCx, Problem, Step, layout};
use crate::show_on_board::Shown;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Tooltip as _};

pub mod card;
pub mod chart;

pub use card::{Candidates, CardAction, CardView};
pub use chart::{ChartRow, Charts, GroupChart, charts};

/// The Command the Make Signal Paths… action and links open.
pub const MAKE_PATHS: &str = "pcb.signal_path.create_between";
/// A new group's tolerance.
const NEW_TOLERANCE: &str = "0.5mm";

/// The Matched Groups page.
#[derive(Clone, Debug, Default)]
pub struct MatchedGroupsPage {
    /// Each card's view; a card not here is open while its group is enabled.
    views: BTreeMap<Uuid, CardView>,
    /// Whether each group was enabled when its card was last drawn, so a change of the
    /// switch opens or collapses it.
    enabled: BTreeMap<Uuid, bool>,
    /// The group last clicked: what Highlight on Board shows.
    selected: Option<Uuid>,
    /// The last edit the board refused.
    error: Option<String>,
    /// The group to scroll to when the page is next drawn.
    scroll_to: Option<Uuid>,
}

impl MatchedGroupsPage {
    /// The view of `group`'s card.
    pub fn view(&self, group: Uuid) -> Option<&CardView> {
        self.views.get(&group)
    }

    /// The group last clicked.
    pub fn selected(&self) -> Option<Uuid> {
        self.selected
    }

    /// The last edit the board refused, in words.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Shows `group`: picks it, opens its card and scrolls to it (a group badge in the
    /// Board navigator opens the page so).
    pub fn reveal(&mut self, group: Uuid) {
        self.selected = Some(group);
        self.views
            .entry(group)
            .or_insert(CardView {
                open: true,
                selected: None,
            })
            .open = true;
        self.scroll_to = Some(group);
    }

    fn view_mut(&mut self, chart: &GroupChart) -> &mut CardView {
        let was = self.enabled.insert(chart.uuid, chart.enabled);
        let view = self.views.entry(chart.uuid).or_insert_with(|| CardView {
            open: chart.enabled,
            selected: None,
        });
        if was.is_some_and(|w| w != chart.enabled) {
            view.open = chart.enabled;
        }
        view
    }

    /// Runs one Command, keeping its error for the page to show.
    fn run(&mut self, cx: &mut PageCx<'_>, id: &str, params: Value) {
        match cx.shell.run(id, params) {
            Ok(_) => self.error = None,
            Err(e) => self.error = Some(tr!("error-command", error = e.message)),
        }
    }

    /// Asks the main window for `id`'s dialog or form.
    fn call(cx: &mut PageCx<'_>, id: &str, params: Value) {
        cx.shell.queue_call(id, params);
        cx.shell.raise_main();
    }

    fn act(&mut self, cx: &mut PageCx<'_>, chart: &GroupChart, action: CardAction) {
        let group = chart.uuid;
        match action {
            CardAction::Enable(on) => {
                self.run(
                    cx,
                    "pcb.matched_group.set",
                    json!({"group": group, "enabled": on}),
                );
            }
            CardAction::Tolerance(text) => {
                let text = with_unit(&text, chart.unit());
                self.run(
                    cx,
                    "pcb.matched_group.set",
                    json!({"group": group, "tolerance": text}),
                );
            }
            CardAction::Target(target) => {
                self.run(
                    cx,
                    "pcb.matched_group.set",
                    json!({"group": group, "target": target}),
                );
            }
            CardAction::Open(open) => self.view_mut(chart).open = open,
            CardAction::Select(member) => {
                self.selected = Some(group);
                self.view_mut(chart).selected = Some(member);
            }
            CardAction::AddMember(member) => {
                let params = json!({"group": group, "members": [member]});
                self.run(cx, "pcb.matched_group.add_members", params);
            }
            CardAction::RemoveMember(member) => {
                let params = json!({"group": group, "members": [member]});
                self.run(cx, "pcb.matched_group.remove_members", params);
            }
            CardAction::SetOffset(member) => {
                let params = json!({"group": group, "member": member});
                Self::call(cx, "pcb.matched_group.set_offset", params);
            }
            CardAction::MakePaths => Self::call(cx, MAKE_PATHS, json!({})),
            CardAction::MakePath(net) => Self::call(cx, MAKE_PATHS, json!({"nets": [net]})),
            CardAction::Rename(name) => {
                self.run(
                    cx,
                    "pcb.matched_group.set",
                    json!({"group": group, "name": name}),
                );
            }
            CardAction::Limits(min, max) => {
                let bound = |text: &str| match text.trim() {
                    "" => Value::Null,
                    t => json!(with_unit(t, chart.unit())),
                };
                let (min, max) = (bound(&min), bound(&max));
                if min.is_null() && max.is_null() && chart.record.is_none() {
                    return;
                }
                let params = json!({"kind": "length", "scope": {"matched_group": group},
                                    "values": {"min": min, "max": max}});
                self.run(cx, "pcb.rules.set", params);
            }
            CardAction::Remove => {
                self.run(cx, "pcb.matched_group.remove", json!({"groups": [group]}));
                if self.selected == Some(group) {
                    self.selected = None;
                }
            }
        }
    }

    /// Highlight on Board: the copper of the members of the group last clicked, else of
    /// every group.
    fn highlight(&mut self, cx: &mut PageCx<'_>) {
        let Some(pcb) = cx.shell.engine().project().and_then(|p| p.pcb()) else {
            return;
        };
        let groups: Vec<_> = (pcb.matched_groups())
            .filter(|g| self.selected.is_none_or(|s| s == g.uuid))
            .collect();
        let mut nets = Vec::new();
        for group in groups {
            for m in &group.members {
                for net in member_nets(pcb, m.member()) {
                    if !nets.contains(&net) {
                        nets.push(net);
                    }
                }
            }
        }
        let shown: Vec<Shown> = nets.into_iter().map(Shown::Net).collect();
        if !shown.is_empty() {
            cx.shell.show_on_board(&shown);
        }
    }
}

/// The Nets a member's copper is on.
pub fn member_nets(pcb: &PcbDocument, member: Member) -> Vec<Uuid> {
    match member.kind {
        MemberKind::Net => vec![member.id],
        MemberKind::DiffPair => pcb
            .diff_pair(member.id)
            .map(|p| vec![p.positive, p.negative])
            .unwrap_or_default(),
        MemberKind::SignalPath => pcb
            .signal_path(member.id)
            .map(|p| {
                let mut nets: Vec<Uuid> = reda_engine::pcb::signal_path::nets(pcb, p)
                    .into_iter()
                    .flatten()
                    .collect();
                nets.dedup();
                nets
            })
            .unwrap_or_default(),
    }
}

/// `text` as the Commands take it: spaces dropped, and `unit` after a bare number.
fn with_unit(text: &str, unit: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if text.ends_with(|c: char| c.is_ascii_digit() || c == '.') {
        format!("{text}{unit}")
    } else {
        text
    }
}

/// The first "Group N" no group has.
fn new_name(project: &Project) -> String {
    let taken = |name: &str| {
        project
            .pcb()
            .is_some_and(|pcb| pcb.matched_group_named(name).is_some())
    };
    (1..)
        .map(|n| tr!("matched-groups-new-name", n = n))
        .find(|name| !taken(name))
        .expect("a free name")
}

/// What Add members… offers: every Net, pair and path on the board, by name.
fn candidates(pcb: &PcbDocument) -> Candidates {
    let sorted = |mut list: Vec<(Member, String)>| {
        list.sort_by(|a, b| reda_engine::schematic::natural_cmp(&a.1, &b.1));
        list
    };
    let member = |kind, id| Member { kind, id };
    Candidates {
        nets: sorted(
            pcb.nets()
                .map(|n| (member(MemberKind::Net, n.uuid), n.name.clone()))
                .collect(),
        ),
        pairs: sorted(
            pcb.diff_pairs()
                .map(|p| (member(MemberKind::DiffPair, p.uuid), p.name.clone()))
                .collect(),
        ),
        paths: sorted(
            pcb.signal_paths()
                .map(|p| (member(MemberKind::SignalPath, p.uuid), p.name.clone()))
                .collect(),
        ),
    }
}

impl Page for MatchedGroupsPage {
    fn title(&self) -> String {
        tr!("board-setup-page-matched-groups")
    }

    fn load(&mut self, project: &Project, _reset: bool) {
        let Some(pcb) = project.pcb() else {
            return;
        };
        self.views.retain(|g, _| pcb.matched_group(*g).is_some());
        self.enabled.retain(|g, _| pcb.matched_group(*g).is_some());
        if self
            .selected
            .is_some_and(|g| pcb.matched_group(g).is_none())
        {
            self.selected = None;
        }
    }

    fn steps(&self) -> Vec<Step> {
        Vec::new()
    }

    fn problems(&self) -> Vec<Problem> {
        Vec::new()
    }

    fn header_actions(&mut self, ui: &mut Ui, cx: &mut PageCx<'_>) {
        let has_groups = cx
            .shell
            .engine()
            .project()
            .and_then(|p| p.pcb())
            .is_some_and(|pcb| pcb.matched_groups().next().is_some());
        let highlight = ui
            .add_enabled(has_groups, widgets::button(tr!("matched-groups-highlight")))
            .tooltip(tr!("matched-groups-highlight-tip"));
        if highlight.clicked() {
            self.highlight(cx);
        }
        if ui
            .add(widgets::button(tr!("matched-groups-make-paths")))
            .clicked()
        {
            Self::call(cx, MAKE_PATHS, json!({}));
        }
        if ui
            .add(widgets::button(tr!("matched-groups-add-group")))
            .clicked()
        {
            let Some(project) = cx.shell.engine().project() else {
                return;
            };
            let name = new_name(project);
            let params = json!({"name": name, "tolerance": NEW_TOLERANCE});
            self.run(cx, "pcb.matched_group.add", params);
        }
    }

    fn show(&mut self, ui: &mut Ui, cx: &mut PageCx<'_>) {
        let t = ui.tokens();
        let Some(project) = cx.shell.engine().project() else {
            return;
        };
        let Some(pcb) = project.pcb() else {
            return;
        };
        let charts = charts(project);
        let candidates = candidates(pcb);
        if let Some(error) = &self.error {
            layout::error(ui, error.clone());
            ui.add_space(t.space.stack);
        }
        if charts.0.is_empty() {
            layout::muted(ui, tr!("matched-groups-none"));
            return;
        }
        let mut asked = Vec::new();
        for chart in &charts.0 {
            let view = self.view_mut(chart).clone();
            let top = ui.cursor().top();
            for action in card::card(ui, chart, &view, &candidates) {
                asked.push((chart.clone(), action));
            }
            if self.scroll_to == Some(chart.uuid) {
                let rect =
                    egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=ui.cursor().top());
                ui.scroll_to_rect(rect, Some(egui::Align::TOP));
                self.scroll_to = None;
            }
            ui.add_space(t.space.gap);
        }
        for (chart, action) in asked {
            self.act(cx, &chart, action);
        }
    }
}
