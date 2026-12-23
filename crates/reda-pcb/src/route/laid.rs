//! What a pair's or a Bundle's route lays, piece by piece ([`LaidPiece`]): the commit turns
//! each into a Command, and a preview returns it as geometry, so the two can't differ.

use reda_model::geom::{Nm, Point};
use reda_model::{TrackGeometry, Uuid};
use serde_json::{Value, json};

use super::arcs::{self, Fillet};
use super::{Chain, RouteVia, Step, path_points, point, via_step};

/// One piece of a route's own copper, in the order its commit writes it.
#[derive(Clone, Debug, PartialEq)]
pub enum LaidPiece {
    /// One `pcb.track.add`: a Track of `net` through `points`, rounded at `fillets`.
    Track {
        net: Uuid,
        layer: Uuid,
        width: Nm,
        points: Vec<Point>,
        fillets: Vec<Fillet>,
    },
    /// One `pcb.track.add` joining Staggered Vias: a straight Track of `net` through
    /// `points`, as the chain laid it.
    Join {
        net: Uuid,
        layer: Uuid,
        width: Nm,
        points: Vec<Point>,
    },
    /// One Via of `net`.
    Via { net: Uuid, at: Point, via: RouteVia },
}

impl LaidPiece {
    /// The Net it is on.
    pub fn net(&self) -> Uuid {
        match self {
            LaidPiece::Track { net, .. }
            | LaidPiece::Join { net, .. }
            | LaidPiece::Via { net, .. } => *net,
        }
    }

    /// A Track's copper, straight pieces and arcs in order; none for a Via.
    pub fn geometry(&self) -> Vec<TrackGeometry> {
        match self {
            LaidPiece::Track {
                points, fillets, ..
            } => arcs::pieces(points, fillets)
                .into_iter()
                .map(|(_, g)| g)
                .collect(),
            LaidPiece::Join { points, .. } => points
                .windows(2)
                .filter(|w| w[0] != w[1])
                .map(|w| TrackGeometry::Line {
                    from: w[0],
                    to: w[1],
                })
                .collect(),
            LaidPiece::Via { .. } => Vec::new(),
        }
    }
    /// The Command that adds it.
    pub(super) fn step(&self) -> Value {
        match self {
            LaidPiece::Track {
                net,
                layer,
                width,
                points,
                fillets,
            } => json!({"id": "pcb.track.add", "params": {
                "net": net, "layer": layer, "points": path_points(points, fillets),
                "width": width.0,
            }}),
            LaidPiece::Join {
                net,
                layer,
                width,
                points,
            } => {
                let points: Vec<Value> = points.iter().map(|p| point(*p)).collect();
                json!({"id": "pcb.track.add", "params": {
                    "net": net, "layer": layer, "points": points, "width": width.0,
                }})
            }
            LaidPiece::Via { net, at, via } => via_step(*at, Some(*net), via),
        }
    }
}

/// The pieces of `chain`, Net `net`'s Vias at one Layer change: its Vias and the Tracks
/// joining Staggered ones.
pub(super) fn chain_pieces(net: Uuid, chain: &Chain) -> Vec<LaidPiece> {
    let mut out = Vec::new();
    for step in chain.steps() {
        match step {
            Step::Via(at, members) => {
                out.extend(members.iter().map(|&via| LaidPiece::Via { net, at, via }));
            }
            Step::Leg(leg) => out.push(LaidPiece::Join {
                net,
                layer: leg.layer,
                width: leg.width,
                points: leg.points.clone(),
            }),
        }
    }
    out
}
