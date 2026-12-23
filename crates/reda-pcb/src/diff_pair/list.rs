//! What the Board navigator's Pairs mode lists and `pcb.diff_pair.list` returns:
//! one row per Differential Pair with its
//! origin, its two Nets and each Net's Routed Length, its skew and uncoupled length
//! against their limits, the `length` limits and Matched Groups of `pcb.length.report`,
//! its mark and its Tuning Patterns.
//!
//! The figures are the report's own rows ([`crate::length::report::row`]) and its skew,
//! so the list, the Properties card, the Matched Groups page and the report agree.

use reda_model::geom::Nm;
use reda_model::{
    DiffPair, Measurement, Member, MemberKind, PairOrigin, PcbDocument, RuleField, Uuid,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::coupling::coupling_of;
use crate::length::report::{ReportRow, Skew, pair_skew, row};
use crate::length::rules::MatchResult;
use crate::length::{MemberLengths, Meter};
use crate::rules::pair::pair_value;

/// A pair's mark: the worst of its problems.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PairMark {
    /// Nothing is wrong that the list can say.
    None,
    /// A stretch of either Net is unrouted, so its lengths are estimates and the length
    /// checks skip it.
    Incomplete,
    /// A figure is outside a limit that applies: skew, uncoupled length, a `length`
    /// limit or a Matched Group's window.
    Failing,
}

impl PairMark {
    /// Whether Problems only keeps the row.
    pub fn is_problem(self) -> bool {
        self != PairMark::None
    }
}

/// A pair's `diff_pair` uncoupled-length limit, with the record that sets it and the
/// margin to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct UncoupledLimit {
    /// The limit in nm.
    pub value: Nm,
    /// The `diff_pair` record that sets it.
    pub rule: Uuid,
    /// The limit less the uncoupled length, negative over it.
    pub margin: Nm,
}

/// How far the pair's Nets run uncoupled: the longer of the two, as
/// `diff_pair_uncoupled` judges it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Uncoupled {
    /// In nm.
    pub value: Nm,
    /// Left out where no record sets one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<UncoupledLimit>,
}

/// One Differential Pair as the list gives it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PairRow {
    /// The pair's report row: its id, name, Routed Length, Signal Length and delay (the
    /// average of its two Nets), whether it is incomplete, the `length` limits that apply
    /// and its Matched Groups.
    #[serde(flatten)]
    pub report: ReportRow,
    pub origin: PairOrigin,
    /// The positive Net's figures, from the same report.
    pub positive: MemberLengths,
    /// The negative Net's figures.
    pub negative: MemberLengths,
    pub skew: Skew,
    pub uncoupled: Uncoupled,
    pub mark: PairMark,
    /// The Tuning Patterns on either Net, by UUID.
    pub tuning: Vec<Uuid>,
}

impl PairRow {
    pub fn id(&self) -> Uuid {
        self.report.lengths.id
    }

    pub fn name(&self) -> &str {
        &self.report.lengths.name
    }
}

/// Every pair on `pcb`, by name, measured with `meter`.
pub fn pairs(pcb: &PcbDocument, meter: &Meter<'_>) -> Vec<PairRow> {
    let mut pairs: Vec<&DiffPair> = pcb.diff_pairs().collect();
    pairs.sort_by(|a, b| crate::natural_cmp(&a.name, &b.name).then(a.uuid.cmp(&b.uuid)));
    pairs
        .into_iter()
        .filter_map(|p| pair(pcb, meter, p))
        .collect()
}

/// `pair`'s row.
pub fn pair(pcb: &PcbDocument, meter: &Meter<'_>, pair: &DiffPair) -> Option<PairRow> {
    let member = Member {
        kind: MemberKind::DiffPair,
        id: pair.uuid,
    };
    let lengths = meter.member(member)?;
    let report = row(pcb, meter, member, lengths);
    let net = |id| {
        meter.member(Member {
            kind: MemberKind::Net,
            id,
        })
    };
    let positive = net(pair.positive)?;
    let negative = net(pair.negative)?;
    let skew = pair_skew(pcb, meter, pair);
    let uncoupled = uncoupled(pcb, meter, pair);
    let mark = mark(&report, &positive, &negative, &skew, &uncoupled);
    let mut tuning: Vec<Uuid> = pcb
        .tuning_patterns()
        .filter(|t| {
            crate::tuning::list::nets_of(t)
                .iter()
                .any(|n| *n == pair.positive || *n == pair.negative)
        })
        .map(|t| t.uuid)
        .collect();
    tuning.sort();
    Some(PairRow {
        report,
        origin: pair.origin,
        positive,
        negative,
        skew,
        uncoupled,
        mark,
        tuning,
    })
}

fn uncoupled(pcb: &PcbDocument, meter: &Meter<'_>, pair: &DiffPair) -> Uncoupled {
    let tracks: Vec<_> = (meter.tracks(pair.positive))
        .chain(meter.tracks(pair.negative))
        .collect();
    let [p, n] = coupling_of(pcb, pair, &tracks);
    let value = Nm(p.uncoupled.max(n.uncoupled).round() as i64);
    let max = pair_value(pcb, pair, None, RuleField::UncoupledLengthMax).and_then(|limit| {
        let max = limit.value.length()?;
        Some(UncoupledLimit {
            value: max,
            rule: limit.rule,
            margin: Nm(max.0 - value.0),
        })
    });
    Uncoupled { value, max }
}

/// The pair's mark: failing where a check would fail it, else incomplete while a stretch
/// is unrouted. Lengths, skew and group windows are judged only as the checks judge them:
/// never on an incomplete or unmeasured figure.
fn mark(
    report: &ReportRow,
    positive: &MemberLengths,
    negative: &MemberLengths,
    skew: &Skew,
    uncoupled: &Uncoupled,
) -> PairMark {
    let lengths = &report.lengths;
    let measured = !lengths.incomplete && lengths.unmeasured.is_none();
    let nets_measured = [positive, negative]
        .iter()
        .all(|n| !n.incomplete && n.unmeasured.is_none());
    let skew_fails = nets_measured
        && skew
            .max
            .as_ref()
            .and_then(|m| m.margin)
            .is_some_and(below_zero);
    let uncoupled_fails = uncoupled.max.as_ref().is_some_and(|m| m.margin.0 < 0);
    let limit_fails = measured
        && report
            .limits
            .iter()
            .any(|l| l.margin.is_some_and(below_zero));
    let group_fails = report
        .groups
        .iter()
        .any(|g| g.enabled && matches!(g.result, MatchResult::Short | MatchResult::Long));
    if skew_fails || uncoupled_fails || limit_fails || group_fails {
        PairMark::Failing
    } else if lengths.incomplete {
        PairMark::Incomplete
    } else {
        PairMark::None
    }
}

/// Whether a margin is below zero: the figure is outside its limit.
fn below_zero(margin: Measurement) -> bool {
    match margin {
        Measurement::Length(n) => n.0 < 0,
        Measurement::Delay(d) => d < 0,
        _ => false,
    }
}
