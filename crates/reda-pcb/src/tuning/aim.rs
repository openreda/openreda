//! What a pattern aims at: the measured
//! members whose route runs through the tuned Track, the window their `length` records
//! and Matched Groups leave, and the aim inside it.
//!
//! Members differ in figure (a Signal Path is longer than the Net it runs through) and in
//! how much of the added copper they see (a pair's figure is the average of its two
//! Nets, so it sees half). So each member's limits are turned into how much the Track's
//! own figure may grow, the window is the highest of those minimums to the lowest of the
//! maximums, and it is reported in the figure of the member the pattern is shown for.

use reda_command::CommandError;
use reda_model::geom::LengthOrTime;
use reda_model::{
    DiffPair, Measurement, Member, MemberKind, PcbDocument, RuleField, Track, TuningAim,
    TuningPattern, Uuid,
};

use crate::length::rules::{Bound, Owner, amount, figure, limits, match_group, tagged};
use crate::length::{MemberLengths, Meter};
use crate::rules::pair::pair_value;
use crate::rules::place::middle;

/// A measured member whose route runs through the tuned Track.
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub member: Member,
    pub lengths: MemberLengths,
    /// How much of the Track's added figure reaches the member's: 1, or ½ for a pair.
    pub share: f64,
}

/// Every measured member whose route runs through `track`: each Signal Path by name, then
/// the Net's Differential Pair, then the Net.
pub(crate) fn members_through(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    track: &Track,
) -> Vec<Candidate> {
    let Some(net) = track.net else {
        return Vec::new();
    };
    let mut paths: Vec<_> = pcb
        .signal_paths()
        .map(|p| (p.name.clone(), p.uuid))
        .collect();
    paths.sort();
    let mut members: Vec<(Member, f64)> = paths
        .into_iter()
        .map(|(_, id)| {
            (
                Member {
                    kind: MemberKind::SignalPath,
                    id,
                },
                1.0,
            )
        })
        .collect();
    if let Some(pair) = crate::rules::pair::pair_of(pcb, Some(net)) {
        members.push((
            Member {
                kind: MemberKind::DiffPair,
                id: pair.uuid,
            },
            0.5,
        ));
    }
    members.push((
        Member {
            kind: MemberKind::Net,
            id: net,
        },
        1.0,
    ));
    members
        .into_iter()
        .filter_map(|(member, share)| {
            let lengths = meter.member(member)?;
            lengths.signal_length?;
            meter
                .route_tracks(member)
                .contains(&track.uuid)
                .then_some(Candidate {
                    member,
                    lengths,
                    share,
                })
        })
        .collect()
}

/// Every measured member a pair pattern on `track` and `partner` (the two Tracks of a
/// coupled stretch) tunes: the pair first, whose figure is the average of its two Nets
/// and so grows by what the body adds, then each Signal Path through either Track by
/// name, then the two Nets. Each sees the whole of the body's added figure: a fold adds
/// as much to each Track as to the centreline, the inner Track gaining at one turn what
/// it loses at the next.
pub(crate) fn members_of_body(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    track: &Track,
    partner: &Track,
) -> Vec<Candidate> {
    let through = |t: &Track| members_through(pcb, meter, t);
    let mut out: Vec<Candidate> = Vec::new();
    let all: Vec<Candidate> = through(track).into_iter().chain(through(partner)).collect();
    let mut push = |c: &Candidate| {
        if !out.iter().any(|o| o.member == c.member) {
            out.push(Candidate {
                share: 1.0,
                ..c.clone()
            });
        }
    };
    for kind in [
        MemberKind::DiffPair,
        MemberKind::SignalPath,
        MemberKind::Net,
    ] {
        for c in all.iter().filter(|c| c.member.kind == kind) {
            push(c);
        }
    }
    out
}

/// The members a placed pattern tunes, as when it was placed: a pair pattern's body
/// members, else those through its first segment. With One Track on, its Net alone.
fn members_of(pcb: &PcbDocument, meter: &Meter<'_>, pattern: &TuningPattern) -> Vec<Candidate> {
    let track = |uuid: Option<&Uuid>| uuid.and_then(|u| pcb.track(*u));
    let Some(first) = track(pattern.segments.first()) else {
        return Vec::new();
    };
    match pattern
        .partner
        .as_ref()
        .and_then(|p| track(p.segments.first()))
    {
        Some(partner) => members_of_body(pcb, meter, first, partner),
        None => members_through(pcb, meter, first),
    }
}

/// Whether placed `pattern` tunes in time, as [`aim`], [`aim_body`] or [`skew`] decided it
/// when it was placed.
pub(crate) fn pattern_in_time(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    pattern: &TuningPattern,
) -> bool {
    if pattern.one_track {
        return match pattern.aim {
            TuningAim::Value { value } => value.is_time(),
            _ => pcb
                .diff_pair_of_net(pattern.net)
                .and_then(|pair| skew_limit(pcb, pair))
                .is_some_and(|l| l.is_time()),
        };
    }
    let mut candidates = members_of(pcb, meter, pattern);
    if let Some(member) = pattern.member {
        candidates.retain(|c| c.member == member);
    }
    tunes_in_time(pcb, meter, &candidates, &pattern.aim)
}

/// The pair's `skew.max`, as `pcb.length.report` reads it.
fn skew_limit(pcb: &PcbDocument, pair: &DiffPair) -> Option<LengthOrTime> {
    pair_value(pcb, pair, None, RuleField::SkewMax).and_then(|s| s.value.measure())
}

/// One end of a window, in the Track's added figure, and what sets it.
#[derive(Clone, Debug)]
struct End {
    /// How far the Track's figure may grow to reach it: nm or fs.
    grow: f64,
    source: String,
}

/// The limits that apply to one member in one unit, as figures: its minimums and
/// maximums, each with what sets it.
fn ends(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    c: &Candidate,
    time: bool,
) -> Vec<(Bound, i64, String)> {
    let mut out = Vec::new();
    for applied in limits(pcb, c.member) {
        if applied.value.is_time() != time {
            continue;
        }
        let owner = match applied.source.owner {
            Owner::SignalPath => "Signal Path",
            Owner::DiffPair => "Differential Pair",
            Owner::MatchedGroup => "Matched Group",
            Owner::NetClass => "Net Class",
        };
        let source = format!("the length record of {owner} {:?}", applied.source.name);
        out.push((applied.bound, applied.amount(), source));
    }
    for group in pcb.groups_of(c.member).filter(|g| g.enabled) {
        if group.in_time() != time {
            continue;
        }
        let matched = match_group(group, |m| meter.member(m));
        if matched.reference == Some(c.member) {
            // The member the others are matched against has nothing to be tuned to.
            continue;
        }
        let Some(row) = matched.rows.iter().find(|r| r.member == c.member) else {
            continue;
        };
        if let Some([lo, hi]) = row.window {
            let source = format!("Matched Group {:?}", group.name);
            out.push((Bound::Min, lo, source.clone()));
            out.push((Bound::Max, hi, source));
        }
    }
    out
}

/// Whether any limit in `time` applies to `c`.
fn bounded(pcb: &PcbDocument, meter: &Meter<'_>, c: &Candidate, time: bool) -> bool {
    !ends(pcb, meter, c, time).is_empty()
}

/// Whether a pattern aimed by `aim` at `candidates` tunes in time: a typed time, or any
/// time limit on a candidate.
fn tunes_in_time(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    candidates: &[Candidate],
    aim: &TuningAim,
) -> bool {
    match aim {
        TuningAim::Value { value } => value.is_time(),
        TuningAim::Rules | TuningAim::Member { .. } => {
            candidates.iter().any(|c| bounded(pcb, meter, c, true))
        }
    }
}

/// The aim worked out for a pattern, in the figure of the member it is shown for.
#[derive(Clone, Debug)]
pub(crate) struct Aimed {
    /// The member the figures are for.
    pub member: Member,
    pub name: String,
    pub time: bool,
    /// The member's figure now.
    pub current: i64,
    /// The aim.
    pub aim: i64,
    /// The window, either end left out where nothing sets it.
    pub min: Option<i64>,
    pub max: Option<i64>,
    /// The typed or member aim was outside the window and was brought inside it.
    pub clipped: bool,
    /// How much the Track's own figure must grow: nm, or fs in time.
    pub grow: f64,
    /// How much of the Track's added figure the member sees.
    pub share: f64,
    /// A figure it is worked out from has a Manhattan estimate in it: the member's, or with
    /// One Track on either Net's.
    pub estimated: bool,
}

impl Aimed {
    pub(crate) fn tagged(&self, v: i64) -> Measurement {
        tagged(v, self.time)
    }
}

/// A figure for a message: mm for a length, ps for a time.
pub(crate) fn show(v: i64, time: bool) -> String {
    if time {
        format!("{:.3} ps", v as f64 / 1e3)
    } else {
        format!("{:.4} mm", v as f64 / 1e6)
    }
}

fn title(c: &Candidate) -> String {
    format!("{} {:?}", c.member.kind.title(), c.lengths.name)
}

/// Whether working out an aim refuses what a pattern can't be laid for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum For {
    /// A pattern about to be laid: a member over its window or at its aim is refused.
    Laying,
    /// A placed pattern's figures, whatever they are.
    Showing,
}

/// The aim of placed `pattern`, worked out as when it was laid, with its member's figure as
/// it is now: over the window or past the aim too. An error where it no longer has an aim
/// (its rule or member is gone).
pub(crate) fn placed(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    pattern: &TuningPattern,
) -> Result<Aimed, CommandError> {
    let track = (pattern.segments.first())
        .and_then(|s| pcb.track(*s))
        .ok_or_else(|| CommandError::rejected("the pattern has no segment left"))?;
    if pattern.one_track {
        return skew_for(
            pcb,
            meter,
            track,
            &pattern.aim,
            pattern.member,
            For::Showing,
        );
    }
    let members = members_of(pcb, meter, pattern);
    let narrow = pattern.member;
    aim_among(
        pcb,
        meter,
        track,
        members,
        &pattern.aim,
        narrow,
        For::Showing,
    )
}

/// Every measured member placed `pattern` tunes, with its name: what it may be narrowed to.
pub(crate) fn members_named(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    pattern: &TuningPattern,
) -> Vec<(Member, String)> {
    (members_of(pcb, meter, pattern).into_iter())
        .map(|c| (c.member, c.lengths.name))
        .collect()
}

/// Works out the aim for a pattern on `track`, narrowed to `narrow` if given.
pub(crate) fn aim(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    track: &Track,
    aim: &TuningAim,
    narrow: Option<Member>,
) -> Result<Aimed, CommandError> {
    aim_among(
        pcb,
        meter,
        track,
        members_through(pcb, meter, track),
        aim,
        narrow,
        For::Laying,
    )
}

/// Works out the aim for a pair pattern on `track` and `partner`, narrowed to `narrow`
/// if given: the pair's average first.
pub(crate) fn aim_body(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    track: &Track,
    partner: &Track,
    aim: &TuningAim,
    narrow: Option<Member>,
) -> Result<Aimed, CommandError> {
    let candidates = members_of_body(pcb, meter, track, partner);
    aim_among(pcb, meter, track, candidates, aim, narrow, For::Laying)
}

/// Works out the aim for One Track on `track`, a pair member, tuned against its partner:
/// the aim is the partner's Signal Length
/// (its delay where `skew.max` is a time), and the window `skew.max` either side of it.
/// The longer Track is refused: a pattern only adds.
pub(crate) fn skew(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    track: &Track,
    aim: &TuningAim,
    narrow: Option<Member>,
) -> Result<Aimed, CommandError> {
    skew_for(pcb, meter, track, aim, narrow, For::Laying)
}

/// [`skew`], for a pattern to lay or a placed one's figures.
fn skew_for(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    track: &Track,
    aim: &TuningAim,
    narrow: Option<Member>,
    purpose: For,
) -> Result<Aimed, CommandError> {
    let net_name = |id: Uuid| pcb.net(id).map(|n| n.name.clone()).unwrap_or_default();
    let Some(net) = track.net else {
        return Err(CommandError::rejected(
            "the Track is on no Net, so nothing measures it",
        ));
    };
    let Some(pair) = crate::rules::pair::pair_of(pcb, Some(net)) else {
        return Err(CommandError::rejected(format!(
            "One Track tunes a pair member against its partner, and Net {:?} is in no \
             Differential Pair: turn One Track off to tune the Track",
            net_name(net)
        )));
    };
    let other = pair.other(net);
    let own = Member {
        kind: MemberKind::Net,
        id: net,
    };
    if let Some(member) = narrow
        && member != own
    {
        return Err(CommandError::invalid_params(
            "/member",
            "with One Track on, the pattern tunes the Track's own Net against its partner",
        ));
    }
    let limit = skew_limit(pcb, pair);
    let time = match aim {
        TuningAim::Value { value } => value.is_time(),
        TuningAim::Rules | TuningAim::Member { .. } => limit.is_some_and(|l| l.is_time()),
    };
    let unit = if time { "delay" } else { "Signal Length" };
    let lengths_of = |id: Uuid| {
        meter.member(Member {
            kind: MemberKind::Net,
            id,
        })
    };
    let estimated = [net, other].map(|n| lengths_of(n).is_some_and(|l| l.incomplete));
    let figure_of = |id: Uuid| -> Result<i64, CommandError> {
        match lengths_of(id) {
            Some(l) if l.unmeasured.is_none() => figure(&l, time).ok_or_else(|| {
                CommandError::rejected(format!(
                    "the {unit} of Net {:?} can't be worked out, so it can't be tuned in time",
                    net_name(id)
                ))
            }),
            _ => Err(CommandError::rejected(format!(
                "pair {:?} has a Net with more than two Pads, so `skew` does not measure \
                 it: tune it through its two Signal Paths and their Matched Group, not with \
                 One Track",
                pair.name
            ))),
        }
    };
    let (current, partner) = (figure_of(net)?, figure_of(other)?);
    if purpose == For::Laying && current > partner {
        return Err(CommandError::rejected(format!(
            "Net {:?} is the longer Track of pair {:?}, by {}: a pattern only adds, so tune \
             Net {:?}, its partner",
            net_name(net),
            pair.name,
            show(current - partner, time),
            net_name(other)
        )));
    }
    let (min, max) = match limit {
        Some(l) if l.is_time() == time => (Some(partner - amount(l)), Some(partner + amount(l))),
        Some(l) => {
            // The limit is in the other unit: how far this Net's figure in that unit may
            // still go, as growth of the one tuned, at the Track's own delay per length.
            let measured = |id| lengths_of(id).and_then(|m| figure(&m, !time));
            let speed = (meter.track_speed(net, track.layer, middle(track))).filter(|s| *s > 0.0);
            match (measured(net), measured(other), speed) {
                (Some(own), Some(their), Some(speed)) => {
                    let per = if time { speed } else { 1.0 / speed };
                    let end = |v: i64| current + ((v - own) as f64 * per).round() as i64;
                    (Some(end(their - amount(l))), Some(end(their + amount(l))))
                }
                _ => (None, None),
            }
        }
        None => (None, None),
    };
    let typed = |value: i64| -> (i64, bool) {
        let clipped = value
            .max(min.unwrap_or(i64::MIN))
            .min(max.unwrap_or(i64::MAX));
        (clipped, clipped != value)
    };
    let (aim_figure, clipped) = match aim {
        TuningAim::Rules => (partner, false),
        TuningAim::Value { value } => typed(amount(*value)),
        TuningAim::Member { kind, id } => {
            let m = Member {
                kind: *kind,
                id: *id,
            };
            let Some(lengths) = meter.member(m) else {
                return Err(CommandError::invalid_params(
                    "/aim/id",
                    format!("no {} has UUID {id}", kind.title()),
                ));
            };
            let Some(f) = figure(&lengths, time) else {
                return Err(CommandError::rejected(format!(
                    "{} {:?} has no {unit} to aim at",
                    kind.title(),
                    lengths.name
                )));
            };
            typed(f)
        }
    };
    let grow = (aim_figure - current) as f64;
    if purpose == For::Laying && grow <= 0.0 {
        return Err(CommandError::rejected(format!(
            "Net {:?} is already at {}, which reaches its aim of {}: a pattern only adds",
            net_name(net),
            show(current, time),
            show(aim_figure, time)
        )));
    }
    Ok(Aimed {
        member: own,
        name: net_name(net),
        time,
        current,
        aim: aim_figure,
        min,
        max,
        clipped,
        grow,
        share: 1.0,
        estimated: estimated.contains(&true),
    })
}

/// Works out the aim among `candidates`, the members a pattern on `track` tunes.
fn aim_among(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    track: &Track,
    mut candidates: Vec<Candidate>,
    aim: &TuningAim,
    narrow: Option<Member>,
    purpose: For,
) -> Result<Aimed, CommandError> {
    if candidates.is_empty() {
        let name = track
            .net
            .and_then(|n| pcb.net(n))
            .map(|n| n.name.clone())
            .unwrap_or_default();
        return Err(CommandError::rejected(format!(
            "Net {name:?} has no measured member through this Track: a Net with more than \
             two Pads is measured only through a Signal Path, so make one between two of \
             its Pads (`pcb.signal_path.add`, or `pcb.signal_path.create_between` for \
             several) and tune that"
        )));
    }
    if let Some(member) = narrow {
        candidates.retain(|c| c.member == member);
        if candidates.is_empty() {
            return Err(CommandError::invalid_params(
                "/member",
                "that member is not measured, or its route does not run through the Track",
            ));
        }
    }
    let time = tunes_in_time(pcb, meter, &candidates, aim);
    let primary = candidates
        .iter()
        .position(|c| bounded(pcb, meter, c, time))
        .unwrap_or(0);
    let unit = if time { "delay" } else { "Signal Length" };
    // The window, as growth of the Track's figure.
    let mut low: Option<End> = None;
    let mut high: Option<End> = None;
    for c in &candidates {
        let Some(f) = figure(&c.lengths, time) else {
            return Err(CommandError::rejected(format!(
                "the {unit} of {} can't be worked out, so it can't be tuned in time",
                title(c)
            )));
        };
        for (bound, value, source) in ends(pcb, meter, c, time) {
            let grow = (value - f) as f64 / c.share;
            match bound {
                Bound::Min => {
                    if low.as_ref().is_none_or(|e| grow > e.grow) {
                        low = Some(End { grow, source });
                    }
                }
                Bound::Max => {
                    if purpose == For::Laying && value < f {
                        return Err(CommandError::rejected(format!(
                            "{} is already {} over its window, which {source} sets: a \
                             pattern only adds, so shorten it by resizing or removing a \
                             pattern or by routing again",
                            title(c),
                            show(f - value, time)
                        )));
                    }
                    if high.as_ref().is_none_or(|e| grow < e.grow) {
                        high = Some(End { grow, source });
                    }
                }
            }
        }
    }
    let p = &candidates[primary];
    let current = figure(&p.lengths, time).unwrap_or(0);
    let in_figure = |grow: f64| current + (grow * p.share).round() as i64;
    let window = match (&low, &high) {
        (Some(lo), Some(hi)) if lo.grow > hi.grow => None,
        _ => Some((
            low.as_ref().map(|e| in_figure(e.grow)),
            high.as_ref().map(|e| in_figure(e.grow)),
        )),
    };
    let (min, max) = window.unwrap_or((None, None));
    let typed = |value: i64| -> (i64, bool) {
        let clipped = value
            .max(min.unwrap_or(i64::MIN))
            .min(max.unwrap_or(i64::MAX));
        (clipped, clipped != value)
    };
    let (aim_figure, clipped) = match aim {
        TuningAim::Rules => match (&low, &high, min, max) {
            (Some(lo), Some(hi), _, _) if lo.grow > hi.grow => {
                return Err(CommandError::rejected(format!(
                    "there is no window: {} sets a minimum above the maximum {} sets; give a \
                     typed aim",
                    lo.source, hi.source
                )));
            }
            (_, _, Some(lo), Some(hi)) => ((lo + hi) / 2, false),
            (_, _, Some(lo), None) => (lo, false),
            (_, _, None, Some(hi)) => (hi, false),
            _ => {
                return Err(CommandError::rejected(format!(
                    "no `length` record or Matched Group covers {}, so there is no window to \
                     aim at: give a typed aim, `{{mode: value, value}}`, such as \"{}\"",
                    title(p),
                    if time { "50ps" } else { "25mm" }
                )));
            }
        },
        TuningAim::Value { value } => typed(amount(*value)),
        TuningAim::Member { kind, id } => {
            let other = Member {
                kind: *kind,
                id: *id,
            };
            let Some(lengths) = meter.member(other) else {
                return Err(CommandError::invalid_params(
                    "/aim/id",
                    format!("no {} has UUID {id}", kind.title()),
                ));
            };
            let Some(f) = figure(&lengths, time) else {
                return Err(CommandError::rejected(format!(
                    "{} {:?} has no {unit} to aim at",
                    kind.title(),
                    lengths.name
                )));
            };
            typed(f)
        }
    };
    let grow = (aim_figure - current) as f64 / p.share;
    if purpose == For::Laying && grow <= 0.0 {
        return Err(CommandError::rejected(format!(
            "{} is already at {}, which reaches its aim of {}: a pattern only adds",
            title(p),
            show(current, time),
            show(aim_figure, time)
        )));
    }
    Ok(Aimed {
        member: p.member,
        name: p.lengths.name.clone(),
        time,
        current,
        aim: aim_figure,
        min,
        max,
        clipped,
        grow,
        share: p.share,
        estimated: p.lengths.incomplete,
    })
}
