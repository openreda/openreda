//! A pair route's width and gap.
//!
//! - [`limits`]: the pair's width and gap ranges on a Layer. The width is the `diff_pair`
//!   rule's `width` where a record sets it, else the Nets' `track_width`; the gap its
//!   `gap`, else the clearance between the two Nets.
//! - [`sized_in`]: the width and gap a route takes on a Layer from the two modes (`3` and
//!   `Shift+6`), the last typed values (`user`) and what a start on an existing pair
//!   picked up. Each is clipped to that Layer's limits, so a Layer change resolves both
//!   again. No Net routing memory is read: a pair remembers nothing.
//! - [`next_mode`] steps a mode as `3` does in the Track Tool, skipping a limit that is not
//!   set and an empty `user`; [`clip`] brings a typed value inside the limits.
//! - [`picked`]: a start on a Track end or in a coupled stretch takes that pair's width
//!   and gap there.
//! - [`resize`]: the pair in flight laid again at a new width and gap.

use reda_model::geom::{Nm, Point};
use reda_model::{DiffPair, Limit, PcbDocument, RuleField, Uuid};

use super::{PairRoute, PairSettings, PairStart, StartKind, fitting, heading, rails};
use crate::copper::Copper;
use crate::route::WidthMode;
use crate::rules::SizeRange;

/// What a pair route's width and gap follow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PairSizing {
    /// `pcb.route.pair_width_mode` (`3`).
    pub width_mode: WidthMode,
    /// `pcb.route.pair_gap_mode` (`Shift+6`).
    pub gap_mode: WidthMode,
    /// The last typed width, which `user` means; `None` leaves `user` empty.
    pub user_width: Option<Nm>,
    /// The last typed gap.
    pub user_gap: Option<Nm>,
    /// The width a start on an existing pair took (`pcb.route.pickup_width`): it wins over
    /// the mode until the mode or Layer changes.
    pub picked_width: Option<Nm>,
    /// The gap such a start took.
    pub picked_gap: Option<Nm>,
}

/// A pair's width and gap ranges on one Layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairLimits {
    pub width: SizeRange,
    pub gap: SizeRange,
}

/// The pair's width and gap ranges on `layer`. The width range is the stricter of its two
/// Nets' (the wider `min` and `preferred`, the narrower `max`), each Net's from the
/// `diff_pair` rule's `width` where a record sets it, else its `track_width`. The gap is
/// the rule's `gap`, with the clearance between the two Nets standing in for a `min` or
/// `preferred` it does not set.
/// Inside `areas`, highest rank first.
pub fn limits_in(pcb: &PcbDocument, pair: &DiffPair, layer: Uuid, areas: &[Uuid]) -> PairLimits {
    let [p, n] = [pair.positive, pair.negative]
        .map(|net| crate::rules::net_rules_in(pcb, Some(net), Some(layer), areas).track_width);
    let width = SizeRange {
        min: p.min.max(n.min),
        preferred: p.preferred.max(n.preferred),
        max: match (p.max, n.max) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        },
    };
    let rule = |field| {
        crate::rules::pair::pair_value_in(pcb, pair, Some(layer), areas, field)
            .and_then(|s| s.value.length())
    };
    let clearance = || {
        crate::rules::clearance_between_in(
            pcb,
            Some(pair.positive),
            Some(pair.negative),
            Some(layer),
            areas,
        )
        .unwrap_or(Nm::ZERO)
    };
    let gap = SizeRange {
        min: rule(RuleField::GapMin).or_else(|| Some(clearance())),
        preferred: rule(RuleField::GapPreferred).unwrap_or_else(clearance),
        max: rule(RuleField::GapMax),
    };
    PairLimits { width, gap }
}

/// The value `mode` gives in `range`: `None` for a limit that is not set or an empty
/// `user`. `user` is clipped into the range.
pub fn mode_value(range: &SizeRange, mode: WidthMode, user: Option<Nm>) -> Option<Nm> {
    match mode {
        WidthMode::Min => range.min,
        WidthMode::Preferred => Some(range.default_size()),
        WidthMode::Max => range.max,
        WidthMode::User => user.map(|v| range.clip(v)),
    }
}

/// The mode in force: `mode`, or `preferred` where `mode` gives no value.
pub fn mode_in_force(range: &SizeRange, mode: WidthMode, user: Option<Nm>) -> WidthMode {
    if mode_value(range, mode, user).is_some() {
        mode
    } else {
        WidthMode::Preferred
    }
}

const MODES: [WidthMode; 4] = [
    WidthMode::Min,
    WidthMode::Preferred,
    WidthMode::Max,
    WidthMode::User,
];

/// The mode `3` or `Shift+6` goes to after `mode`: `min`, `preferred`, `max`, `user`,
/// skipping a limit that is not set and an empty `user`.
pub fn next_mode(range: &SizeRange, mode: WidthMode, user: Option<Nm>) -> WidthMode {
    let at = MODES.iter().position(|m| *m == mode).expect("a mode");
    (1..=MODES.len())
        .map(|i| MODES[(at + i) % MODES.len()])
        .find(|m| mode_value(range, *m, user).is_some())
        .unwrap_or(WidthMode::Preferred)
}

/// A typed `value` clipped to `range`'s `min` and `max`, with the limit it hit.
pub fn clip(range: &SizeRange, value: Nm) -> (Nm, Option<Limit>) {
    match range.breach(value) {
        Some((limit, at)) => (at, Some(limit)),
        None => (value, None),
    }
}

/// The least gap the rules allow between `pair`'s Tracks on `layer` inside `areas`; none,
/// 0, for a pair that is gone.
pub fn least_gap(pcb: &PcbDocument, pair: Uuid, layer: Uuid, areas: &[Uuid]) -> Nm {
    (pcb.diff_pair(pair))
        .and_then(|pair| limits_in(pcb, pair, layer, areas).gap.min)
        .unwrap_or(Nm::ZERO)
}

/// The width and gap a pair route takes on `layer`: what a start picked up, else each
/// mode's value (an empty one reads as `preferred`), clipped to the Layer's limits.
/// Inside the Rule Areas `areas`: at `preferred` the area's preferred values, and a
/// chosen (or picked up) value clipped into the area's range.
pub fn sized_in(
    pcb: &PcbDocument,
    pair: &DiffPair,
    layer: Uuid,
    areas: &[Uuid],
    s: &PairSizing,
) -> (Nm, Nm) {
    let limits = limits_in(pcb, pair, layer, areas);
    let one = |range: &SizeRange, picked: Option<Nm>, mode, user| {
        picked
            .map(|v| range.clip(v))
            .or_else(|| mode_value(range, mode, user))
            .unwrap_or_else(|| range.default_size())
    };
    (
        one(&limits.width, s.picked_width, s.width_mode, s.user_width),
        one(&limits.gap, s.picked_gap, s.gap_mode, s.user_gap),
    )
}

/// What a start on an existing pair picks up there: the width of the Tracks it starts on
/// (the wider), and the gap between them where they are coupled. `(None, None)` for a
/// start on Pads, Vias or Ratsnest lines.
pub fn picked(pcb: &PcbDocument, start: &PairStart) -> (Option<Nm>, Option<Nm>) {
    if !matches!(start.kind, StartKind::TrackEnd | StartKind::Split) {
        return (None, None);
    }
    let tracks: Vec<_> = start
        .split
        .map_or_else(|| start.objects.clone(), |s| s.to_vec())
        .into_iter()
        .filter_map(|t| pcb.track(t))
        .collect();
    let width = tracks.iter().map(|t| t.width).max();
    let gap = pcb.diff_pair(start.pair).and_then(|pair| {
        tracks
            .iter()
            .filter_map(|t| crate::diff_pair::gap_beside(pcb, pair, t))
            .min_by(f64::total_cmp)
            .map(|g| Nm(g.round() as i64))
    });
    (width, gap)
}

/// The pair in flight `r` laid again at `width` and `gap`. Its run keeps its centreline;
/// the Lead-ins are fitted again for the new pitch, the shortest that fits, and the run
/// starts where they meet it. Where none meets it before the run's first corner, the old
/// Lead-ins are kept and joined to the moved Tracks.
pub fn resize(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    width: Nm,
    gap: Nm,
    s: &PairSettings,
) -> PairRoute {
    let mut out = PairRoute {
        width,
        gap,
        ..r.clone()
    };
    let (Some(first), [start, next, ..]) = (r.first, r.centre.as_slice()) else {
        return out;
    };
    let way = heading(&r.centre);
    let along = |p: Point| {
        (p.x.0 - start.x.0) as i128 * way.0 as i128 + (p.y.0 - start.y.0) as i128 * way.1 as i128
    };
    let limit = along(*next);
    let found: Vec<rails::LeadIns> =
        rails::lead_ins(r.starts, way, s.corner, out.spacing(), Some(first))
            .into_iter()
            .filter(|l| along(l.centre) < limit)
            .collect();
    if let Some(lead) = fitting(copper, pcb, &out, found) {
        out.centre[0] = lead.centre;
        out.lead_ins = lead.paths;
    }
    out
}
