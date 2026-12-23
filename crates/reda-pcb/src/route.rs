//! The Track Tool's brain: [`propose`], one pure function from the Copper index and the
//! Tool's state to what the next click does, and [`commit`], which turns a finished route
//! into the Commands of its one `batch` (loop-removal deletes, then `pcb.track.add` and
//! `pcb.via.add`).
//!
//! Neither changes anything, so both are tested with no window. The obstacle `mode` is an
//! open enum: each v0.4 mode is one more arm. `walkaround` walks the corner path round
//! other-Net copper through `reda-router`, which sees the board through the Copper index
//! (`board`); a walk that fails falls back to a clipped `stop`.
//!
//! - Corners and postures are in [`path`], loop removal in [`loops`], and the routing
//!   width (its modes, pickup, clipping and the chooser's list) in [`width`].
//! - [`route_clicks`] runs `propose` over a list of clicks with no cursor, for
//!   `pcb.track.route`.

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{PcbDocument, PourOver, TrackGeometry, Uuid};
use reda_router::Budget;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::copper::shape::{BoardShape as _, Shape};
use crate::copper::{ClearanceHit, Copper, Item, Proposal};

pub mod arcs;
pub mod areas;
mod back;
pub mod bends;
mod board;
pub mod bundle;
mod clicks;
mod clipped;
mod drag_push;
mod drag_smooth;
pub mod hug;
mod laid;
use clipped::{last_clear, last_where};
pub use laid::LaidPiece;
mod modes;
mod overlay;
mod parallel;
pub(crate) use board::at_joint;
pub use overlay::{Level, Overlay, via_obstacles};
pub(crate) use smoothing::micro_segment;
mod push;
pub mod retrace;
mod settings;
pub use settings::{RouteSettings, Steering};
mod shrink;
mod tally;
pub use clicks::{Click, ClickSettings, ClickStart, ClickVia, Routed, Unreached, route_clicks};
pub use drag_push::{DragPush, commit_pushed, push_drag};
pub use push::PUSH_SHARE_PERCENT;
use tally::Tally;
mod corners;
pub(crate) mod coupled;
pub mod loops;
pub mod memory;
pub mod pair;
pub mod path;
pub use corners::{ARC_RADIUS, CornerSetting, CornerStyle, LeftAlone, set_corners};
mod smooth_tracks;
pub mod smoothing;
mod stagger;
pub use smooth_tracks::{TrackSmoothing, smooth_tracks};
pub use stagger::{Chain, Change, NoRoom, ViaStagger, set_out, set_out_pair};
mod vias;
pub use vias::{ViaCandidates, first_shared_via, first_via};
mod walk;
pub use walk::FallbackReason;
pub mod width;

pub use arcs::ArcCorner;
pub use back::Back;
pub use bends::Bend;
pub use hug::{Hugging, HuggingStyle, arc_radius, min_arc_ratio};
pub use loops::{LoopOptions, Piece, Removal};
pub use path::{CornerMode, Posture, corner_path};
pub use smoothing::{MAX_PAD_ENTRY_STABILITY, Smoothing, SmoothingOptions};
pub use width::{ViaChoice, ViaSize, WidthChoice, WidthMode, WidthSource};

/// How the Tool treats copper in the way. Remembered in `pcb.route.obstacle_mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObstacleMode {
    /// The route goes where the cursor leads and moves unlocked other-Net Tracks aside,
    /// walking round only what can't move. A push that fails falls back to `walkaround`,
    /// then `stop`.
    #[default]
    Push,
    /// The route walks round other-Net copper first, and pushes only where walking round
    /// finds no path, however long the detour. Where neither works it falls back to
    /// `stop`.
    HugPush,
    /// The route goes round other-Net copper at the rule clearance, on the shorter side,
    /// and nothing moves. Where it finds no way round it falls back to `stop`.
    Walkaround,
    /// The proposed path is clipped at its last clear point, which may be off grid.
    Stop,
    /// The route goes anywhere, drawn in the violation colour; DRC reports it.
    Ignore,
    /// On each move the router works out both the push and the walk-around result on the
    /// current Layer, and takes the one with the shorter total route.
    Auto,
    /// As `auto`, and it also tries changing Layer through a Via at the last placed point,
    /// each Layer change costing a fixed 5 mm of length.
    AutoMultilayer,
    /// The route goes anywhere, and the copper, Keepouts and edges it breaks the rules
    /// with are named so the canvas can highlight them.
    Highlight,
}

/// What one Layer change costs `auto_multilayer`, as route length: a Via is added only
/// when it shortens the total route by more than this.
pub const LAYER_CHANGE_PENALTY: Nm = Nm::from_mm(5);

impl ObstacleMode {
    /// The seven modes `Shift+R` cycles, in the spec's order. `highlight` is not one.
    pub const CYCLE: [ObstacleMode; 7] = [
        ObstacleMode::Push,
        ObstacleMode::HugPush,
        ObstacleMode::Walkaround,
        ObstacleMode::Stop,
        ObstacleMode::Ignore,
        ObstacleMode::Auto,
        ObstacleMode::AutoMultilayer,
    ];

    /// The mode `Shift+R` goes to next with every mode enabled.
    pub fn next(self) -> ObstacleMode {
        self.next_in(&ObstacleMode::CYCLE)
    }

    /// The mode `Shift+R` goes to next among the `enabled` ones, in the spec's order and
    /// round again. From a mode not in the cycle (`highlight`) it goes to the first
    /// enabled mode; with none enabled it stays.
    pub fn next_in(self, enabled: &[ObstacleMode]) -> ObstacleMode {
        let on = |m: &ObstacleMode| enabled.contains(m);
        let Some(first) = ObstacleMode::CYCLE.into_iter().find(on) else {
            return self;
        };
        match ObstacleMode::CYCLE.iter().position(|&m| m == self) {
            Some(at) => ObstacleMode::CYCLE[at + 1..]
                .iter()
                .copied()
                .find(on)
                .unwrap_or(first),
            None => first,
        }
    }

    /// The mode a copper drag works in:
    /// `walkaround` acts as `stop`, because a dragged piece has no path to find again, and
    /// `hug_push`, `auto` and `auto_multilayer` act as `push`, because with no path to walk
    /// round there is nothing to choose between. The rest stand.
    pub fn in_drag(self) -> ObstacleMode {
        match self {
            ObstacleMode::Walkaround => ObstacleMode::Stop,
            ObstacleMode::HugPush | ObstacleMode::Auto | ObstacleMode::AutoMultilayer => {
                ObstacleMode::Push
            }
            mode => mode,
        }
    }

    /// The mode for placing a Via at the Track Tool's cursor, which has no path to find
    /// again and pushes nothing: `walkaround` and the pushing modes act as `stop`.
    pub fn without_path(self) -> ObstacleMode {
        match self {
            ObstacleMode::Walkaround
            | ObstacleMode::Push
            | ObstacleMode::HugPush
            | ObstacleMode::Auto
            | ObstacleMode::AutoMultilayer => ObstacleMode::Stop,
            mode => mode,
        }
    }

    /// Whether copper in the way is let through, drawn as a violation.
    pub fn violates(self) -> bool {
        matches!(self, ObstacleMode::Ignore | ObstacleMode::Highlight)
    }

    /// Whether auto-shrink applies: in every mode except `stop`, `ignore` and
    /// `highlight`.
    fn shrinks(self) -> bool {
        !matches!(
            self,
            ObstacleMode::Stop | ObstacleMode::Ignore | ObstacleMode::Highlight
        )
    }
}

/// What `propose` fell back to when the chosen obstacle mode did not work, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct FellBack {
    /// `walkaround` or `stop`.
    pub to: ObstacleMode,
    pub reason: FallbackReason,
}

/// One end of a route: a point on a copper Layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteEnd {
    pub layer: Uuid,
    pub at: Point,
}

/// The Tool's state that [`propose`] reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// The last placed vertex, where the proposed segments start.
    pub start: Point,
    pub cursor: Point,
    pub mode: ObstacleMode,
    pub corner: CornerMode,
    /// The largest centreline radius of a bend's arc in `45_arc` and `90_arc`
    /// (`pcb.route.arc_radius`).
    pub arc_radius: Nm,
    pub posture: Posture,
    /// Look-ahead (`1`): a click places only the first of the two segments.
    pub lookahead: bool,
    pub width: Nm,
    pub layer: Uuid,
    pub net: Option<Uuid>,
    /// For the body of a Differential Pair (`route::pair`) or a Bundle (`route::bundle`):
    /// the other Nets it stands for. The route is then their Tracks as one, `width` wide
    /// over all of them and the gaps: copper of any of its Nets is no obstacle to it, and
    /// it pushes none of them.
    pub partners: Vec<Uuid>,
    /// Where the route began, for loop removal; `None` is `start` on `layer`.
    pub origin: Option<RouteEnd>,
    /// The narrowest width placed so far, which loop removal compares with the old path.
    pub narrowest: Option<Nm>,
    /// Auto-terminate (`Shift+A`): reaching same-Net copper ends the route.
    pub auto_terminate: bool,
    pub loops: LoopOptions,
    /// Objects left out of the clearance check, such as the copper a no-Net route
    /// started on.
    pub ignore: Vec<Uuid>,
    /// The neighbours earlier clicks pushed, laid over the board: the board plus every
    /// level of the route's [`Overlay`] ([`Overlay::moved`]). Their Tracks are where these
    /// say, and a push may move them again.
    pub moved: Vec<Pushed>,
    /// The current leg's placed points, ending at `start`. With the earlier legs and Vias
    /// (`steps`) they are copper a pushed neighbour keeps clear of.
    pub leg: Vec<Point>,
    /// The current leg's rounded corners ([`Leg::arcs`]).
    pub leg_arcs: Vec<ArcCorner>,
    /// Auto-shrink (`pcb.route.auto_shrink`): where the route won't fit a gap at `width`,
    /// it narrows to the Net's `min` through the gap and returns to `width` past it.
    pub auto_shrink: bool,
    /// The Layer changes `auto_multilayer` may try, each a Via at `start` of the Net's
    /// current Via size ([`layer_changes`] lists them).
    pub layer_changes: Vec<LayerChange>,
    /// Whether `auto_multilayer` makes the Layer change it finds shorter (the Track Tool)
    /// or only reports it in [`Proposed::shorter_on`] (`pcb.track.route`).
    pub change_layer: bool,
    /// How `auto_multilayer` sets out a Layer change of several Vias
    /// (`pcb.route.via_stagger`).
    pub via_stagger: ViaStagger,
    /// The hint (`pcb.route.follow_previous`): the last result. With it, a pushed line
    /// that can go round on either side keeps the side it was on in this result. It is an
    /// input like the rest, so `propose()` stays pure.
    pub previous: Option<Box<Proposed>>,
    /// How the route and the neighbours it pushes are smoothed, and how firmly a centred
    /// Pad entry holds.
    pub smoothing: SmoothingOptions,
    /// How the width follows the Rule Areas the route crosses: the route ends its segment
    /// at an edge where the width changes and goes on at the new side's width
    /// ([`areas`]).
    pub follow: areas::Follow,
}

/// A Layer change `auto_multilayer` may make: the Via at the last placed point that takes
/// the route to `to_layer`, and the width the route has there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerChange {
    pub to_layer: Uuid,
    pub width: Nm,
    /// The single Via or stack.
    pub members: Vec<RouteVia>,
    /// The route's width on each Layer the Vias reach, for the Tracks joining Staggered
    /// Vias.
    pub widths: Vec<(Uuid, Nm)>,
    /// How the Vias are set out once `propose` has made the change: at the last placed
    /// point, or as Staggered Vias from it. `None` until then, which is a Via Stack.
    pub chain: Option<Chain>,
}

impl LayerChange {
    /// The Vias and joining Tracks this change places, its first centre at `at`.
    pub fn chain_at(&self, at: Point) -> Chain {
        self.chain
            .clone()
            .unwrap_or_else(|| Chain::stack(at, self.members.clone()))
    }

    /// The route's width on `layer`, for a joining Track there.
    pub fn width_on(&self, layer: Uuid) -> Nm {
        (self.widths.iter())
            .find(|(l, _)| *l == layer)
            .map_or(self.width, |(_, w)| *w)
    }
}

/// The Layer changes from `from` that `auto_multilayer` may try: one per other copper
/// Layer a Via Type the Net may use reaches, as the first single Via or stack the Track
/// Tool offers, each member at the size `size` gives for its Via Type. `width` gives the
/// route's width on each Layer.
pub fn layer_changes(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    from: Uuid,
    width: impl Fn(Uuid) -> Nm,
    size: impl Fn(&reda_model::ViaType) -> (reda_model::ViaDiameter, Nm),
) -> Vec<LayerChange> {
    pcb.copper_layers()
        .map(|l| l.uuid)
        .filter(|&l| l != from)
        .filter_map(|to| {
            let ids = first_via(pcb, net, from, to)?;
            let members = ids
                .iter()
                .map(|id| {
                    let kind = pcb.stackup().via_types.iter().find(|t| t.uuid == *id)?;
                    let (diameter, hole) = size(kind);
                    Some(RouteVia {
                        span: kind.span(),
                        diameter,
                        hole,
                        unused_layers: kind.unused_layers,
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            let mut widths: Vec<(Uuid, Nm)> = Vec::new();
            for layer in members.iter().flat_map(|m| [m.span.from, m.span.to]) {
                if !widths.iter().any(|(l, _)| *l == layer) {
                    widths.push((layer, width(layer)));
                }
            }
            Some(LayerChange {
                to_layer: to,
                width: width(to),
                members,
                widths,
                chain: None,
            })
        })
        .collect()
}

impl Request {
    /// A request with the defaults: `push`, 45°, look-ahead, auto-terminate and loop
    /// removal on, and the shipped smoothing.
    pub fn new(start: Point, cursor: Point, layer: Uuid, width: Nm, net: Option<Uuid>) -> Self {
        Request {
            start,
            cursor,
            mode: ObstacleMode::default(),
            corner: CornerMode::default(),
            arc_radius: ARC_RADIUS,
            posture: Posture::default(),
            lookahead: true,
            width,
            layer,
            net,
            partners: Vec::new(),
            origin: None,
            narrowest: None,
            auto_terminate: true,
            loops: LoopOptions::default(),
            ignore: Vec::new(),
            moved: Vec::new(),
            leg: Vec::new(),
            leg_arcs: Vec::new(),
            auto_shrink: false,
            layer_changes: Vec::new(),
            change_layer: true,
            via_stagger: ViaStagger::default(),
            previous: None,
            smoothing: SmoothingOptions::default(),
            follow: areas::Follow::Chosen(width),
        }
    }
}

/// A Via a push moved, beside the lines it takes with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct PushedVia {
    pub uuid: Uuid,
    pub hole: Nm,
    /// Each copper Layer it goes through, with its land's diameter there; none where the
    /// land is left out.
    pub lands: Vec<(Uuid, Option<Nm>)>,
}

/// A neighbour a push moved: one line of board Tracks from joint to joint, and the path it
/// becomes; or a Via, and its new place. A line's ends stay where they were, but where the
/// Via or T-junction one is on moved with it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Pushed {
    /// The line's Tracks, in order along it. The first keeps its UUID on the first piece
    /// of the new path; further pieces reuse the others in order, then are new Tracks.
    /// None for a Via, and for a line that is only the rest of a Track in `cut`.
    pub tracks: Vec<Uuid>,
    pub layer: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<Uuid>,
    /// The Tracks' width; a Via's largest land.
    pub width: Nm,
    /// The new path's corners, from the line's start to its end; a Via's new centre.
    pub points: Vec<Point>,
    /// The arcs that round its corners.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bends: Vec<Bend>,
    /// The Via, when it is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<PushedVia>,
    /// The Tracks this line has only a part of: a branch or a Via part way along each
    /// splits it there. The line with the Track's first part has it in `tracks` too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cut: Vec<Uuid>,
    /// Where the board has it, as `points`.
    #[serde(skip)]
    pub board: Vec<Point>,
    /// The arcs that round its corners on the board.
    #[serde(skip)]
    pub board_bends: Vec<Bend>,
    /// The Tracks of `tracks` where the board has them.
    #[serde(skip)]
    pub was: Vec<TrackGeometry>,
    /// The board places of the joints that moved and took it along.
    #[serde(skip)]
    pub joints: Vec<Point>,
}

impl Pushed {
    /// The board object it goes by: its first Track, or the Via.
    pub fn object(&self) -> Uuid {
        (self.tracks.first().copied())
            .or(self.via.as_ref().map(|v| v.uuid))
            .or(self.cut.first().copied())
            .unwrap_or_default()
    }

    /// What tells it from every other neighbour, on the board as on the overlay.
    pub fn key(&self) -> (Uuid, Option<Point>) {
        let part = self.tracks.is_empty() && self.via.is_none();
        let at = part.then(|| self.board.first().copied()).flatten();
        (self.object(), at)
    }

    /// The board objects it stands for: its Tracks, or its Via.
    pub fn objects(&self) -> impl Iterator<Item = Uuid> + '_ {
        (self.tracks.iter().copied()).chain(self.via.as_ref().map(|v| v.uuid))
    }

    /// It as a piece of copper: its first Track, or its Via.
    pub(crate) fn item(&self) -> crate::copper::Item {
        let uuid = self.object();
        match self.via {
            Some(_) => crate::copper::Item::Via { uuid },
            None => crate::copper::Item::Track { uuid },
        }
    }

    /// A line's copper in order along it: its straight stretches and its arcs.
    pub fn pieces(&self) -> Vec<TrackGeometry> {
        bends::pieces(&self.points, &self.bends)
    }

    /// The copper it brings on each Layer: its segments, or its lands.
    pub fn copper(&self) -> Vec<(Uuid, reda_model::geom::grown::Shape)> {
        use reda_model::geom::grown::Shape;
        match &self.via {
            None => (self.pieces().iter())
                .map(|g| (self.layer, Shape::track(g, self.width)))
                .collect(),
            Some(via) => (via.lands.iter())
                .filter_map(|&(layer, land)| Some((layer, Shape::disc(self.points[0], land?))))
                .collect(),
        }
    }
}

/// How the proposed path stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// It keeps every rule.
    #[default]
    Clear,
    /// `stop` cut it short at the last clear point.
    Clipped,
    /// It breaks a rule and is placed anyway (`ignore` or `highlight`).
    Violating,
}

/// Why the Tool shows a note.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Note {
    /// The old path stays: the new route is narrower than its widest Track.
    LoopNarrower,
    /// The old path stays: a branch joins it; delete it by hand.
    LoopBranch,
    /// The old path stays: it goes through a Via and `remove_loops_through_vias` is off.
    LoopThroughVias,
    /// The old path stays: it has locked copper; unlock it or delete it by hand.
    LoopLocked,
    /// The cursor is in a `zones_only` Zone of the route's Net: a Track ending there isn't
    /// connected; end with a Via or Enter.
    ZoneNotConnected,
}

/// What breaks the rules on the proposed path.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Obstacles {
    /// Copper of other Nets it comes too close to.
    pub copper: Vec<ClearanceHit>,
    /// Keepouts it enters.
    pub keepouts: Vec<Uuid>,
    /// Board Outline or Board Cutouts it comes closer to than `edge_clearance`, and
    /// non-plated holes (by their Footprint instance or Free Pad), as DRC measures them.
    pub edges: Vec<Uuid>,
}

impl Obstacles {
    pub fn is_empty(&self) -> bool {
        self.copper.is_empty() && self.keepouts.is_empty() && self.edges.is_empty()
    }

    /// These, less the copper of `net`: what a pair's body breaks the rules with, when
    /// `net` is the pair's other Net.
    /// These obstacles without the copper of any of `nets`.
    pub(crate) fn without_nets(mut self, nets: &[Uuid]) -> Obstacles {
        self.copper
            .retain(|h| h.net.is_none_or(|n| !nets.contains(&n)));
        self
    }

    pub(crate) fn extend(&mut self, other: Obstacles) {
        self.copper.extend(other.copper);
        self.keepouts.extend(other.keepouts);
        self.edges.extend(other.edges);
        self.copper.sort_by_key(|h| (h.item, h.layer));
        self.copper.dedup();
        self.keepouts.sort();
        self.keepouts.dedup();
        self.edges.sort();
        self.edges.dedup();
    }
}

/// What the next click does.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Proposed {
    /// How many of the current leg's placed points stay when smoothing reshaped the rest
    /// (`strong`, or at any value where the route runs back over the leg and is folded):
    /// `place` then starts at the last of them and replaces the others. `None` when the
    /// leg stays as it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept: Option<usize>,
    /// The route comes back onto a leg it laid before one of its Vias, with loop removal
    /// and `remove_loops_through_vias` on: the steps go back to that leg, cut where the
    /// route comes back, and `place` runs on from there. The loop's Vias, its legs on
    /// other Layers and the current leg go. `kept` then counts the points of that leg.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub back: Option<Back>,
    /// The points the next click places, from `start` (translucent), or from the last
    /// `kept` point. Only `start` places nothing.
    pub place: Vec<Point>,
    /// The look-ahead tail the click doesn't place, from the end of `place` (hollow).
    pub look_ahead: Vec<Point>,
    /// From the clip point to the cursor, out of reach in `stop` (a thin ghost).
    pub blocked: Vec<Point>,
    pub status: Status,
    /// The click ends the route: it reaches same-Net copper with auto-terminate on.
    pub ends_route: bool,
    /// What loop removal deletes if the route ends here (drawn red).
    pub removes: Removal,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<Note>,
    /// What the path breaks the rules with: in `stop` what clipped it, in `highlight`
    /// everything it passes; `ignore` names nothing.
    pub obstacles: Obstacles,
    /// Left out when the chosen obstacle mode worked; otherwise what it fell back to and
    /// why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fell_back: Option<FellBack>,
    /// Every neighbour moved off its board place once this path is placed: those earlier
    /// clicks pushed (`Request::moved`) and those this path pushes, each in its new shape.
    /// The canvas previews them and `commit` writes them.
    pub pushed: Vec<Pushed>,
    /// `auto_multilayer`'s Layer change: the click first places this Via at `start`, and
    /// `place` and `look_ahead` run on its Layer at its width.
    #[serde(skip)]
    #[schemars(skip)]
    pub via: Option<LayerChange>,
    /// The Layer `auto_multilayer` found the route shorter on, when the request lets it
    /// only report a Layer change (`change_layer` off).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shorter_on: Option<Uuid>,
    /// With auto-shrink, the width of each segment of `place` then `look_ahead`; empty
    /// when every segment has the route's width.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub widths: Vec<Nm>,
    /// Where `place` ends inside other Rule Areas than the route's leg is in, with another
    /// width there: the width the route goes on at after the click.
    /// `None` keeps the leg's width.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leg_width: Option<Nm>,
    /// In `45_arc` and `90_arc`, the rounded corners from `start` (or the last `kept`
    /// point) on, through `place` and `look_ahead`, each with the radius it fits: an arc
    /// shrunk to its legs and to the rules.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub arcs: Vec<ArcCorner>,
    /// The router steps the move took, every run counted.
    pub steps: u64,
}

impl Proposed {
    /// Whether the next click places anything.
    pub fn places(&self) -> bool {
        self.place.len() > 1
    }
}

/// Places what the next click places on a route of `steps` with its current `leg`: the
/// steps taken back to the leg the route comes `back` onto, the leg cut back to what
/// smoothing `kept`, the `auto_multilayer` Via, then
/// `proposed.place` at each segment's width, a narrowed stretch as a leg of its own. The
/// leg left current has the width the route had before (or the Via's Layer's), so a route
/// returns to its width past a gap.
pub fn place(steps: &mut Vec<Step>, leg: &mut Leg, proposed: &Proposed) {
    if let Some(back) = &proposed.back
        && let Some(Step::Leg(earlier)) = steps.get(back.step)
    {
        let mut earlier = earlier.clone();
        earlier.points.clone_from(&back.leg);
        earlier.record(&[]);
        steps.truncate(back.step);
        *leg = earlier;
    }
    if let Some(kept) = proposed.kept {
        leg.points.truncate(kept);
    }
    if let Some(change) = &proposed.via {
        let at = *leg.points.last().expect("a leg has its start");
        change_layer(
            steps,
            leg,
            &change.chain_at(at),
            change.to_layer,
            change.width,
        );
    }
    let width = proposed.leg_width.unwrap_or(leg.width);
    let at_width = leg.width;
    for (i, pair) in proposed.place.windows(2).enumerate() {
        let w = proposed.widths.get(i).copied().unwrap_or(at_width);
        // A piece straight back along the leg's last segment, though along a Rule Area's
        // edge it takes the other side's width, folds it as at one width.
        if w != leg.width
            && let [.., a, b] = leg.points[..]
            && b == pair[0]
            && on_segment_back(a, b, pair[1])
        {
            leg.points.pop();
            if pair[1] != a {
                leg.points.push(pair[1]);
            }
            if leg.points.len() > 1 {
                continue;
            }
        }
        // Back over a Rule Area's edge onto the leg before it, the leg past the edge
        // folded away: that leg goes on, so running back along it folds it too.
        let resumed = leg.points.len() <= 1
            && matches!(steps.last(), Some(Step::Leg(l))
                if l.layer == leg.layer && l.width == w && l.points.last() == Some(&pair[0]));
        if w != leg.width && resumed {
            let Some(Step::Leg(before)) = steps.pop() else {
                unreachable!("the leg before")
            };
            *leg = before;
        } else if w != leg.width {
            let next = Leg::new(leg.layer, w, vec![pair[0]]);
            let mut done = std::mem::replace(leg, next);
            if done.points.len() > 1 {
                done.record(&proposed.arcs);
                steps.push(Step::Leg(done));
            }
        }
        extend(&mut leg.points, pair[1]);
    }
    leg.record(&proposed.arcs);
    if leg.width != width {
        let at = *leg.points.last().expect("a leg has its start");
        let next = Leg::new(leg.layer, width, vec![at]);
        steps.push(Step::Leg(std::mem::replace(leg, next)));
    }
}

/// Places a Layer change at the end of the current `leg`: the leg ends, `chain`'s Vias and
/// joining Tracks follow, and a new leg on `to_layer` at `width` starts at the chain's
/// last centre.
pub fn change_layer(
    steps: &mut Vec<Step>,
    leg: &mut Leg,
    chain: &Chain,
    to_layer: Uuid,
    width: Nm,
) {
    let next = Leg::new(to_layer, width, vec![chain.end()]);
    steps.push(Step::Leg(std::mem::replace(leg, next)));
    steps.extend(chain.steps());
}

/// The last segment the route laid before `start`, from the current `leg` or an earlier
/// leg ending there: the direction Staggered Vias at `start` head in.
pub fn arriving(steps: &[Step], leg: &[Point]) -> Option<(Point, Point)> {
    if let [.., a, b] = leg {
        return Some((*a, *b));
    }
    let start = *leg.last()?;
    steps.iter().rev().find_map(|s| match s {
        Step::Leg(l) => match l.points[..] {
            [.., a, b] if b == start && a != b => Some((a, b)),
            _ => None,
        },
        Step::Via(..) => None,
    })
}

/// Whether `to` lies on the segment `a`–`b`, short of `b`: a piece from `b` to it runs
/// straight back along the segment.
fn on_segment_back(a: Point, b: Point, to: Point) -> bool {
    let (ab, at) = (
        (i128::from(b.x.0 - a.x.0), i128::from(b.y.0 - a.y.0)),
        (i128::from(to.x.0 - a.x.0), i128::from(to.y.0 - a.y.0)),
    );
    let dot = ab.0 * at.0 + ab.1 * at.1;
    to != b && ab.0 * at.1 - ab.1 * at.0 == 0 && dot >= 0 && dot < ab.0 * ab.0 + ab.1 * ab.1
}

/// `points` of a leg run on to `to`, folded where that runs straight back along the leg:
/// the stretch it backs over goes, as the Track Tool's tail shortens when its head
/// backs over it, rather than be laid twice. A click past a Pad and the next click back
/// onto it leave no spike beyond the Pad. The leg's start stays.
fn extend(points: &mut Vec<Point>, to: Point) {
    while let [.., before, last] = points[..] {
        let back = (
            i128::from(last.x.0 - before.x.0),
            i128::from(last.y.0 - before.y.0),
        );
        let on = (i128::from(to.x.0 - last.x.0), i128::from(to.y.0 - last.y.0));
        let cross = back.0 * on.1 - back.1 * on.0;
        let dot = back.0 * on.0 + back.1 * on.1;
        if cross != 0 || dot >= 0 {
            break;
        }
        points.pop();
        let segment = back.0 * back.0 + back.1 * back.1;
        let new = on.0 * on.0 + on.1 * on.1;
        if new < segment {
            // `to` lies on the last segment: the leg now ends there.
            points.push(to);
            return;
        }
        if new == segment {
            return;
        }
    }
    points.push(to);
}

/// The preview for the Track Tool's next click: the corner path from `start` to the
/// cursor, checked against the clearance rules, `edge_clearance`, Keepouts and the Net
/// Tie rule (the same ones DRC uses), walked round obstacles in `walkaround`, clipped,
/// split for look-ahead, and with what loop removal would delete if the click ends the
/// route. Reads `copper` and changes nothing.
pub fn propose(copper: &Copper, pcb: &PcbDocument, r: &Request) -> Proposed {
    propose_with_vias(copper, pcb, r, &[], &[])
}

/// Extend the route with its earlier Vias in view. A new segment end can restore
/// a land on the active Layer of a stack already placed in this route.
///
/// Every run of the router for this move (both results of an automatic mode, each Layer
/// `auto_multilayer` tries, the narrowed run of auto-shrink, `push`'s fallback to
/// `walkaround`, smoothing) takes its work from one [`Budget`]. A push stops at
/// [`PUSH_SHARE_PERCENT`] of it, so a push that ran out still leaves its walk-around
/// steps to work with.
pub fn propose_with_vias(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
) -> Proposed {
    propose_head(copper, pcb, r, steps, ends, 1)
}

/// [`propose_with_vias`] for a head of `lines` lines: the move's one budget is
/// [`Budget::for_lines`] of them, two for
/// a Differential Pair's body.
pub(crate) fn propose_head(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    lines: usize,
) -> Proposed {
    let mut budget = Budget::for_lines(lines);
    let corners = corner_path(r.start, r.cursor, r.corner, r.posture);
    let mut found = modes::run(copper, pcb, r, steps, ends, &corners, &mut budget);
    if r.auto_shrink && r.mode.shrinks() {
        found = shrink::shrink(copper, pcb, r, steps, ends, &corners, found, &mut budget);
    }
    let found = areas::follow(copper, pcb, r, steps, ends, found, &mut budget);
    let mut out = match found.via.clone() {
        Some(change) => {
            let (r, steps, ends) = modes::across(r, steps, ends, &change);
            finish(copper, pcb, &r, &steps, &ends, found, &mut budget)
        }
        None => finish(copper, pcb, r, steps, ends, found, &mut budget),
    };
    out.steps = budget.used();
    out
}

/// The proposal from the path a mode `found`: each segment checked at its width,
/// clipped, smoothed with the neighbours it pushed (the last pass, its work out of
/// `budget`), split for look-ahead, and with what loop removal would delete if the click
/// ends the route. `r` is on the Layer the path runs on.
fn finish(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    found: modes::Found,
    budget: &mut Budget,
) -> Proposed {
    let path = found.path;
    let moved = push::Moved::of(&found.pushed);
    let restorations = vias::restored_lands(copper, pcb, r, steps, ends, &path);
    // The check and clip of the path the mode found are not charged; smoothing is.
    let unpaid = Tally::default();
    let check = checker(copper, pcb, r, &restorations, &moved, &unpaid);
    let paid = Tally::default();
    let smoothing_check = checker(copper, pcb, r, &restorations, &moved, &paid);
    let width_of = |i: usize| found.widths.get(i).copied().unwrap_or(r.width);
    let mut obstacles = Obstacles::default();
    let mut reached = vec![path[0]];
    let mut widths = Vec::new();
    let mut broken = Vec::new();
    let mut blocked = Vec::new();
    let mut violating = false;
    for (i, pair) in path.windows(2).enumerate() {
        let width = width_of(i);
        let hits = check(pair[0], pair[1], width);
        if hits.is_empty() {
            reached.push(pair[1]);
            widths.push(width);
            broken.push(false);
            continue;
        }
        if r.mode.violates() {
            violating = true;
            if r.mode == ObstacleMode::Highlight {
                obstacles.extend(hits);
            }
            reached.push(pair[1]);
            widths.push(width);
            broken.push(true);
            continue;
        }
        let clip = last_clear(&|a, b| check(a, b, width), pair[0], pair[1]);
        obstacles.extend(hits);
        if clip != pair[0] {
            reached.push(clip);
            widths.push(width);
            broken.push(false);
        }
        blocked.push(clip);
        blocked.extend_from_slice(&path[i + 1..]);
        break;
    }
    // A leg back onto copper the route laid before one of its Vias takes that loop out,
    // its Vias with it (`remove_loops_through_vias`): the route goes on from that earlier
    // leg, which smoothing then sees as the placed leg, so the corner left there is
    // smoothed, and any loop left on the Layer taken out, as in one leg. Not where
    // `auto_multilayer` changes Layer at the start of this path: the route's steps are
    // then not yet this Layer's.
    let mut back = None;
    let mut steps = steps;
    // Where the route came back partway along a segment, the leg's point it goes on from
    // is the router's corner, not a click: smoothing cuts it where it is sharp.
    let mut start_ours = false;
    let backed: Option<Request> = if found.via.is_none()
        && r.loops.through_vias
        && smoothing::loops_on(pcb, r)
        && let Some((came, request, ours)) =
            came_back(r, steps, &mut reached, &mut widths, &mut broken, &check)
    {
        steps = &steps[..came.step];
        back = Some(came);
        start_ours = ours;
        Some(request)
    } else {
        None
    };
    let r = backed.as_ref().unwrap_or(r);
    // Each stretch stays on its side of a Rule Area's edge where the width changes.
    let sides = areas::Sides::of(pcb, r);
    let on_side =
        |a: Point, b: Point, width: Nm| sides.as_ref().is_none_or(|s| s.fits(a, b, width));
    // Smoothing, the last pass: the route, then the neighbours against it as it now runs.
    // The leg starts where the leg before it ends at a Rule Area's edge (a width change):
    // the segment arriving there, for the join smoothing leaves at the leg's start. A leg
    // that starts at a Via joins no Track there: the leg before the Via is on another
    // Layer.
    let first = r.leg.first().copied().unwrap_or(r.start);
    let arriving = match steps.last() {
        Some(Step::Leg(l)) if l.layer == r.layer => arriving(&steps[steps.len() - 1..], &[first]),
        _ => None,
    }
    .map(|(a, _)| a);
    let smoothed = smoothing::route(
        copper,
        pcb,
        r,
        (&reached, arriving, start_ours),
        &widths,
        &broken,
        &|a, b, width, budget: &mut Budget| {
            let clear = on_side(a, b, width) && smoothing_check(a, b, width).is_empty();
            paid.pay(budget).is_ok() && clear
        },
        budget,
    );
    let kept = smoothed.kept;
    // The placed copper a loop removal inside the route takes out shows red, as the old
    // path loop removal deletes does.
    let loop_removed: Vec<Piece> = (smoothed.removed.iter())
        .map(|&(from, to, width)| Piece {
            layer: r.layer,
            net: r.net,
            width,
            from,
            to,
            sweep: Millideg(0),
        })
        .chain(back.iter().flat_map(|b: &Back| b.removed.iter().cloned()))
        .collect();
    let leg_kept = r.leg[..kept.unwrap_or(r.leg.len())].to_vec();
    let leg_width = r.width;
    let (mut reached, mut widths) = (smoothed.path, smoothed.widths);
    let current: Vec<(Point, Point, Nm)> = leg_kept
        .windows(2)
        .map(|w| (w[0], w[1], leg_width))
        .chain(
            reached
                .windows(2)
                .zip(&widths)
                .map(|(w, &width)| (w[0], w[1], width)),
        )
        .collect();
    let pushed = smoothing::neighbours(copper, pcb, r, steps, ends, &current, found.pushed, budget);
    if !blocked.is_empty() {
        let route = clipped::Route {
            copper,
            layer: r.layer,
            net: r.net,
            leg: &leg_kept,
            leg_width,
            micro: smoothing::micro_segment(pcb, r.net),
            earlier: clipped::earlier(copper, pcb, r.net, r.layer, steps, ends),
            hidden: pushed.iter().flat_map(|p| p.objects()).collect(),
        };
        route.clear_end(&mut reached, &mut widths);
        // The ghost runs on from where the route now ends.
        let end = *reached.last().expect("a route has its start");
        if blocked[0] != end {
            blocked.insert(0, end);
        }
    }
    let status = if !blocked.is_empty() {
        Status::Clipped
    } else if violating {
        Status::Violating
    } else {
        Status::Clear
    };
    let reaches = blocked.is_empty();
    let on_net = reaches && on_own_copper(copper, r.layer, r.net, r.cursor);
    let ends_route = on_net && r.auto_terminate;
    // The look-ahead is the last segment: a click places the rest.
    let (place, look_ahead) = if r.lookahead && !ends_route && reached.len() > 2 {
        let n = reached.len();
        (reached[..n - 1].to_vec(), reached[n - 2..].to_vec())
    } else {
        (reached, Vec::new())
    };
    // Past a Rule Area's edge the leg goes on at the width of the side `place` ends on.
    let leg_after = match (&sides, &place[..]) {
        (Some(sides), [.., a, b]) => Some(sides.width_at(*a, *b)).filter(|&w| w != leg_width),
        _ => None,
    };
    if widths.iter().all(|&w| w == leg_width) {
        widths.clear();
    }
    let mut out = Proposed {
        kept,
        back,
        place,
        look_ahead,
        blocked,
        status,
        ends_route,
        obstacles,
        fell_back: found.fell_back,
        pushed,
        via: found.via,
        shorter_on: found.shorter_on,
        widths,
        leg_width: leg_after,
        ..Proposed::default()
    };
    if ends_route && let Some(net) = r.net {
        let origin = r.origin.unwrap_or(RouteEnd {
            layer: r.layer,
            at: r.start,
        });
        let end = RouteEnd {
            layer: r.layer,
            at: r.cursor,
        };
        let narrowest = out.widths.iter().copied().min().unwrap_or(r.width);
        let width = r.narrowest.map_or(narrowest, |n| n.min(narrowest));
        let (removes, note) = loops::plan(pcb, copper, net, origin, end, width, &r.loops);
        out.removes = removes;
        out.note = note;
    } else if reaches && in_zone_only(copper, pcb, r.layer, r.net, r.cursor) {
        out.note = Some(Note::ZoneNotConnected);
    }
    out.removes.removed.extend(loop_removed);
    if r.corner.rounds() {
        out.arcs = round(copper, pcb, r, &leg_kept, &out);
    }
    out
}

/// Where the route's current leg comes back onto a leg it laid before one of its Vias
/// ([`back::find`]): the [`Back`], with `path` (its `widths` and `broken`) made to run on
/// from where it came back, the request as from that leg, which is then the placed leg,
/// and whether the request's start is the router's corner (it came back partway along a
/// segment) rather than one of the leg's corners. `check` says what a new piece breaks.
fn came_back(
    r: &Request,
    steps: &[Step],
    path: &mut Vec<Point>,
    widths: &mut Vec<Nm>,
    broken: &mut Vec<bool>,
    check: &impl Fn(Point, Point, Nm) -> Obstacles,
) -> Option<(Back, Request, bool)> {
    // The current leg as it would be placed: the placed points, then the path.
    let placed: &[Point] = if r.leg.last() == Some(&r.start) {
        &r.leg
    } else {
        &[]
    };
    let k = placed.len().saturating_sub(1);
    let line: Vec<Point> = placed[..k].iter().chain(path.iter()).copied().collect();
    let width = |i: usize| if i < k { r.width } else { widths[i - k] };
    let clear = |a: Point, b: Point, width: Nm| check(a, b, width).is_empty();
    let mut came = back::find(steps, r.layer, &line, &width, &clear)?;
    let Step::Leg(earlier) = &steps[came.back.step] else {
        unreachable!("a leg");
    };
    came.back.removed = back::removed(steps, &came, &line, placed, r.width, r.layer, r.net);
    let j = came.segment;
    // The path runs on from the leg's last point before where it came back, so that the
    // corner there is the router's, not a click's: smoothing may smooth it, and in Any
    // Angle cut it where it is sharp. Where the route came back at a corner, that corner
    // stays (it may hold a click).
    let corner = *came.back.leg.last().expect("a leg has its start");
    let mut rest = vec![corner];
    let mut rest_widths = Vec::new();
    let mut rest_broken = Vec::new();
    // Where the route goes on straight along the leg it came back onto, the point it
    // came back at is no corner.
    let straight = width(j) == earlier.width && smoothing::on_segment(came.at, corner, line[j + 1]);
    if came.at != corner && !straight {
        rest.push(came.at);
        rest_widths.push(earlier.width);
        rest_broken.push(false);
    }
    rest.extend_from_slice(&line[j + 1..]);
    rest_widths.extend((j..line.len() - 1).map(width));
    rest_broken.extend((j..line.len() - 1).map(|i| i >= k && broken[i - k]));
    *path = rest;
    *widths = rest_widths;
    *broken = rest_broken;
    let request = Request {
        start: path[0],
        width: earlier.width,
        leg: came.back.leg.clone(),
        leg_arcs: earlier.arcs.clone(),
        ..r.clone()
    };
    Some((came.back, request, came.at != corner))
}

/// The arcs at the corners `proposed` makes in `45_arc` and `90_arc`: where the path
/// leaves the placed leg (`leg`, as smoothing kept it), and at each corner of `place` and
/// `look_ahead`. Each arc is fitted to its legs and shrunk to keep the rules against the
/// board with the neighbours where `proposed` pushes them; a corner at a change of width
/// stays sharp. The checks spend none of the move's budget.
fn round(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    leg: &[Point],
    proposed: &Proposed,
) -> Vec<ArcCorner> {
    let ahead = proposed.look_ahead.get(1..).unwrap_or_default();
    let path: Vec<Point> = proposed.place.iter().chain(ahead).copied().collect();
    if path.len() < 2 {
        return Vec::new();
    }
    // The leg's last placed segment, where the path turns off it.
    let before = (leg.len() >= 2 && leg.last() == path.first()).then(|| leg[leg.len() - 2]);
    let earlier = before.filter(|_| leg.len() >= 3).and_then(|p| {
        let want = arcs::recorded(&r.leg_arcs, r.width);
        want(p)
    });
    let offset = usize::from(before.is_some());
    let points: Vec<Point> = before.into_iter().chain(path.iter().copied()).collect();
    // Each segment's width: the leg's, then the path's.
    let width = |i: usize| -> Nm {
        if i < offset {
            r.width
        } else {
            proposed.widths.get(i - offset).copied().unwrap_or(r.width)
        }
    };
    let n = points.len();
    let want = |i: usize| -> Option<arcs::Want> {
        if i == 0 && offset == 1 {
            return earlier;
        }
        (i > 0 && i + 1 < n && width(i - 1) == width(i)).then(|| arcs::Want {
            radius: r.arc_radius,
            floor: Nm(width(i).0 / 2),
        })
    };
    let moved = push::Moved::of(&proposed.pushed);
    let ignore: Vec<Uuid> = r.ignore.iter().chain(&moved.hidden).copied().collect();
    let tally = Tally::default();
    let violates = r.mode.violates();
    // An arc is at its corner's width on every side it rounds into, or the corner stays
    // sharp: one on an edge may round across it.
    let sides = areas::Sides::of(pcb, r);
    let mut clear = |i: usize, arc: &TrackGeometry| {
        let track = (r.layer, width(i), r.net);
        if sides
            .as_ref()
            .is_some_and(|s| !s.fits_along(&crate::drc::track_points(arc), width(i)))
        {
            return false;
        }
        violates
            || (check_geometry(copper, pcb, track, &ignore, arc, &tally)
                .without_nets(&r.partners)
                .is_empty()
                && moved
                    .shape_hits(pcb, track, &Shape::track(arc, track.1), &tally)
                    .is_empty())
    };
    let micro = smoothing::micro_segment(pcb, r.net);
    arcs::fit(&points, &want, micro, &mut clear)
        .into_iter()
        .map(|f| ArcCorner {
            at: points[f.vertex],
            radius: f.radius,
        })
        .collect()
}

/// The `walkaround` path: `corners` when they keep the rules, else `corners` walked round
/// what is in the way, with turns of more than 45° cut in the 45° Corner mode. When no
/// walked path keeps the rules, why not. The work comes out of `budget`.
fn walk_around(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    corners: &[Point],
    budget: &mut Budget,
) -> Result<Vec<Point>, FallbackReason> {
    let moved = push::Moved::of(&r.moved);
    let tally = Tally::default();
    let keeps_rules = |path: &[Point], budget: &mut Budget| {
        let restorations = vias::restored_lands(copper, pcb, r, steps, ends, path);
        let check = checker(copper, pcb, r, &restorations, &moved, &tally);
        let keeps = path
            .windows(2)
            .all(|w| check(w[0], w[1], r.width).is_empty());
        tally.pay(budget).map_err(|_| FallbackReason::Budget)?;
        Ok(keeps)
    };
    if keeps_rules(corners, budget)? {
        return Ok(corners.to_vec());
    }
    let overlay = board::Laid {
        lines: false,
        joints: false,
        moved: &r.moved,
        placed: Vec::new(),
        pair: board::pair_of(r),
    };
    let walked = walk::walk(
        copper,
        pcb,
        (r.layer, r.width, r.net),
        r.corner.straight(),
        &r.ignore,
        overlay,
        corners,
        budget,
    )?;
    if !keeps_rules(&walked, budget)? {
        return Err(FallbackReason::Blocked);
    }
    // A cut or a clean-up ends on the walked path, so the walked path's restored lands are
    // the ones it can meet.
    let restorations = vias::restored_lands(copper, pcb, r, steps, ends, &walked);
    let check = checker(copper, pcb, r, &restorations, &moved, &tally);
    let clear = |a, b| check(a, b, r.width).is_empty();
    let walked = if r.corner.straight() == CornerMode::Deg45 {
        let cut = walk::corners_45(walked, &clear);
        tally.pay(budget).map_err(|_| FallbackReason::Budget)?;
        cut
    } else {
        walked
    };
    // Hugging a line of many short corners leaves partial steps a few nanometres long,
    // which DRC flags as micro-segments: they go here, and a walk that keeps one fails.
    // The clean-up spends no budget.
    let unpaid = Tally::default();
    let check = checker(copper, pcb, r, &restorations, &moved, &unpaid);
    let clear = |a, b| check(a, b, r.width).is_empty();
    let walked = smoothing::clean_route(pcb, r, &walked, &clear);
    if smoothing::has_micro_segment(pcb, r.net, &walked) {
        return Err(FallbackReason::Blocked);
    }
    Ok(walked)
}

/// What a segment of a given width breaks the rules with, Via lands the route restores
/// included, on the board with the `moved` neighbours in their new places. Each check's
/// work goes in `tally`.
fn checker<'a>(
    copper: &'a Copper,
    pcb: &'a PcbDocument,
    r: &'a Request,
    restorations: &'a [(Shape, Obstacles)],
    moved: &'a push::Moved,
    tally: &'a Tally,
) -> impl Fn(Point, Point, Nm) -> Obstacles + 'a {
    let ignore: Vec<Uuid> = r.ignore.iter().chain(&moved.hidden).copied().collect();
    move |from, to, width| {
        let track = (r.layer, width, r.net);
        let mut found =
            check(copper, pcb, track, &ignore, from, to, tally).without_nets(&r.partners);
        found.extend(Obstacles {
            copper: moved.hits(pcb, track, from, to, tally),
            ..Obstacles::default()
        });
        for (land, hits) in restorations {
            if land.contains(from) || land.contains(to) {
                found.extend(hits.clone());
            }
        }
        found
    }
}

/// What a segment from `from` to `to` of a Track `(layer, width, net)` breaks the rules
/// with on the board, leaving out the objects in `ignore`. Its work goes in `tally`.
fn check(
    copper: &Copper,
    pcb: &PcbDocument,
    (layer, width, net): (Uuid, Nm, Option<Uuid>),
    ignore: &[Uuid],
    from: Point,
    to: Point,
    tally: &Tally,
) -> Obstacles {
    let geometry = TrackGeometry::Line { from, to };
    check_geometry(copper, pcb, (layer, width, net), ignore, &geometry, tally)
}

/// What a Track of `(layer, width, net)` along `geometry` breaks the rules with on the
/// board, leaving out the objects in `ignore`: other-Net copper, Keepouts, the edges and
/// non-plated holes, as the Track Tool sees them.
pub(crate) fn obstacles(
    copper: &Copper,
    pcb: &PcbDocument,
    track: (Uuid, Nm, Option<Uuid>),
    ignore: &[Uuid],
    geometry: &TrackGeometry,
) -> Obstacles {
    check_geometry(copper, pcb, track, ignore, geometry, &Tally::default())
}

/// [`check`] for a Track of any geometry, an Arc Track's included.
fn check_geometry(
    copper: &Copper,
    pcb: &PcbDocument,
    (layer, width, net): (Uuid, Nm, Option<Uuid>),
    ignore: &[Uuid],
    geometry: &TrackGeometry,
    tally: &Tally,
) -> Obstacles {
    let proposal = Proposal::Track {
        layer,
        geometry: *geometry,
        width,
        net,
    };
    tally.tests(tally::CHECK_STEPS);
    let (mut edges, tested) = edges_hit_and_tests(pcb, &proposal);
    tally.tests(tested);
    edges.extend(holes_hit(copper, pcb, &proposal, tally));
    let (hits, work) = copper.clearance_and_work(pcb, &proposal, ignore);
    tally.note(work);
    tally.boxes(pcb.keepouts().count() as u64);
    Obstacles {
        copper: hits,
        keepouts: crate::keepout::keepouts_hit(pcb, &proposal),
        edges,
    }
}

/// The non-plated holes a proposed Track comes closer to than the Net's
/// `edge_clearance`, by their Footprint instance or Free Pad. Its work goes in `tally`.
fn holes_hit(copper: &Copper, pcb: &PcbDocument, proposal: &Proposal, tally: &Tally) -> Vec<Uuid> {
    let Proposal::Track {
        geometry,
        width,
        net,
        ..
    } = *proposal
    else {
        return Vec::new();
    };
    let Some(required) = crate::rules::net_rules(pcb, net).edge_clearance else {
        return Vec::new();
    };
    let shape = Shape::track(&geometry, width);
    let (lo, hi) = shape.bounds();
    copper
        .bare_holes()
        .filter(|hole| {
            let (a, b) = hole.shape.bounds();
            let apart = (a[0] - hi[0])
                .max(lo[0] - b[0])
                .max(a[1] - hi[1])
                .max(lo[1] - b[1]);
            tally.boxes(1);
            apart < required.0 && {
                let (d, work) = shape.distance_and_work(&hole.shape);
                tally.note(work);
                d < required.0 as f64
            }
        })
        .filter_map(|hole| hole.objects.first().copied())
        .collect()
}

/// The Board Outline and Board Cutouts `proposal` comes closer to than the Net's
/// `edge_clearance`, or crosses to the wrong side of.
pub fn edges_hit(pcb: &PcbDocument, proposal: &Proposal) -> Vec<Uuid> {
    edges_hit_and_tests(pcb, proposal).0
}

/// [`edges_hit`], with how many edges it tested.
fn edges_hit_and_tests(pcb: &PcbDocument, proposal: &Proposal) -> (Vec<Uuid>, u64) {
    // The Board Outline cuts through a Castellated Pad, as DRC allows.
    let castellated = matches!(proposal, Proposal::Pad { pad, .. } if pad.castellated);
    let (shape, (a, b), net) = match *proposal {
        Proposal::Pad { ref pad, .. } => {
            let mut shape = Shape { prims: Vec::new() };
            for (layer, piece) in proposal.pieces(pcb).0 {
                if proposal.has_land(layer) {
                    shape.prims.extend(piece.prims);
                }
            }
            if shape.prims.is_empty() {
                return (Vec::new(), 0);
            }
            let centre = crate::placed::placed_free_pad(pad).copper_center();
            (shape, (centre, centre), pad.net)
        }
        Proposal::Track {
            geometry,
            width,
            net,
            ..
        } => (Shape::track(&geometry, width), geometry.ends(), net),
        Proposal::Via {
            span,
            diameter,
            at,
            net,
            ..
        } => {
            let largest = pcb
                .span_layers(span)
                .into_iter()
                .filter(|&l| proposal.has_land(l))
                .map(|l| diameter.on(span, l))
                .max();
            let Some(largest) = largest else {
                return (Vec::new(), 0);
            };
            (Shape::disc(at, largest), (at, at), net)
        }
    };
    let Some(required) = crate::rules::net_rules(pcb, net).edge_clearance else {
        return (Vec::new(), 0);
    };
    let all = crate::drc::edge::Edge::all(pcb);
    let tested = all.len() as u64;
    let hit = all
        .into_iter()
        .filter(|edge| !(castellated && edge.keeps_inside))
        .filter(|edge| {
            let wrong_side = [a, b]
                .iter()
                .any(|p| edge.contains([p.x.0, p.y.0]) != edge.keeps_inside);
            wrong_side || edge.gap(&shape).0 < required.0 as f64
        })
        .map(|edge| edge.uuid)
        .collect();
    (hit, tested)
}

/// Whether `at` is on a Pad, Free Pad, Via or Track of `net` on `layer`. Zones don't end
/// a route.
fn on_own_copper(copper: &Copper, layer: Uuid, net: Option<Uuid>, at: Point) -> bool {
    let Some(net) = net else {
        return false;
    };
    copper
        .items_at(layer, at)
        .into_iter()
        .any(|i| !matches!(i, Item::Zone { .. }) && copper.net(i) == Some(net))
}

/// Whether `at` is in a `zones_only` Zone of `net` on `layer`.
fn in_zone_only(
    copper: &Copper,
    pcb: &PcbDocument,
    layer: Uuid,
    net: Option<Uuid>,
    at: Point,
) -> bool {
    let Some(net) = net else {
        return false;
    };
    copper.items_at(layer, at).into_iter().any(|i| match i {
        Item::Zone { zone, .. } => {
            copper.net(i) == Some(net)
                && pcb
                    .zone(zone)
                    .is_some_and(|z| z.pour_over == PourOver::ZonesOnly)
        }
        _ => false,
    })
}

/// A stretch of placed route on one Layer at one width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leg {
    pub layer: Uuid,
    pub width: Nm,
    pub points: Vec<Point>,
    /// The corners placed in `45_arc` or `90_arc`, by place, with the radius each fitted
    /// when it was placed. Only a corner between two placed segments is here: the last
    /// point's arc still follows the cursor, and the next click records it.
    pub arcs: Vec<ArcCorner>,
}

impl Leg {
    /// A leg with no rounded corners.
    pub fn new(layer: Uuid, width: Nm, points: Vec<Point>) -> Leg {
        Leg {
            layer,
            width,
            points,
            arcs: Vec::new(),
        }
    }

    /// Keeps the rounded corners that are still corners of the leg, and takes those of
    /// `arcs` that now are (in place of any recorded there before).
    fn record(&mut self, arcs: &[ArcCorner]) {
        let n = self.points.len();
        let inner = &self.points[1.min(n)..n.saturating_sub(1).max(1.min(n))];
        self.arcs.retain(|a| inner.contains(&a.at));
        for arc in arcs.iter().filter(|a| inner.contains(&a.at)) {
            self.arcs.retain(|a| a.at != arc.at);
            self.arcs.push(*arc);
        }
    }

    /// The leg's copper: each segment's straight stretch and each rounded corner's arc,
    /// fitted to its legs, in order.
    pub fn geometry(&self) -> Vec<TrackGeometry> {
        let want = arcs::recorded(&self.arcs, self.width);
        let fillets = arcs::fit(
            &self.points,
            &|i| want(self.points[i]),
            Nm::ZERO,
            &mut |_, _| true,
        );
        arcs::pieces(&self.points, &fillets)
            .into_iter()
            .map(|(_, g)| g)
            .collect()
    }
}

/// One physical Via held by the Track Tool until the route commits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteVia {
    pub span: reda_model::LayerSpan,
    pub diameter: reda_model::ViaDiameter,
    pub hole: Nm,
    pub unused_layers: reda_model::UnusedLayers,
}

/// What a route has placed, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Leg(Leg),
    /// A single placement, undone together even when its stack has several Vias.
    Via(Point, Vec<RouteVia>),
}

/// The Commands that commit a route, and what loop removal decided.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Commit {
    /// `{id, params}` steps, in order: loop-removal deletes, the pieces of split Tracks
    /// that stay, the pushed neighbours (`pcb.track.set`, `.add`, `.delete`), then the
    /// route's Tracks and Vias.
    pub steps: Vec<Value>,
    /// Where the route's own Tracks and Vias start in `steps`.
    pub route_start: usize,
    pub removes: Removal,
    pub note: Option<Note>,
}

impl Commit {
    /// The one Command to run: a single Track with nothing else as a plain
    /// `pcb.track.add`, anything more as one `batch` (one Journal entry, one undo step).
    pub fn command(&self) -> Option<(String, Value)> {
        match self.steps.len() {
            0 => None,
            1 => Some((
                self.steps[0]["id"].as_str().expect("a step id").to_owned(),
                self.steps[0]["params"].clone(),
            )),
            _ => Some(("batch".to_owned(), json!({ "commands": self.steps }))),
        }
    }
}

/// The Commands that commit `steps` on `net` with the neighbours it `pushed`: with loop
/// removal, the old path between the route's two ends goes in the same batch, before the
/// new copper. Each pushed line keeps its Tracks' UUIDs on its first pieces, in order
/// (`pcb.track.set`); further pieces are new Tracks (`pcb.track.add`), and Tracks left
/// over go (`pcb.track.delete`).
pub fn commit(
    copper: &Copper,
    pcb: &PcbDocument,
    net: Option<Uuid>,
    steps: &[Step],
    pushed: &[Pushed],
    options: &LoopOptions,
) -> Commit {
    let mut out = Commit::default();
    let legs: Vec<&Leg> = steps
        .iter()
        .filter_map(|s| match s {
            Step::Leg(l) if l.points.len() > 1 => Some(l),
            _ => None,
        })
        .collect();
    if let (Some(net), Some(first), Some(last)) = (net, legs.first(), legs.last()) {
        let origin = RouteEnd {
            layer: first.layer,
            at: first.points[0],
        };
        let end = RouteEnd {
            layer: last.layer,
            at: *last.points.last().expect("two points"),
        };
        let width = legs.iter().map(|l| l.width).min().expect("a leg");
        let (removes, note) = loops::plan(pcb, copper, net, origin, end, width, options);
        out.removes = removes;
        out.note = note;
    }
    out.steps.extend(out.removes.deletes(pcb));
    for piece in &out.removes.keep {
        let mut from = point(piece.from);
        if piece.sweep.0 != 0 {
            from["sweep"] = json!(piece.sweep.0);
        }
        let params = json!({
            "net": net, "layer": piece.layer,
            "points": [from, point(piece.to)],
            "width": piece.width.0,
        });
        out.steps
            .push(json!({"id": "pcb.track.add", "params": params}));
    }
    for line in pushed {
        out.steps.extend(push::commit_line(line));
    }
    out.route_start = out.steps.len();
    let mut laid = Laid::default();
    for step in steps {
        match step {
            Step::Leg(leg) if leg.points.len() > 1 => {
                for run in laid.lay(leg) {
                    laid.steps.push((out.steps.len(), run));
                    out.steps.push(json!({"id": "pcb.track.add", "params": {
                        "net": net, "layer": leg.layer, "points": [], "width": leg.width.0
                    }}));
                }
            }
            Step::Leg(_) => {}
            Step::Via(at, members) => {
                out.steps
                    .extend(members.iter().map(|via| via_step(*at, net, via)));
            }
        }
    }
    // A corner where another run or a Via meets the route stays sharp, so that copper
    // stays joined to it.
    let mut joints: Vec<Point> = steps
        .iter()
        .filter_map(|s| match s {
            Step::Via(at, _) => Some(*at),
            Step::Leg(_) => None,
        })
        .collect();
    for run in &laid.runs {
        joints.extend([run.points[0], *run.points.last().expect("a run")]);
    }
    let moved = push::Moved::of(pushed);
    let micro = smoothing::micro_segment(pcb, net);
    for (index, run) in laid.steps {
        let run = &laid.runs[run];
        let recorded = arcs::recorded(&run.arcs, run.width);
        let want = |i: usize| {
            let p = run.points[i];
            (!joints.contains(&p)).then(|| recorded(p)).flatten()
        };
        // The arcs keep the rules as the proposals checked them; this holds them to it
        // with every neighbour where the route leaves it.
        let tally = Tally::default();
        let track = (run.layer, run.width, net);
        let mut clear = |_: usize, arc: &TrackGeometry| {
            check_geometry(copper, pcb, track, &moved.hidden, arc, &tally).is_empty()
                && moved
                    .shape_hits(pcb, track, &Shape::track(arc, run.width), &tally)
                    .is_empty()
        };
        let fillets = arcs::fit(&run.points, &want, micro, &mut clear);
        out.steps[index]["params"]["points"] = json!(path_points(&run.points, &fillets));
    }
    out
}

/// The `pcb.via.add` step that places `via` of `net` at `at`.
pub(crate) fn via_step(at: Point, net: Option<Uuid>, via: &RouteVia) -> Value {
    let diameter = if via.diameter.middle.is_none() && via.diameter.end.is_none() {
        json!(via.diameter.start)
    } else {
        json!(via.diameter)
    };
    let params = json!({"at": point(at), "net": net,
        "from": via.span.from, "to": via.span.to, "diameter": diameter,
        "hole": via.hole, "unused_layers": via.unused_layers});
    json!({"id": "pcb.via.add", "params": params})
}

/// `points` with `fillets` at their corners as `pcb.track.add` takes them: each piece's
/// start, an arc's with its `sweep`, and the end.
pub(crate) fn path_points(points: &[Point], fillets: &[arcs::Fillet]) -> Vec<Value> {
    let pieces = arcs::pieces(points, fillets);
    let mut out: Vec<Value> = pieces
        .iter()
        .map(|(_, g)| {
            let (from, _) = g.ends();
            let mut p = point(from);
            if let TrackGeometry::Arc { sweep, .. } = g {
                p["sweep"] = json!(sweep.0);
            }
            p
        })
        .collect();
    if let Some((_, last)) = pieces.last() {
        out.push(point(last.ends().1));
    }
    out
}

/// The route's copper as laid so far: runs of segments, each one `pcb.track.add`.
///
/// A route can cover its own copper again, as when a click lies just past an obstacle
/// and the next leg walks back round the same corners. The copper is laid once: a stretch
/// of a leg that lies along a laid segment of the same Layer and width is left out, and
/// where the leg joins or leaves that segment partway along it, the segment is split
/// there, so the joint is a T-junction rather than two Tracks overlapping in a hairpin.
#[derive(Default)]
struct Laid {
    runs: Vec<Run>,
    /// The step that lays each run, by index into the Commit's steps and into `runs`.
    steps: Vec<(usize, usize)>,
}

struct Run {
    layer: Uuid,
    width: Nm,
    points: Vec<Point>,
    /// The rounded corners of the legs it was laid from.
    arcs: Vec<ArcCorner>,
}

impl Laid {
    /// Adds `leg`'s copper that is not laid yet, and returns the indices of its new runs.
    fn lay(&mut self, leg: &Leg) -> Vec<usize> {
        let mut fresh: Vec<usize> = Vec::new();
        let mut open: Option<usize> = None;
        for pair in leg.points.windows(2) {
            let (from, to) = (pair[0], pair[1]);
            if from == to {
                continue;
            }
            // Where this segment joins or leaves laid copper partway along it.
            for end in [from, to] {
                self.split_at(leg.layer, leg.width, end, from, to);
            }
            for (a, b) in self.uncovered(leg.layer, leg.width, from, to) {
                match open {
                    Some(run) if *self.runs[run].points.last().expect("a run") == a => {
                        self.runs[run].points.push(b);
                    }
                    _ => {
                        self.runs.push(Run {
                            layer: leg.layer,
                            width: leg.width,
                            points: vec![a, b],
                            arcs: leg.arcs.clone(),
                        });
                        open = Some(self.runs.len() - 1);
                        fresh.push(self.runs.len() - 1);
                    }
                }
            }
            if open.is_some_and(|run| *self.runs[run].points.last().expect("a run") != to) {
                open = None;
            }
        }
        fresh
    }

    /// The laid segments of `layer` and `width`, as (run, index of its first point).
    fn segments(&self, layer: Uuid, width: Nm) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.runs
            .iter()
            .enumerate()
            .filter(move |(_, r)| r.layer == layer && r.width == width)
            .flat_map(|(i, r)| (0..r.points.len() - 1).map(move |j| (i, j)))
    }

    fn segment(&self, (run, j): (usize, usize)) -> (Point, Point) {
        let points = &self.runs[run].points;
        (points[j], points[j + 1])
    }

    /// Splits each laid segment that runs along `from`-`to` and has `at` strictly inside
    /// it, at `at`.
    fn split_at(&mut self, layer: Uuid, width: Nm, at: Point, from: Point, to: Point) {
        let found: Vec<(usize, usize)> = self
            .segments(layer, width)
            .filter(|&key| {
                let (a, b) = self.segment(key);
                strictly_inside(at, a, b) && overlap(from, to, a, b).is_some()
            })
            .collect();
        // From the back, so an earlier split leaves the later indices of a run in place.
        for (run, j) in found.into_iter().rev() {
            self.runs[run].points.insert(j + 1, at);
        }
    }

    /// The stretches of `from`-`to` that no laid segment of `layer` and `width` covers, in
    /// order from `from`.
    fn uncovered(&self, layer: Uuid, width: Nm, from: Point, to: Point) -> Vec<(Point, Point)> {
        let mut covered: Vec<((i128, Point), (i128, Point))> = self
            .segments(layer, width)
            .filter_map(|key| {
                let (a, b) = self.segment(key);
                overlap(from, to, a, b)
            })
            .collect();
        covered.sort_by_key(|(start, _)| start.0);
        let mut out = Vec::new();
        let mut at = (0, from);
        for (start, end) in covered {
            if start.0 > at.0 {
                out.push((at.1, start.1));
            }
            if end.0 > at.0 {
                at = end;
            }
        }
        if at.0 < along(from, to, to) {
            out.push((at.1, to));
        }
        out
    }
}

/// How far `p` is along `from`-`to`, scaled by the segment's squared length.
fn along(from: Point, to: Point, p: Point) -> i128 {
    let d = (i128::from(to.x.0 - from.x.0), i128::from(to.y.0 - from.y.0));
    d.0 * i128::from(p.x.0 - from.x.0) + d.1 * i128::from(p.y.0 - from.y.0)
}

/// How far, in nanometres, a point may lie off a line and still count as on it: corners
/// at 45° are rounded to the nanometre, so a leg back along a diagonal the route laid can
/// miss it by that much, and would otherwise lie beside it, meeting it at 0°.
const ROUNDING: i128 = 2;

/// Whether `p` lies on the line through `from` and `to`, within [`ROUNDING`].
fn on_line(from: Point, to: Point, p: Point) -> bool {
    let d = (i128::from(to.x.0 - from.x.0), i128::from(to.y.0 - from.y.0));
    let cross = d.0 * i128::from(p.y.0 - from.y.0) - d.1 * i128::from(p.x.0 - from.x.0);
    cross * cross <= ROUNDING * ROUNDING * (d.0 * d.0 + d.1 * d.1)
}

/// Where `a`-`b` lies along `from`-`to` for a length, as the stretch's two ends with how
/// far along each is; `None` unless they are on one line and share more than a point.
fn overlap(from: Point, to: Point, a: Point, b: Point) -> Option<((i128, Point), (i128, Point))> {
    if !(on_line(from, to, a) && on_line(from, to, b)) {
        return None;
    }
    let length = along(from, to, to);
    let (ta, tb) = ((along(from, to, a), a), (along(from, to, b), b));
    let (low, high) = if ta.0 <= tb.0 { (ta, tb) } else { (tb, ta) };
    let start = if low.0 > 0 { low } else { (0, from) };
    let end = if high.0 < length { high } else { (length, to) };
    (start.0 < end.0).then_some((start, end))
}

/// Whether `p` lies on `a`-`b`, away from both ends.
fn strictly_inside(p: Point, a: Point, b: Point) -> bool {
    p != a && p != b && on_line(a, b, p) && {
        let t = along(a, b, p);
        t > 0 && t < along(a, b, b)
    }
}

fn point(p: Point) -> Value {
    json!({"x": p.x.0, "y": p.y.0})
}
