//! Routing a Differential Pair without a cursor: `pcb.diff_pair.route` and
//! `pcb.diff_pair.route_preview`.
//!
//! Both read only their params, never a Preference, and no Net's remembered width or Via
//! size: a setting left out takes the Preference's shipped default. They refuse a click or
//! an `end` on another Net's copper and an `end` on another Layer, as `pcb.track.route`
//! does. The pair starts on one Pad, Via or Track
//! end per Net, or at a point on the pair's routed copper (which splits both Tracks there);
//! each click is a point of the centreline, and `end` names one target per Net, which the
//! route ends on with both Lead-ins. The edit commits what the Differential Pair Tool
//! would, as one undo step; the preview returns the same as geometry.

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Registry, Unavailable,
};
use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::layer::LayerRef;
use super::outline::PointParam;
use super::several_route::{
    NetLegGeometry, NetViaGeometry, geometry, length_of, pushed_geometry, pushed_tracks,
    refuse_foreign, shared_members, short_at, unreached_error,
};
use super::track::copper_layer;
use super::track_route::{
    ClickFellBack, EndParam, PushedGeometry, Reached, StartParam, ViaParam, anchor, net_name,
    refused, run_steps,
};
use super::{board_copper, needs_pcb, pcb, positive};
use crate::copper::Copper;
use crate::route::pair::{
    self, PairChange, PairClick as Click, PairRoute, PairSettings, PairSizing, PairStart,
    PairViaPattern, StartKind,
};
use crate::route::{
    ARC_RADIUS, Commit, CornerMode, Hugging, HuggingStyle, LaidPiece, LoopOptions,
    MAX_PAD_ENTRY_STABILITY, ObstacleMode, Smoothing, SmoothingOptions, ViaStagger, WidthMode,
};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(DiffPairRoute);
    registry.add(DiffPairRoutePreview);
}

/// Where a pair route starts.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PairStartParam {
    /// One Pad, Via, Free Pad or Track end per Net, in either order.
    Ends([StartParam; 2]),
    /// A point on the pair's routed copper: a free Track end, or the middle of a
    /// straight coupled stretch, which splits both Tracks there.
    Point(PairPoint),
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PairPoint {
    pub at: PointParam,
    /// The copper Layer.
    pub layer: LayerRef,
}

/// One click: a point of the centreline.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PairClick {
    pub at: PointParam,
    /// A Layer change at this click: two Vias, one per Net, of one type and one size, set
    /// out by `via_pattern` about the click, the Tracks spreading into them. The route goes
    /// on along `to_layer` from them, coupling again, at that Layer's width and gap.
    #[serde(default)]
    pub via: Option<ViaParam>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiffPairRouteParams {
    /// The Differential Pair's UUID.
    pub pair: Uuid,
    /// One start per Net, or a point on the pair's routed copper.
    pub start: PairStartParam,
    /// The Layer the route starts on, where the starts do not fix it.
    #[serde(default)]
    pub layer: Option<LayerRef>,
    /// The clicks, in order: points of the centreline between the two Tracks.
    #[serde(default)]
    pub points: Vec<PairClick>,
    /// One target per Net, in either order: the route ends there with both Lead-ins.
    #[serde(default)]
    pub end: Option<[EndParam; 2]>,
    /// The width of both Tracks for this route only, clipped to the pair's limits on each
    /// Layer. Left out, the pair's `preferred` width there, else its Nets' Track width.
    #[serde(default)]
    pub width: Option<Length>,
    /// The edge-to-edge gap, clipped the same way. Left out, the pair's `preferred` gap on
    /// the Layer, else the clearance between its Nets.
    #[serde(default)]
    pub gap: Option<Length>,
    /// Commits the part reached when a click can't be reached; without it the Command
    /// fails and changes nothing.
    #[serde(default)]
    pub partial: bool,
    /// What the pair does at copper in its way, moving as one body two Tracks wide:
    /// `push`, `hug_push`, `walkaround`, `stop` or `ignore`, as in the Track Tool, with
    /// its fallback chain; `auto` and `auto_multilayer` act as `push`.
    #[serde(default)]
    pub obstacle_mode: ObstacleMode,
    /// How the centreline turns corners between clicks: `45`, `45_arc`, `90`, `90_arc`
    /// or `any`. A sharp corner mitres both Tracks; in the arc modes each bend is two
    /// concentric arcs. The gap is exact through every corner.
    #[serde(default)]
    pub corner: CornerMode,
    /// The largest radius of the centreline's arc at a bend in `45_arc` and `90_arc`
    /// (`pcb.route.arc_radius`): it shrinks to fit the legs and the rules, and a bend
    /// whose inner Track can't keep half its width as radius is sharp.
    #[serde(default = "arc_radius")]
    pub arc_radius: Length,
    /// How strongly the pair is smoothed, as one body that keeps its width and gap
    /// (`pcb.route.smoothing`): `off`, `weak` or `strong`.
    #[serde(default)]
    pub smoothing: Smoothing,
    /// How strongly the neighbours the pair pushes are smoothed
    /// (`pcb.route.smoothing_neighbours`): `off`, `weak` or `strong`.
    #[serde(default = "weak")]
    pub smoothing_neighbours: Smoothing,
    /// How firmly smoothing keeps a centred entry into a Pad
    /// (`pcb.route.pad_entry_stability`): 0 (off) to 10.
    #[serde(default = "five")]
    pub pad_entry_stability: u8,
    /// Whether a push moves unlocked Vias and T-junctions, each with the Tracks on it
    /// (`pcb.route.push_vias`). Off, they stay where they are.
    #[serde(default = "yes")]
    pub push_vias: bool,
    /// How pushed neighbours corner (`pcb.route.hugging_style`), where the push touches
    /// them: `45` (straight segments), `mixed` (straight against straight obstacles, arcs
    /// against curved ones) or `rounded` (an arc at every corner).
    #[serde(default)]
    pub hugging_style: HuggingStyle,
    /// In `mixed`, an arc of a radius under this many Track widths becomes straight
    /// segments (`pcb.route.min_arc_ratio`); 0 means always arcs.
    #[serde(default = "crate::route::min_arc_ratio")]
    pub min_arc_ratio: f64,
    /// Loop removal, per Net; an old path goes only when both Nets' can.
    #[serde(default = "yes")]
    pub loop_removal: bool,
    #[serde(default = "yes")]
    pub remove_antennas: bool,
    #[serde(default = "yes")]
    pub remove_loops_through_vias: bool,
    /// Where a click's two Vias go (`pcb.route.pair_via_pattern`): `side_by_side`, square
    /// across the pair's direction, or `staggered`, one ahead of the other (the positive
    /// Net's). Either way as close as the clearance and `hole_to_hole` between the two Nets
    /// allow, and never nearer across than the pitch.
    #[serde(default)]
    pub via_pattern: PairViaPattern,
    /// How a click's `via` of several Vias is set out per Net (`pcb.route.via_stagger`), as
    /// in `pcb.track.route`: both Nets' Staggered Vias run along the direction of travel
    /// from where the pattern puts them, taking the same turn. A click whose Vias find no
    /// clear direction is not reached.
    #[serde(default)]
    pub via_stagger: ViaStagger,
    /// Lets the two Tracks pass on either side of an obstacle a push can't move, such as a
    /// Pad, a locked Via or a Keepout, where a click takes the centreline at it
    /// (`pcb.route.pair_split`). Each Track keeps the rule clearance on its side, and the
    /// two couple again as soon as there is room.
    #[serde(default)]
    pub pair_split: bool,
    /// Where the pair won't fit a tight spot, or would go round it, it narrows to its
    /// rule's `width.min` and `gap.min` together through it and returns to its values past
    /// it (`pcb.route.auto_shrink`). Not in `stop`, `ignore` or `highlight`.
    #[serde(default)]
    pub auto_shrink: bool,
}

fn arc_radius() -> Length {
    Length(ARC_RADIUS)
}

fn yes() -> bool {
    true
}

fn weak() -> Smoothing {
    SmoothingOptions::default().neighbours
}

fn five() -> u8 {
    SmoothingOptions::default().pad_entry_stability
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DiffPairRouteResult {
    pub reached: Reached,
    /// The Routed Length placed per Track, the positive Net's first: the plain sum of its
    /// new Tracks, an arc's along its curve.
    pub length: [Nm; 2],
    /// The new Tracks.
    pub tracks: Vec<Uuid>,
    /// The Vias placed, Layer change by Layer change, the positive Net's first.
    pub vias: Vec<Uuid>,
    /// The neighbours that moved: every Track of each pushed line, line by line,
    /// and each pushed Via.
    pub pushed: Vec<Uuid>,
    pub fell_back: Vec<ClickFellBack>,
    /// The Tracks and Vias loop removal deleted, sorted.
    pub loop_removed: Vec<Uuid>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct DiffPairRoutePreviewResult {
    pub reached: Reached,
    /// The Routed Length the route would place per Track, the positive Net's first.
    pub length: [Nm; 2],
    /// The proposed Tracks, each a run of points as `pcb.track.add` takes them, in the
    /// order the edit adds them.
    pub tracks: Vec<NetLegGeometry>,
    /// The proposed Vias.
    pub vias: Vec<NetViaGeometry>,
    /// Each neighbour that would move.
    pub pushed: Vec<PushedGeometry>,
    pub fell_back: Vec<ClickFellBack>,
    /// The Tracks and Vias loop removal would delete, sorted.
    pub loop_removed: Vec<Uuid>,
}

pub struct DiffPairRoute;

impl Command for DiffPairRoute {
    const META: Meta = Meta {
        id: "pcb.diff_pair.route",
        title: "Route Differential Pair",
        description: "Routes both Tracks of a Differential Pair as the Differential Pair Tool \
                      does: from one start per Net (or a point on the pair's routed copper), \
                      with Lead-ins, along a list of centreline clicks (`points`), onto one \
                      target per Net (`end`). Both Tracks share one width and keep the gap \
                      through every corner. A click it can't reach fails the Command, unless \
                      `partial`. Commits as one undo step.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = DiffPairRouteParams;
    type Output = DiffPairRouteResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: DiffPairRouteParams,
    ) -> Result<DiffPairRouteResult, CommandError> {
        let copper = board_copper(cx)?;
        let planned = plan(pcb(cx)?, &copper, &p)?;
        let ran = run_steps(cx, &planned.commit)?;
        Ok(DiffPairRouteResult {
            length: planned.length(),
            tracks: ran.tracks,
            vias: ran.vias,
            pushed: pushed_tracks(&planned.laid.pushed),
            loop_removed: ran.loop_removed,
            reached: planned.reached,
            fell_back: planned.fell_back,
        })
    }
}

pub struct DiffPairRoutePreview;

impl Command for DiffPairRoutePreview {
    const META: Meta = Meta {
        id: "pcb.diff_pair.route_preview",
        title: "Preview Differential Pair Route",
        description: "What `pcb.diff_pair.route` with the same params would do, as geometry: \
                      each Track and Via it would place with its Net, each pushed \
                      neighbour's new segments and what loop removal would delete. Changes \
                      nothing.",
        category: "pcb",
        icon: "track",
        kind: Kind::Query,
    };
    type Params = DiffPairRouteParams;
    type Output = DiffPairRoutePreviewResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: DiffPairRouteParams,
    ) -> Result<DiffPairRoutePreviewResult, CommandError> {
        let copper = board_copper(cx)?;
        let planned = plan(pcb(cx)?, &copper, &p)?;
        let (tracks, vias) = geometry(&planned.pieces);
        Ok(DiffPairRoutePreviewResult {
            length: planned.length(),
            tracks,
            vias,
            pushed: pushed_geometry(&planned.laid.pushed),
            loop_removed: planned.commit.removes.objects,
            reached: planned.reached,
            fell_back: planned.fell_back,
        })
    }
}

/// A pair route worked out from the params, before anything is written.
struct Planned {
    /// The route as it commits ([`pair::as_laid`]).
    laid: PairRoute,
    /// Its own copper, in the order the commit adds it.
    pieces: Vec<LaidPiece>,
    commit: Commit,
    reached: Reached,
    fell_back: Vec<ClickFellBack>,
}

impl Planned {
    /// The Routed Length per Track, the positive Net's first.
    fn length(&self) -> [Nm; 2] {
        self.laid.nets.map(|net| length_of(&self.pieces, net))
    }
}

/// Resolves the params, refuses what the spec refuses and routes the clicks. A click the
/// route can't reach is `rejected` unless `partial`.
fn plan(
    pcb: &PcbDocument,
    copper: &Copper,
    p: &DiffPairRouteParams,
) -> Result<Planned, CommandError> {
    if p.points.is_empty() && p.end.is_none() {
        return Err(CommandError::invalid_params(
            "",
            "say where the route goes: `points`, `end` or both",
        ));
    }
    if p.pad_entry_stability > MAX_PAD_ENTRY_STABILITY {
        return Err(CommandError::invalid_params(
            "/pad_entry_stability",
            format!("{} is not between 0 and 10", p.pad_entry_stability),
        ));
    }
    super::track_edit::ratio(p.min_arc_ratio)?;
    let arc_radius = positive("/arc_radius", p.arc_radius)?;
    if let Some(w) = p.width {
        positive("/width", w)?;
    }
    if p.gap.is_some_and(|g| g.nm() < Nm::ZERO) {
        return Err(CommandError::invalid_params(
            "/gap",
            "the gap can't be negative",
        ));
    }
    let diff_pair = pcb.diff_pair(p.pair).ok_or_else(|| {
        CommandError::invalid_params("/pair", format!("no Differential Pair has UUID {}", p.pair))
    })?;
    let start = start(pcb, copper, p)?;
    // At `preferred` unless given: a given value is kept, clipped into the limits, on each
    // Layer and past each Rule Area's edge.
    let mode = |given: Option<Length>| {
        if given.is_some() {
            WidthMode::User
        } else {
            WidthMode::Preferred
        }
    };
    let sizing = PairSizing {
        width_mode: mode(p.width),
        gap_mode: mode(p.gap),
        user_width: p.width.map(|w| w.nm()),
        user_gap: p.gap.map(|g| g.nm()),
        ..PairSizing::default()
    };
    // The values where the route starts: inside a Rule Area that sets them, the area's.
    let (width, gap) = pair::sized_in(
        pcb,
        diff_pair,
        start.layer,
        &pair::stretch_areas(pcb, &start),
        &sizing,
    );
    let mut route = PairRoute::new(pcb, &start, width, gap);
    route.sizing = sizing;
    let clicks = clicks(pcb, copper, &start, &sizing, p)?;
    let last = clicks
        .iter()
        .rev()
        .find_map(|c| c.change.as_ref().map(|c| c.to_layer))
        .unwrap_or(start.layer);
    let end = match p.end {
        None => None,
        Some(end) => Some(ends(pcb, copper, &start, (last, clicks.len()), end)?),
    };
    let settings = PairSettings {
        mode: p.obstacle_mode,
        corner: p.corner,
        arc_radius,
        loops: LoopOptions {
            enabled: p.loop_removal,
            antennas: p.remove_antennas,
            through_vias: p.remove_loops_through_vias,
        },
        smoothing: SmoothingOptions {
            route: p.smoothing,
            neighbours: p.smoothing_neighbours,
            pad_entry_stability: p.pad_entry_stability,
            push_vias: p.push_vias,
            hugging: Hugging {
                style: p.hugging_style,
                min_arc_ratio: p.min_arc_ratio,
                arc_radius,
            },
        },
        split: p.pair_split,
        auto_shrink: p.auto_shrink,
        ..PairSettings::default()
    };
    let (route, fell, unreached) = pair::route_clicks(copper, pcb, route, &clicks, end, &settings);
    let fell_back = fell
        .into_iter()
        .map(|(click, f)| ClickFellBack {
            click,
            to: f.to,
            reason: f.reason,
        })
        .collect();
    let reached = match unreached {
        None => Reached::Every(true),
        Some((click, at, obstacles)) => {
            let short = short_at(click, at, &obstacles);
            // With `partial`, the reached part commits, which may be nothing, as in
            // `pcb.track.route`.
            if !p.partial {
                return Err(unreached_error(&short));
            }
            Reached::Short(short)
        }
    };
    let laid = pair::as_laid(copper, pcb, &route);
    let commit = pair::commit_laid(copper, pcb, &laid, &settings.loops);
    Ok(Planned {
        pieces: pair::laid_pieces(&laid),
        laid,
        commit,
        reached,
        fell_back,
    })
}

/// The pair start the params name.
fn start(
    pcb: &PcbDocument,
    copper: &Copper,
    p: &DiffPairRouteParams,
) -> Result<PairStart, CommandError> {
    let chosen = p
        .layer
        .map(|l| copper_layer(pcb, l, "/layer"))
        .transpose()?;
    match p.start {
        PairStartParam::Point(point) => {
            let layer = copper_layer(pcb, point.layer, "/start/layer")?;
            let found = pair::start_at(pcb, copper, &[layer], point.at.point(), Nm::ZERO)
                .ok()
                .filter(|s| {
                    s.pair == p.pair && matches!(s.kind, StartKind::TrackEnd | StartKind::Split)
                })
                .ok_or_else(|| {
                    CommandError::invalid_params(
                        "/start/at",
                        "not on a free Track end or a straight coupled stretch of the pair",
                    )
                })?;
            Ok(found)
        }
        PairStartParam::Ends(params) => {
            if let Some(i) = params
                .iter()
                .position(|s| matches!(s, StartParam::Point(_)))
            {
                return Err(CommandError::invalid_params(
                    &format!("/start/{i}"),
                    "start on a Pad, Via or Track end of each Net, or give one point on the \
                     pair's routed copper as `{at, layer}`",
                ));
            }
            let pair = pcb.diff_pair(p.pair).expect("checked");
            let anchors = [0, 1].map(|i| anchor(pcb, copper, params[i], &format!("/start/{i}")));
            let [a, b] = anchors;
            let (a, b) = (a?, b?);
            let layers: Vec<Uuid> = a
                .layers
                .iter()
                .copied()
                .filter(|l| b.layers.contains(l))
                .collect();
            let layer = match chosen {
                Some(l) if layers.contains(&l) => l,
                Some(_) => {
                    return Err(CommandError::invalid_params(
                        "/layer",
                        "the starts have no copper on that Layer",
                    ));
                }
                None => match layers[..] {
                    [l] => l,
                    [] => {
                        return Err(CommandError::invalid_params(
                            "/start",
                            "the two starts share no copper Layer",
                        ));
                    }
                    _ => {
                        return Err(CommandError::invalid_params(
                            "/layer",
                            "the starts are on several Layers; say which one the route starts on",
                        ));
                    }
                },
            };
            let (pos, neg) = match (a.net, b.net) {
                (Some(x), Some(y)) if x == pair.positive && y == pair.negative => (a, b),
                (Some(x), Some(y)) if x == pair.negative && y == pair.positive => (b, a),
                _ => {
                    return Err(CommandError::invalid_params(
                        "/start",
                        "give one start on each of the pair's two Nets",
                    ));
                }
            };
            Ok(PairStart {
                pair: pair.uuid,
                nets: [pair.positive, pair.negative],
                layer,
                at: [pos.at, neg.at],
                kind: StartKind::Pad,
                objects: vec![pos.object, neg.object],
                split: None,
            })
        }
    }
}

/// The clicks the params give, each Layer change with its two Vias' type and size, and the
/// width and gap on the Layer it goes to. A click on the copper of a Net outside the pair,
/// on the Layer the route reaches it on, is refused.
fn clicks(
    pcb: &PcbDocument,
    copper: &Copper,
    start: &PairStart,
    sizing: &PairSizing,
    p: &DiffPairRouteParams,
) -> Result<Vec<Click>, CommandError> {
    let pair = pcb.diff_pair(p.pair).expect("checked");
    let sized =
        |layer: Uuid, at: Point| pair::sized_in(pcb, pair, layer, &pair::areas_at(pcb, at), sizing);
    let mut layer = start.layer;
    let mut out = Vec::new();
    for (i, click) in p.points.iter().enumerate() {
        refuse_foreign(copper, (layer, click.at.point()), &start.nets, i, "click")?;
        let change = match click.via {
            None => None,
            Some(via) => {
                let pointer = format!("/points/{i}/via");
                let to = copper_layer(pcb, via.to_layer, &format!("{pointer}/to_layer"))?;
                if to == layer {
                    return Err(CommandError::invalid_params(
                        &format!("{pointer}/to_layer"),
                        "the route is on that Layer already",
                    ));
                }
                let members = shared_members(
                    pcb,
                    &start.nets,
                    (layer, to),
                    click.at.point(),
                    via.via_type,
                    &pointer,
                )?;
                let mut widths: Vec<(Uuid, Nm)> = Vec::new();
                for l in members.iter().flat_map(|m| pcb.span_layers(m.span)) {
                    if !widths.iter().any(|(w, _)| *w == l) {
                        widths.push((l, sized(l, click.at.point()).0));
                    }
                }
                layer = to;
                Some(PairChange {
                    to_layer: to,
                    members,
                    pattern: p.via_pattern,
                    stagger: p.via_stagger,
                    next: sized(to, click.at.point()),
                    widths,
                    stay: false,
                })
            }
        };
        out.push(Click {
            at: click.at.point(),
            change,
        });
    }
    Ok(out)
}

/// The two targets `end` names, positive first, on `layer`, the Layer the route reaches,
/// as click `index`. An end on another Net's copper or on another Layer is refused, as in
/// `pcb.track.route`.
fn ends(
    pcb: &PcbDocument,
    copper: &Copper,
    start: &PairStart,
    (layer, index): (Uuid, usize),
    params: [EndParam; 2],
) -> Result<[Point; 2], CommandError> {
    let mut found: [Option<Point>; 2] = [None, None];
    for (i, param) in params.into_iter().enumerate() {
        let pointer = format!("/end/{i}");
        let a = anchor(pcb, copper, StartParam::from(param), &pointer)?;
        let Some(t) = start.nets.iter().position(|n| Some(*n) == a.net) else {
            return Err(refused(
                index,
                format!(
                    "the end is on another Net's copper ({})",
                    net_name(pcb, a.net)
                ),
                &[a.object],
            ));
        };
        if found[t].is_some() {
            return Err(CommandError::invalid_params(
                &pointer,
                "a target on this Net is given already: one per Track",
            ));
        }
        if !a.layers.contains(&layer) {
            return Err(CommandError {
                details: Some(json!({"click": index, "layer": layer})),
                ..CommandError::rejected(
                    "the end is not on the Layer the route reaches; change Layer with a \
                     click's `via`",
                )
            });
        }
        refuse_foreign(copper, (layer, a.at), &start.nets, index, "end")?;
        found[t] = Some(a.at);
    }
    match found {
        [Some(a), Some(b)] => Ok([a, b]),
        _ => Err(CommandError::invalid_params(
            "/end",
            "give one end on each of the pair's two Nets",
        )),
    }
}
