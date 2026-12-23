//! `pcb.track.smooth`: the routing smoothing pass at `strong` over existing Tracks.

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Registry, Unavailable,
};
use reda_model::Uuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{board_copper, needs_pcb, pcb};
use crate::route::{self, SmoothingOptions};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(TrackSmooth);
}

pub struct TrackSmooth;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackSmoothParams {
    /// The Tracks to smooth, by UUID. Locked ones are skipped; Arc Tracks keep their shape.
    pub tracks: Vec<Uuid>,
    /// How firmly smoothing keeps a Track's centred entry into a Pad
    /// (`pcb.route.pad_entry_stability`): 0 (off) to 10. An entry already off-centre is
    /// never re-centred.
    #[serde(default = "five")]
    pub pad_entry_stability: u8,
}

fn five() -> u8 {
    SmoothingOptions::default().pad_entry_stability
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackSmoothResult {
    /// Every Track of each line that changed shape, sorted; the deleted ones too.
    pub smoothed: Vec<Uuid>,
    /// New Tracks, where a line gained pieces, in order.
    pub added: Vec<Uuid>,
    /// Tracks deleted where a line has fewer pieces now, sorted.
    pub deleted: Vec<Uuid>,
    /// The given Tracks that are locked and stay as they are, sorted.
    pub locked: Vec<Uuid>,
}

impl Command for TrackSmooth {
    const META: Meta = Meta {
        id: "pcb.track.smooth",
        title: "Smooth Tracks",
        description: "Runs the routing smoothing pass at `strong` over the given Tracks: \
                      each line of them, from joint to joint, is shortened and loses \
                      needless corners where the rules allow. Widths and line ends stay, \
                      locked Tracks are skipped, Arc Tracks keep their shape and no other \
                      copper moves, except that a differential pair's coupled stretch is \
                      smoothed as one body: a given Track takes the unlocked Track of the \
                      other Net it runs coupled with along, keeping their gap. One undo \
                      step.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = TrackSmoothParams;
    type Output = TrackSmoothResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: TrackSmoothParams,
    ) -> Result<TrackSmoothResult, CommandError> {
        let pcb = pcb(cx)?;
        if p.tracks.is_empty() {
            return Err(CommandError::invalid_params(
                "/tracks",
                "give at least one Track to smooth",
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
        if p.pad_entry_stability > route::MAX_PAD_ENTRY_STABILITY {
            return Err(CommandError::invalid_params(
                "/pad_entry_stability",
                format!("{} is not between 0 and 10", p.pad_entry_stability),
            ));
        }
        let copper = board_copper(cx)?;
        let plan = route::smooth_tracks(&copper, pcb, &p.tracks, p.pad_entry_stability);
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
                        "smoothing commits no {id:?} step"
                    )));
                }
            }
        }
        deleted.sort();
        Ok(TrackSmoothResult {
            smoothed: plan.smoothed,
            added,
            deleted,
            locked: plan.locked,
        })
    }
}
