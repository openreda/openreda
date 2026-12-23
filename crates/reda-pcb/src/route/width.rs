//! The routing width: where it starts, the width modes (`3`), the chooser's list
//! (`Shift+W`) and clipping to the Net's limits.

use std::collections::BTreeSet;

use reda_model::geom::{Nm, Point};
use reda_model::{Limit, PcbDocument, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::copper::{Copper, Item};
use crate::rules::{net_rules, net_rules_in};

/// Which of the Net's widths a route takes. Kept in `pcb.route.width_mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WidthMode {
    Min,
    #[default]
    Preferred,
    Max,
    /// The Net's remembered width (`pcb.route.remember_per_net` on, where it exists only
    /// on a Net that has one), or with that off the last value chosen in the chooser.
    User,
}

const MODES: [WidthMode; 4] = [
    WidthMode::Min,
    WidthMode::Preferred,
    WidthMode::Max,
    WidthMode::User,
];

/// The width `mode` gives on `net`: `None` for an absent limit or an empty `user`.
pub fn mode_width(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    mode: WidthMode,
    user: Option<Nm>,
) -> Option<Nm> {
    mode_width_on(pcb, net, None, mode, user)
}

pub fn mode_width_on(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    mode: WidthMode,
    user: Option<Nm>,
) -> Option<Nm> {
    mode_width_in(pcb, net, layer, &[], mode, user)
}

/// [`mode_width_on`] inside `areas`, highest rank first.
pub fn mode_width_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
    mode: WidthMode,
    user: Option<Nm>,
) -> Option<Nm> {
    let range = net_rules_in(pcb, net, layer, areas).track_width;
    match mode {
        WidthMode::Min => range.min,
        WidthMode::Preferred => Some(range.preferred),
        WidthMode::Max => range.max,
        WidthMode::User => user.map(|w| range.clip(w)),
    }
}

/// The mode `3` goes to after `mode`, skipping an absent limit and an empty `user`.
pub fn next_mode(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    mode: WidthMode,
    user: Option<Nm>,
) -> WidthMode {
    next_mode_in(pcb, net, None, &[], mode, user)
}

/// [`next_mode`] on `layer` for a route inside `areas`, highest rank first.
pub fn next_mode_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
    mode: WidthMode,
    user: Option<Nm>,
) -> WidthMode {
    let at = MODES.iter().position(|m| *m == mode).expect("a mode");
    (1..=MODES.len())
        .map(|i| MODES[(at + i) % MODES.len()])
        .find(|m| mode_width_in(pcb, net, layer, areas, *m, user).is_some())
        .unwrap_or(WidthMode::Preferred)
}

/// What a route's starting width follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidthFrom {
    /// The width of the Track it starts on (`pcb.route.pickup_width`).
    Picked,
    /// The Net's remembered width: the route is in the `user` mode.
    Remembered,
    /// The width mode (`pcb.route.width_mode`), or `preferred` where the mode gives none.
    Mode,
}

/// How a route's starting width is found: the width mode, the board's last chosen width
/// (`user` while the Net memory is off), and the two switches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WidthStart {
    pub mode: WidthMode,
    /// The board's last chosen width, which `user` means with `remember` off.
    pub user: Option<Nm>,
    /// `pcb.route.pickup_width`.
    pub pickup: bool,
    /// `pcb.route.remember_per_net`: the Net's remembered width is read.
    pub remember: bool,
}

/// A route's starting width and what it follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Started {
    /// Clipped to the Net's limits on the Layer.
    pub width: Nm,
    pub from: WidthFrom,
}

/// The width a route starting at `at` on `layer` takes:
/// on a Track, that
/// Track's width (unless `pickup` is off); otherwise the Net's remembered width (with
/// `remember` on); otherwise the width of `mode` for the Net, falling back to `preferred`.
/// A route from a bare Pad never looks at the Net's other copper. Clipped to the Net's
/// limits, which never changes the memory.
pub fn start_width(
    pcb: &PcbDocument,
    copper: &Copper,
    net: Option<Uuid>,
    start: (Uuid, Point),
    settings: WidthStart,
) -> Started {
    start_width_in(pcb, copper, net, start, settings, &[])
}

/// [`start_width`] with the rules for a start inside `areas`, highest rank first: what
/// fanout, which reads the rules where it places copper, starts a Track with.
pub fn start_width_in(
    pcb: &PcbDocument,
    copper: &Copper,
    net: Option<Uuid>,
    start: (Uuid, Point),
    settings: WidthStart,
    areas: &[Uuid],
) -> Started {
    let (layer, at) = start;
    let picked = settings
        .pickup
        .then(|| {
            copper
                .items_at(layer, at)
                .into_iter()
                .find_map(|i| match i {
                    Item::Track { uuid } => pcb.track(uuid).map(|t| t.width),
                    _ => None,
                })
        })
        .flatten();
    let range = net_rules_in(pcb, net, Some(layer), areas).track_width;
    let user = super::memory::user_width(pcb, net, settings.remember, settings.user);
    let remembered = settings
        .remember
        .then(|| super::memory::remembered_width(pcb, net))
        .flatten();
    let (width, from) = if let Some(width) = picked {
        (width, WidthFrom::Picked)
    } else if let Some(width) = remembered {
        (width, WidthFrom::Remembered)
    } else {
        let width = mode_width_in(pcb, net, Some(layer), areas, settings.mode, user)
            .unwrap_or(range.preferred);
        (width, WidthFrom::Mode)
    };
    Started {
        width: range.clip(width),
        from,
    }
}

/// A typed or chosen width brought inside the Net's limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Clipped {
    pub width: Nm,
    /// The limit it was clipped to, for the status note; left out when it fitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<Limit>,
}

/// `width` clipped to `net`'s `min` and `max`, unless the limit is absent.
pub fn clip_width(pcb: &PcbDocument, net: Option<Uuid>, width: Nm) -> Clipped {
    clip_width_on(pcb, net, None, width)
}

pub fn clip_width_on(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    width: Nm,
) -> Clipped {
    clip_width_in(pcb, net, layer, &[], width)
}

/// [`clip_width_on`] for copper inside `areas`, highest rank first.
pub fn clip_width_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
    width: Nm,
) -> Clipped {
    let range = crate::rules::track_width_range_in(pcb, net, layer, areas);
    match range.breach(width) {
        Some((limit, value)) => Clipped {
            width: value,
            limit: Some(limit),
        },
        None => Clipped { width, limit: None },
    }
}

/// Where a width in the chooser comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WidthSource {
    Min,
    Preferred,
    Max,
    /// `pcb.route.favourite_widths`.
    Favourite,
    /// A width already on the board.
    Board,
}

/// One row of the width chooser.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct WidthChoice {
    pub width: Nm,
    pub source: WidthSource,
}

/// The width chooser's list: `min`, `preferred` and `max` of the Net (absent limits left
/// out), then the favourites, then the widths already on the board, each width once
/// under its first source; favourites and board widths sorted.
pub fn width_choices(pcb: &PcbDocument, net: Option<Uuid>, favourites: &[Nm]) -> Vec<WidthChoice> {
    width_choices_in(pcb, net, None, &[], favourites)
}

/// [`width_choices`] on `layer` for a route inside `areas`, highest rank first.
pub fn width_choices_in(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
    favourites: &[Nm],
) -> Vec<WidthChoice> {
    let range = net_rules_in(pcb, net, layer, areas).track_width;
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut push = |width: Nm, source| {
        if seen.insert(width) {
            out.push(WidthChoice { width, source });
        }
    };
    if let Some(min) = range.min {
        push(min, WidthSource::Min);
    }
    push(range.preferred, WidthSource::Preferred);
    if let Some(max) = range.max {
        push(max, WidthSource::Max);
    }
    let favourites: BTreeSet<Nm> = favourites.iter().copied().collect();
    for w in favourites {
        push(w, WidthSource::Favourite);
    }
    let board: BTreeSet<Nm> = pcb.tracks().map(|t| t.width).collect();
    for w in board {
        push(w, WidthSource::Board);
    }
    out
}

/// A Via's copper diameter and hole.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
pub struct ViaSize {
    pub diameter: Nm,
    pub hole: Nm,
}

/// One row of the Via size chooser (`Shift+V`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ViaChoice {
    pub size: ViaSize,
    pub source: WidthSource,
}

/// The Net's preferred Via size (each clipped into its range).
pub fn preferred_via(pcb: &PcbDocument, net: Option<Uuid>) -> ViaSize {
    let rules = net_rules(pcb, net);
    ViaSize {
        diameter: rules.via_diameter.default_size(),
        hole: rules.via_hole.default_size(),
    }
}

/// The Via size chooser's list: the Net's preferred size, then the sizes of the Vias
/// already on the board, each size once, sorted.
pub fn via_choices(pcb: &PcbDocument, net: Option<Uuid>) -> Vec<ViaChoice> {
    via_choices_for(pcb, net, [pcb.stackup().through_type()])
}

/// Each member of a proposed stack contributes its own preferred size.
pub fn via_choices_for<'a>(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    types: impl IntoIterator<Item = &'a reda_model::ViaType>,
) -> Vec<ViaChoice> {
    via_choices_in(pcb, net, types, &[])
}

/// [`via_choices_for`] for Vias whose centre is inside `areas`, highest rank first.
pub fn via_choices_in<'a>(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    types: impl IntoIterator<Item = &'a reda_model::ViaType>,
    areas: &[Uuid],
) -> Vec<ViaChoice> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for kind in types {
        let (diameter, hole) = crate::rules::via_starting_size_in(pcb, net, kind, areas);
        let size = ViaSize {
            diameter: diameter.start,
            hole,
        };
        if seen.insert(size) {
            out.push(ViaChoice {
                size,
                source: WidthSource::Preferred,
            });
        }
    }
    if out.is_empty() {
        let size = preferred_via(pcb, net);
        out.push(ViaChoice {
            size,
            source: WidthSource::Preferred,
        });
        seen.insert(size);
    }
    let board: BTreeSet<_> = pcb
        .vias()
        .map(|v| ViaSize {
            diameter: v.diameter.start,
            hole: v.hole,
        })
        .filter(|s| !seen.contains(s))
        .collect();
    out.extend(board.into_iter().map(|size| ViaChoice {
        size,
        source: WidthSource::Board,
    }));
    out
}

/// The width on the destination Layer. A route following the preferred width takes
/// that Layer's preference; an explicit or picked-up width stays inside its limits.
pub fn changed_layer(pcb: &PcbDocument, net: Option<Uuid>, to: Uuid, chosen: Option<Nm>) -> Nm {
    changed_layer_at(pcb, net, to, None, chosen)
}

/// [`changed_layer`] at `at`: the Rule Areas there set the width where they set one.
/// `None` is outside every area.
pub fn changed_layer_at(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    to: Uuid,
    at: Option<Point>,
    chosen: Option<Nm>,
) -> Nm {
    let areas = at.map_or_else(Vec::new, |at| super::areas::width_areas(pcb).at(at));
    super::areas::Follow::new(chosen).width(pcb, net, to, &areas)
}

/// The Rule Areas that set a width at `at`, highest rank first.
pub fn width_areas_at(pcb: &PcbDocument, at: Point) -> Vec<Uuid> {
    super::areas::width_areas(pcb).at(at)
}
