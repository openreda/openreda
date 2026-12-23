//! What the length gauge shows: a member's figure
//! against the window its limits leave, read from the same figures as
//! `pcb.length.report`.
//!
//! - **The member** a Net is shown for is the first that a `length` record or an enabled
//!   Matched Group covers: a Signal Path through the Net (by name), then its Differential
//!   Pair, then the Net itself.
//! - **The limits in play** are the `length` limits that apply to it (as the `length` check
//!   reads them) and the window of each enabled group it is matched in. The window is the
//!   highest minimum to the lowest maximum; the outline is the lowest minimum to the
//!   highest maximum.
//! - **The main line** is in time when any time limit applies, as a pattern aims; a
//!   length window as well is a second line, with no aim of its own. The aim is the
//!   middle of the window, or its one end.
//! - **A group's window** is left out for the member the others are matched against
//!   (the target, or the longest member): it would only follow the member's own figure.

use reda_model::{Member, MemberKind, PcbDocument, Uuid};

use super::Meter;
pub use super::rules::Bound;
use super::rules::{Owner, figure, limits, match_group};

/// What the gauge shows for one member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gauge {
    pub member: Member,
    pub name: String,
    /// Some stretch is unrouted: the figures hold a Manhattan estimate of it.
    pub estimated: bool,
    /// The main line, with the aim.
    pub main: Scale,
    /// The other unit's window, when a length rule and a time rule both apply.
    pub second: Option<Scale>,
}

/// One line of the gauge, in one unit: nm for a length, fs for a time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scale {
    pub time: bool,
    /// The member's figure; `None` where it has none in this unit (an unknown delay).
    pub current: Option<i64>,
    /// The window's lower end: the highest minimum, with what sets it.
    pub min: Option<End>,
    /// The window's upper end: the lowest maximum, with what sets it.
    pub max: Option<End>,
    /// The outline's ends: the lowest minimum and the highest maximum.
    pub lowest: Option<i64>,
    pub highest: Option<i64>,
    /// The middle of the window, or its one end; `None` on a second line and where the
    /// minimum is above the maximum.
    pub aim: Option<i64>,
}

impl Scale {
    /// Whether the figure is inside the window (a window with no end is open that way).
    pub fn inside(&self) -> bool {
        let Some(f) = self.current else {
            return false;
        };
        self.min.as_ref().is_none_or(|e| f >= e.value)
            && self.max.as_ref().is_none_or(|e| f <= e.value)
    }
}

/// One end of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    pub value: i64,
    pub source: Source,
}

/// What sets an end of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A `length` record, by its owner.
    Record { owner: Owner, name: String },
    /// A Matched Group's matching: its reference's figure, less the tolerance for the
    /// minimum (plus it for a target's maximum), plus the member's offset.
    Group {
        group: String,
        /// The member matched against.
        reference: String,
        tolerance: i64,
        offset: i64,
        /// The group has a target, so the window runs both ways from it.
        target: bool,
        bound: Bound,
    },
    /// A pair's `skew.max` either side of the partner's figure, as One Track tunes a pair
    /// member against its partner.
    Skew {
        /// The Differential Pair's name.
        pair: String,
        /// The partner Net's name.
        partner: String,
    },
}

/// Whether a `length` record or an enabled Matched Group covers `member`.
pub fn covers(pcb: &PcbDocument, member: Member) -> bool {
    pcb.groups_of(member).any(|g| g.enabled) || !limits(pcb, member).is_empty()
}

/// The member the gauge shows for copper of `net`: the first covered of the Signal Paths
/// through it (by name), its Differential Pair and the Net; `None` when none is covered.
pub fn member_for_net(pcb: &PcbDocument, net: Uuid) -> Option<Member> {
    let mut paths: Vec<_> = pcb
        .signal_paths()
        .filter(|p| crate::signal_path::nets(pcb, p).contains(&Some(net)))
        .map(|p| (p.name.clone(), p.uuid))
        .collect();
    paths.sort();
    let paths = paths.into_iter().map(|(_, id)| Member {
        kind: MemberKind::SignalPath,
        id,
    });
    let pair = crate::rules::pair::pair_of(pcb, Some(net)).map(|p| Member {
        kind: MemberKind::DiffPair,
        id: p.uuid,
    });
    let net = Member {
        kind: MemberKind::Net,
        id: net,
    };
    paths
        .chain(pair)
        .chain(std::iter::once(net))
        .find(|m| covers(pcb, *m))
}

/// The gauge of `member`, measured with `meter`; `None` where nothing covers it, it is
/// not on the board, or it has no Signal Length (a broken path, a Net without exactly
/// two Pads).
pub fn gauge(pcb: &PcbDocument, meter: &Meter<'_>, member: Member) -> Option<Gauge> {
    if !covers(pcb, member) {
        return None;
    }
    let lengths = meter.member(member)?;
    lengths.signal_length?;
    let ends = |time: bool| -> Vec<(Bound, i64, Source)> {
        let mut out = Vec::new();
        for applied in limits(pcb, member) {
            if applied.value.is_time() == time {
                let source = Source::Record {
                    owner: applied.source.owner,
                    name: applied.source.name.clone(),
                };
                out.push((applied.bound, applied.amount(), source));
            }
        }
        for group in pcb.groups_of(member).filter(|g| g.enabled) {
            if group.in_time() != time {
                continue;
            }
            let matched = match_group(group, |m| meter.member(m));
            let Some(reference) = matched.reference.filter(|r| *r != member) else {
                continue;
            };
            let Some(row) = matched.rows.iter().find(|r| r.member == member) else {
                continue;
            };
            let Some([lo, hi]) = row.window else {
                continue;
            };
            let name = meter.member(reference).map(|l| l.name).unwrap_or_default();
            let source = |bound| Source::Group {
                group: group.name.clone(),
                reference: name.clone(),
                tolerance: super::rules::amount(group.tolerance),
                offset: row.offset,
                target: group.target.is_some(),
                bound,
            };
            out.push((Bound::Min, lo, source(Bound::Min)));
            out.push((Bound::Max, hi, source(Bound::Max)));
        }
        out
    };
    let scale = |time: bool, ends: Vec<(Bound, i64, Source)>, main: bool| -> Scale {
        let pick = |bound: Bound| ends.iter().filter(move |(b, _, _)| *b == bound);
        let min = pick(Bound::Min)
            .fold(None::<&(Bound, i64, Source)>, |best, e| match best {
                Some(b) if b.1 >= e.1 => best,
                _ => Some(e),
            })
            .map(|(_, value, source)| End {
                value: *value,
                source: source.clone(),
            });
        let max = pick(Bound::Max)
            .fold(None::<&(Bound, i64, Source)>, |best, e| match best {
                Some(b) if b.1 <= e.1 => best,
                _ => Some(e),
            })
            .map(|(_, value, source)| End {
                value: *value,
                source: source.clone(),
            });
        let lowest = pick(Bound::Min).map(|e| e.1).min();
        let highest = pick(Bound::Max).map(|e| e.1).max();
        let aim = match (&min, &max) {
            _ if !main => None,
            (Some(lo), Some(hi)) if lo.value > hi.value => None,
            (Some(lo), Some(hi)) => Some((lo.value + hi.value) / 2),
            (Some(e), None) | (None, Some(e)) => Some(e.value),
            (None, None) => None,
        };
        Scale {
            time,
            current: figure(&lengths, time),
            min,
            max,
            lowest,
            highest,
            aim,
        }
    };
    let (in_time, in_length) = (ends(true), ends(false));
    let (main, second) = if in_time.is_empty() {
        (scale(false, in_length, true), None)
    } else {
        let second = (!in_length.is_empty()).then(|| scale(false, in_length, false));
        (scale(true, in_time, true), second)
    };
    Some(Gauge {
        member,
        name: lengths.name.clone(),
        estimated: lengths.incomplete,
        main,
        second,
    })
}
