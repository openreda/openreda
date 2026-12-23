//! What `pcb.tuning.list` returns and the Board navigator shows as a Tuning Pattern's
//! child rows: each pattern's
//! id, shape, settings, Layer, the Net or pair it sits on, the length or delay it adds,
//! its aim and whether it is locked.
//!
//! A pattern has no name and no mode of its own: it is listed under whatever it tunes.
//! [`nets_of`] is the one answer to "which Nets does it sit on", which Nets mode and the
//! pair rows use, and [`PatternRow::paths`] the Signal Paths whose route its copper is on.

use std::collections::BTreeSet;

use reda_model::geom::Nm;
use reda_model::{
    Measurement, Member, MemberKind, PcbDocument, TuningAim, TuningPattern, TuningSettings,
    TuningShape, Uuid,
};
use schemars::JsonSchema;
use serde::Serialize;

use super::path::{Path, Seg, pt};
use crate::length::Meter;

/// One Tuning Pattern as the list gives it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct PatternRow {
    pub id: Uuid,
    pub shape: TuningShape,
    /// The shape's settings, every one written out.
    pub settings: TuningSettings,
    /// The copper Layer its segments are on.
    pub layer: Uuid,
    /// The Net it sits on.
    pub net: Uuid,
    pub net_name: String,
    /// The Differential Pair its Net is in; left out when it is in none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pair: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pair_name: Option<String>,
    /// What it adds to the copper it replaced: a length in nm, or, where it tunes in time,
    /// a delay in whole fs.
    pub adds: Measurement,
    /// How it is aimed, as stored: a `rules` or `member` aim is never a number.
    pub aim: TuningAim,
    /// The one member it tunes for, when narrowed; left out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member: Option<Member>,
    pub locked: bool,
    /// On a pair, the pair's other Net, whose Track folds with this one as one body; left
    /// out on one Track.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partner: Option<Uuid>,
    /// It tunes its Track alone against its pair partner, for skew; left out when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub one_track: bool,
    /// The Signal Paths whose route its copper is on, by UUID.
    pub paths: Vec<Uuid>,
}

/// The Nets `pattern` sits on: its own, and on a pair its partner's. A pattern is listed
/// under each in Nets mode.
pub fn nets_of(pattern: &TuningPattern) -> Vec<Uuid> {
    pattern.nets()
}

/// Every pattern on `pcb`, by the name of its Net, then by UUID.
pub fn patterns(pcb: &PcbDocument, meter: &Meter<'_>) -> Vec<PatternRow> {
    let routes: Vec<(Uuid, BTreeSet<Uuid>)> = pcb
        .signal_paths()
        .map(|p| {
            let member = Member {
                kind: MemberKind::SignalPath,
                id: p.uuid,
            };
            (p.uuid, meter.route_tracks(member))
        })
        .collect();
    let mut rows: Vec<PatternRow> = pcb
        .tuning_patterns()
        .map(|p| row(pcb, meter, &routes, p))
        .collect();
    rows.sort_by(|a, b| crate::natural_cmp(&a.net_name, &b.net_name).then(a.id.cmp(&b.id)));
    rows
}

/// The patterns `owner` lists: a Net's (those on it), a pair's (those on either Net) or a
/// path's (those on its route). `None` when `owner` is none of them.
pub fn of_owner(pcb: &PcbDocument, rows: &[PatternRow], owner: Uuid) -> Option<Vec<PatternRow>> {
    let keep: Box<dyn Fn(&PatternRow) -> bool> = if pcb.net(owner).is_some() {
        Box::new(move |r: &PatternRow| {
            pcb.tuning_pattern(r.id)
                .is_some_and(|p| nets_of(p).contains(&owner))
        })
    } else if let Some(pair) = pcb.diff_pair(owner) {
        let nets = [pair.positive, pair.negative];
        Box::new(move |r: &PatternRow| {
            pcb.tuning_pattern(r.id)
                .is_some_and(|p| nets_of(p).iter().any(|n| nets.contains(n)))
        })
    } else if pcb.signal_path(owner).is_some() {
        Box::new(move |r: &PatternRow| r.paths.contains(&owner))
    } else {
        return None;
    };
    Some(rows.iter().filter(|r| keep(r)).cloned().collect())
}

fn row(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    routes: &[(Uuid, BTreeSet<Uuid>)],
    p: &TuningPattern,
) -> PatternRow {
    let pair = crate::rules::pair::pair_of(pcb, Some(p.net));
    let paths = routes
        .iter()
        .filter(|(_, tracks)| p.all_segments().any(|s| tracks.contains(s)))
        .map(|(id, _)| *id)
        .collect();
    PatternRow {
        id: p.uuid,
        shape: p.shape,
        settings: p.settings,
        layer: p.layer,
        net: p.net,
        net_name: pcb.net(p.net).map(|n| n.name.clone()).unwrap_or_default(),
        pair: pair.map(|d| d.uuid),
        pair_name: pair.map(|d| d.name.clone()),
        adds: adds(pcb, meter, p),
        aim: p.aim,
        member: p.member,
        locked: p.locked,
        partner: p.partner.as_ref().map(|q| q.net),
        one_track: p.one_track,
        paths,
    }
}

/// What `p` adds: its segments' length less the path it replaced (on a pair, the average
/// of its two Nets', as the pair's figure grows); in time where it tunes in time, at the
/// delay per length of the path's middle, as `pcb.tuning.add` lays it.
fn adds(pcb: &PcbDocument, meter: &Meter<'_>, p: &TuningPattern) -> Measurement {
    let added = |segments: &[Uuid], path: &[reda_model::TrackGeometry]| -> (f64, Path) {
        let copper: f64 = segments
            .iter()
            .filter_map(|s| pcb.track(*s))
            .map(|t| t.geometry.length())
            .sum();
        let path = Path::new(path.iter().filter_map(Seg::of).collect());
        (copper - path.length, path)
    };
    let (own, path) = added(&p.segments, &p.path);
    if path.pieces.is_empty() {
        return Measurement::Length(Nm(own.round() as i64));
    }
    let extra = match &p.partner {
        Some(q) => (own + added(&q.segments, &q.path).0) / 2.0,
        None => own,
    };
    let time = super::aim::pattern_in_time(pcb, meter, p);
    let speed = time
        .then(|| meter.track_speed(p.net, p.layer, pt(path.at(path.length / 2.0))))
        .flatten();
    match speed {
        Some(fs_per_nm) => Measurement::Delay((extra * fs_per_nm).round() as i64),
        None => Measurement::Length(Nm(extra.round() as i64)),
    }
}
