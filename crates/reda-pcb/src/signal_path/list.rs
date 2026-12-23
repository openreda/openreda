//! What the Board navigator's Signal Paths mode lists and `pcb.signal_path.list` returns:
//! one row per Signal Path with its
//! ends, its hops, the Nets of its chain, its Routed Length, Signal Length and delay with
//! the `length` limits and Matched Groups of `pcb.length.report`, what breaks it, its mark
//! and its Tuning Patterns.
//!
//! The figures are the report's own rows ([`crate::length::report::row`]), so the list,
//! the Properties card, the Matched Groups page and the report agree.

use reda_model::{Measurement, Member, MemberKind, PathEnd, PcbDocument, SignalPath, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Break, Which, breaks, end_net, nets, stretches_joined};
use crate::Copper;
use crate::length::Meter;
use crate::length::report::{ReportRow, row};
use crate::length::rules::MatchResult;

/// A path's mark: the worst of its problems.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PathMark {
    /// Nothing is wrong that the list can say.
    None,
    /// A stretch is unrouted, so its lengths are estimates and the length checks skip it.
    Incomplete,
    /// A figure is outside a limit that applies: a `length` limit or a Matched Group's
    /// window.
    Failing,
    /// An end or a hop no longer resolves: the path has no lengths.
    Broken,
}

impl PathMark {
    /// Whether Problems only keeps the row.
    pub fn is_problem(self) -> bool {
        self != PathMark::None
    }
}

/// One end of a path as the list gives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct EndRow {
    /// `{component, pad}` or `{via}`, as the path stores it.
    #[serde(flatten)]
    pub end: PathEnd,
    /// A Pad as `U1-6` (its Footprint's Designator, a hyphen and the Pad number), or
    /// `Via`. Left out when the end is gone: a deleted Via, or a Pad whose Component is
    /// gone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The Net it is on; left out when it is on none or gone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<Uuid>,
    /// The end no longer resolves; left out when it does.
    #[serde(default, skip_serializing_if = "is_false")]
    pub gone: bool,
}

/// One hop as the list gives it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct HopRow {
    /// The Component's Footprint instance on the board.
    pub component: Uuid,
    /// The Pad number the path enters by.
    pub from: String,
    /// The Pad number the path leaves by.
    pub to: String,
    /// The Footprint's Designator; left out when the Component is gone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub designator: Option<String>,
    /// The hop breaks the path: its Component or a Pad is gone, or its two Pads are on
    /// one Net. Left out while it holds.
    #[serde(default, skip_serializing_if = "is_false")]
    pub broken: bool,
}

/// One stretch of the chain: the Net between two ends or hops.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct StretchRow {
    /// Left out where the stretch's Net is unknown: its first end is gone or on no Net.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether copper joins the stretch's two ends; left out on a broken path, which is
    /// not judged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joined: Option<bool>,
}

/// One Signal Path as the list gives it.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PathRow {
    /// The path's report row: its id, name, Routed Length, Signal Length and delay,
    /// whether it is incomplete, the `length` limits that apply and its Matched Groups.
    #[serde(flatten)]
    pub report: ReportRow,
    pub start: EndRow,
    pub end: EndRow,
    /// The series Components crossed, in order: as many as the path has hops.
    pub hops: Vec<HopRow>,
    /// The chain's Nets in order, one per stretch (one more than the hops).
    pub nets: Vec<StretchRow>,
    /// Why the path is broken; left out while it holds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub breaks: Vec<Break>,
    pub mark: PathMark,
    /// The Tuning Patterns on the path's copper, by UUID.
    pub tuning: Vec<Uuid>,
}

impl PathRow {
    pub fn id(&self) -> Uuid {
        self.report.lengths.id
    }

    pub fn name(&self) -> &str {
        &self.report.lengths.name
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Every path on `pcb`, by name, measured with `meter`.
pub fn paths(pcb: &PcbDocument, copper: &Copper, meter: &Meter<'_>) -> Vec<PathRow> {
    let mut paths: Vec<&SignalPath> = pcb.signal_paths().collect();
    paths.sort_by(|a, b| crate::natural_cmp(&a.name, &b.name).then(a.uuid.cmp(&b.uuid)));
    paths
        .into_iter()
        .filter_map(|p| path(pcb, copper, meter, p))
        .collect()
}

/// `path`'s row.
pub fn path(
    pcb: &PcbDocument,
    copper: &Copper,
    meter: &Meter<'_>,
    path: &SignalPath,
) -> Option<PathRow> {
    let member = Member {
        kind: MemberKind::SignalPath,
        id: path.uuid,
    };
    let lengths = meter.member(member)?;
    let report = row(pcb, meter, member, lengths);
    let breaks = breaks(pcb, path);
    let gone = |which: Which| {
        breaks.iter().any(
            |b| matches!(b, Break::EndPadGone { end } | Break::EndViaGone { end } if *end == which),
        )
    };
    let start = end_row(pcb, &path.start, gone(Which::Start));
    let end = end_row(pcb, &path.end, gone(Which::End));
    let hops = path
        .hops
        .iter()
        .enumerate()
        .map(|(i, hop)| HopRow {
            component: hop.component,
            from: hop.from.clone(),
            to: hop.to.clone(),
            designator: pcb.footprint(hop.component).map(|f| f.designator.clone()),
            broken: breaks.iter().any(|b| match b {
                Break::HopComponentGone { hop } | Break::HopOneNet { hop } => *hop == i,
                Break::HopPadGone { hop, .. } => *hop == i,
                _ => false,
            }),
        })
        .collect();
    let joined = stretches_joined(copper, pcb, path);
    let nets = nets(pcb, path)
        .into_iter()
        .enumerate()
        .map(|(i, net)| StretchRow {
            net,
            name: net.and_then(|n| pcb.net(n)).map(|n| n.name.clone()),
            joined: joined.get(i).copied(),
        })
        .collect();
    let mark = mark(&report, !breaks.is_empty());
    let tracks = meter.route_tracks(member);
    let mut tuning: Vec<Uuid> = pcb
        .tuning_patterns()
        .filter(|t| t.all_segments().any(|s| tracks.contains(s)))
        .map(|t| t.uuid)
        .collect();
    tuning.sort();
    Some(PathRow {
        report,
        start,
        end,
        hops,
        nets,
        breaks,
        mark,
        tuning,
    })
}

fn end_row(pcb: &PcbDocument, end: &PathEnd, gone: bool) -> EndRow {
    let name = match end {
        PathEnd::Pad(p) => pcb
            .footprint(p.component)
            .map(|f| format!("{}-{}", f.designator, p.pad)),
        PathEnd::Via(v) => pcb.via(v.via).map(|_| "Via".to_owned()),
    };
    EndRow {
        end: end.clone(),
        name,
        net: end_net(pcb, end).flatten(),
        gone,
    }
}

/// The path's mark: broken where an end or hop is gone, failing where a check would fail
/// it, else incomplete while a stretch is unrouted. Limits and group windows are judged
/// only as the checks judge them: never on an incomplete or unmeasured figure.
fn mark(report: &ReportRow, broken: bool) -> PathMark {
    if broken {
        return PathMark::Broken;
    }
    let lengths = &report.lengths;
    let measured = !lengths.incomplete && lengths.unmeasured.is_none();
    let limit_fails = measured
        && report
            .limits
            .iter()
            .any(|l| l.margin.is_some_and(below_zero));
    let group_fails = report
        .groups
        .iter()
        .any(|g| g.enabled && matches!(g.result, MatchResult::Short | MatchResult::Long));
    if limit_fails || group_fails {
        PathMark::Failing
    } else if lengths.incomplete {
        PathMark::Incomplete
    } else {
        PathMark::None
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
