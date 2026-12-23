//! Which `length` limits apply to a member, and how a Matched Group matches its members.
//!
//! - **Limits**, value by value and unit by unit (a rule in length and a rule in time are
//!   each checked in their own unit): a record scoped to that Signal Path or pair, then the
//!   records of the enabled groups it is in, the tightest winning (the highest `min`, the
//!   lowest `max`), then the highest-ranked Net Class with an enabled record that sets the
//!   value. A class reaches Nets and pairs (through either Net), never a Signal Path.
//! - **Matching**: in the group's unit, against its target member or else the longest
//!   complete member after offsets. An incomplete, broken or unmeasured member is never
//!   the reference and is not judged.

use reda_model::geom::LengthOrTime;
use reda_model::{
    DesignRule, MatchedGroup, Measurement, Member, MemberKind, PcbDocument, RuleKind, RuleScope,
    Uuid,
};
use schemars::JsonSchema;
use serde::Serialize;

use super::{MemberLengths, Unmeasured};
use crate::rules::pair::pair_classes;
use crate::rules::ranked_classes;

/// Which end of the allowed range a limit is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Bound {
    Min,
    Max,
}

/// What owns the record a limit comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    SignalPath,
    DiffPair,
    MatchedGroup,
    NetClass,
}

/// Where a limit comes from: the record, and its owner by kind, UUID and name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Source {
    pub rule: Uuid,
    pub owner: Owner,
    pub id: Uuid,
    pub name: String,
}

/// One limit that applies to a member: its bound, its value as typed and its source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Applied {
    pub bound: Bound,
    /// The limit as typed, such as `"40mm"` or `"250ps"`: a length is checked against the
    /// Signal Length, a time against the delay.
    pub value: LengthOrTime,
    pub source: Source,
}

impl Applied {
    /// The limit in base units: nm for a length, fs for a time.
    pub fn amount(&self) -> i64 {
        amount(self.value)
    }

    /// How far inside the limit `figure` is (negative outside), in the limit's unit.
    pub fn margin(&self, figure: i64) -> i64 {
        match self.bound {
            Bound::Min => figure - self.amount(),
            Bound::Max => self.amount() - figure,
        }
    }

    /// Whether `figure` is outside the limit.
    pub fn fails(&self, figure: i64) -> bool {
        self.margin(figure) < 0
    }
}

/// A value's amount in base units: nm for a length, fs for a time.
pub fn amount(value: LengthOrTime) -> i64 {
    value
        .length()
        .map_or_else(|| value.time_fs().unwrap_or(0), |n| n.0)
}

/// An amount tagged by what it measures: a length in nm or a delay in fs.
pub fn tagged(amount: i64, time: bool) -> Measurement {
    if time {
        Measurement::Delay(amount)
    } else {
        Measurement::Length(reda_model::geom::Nm(amount))
    }
}

/// The member's figure in one unit: its Signal Length in nm, or its delay in fs; `None`
/// where it has none.
pub fn figure(lengths: &MemberLengths, time: bool) -> Option<i64> {
    if time {
        lengths.delay.map(|d| d as i64)
    } else {
        lengths.signal_length.map(|n| n.0)
    }
}

fn limit_of(record: &DesignRule, bound: Bound, time: bool) -> Option<LengthOrTime> {
    let limits = record.values.limits.as_deref()?;
    match bound {
        Bound::Min => limits.min,
        Bound::Max => limits.max,
    }
    .filter(|v| v.is_time() == time)
}

fn enabled_record(pcb: &PcbDocument, scope: RuleScope) -> Option<&DesignRule> {
    pcb.scoped_rule(RuleKind::Length, &scope)
        .filter(|r| r.enabled)
}

/// A record that may set a limit, with the owner it is scoped to: its kind, id and name.
type Candidate<'a> = (&'a DesignRule, Owner, Uuid, String);

/// The limits that apply to `member`: a length `min` and `max`, then a time `min` and
/// `max`, each where some record sets it.
pub fn limits(pcb: &PcbDocument, member: Member) -> Vec<Applied> {
    let own = match member.kind {
        MemberKind::SignalPath => enabled_record(pcb, RuleScope::path(member.id)).map(|r| {
            let name = pcb.signal_path(member.id).map(|p| p.name.clone());
            (r, Owner::SignalPath, member.id, name.unwrap_or_default())
        }),
        MemberKind::DiffPair => enabled_record(pcb, RuleScope::pair(member.id)).map(|r| {
            let name = pcb.diff_pair(member.id).map(|p| p.name.clone());
            (r, Owner::DiffPair, member.id, name.unwrap_or_default())
        }),
        MemberKind::Net => None,
    };
    let groups: Vec<_> = pcb
        .groups_of(member)
        .filter(|g| g.enabled)
        .filter_map(|g| {
            enabled_record(pcb, RuleScope::group(g.uuid))
                .map(|r| (r, Owner::MatchedGroup, g.uuid, g.name.clone()))
        })
        .collect();
    let classes = match member.kind {
        MemberKind::Net => ranked_classes(pcb, Some(member.id)),
        MemberKind::DiffPair => pcb
            .diff_pair(member.id)
            .map(|p| pair_classes(pcb, p))
            .unwrap_or_default(),
        MemberKind::SignalPath => Vec::new(),
    };
    let classes: Vec<_> = classes
        .into_iter()
        .filter_map(|c| {
            let record = pcb.class_rule(RuleKind::Length, c).filter(|r| r.enabled)?;
            let name = pcb.net_class(c)?.name.clone();
            Some((record, Owner::NetClass, c, name))
        })
        .collect();
    let mut out = Vec::new();
    for time in [false, true] {
        for bound in [Bound::Min, Bound::Max] {
            let pick = |level: &[Candidate<'_>], tightest: bool| {
                let mut best: Option<(LengthOrTime, &Candidate<'_>)> = None;
                for entry in level {
                    let Some(value) = limit_of(entry.0, bound, time) else {
                        continue;
                    };
                    let better = match best {
                        None => true,
                        Some((b, _)) if tightest => match bound {
                            Bound::Min => amount(value) > amount(b),
                            Bound::Max => amount(value) < amount(b),
                        },
                        Some(_) => false,
                    };
                    if better {
                        best = Some((value, entry));
                    }
                }
                best.map(|(value, (record, owner, id, name))| Applied {
                    bound,
                    value,
                    source: Source {
                        rule: record.uuid,
                        owner: *owner,
                        id: *id,
                        name: name.clone(),
                    },
                })
            };
            let found = pick(own.as_slice(), false)
                .or_else(|| pick(&groups, true))
                .or_else(|| pick(&classes, false));
            out.extend(found);
        }
    }
    out
}

/// How a member came out of its group's matching.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatchResult {
    /// Inside the window.
    Inside,
    /// Below the window.
    Short,
    /// Above the window.
    Long,
    /// The member the others are matched against.
    Reference,
    /// Some stretch is unrouted: not judged, and never the reference.
    Incomplete,
    /// It has no figure in the group's unit: a Net with more than two Pads (or fewer
    /// than two), or a delay that cannot be worked out.
    Unmeasured,
    /// Not judged: a broken Signal Path, or a member of a disabled group.
    Skipped,
}

/// One member's row in its group's matching. Figures are in the group's unit: nm for a
/// group in length, fs for one in time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct MatchRow {
    pub member: Member,
    /// Its Signal Length or delay; left out where it has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub figure: Option<i64>,
    /// Its offset in the group's unit, 0 when none is set.
    pub offset: i64,
    /// The range the figure must lie in; left out where the group has no reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<[i64; 2]>,
    pub result: MatchResult,
    /// How far outside the window the figure is; 0 inside it.
    pub outside: i64,
}

/// A group's matching: its reference and a row per member, in member order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct GroupMatch {
    pub group: Uuid,
    /// Whether the group is matched in delay (its tolerance is a time).
    pub time: bool,
    /// The member the others are matched against: the target, or else the longest
    /// complete member after offsets. Left out when no member can be.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<Member>,
    /// The reference's figure (the longest member's after its offset); left out with
    /// it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_figure: Option<i64>,
    pub rows: Vec<MatchRow>,
}

/// Why a member's row is not judged, if it is not: broken, incomplete or with no figure.
fn unjudged(lengths: &MemberLengths, time: bool) -> Option<MatchResult> {
    if lengths.unmeasured == Some(Unmeasured::Broken) {
        Some(MatchResult::Skipped)
    } else if figure(lengths, time).is_none() {
        Some(MatchResult::Unmeasured)
    } else if lengths.incomplete {
        Some(MatchResult::Incomplete)
    } else {
        None
    }
}

/// Matches `group`'s members, given each member's figures (`measure` returns `None` for
/// one that is not on the board).
pub fn match_group(
    group: &MatchedGroup,
    mut measure: impl FnMut(Member) -> Option<MemberLengths>,
) -> GroupMatch {
    let time = group.in_time();
    let tolerance = amount(group.tolerance);
    let measured: Vec<(Member, i64, Option<MemberLengths>)> = group
        .members
        .iter()
        .map(|m| (m.member(), m.offset.map_or(0, amount), measure(m.member())))
        .collect();
    let judged = |l: &Option<MemberLengths>| {
        l.as_ref()
            .filter(|l| unjudged(l, time).is_none())
            .and_then(|l| figure(l, time))
    };
    // The reference figure, which a member's figure less its offset is set against.
    let (reference, reference_figure) = match group.target {
        Some(target) => match measured.iter().find(|(m, _, _)| *m == target) {
            Some((m, _, l)) => match judged(l) {
                Some(f) => (Some(*m), Some(f)),
                None => (None, None),
            },
            None => (None, None),
        },
        None => measured
            .iter()
            .filter_map(|(m, offset, l)| judged(l).map(|f| (*m, f - offset)))
            .fold(None, |best: Option<(Member, i64)>, (m, f)| match best {
                Some((_, b)) if b >= f => best,
                _ => Some((m, f)),
            })
            .map_or((None, None), |(m, f)| (Some(m), Some(f))),
    };
    let rows = measured
        .into_iter()
        .map(|(member, offset, lengths)| {
            let figure = lengths.as_ref().and_then(|l| figure(l, time));
            let window = reference_figure.map(|r| match group.target {
                Some(_) => [r - tolerance + offset, r + tolerance + offset],
                None => [r - tolerance + offset, r + offset],
            });
            let mut row = MatchRow {
                member,
                figure,
                offset,
                window,
                result: MatchResult::Skipped,
                outside: 0,
            };
            if !group.enabled {
                return row;
            }
            if let Some(why) = lengths
                .as_ref()
                .map_or(Some(MatchResult::Skipped), |l| unjudged(l, time))
            {
                row.result = why;
                return row;
            }
            if Some(member) == reference {
                row.result = MatchResult::Reference;
                return row;
            }
            let (Some(f), Some([lo, hi])) = (figure, window) else {
                return row;
            };
            (row.result, row.outside) = if f < lo {
                (MatchResult::Short, lo - f)
            } else if f > hi {
                (MatchResult::Long, f - hi)
            } else {
                (MatchResult::Inside, 0)
            };
            row
        })
        .collect();
    GroupMatch {
        group: group.uuid,
        time,
        reference,
        reference_figure,
        rows,
    }
}
