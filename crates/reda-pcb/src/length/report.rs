//! The rows `pcb.length.report` returns,
//! and the board's length report that `checks.report` writes from them:
//! each Matched Group with its members, then
//! every member under a `length` record that is in no group, then, when asked, every other
//! Net; each pair with its skew.

use std::collections::BTreeSet;

use reda_model::geom::LengthOrTime;
use reda_model::{DiffPair, Measurement, Member, MemberKind, PcbDocument, RuleField, Uuid};
use schemars::JsonSchema;
use serde::Serialize;

use super::rules::{
    Applied, Bound, MatchResult, Source, amount, figure, limits, match_group, tagged,
};
use super::{MemberLengths, Meter};
use crate::Copper;
use crate::rules::pair::pair_value;

/// One `length` limit on a member, with its source and the margin to it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LimitRow {
    pub bound: Bound,
    /// The limit as typed: a length is checked against the Signal Length, a time against
    /// the delay.
    pub value: LengthOrTime,
    pub source: Source,
    /// How far inside the limit the member is, negative outside, tagged `length` (nm)
    /// or `delay` (fs); left out where the member has no figure in that unit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin: Option<Measurement>,
}

/// How a member is matched in one of its Matched Groups.
#[derive(Debug, Serialize, JsonSchema)]
pub struct GroupRow {
    pub group: Uuid,
    pub name: String,
    /// The group's tolerance as typed; its unit is the group's.
    pub tolerance: LengthOrTime,
    /// Whether the group is checked.
    pub enabled: bool,
    /// The member it is matched against; left out when no member can be the reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<Member>,
    /// The member's offset, tagged `length` or `delay`.
    pub offset: Measurement,
    /// The lowest figure that passes; left out with no reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<Measurement>,
    /// The highest figure that passes; left out with no reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<Measurement>,
    /// The figure less `min`, negative below it; left out with no reference or figure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_min: Option<Measurement>,
    /// `max` less the figure, negative above it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_max: Option<Measurement>,
    pub result: MatchResult,
}

/// One member's figures, the limits on it and its groups.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ReportRow {
    #[serde(flatten)]
    pub lengths: MemberLengths,
    /// The `length` limits that apply, a length `min` and `max` then a time `min` and
    /// `max` where set; left out when none does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<LimitRow>,
    /// The Matched Groups it is in, by UUID; left out when it is in none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<GroupRow>,
}

/// `member`'s row: its `lengths`, the limits that apply and its groups.
pub fn row(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    member: Member,
    lengths: MemberLengths,
) -> ReportRow {
    let limits = limits(pcb, member)
        .into_iter()
        .map(|a: Applied| {
            let time = a.value.is_time();
            LimitRow {
                bound: a.bound,
                value: a.value,
                margin: figure(&lengths, time).map(|f| tagged(a.margin(f), time)),
                source: a.source,
            }
        })
        .collect();
    let groups = pcb
        .groups_of(member)
        .map(|group| {
            let matched = match_group(group, |m| meter.member(m));
            let time = matched.time;
            let row = matched
                .rows
                .iter()
                .find(|r| r.member == member)
                .expect("a group's matching has a row per member");
            let window = row.window;
            GroupRow {
                group: group.uuid,
                name: group.name.clone(),
                tolerance: group.tolerance,
                enabled: group.enabled,
                reference: matched.reference,
                offset: tagged(row.offset, time),
                min: window.map(|[lo, _]| tagged(lo, time)),
                max: window.map(|[_, hi]| tagged(hi, time)),
                margin_min: window
                    .zip(row.figure)
                    .map(|([lo, _], f)| tagged(f - lo, time)),
                margin_max: window
                    .zip(row.figure)
                    .map(|([_, hi], f)| tagged(hi - f, time)),
                result: row.result,
            }
        })
        .collect();
    ReportRow {
        lengths,
        limits,
        groups,
    }
}

/// A Matched Group as the board's length report lists it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct GroupListing {
    pub group: Uuid,
    pub name: String,
    /// The tolerance as typed; its unit is the group's.
    pub tolerance: LengthOrTime,
    pub enabled: bool,
    /// The member the others are matched against; left out when the group has none and
    /// matches against its longest member.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Member>,
    /// Its members in the group's order; each has its row in the report's `members`.
    pub members: Vec<Member>,
}

/// A pair's `diff_pair` skew limit, with the record that sets it and the margin to it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SkewLimit {
    /// The limit as typed: a length compares Signal Lengths, a time compares delays.
    pub value: LengthOrTime,
    /// The `diff_pair` record that sets it.
    pub rule: Uuid,
    /// The limit less the skew, negative over it; left out with no skew.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin: Option<Measurement>,
}

/// A pair's skew: how far apart its two Nets' figures are.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Skew {
    /// The difference of the two Nets' Signal Lengths, or of their delays when the limit
    /// is a time, tagged `length` (nm) or `delay` (fs). Left out where either Net has no
    /// figure in that unit, such as a Net with more than two Pads. With an unrouted
    /// stretch it holds the estimate, as the row's figures do.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Measurement>,
    /// The `diff_pair` skew limit; left out where no record sets one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<SkewLimit>,
}

/// One row of the board's length report: what `pcb.length.report` returns for the member,
/// and for a pair its skew.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BoardRow {
    #[serde(flatten)]
    pub row: ReportRow,
    /// A pair's skew; left out for a Net and a Signal Path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skew: Option<Skew>,
}

/// The board's length report.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BoardReport {
    /// Whether every other Net is listed too.
    pub all: bool,
    /// Every Matched Group, by name.
    pub groups: Vec<GroupListing>,
    /// One row per member, each once: the groups' members group by group, then every
    /// Signal Path, pair and Net under a `length` record in no group, then with `all`
    /// every other Net, each by name.
    pub members: Vec<BoardRow>,
}

/// The members the board's length report lists, in its order: the groups' members
/// group by group (groups by name), then every member a `length` limit applies to that is
/// in no group (paths, then pairs, then Nets, each by name), then with `all` every other
/// Net by name.
pub fn board_members(pcb: &PcbDocument, meter: &Meter<'_>, all: bool) -> Vec<Member> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for group in groups_by_name(pcb) {
        for m in &group.members {
            if seen.insert(m.member()) {
                out.push(m.member());
            }
        }
    }
    let every = meter.every_member();
    for m in &every {
        if pcb.groups_of(*m).next().is_none() && !limits(pcb, *m).is_empty() && seen.insert(*m) {
            out.push(*m);
        }
    }
    if all {
        for m in every.iter().filter(|m| m.kind == MemberKind::Net) {
            if seen.insert(*m) {
                out.push(*m);
            }
        }
    }
    out
}

fn groups_by_name(pcb: &PcbDocument) -> Vec<&reda_model::MatchedGroup> {
    let mut groups: Vec<_> = pcb.matched_groups().collect();
    groups.sort_by(|a, b| (&a.name, a.uuid).cmp(&(&b.name, b.uuid)));
    groups
}

/// The board's length report: see [`board_members`] for its rows.
pub fn board(pcb: &PcbDocument, copper: &Copper, all: bool) -> BoardReport {
    let meter = Meter::new(pcb, copper);
    let groups = groups_by_name(pcb)
        .into_iter()
        .map(|g| GroupListing {
            group: g.uuid,
            name: g.name.clone(),
            tolerance: g.tolerance,
            enabled: g.enabled,
            target: g.target,
            members: g.members.iter().map(|m| m.member()).collect(),
        })
        .collect();
    let members = board_members(pcb, &meter, all)
        .into_iter()
        .filter_map(|m| {
            let lengths = meter.member(m)?;
            let skew = (m.kind == MemberKind::DiffPair)
                .then(|| pcb.diff_pair(m.id).map(|p| pair_skew(pcb, &meter, p)))
                .flatten();
            Some(BoardRow {
                row: row(pcb, &meter, m, lengths),
                skew,
            })
        })
        .collect();
    BoardReport {
        all,
        groups,
        members,
    }
}

/// `pair`'s skew and its limit.
pub fn pair_skew(pcb: &PcbDocument, meter: &Meter<'_>, pair: &DiffPair) -> Skew {
    let limit = pair_value(pcb, pair, None, RuleField::SkewMax)
        .and_then(|s| s.value.measure().map(|value| (value, s.rule)));
    let time = limit.is_some_and(|(value, _)| value.is_time());
    let net = |id| {
        meter
            .member(Member {
                kind: MemberKind::Net,
                id,
            })
            .filter(|l| l.unmeasured.is_none())
            .and_then(|l| figure(&l, time))
    };
    let value = net(pair.positive)
        .zip(net(pair.negative))
        .map(|(a, b)| (a - b).abs());
    Skew {
        value: value.map(|v| tagged(v, time)),
        max: limit.map(|(max, rule)| SkewLimit {
            value: max,
            rule,
            margin: value.map(|v| tagged(amount(max) - v, time)),
        }),
    }
}
