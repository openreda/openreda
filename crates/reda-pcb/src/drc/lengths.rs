//! The length checks:
//!
//! - `length`: a Signal Path, pair or Net outside a `min` or `max` that applies to it, in
//!   length against its Signal Length or in time against its delay. One Violation per
//!   member, for the first limit it fails.
//! - `matched_length`: a member of an enabled Matched Group outside the group's window,
//!   one Violation per failing member, naming the group and the reference member.
//! - `length_unmeasured`: a Net with more than two Pads that a `length` record covers or
//!   an enabled group lists (itself or through its pair), once per Net.
//! - `diff_pair_skew`: a pair whose two Nets' Signal Lengths (or delays, for a skew typed
//!   as a time) differ by more than `skew.max`. A pair whose Nets have more than two Pads
//!   is not measured.
//! - `package_delay_missing`: an end Pad with a `package_length` but no `package_delay`,
//!   at an end of a member that a time is checked on: a `length` limit in time, an
//!   enabled Matched Group whose tolerance is a time, or a pair's `skew` in time. Once per
//!   Pad.
//!
//! An incomplete member and a broken Signal Path are skipped: the unrouted and
//! `broken_signal_path` checks report them.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::geom::Point;
use reda_model::{
    DrcCheck, Limit, Member, MemberKind, PathEnd, PcbDocument, RuleField, Uuid, Violation,
};

use super::{Board, Report};
use crate::length::rules::{Bound, MatchResult, amount, figure, limits, match_group, tagged};
use crate::length::{MemberLengths, Meter, Unmeasured};
use crate::placed::placed_pads;
use crate::rules::pair::pair_value;

pub(super) fn check(board: &Board<'_>, report: &mut Report) {
    let checks = [
        DrcCheck::Length,
        DrcCheck::MatchedLength,
        DrcCheck::LengthUnmeasured,
        DrcCheck::DiffPairSkew,
        DrcCheck::PackageDelayMissing,
    ];
    if checks.iter().all(|c| report.is_off(*c)) {
        return;
    }
    let pcb = board.pcb;
    let meter = Meter::new(pcb, board.copper);
    let mut unmeasured = BTreeSet::new();
    lengths(pcb, &meter, report, &mut unmeasured);
    matched(pcb, &meter, report, &mut unmeasured);
    if !report.is_off(DrcCheck::LengthUnmeasured) {
        for net in unmeasured {
            let name = pcb.net(net).map_or("", |n| n.name.as_str());
            let at = net_marker(pcb, net);
            report.add(DrcCheck::LengthUnmeasured, |mut v: Violation| {
                v.at = at;
                v.arg("net", name).object(net)
            });
        }
    }
    skew(pcb, &meter, report);
    package_delay(pcb, &meter, report);
}

/// Whether a time is checked on `member`: a `length` limit in time, an enabled group in
/// time, or a pair's `skew` in time.
fn checked_in_time(pcb: &PcbDocument, member: Member) -> bool {
    let skew = member.kind == MemberKind::DiffPair
        && pcb.diff_pair(member.id).is_some_and(|pair| {
            pair_value(pcb, pair, None, RuleField::SkewMax)
                .and_then(|limit| limit.value.measure())
                .is_some_and(|max| max.is_time())
        });
    skew || limits(pcb, member).iter().any(|a| a.value.is_time())
        || pcb.groups_of(member).any(|g| g.enabled && g.in_time())
}

fn package_delay(pcb: &PcbDocument, meter: &Meter<'_>, report: &mut Report) {
    if report.is_off(DrcCheck::PackageDelayMissing) {
        return;
    }
    // Each Pad once, for the first member (paths, then pairs, then Nets) that covers it.
    let mut found: BTreeMap<(Uuid, String), Member> = BTreeMap::new();
    for member in every_member(pcb) {
        if !checked_in_time(pcb, member) {
            continue;
        }
        for end in meter.package_ends(member) {
            if end.package.length.is_some() && end.package.delay.is_none() {
                found.entry((end.footprint, end.number)).or_insert(member);
            }
        }
    }
    for ((footprint, number), member) in found {
        let Some(instance) = pcb.footprint(footprint) else {
            continue;
        };
        let at = placed_pads(pcb, instance)
            .into_iter()
            .find(|p| p.number == number)
            .map(|p| p.at);
        let name = meter.member(member).map(|l| l.name).unwrap_or_default();
        report.add(DrcCheck::PackageDelayMissing, |mut v: Violation| {
            v.at = at;
            v.arg("designator", instance.designator.as_str())
                .arg("pad", number.as_str())
                .arg("kind", kind_id(member.kind))
                .arg("member", name.as_str())
                .object(footprint)
                .object(member.id)
        });
    }
}

/// The Nets of `member` that have more than two Pads, when it has no Signal Length for
/// that reason.
fn many_pad_nets(pcb: &PcbDocument, meter: &Meter<'_>, member: Member) -> Vec<Uuid> {
    let nets = match member.kind {
        MemberKind::Net => vec![member.id],
        MemberKind::DiffPair => pcb
            .diff_pair(member.id)
            .map(|p| vec![p.positive, p.negative])
            .unwrap_or_default(),
        MemberKind::SignalPath => Vec::new(),
    };
    nets.into_iter()
        .filter(|net| meter.net(*net).more_than_two_pads)
        .collect()
}

/// Where a Net's marker sits: its first Pad.
fn net_marker(pcb: &PcbDocument, net: Uuid) -> Option<Point> {
    pcb.footprints()
        .flat_map(|f| placed_pads(pcb, f))
        .find(|p| p.net == Some(net))
        .map(|p| p.at)
}

/// Where a member's marker sits: a path's start, or the first Pad of a Net or of a
/// pair's positive Net. `None` leaves the board centre.
fn marker(pcb: &PcbDocument, member: Member) -> Option<Point> {
    match member.kind {
        MemberKind::Net => net_marker(pcb, member.id),
        MemberKind::DiffPair => net_marker(pcb, pcb.diff_pair(member.id)?.positive),
        MemberKind::SignalPath => match &pcb.signal_path(member.id)?.start {
            PathEnd::Pad(end) => {
                let instance = pcb.footprint(end.component)?;
                placed_pads(pcb, instance)
                    .into_iter()
                    .find(|p| p.number == end.pad)
                    .map(|p| p.at)
            }
            PathEnd::Via(end) => pcb.via(end.via).map(|v| v.at),
        },
    }
}

fn every_member(pcb: &PcbDocument) -> Vec<Member> {
    let member = |kind| move |id| Member { kind, id };
    pcb.signal_paths()
        .map(|p| p.uuid)
        .map(member(MemberKind::SignalPath))
        .chain(
            pcb.diff_pairs()
                .map(|p| p.uuid)
                .map(member(MemberKind::DiffPair)),
        )
        .chain(pcb.nets().map(|n| n.uuid).map(member(MemberKind::Net)))
        .collect()
}

fn name_of(lengths: &MemberLengths) -> &str {
    lengths.name.as_str()
}

fn kind_id(kind: MemberKind) -> &'static str {
    match kind {
        MemberKind::Net => "net",
        MemberKind::DiffPair => "diff_pair",
        MemberKind::SignalPath => "signal_path",
    }
}

fn lengths(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    report: &mut Report,
    unmeasured: &mut BTreeSet<Uuid>,
) {
    for member in every_member(pcb) {
        let applied = limits(pcb, member);
        if applied.is_empty() {
            continue;
        }
        let Some(lengths) = meter.member(member) else {
            continue;
        };
        match lengths.unmeasured {
            Some(Unmeasured::Broken) | Some(Unmeasured::FewerThanTwoPads) => continue,
            Some(Unmeasured::MoreThanTwoPads) => {
                unmeasured.extend(many_pad_nets(pcb, meter, member));
                continue;
            }
            None => {}
        }
        if lengths.incomplete || report.is_off(DrcCheck::Length) {
            continue;
        }
        let failed = applied.iter().find_map(|a| {
            let time = a.value.is_time();
            let f = figure(&lengths, time)?;
            a.fails(f).then_some((a, f, time))
        });
        let Some((a, f, time)) = failed else {
            continue;
        };
        let limit = match a.bound {
            Bound::Min => Limit::Min,
            Bound::Max => Limit::Max,
        };
        let bound = match a.bound {
            Bound::Min => "min",
            Bound::Max => "max",
        };
        let at = marker(pcb, member);
        report.add(DrcCheck::Length, |mut v: Violation| {
            v.at = at;
            v.comparison(
                tagged(f, time),
                tagged(a.amount(), time),
                limit,
                a.source.rule,
            )
            .arg("kind", kind_id(member.kind))
            .arg("member", name_of(&lengths))
            .arg("actual", f)
            .arg("required", a.amount())
            .arg("bound", bound)
            .arg("owner", a.source.name.as_str())
            .object(member.id)
        });
    }
}

fn matched(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    report: &mut Report,
    unmeasured: &mut BTreeSet<Uuid>,
) {
    for group in pcb.matched_groups().filter(|g| g.enabled) {
        for m in &group.members {
            unmeasured.extend(many_pad_nets(pcb, meter, m.member()));
        }
        if report.is_off(DrcCheck::MatchedLength) {
            continue;
        }
        let matched = match_group(group, |m| meter.member(m));
        let reference = matched
            .reference
            .and_then(|m| meter.member(m))
            .map(|l| l.name)
            .unwrap_or_default();
        for row in &matched.rows {
            let limit = match row.result {
                MatchResult::Short => Limit::Min,
                MatchResult::Long => Limit::Max,
                _ => continue,
            };
            let (Some(f), Some([lo, hi])) = (row.figure, row.window) else {
                continue;
            };
            let required = match limit {
                Limit::Min => lo,
                Limit::Max => hi,
            };
            let name = meter.member(row.member).map(|l| l.name).unwrap_or_default();
            let time = matched.time;
            let at = marker(pcb, row.member);
            report.add(DrcCheck::MatchedLength, |mut v: Violation| {
                v.at = at;
                v.measured = Some(tagged(f, time));
                v.required = Some(tagged(required, time));
                v.limit = Some(limit);
                v.arg("group", group.name.as_str())
                    .arg("kind", kind_id(row.member.kind))
                    .arg("member", name.as_str())
                    .arg("reference", reference.as_str())
                    .arg("outside", row.outside)
                    .arg("tolerance", group.tolerance.to_string())
                    .object(group.uuid)
                    .object(row.member.id)
            });
        }
    }
}

fn skew(pcb: &PcbDocument, meter: &Meter<'_>, report: &mut Report) {
    if report.is_off(DrcCheck::DiffPairSkew) {
        return;
    }
    for pair in pcb.diff_pairs() {
        let Some(limit) = pair_value(pcb, pair, None, RuleField::SkewMax) else {
            continue;
        };
        let Some(max) = limit.value.measure() else {
            continue;
        };
        let time = max.is_time();
        let net = |id| {
            meter.member(Member {
                kind: MemberKind::Net,
                id,
            })
        };
        let (Some(p), Some(n)) = (net(pair.positive), net(pair.negative)) else {
            continue;
        };
        // A Net with more or fewer than two Pads, or an unrouted stretch, is not measured.
        if p.unmeasured.is_some() || n.unmeasured.is_some() || p.incomplete || n.incomplete {
            continue;
        }
        let (Some(a), Some(b)) = (figure(&p, time), figure(&n, time)) else {
            continue;
        };
        let actual = (a - b).abs();
        let maximum = amount(max);
        if actual <= maximum {
            continue;
        }
        let at = net_marker(pcb, pair.positive);
        report.add(DrcCheck::DiffPairSkew, |mut v: Violation| {
            v.at = at;
            v.comparison(
                tagged(actual, time),
                tagged(maximum, time),
                Limit::Max,
                limit.rule,
            )
            .arg("pair", pair.name.as_str())
            .arg("actual", actual)
            .arg("maximum", maximum)
            .object(pair.uuid)
            .objects([pair.positive, pair.negative])
        });
    }
}
