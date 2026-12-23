//! What the Tuning Tool works out as it places a pattern:
//! the Track its first click picks and what that Track's members aim at ([`pick`]), the
//! route the pattern may run along ([`space`]), the point on it the cursor stands for
//! ([`Picked::nearest`]), and the pattern laid from the click to there ([`grow`]).
//!
//! [`grow`] lays exactly what `pcb.tuning.add` commits for the same stretch, settings and
//! `clip_to_aim`, without touching the board. What it costs per move is the stretch and
//! its copper only: the members, their window and the aim are worked out once, at the
//! click, so a move never reads the whole board.

use reda_command::CommandError;
use reda_model::geom::{Nm, Point, Vertex};
use reda_model::{
    Member, PcbDocument, Track, TrackGeometry, TuningAim, TuningPattern, TuningSettings, Uuid,
};

use super::aim::{aim, aim_body, skew};
use super::pair::Body;
use super::plan::Prepared;
use super::stretch::{nearest_on, on_track, onto_track, reach, whole_stretch};
use crate::length::Meter;
use crate::length::gauge::{self, Gauge};
use crate::length::rules::figure;

/// What a pattern on the picked Track aims at, in the figure of the member it is shown
/// for: nm of Signal Length, or fs of delay when it tunes in time.
#[derive(Clone, Debug, PartialEq)]
pub struct Aim {
    /// The member the figures are for: the narrowed one, else the first through the Track
    /// that a rule or group covers.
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
    /// A typed or member aim was outside the window and was brought inside it.
    pub clipped: bool,
    /// How much of the Track's added copper the member sees: 1, or ½ for a pair.
    pub share: f64,
    /// Some stretch of the member is unrouted: its figure holds a Manhattan estimate.
    pub estimated: bool,
}

/// The Track the first click picked, and what a pattern on it aims at.
#[derive(Clone, Debug, PartialEq)]
pub struct Picked {
    pub track: Track,
    pub net: Uuid,
    /// Where the pattern starts: the click, on the Track's centreline.
    pub from: Point,
    pub aim: Aim,
    /// What the member's figure gains per nm of copper: 1 in length, the Track's speed
    /// at the click in time.
    pub gain: f64,
    /// The member's gauge as `pcb.length.report` reads it, when a rule or group covers
    /// it: the window's ends with what sets each, and a second line in the other unit.
    pub gauge: Option<Gauge>,
    /// The Net's own clearance on the Track's Layer: the least `space`.
    pub clearance: Nm,
    /// Every measured member whose route runs through the Track, with its name: what
    /// the pattern may be narrowed to.
    pub members: Vec<(Member, String)>,
    /// On a coupled stretch of a pair, with One Track off: the body both Tracks fold as.
    pub body: Option<Body>,
    /// One Track: the Track alone, tuned against its pair partner for skew.
    pub one_track: bool,
    /// On a pair member: the pair's two Nets' figures now, for the skew.
    pub skew: Option<PairSkew>,
}

/// A pair's skew as the Tuning Tool shows it on the Routing Bar: each Net's figure, in the
/// unit of `skew.max` (or of the figure tuned, with no limit).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PairSkew {
    pub time: bool,
    /// The picked Track's Net's figure, then its partner's.
    pub figures: [i64; 2],
    /// `skew.max`, where a record sets one.
    pub max: Option<i64>,
    /// What a figure gains per nm of copper on the picked Track's Layer: 1 in length, its
    /// delay in time, whichever unit the pattern is aimed in.
    pub gain: f64,
}

impl PairSkew {
    /// The skew with `added` nm more copper on each Net (the picked one's, then its
    /// partner's).
    pub fn with(&self, added: [f64; 2]) -> i64 {
        let added = added.map(|nm| (nm * self.gain).round() as i64);
        ((self.figures[0] + added[0]) - (self.figures[1] + added[1])).abs()
    }
}

/// Picks Track `track` at `at` for a pattern aimed by `aim_mode`, narrowed to `member`
/// when given. Refuses as `pcb.tuning.add` would: a pattern's segment, a locked or arc
/// Track, a Track on no Net or no measured member, a member over its window or already at
/// its aim, and no window without a typed aim.
///
/// With `one_track` off, a click on a coupled stretch of a pair picks the pair's body and
/// aims at the pair's average; with it on, a pair member is aimed at its partner's figure.
pub fn pick(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    track: Uuid,
    at: Point,
    aim_mode: &TuningAim,
    member: Option<Member>,
    one_track: bool,
) -> Result<Picked, CommandError> {
    let track = pcb
        .track(track)
        .ok_or_else(|| {
            CommandError::invalid_params("/track", format!("no Track has UUID {track}"))
        })?
        .clone();
    if let Some(other) = pcb.pattern_of_track(track.uuid) {
        return Err(CommandError::rejected(format!(
            "the Track is a segment of Tuning Pattern {}: patterns can't overlap",
            other.uuid
        )));
    }
    if track.locked {
        return Err(CommandError::rejected(
            "the Track is locked: a locked Track can't be tuned",
        ));
    }
    let Some(net) = track.net else {
        return Err(CommandError::rejected(
            "the Track is on no Net, so nothing measures it",
        ));
    };
    let TrackGeometry::Line { from: s, to: e } = track.geometry else {
        return Err(CommandError::rejected(
            "a pattern starts and ends on a straight Track, and this Track is an arc",
        ));
    };
    let (from, _) = onto_track(at, (s, e), track.width, "/from")?;
    let body = if one_track {
        None
    } else {
        Body::find(pcb, copper, &track, from)?
    };
    let meter = Meter::new(pcb, copper);
    let aimed = match &body {
        Some(b) => {
            let partner = partner_track(pcb, b, from).ok_or_else(|| {
                CommandError::rejected("the partner's Track beside the click can't be found")
            })?;
            aim_body(pcb, &meter, &track, &partner, aim_mode, member)?
        }
        None if one_track => skew(pcb, &meter, &track, aim_mode, member)?,
        None => aim(pcb, &meter, &track, aim_mode, member)?,
    };
    let speed = (meter.track_speed(net, track.layer, from)).filter(|s| *s > 0.0);
    let gain = if aimed.time {
        speed.ok_or_else(|| {
            CommandError::rejected(
                "the delay per length of this Track can't be worked out, so it can't \
                     be tuned in time",
            )
        })?
    } else {
        1.0
    };
    let clearance = super::least_space(pcb, net, track.layer, from);
    let members = match &body {
        Some(b) => match partner_track(pcb, b, from) {
            Some(partner) => super::aim::members_of_body(pcb, &meter, &track, &partner),
            None => Vec::new(),
        },
        None => super::aim::members_through(pcb, &meter, &track),
    };
    let members = members
        .into_iter()
        .map(|c| (c.member, c.lengths.name))
        .collect();
    let pair_skew = pair_skew(pcb, &meter, net, speed);
    let gauge = if one_track {
        Some(skew_gauge(pcb, &aimed, net))
    } else {
        gauge::gauge(pcb, &meter, aimed.member)
    };
    Ok(Picked {
        net,
        from,
        gauge,
        aim: Aim {
            member: aimed.member,
            name: aimed.name,
            time: aimed.time,
            current: aimed.current,
            aim: aimed.aim,
            min: aimed.min,
            max: aimed.max,
            clipped: aimed.clipped,
            share: aimed.share,
            estimated: aimed.estimated,
        },
        gain,
        clearance,
        members,
        track,
        body,
        one_track,
        skew: pair_skew,
    })
}

/// The partner's straight Track square across from `from` on `body`.
fn partner_track(pcb: &PcbDocument, body: &Body, from: Point) -> Option<Track> {
    let c = body.across(from);
    pcb.tracks()
        .filter(|t| t.net == Some(body.nets[1]) && t.layer == body.layer)
        .filter_map(|t| match t.geometry {
            TrackGeometry::Line { from, to } => {
                let (q, _) = on_track(c, (from, to), Nm(body.pitch.0 + 2), "/from").ok()?;
                let d = ((q.x.0 - c.x.0) as f64).hypot((q.y.0 - c.y.0) as f64);
                Some((d, t))
            }
            TrackGeometry::Arc { .. } => None,
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, t)| t.clone())
}

/// The figures of `net`'s pair, for the skew: in the unit of `skew.max` (length with
/// none). `None` where `net` is in no pair or either Net has no figure.
/// `speed` is the delay per nm on the picked Track's Layer.
fn pair_skew(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    net: Uuid,
    speed: Option<f64>,
) -> Option<PairSkew> {
    let pair = crate::rules::pair::pair_of(pcb, Some(net))?;
    let other = pair.other(net);
    let limit = crate::rules::pair::pair_value(pcb, pair, None, reda_model::RuleField::SkewMax)
        .and_then(|s| s.value.measure());
    let time = limit.is_some_and(|l| l.is_time());
    let of = |id: Uuid| {
        meter
            .member(Member {
                kind: reda_model::MemberKind::Net,
                id,
            })
            .filter(|l| l.unmeasured.is_none())
            .and_then(|l| figure(&l, time))
    };
    Some(PairSkew {
        time,
        figures: [of(net)?, of(other)?],
        max: limit.map(crate::length::rules::amount),
        gain: if time { speed? } else { 1.0 },
    })
}

/// The gauge of One Track: the Net's figure against its partner's, the window `skew.max`
/// either side.
fn skew_gauge(pcb: &PcbDocument, aimed: &super::aim::Aimed, net: Uuid) -> Gauge {
    let pair = crate::rules::pair::pair_of(pcb, Some(net));
    let partner = pair.map(|p| p.other(net));
    let source = || gauge::Source::Skew {
        pair: pair.map(|p| p.name.clone()).unwrap_or_default(),
        partner: partner
            .and_then(|n| pcb.net(n))
            .map(|n| n.name.clone())
            .unwrap_or_default(),
    };
    let end = |v: Option<i64>| {
        v.map(|value| gauge::End {
            value,
            source: source(),
        })
    };
    Gauge {
        member: aimed.member,
        name: aimed.name.clone(),
        estimated: aimed.estimated,
        main: gauge::Scale {
            time: aimed.time,
            current: Some(aimed.current),
            min: end(aimed.min),
            max: end(aimed.max),
            lowest: aimed.min,
            highest: aimed.max,
            aim: Some(aimed.aim),
        },
        second: None,
    }
}

/// The gauge of a member no rule or group covers: its figure and a typed aim alone.
fn bare_gauge(member: Member, name: &str, time: bool, estimated: bool) -> Gauge {
    Gauge {
        member,
        name: name.to_owned(),
        estimated,
        main: gauge::Scale {
            time,
            current: None,
            min: None,
            max: None,
            lowest: None,
            highest: None,
            aim: None,
        },
        second: None,
    }
}

/// A placed pattern's member as it is now, against the pattern's aim: what its Properties
/// card shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    /// The figure now and the aim, on the member's gauge; `None` where the pattern no
    /// longer has an aim (its rule, group or member is gone).
    pub gauge: Option<Gauge>,
    /// Every measured member it tunes, with its name: what it may be narrowed to.
    pub members: Vec<(Member, String)>,
}

/// Reads placed `pattern` against its aim, as its rules and member are now.
pub fn placed(pcb: &PcbDocument, meter: &Meter<'_>, pattern: &TuningPattern) -> Placed {
    let gauge = super::aim::placed(pcb, meter, pattern).ok().map(|aimed| {
        if pattern.one_track {
            return skew_gauge(pcb, &aimed, pattern.net);
        }
        let mut g = gauge::gauge(pcb, meter, aimed.member)
            .filter(|g| g.main.time == aimed.time)
            .unwrap_or_else(|| bare_gauge(aimed.member, &aimed.name, aimed.time, aimed.estimated));
        g.main.current = Some(aimed.current);
        g.main.aim = Some(aimed.aim);
        g
    });
    Placed {
        gauge,
        members: super::aim::members_named(pcb, meter, pattern),
    }
}

/// The route a pattern on the picked Track may run along: its Tracks, and how far a
/// pattern of `settings` reaches either side of their centrelines, nm.
#[derive(Clone, Debug, PartialEq)]
pub struct Space {
    pub tracks: Vec<TrackGeometry>,
    pub reach: Nm,
}

/// The space a pattern of `settings` has on the picked Track: the Track alone for an
/// accordion, the route through plain joints for a trombone or a sawtooth, up to a Via,
/// a Pad or a branch, out to the amplitude or height (a trombone, which has none, to two
/// pitches).
pub fn space(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    picked: &Picked,
    settings: &TuningSettings,
) -> Space {
    let corners = settings.shape().follows_corners();
    let width = match &picked.body {
        Some(b) => Nm(b.pitch.0 + picked.track.width.0),
        None => picked.track.width,
    };
    let reach = match settings {
        TuningSettings::Accordion(s) => s.amplitude.max,
        TuningSettings::Sawtooth(s) => s.height.max,
        TuningSettings::Trombone(s) => Nm(2 * (s.space.0 + width.0)),
    };
    if let Some(b) = &picked.body {
        let range = if corners {
            0..b.centre.len() - 1
        } else {
            b.at..b.at + 1
        };
        return Space {
            tracks: range
                .map(|j| TrackGeometry::Line {
                    from: b.centre[j],
                    to: b.centre[j + 1],
                })
                .collect(),
            reach: Nm(reach.0 + width.0 / 2),
        };
    }
    Space {
        tracks: reach_of(pcb, copper, picked, corners)
            .into_iter()
            .map(|t| t.geometry)
            .collect(),
        reach: Nm(reach.0 + width.0 / 2),
    }
}

fn reach_of(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    picked: &Picked,
    corners: bool,
) -> Vec<Track> {
    reach(pcb, copper, &picked.track, corners)
}

impl Picked {
    /// The point of the route a pattern of `settings` may run along nearest `cursor`: on
    /// the picked Track for an accordion, on any straight Track of the route for a
    /// trombone or a sawtooth.
    pub fn nearest(
        &self,
        pcb: &PcbDocument,
        copper: &crate::Copper,
        settings: &TuningSettings,
        cursor: Point,
    ) -> Option<Point> {
        let corners = settings.shape().follows_corners();
        if let Some(b) = &self.body {
            return Some(b.nearest(cursor, corners));
        }
        nearest_on(&reach_of(pcb, copper, self, corners), cursor)
    }

    /// How much copper the aim asks for, nm.
    pub fn target(&self) -> f64 {
        (self.aim.aim - self.aim.current) as f64 / self.aim.share / self.gain
    }

    /// Whether the window in the other unit (a length rule beside a time rule) can't be
    /// met anywhere inside the window tuned to: the two windows, as copper added to the
    /// Track, don't meet.
    pub fn windows_disagree(&self) -> bool {
        let Some(second) = self.gauge.as_ref().and_then(|g| g.second.as_ref()) else {
            return false;
        };
        let Some(now) = second.current else {
            return false;
        };
        // Copper added to reach a figure: in the tuned unit through the speed, in the
        // other directly (a second line is a length).
        let tuned =
            |v: Option<i64>| v.map(|v| (v - self.aim.current) as f64 / self.aim.share / self.gain);
        let other = |v: Option<i64>| v.map(|v| (v - now) as f64 / self.aim.share);
        let lo = tuned(self.aim.min)
            .unwrap_or(f64::NEG_INFINITY)
            .max(other(second.min.as_ref().map(|e| e.value)).unwrap_or(f64::NEG_INFINITY));
        let hi = tuned(self.aim.max)
            .unwrap_or(f64::INFINITY)
            .min(other(second.max.as_ref().map(|e| e.value)).unwrap_or(f64::INFINITY));
        lo > hi
    }
}

/// A pattern laid from the click to a point of the route.
#[derive(Clone, Debug, PartialEq)]
pub struct Grown {
    /// Where it ends.
    pub to: Point,
    /// Its segments from the click to `to`.
    pub segments: Vec<TrackGeometry>,
    pub outline: Vec<Vertex>,
    /// The copper it adds over the straight stretch, nm.
    pub extra: f64,
    /// It landed on the aim.
    pub reached: bool,
    /// The member's figure with it, in the aim's unit: what `pcb.tuning.add` reports as
    /// reached, but for rounding to the nanometre.
    pub figure: i64,
    /// On a pair, the partner's segments.
    pub partner_segments: Option<Vec<TrackGeometry>>,
    /// On a pair member, the pair's skew with it, in the unit of `skew.max`.
    pub skew: Option<i64>,
}

impl Picked {
    /// The gauge with a pattern adding `extra` nm of copper (0 before one grows): the
    /// member's gauge as `pcb.length.report` reads it, its figure moved by the pattern and
    /// its aim the Tool's. A member nothing covers, tuned to a typed aim, gets a gauge of
    /// its figure and that aim alone.
    pub fn gauge_with(&self, extra: f64) -> Gauge {
        let a = &self.aim;
        let figure = a.current + (extra * self.gain * a.share).round() as i64;
        let mut g = (self.gauge.clone())
            .unwrap_or_else(|| bare_gauge(a.member, &a.name, a.time, a.estimated));
        g.main.current = Some(figure);
        g.main.aim = Some(a.aim);
        if let Some(second) = &mut g.second
            && let Some(now) = second.current
        {
            // A second line is a length beside a time rule: the copper itself, shared.
            second.current = Some(now + (extra * a.share).round() as i64);
        }
        g
    }
}

/// The pattern of `settings` from the click to `to` on the route, as `pcb.tuning.add`
/// would lay it with `clip_to_aim`: it stops at the aim, or with `clip_to_aim` off fills
/// the whole stretch. Refuses where `pcb.tuning.add` would.
pub fn grow(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    picked: &Picked,
    to: Point,
    settings: TuningSettings,
    clip_to_aim: bool,
) -> Result<Grown, CommandError> {
    if let Some(why) = settings.problem() {
        return Err(CommandError::invalid_params("/settings", why));
    }
    let track = &picked.track;
    let corners = settings.shape().follows_corners();
    let prepared = match &picked.body {
        Some(body) => {
            let walk = body.walk(pcb, copper, track, (body.across(picked.from), to), corners)?;
            Prepared::body(pcb, copper, track, body, walk, settings)?
        }
        None => {
            let stretch = whole_stretch(pcb, copper, track, (picked.from, to), corners)?;
            Prepared::new(pcb, copper, track, stretch, settings)?
        }
    };
    let target = if clip_to_aim {
        picked.target()
    } else {
        f64::INFINITY
    };
    let laid = prepared.lay(pcb, copper, track, target)?;
    let a = &picked.aim;
    // Each Net's added copper: the rails differ by what the corners give the outer one.
    let added = |segments: &[TrackGeometry], path: &[TrackGeometry]| {
        let total = |g: &[TrackGeometry]| g.iter().map(TrackGeometry::length).sum::<f64>();
        total(segments) - total(path)
    };
    let own = added(&laid.segments, &prepared.stretch.path);
    let partner = match (&prepared.body, &laid.partner) {
        (Some(b), Some(segments)) => added(segments, &b.partner.path),
        _ => 0.0,
    };
    let skew = picked.skew.map(|s| s.with([own, partner]));
    Ok(Grown {
        to,
        figure: a.current + (laid.extra * picked.gain * a.share).round() as i64,
        segments: laid.segments,
        outline: laid.outline,
        extra: laid.extra,
        reached: laid.reached,
        partner_segments: laid.partner,
        skew,
    })
}

/// The params of the `pcb.tuning.add` that commits the pattern of `settings` from the
/// click to `to`: every setting written out, as Commands never read the Tool's record.
pub fn add_params(
    picked: &Picked,
    to: Point,
    settings: &TuningSettings,
    aim: &TuningAim,
    member: Option<Member>,
    clip_to_aim: bool,
) -> serde_json::Value {
    let point = |p: Point| serde_json::json!({"x": p.x.0, "y": p.y.0});
    let mut params = serde_json::json!({
        "track": picked.track.uuid,
        "from": point(picked.from),
        "to": point(to),
        "shape": settings.shape(),
        "settings": settings,
        "aim": aim,
        "clip_to_aim": clip_to_aim,
    });
    if picked.one_track {
        params["one_track"] = serde_json::json!(true);
    }
    if let Some(member) = member {
        params["member"] = serde_json::json!(member);
    }
    params
}
