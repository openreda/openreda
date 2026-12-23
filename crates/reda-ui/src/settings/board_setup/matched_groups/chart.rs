//! What a Matched Group card shows, worked out from the board: the group's settings, its
//! `length` record, and a row per member with the figures `pcb.length.report` gives and
//! how the member came out of the matching ([`match_group`]).
//!
//! Figures on the chart are in the group's unit: mm for a group in length, ps for one in
//! time. The chart's shared window band is the window of a member with no offset; a
//! member with an offset is placed at its figure less its offset, so it is judged against
//! that one band, and the offset's part of its bar runs on to the figure itself.

use std::sync::Arc;

use reda_engine::model::geom::LengthOrTime;
use reda_engine::model::{
    MatchedGroup, Member, MemberKind, PcbDocument, Project, RuleKind, RuleScope, Uuid,
};
use reda_engine::pcb::Copper;
use reda_engine::pcb::length::rules::{MatchResult, amount, match_group};
use reda_engine::pcb::length::{MemberLengths, Meter, Unmeasured};

use crate::tr;

/// Every Matched Group's card, in the board's order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Charts(pub Vec<GroupChart>);

/// The cards of `project`'s board, built once per change of the PCB Document.
pub fn charts(project: &Project) -> Arc<Charts> {
    let Some(pcb) = project.pcb() else {
        return Arc::default();
    };
    project.derived(pcb.uuid, || {
        let copper = Copper::of(project);
        Charts(match copper.as_deref() {
            Some(copper) => {
                let meter = Meter::new(pcb, copper);
                (pcb.matched_groups())
                    .map(|g| GroupChart::of(pcb, g, |m| meter.member(m)))
                    .collect()
            }
            None => Vec::new(),
        })
    })
}

/// The group's own `length` record: the limits it sets on every member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub rule: Uuid,
    pub enabled: bool,
    pub min: Option<LengthOrTime>,
    pub max: Option<LengthOrTime>,
}

/// One Matched Group's card.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupChart {
    pub uuid: Uuid,
    pub name: String,
    pub enabled: bool,
    pub tolerance: LengthOrTime,
    /// Whether the group is matched in delay.
    pub time: bool,
    /// The member every other is matched against, when one is set.
    pub target: Option<Member>,
    pub record: Option<Record>,
    /// The reference's figure in the group's unit; `None` when no member can be it.
    pub reference: Option<f64>,
    pub rows: Vec<ChartRow>,
}

/// How a row reads: in the pass colour, the error colour, muted, or plain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Pass,
    Fail,
    Muted,
}

/// One member's row.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartRow {
    pub member: Member,
    pub name: String,
    /// Its Signal Length or delay, in the group's unit; `None` where it has none.
    pub figure: Option<f64>,
    /// Its offset in the group's unit, 0 when none is set.
    pub offset: f64,
    pub result: MatchResult,
    /// Inside the window: how far from its nearer end; outside it: how far outside.
    pub margin: f64,
    /// Routed Length and Signal Length in mm, delay in ps.
    pub routed: Option<f64>,
    pub signal: Option<f64>,
    pub delay: Option<f64>,
    /// Some stretch is unrouted: the figures are estimates.
    pub incomplete: bool,
    /// A Net with no Signal Length: it gets a dash and a Make Signal Path… link.
    pub no_signal_length: bool,
}

/// How many members are outside the window, incomplete and not measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub outside: usize,
    pub incomplete: usize,
    pub unmeasured: usize,
}

impl GroupChart {
    /// The card of `group`, given each member's figures.
    pub fn of(
        pcb: &PcbDocument,
        group: &MatchedGroup,
        mut measure: impl FnMut(Member) -> Option<MemberLengths>,
    ) -> GroupChart {
        let mut lengths = std::collections::BTreeMap::new();
        let matched = match_group(group, |m| {
            let l = measure(m);
            lengths.insert(m, l.clone());
            l
        });
        let time = matched.time;
        let scale = if time { 1e3 } else { 1e6 };
        let rows = (matched.rows.iter())
            .map(|row| {
                let l = lengths.get(&row.member).cloned().flatten();
                let margin = match (row.result, row.figure, row.window) {
                    (MatchResult::Inside, Some(f), Some([lo, hi])) => (f - lo).min(hi - f),
                    _ => row.outside,
                };
                let mm = |n: Option<reda_engine::model::geom::Nm>| n.map(|n| n.0 as f64 / 1e6);
                ChartRow {
                    member: row.member,
                    name: member_name(pcb, row.member),
                    figure: row.figure.map(|f| f as f64 / scale),
                    offset: row.offset as f64 / scale,
                    result: row.result,
                    margin: margin as f64 / scale,
                    routed: l.as_ref().and_then(|l| mm(l.routed_length)),
                    signal: l.as_ref().and_then(|l| mm(l.signal_length)),
                    delay: l.as_ref().and_then(|l| l.delay.map(|d| d as f64 / 1e3)),
                    incomplete: l.as_ref().is_some_and(|l| l.incomplete),
                    no_signal_length: row.member.kind == MemberKind::Net
                        && l.as_ref().is_some_and(|l| {
                            l.signal_length.is_none() && l.unmeasured != Some(Unmeasured::Broken)
                        }),
                }
            })
            .collect();
        let record = pcb
            .scoped_rule(RuleKind::Length, &RuleScope::group(group.uuid))
            .map(|r| {
                let limits = r.values.limits.as_deref();
                Record {
                    rule: r.uuid,
                    enabled: r.enabled,
                    min: limits.and_then(|l| l.min),
                    max: limits.and_then(|l| l.max),
                }
            });
        GroupChart {
            uuid: group.uuid,
            name: group.name.clone(),
            enabled: group.enabled,
            tolerance: group.tolerance,
            time,
            target: group.target,
            record,
            reference: matched.reference_figure.map(|r| r as f64 / scale),
            rows,
        }
    }

    /// The group's unit: `mm` or `ps`.
    pub fn unit(&self) -> &'static str {
        if self.time { "ps" } else { "mm" }
    }

    /// The places a figure in the group's unit is shown to: 2 for mm, 1 for ps.
    pub fn decimals(&self) -> usize {
        if self.time { 1 } else { 2 }
    }

    /// The shared window band: the window of a member with no offset.
    pub fn window(&self) -> Option<(f64, f64)> {
        let r = self.reference?;
        let tolerance = amount(self.tolerance) as f64 / if self.time { 1e3 } else { 1e6 };
        Some(match self.target {
            Some(_) => (r - tolerance, r + tolerance),
            None => (r - tolerance, r),
        })
    }

    /// The group's `length` limits in its own unit, as lines on the chart: min, max.
    pub fn limits(&self) -> (Option<f64>, Option<f64>) {
        let Some(record) = self.record.as_ref().filter(|r| r.enabled) else {
            return (None, None);
        };
        let scale = if self.time { 1e3 } else { 1e6 };
        let of = |v: Option<LengthOrTime>| {
            v.filter(|v| v.is_time() == self.time)
                .map(|v| amount(v) as f64 / scale)
        };
        (of(record.min), of(record.max))
    }

    /// How many members are outside the window, incomplete and not measured (no figure,
    /// or a broken Signal Path). A disabled group counts none.
    pub fn counts(&self) -> Counts {
        let count = |f: fn(MatchResult) -> bool| self.rows.iter().filter(|r| f(r.result)).count();
        Counts {
            outside: count(|r| matches!(r, MatchResult::Short | MatchResult::Long)),
            incomplete: count(|r| r == MatchResult::Incomplete),
            unmeasured: if self.enabled {
                count(|r| matches!(r, MatchResult::Unmeasured | MatchResult::Skipped))
            } else {
                0
            },
        }
    }

    /// The range the chart's axis spans: every figure, the band and the limits of the
    /// group's `length` record, with a little air either side; `None` when there is
    /// nothing to draw.
    pub fn span(&self) -> Option<(f64, f64)> {
        let (min, max) = self.limits();
        let window = self.window();
        let values = (self.rows.iter())
            .filter_map(|r| r.figure.map(|f| [f, f - r.offset]))
            .flatten()
            .chain(window.map(|w| [w.0, w.1]).into_iter().flatten())
            .chain(min)
            .chain(max);
        let (lo, hi) = values.fold(None, |acc: Option<(f64, f64)>, v| match acc {
            None => Some((v, v)),
            Some((lo, hi)) => Some((lo.min(v), hi.max(v))),
        })?;
        let air = ((hi - lo) * 0.06).max(if self.time { 0.5 } else { 0.05 });
        Some((lo - air, hi + air))
    }

    /// The `length` record in words: "Length min 6.5 mm · max 45 mm".
    pub fn record_text(&self) -> Option<String> {
        let record = self.record.as_ref()?;
        let part = |v: Option<LengthOrTime>, word: &str| {
            v.map(|v| {
                tr!(
                    "matched-groups-record-bound",
                    bound = word,
                    value = spaced(v)
                )
            })
        };
        let parts: Vec<String> = [
            part(record.min, &tr!("matched-groups-min")),
            part(record.max, &tr!("matched-groups-max")),
        ]
        .into_iter()
        .flatten()
        .collect();
        Some(tr!("matched-groups-record", limits = parts.join(" · ")))
    }

    /// The target as the dropdown shows it: "Longest member" or "Target · DDR_CK".
    pub fn target_text(&self) -> String {
        match self
            .target
            .and_then(|t| self.rows.iter().find(|r| r.member == t))
        {
            Some(row) => tr!("matched-groups-target-of", name = row.name.as_str()),
            None => tr!("matched-groups-longest"),
        }
    }
}

impl ChartRow {
    /// Where the member is judged on the chart: its figure less its offset.
    pub fn judged(&self) -> Option<f64> {
        self.figure.map(|f| f - self.offset)
    }

    /// The result in words, as the column beside the chart gives it.
    pub fn result_text(&self, decimals: usize) -> String {
        let n = |v: f64| format!("{v:.decimals$}");
        match self.result {
            MatchResult::Inside => tr!("matched-groups-inside", margin = n(self.margin)),
            MatchResult::Short => tr!("matched-groups-short", margin = n(self.margin)),
            MatchResult::Long => tr!("matched-groups-long", margin = n(self.margin)),
            MatchResult::Reference => tr!("matched-groups-reference"),
            MatchResult::Incomplete => tr!("matched-groups-incomplete"),
            MatchResult::Unmeasured => tr!("matched-groups-not-measured"),
            MatchResult::Skipped => tr!("matched-groups-skipped"),
        }
    }

    /// The row's colour: pass inside the window, error outside it, muted where the
    /// member is not judged.
    pub fn tone(&self) -> Tone {
        match self.result {
            MatchResult::Inside => Tone::Pass,
            MatchResult::Short | MatchResult::Long => Tone::Fail,
            MatchResult::Reference => Tone::Plain,
            MatchResult::Incomplete | MatchResult::Unmeasured | MatchResult::Skipped => Tone::Muted,
        }
    }
}

/// A value as typed, with a space before its unit: "0.5 mm", "15 ps".
pub fn spaced(value: LengthOrTime) -> String {
    let text = value.to_string();
    match text.find(|c: char| c.is_alphabetic()) {
        Some(i) => format!("{} {}", &text[..i], &text[i..]),
        None => text,
    }
}

/// A member's name: the Net's, the pair's or the path's.
pub fn member_name(pcb: &PcbDocument, member: Member) -> String {
    let name = match member.kind {
        MemberKind::Net => pcb.net(member.id).map(|n| n.name.clone()),
        MemberKind::DiffPair => pcb.diff_pair(member.id).map(|p| p.name.clone()),
        MemberKind::SignalPath => pcb.signal_path(member.id).map(|p| p.name.clone()),
    };
    name.unwrap_or_default()
}
