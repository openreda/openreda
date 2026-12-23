//! A drag's [`Plan`] as the edit Commands that write it, for a `batch` that also holds
//! what the drag pushed: the Tool commits
//! exactly what it previewed, with no drag worked out again.

use reda_model::geom::Point;
use reda_model::{PcbDocument, TrackGeometry};
use serde_json::{Value, json};

use super::Plan;

fn point(p: Point) -> Value {
    json!({"x": p.x.0, "y": p.y.0})
}

/// The Commands that make `plan` on `pcb`: `pcb.track.set` for each changed Track (its
/// ends, and the sweep of an arc whose sweep changed), `pcb.track.add` for each new one,
/// `pcb.track.delete` for those it removes, `pcb.via.set` for each moved Via and
/// `pcb.move` for each moved Free Pad.
pub fn commit(pcb: &PcbDocument, plan: &Plan) -> Vec<Value> {
    let mut out = Vec::new();
    for t in &plan.modified {
        let (from, to) = t.geometry.ends();
        let mut params = json!({"tracks": [t.uuid], "start": point(from), "end": point(to)});
        if let TrackGeometry::Arc { sweep, .. } = t.geometry {
            let was = pcb.track(t.uuid).map(|b| b.geometry);
            if !matches!(was, Some(TrackGeometry::Arc { sweep: s, .. }) if s == sweep) {
                params["sweep"] = json!(sweep.0);
            }
        }
        out.push(json!({"id": "pcb.track.set", "params": params}));
    }
    for t in &plan.created {
        let (from, to) = t.geometry.ends();
        let mut first = point(from);
        if let TrackGeometry::Arc { sweep, .. } = t.geometry {
            first["sweep"] = json!(sweep.0);
        }
        out.push(json!({"id": "pcb.track.add", "params": {
            "layer": t.layer, "net": t.net, "width": t.width.0, "points": [first, point(to)]}}));
    }
    if !plan.deleted.is_empty() {
        out.push(json!({"id": "pcb.track.delete", "params": {"tracks": plan.deleted}}));
    }
    for v in &plan.vias {
        out.push(json!({"id": "pcb.via.set", "params": {"vias": [v.uuid], "at": point(v.at)}}));
    }
    for p in &plan.free_pads {
        let by = pcb
            .free_pad(p.uuid)
            .map_or(Point::default(), |b| p.at - b.at);
        out.push(json!({"id": "pcb.move", "params": {"objects": [p.uuid], "by": point(by)}}));
    }
    out
}
