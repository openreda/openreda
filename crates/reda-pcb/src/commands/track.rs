//! Tracks: adding a committed route and deleting segments or whole Tracks.

use reda_command::{
    Angle, AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Registry,
    Unavailable,
};
use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{InDocument, LayerKind, Object, PcbDocument, Track, TrackGeometry, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::layer::LayerRef;
use super::outline::PointParam;
use super::{needs_pcb, pcb, positive};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(TrackAdd);
    registry.add(TrackDelete);
    registry.add(TrackSet);
}

/// The copper Layer a param names; `pointer` names the param in errors.
pub(super) fn copper_layer(
    pcb: &PcbDocument,
    layer: LayerRef,
    pointer: &str,
) -> Result<Uuid, CommandError> {
    let layer = layer.resolve(pcb, pointer)?;
    if layer.kind != LayerKind::Copper {
        return Err(CommandError::invalid_params(
            pointer,
            "copper goes on copper Layers only",
        ));
    }
    Ok(layer.uuid)
}

/// A Net param checked to exist.
pub(super) fn existing_net(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    pointer: &str,
) -> Result<Option<Uuid>, CommandError> {
    match net {
        Some(uuid) if pcb.net(uuid).is_none() => Err(CommandError::invalid_params(
            pointer,
            format!("no Net has UUID {uuid}"),
        )),
        net => Ok(net),
    }
}

pub struct TrackAdd;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackAddParams {
    /// The copper Layer, such as `copper_top`.
    pub layer: LayerRef,
    /// The route's corners, start to end; each pair of neighbours becomes one Track, an
    /// Arc Track where the first of them has a `sweep`.
    pub points: Vec<RoutePointParam>,
    /// The Net's UUID. Left out, the route takes the Net of the copper under its first
    /// point on this Layer (a Pad, Track or Via), or else of the copper under its last
    /// point; on neither, it is on no Net.
    /// Explicit `null` keeps a route on no Net.
    #[serde(default, deserialize_with = "super::nullable")]
    #[schemars(with = "Option<Uuid>")]
    pub net: Option<Option<Uuid>>,
    /// The width; left out, the preferred width for where the copper is: the Rule Areas'
    /// inside one that sets it (a straight Track is cut at the edge), else the Net Class's,
    /// else the board's rule.
    #[serde(default)]
    pub width: Option<Length>,
}

/// One corner of a route, and the Track that leaves it towards the next.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoutePointParam {
    pub x: Length,
    pub y: Length,
    /// The Track to the next corner: left out for a straight Track, otherwise an Arc Track
    /// sweeping this angle, counter-clockwise when positive, under a full turn.
    #[serde(default)]
    pub sweep: Option<Angle>,
}

impl RoutePointParam {
    fn point(self) -> reda_model::geom::Point {
        reda_model::geom::Point::new(self.x.nm(), self.y.nm())
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackAddResult {
    /// The new Tracks, in route order.
    pub tracks: Vec<Uuid>,
    /// The Net they are on; left out for none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<Uuid>,
}

impl Command for TrackAdd {
    const META: Meta = Meta {
        id: "pcb.track.add",
        title: "Add Track",
        description: "Adds a route on a copper Layer: one Track per pair of neighbouring \
                      `points`, straight, or an Arc Track where the first point of the pair \
                      has a `sweep`. The Net and width default from the copper the route \
                      starts on and its Net Class.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = TrackAddParams;
    type Output = TrackAddResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: TrackAddParams) -> Result<TrackAddResult, CommandError> {
        let pcb = pcb(cx)?;
        let document = pcb.uuid;
        let layer = copper_layer(pcb, p.layer, "/layer")?;
        if p.points.len() < 2 {
            return Err(CommandError::invalid_params(
                "/points",
                "a route needs at least two points",
            ));
        }
        let points: Vec<_> = p.points.iter().map(|q| q.point()).collect();
        if let Some(i) = (1..points.len()).find(|&i| points[i] == points[i - 1]) {
            return Err(CommandError::invalid_params(
                &format!("/points/{i}"),
                "the point repeats the one before it",
            ));
        }
        let last = p.points.len() - 1;
        let mut sweeps = Vec::new();
        for (i, q) in p.points.iter().enumerate() {
            let sweep = q.sweep.map_or(Millideg(0), Angle::millideg);
            if sweep.0 != 0 && i == last {
                return Err(CommandError::invalid_params(
                    &format!("/points/{i}/sweep"),
                    "the last point has no Track after it to sweep",
                ));
            }
            if sweep.0.abs() >= 360_000 {
                return Err(CommandError::invalid_params(
                    &format!("/points/{i}/sweep"),
                    "an Arc Track sweeps under a full turn",
                ));
            }
            sweeps.push(sweep);
        }
        let net = match p.net {
            Some(net) => existing_net(pcb, net, "/net")?,
            None => {
                let copper = super::board_copper(cx)?;
                let first = points[0];
                let last = points[points.len() - 1];
                // A removed land is live: a Track reaching it brings it back.
                let net_at = |at| {
                    copper.net_at(layer, at).or_else(|| {
                        copper
                            .removed_lands_at(pcb, layer, at)
                            .into_iter()
                            .find_map(|item| copper.net(item))
                    })
                };
                net_at(first).or_else(|| net_at(last))
            }
        };
        let width = match p.width {
            Some(w) => Some(positive("/width", w)?),
            None => None,
        };
        // With no width, each straight Track takes the preferred width for where it is,
        // cut where a Rule Area's edge changes it; an Arc Track the width at its middle.
        let follow = crate::route::areas::Follow::Preferred;
        let width_areas = crate::route::areas::width_areas(pcb);
        let mut pieces: Vec<(Point, Point, Millideg, Nm)> = Vec::new();
        for (pair, sweep) in points.windows(2).zip(sweeps) {
            let (from, to) = (pair[0], pair[1]);
            match width {
                Some(width) => pieces.push((from, to, sweep, width)),
                None if sweep.0 == 0 => pieces.extend(
                    crate::route::areas::tracks_along(pcb, net, layer, &[from, to], follow)
                        .into_iter()
                        .map(|(a, b, w)| (a, b, sweep, w)),
                ),
                None => {
                    let geometry = TrackGeometry::Arc { from, to, sweep };
                    let middle = geometry.arc().map_or(from, |arc| {
                        let q = arc.at(0.5);
                        Point::new(Nm(q[0].round() as i64), Nm(q[1].round() as i64))
                    });
                    let width = follow.width(pcb, net, layer, &width_areas.at(middle));
                    pieces.push((from, to, sweep, width));
                }
            }
        }
        let mut tracks = Vec::new();
        for (from, to, sweep, width) in pieces {
            let uuid = cx.new_id();
            let track = Track {
                teardrop: true,
                locked: false,
                uuid,
                layer,
                net,
                width,
                geometry: if sweep.0 == 0 {
                    TrackGeometry::Line { from, to }
                } else {
                    TrackGeometry::Arc { from, to, sweep }
                },
            };
            cx.tx()?
                .insert(Object::Track(InDocument::new(document, track)))?;
            tracks.push(uuid);
        }
        Ok(TrackAddResult { tracks, net })
    }
}

pub struct TrackDelete;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackDeleteParams {
    /// The Track segments' UUIDs.
    pub tracks: Vec<Uuid>,
    /// Deletes each whole Track instead: every segment joined end to end with it on the
    /// same Layer, up to a Pad, a Via or a branch.
    #[serde(default)]
    pub whole: bool,
    /// Deletes locked objects too; without it a locked one refuses the whole Command.
    #[serde(default)]
    pub include_locked: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackDeleteResult {
    /// Every deleted Track, sorted by UUID.
    pub deleted: Vec<Uuid>,
}

impl Command for TrackDelete {
    const META: Meta = Meta {
        id: "pcb.track.delete",
        title: "Delete Track",
        description: "Deletes Track segments, or with `whole` every segment of their Tracks \
                      up to a Pad, Via or branch.",
        category: "pcb",
        icon: "delete",
        kind: Kind::Edit,
    };
    type Params = TrackDeleteParams;
    type Output = TrackDeleteResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: TrackDeleteParams,
    ) -> Result<TrackDeleteResult, CommandError> {
        let pcb = pcb(cx)?;
        for (i, uuid) in p.tracks.iter().enumerate() {
            if pcb.track(*uuid).is_none() {
                return Err(CommandError::invalid_params(
                    &format!("/tracks/{i}"),
                    format!("no Track has UUID {uuid}"),
                ));
            }
        }
        let mut deleted: Vec<Uuid> = if p.whole {
            let copper = super::board_copper(cx)?;
            p.tracks
                .iter()
                .flat_map(|t| crate::tuning::whole_track(pcb, &copper, *t))
                .collect()
        } else {
            p.tracks.clone()
        };
        deleted.sort();
        deleted.dedup();
        crate::lock::refuse(pcb, deleted.iter().copied(), p.include_locked, "delete")?;
        let tx = cx.tx()?;
        for uuid in &deleted {
            tx.remove(*uuid)?;
        }
        Ok(TrackDeleteResult { deleted })
    }
}

pub struct TrackSet;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackSetParams {
    /// Allow rule-generated Teardrops on the two ends. False opts out.
    #[serde(default)]
    pub teardrop: Option<bool>,
    /// The Track segments' UUIDs; each gets every value given.
    pub tracks: Vec<Uuid>,
    /// The new start point.
    #[serde(default)]
    pub start: Option<PointParam>,
    /// The new end point; not with `length`.
    #[serde(default)]
    pub end: Option<PointParam>,
    /// The new length of a straight Track: Start stays and End moves along the line.
    #[serde(default)]
    pub length: Option<Length>,
    /// The new centreline radius of an Arc Track. It keeps its sweep and the corner where
    /// its end tangents meet, so each end slides along its tangent and a straight
    /// neighbour ending there lengthens or shortens along its line. Not with `start`,
    /// `end` or `length`, and refused for an arc of a half turn or more, or one whose end
    /// is held by a Pad, Via, branch or another arc.
    #[serde(default)]
    pub radius: Option<Length>,
    /// The new sweep of an Arc Track, counter-clockwise when positive, under a full turn;
    /// given with `start` and `end` where a drag reshapes the arc. Not with `radius`, and
    /// refused for a straight Track.
    #[serde(default)]
    pub sweep: Option<Angle>,
    #[serde(default)]
    pub width: Option<Length>,
    /// A copper Layer, such as `copper_bottom`.
    #[serde(default)]
    pub layer: Option<LayerRef>,
    /// The Net's UUID, or `null` for no Net; left out, the Net stays.
    #[serde(default, deserialize_with = "super::nullable")]
    #[schemars(with = "Option<Uuid>")]
    pub net: Option<Option<Uuid>>,
    /// Moves the ends of locked Tracks too; without it Start, End or Length on a locked Track is refused.
    #[serde(default)]
    pub include_locked: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackSetResult {
    /// The Tracks that changed, and the straight pieces a new radius added, sorted.
    pub tracks: Vec<Uuid>,
}

impl Command for TrackSet {
    const META: Meta = Meta {
        id: "pcb.track.set",
        title: "Set Track",
        description: "Sets values of Track segments: Start and End, Length (Start stays and \
                      End moves along the line), an Arc Track's radius (as dragging \
                      the arc does: its straight neighbours keep their lines and follow), width, copper Layer and Net (`null` for none). \
                      Values left out stay. Returns the Tracks that changed. Start, End, \
                      Length and Radius are refused on a locked Track unless \
                      `include_locked`.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = TrackSetParams;
    type Output = TrackSetResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: TrackSetParams) -> Result<TrackSetResult, CommandError> {
        let pcb = pcb(cx)?;
        let document = pcb.uuid;
        if p.length.is_some() && p.end.is_some() {
            return Err(CommandError::invalid_params(
                "/length",
                "give `length` or `end`, not both",
            ));
        }
        if p.radius.is_some() && (p.start.is_some() || p.end.is_some() || p.length.is_some()) {
            return Err(CommandError::invalid_params(
                "/radius",
                "give `radius` without `start`, `end` or `length`",
            ));
        }
        let length = p.length.map(|l| positive("/length", l)).transpose()?;
        let radius = p.radius.map(|r| positive("/radius", r)).transpose()?;
        let width = p.width.map(|w| positive("/width", w)).transpose()?;
        let layer = p
            .layer
            .map(|l| copper_layer(pcb, l, "/layer"))
            .transpose()?;
        let net = match p.net {
            Some(net) => Some(existing_net(pcb, net, "/net")?),
            None => None,
        };
        crate::tuning::refuse_segments(pcb, &p.tracks, "change")?;
        if let Some(sweep) = p.sweep {
            if p.radius.is_some() {
                return Err(CommandError::invalid_params(
                    "/sweep",
                    "give `sweep` without `radius`",
                ));
            }
            let s = sweep.millideg().0;
            if s == 0 || s.abs() >= 360_000 {
                return Err(CommandError::invalid_params(
                    "/sweep",
                    "a sweep is not zero and under a full turn",
                ));
            }
        }
        if p.start.is_some() || p.end.is_some() || length.is_some() || p.sweep.is_some() {
            crate::lock::refuse(pcb, p.tracks.iter().copied(), p.include_locked, "move")?;
        }
        // A new radius reshapes each arc and its straight neighbours first; the other
        // values then apply to the given Tracks as they now stand.
        let mut reshaped = crate::arc_track::Reshaped::default();
        if let Some(radius) = radius {
            let copper = super::board_copper(cx)?;
            let mut n = 0u128;
            let mut placeholder = || {
                n += 1;
                Uuid::v4_from_bits(u128::MAX - n)
            };
            for (i, uuid) in p.tracks.iter().enumerate() {
                let pointer = format!("/tracks/{i}");
                let track = pcb.track(*uuid).ok_or_else(|| {
                    CommandError::invalid_params(&pointer, format!("no Track has UUID {uuid}"))
                })?;
                if !matches!(track.geometry, TrackGeometry::Arc { .. }) {
                    return Err(CommandError::invalid_params(
                        &pointer,
                        "only an Arc Track has a radius",
                    ));
                }
                (crate::arc_track::set_radius)(
                    pcb,
                    &copper,
                    *uuid,
                    radius,
                    &mut reshaped,
                    &mut placeholder,
                )
                .map_err(|e| CommandError::invalid_params("/radius", e))?;
            }
            let touched = (reshaped.changed.keys()).chain(&reshaped.deleted);
            crate::lock::refuse(pcb, touched.copied(), p.include_locked, "move")?;
        }
        let mut changed: Vec<Track> = (reshaped.changed)
            .values()
            .filter(|t| pcb.track(t.uuid) != Some(*t))
            .cloned()
            .collect();
        for (i, uuid) in p.tracks.iter().enumerate() {
            let before = pcb.track(*uuid).ok_or_else(|| {
                CommandError::invalid_params(
                    &format!("/tracks/{i}"),
                    format!("no Track has UUID {uuid}"),
                )
            })?;
            let mut track = reshaped.changed.get(uuid).unwrap_or(before).clone();
            track.teardrop = p.teardrop.unwrap_or(track.teardrop);
            track.geometry = moved_ends(&track.geometry, &p, length)?;
            if let Some(width) = width {
                track.width = width;
            }
            if let Some(layer) = layer {
                track.layer = layer;
            }
            if let Some(net) = net {
                track.net = net;
            }
            if track != *before {
                changed.retain(|t: &Track| t.uuid != *uuid);
                changed.push(track);
            }
        }
        changed.sort_by_key(|t| t.uuid);
        let mut tracks: Vec<Uuid> = changed.iter().map(|t| t.uuid).collect();
        let mut created = reshaped.created;
        for track in &mut created {
            track.uuid = cx.new_id();
            track.width = width.unwrap_or(track.width);
            track.layer = layer.unwrap_or(track.layer);
            track.net = net.unwrap_or(track.net);
            tracks.push(track.uuid);
        }
        tracks.sort();
        let tx = cx.tx()?;
        for track in changed {
            tx.replace(Object::Track(InDocument::new(document, track)))?;
        }
        for track in created {
            tx.insert(Object::Track(InDocument::new(document, track)))?;
        }
        for uuid in reshaped.deleted {
            tx.remove(uuid)?;
        }
        Ok(TrackSetResult { tracks })
    }
}

/// `geometry` with the ends `p` gives, or End moved along the line to `length`.
fn moved_ends(
    geometry: &TrackGeometry,
    p: &TrackSetParams,
    length: Option<reda_model::geom::Nm>,
) -> Result<TrackGeometry, CommandError> {
    let (mut from, mut to) = geometry.ends();
    if let Some(start) = &p.start {
        from = start.point();
    }
    if let Some(end) = &p.end {
        to = end.point();
    }
    if let Some(length) = length {
        let TrackGeometry::Line { .. } = geometry else {
            return Err(CommandError::invalid_params(
                "/length",
                "only a straight Track's length can be set",
            ));
        };
        let (dx, dy) = ((to.x.0 - from.x.0) as f64, (to.y.0 - from.y.0) as f64);
        let now = dx.hypot(dy);
        if now == 0.0 {
            return Err(CommandError::invalid_params(
                "/length",
                "the Track has no direction to lengthen along",
            ));
        }
        let k = length.0 as f64 / now;
        to = reda_model::geom::Point::new(
            reda_model::geom::Nm(from.x.0 + (dx * k).round() as i64),
            reda_model::geom::Nm(from.y.0 + (dy * k).round() as i64),
        );
    }
    if from == to {
        let pointer = if p.end.is_some() { "/end" } else { "/start" };
        return Err(CommandError::invalid_params(
            pointer,
            "a Track's start and end must differ",
        ));
    }
    Ok(match *geometry {
        TrackGeometry::Line { .. } if p.sweep.is_some() => {
            return Err(CommandError::invalid_params(
                "/sweep",
                "only an Arc Track has a sweep",
            ));
        }
        TrackGeometry::Line { .. } => TrackGeometry::Line { from, to },
        TrackGeometry::Arc { sweep, .. } => TrackGeometry::Arc {
            from,
            to,
            sweep: p.sweep.map_or(sweep, Angle::millideg),
        },
    })
}
