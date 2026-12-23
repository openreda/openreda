//! Routing one Track without a cursor: `pcb.track.route` and `pcb.track.route_preview`.
//!
//! Both read only their params, never a Preference: a setting left out takes the
//! Preference's shipped default. They resolve the start, the clicks and the end, refuse a
//! click or `end` on another Net's copper and an `end` on another Layer, and route the
//! clicks with [`route_clicks`]. The edit commits what the Track Tool would: the steps of
//! [`route::commit`], run in this one transaction, so the route is one undo step.

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Registry, Unavailable,
};
use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{PadRef, PcbDocument, TrackGeometry, Uuid, ViaDiameter};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::layer::LayerRef;
use super::outline::PointParam;
use super::track::{copper_layer, existing_net};
use super::{board_copper, needs_pcb, pcb, positive};
use crate::copper::{Copper, Item};
use crate::route::{
    self, Click, ClickSettings, ClickStart, ClickVia, CornerMode, FallbackReason, Hugging,
    HuggingStyle, LoopOptions, ObstacleMode, RouteVia, Routed, Smoothing, SmoothingOptions, Step,
    ViaStagger, route_clicks,
};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(TrackRoute);
    registry.add(TrackRoutePreview);
}

/// Where a route starts.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum StartParam {
    /// A Via or Free Pad by UUID.
    Object(Uuid),
    /// A Footprint Pad as `{footprint, pad}`.
    Pad(PadRef),
    /// A Track end as `{track, end}`.
    TrackEnd(TrackEndParam),
    /// A point as `{at, layer, net?}`.
    Point(PointStart),
}

/// Where a route ends: a Pad, Via or Track end, as in `start`.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum EndParam {
    /// A Via or Free Pad by UUID.
    Object(Uuid),
    /// A Footprint Pad as `{footprint, pad}`.
    Pad(PadRef),
    /// A Track end as `{track, end}`.
    TrackEnd(TrackEndParam),
}

/// One end of a Track segment.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackEndParam {
    pub track: Uuid,
    /// `from` or `to`.
    pub end: TrackEndSide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackEndSide {
    From,
    To,
}

/// A start at a point.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PointStart {
    pub at: PointParam,
    /// The copper Layer.
    pub layer: LayerRef,
    /// The Net's UUID. Left out, the Net of the copper under `at` on `layer`, else none.
    /// Explicit `null` routes on no Net.
    #[serde(default, deserialize_with = "super::nullable")]
    #[schemars(with = "Option<Uuid>")]
    pub net: Option<Option<Uuid>>,
}

/// One click.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClickParam {
    pub at: PointParam,
    /// A Layer change at this click.
    #[serde(default)]
    pub via: Option<ViaParam>,
}

/// A Via that changes Layer at a click.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViaParam {
    /// The copper Layer the route goes on with.
    pub to_layer: LayerRef,
    /// The Via Type to place; it must join the two Layers and be allowed for the Net.
    /// Left out, the first single Via or stack the Track Tool would offer.
    #[serde(default)]
    pub via_type: Option<Uuid>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackRouteParams {
    /// A Pad (`{footprint, pad}`), Via or Free Pad by UUID, a Track end
    /// (`{track, end}`), or a point (`{at, layer, net?}`).
    pub start: StartParam,
    /// The Layer the route starts on, where the start does not fix it (a Via or a
    /// through-hole Pad).
    #[serde(default)]
    pub layer: Option<LayerRef>,
    /// The clicks, in order, each `{at, via?}`. A click's `via` changes Layer there.
    #[serde(default)]
    pub points: Vec<ClickParam>,
    /// The target: a Pad, Via, Free Pad or Track end, on the Layer the route reaches. It
    /// is the last click. At least one of `points` and `end` is needed.
    #[serde(default)]
    pub end: Option<EndParam>,
    /// The width for this route only, clipped to the rule's limits on each Layer; it is
    /// not remembered on the Net. Left out, the Net's remembered width (clipped the same
    /// way), else each Layer's preferred width.
    #[serde(default)]
    pub width: Option<Length>,
    /// Commits the part reached when a click can't be reached; without it the Command
    /// fails and changes nothing.
    #[serde(default)]
    pub partial: bool,
    /// What a route does at copper in its way (`pcb.route.obstacle_mode`): `push`,
    /// `hug_push`, `walkaround`, `stop`, `ignore`, `auto`, `auto_multilayer` or
    /// `highlight`. `auto_multilayer` never changes Layer here: the result's `shorter_on`
    /// reports a click whose route a Via would shorten.
    #[serde(default)]
    pub obstacle_mode: ObstacleMode,
    /// Where the route won't fit a gap at its width, it narrows to the Net's `min` through
    /// it and returns to its width past it (`pcb.route.auto_shrink`). Not in `stop`,
    /// `ignore` or `highlight`.
    #[serde(default)]
    pub auto_shrink: bool,
    /// How strongly the route is smoothed (`pcb.route.smoothing`): `off` (only overlaps,
    /// zero-length pieces and micro-segments are cleaned up), `weak` (needless corners go
    /// from what each click places) or `strong` (it also shortens the segments of earlier
    /// clicks on the same Layer and width, so the route need not pass through every point).
    #[serde(default)]
    pub smoothing: Smoothing,
    /// How strongly the neighbours the route pushes are smoothed
    /// (`pcb.route.smoothing_neighbours`): `off`, `weak` (needless corners go from what
    /// each click pushes) or `strong` (pushed neighbours are also pulled back toward their
    /// board places where room opens up).
    #[serde(default = "weak")]
    pub smoothing_neighbours: Smoothing,
    /// How firmly smoothing keeps a Track's centred entry into a Pad
    /// (`pcb.route.pad_entry_stability`): 0 (off) to 10. An entry already off-centre is
    /// never re-centred.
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
    /// How the route turns corners between clicks (the Track Tool's Corner mode): `45`,
    /// `45_arc`, `90`, `90_arc` or `any`. In the arc modes each bend is one arc tangent to
    /// both legs.
    #[serde(default)]
    pub corner: CornerMode,
    /// The largest centreline radius of a bend's arc in `45_arc` and `90_arc`
    /// (`pcb.route.arc_radius`): it shrinks to fit the legs and the rules, and a bend
    /// that can't fit half the Track width is a sharp corner. Default 1 mm.
    #[serde(default)]
    pub arc_radius: Option<Length>,
    /// A route that joins two points already joined deletes the old path
    /// (`pcb.route.loop_removal`).
    #[serde(default = "yes")]
    pub loop_removal: bool,
    /// Loop removal takes dangling stubs too (`pcb.route.remove_antennas`).
    #[serde(default = "yes")]
    pub remove_antennas: bool,
    /// Loop removal takes an old path through Vias (`pcb.route.remove_loops_through_vias`).
    #[serde(default = "yes")]
    pub remove_loops_through_vias: bool,
    /// How a click's `via` of several Vias is set out (`pcb.route.via_stagger`): `off` (a
    /// Via Stack at the click), `auto` (a Via Stack, split into Staggered Vias only where
    /// it would hold more Micro Vias than `max_stack`) or `always` (each Via at its own
    /// centre). Staggered Vias run ahead of the click in the arriving segment's direction,
    /// joined by Tracks at the route's width, and the route goes on from the last one. A
    /// click whose Vias find no clear direction is not reached.
    #[serde(default)]
    pub via_stagger: ViaStagger,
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

impl TrackRouteParams {
    /// The routing settings. Each is a Preference in the Track Tool; here a setting left
    /// out takes that Preference's shipped default, never the user's value.
    fn settings(&self) -> ClickSettings {
        ClickSettings {
            mode: self.obstacle_mode,
            corner: self.corner,
            arc_radius: self.arc_radius.map_or(route::ARC_RADIUS, |r| r.nm()),
            loops: LoopOptions {
                enabled: self.loop_removal,
                antennas: self.remove_antennas,
                through_vias: self.remove_loops_through_vias,
            },
            auto_shrink: self.auto_shrink,
            smoothing: SmoothingOptions {
                route: self.smoothing,
                neighbours: self.smoothing_neighbours,
                pad_entry_stability: self.pad_entry_stability,
                push_vias: self.push_vias,
                hugging: Hugging {
                    style: self.hugging_style,
                    min_arc_ratio: self.min_arc_ratio,
                    arc_radius: self.arc_radius.map_or(route::ARC_RADIUS, |r| r.nm()),
                },
            },
            via_stagger: self.via_stagger,
        }
    }
}

/// A click whose route `auto_multilayer` found shorter through a Via onto another Layer.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct ShorterOn {
    pub click: usize,
    /// The copper Layer.
    pub layer: Uuid,
}

/// How far the route got: `true`, or the first click it could not reach.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum Reached {
    /// Every click: `true`.
    Every(bool),
    Short(Short),
}

/// The first click a route could not reach.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Short {
    /// Its index: `points` in order, then `end`.
    pub click: usize,
    /// The point the route reached.
    pub at: Point,
    /// What blocked it: copper (a Footprint Pad by its Footprint instance), Keepouts and
    /// board edges, sorted.
    pub blocked_by: Vec<Uuid>,
}

/// A click whose router run fell back from the chosen obstacle mode.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct ClickFellBack {
    pub click: usize,
    /// `walkaround` or `stop`.
    pub to: ObstacleMode,
    pub reason: FallbackReason,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackRouteResult {
    pub reached: Reached,
    /// The Routed Length placed: the plain sum of the new Tracks.
    pub length: Nm,
    /// The new Tracks, in route order.
    pub tracks: Vec<Uuid>,
    /// The Vias placed, in route order.
    pub vias: Vec<Uuid>,
    /// The neighbours that moved: every Track of each pushed line, line by line, then each
    /// pushed Via. A line keeps its Tracks' UUIDs on its first pieces; a Track left over is
    /// deleted.
    pub pushed: Vec<Uuid>,
    /// One entry per click that fell back.
    pub fell_back: Vec<ClickFellBack>,
    /// In `auto_multilayer`, each click a Via onto another Layer would have shortened; the
    /// route stays on its Layer.
    pub shorter_on: Vec<ShorterOn>,
    /// The Tracks and Vias loop removal deleted, sorted.
    pub loop_removed: Vec<Uuid>,
}

/// A stretch of the proposed route on one Layer at one width.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LegGeometry {
    pub layer: Uuid,
    pub width: Nm,
    /// Its points, as `pcb.track.add` takes them: a point with a `sweep` starts an arc to
    /// the next.
    pub points: Vec<PathPoint>,
}

/// A point of a [`LegGeometry`].
#[derive(Debug, Serialize, JsonSchema)]
pub struct PathPoint {
    #[serde(flatten)]
    pub at: Point,
    /// The arc to the next point turns this far, counter-clockwise when positive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sweep: Option<Millideg>,
}

impl LegGeometry {
    /// The copper of `leg`, its rounded corners' arcs included.
    fn of(leg: &route::Leg) -> LegGeometry {
        LegGeometry::of_pieces(leg.layer, leg.width, &leg.geometry())
    }

    /// The run of joined `pieces` on `layer` at `width`.
    pub(super) fn of_pieces(layer: Uuid, width: Nm, pieces: &[TrackGeometry]) -> LegGeometry {
        let mut points: Vec<PathPoint> = pieces
            .iter()
            .map(|g| PathPoint {
                at: g.ends().0,
                sweep: match g {
                    TrackGeometry::Arc { sweep, .. } => Some(*sweep),
                    TrackGeometry::Line { .. } => None,
                },
            })
            .collect();
        points.extend(pieces.last().map(|g| PathPoint {
            at: g.ends().1,
            sweep: None,
        }));
        LegGeometry {
            layer,
            width,
            points,
        }
    }
}

/// A proposed Via.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ViaGeometry {
    pub at: Point,
    pub from: Uuid,
    pub to: Uuid,
    pub diameter: ViaDiameter,
    pub hole: Nm,
}

/// A neighbour that moves, as the segments and arcs it becomes; or a Via, at its new place.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PushedGeometry {
    /// The Track that keeps its UUID on the first piece. Left out for a Via, and for the
    /// part of a Track beyond a branch, which becomes new Tracks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<Uuid>,
    /// Every Track of the line that moves, from joint to joint, in order along it.
    pub tracks: Vec<Uuid>,
    pub segments: Vec<LegGeometry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<PushedViaGeometry>,
}

/// A Via a push moves.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PushedViaGeometry {
    pub uuid: Uuid,
    /// Its new centre.
    pub at: Point,
}

impl PushedGeometry {
    pub(super) fn of(p: &route::Pushed) -> PushedGeometry {
        PushedGeometry {
            track: p.tracks.first().copied(),
            tracks: p.tracks.clone(),
            segments: match p.via {
                Some(_) => Vec::new(),
                None => vec![LegGeometry::of_pieces(p.layer, p.width, &p.pieces())],
            },
            via: p.via.as_ref().map(|v| PushedViaGeometry {
                uuid: v.uuid,
                at: p.points[0],
            }),
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackRoutePreviewResult {
    pub reached: Reached,
    /// The Routed Length the route would place.
    pub length: Nm,
    /// The proposed Tracks, as legs of points.
    pub tracks: Vec<LegGeometry>,
    /// The proposed Vias.
    pub vias: Vec<ViaGeometry>,
    /// Each neighbour that would move.
    pub pushed: Vec<PushedGeometry>,
    pub fell_back: Vec<ClickFellBack>,
    /// In `auto_multilayer`, each click a Via onto another Layer would shorten.
    pub shorter_on: Vec<ShorterOn>,
    /// The Tracks and Vias loop removal would delete, sorted.
    pub loop_removed: Vec<Uuid>,
}

pub struct TrackRoute;

impl Command for TrackRoute {
    const META: Meta = Meta {
        id: "pcb.track.route",
        title: "Route Track",
        description: "Routes one Track as the Track Tool does, from a `start` through a list \
                      of clicks (`points`) to an `end`: one router run per click, with the \
                      settings as params. It never changes Layer or adds a Via unasked. A \
                      click it can't reach fails the Command, unless `partial`. Commits as \
                      one undo step.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = TrackRouteParams;
    type Output = TrackRouteResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: TrackRouteParams,
    ) -> Result<TrackRouteResult, CommandError> {
        let copper = board_copper(cx)?;
        let pcb = pcb(cx)?;
        let planned = plan(pcb, &copper, &p)?;
        let plan = route::commit(
            &copper,
            pcb,
            planned.net,
            &planned.routed.steps,
            &planned.routed.pushed,
            &planned.settings.loops,
        );
        let Ran {
            tracks,
            vias,
            loop_removed,
        } = run_steps(cx, &plan)?;
        Ok(TrackRouteResult {
            reached: planned.reached(),
            length: planned.routed.length(),
            tracks,
            vias,
            pushed: planned.pushed(),
            fell_back: planned.fell_back(),
            shorter_on: planned.shorter_on(),
            loop_removed,
        })
    }
}

/// What running a route's commit steps made.
pub(super) struct Ran {
    /// The route's own new Tracks, in route order.
    pub tracks: Vec<Uuid>,
    pub vias: Vec<Uuid>,
    /// What loop removal deleted.
    pub loop_removed: Vec<Uuid>,
}

/// Runs a route's commit steps in this one transaction: split Tracks, loop-removal
/// deletes, kept pieces, pushed neighbours, then the route's Tracks and Vias.
pub(super) fn run_steps(cx: &mut Context<'_>, plan: &route::Commit) -> Result<Ran, CommandError> {
    let mut out = Ran {
        tracks: Vec::new(),
        vias: Vec::new(),
        loop_removed: Vec::new(),
    };
    for (i, step) in plan.steps.iter().enumerate() {
        let params = step["params"].clone();
        let parse = |e: serde_json::Error| CommandError::internal(e.to_string());
        match step["id"].as_str() {
            Some("pcb.copper.delete") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                (out.loop_removed).extend(super::track_edit::CopperDelete.run(cx, p)?.deleted);
            }
            Some("pcb.tuning.explode") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                super::tuning::Explode.run(cx, p)?;
            }
            Some("pcb.track.break") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                super::track_edit::TrackBreak.run(cx, p)?;
            }
            Some("pcb.track.add") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                let added = super::track::TrackAdd.run(cx, p)?.tracks;
                // Before the route's own steps: kept pieces of split Tracks and pushed
                // neighbours' further pieces.
                if i >= plan.route_start {
                    out.tracks.extend(added);
                }
            }
            Some("pcb.track.set") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                super::track::TrackSet.run(cx, p)?;
            }
            Some("pcb.track.delete") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                super::track::TrackDelete.run(cx, p)?;
            }
            Some("pcb.via.set") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                super::via::ViaSet.run(cx, p)?;
            }
            Some("pcb.via.add") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                out.vias.push(super::via::ViaAdd.run(cx, p)?.uuid);
            }
            id => {
                return Err(CommandError::internal(format!(
                    "a route commits no {id:?} step"
                )));
            }
        }
    }
    Ok(out)
}

pub struct TrackRoutePreview;

impl Command for TrackRoutePreview {
    const META: Meta = Meta {
        id: "pcb.track.route_preview",
        title: "Preview Track Route",
        description: "What `pcb.track.route` with the same params would do, as geometry: \
                      the proposed Tracks and Vias, each pushed neighbour's new segments and \
                      what loop removal would delete. Changes nothing.",
        category: "pcb",
        icon: "track",
        kind: Kind::Query,
    };
    type Params = TrackRouteParams;
    type Output = TrackRoutePreviewResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: TrackRouteParams,
    ) -> Result<TrackRoutePreviewResult, CommandError> {
        let copper = board_copper(cx)?;
        let pcb = pcb(cx)?;
        let planned = plan(pcb, &copper, &p)?;
        let plan = route::commit(
            &copper,
            pcb,
            planned.net,
            &planned.routed.steps,
            &planned.routed.pushed,
            &planned.settings.loops,
        );
        let mut tracks = Vec::new();
        let mut vias = Vec::new();
        for step in &planned.routed.steps {
            match step {
                Step::Leg(leg) if leg.points.len() > 1 => tracks.push(LegGeometry::of(leg)),
                Step::Leg(_) => {}
                Step::Via(at, members) => {
                    vias.extend(members.iter().map(|m| ViaGeometry {
                        at: *at,
                        from: m.span.from,
                        to: m.span.to,
                        diameter: m.diameter,
                        hole: m.hole,
                    }));
                }
            }
        }
        Ok(TrackRoutePreviewResult {
            reached: planned.reached(),
            length: planned.routed.length(),
            tracks,
            vias,
            pushed: planned
                .routed
                .pushed
                .iter()
                .map(PushedGeometry::of)
                .collect(),
            fell_back: planned.fell_back(),
            shorter_on: planned.shorter_on(),
            loop_removed: plan.removes.objects,
        })
    }
}

/// A route worked out from the params, before anything is written.
struct Planned {
    net: Option<Uuid>,
    settings: ClickSettings,
    routed: Routed,
}

impl Planned {
    fn reached(&self) -> Reached {
        match &self.routed.unreached {
            None => Reached::Every(true),
            Some(u) => Reached::Short(Short {
                click: u.click,
                at: u.at,
                blocked_by: u.blocked_by.clone(),
            }),
        }
    }

    fn pushed(&self) -> Vec<Uuid> {
        self.routed
            .pushed
            .iter()
            .flat_map(|p| p.objects())
            .collect()
    }

    fn fell_back(&self) -> Vec<ClickFellBack> {
        self.routed
            .fell_back
            .iter()
            .map(|(click, fb)| ClickFellBack {
                click: *click,
                to: fb.to,
                reason: fb.reason,
            })
            .collect()
    }

    fn shorter_on(&self) -> Vec<ShorterOn> {
        self.routed
            .shorter_on
            .iter()
            .map(|&(click, layer)| ShorterOn { click, layer })
            .collect()
    }
}

/// Resolves the params, refuses what the spec refuses and routes the clicks. A click the
/// route can't reach is `rejected` unless `partial`.
fn plan(pcb: &PcbDocument, copper: &Copper, p: &TrackRouteParams) -> Result<Planned, CommandError> {
    if p.points.is_empty() && p.end.is_none() {
        return Err(CommandError::invalid_params(
            "",
            "say where the route goes: `points`, `end` or both",
        ));
    }
    if p.pad_entry_stability > route::MAX_PAD_ENTRY_STABILITY {
        return Err(CommandError::invalid_params(
            "/pad_entry_stability",
            format!("{} is not between 0 and 10", p.pad_entry_stability),
        ));
    }
    super::track_edit::ratio(p.min_arc_ratio)?;
    if let Some(r) = p.arc_radius {
        positive("/arc_radius", r)?;
    }
    let start = start(pcb, copper, p)?;
    let net = start.net;
    // The Net's memory is board data, not a Preference, so it is read; never written.
    let width = match p.width {
        Some(w) => Some(positive("/width", w)?),
        None => crate::route::memory::remembered_width(pcb, net),
    };
    let mut clicks = Vec::new();
    let mut layer = start.layer;
    for (i, click) in p.points.iter().enumerate() {
        let at = click.at.point();
        refuse_other_net(copper, layer, at, net, i, "click")?;
        let via = match click.via {
            None => None,
            Some(via) => {
                let pointer = format!("/points/{i}/via");
                let to = copper_layer(pcb, via.to_layer, &format!("{pointer}/to_layer"))?;
                if to == layer {
                    return Err(CommandError::invalid_params(
                        &format!("{pointer}/to_layer"),
                        "the route is already on that Layer",
                    ));
                }
                // The Net's remembered Via size is board data, so it is read.
                let members = via_members(
                    pcb,
                    net,
                    &[],
                    (layer, to),
                    at,
                    via.via_type,
                    (&pointer, true),
                )?;
                layer = to;
                Some(ClickVia {
                    to_layer: to,
                    members,
                })
            }
        };
        clicks.push(Click { at, via });
    }
    if let Some(end) = p.end {
        let index = clicks.len();
        let target = anchor(pcb, copper, end.into(), "/end")?;
        if target.net != net {
            return Err(refused(
                index,
                format!(
                    "the end is on another Net's copper ({})",
                    net_name(pcb, target.net)
                ),
                &[target.object],
            ));
        }
        if !target.layers.contains(&layer) {
            return Err(CommandError {
                details: Some(json!({"click": index, "layer": layer})),
                ..CommandError::rejected(
                    "the end is not on the Layer the route reaches; change Layer with a \
                     click's `via`",
                )
            });
        }
        refuse_other_net(copper, layer, target.at, net, index, "end")?;
        clicks.push(Click {
            at: target.at,
            via: None,
        });
    }
    let settings = p.settings();
    let routed = route_clicks(copper, pcb, &start, width, &clicks, &settings);
    if let Some(u) = &routed.unreached
        && !p.partial
    {
        return Err(CommandError {
            details: Some(json!({
                "click": u.click,
                "at": {"x": u.at.x.0, "y": u.at.y.0},
                "blocked_by": u.blocked_by,
            })),
            ..CommandError::rejected(format!(
                "click {} can't be reached; nothing was routed (`partial: true` commits the \
                 part reached)",
                u.click
            ))
        });
    }
    Ok(Planned {
        net,
        settings,
        routed,
    })
}

/// A start or end resolved on the board.
pub(super) struct Anchor {
    pub at: Point,
    /// The copper Layers it is on there.
    pub layers: Vec<Uuid>,
    pub net: Option<Uuid>,
    /// The object, for errors and for leaving it out of a no-Net route's check.
    pub object: Uuid,
}

impl From<EndParam> for StartParam {
    fn from(end: EndParam) -> StartParam {
        match end {
            EndParam::Object(uuid) => StartParam::Object(uuid),
            EndParam::Pad(pad) => StartParam::Pad(pad),
            EndParam::TrackEnd(end) => StartParam::TrackEnd(end),
        }
    }
}

/// Where a Pad, Via, Free Pad or Track end is, its Layers and its Net. `pointer` names
/// the param in errors. A point start is not an anchor.
pub(super) fn anchor(
    pcb: &PcbDocument,
    copper: &Copper,
    param: StartParam,
    pointer: &str,
) -> Result<Anchor, CommandError> {
    let on_layers = |item: Item, at: Point| -> Vec<Uuid> {
        pcb.copper_layers()
            .map(|l| l.uuid)
            .filter(|&l| {
                copper.items_at(l, at).contains(&item)
                    || copper.removed_lands_at(pcb, l, at).contains(&item)
            })
            .collect()
    };
    let (item, at) = match param {
        StartParam::Object(uuid) => {
            if let Some(via) = pcb.via(uuid) {
                (Item::Via { uuid }, via.at)
            } else if let Some(pad) = pcb.free_pad(uuid) {
                (
                    Item::FreePad { uuid },
                    crate::placed::placed_free_pad(pad).at,
                )
            } else if pcb.track(uuid).is_some() {
                return Err(CommandError::invalid_params(
                    pointer,
                    "a Track end is `{track, end}`, with `end` `from` or `to`",
                ));
            } else {
                return Err(CommandError::invalid_params(
                    pointer,
                    format!("{uuid} is not a Via or Free Pad"),
                ));
            }
        }
        StartParam::Pad(PadRef { footprint, pad }) => {
            let instance = pcb.footprint(footprint).ok_or_else(|| {
                CommandError::invalid_params(
                    &format!("{pointer}/footprint"),
                    format!("no Footprint instance has UUID {footprint}"),
                )
            })?;
            let placed = crate::placed::placed_pads(pcb, instance)
                .into_iter()
                .find(|p| p.pad == pad)
                .ok_or_else(|| {
                    CommandError::invalid_params(
                        &format!("{pointer}/pad"),
                        format!("the Footprint has no Pad {pad}"),
                    )
                })?;
            (Item::Pad { footprint, pad }, placed.at)
        }
        StartParam::TrackEnd(TrackEndParam { track, end }) => {
            let t = pcb.track(track).ok_or_else(|| {
                CommandError::invalid_params(
                    &format!("{pointer}/track"),
                    format!("no Track has UUID {track}"),
                )
            })?;
            let (from, to) = t.geometry.ends();
            let at = if end == TrackEndSide::From { from } else { to };
            return Ok(Anchor {
                at,
                layers: vec![t.layer],
                net: t.net,
                object: track,
            });
        }
        StartParam::Point(_) => unreachable!("a point is resolved by `start`"),
    };
    let layers = on_layers(item, at);
    if layers.is_empty() {
        return Err(CommandError::invalid_params(
            pointer,
            "it has no copper at its centre to route from",
        ));
    }
    Ok(Anchor {
        at,
        layers,
        net: copper.net(item),
        object: item.object(),
    })
}

/// The route's start: its point, Layer and Net.
fn start(
    pcb: &PcbDocument,
    copper: &Copper,
    p: &TrackRouteParams,
) -> Result<ClickStart, CommandError> {
    let chosen = p
        .layer
        .map(|l| copper_layer(pcb, l, "/layer"))
        .transpose()?;
    if let StartParam::Point(point) = p.start {
        let layer = copper_layer(pcb, point.layer, "/start/layer")?;
        if chosen.is_some_and(|c| c != layer) {
            return Err(CommandError::invalid_params(
                "/layer",
                "the start's `layer` already says where the route starts",
            ));
        }
        let at = point.at.point();
        let net = match point.net {
            Some(net) => existing_net(pcb, net, "/start/net")?,
            None => copper.net_at(layer, at),
        };
        let objects: Vec<Uuid> = copper
            .items_at(layer, at)
            .into_iter()
            .filter(|i| !matches!(i, Item::Zone { .. }))
            .map(|i| i.object())
            .collect();
        if net.is_some() {
            refuse_start_on_other_net(copper, layer, at, net)?;
        }
        return Ok(ClickStart {
            at,
            layer,
            net,
            objects,
        });
    }
    let anchor = anchor(pcb, copper, p.start, "/start")?;
    let layer = match chosen {
        Some(layer) if anchor.layers.contains(&layer) => layer,
        Some(_) => {
            return Err(CommandError::invalid_params(
                "/layer",
                "the start has no copper on that Layer",
            ));
        }
        None => match anchor.layers[..] {
            [layer] => layer,
            _ => {
                return Err(CommandError::invalid_params(
                    "/layer",
                    "the start is on several Layers; say which one the route starts on",
                ));
            }
        },
    };
    Ok(ClickStart {
        at: anchor.at,
        layer,
        net: anchor.net,
        objects: vec![anchor.object],
    })
}

/// The other-Net copper (Zone fills aside: they make way) on `layer` under `at`.
pub(super) fn other_net(copper: &Copper, layer: Uuid, at: Point, net: Option<Uuid>) -> Vec<Uuid> {
    let mut found: Vec<Uuid> = copper
        .items_at(layer, at)
        .into_iter()
        .filter(|&i| !matches!(i, Item::Zone { .. }) && copper.net(i) != net)
        .map(|i| i.object())
        .collect();
    found.sort();
    found.dedup();
    found
}

fn refuse_start_on_other_net(
    copper: &Copper,
    layer: Uuid,
    at: Point,
    net: Option<Uuid>,
) -> Result<(), CommandError> {
    let found = other_net(copper, layer, at, net);
    if found.is_empty() {
        return Ok(());
    }
    Err(CommandError {
        details: Some(json!({"objects": found})),
        ..CommandError::rejected("the start is on another Net's copper")
    })
}

/// Refuses click `index` (`what` is `click` or `end`) on another Net's copper.
fn refuse_other_net(
    copper: &Copper,
    layer: Uuid,
    at: Point,
    net: Option<Uuid>,
    index: usize,
    what: &str,
) -> Result<(), CommandError> {
    let found = other_net(copper, layer, at, net);
    if found.is_empty() {
        return Ok(());
    }
    Err(refused(
        index,
        format!("the {what} is on another Net's copper"),
        &found,
    ))
}

pub(super) fn refused(index: usize, message: String, objects: &[Uuid]) -> CommandError {
    CommandError {
        details: Some(json!({"click": index, "objects": objects})),
        ..CommandError::rejected(format!("click {index}: {message}"))
    }
}

pub(super) fn net_name(pcb: &PcbDocument, net: Option<Uuid>) -> String {
    net.and_then(|n| pcb.net(n))
        .map_or_else(|| "no Net".to_owned(), |n| n.name.clone())
}

/// The single Via or stack from `from` to `to` at `at`: of `via_type` when given, else the
/// first choice the Track Tool offers that the Nets `beside` it, whose Tracks change Layer
/// with it, may use too, each at its starting size for the Rule Areas `at` is
/// in, or with `remember` at the Net's remembered size (a drilled Via) where it has one.
pub(super) fn via_members(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    beside: &[Uuid],
    (from, to): (Uuid, Uuid),
    at: Point,
    via_type: Option<Uuid>,
    (pointer, remember): (&str, bool),
) -> Result<Vec<RouteVia>, CommandError> {
    let types = match via_type {
        Some(id) => {
            let at = format!("{pointer}/via_type");
            let kind = pcb
                .stackup()
                .via_types
                .iter()
                .find(|t| t.uuid == id)
                .ok_or_else(|| {
                    CommandError::invalid_params(&at, format!("no Via Type has UUID {id}"))
                })?;
            let joins = pcb.span_layers(kind.span());
            if !joins.contains(&from) || !joins.contains(&to) {
                return Err(CommandError::invalid_params(
                    &at,
                    "the Via Type does not join the two Layers",
                ));
            }
            if !crate::rules::via_type_allowed(pcb, net, id) {
                return Err(CommandError::rejected(
                    "the Net's rules don't allow that Via Type",
                ));
            }
            vec![id]
        }
        None if beside.is_empty() => route::first_via(pcb, net, from, to).ok_or_else(|| {
            CommandError::rejected("no Via Type the Net may use joins the two Layers")
        })?,
        None => {
            let nets: Vec<Uuid> = net.into_iter().chain(beside.iter().copied()).collect();
            route::first_shared_via(pcb, &nets, from, to).ok_or_else(|| {
                CommandError::rejected("no Via Type every Net may use joins the two Layers")
            })?
        }
    };
    // A Via takes the size for the Rule Areas its centre is in.
    let areas = route::areas::via_areas(pcb).at(at);
    Ok(types
        .into_iter()
        .filter_map(|id| pcb.stackup().via_types.iter().find(|t| t.uuid == id))
        .map(|kind| {
            let (diameter, hole) =
                crate::route::memory::via_start_in(pcb, net, kind, remember, &areas);
            RouteVia {
                span: kind.span(),
                diameter,
                hole,
                unused_layers: kind.unused_layers,
            }
        })
        .collect())
}
