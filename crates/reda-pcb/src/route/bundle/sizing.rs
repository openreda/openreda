//! A Bundle's spacing and widths.
//!
//! - **Spacing.** Each gap is the least `clearance` allows between its two Nets (`rule`),
//!   or one value for every gap (`user`, or picked up), raised per gap to its Nets'
//!   clearance ([`gap`]); [`raised`] names the gaps that were.
//! - **Pickup.** When every start is a free Track end and the ends are parallel, the
//!   Bundle takes their spacing for this route ([`picked_spacing`]); a start on a Track
//!   end takes that Track's width.
//! - **Widths.** Each Track takes its own Net's width on the Layer ([`widths`]): what its
//!   start picked up, else its Net's remembered width, else the width mode's value for
//!   its Net. Once the mode is chosen during the route (`3`), every Track follows it;
//!   `user` is a width typed for the whole Bundle, clipped per Net, else the Net's
//!   remembered width. [`next_width_mode`] steps the mode as `3` does, skipping a mode no
//!   Track has a value for.
//! - **Pairs**. Both Nets of
//!   a Differential Pair whose starts are neighbours in the Bundle's order ride as one
//!   body ([`pairs_in`]): both Tracks at the pair's width, which the width mode steps
//!   through the pair's own `diff_pair` values ([`paired_widths`]), and the pair's own gap
//!   between them ([`pair_gap`]). The bundle spacing applies to its outer sides only.

use reda_model::geom::{Nm, Point};
use reda_model::{DiffPair, PcbDocument, TrackGeometry, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::BundleStart;
use crate::route::WidthMode;
use crate::route::pair::{self, PairSizing, StartKind};
use crate::rules::SizeRange;
use crate::rules::place::Place;

/// Where a Bundle's spacing comes from. Kept in `pcb.route.bundle_spacing.mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpacingMode {
    /// Each gap the least its two Nets' clearance allows.
    #[default]
    Rule,
    /// One value for every gap, raised where two Nets need more clearance.
    User,
}

/// What a Bundle's spacing and widths follow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BundleSizing {
    /// One spacing for every gap: the `user` value, or what the starts picked up. `None`
    /// is `rule`: each gap the least its Nets' clearance allows.
    pub spacing: Option<Nm>,
    /// `pcb.route.width_mode` (`3`).
    pub width_mode: WidthMode,
    /// A width typed for the whole Bundle: what `user` means, clipped per Net.
    pub user_width: Option<Nm>,
    /// `pcb.route.remember_per_net`: a Net's remembered width is where its Track starts,
    /// and its `user` where nothing was typed.
    pub remember: bool,
    /// `pcb.route.pickup_width`: a start on a Track end takes that Track's width.
    pub pickup: bool,
    /// The width mode was chosen during this route: every Track follows it, and neither
    /// a pickup nor a Net's memory leads any longer.
    pub mode_chosen: bool,
}

/// The edge-to-edge gap between Tracks of `a` and `b` side by side on `layer` inside the
/// Rule Areas `areas`: the least that `clearance`
/// allows between the two Nets there, or `spacing` where that is more.
pub fn gap_in(
    pcb: &PcbDocument,
    (a, b): (Uuid, Uuid),
    layer: Uuid,
    spacing: Option<Nm>,
    areas: &[Uuid],
) -> Nm {
    let rule = crate::rules::clearance_between_in(pcb, Some(a), Some(b), Some(layer), areas)
        .unwrap_or(Nm::ZERO);
    spacing.map_or(rule, |s| s.max(rule))
}

/// One gap of a Bundle in its order: the Tracks either side (by index) and the gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    pub left: usize,
    pub right: usize,
    pub gap: Nm,
}

/// The gaps between neighbours in `order` (Track indices, left first).
pub fn gaps(
    pcb: &PcbDocument,
    starts: &[BundleStart],
    order: &[usize],
    Place { layer, areas }: Place<'_>,
    spacing: Option<Nm>,
) -> Vec<Gap> {
    order
        .windows(2)
        .map(|w| Gap {
            left: w[0],
            right: w[1],
            gap: gap_in(
                pcb,
                (starts[w[0]].net, starts[w[1]].net),
                layer,
                spacing,
                areas,
            ),
        })
        .collect()
}

/// The gaps in `order` that a one-value `spacing` was raised at, because their two Nets
/// need more clearance: each at its raised value.
pub fn raised(
    pcb: &PcbDocument,
    starts: &[BundleStart],
    order: &[usize],
    Place { layer, areas }: Place<'_>,
    spacing: Nm,
) -> Vec<Gap> {
    gaps(pcb, starts, order, Place { layer, areas }, Some(spacing))
        .into_iter()
        .filter(|g| g.gap > spacing)
        .collect()
}

/// The Bundle's spacing as one figure: the `spacing` given, else the least of the rule's
/// gaps between neighbours in `order`, or between any two Tracks while there is no order
/// yet.
pub fn spacing_figure(
    pcb: &PcbDocument,
    starts: &[BundleStart],
    order: &[usize],
    Place { layer, areas }: Place<'_>,
    spacing: Option<Nm>,
) -> Nm {
    if let Some(s) = spacing {
        return s;
    }
    let between =
        |a: usize, b: usize| gap_in(pcb, (starts[a].net, starts[b].net), layer, None, areas);
    let least = if order.len() > 1 {
        order.windows(2).map(|w| between(w[0], w[1])).min()
    } else {
        (0..starts.len())
            .flat_map(|a| (a + 1..starts.len()).map(move |b| (a, b)))
            .map(|(a, b)| between(a, b))
            .min()
    };
    least.unwrap_or(Nm::ZERO)
}

/// The Track `start` starts on, when it is a Track end.
fn picked_track<'a>(pcb: &'a PcbDocument, start: &BundleStart) -> Option<&'a reda_model::Track> {
    (start.kind == StartKind::TrackEnd)
        .then(|| pcb.track(start.object))
        .flatten()
}

/// The spacing a Bundle from `starts` picks up: when every start is the free end of a
/// straight Track and the Tracks leave their ends in one direction, the least edge-to-edge
/// gap between neighbouring ends across that direction, to the whole nanometre under it.
/// `None` otherwise, and for ends that overlap.
pub fn picked_spacing(pcb: &PcbDocument, starts: &[BundleStart]) -> Option<Nm> {
    if starts.len() < 2 {
        return None;
    }
    // Each end, the way its Track leaves it (outward), and its width.
    let mut ends = Vec::with_capacity(starts.len());
    for s in starts {
        let track = picked_track(pcb, s)?;
        let TrackGeometry::Line { from, to } = track.geometry else {
            return None;
        };
        let other = if from == s.at { to } else { from };
        let way = ((s.at.x.0 - other.x.0) as f64, (s.at.y.0 - other.y.0) as f64);
        let len = way.0.hypot(way.1);
        if len == 0.0 {
            return None;
        }
        ends.push((s.at, (way.0 / len, way.1 / len), track.width));
    }
    let (_, (ux, uy), _) = ends[0];
    // Parallel and the same way: within a thousandth of a radian.
    if ends
        .iter()
        .any(|(_, (x, y), _)| (ux * y - uy * x).abs() > 1e-3 || ux * x + uy * y <= 0.0)
    {
        return None;
    }
    let origin: Point = ends[0].0;
    let mut across: Vec<(f64, Nm)> = ends
        .iter()
        .map(|(p, _, w)| {
            let (x, y) = ((p.x.0 - origin.x.0) as f64, (p.y.0 - origin.y.0) as f64);
            (-x * uy + y * ux, *w)
        })
        .collect();
    across.sort_by(|a, b| a.0.total_cmp(&b.0));
    let least = across
        .windows(2)
        .map(|w| (w[1].0 - w[0].0) - (w[0].1.0 + w[1].1.0) as f64 / 2.0)
        .fold(f64::MAX, f64::min);
    (least > 0.0).then(|| Nm(least.floor() as i64))
}

/// `net`'s `track_width` range on `layer`, inside the Rule Areas `areas`.
fn range(pcb: &PcbDocument, net: Uuid, layer: Uuid, areas: &[Uuid]) -> SizeRange {
    if areas.is_empty() {
        crate::rules::net_rules_on(pcb, Some(net), Some(layer)).track_width
    } else {
        crate::rules::track_width_range_in(pcb, Some(net), Some(layer), areas)
    }
}

/// `net`'s `min` width on `layer` inside the Rule Areas `areas`, where it has one.
pub fn min_width_in(pcb: &PcbDocument, net: Uuid, (layer, areas): (Uuid, &[Uuid])) -> Option<Nm> {
    range(pcb, net, layer, areas).min
}

/// The width `mode` gives a Track of `net` on `layer`: `None` for a limit its Net does
/// not set or an empty `user`.
fn mode_width(
    pcb: &PcbDocument,
    net: Uuid,
    (layer, areas): (Uuid, &[Uuid]),
    mode: WidthMode,
    s: &BundleSizing,
) -> Option<Nm> {
    let range = range(pcb, net, layer, areas);
    match mode {
        WidthMode::Min => range.min,
        WidthMode::Preferred => Some(range.default_size()),
        WidthMode::Max => range.max,
        WidthMode::User => s
            .user_width
            .or_else(|| {
                s.remember
                    .then(|| crate::route::memory::remembered_width(pcb, Some(net)))
                    .flatten()
            })
            .map(|w| range.clip(w)),
    }
}

/// The width of the Track from `start` on `layer`: what it picked up from the Track it
/// starts on, else its Net's remembered width, else the width mode's value (`preferred`
/// where the mode gives none); once the mode is chosen, the mode's value. Clipped to the
/// Net's limits on the Layer.
pub fn track_width(pcb: &PcbDocument, start: &BundleStart, layer: Uuid, s: &BundleSizing) -> Nm {
    track_width_in(pcb, start, (layer, &[]), s)
}

/// [`track_width`] inside the Rule Areas `areas`:
/// the width mode's value there, and a width picked up or remembered clipped into the
/// range there.
pub fn track_width_in(
    pcb: &PcbDocument,
    start: &BundleStart,
    (layer, areas): (Uuid, &[Uuid]),
    s: &BundleSizing,
) -> Nm {
    let range = range(pcb, start.net, layer, areas);
    if !s.mode_chosen {
        let picked = s
            .pickup
            .then(|| picked_track(pcb, start).map(|t| t.width))
            .flatten();
        let remembered = s
            .remember
            .then(|| crate::route::memory::remembered_width(pcb, Some(start.net)))
            .flatten();
        if let Some(w) = picked.or(remembered) {
            return range.clip(w);
        }
    }
    mode_width(pcb, start.net, (layer, areas), s.width_mode, s)
        .unwrap_or_else(|| range.default_size())
}

/// Every Track's width inside the Rule Areas `areas`, by start.
pub fn widths_in(
    pcb: &PcbDocument,
    starts: &[BundleStart],
    (layer, areas): (Uuid, &[Uuid]),
    s: &BundleSizing,
) -> Vec<Nm> {
    starts
        .iter()
        .map(|st| track_width_in(pcb, st, (layer, areas), s))
        .collect()
}

/// Whether `mode` gives any Track of `starts` a value of its own at `place`.
pub fn mode_offered(
    pcb: &PcbDocument,
    starts: &[BundleStart],
    place: Place<'_>,
    mode: WidthMode,
    s: &BundleSizing,
) -> bool {
    starts
        .iter()
        .any(|st| mode_width(pcb, st.net, (place.layer, place.areas), mode, s).is_some())
}

const MODES: [WidthMode; 4] = [
    WidthMode::Min,
    WidthMode::Preferred,
    WidthMode::Max,
    WidthMode::User,
];

/// The mode `3` goes to after `mode` for every Track: `min`, `preferred`, `max`, `user`,
/// skipping a mode that gives no Track a value.
pub fn next_width_mode(
    pcb: &PcbDocument,
    starts: &[BundleStart],
    place: Place<'_>,
    mode: WidthMode,
    s: &BundleSizing,
) -> WidthMode {
    let at = MODES.iter().position(|m| *m == mode).expect("a mode");
    (1..=MODES.len())
        .map(|i| MODES[(at + i) % MODES.len()])
        .find(|m| mode_offered(pcb, starts, place, *m, s))
        .unwrap_or(WidthMode::Preferred)
}

/// A Differential Pair riding inside a Bundle as one body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BundlePair {
    pub pair: Uuid,
    /// Its two Tracks, by index: the positive Net's first.
    pub tracks: [usize; 2],
    /// Its gap is more than the clearance between its two Nets (its `gap.min`) on the
    /// Layer the stretch runs on, so the gap is held exact, with none of the slack
    /// ([`super::BundleRoute::slack`]) that keeps `45_arc` arcs from measuring a hair
    /// under the clearance: as the pair Tool holds it.
    pub exact: bool,
}

/// The pairs that ride inside a Bundle from `starts` in `order` (Track indices, left
/// first): each Differential Pair both of whose Nets' starts are neighbours there. With
/// another Net's start between them, or only one of its Nets among the starts, there is
/// none, and each is an ordinary Track. Whether each is [`BundlePair::exact`] is read on
/// `layer` inside `areas`.
pub fn pairs_in(
    pcb: &PcbDocument,
    starts: &[BundleStart],
    order: &[usize],
    (layer, areas): (Uuid, &[Uuid]),
) -> Vec<BundlePair> {
    let mut out: Vec<BundlePair> = Vec::new();
    for w in order.windows(2) {
        let (a, b) = (w[0], w[1]);
        let Some(pair) = pcb.diff_pair_of_net(starts[a].net) else {
            continue;
        };
        let nets = (starts[a].net, starts[b].net);
        let tracks = if nets == (pair.positive, pair.negative) {
            [a, b]
        } else if nets == (pair.negative, pair.positive) {
            [b, a]
        } else {
            continue;
        };
        if out
            .iter()
            .all(|p| !p.tracks.contains(&a) && !p.tracks.contains(&b))
        {
            out.push(BundlePair {
                pair: pair.uuid,
                tracks,
                exact: exact(pcb, pair, (layer, areas)),
            });
        }
    }
    out
}

/// Whether `pair`'s gap on `layer` inside `areas` is more than the clearance between its
/// Nets there ([`BundlePair::exact`]).
pub fn exact(pcb: &PcbDocument, pair: &DiffPair, (layer, areas): (Uuid, &[Uuid])) -> bool {
    let clearance = crate::rules::clearance_between_in(
        pcb,
        Some(pair.positive),
        Some(pair.negative),
        Some(layer),
        areas,
    )
    .unwrap_or(Nm::ZERO);
    pair_gap(pcb, pair, (layer, areas)) > clearance
}

/// The gap between a pair's two Tracks inside a Bundle on `layer` inside `areas`: its own
/// preferred gap, by the pair Tool's rules.
pub fn pair_gap(pcb: &PcbDocument, pair: &DiffPair, (layer, areas): (Uuid, &[Uuid])) -> Nm {
    pair::sized_in(pcb, pair, layer, areas, &PairSizing::default()).1
}

/// The width both Tracks of `pair` take inside a Bundle from `starts` (its two) on
/// `layer` inside `areas`: until the mode is chosen, the wider of what its starts picked
/// up (clipped); else the width mode's value from the pair's own width range (its
/// `diff_pair` rule's `width`, else its Nets' `track_width`), a `user` width clipped into
/// it, and `preferred` where the mode gives none. A pair remembers no width.
pub fn pair_width(
    pcb: &PcbDocument,
    pair: &DiffPair,
    starts: [&BundleStart; 2],
    (layer, areas): (Uuid, &[Uuid]),
    s: &BundleSizing,
) -> Nm {
    let range = pair::limits_in(pcb, pair, layer, areas).width;
    if !s.mode_chosen
        && s.pickup
        && let Some(w) = starts
            .iter()
            .filter_map(|st| picked_track(pcb, st).map(|t| t.width))
            .max()
    {
        return range.clip(w);
    }
    pair::mode_value(&range, s.width_mode, s.user_width).unwrap_or_else(|| range.default_size())
}

/// The least width a pair's Tracks narrow to through a tight spot: its width range's
/// `min` on `layer` inside `areas`.
pub fn pair_min_width(
    pcb: &PcbDocument,
    pair: &DiffPair,
    (layer, areas): (Uuid, &[Uuid]),
) -> Option<Nm> {
    pair::limits_in(pcb, pair, layer, areas).width.min
}

/// [`widths_in`] with each Track of `pairs` at its pair's width ([`pair_width`]).
pub fn paired_widths(
    pcb: &PcbDocument,
    starts: &[BundleStart],
    pairs: &[BundlePair],
    (layer, areas): (Uuid, &[Uuid]),
    s: &BundleSizing,
) -> Vec<Nm> {
    let mut out = widths_in(pcb, starts, (layer, areas), s);
    for p in pairs {
        let Some(pair) = pcb.diff_pair(p.pair) else {
            continue;
        };
        let [a, b] = p.tracks;
        let w = pair_width(pcb, pair, [&starts[a], &starts[b]], (layer, areas), s);
        out[a] = w;
        out[b] = w;
    }
    out
}
