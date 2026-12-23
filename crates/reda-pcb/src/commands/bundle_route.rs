//! Routing a Bundle without a cursor: `pcb.track.route_bundle` and
//! `pcb.track.route_bundle_preview`.
//!
//! Both read only their params, never a Preference, and no Net's remembered width or Via
//! size: a setting left out takes the Preference's shipped default. They refuse a click or
//! an `end` on another Net's copper and an `end` on another Layer, as `pcb.track.route`
//! does. The Bundle starts on one Pad, Via or
//! free Track end per Net, each Track at its own Net's preferred width (or all at `width`, clipped) and each gap the
//! least `clearance` allows between its two Nets, or one `spacing` for every gap, raised
//! where two Nets need more. It picks up nothing
//! from Track ends: an agent reads their spacing and passes it. The Tracks lie across the
//! run in the order their starts lie, as the Multi-Track Tool lays them. Each click is a
//! point of the centreline, and `end` names one target per Track, which the route ends on
//! with every end Lead-in. A click's `via` changes Layer there: one Via per Track, all of
//! one type and one size, in the `via_pattern`, the Tracks gathering again in the same
//! order on the new Layer. Both Nets of a Differential Pair whose starts are neighbours
//! ride inside the Bundle at the pair's width and gap. The edit commits what the Tool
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
use crate::route::bundle::{
    self, BundleChange, BundleRoute, BundleSettings, BundleSizing, BundleStart, BundleViaPattern,
    StartKind,
};
use crate::route::{
    Commit, CornerMode, Hugging, HuggingStyle, LaidPiece, LoopOptions, MAX_PAD_ENTRY_STABILITY,
    ObstacleMode, Smoothing, SmoothingOptions, ViaStagger, WidthMode,
};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(RouteBundle);
    registry.add(RouteBundlePreview);
}

/// One click: a point of the Bundle's centreline.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BundleClick {
    pub at: PointParam,
    /// A Layer change at this click: one Via per Track, all of one type and one size, set
    /// out by `via_pattern` about the click, the Tracks spreading into them. The route
    /// goes on from them on `to_layer` in the same order, each Track at its width there.
    #[serde(default)]
    pub via: Option<ViaParam>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteBundleParams {
    /// One Pad, Via, Free Pad or Track end per Net, at least two. Each Track's figures in
    /// the result are in this order.
    pub start: Vec<StartParam>,
    /// The copper Layer the route runs on, where the starts do not fix it.
    #[serde(default)]
    pub layer: Option<LayerRef>,
    /// The clicks, in order: points of the Bundle's centreline.
    #[serde(default)]
    pub points: Vec<BundleClick>,
    /// One target per Track, in any order: the route ends there with every end Lead-in.
    #[serde(default)]
    pub end: Option<Vec<EndParam>>,
    /// Commits the part reached when a click can't be reached.
    #[serde(default)]
    pub partial: bool,
    /// One width for every Track, clipped to each Net's limits (`pcb.route.width_mode` in
    /// `user`). Left out, each Track takes its own Net's preferred width.
    #[serde(default)]
    pub width: Option<Length>,
    /// One edge-to-edge spacing for every gap (`pcb.route.bundle_spacing` in `user`); a
    /// gap whose two Nets need more clearance is raised to it. Left out, each gap is the
    /// least the clearance allows between its two Nets (`rule`).
    #[serde(default)]
    pub spacing: Option<Length>,
    /// What the Bundle does at copper in its way, moving as one body as wide as all its
    /// Tracks and gaps: `push`, `hug_push`, `walkaround`, `stop` or `ignore`, as in the
    /// Track Tool, with its fallback chain; `auto` and `auto_multilayer` act as `push`. It
    /// never splits round an obstacle, and stops whole at its last clear point.
    #[serde(default)]
    pub obstacle_mode: ObstacleMode,
    /// Where the Bundle won't fit a tight spot, its spacing drops to the rule's least
    /// and its widths to each Net's `min` through it, and both return past it
    /// (`pcb.route.auto_shrink`). Not in `stop`, `ignore` or `highlight`.
    #[serde(default)]
    pub auto_shrink: bool,
    /// How the centreline turns corners between clicks: `45`, `45_arc`, `90`, `90_arc`
    /// or `any`. A sharp corner mitres every Track; in the arc modes each bend is one arc
    /// per Track, all concentric. The spacing is exact through every corner.
    #[serde(default)]
    pub corner: CornerMode,
    /// The largest radius of the middle of the Bundle at a bend in `45_arc` and `90_arc`
    /// (`pcb.route.arc_radius`): it shrinks to fit the legs and the rules, and a bend
    /// whose innermost Track can't keep half its width as radius is sharp.
    #[serde(default = "crate::route::arc_radius")]
    pub arc_radius: Length,
    /// How strongly the Bundle is smoothed, as one body that keeps every width and gap
    /// (`pcb.route.smoothing`): `off`, `weak` or `strong`.
    #[serde(default)]
    pub smoothing: Smoothing,
    /// How strongly the neighbours the Bundle pushes are smoothed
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
    /// Loop removal, per Net.
    #[serde(default = "yes")]
    pub loop_removal: bool,
    #[serde(default = "yes")]
    pub remove_antennas: bool,
    #[serde(default = "yes")]
    pub remove_loops_through_vias: bool,
    /// Where a click's Vias go (`pcb.route.bundle_via_pattern`): `side_by_side`, a row
    /// square across the Bundle; `staggered`, every other Via a row ahead;
    /// `diagonal_left`, a row leaning left going ahead (the right Track's Via nearest);
    /// `diagonal_right`, leaning right (the left Track's nearest). Each as near its
    /// neighbours as the clearance and `hole_to_hole` allow. A pair inside the Bundle takes
    /// two neighbouring places.
    #[serde(default)]
    pub via_pattern: BundleViaPattern,
    /// How a click's `via` of several Vias is set out per Track
    /// (`pcb.route.via_stagger`), as in `pcb.track.route`: every Track's Staggered Vias
    /// run along the direction of travel from where the pattern puts them, all taking the
    /// same turn.
    #[serde(default)]
    pub via_stagger: ViaStagger,
}

fn yes() -> bool {
    true
}

fn weak() -> Smoothing {
    Smoothing::Weak
}

fn five() -> u8 {
    5
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RouteBundleResult {
    pub reached: Reached,
    /// The Routed Length placed per Track, in the order of `start`: the plain sum of its
    /// new Tracks, an arc's along its curve.
    pub length: Vec<Nm>,
    /// The new Tracks.
    pub tracks: Vec<Uuid>,
    /// The Vias placed, Layer change by Layer change, Track by Track.
    pub vias: Vec<Uuid>,
    /// The neighbours that moved: every Track of each pushed line, line by line,
    /// and each pushed Via.
    pub pushed: Vec<Uuid>,
    pub fell_back: Vec<ClickFellBack>,
    /// The Tracks and Vias loop removal deleted, sorted.
    pub loop_removed: Vec<Uuid>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RouteBundlePreviewResult {
    pub reached: Reached,
    /// The Routed Length the route would place per Track, in the order of `start`.
    pub length: Vec<Nm>,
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

pub struct RouteBundle;

impl Command for RouteBundle {
    const META: Meta = Meta {
        id: "pcb.track.route_bundle",
        title: "Route Bundle",
        description: "Routes a Bundle as the Multi-Track Tool does: one Track per start (a Pad, \
                      Via or Track end per Net), side by side at each Net's preferred width \
                      and the least clearance between neighbours (or a `spacing`), gathered \
                      from the starts by Lead-ins, along a list of centreline clicks \
                      (`points`, each with an optional `via` Layer change: one Via per \
                      Track in the `via_pattern`), onto one target per Track (`end`). A \
                      Differential Pair whose two starts are neighbours rides inside at its \
                      own width and gap. A click it can't reach fails the Command, unless \
                      `partial`. Commits as one undo step.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = RouteBundleParams;
    type Output = RouteBundleResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: RouteBundleParams,
    ) -> Result<RouteBundleResult, CommandError> {
        let copper = board_copper(cx)?;
        let planned = plan(pcb(cx)?, &copper, &p)?;
        let ran = run_steps(cx, &planned.commit)?;
        Ok(RouteBundleResult {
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

pub struct RouteBundlePreview;

impl Command for RouteBundlePreview {
    const META: Meta = Meta {
        id: "pcb.track.route_bundle_preview",
        title: "Preview Bundle Route",
        description: "What `pcb.track.route_bundle` with the same params would do, as \
                      geometry: each Track and Via it would place with its Net, each pushed \
                      neighbour's new segments and what loop removal would delete. Changes \
                      nothing.",
        category: "pcb",
        icon: "track",
        kind: Kind::Query,
    };
    type Params = RouteBundleParams;
    type Output = RouteBundlePreviewResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: RouteBundleParams,
    ) -> Result<RouteBundlePreviewResult, CommandError> {
        let copper = board_copper(cx)?;
        let planned = plan(pcb(cx)?, &copper, &p)?;
        let (tracks, vias) = geometry(&planned.pieces);
        Ok(RouteBundlePreviewResult {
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

/// A Bundle route worked out from the params, before anything is written.
struct Planned {
    /// The Nets in the order of `start`.
    nets: Vec<Uuid>,
    /// The route as it commits ([`bundle::as_laid`]).
    laid: BundleRoute,
    /// Its own copper, in the order the commit adds it.
    pieces: Vec<LaidPiece>,
    commit: Commit,
    reached: Reached,
    fell_back: Vec<ClickFellBack>,
}

impl Planned {
    /// The Routed Length per Track, in the order of `start`: the plain sum of its Tracks,
    /// an arc's along its curve.
    fn length(&self) -> Vec<Nm> {
        self.nets
            .iter()
            .map(|&net| length_of(&self.pieces, net))
            .collect()
    }
}

/// Resolves the params, refuses what the spec refuses and routes the clicks. A click the
/// route can't reach is `rejected` unless `partial`.
fn plan(
    pcb: &PcbDocument,
    copper: &Copper,
    p: &RouteBundleParams,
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
    let (layer, starts) = starts(pcb, copper, p)?;
    // In the order of `start`: `bundle::add` keeps it.
    let nets: Vec<Uuid> = starts.iter().map(|s| s.net).collect();
    // With no `width` each Track is at its own Net's preferred width: a Bundle reads no
    // Net's memory.
    let user_width = p.width.map(|w| positive("/width", w)).transpose()?;
    let sizing = BundleSizing {
        width_mode: user_width.map_or(WidthMode::Preferred, |_| WidthMode::User),
        user_width,
        spacing: p.spacing.map(|s| positive("/spacing", s)).transpose()?,
        ..BundleSizing::default()
    };
    let route = BundleRoute::sized(pcb, layer, starts, &sizing);
    let clicks = clicks(pcb, copper, &route, p)?;
    let last = clicks
        .iter()
        .rev()
        .find_map(|c| c.change.as_ref().map(|c| c.to_layer))
        .unwrap_or(layer);
    let end = match &p.end {
        None => None,
        Some(end) => Some(ends(pcb, copper, &route, (last, clicks.len()), end)?),
    };
    let settings = BundleSettings {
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
        auto_shrink: p.auto_shrink,
        ..BundleSettings::default()
    };
    let count = route.starts.len();
    let (route, fell, unreached) =
        bundle::route_changing(copper, pcb, route, &clicks, end.as_deref(), &settings);
    if route.placed() && route.starts.len() < count {
        return Err(CommandError::rejected(
            "a start's Lead-in can't reach the Bundle; nothing was routed",
        ));
    }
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
    let laid = bundle::as_laid(copper, pcb, &route);
    let commit = bundle::commit_laid(copper, pcb, &laid, &settings.loops);
    let pieces = if laid.placed() {
        bundle::laid_pieces(&laid)
    } else {
        Vec::new()
    };
    Ok(Planned {
        nets,
        laid,
        pieces,
        commit,
        reached,
        fell_back,
    })
}

/// The Layer and the starts the params name, one per Net.
fn starts(
    pcb: &PcbDocument,
    copper: &Copper,
    p: &RouteBundleParams,
) -> Result<(Uuid, Vec<BundleStart>), CommandError> {
    if p.start.len() < 2 {
        return Err(CommandError::invalid_params(
            "/start",
            "a Bundle needs at least two starts; route one Track with `pcb.track.route`",
        ));
    }
    let chosen = p
        .layer
        .map(|l| copper_layer(pcb, l, "/layer"))
        .transpose()?;
    let mut anchors = Vec::new();
    for (i, s) in p.start.iter().enumerate() {
        if matches!(s, StartParam::Point(_)) {
            return Err(CommandError::invalid_params(
                &format!("/start/{i}"),
                "start on a Pad, Via or Track end",
            ));
        }
        anchors.push(anchor(pcb, copper, *s, &format!("/start/{i}"))?);
    }
    let shared: Vec<Uuid> = pcb
        .copper_layers()
        .map(|l| l.uuid)
        .filter(|l| anchors.iter().all(|a| a.layers.contains(l)))
        .collect();
    let layer = match chosen {
        Some(l) if shared.contains(&l) => l,
        Some(_) => {
            return Err(CommandError::invalid_params(
                "/layer",
                "not every start has copper on that Layer",
            ));
        }
        None => match shared[..] {
            [l] => l,
            [] => {
                return Err(CommandError::invalid_params(
                    "/start",
                    "the starts share no copper Layer",
                ));
            }
            _ => {
                return Err(CommandError::invalid_params(
                    "/layer",
                    "the starts are on several Layers; say which one the route runs on",
                ));
            }
        },
    };
    let mut out: Vec<BundleStart> = Vec::new();
    for (i, a) in anchors.iter().enumerate() {
        let net = a.net.ok_or_else(|| {
            CommandError::invalid_params(&format!("/start/{i}"), "the start is on no Net")
        })?;
        let kind = match p.start[i] {
            StartParam::TrackEnd(_) => StartKind::TrackEnd,
            _ if pcb.via(a.object).is_some() => StartKind::Via,
            _ => StartKind::Pad,
        };
        let start = BundleStart {
            net,
            at: a.at,
            object: a.object,
            kind,
        };
        bundle::add(&mut out, start).map_err(|_| {
            CommandError::invalid_params(
                &format!("/start/{i}"),
                "a start on this Net is given already: one start per Net",
            )
        })?;
    }
    Ok((layer, out))
}

/// The clicks the params give, each Layer change with its Vias' type and size. A click on
/// the copper of a Net outside the Bundle, on the Layer the route reaches it on, is
/// refused.
fn clicks(
    pcb: &PcbDocument,
    copper: &Copper,
    route: &BundleRoute,
    p: &RouteBundleParams,
) -> Result<Vec<bundle::BundleClick>, CommandError> {
    let nets: Vec<Uuid> = route.starts.iter().map(|s| s.net).collect();
    let mut layer = route.layer;
    let mut out = Vec::new();
    for (i, click) in p.points.iter().enumerate() {
        refuse_foreign(copper, (layer, click.at.point()), &nets, i, "click")?;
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
                    &nets,
                    (layer, to),
                    click.at.point(),
                    via.via_type,
                    &pointer,
                )?;
                layer = to;
                Some(BundleChange {
                    to_layer: to,
                    members,
                    pattern: p.via_pattern,
                    stagger: p.via_stagger,
                    stay: false,
                })
            }
        };
        out.push(bundle::BundleClick {
            at: click.at.point(),
            change,
        });
    }
    Ok(out)
}

/// The targets `end` names, one per Track's Net, on `layer`, the Layer the route reaches,
/// as click `index`. An end on another Net's copper or on another Layer is refused, as in
/// `pcb.track.route`.
fn ends(
    pcb: &PcbDocument,
    copper: &Copper,
    route: &BundleRoute,
    (layer, index): (Uuid, usize),
    params: &[EndParam],
) -> Result<Vec<(Uuid, Point)>, CommandError> {
    let nets: Vec<Uuid> = route.starts.iter().map(|s| s.net).collect();
    let mut found: Vec<Option<(Uuid, Point)>> = vec![None; route.starts.len()];
    for (i, param) in params.iter().enumerate() {
        let pointer = format!("/end/{i}");
        let a = anchor(pcb, copper, StartParam::from(*param), &pointer)?;
        let Some(t) = route.starts.iter().position(|s| Some(s.net) == a.net) else {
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
        refuse_foreign(copper, (layer, a.at), &nets, index, "end")?;
        found[t] = Some((route.starts[t].net, a.at));
    }
    found
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| CommandError::invalid_params("/end", "give one end for each Track's Net"))
}
