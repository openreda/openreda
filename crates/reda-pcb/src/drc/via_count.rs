//! The Via count check: a Net or Signal Path that a
//! `via_count` record covers, with more Vias than the record's `max`.
//!
//! - **What counts:** a single Via is 1. Vias of one Net sharing a centre whose spans meet
//!   or overlap are one Via Stack and count 1. Staggered Vias have different centres and
//!   count each. Pads, through-hole or not, never count.
//! - **A Net** counts every Via on it, fanout and stub Vias included, routed or not.
//! - **A Signal Path** counts the Vias its route changes Layer through, never an end Via.
//!   A broken path is skipped.
//! - **Which record applies,** as for `length`: a path's own record, else the tightest
//!   record of the enabled Matched Groups that list it. A Net's pair's record, else the
//!   tightest of the enabled groups that list the Net or its pair, else the record of the
//!   highest-ranked Net Class of the Net that has one. A disabled record never applies.
//!
//! One Violation per Net or path, naming it and then every Via counted, with the count as
//! `measured` and `max` as `required`, both tagged `count`.

use std::collections::BTreeMap;

use reda_model::geom::Point;
use reda_model::{
    DesignRule, DrcCheck, Limit, Measurement, Member, MemberKind, PcbDocument, RuleKind, RuleScope,
    Uuid, Via, Violation,
};

use super::{Board, Report};
use crate::length::Meter;
use crate::rules::ranked_classes;

/// The `max` that applies to a Net or path, with its record and the owner's name.
struct Applied {
    max: u8,
    rule: Uuid,
    owner: String,
}

pub(super) fn check(board: &Board<'_>, report: &mut Report) {
    let pcb = board.pcb;
    if report.is_off(DrcCheck::ViaCount)
        || !pcb
            .rules()
            .any(|r| r.kind == RuleKind::ViaCount && r.enabled)
    {
        return;
    }
    let mut meter = None;
    for path in pcb.signal_paths() {
        let member = Member {
            kind: MemberKind::SignalPath,
            id: path.uuid,
        };
        let Some(applied) = applied(pcb, member) else {
            continue;
        };
        let meter = meter.get_or_insert_with(|| Meter::new(pcb, board.copper));
        let Some(vias) = meter.path_vias(path) else {
            continue;
        };
        let vias: Vec<&Via> = vias.iter().filter_map(|v| pcb.via(*v)).collect();
        add(pcb, report, member, &path.name, &vias, &applied);
    }
    for net in pcb.nets() {
        let member = Member {
            kind: MemberKind::Net,
            id: net.uuid,
        };
        let Some(applied) = applied(pcb, member) else {
            continue;
        };
        let vias: Vec<&Via> = pcb.vias().filter(|v| v.net == Some(net.uuid)).collect();
        add(pcb, report, member, &net.name, &vias, &applied);
    }
}

fn add(
    pcb: &PcbDocument,
    report: &mut Report,
    member: Member,
    name: &str,
    vias: &[&Via],
    applied: &Applied,
) {
    let count = count(pcb, vias);
    if count <= u32::from(applied.max) {
        return;
    }
    let mut named: Vec<&Via> = vias.to_vec();
    named.sort_by_key(|v| v.uuid);
    let at: Option<Point> = named.first().map(|v| v.at);
    let kind = match member.kind {
        MemberKind::SignalPath => "signal_path",
        _ => "net",
    };
    report.add(DrcCheck::ViaCount, |mut v: Violation| {
        v.at = at;
        v.comparison(
            Measurement::Count(count),
            Measurement::Count(u32::from(applied.max)),
            Limit::Max,
            applied.rule,
        )
        .arg("kind", kind)
        .arg("member", name)
        .arg("actual", i64::from(count))
        .arg("maximum", i64::from(applied.max))
        .arg("owner", applied.owner.as_str())
        .object(member.id)
        .objects(named.iter().map(|v| v.uuid))
    });
}

/// How many Vias `vias` are: one per Via Stack (Vias sharing a centre whose spans meet
/// or overlap), one for every other Via.
pub(crate) fn count(pcb: &PcbDocument, vias: &[&Via]) -> u32 {
    let position = |layer| pcb.copper_number(layer).unwrap_or(usize::MAX);
    let mut by_centre: BTreeMap<Point, Vec<(usize, usize)>> = BTreeMap::new();
    for via in vias {
        let (a, b) = (position(via.span.from), position(via.span.to));
        by_centre
            .entry(via.at)
            .or_default()
            .push((a.min(b), a.max(b)));
    }
    let mut count = 0;
    for spans in by_centre.values_mut() {
        spans.sort_unstable();
        let mut reach: Option<usize> = None;
        for &(lo, hi) in spans.iter() {
            match reach {
                Some(r) if lo <= r => reach = Some(r.max(hi)),
                _ => {
                    count += 1;
                    reach = Some(hi);
                }
            }
        }
    }
    count
}

/// The record of `scope`, when it is enabled and sets `max`.
fn record(pcb: &PcbDocument, scope: RuleScope) -> Option<(&DesignRule, u8)> {
    let rule = pcb
        .scoped_rule(RuleKind::ViaCount, &scope)
        .filter(|r| r.enabled)?;
    Some((rule, rule.values.count_max?))
}

/// The `max` that applies to `member`, a Net or a Signal Path (module docs).
fn applied(pcb: &PcbDocument, member: Member) -> Option<Applied> {
    let pair = match member.kind {
        MemberKind::Net => pcb
            .diff_pairs()
            .find(|p| p.positive == member.id || p.negative == member.id),
        _ => None,
    };
    let own = match member.kind {
        MemberKind::SignalPath => {
            record(pcb, RuleScope::path(member.id)).zip(pcb.signal_path(member.id).map(|p| &p.name))
        }
        _ => pair.and_then(|p| record(pcb, RuleScope::pair(p.uuid)).zip(Some(&p.name))),
    };
    if let Some(((rule, max), name)) = own {
        return Some(Applied {
            max,
            rule: rule.uuid,
            owner: name.clone(),
        });
    }
    let listed = pcb.groups_of(member).chain(pair.into_iter().flat_map(|p| {
        pcb.groups_of(Member {
            kind: MemberKind::DiffPair,
            id: p.uuid,
        })
    }));
    let tightest = listed
        .filter(|g| g.enabled)
        .filter_map(|g| record(pcb, RuleScope::group(g.uuid)).map(|r| (r, g)))
        .min_by_key(|((_, max), _)| *max);
    if let Some(((rule, max), group)) = tightest {
        return Some(Applied {
            max,
            rule: rule.uuid,
            owner: group.name.clone(),
        });
    }
    if member.kind != MemberKind::Net {
        return None;
    }
    ranked_classes(pcb, Some(member.id))
        .into_iter()
        .find_map(|c| {
            let (rule, max) = record(pcb, RuleScope::class(c))?;
            Some(Applied {
                max,
                rule: rule.uuid,
                owner: pcb.net_class(c)?.name.clone(),
            })
        })
}
