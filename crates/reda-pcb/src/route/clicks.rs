//! A route from a list of clicks with no cursor, as `pcb.track.route` runs it: one
//! [`propose_with_vias`] per click from the previous one, worked from scratch with the
//! cursor's work budget and no look-ahead, so each click places the whole path to it.
//!
//! The caller fixes every Layer: a Layer changes only at a click that carries a Via. In
//! `auto_multilayer` a click only reports the Layer it found the route shorter on. The
//! route stops at the first click it cannot reach.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, Uuid};

use super::{
    Change, CornerMode, FellBack, Leg, LoopOptions, ObstacleMode, Pushed, Request, RouteEnd,
    RouteVia, SmoothingOptions, Step, ViaStagger, propose_with_vias,
};
use crate::copper::Copper;

/// Where the route starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClickStart {
    pub at: Point,
    pub layer: Uuid,
    pub net: Option<Uuid>,
    /// The copper under the start, left out of the clearance check while the route has
    /// no Net (as the Track Tool does).
    pub objects: Vec<Uuid>,
}

/// One click: a point, and the Via that changes Layer there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Click {
    pub at: Point,
    pub via: Option<ClickVia>,
}

/// A Layer change at a click: the Layer the route goes on with, and the single Via or
/// stack that takes it there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClickVia {
    pub to_layer: Uuid,
    pub members: Vec<RouteVia>,
}

/// The settings a click list is routed with. Each is a Command param with the
/// Preference's shipped default.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClickSettings {
    pub mode: ObstacleMode,
    pub corner: CornerMode,
    /// The largest radius of a bend's arc in `45_arc` and `90_arc`.
    pub arc_radius: Nm,
    pub loops: LoopOptions,
    /// Auto-shrink (`pcb.route.auto_shrink`).
    pub auto_shrink: bool,
    /// Smoothing of the route and its pushed neighbours, and Pad entry stability.
    pub smoothing: SmoothingOptions,
    /// How a click's Layer change of several Vias is set out (`pcb.route.via_stagger`).
    pub via_stagger: ViaStagger,
}

impl Default for ClickSettings {
    fn default() -> ClickSettings {
        ClickSettings {
            mode: ObstacleMode::default(),
            corner: CornerMode::default(),
            arc_radius: super::ARC_RADIUS,
            loops: LoopOptions::default(),
            auto_shrink: false,
            smoothing: SmoothingOptions::default(),
            via_stagger: ViaStagger::default(),
        }
    }
}

/// A click the route could not reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreached {
    /// Its index in the click list.
    pub click: usize,
    /// The point the route reached.
    pub at: Point,
    /// What blocked it: copper (a Pad by its Footprint instance), Keepouts and board
    /// edges, sorted.
    pub blocked_by: Vec<Uuid>,
}

/// What routing a click list gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Routed {
    /// The legs and Vias placed, in order, the last leg included.
    pub steps: Vec<Step>,
    /// The first click not reached; `None` when every click was.
    pub unreached: Option<Unreached>,
    /// Each click whose run fell back from the chosen mode, with what it fell back to.
    pub fell_back: Vec<(usize, FellBack)>,
    /// Every neighbour the route pushed, in its final shape.
    pub pushed: Vec<Pushed>,
    /// In `auto_multilayer`, each click whose route would have been shorter through a Via
    /// onto another Layer, with that Layer. The route stays on the caller's Layer.
    pub shorter_on: Vec<(usize, Uuid)>,
}

impl Routed {
    /// The Routed Length placed: the plain sum of the Track segments, an arc's along its
    /// curve.
    pub fn length(&self) -> Nm {
        let total: f64 = self
            .steps
            .iter()
            .filter_map(|s| match s {
                Step::Leg(leg) => Some(leg),
                Step::Via(..) => None,
            })
            .flat_map(Leg::geometry)
            .map(|g| g.length())
            .sum();
        Nm(total.round() as i64)
    }
}

/// Routes `clicks` from `start`, each click one [`propose_with_vias`] from the one before.
/// `width` is the caller's width, clipped on each Layer to the rule's limits; `None`
/// takes each Layer's preferred width. Reads `copper` and changes nothing.
pub fn route_clicks(
    copper: &Copper,
    pcb: &PcbDocument,
    start: &ClickStart,
    width: Option<Nm>,
    clicks: &[Click],
    settings: &ClickSettings,
) -> Routed {
    let net = start.net;
    let follow = super::areas::Follow::new(width);
    let width_areas = super::areas::width_areas(pcb);
    // The width on a Layer at a place: its Rule Areas' where they set one.
    let width_at = |layer: Uuid, at: Point| follow.width(pcb, net, layer, &width_areas.at(at));
    let origin = RouteEnd {
        layer: start.layer,
        at: start.at,
    };
    let mut steps: Vec<Step> = Vec::new();
    let mut leg = Leg::new(start.layer, width_at(start.layer, start.at), vec![start.at]);
    let mut fell_back = Vec::new();
    let mut unreached = None;
    let mut pushed: Vec<Pushed> = Vec::new();
    let mut shorter_on = Vec::new();
    for (i, click) in clicks.iter().enumerate() {
        let last = *leg.points.last().expect("a leg has its start");
        if click.at != last {
            let narrowest = steps
                .iter()
                .filter_map(|s| match s {
                    Step::Leg(l) => Some(l.width),
                    Step::Via(..) => None,
                })
                .min();
            let request = Request {
                mode: settings.mode,
                corner: settings.corner,
                arc_radius: settings.arc_radius,
                lookahead: false,
                origin: Some(origin),
                narrowest,
                auto_terminate: false,
                loops: settings.loops,
                ignore: if net.is_none() {
                    start.objects.clone()
                } else {
                    Vec::new()
                },
                moved: pushed.clone(),
                leg: leg.points.clone(),
                leg_arcs: leg.arcs.clone(),
                auto_shrink: settings.auto_shrink,
                smoothing: settings.smoothing,
                layer_changes: if settings.mode == ObstacleMode::AutoMultilayer {
                    let via_areas = super::areas::via_areas(pcb).at(last);
                    super::layer_changes(
                        pcb,
                        net,
                        leg.layer,
                        |layer| width_at(layer, last),
                        |kind| super::memory::via_start_in(pcb, net, kind, true, &via_areas),
                    )
                } else {
                    Vec::new()
                },
                change_layer: false,
                via_stagger: settings.via_stagger,
                follow,
                ..Request::new(last, click.at, leg.layer, leg.width, net)
            };
            let ends = track_ends(&steps, &leg);
            let proposed = propose_with_vias(copper, pcb, &request, &steps, &ends);
            if let Some(fb) = proposed.fell_back {
                fell_back.push((i, fb));
            }
            if let Some(layer) = proposed.shorter_on {
                shorter_on.push((i, layer));
            }
            super::place(&mut steps, &mut leg, &proposed);
            pushed = proposed.pushed;
            if !proposed.blocked.is_empty() {
                let o = &proposed.obstacles;
                let mut blocked_by: Vec<Uuid> = (o.copper.iter().map(|h| h.item.object()))
                    .chain(o.keepouts.iter().copied())
                    .chain(o.edges.iter().copied())
                    .collect();
                blocked_by.sort();
                blocked_by.dedup();
                let ends = track_ends(&steps, &leg);
                unreached = Some(Unreached {
                    click: i,
                    at: free_end(copper, pcb, net, (&steps, &pushed), &mut leg, &ends),
                    blocked_by,
                });
                break;
            }
        }
        let Some(via) = &click.via else {
            continue;
        };
        let ends = track_ends(&steps, &leg);
        // The Via goes where the leg ends: the click, or the route's own copper beside it
        // where the leg landed on that.
        let at = *leg.points.last().expect("a leg has its start");
        // A stack `pcb.route.via_stagger` splits becomes Staggered Vias, set out from the
        // click ahead of the leg that arrives there.
        let chain = super::set_out(
            copper,
            pcb,
            &Change {
                at,
                from: leg.layer,
                arriving: super::arriving(&steps, &leg.points),
                net,
                members: &via.members,
                stagger: settings.via_stagger,
                ignore: &[],
                moved: &pushed,
                ends: &ends,
                earlier: &steps,
                violates: settings.mode.violates(),
            },
            &|layer| width_at(layer, at),
        );
        let chain = match chain {
            Ok(chain) => chain,
            Err(no_room) => {
                unreached = Some(Unreached {
                    click: i,
                    at: free_end(copper, pcb, net, (&steps, &pushed), &mut leg, &ends),
                    blocked_by: objects(&no_room.ahead),
                });
                break;
            }
        };
        // The Vias see every neighbour the route pushed where it is now.
        let found = chain.obstacles(copper, pcb, net, (&[], &pushed), &ends, true);
        let crowded = chain.crowds(pcb, net, &steps, true);
        if (!found.is_empty() || crowded) && !settings.mode.violates() {
            unreached = Some(Unreached {
                click: i,
                at: free_end(copper, pcb, net, (&steps, &pushed), &mut leg, &ends),
                blocked_by: objects(&found),
            });
            break;
        }
        super::change_layer(
            &mut steps,
            &mut leg,
            &chain,
            via.to_layer,
            width_at(via.to_layer, chain.end()),
        );
    }
    steps.push(Step::Leg(leg));
    Routed {
        steps,
        unreached,
        fell_back,
        pushed,
        shorter_on,
    }
}

/// Where the route stops short, at a click it cannot reach or whose Via it cannot place:
/// the leg's end, which is now a free end, pulled back where it would be a poor
/// connection, as `stop` pulls back the end it clips
/// ([`clear_end`](super::clipped::Route::clear_end)). A short last segment that turned
/// off the leg, with its round end on that copper and its centre off it, goes, even when
/// an earlier click placed it. The lines the route `pushed` are judged where they now
/// run: an end over where one of them was is on no copper.
fn free_end(
    copper: &Copper,
    pcb: &PcbDocument,
    net: Option<Uuid>,
    (steps, pushed): (&[Step], &[Pushed]),
    leg: &mut Leg,
    ends: &[(Uuid, Point)],
) -> Point {
    let route = super::clipped::Route {
        copper,
        layer: leg.layer,
        net,
        leg: &[],
        leg_width: leg.width,
        micro: super::smoothing::micro_segment(pcb, net),
        earlier: super::clipped::earlier(copper, pcb, net, leg.layer, steps, ends),
        hidden: pushed.iter().flat_map(|p| p.objects()).collect(),
    };
    let mut widths = vec![leg.width; leg.points.len().saturating_sub(1)];
    route.clear_end(&mut leg.points, &mut widths);
    leg.record(&[]);
    *leg.points.last().expect("a leg has its start")
}

/// The objects in `found`: other-Net copper (a Pad by its Footprint instance), Keepouts and
/// board edges, sorted.
fn objects(found: &super::Obstacles) -> Vec<Uuid> {
    let mut out: Vec<Uuid> = (found.copper.iter().map(|h| h.item.object()))
        .chain(found.keepouts.iter().copied())
        .chain(found.edges.iter().copied())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Every vertex placed so far that becomes a Track end, by Layer.
fn track_ends(steps: &[Step], leg: &Leg) -> Vec<(Uuid, Point)> {
    steps
        .iter()
        .filter_map(|s| match s {
            Step::Leg(l) => Some(l),
            Step::Via(..) => None,
        })
        .chain([leg])
        .filter(|l| l.points.len() > 1)
        .flat_map(|l| l.points.iter().map(move |p| (l.layer, *p)))
        .collect()
}
