//! The Tracks of a Footprint move:
//! the copper that goes along
//! with it ([`Along`]), and the Commands of a move put down, with the Tracks the router reconnects.
//!
//! [`Moved::reconnect`] says whether it does: `pcb.place.reconnect` for a drag and a turn or
//! flip of the selection, and what `pcb.nudge` was given for a nudge. The routing
//! Preferences say how the new copper is shaped and what a push may move. All of them end
//! here, so they treat the Tracks alike.

use reda_engine::model::{Object, PcbDocument, Project, Uuid};
use reda_engine::pcb::place::Pushed;
use reda_engine::pcb::place::tracks::{self, Carried, Moving};
use reda_engine::pcb::{Copper, PlacementOp, placement_preview_including_locked};
use serde_json::{Value, json};

use crate::shell::Shell;

/// What goes along with the Footprint of a move (`Shift+Tab` steps through them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Along {
    /// Nothing: the Footprint alone.
    Footprint,
    /// Its relevant routing.
    Routing,
    /// The rest of what was picked up, and the copper between its Footprints.
    Selection,
}

impl Along {
    /// What a move of `objects` starts with: a Footprint picked up by itself takes its
    /// relevant routing, where it may.
    pub fn start(shell: &Shell, objects: &[Uuid]) -> Along {
        match routed(shell, objects) {
            Some(_) if objects.len() == 1 => Along::Routing,
            _ => Along::Selection,
        }
    }

    pub fn next(self) -> Along {
        match self {
            Along::Footprint => Along::Routing,
            Along::Routing => Along::Selection,
            Along::Selection => Along::Footprint,
        }
    }
}

/// The Footprint among `objects` that may take its relevant routing along: the only one,
/// with no more Pads than `pcb.place.move_routing_max_pads`, while
/// `pcb.place.move_with_routing` is on.
pub fn routed(shell: &Shell, objects: &[Uuid]) -> Option<Uuid> {
    let prefs = &shell.preferences().pcb.place;
    let pcb = shell.engine().project()?.pcb()?;
    let mut footprints = objects.iter().filter_map(|o| pcb.footprint(*o));
    let (one, None) = (footprints.next()?, footprints.next()) else {
        return None;
    };
    let pads = reda_engine::pcb::placed::placed_pads(pcb, one).len();
    (prefs.move_with_routing && pads <= prefs.move_routing_max_pads as usize).then_some(one.uuid)
}

/// A move: its objects, what is done to them in turn, and the Footprints it pushes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Moved<'a> {
    pub objects: &'a [Uuid],
    pub ops: &'a [PlacementOp],
    pub pushed: &'a [Pushed],
    pub along: Along,
    /// The router joins the Track ends the move detaches to their Pads again.
    pub reconnect: bool,
}

impl Moved<'_> {
    /// The Footprints that move, the pushed ones last.
    fn footprints(&self, pcb: &PcbDocument) -> Vec<Moving> {
        let own = (self.objects.iter())
            .filter(|o| pcb.footprint(**o).is_some())
            .map(|o| Moving {
                footprint: *o,
                ops: self.ops.to_vec(),
            });
        let pushed = self.pushed.iter().map(|p| Moving {
            footprint: p.footprint,
            ops: vec![PlacementOp::Translate(p.by)],
        });
        own.chain(pushed).collect()
    }

    /// The copper that goes along rigidly.
    pub fn carried(&self, project: &Project) -> Vec<Carried> {
        let Some((pcb, copper)) = project.pcb().zip(Copper::of(project)) else {
            return Vec::new();
        };
        let mut moving = self.footprints(pcb);
        let own = (self.objects.iter()).find(|o| pcb.footprint(**o).is_some());
        match (self.along, own) {
            (Along::Routing, Some(f)) => {
                tracks::with_routing(pcb, &copper, &moving, self.objects, *f)
            }
            (Along::Footprint, Some(f)) => {
                moving.retain(|m| m.footprint != *f);
                tracks::inside(pcb, &copper, &moving, self.objects)
            }
            _ => tracks::inside(pcb, &copper, &moving, self.objects),
        }
    }

    /// The objects the move puts elsewhere, there, but for the carried copper; `None`
    /// where the move is refused.
    pub fn placed(&self, pcb: &PcbDocument) -> Option<Vec<Object>> {
        // A locked object moves in the preview only when the move will ask first.
        let mut placed = placement_preview_including_locked(pcb, self.objects, self.ops).ok()?;
        for p in self.pushed {
            let by = [PlacementOp::Translate(p.by)];
            placed.extend(placement_preview_including_locked(pcb, &[p.footprint], &by).ok()?);
        }
        Some(placed)
    }

    /// The Commands that make the move: its own, a `pcb.move` for each Footprint it
    /// pushes, and those that write the Tracks and Vias that change with it.
    pub fn commands(&self, shell: &Shell) -> Vec<(String, Value)> {
        let own = self.ops.iter().map(|op| step(self.objects, *op));
        let pushes =
            (self.pushed.iter()).map(|p| step(&[p.footprint], PlacementOp::Translate(p.by)));
        let settled = self.settled(shell);
        let copper = settled.iter().flat_map(tracks::Settled::steps);
        own.chain(pushes)
            .chain(copper)
            .map(|s| {
                let id = s["id"].as_str().expect("a step id").to_owned();
                (id, s["params"].clone())
            })
            .collect()
    }

    fn settled(&self, shell: &Shell) -> Option<tracks::Settled> {
        let project = shell.engine().project()?;
        let pcb = project.pcb()?;
        let moving = self.footprints(pcb);
        if moving.is_empty() || self.ops.is_empty() {
            return None;
        }
        let footprints: Vec<Uuid> = moving.iter().map(|m| m.footprint).collect();
        let settings = shell.preferences().pcb.route.settings();
        tracks::settle(
            project,
            &*Copper::of(project)?,
            self.placed(pcb)?,
            &footprints,
            &self.carried(project),
            settings.smoothing,
            self.reconnect,
        )
    }
}

/// The Command (as a `batch` step) that does `op` to `objects`.
fn step(objects: &[Uuid], op: PlacementOp) -> Value {
    let point = |p: reda_engine::model::geom::Point| json!({"x": p.x, "y": p.y});
    match op {
        PlacementOp::Translate(by) => {
            json!({"id": "pcb.move", "params": {"objects": objects, "by": point(by)}})
        }
        PlacementOp::Rotate(center, angle) => json!({"id": "pcb.rotate", "params": {
            "objects": objects, "angle": angle.0, "center": point(center)
        }}),
        PlacementOp::Flip(x) => json!({"id": "pcb.flip", "params": {
            "objects": objects, "center": {"x": x, "y": 0}
        }}),
    }
}
