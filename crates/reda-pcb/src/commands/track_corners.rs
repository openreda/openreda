//! `pcb.track.set_corners`: rounds the plain corners of existing Tracks into tangent Arc
//! Tracks, or straightens Arc Tracks back into sharp corners.

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Preset, Registry,
    Unavailable,
};
use reda_model::Uuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{board_copper, needs_pcb, pcb};
use crate::route::{self, CornerStyle, LeftAlone};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(TrackSetCorners);
}

pub struct TrackSetCorners;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackSetCornersParams {
    /// The Tracks whose corners to convert, by UUID: at least one. `arc` rounds the
    /// corners at the ends of the straight ones; `straight` straightens the arcs given and
    /// those at the ends of the straight ones given.
    #[serde(default)]
    pub tracks: Vec<Uuid>,
    /// `arc` rounds each plain sharp corner into a tangent Arc Track; `straight` makes each
    /// Arc Track the sharp corner where its two tangents meet.
    pub style: CornerStyle,
    /// `arc` only: the largest centreline radius, 1 mm (the shipped
    /// `pcb.route.arc_radius`) by default. Each arc shrinks to fit its corner, and a corner
    /// that can't fit half the Track width stays sharp.
    #[serde(default)]
    pub radius: Option<Length>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackSetCornersResult {
    /// The style given.
    pub style: CornerStyle,
    /// How many corners were converted.
    pub converted: usize,
    /// The corners left as they were, by why.
    pub left_alone: LeftAlone,
    /// Every Track set to new ends or deleted, sorted.
    pub changed: Vec<Uuid>,
    /// The new Tracks: the arcs of rounded corners, and straight pieces to a straightened
    /// corner where no straight neighbour runs on to it, in order.
    pub added: Vec<Uuid>,
    /// The Tracks deleted: the straightened arcs, and straight Tracks a rounded corner
    /// took the whole of, sorted.
    pub deleted: Vec<Uuid>,
}

impl Command for TrackSetCorners {
    const META: Meta = Meta {
        id: "pcb.track.set_corners",
        title: "Set Corners",
        description: "Rounds or straightens the plain corners of the given Tracks: two \
                      Tracks of the same Net, Layer and width meeting end to end. `arc` \
                      makes each sharp corner a tangent Arc Track of at most `radius`, \
                      shrunk to fit; `straight` makes each Arc Track the sharp corner where \
                      its tangents meet. T-junctions, corners on a Pad or Via, width \
                      changes, corners with a locked Track and conversions that would \
                      break clearance are left alone and counted. One undo step.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = TrackSetCornersParams;
    type Output = TrackSetCornersResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn presets(&self) -> Vec<Preset> {
        vec![
            Preset::new("round", "Round Corners", "track", json!({"style": "arc"})),
            Preset::new(
                "straighten",
                "Straighten Corners",
                "track",
                json!({"style": "straight"}),
            ),
        ]
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: TrackSetCornersParams,
    ) -> Result<TrackSetCornersResult, CommandError> {
        let pcb = pcb(cx)?;
        if p.tracks.is_empty() {
            return Err(CommandError::invalid_params(
                "/tracks",
                "give at least one Track whose corners to set",
            ));
        }
        for (i, track) in p.tracks.iter().enumerate() {
            if pcb.track(*track).is_none() {
                return Err(CommandError::invalid_params(
                    &format!("/tracks/{i}"),
                    format!("no Track has UUID {track}"),
                ));
            }
        }
        let radius = match (p.style, p.radius) {
            (CornerStyle::Straight, Some(_)) => {
                return Err(CommandError::invalid_params(
                    "/radius",
                    "only `arc` takes a radius",
                ));
            }
            (_, Some(r)) if r.0.0 <= 0 => {
                return Err(CommandError::invalid_params(
                    "/radius",
                    "a radius must be positive",
                ));
            }
            (_, r) => r.map_or(route::ARC_RADIUS, |r| r.0),
        };
        let copper = board_copper(cx)?;
        let plan = route::set_corners(&copper, pcb, &p.tracks, p.style, radius);
        let mut added = Vec::new();
        let mut deleted = Vec::new();
        for step in &plan.steps {
            let params = step["params"].clone();
            let parse = |e: serde_json::Error| CommandError::internal(e.to_string());
            match step["id"].as_str() {
                Some("pcb.track.set") => {
                    let p = serde_json::from_value(params).map_err(parse)?;
                    super::track::TrackSet.run(cx, p)?;
                }
                Some("pcb.track.add") => {
                    let p = serde_json::from_value(params).map_err(parse)?;
                    added.extend(super::track::TrackAdd.run(cx, p)?.tracks);
                }
                Some("pcb.track.delete") => {
                    let p = serde_json::from_value(params).map_err(parse)?;
                    deleted.extend(super::track::TrackDelete.run(cx, p)?.deleted);
                }
                id => {
                    return Err(CommandError::internal(format!(
                        "setting corners commits no {id:?} step"
                    )));
                }
            }
        }
        deleted.sort();
        Ok(TrackSetCornersResult {
            style: p.style,
            converted: plan.converted,
            left_alone: plan.left_alone,
            changed: plan.changed,
            added,
            deleted,
        })
    }
}
