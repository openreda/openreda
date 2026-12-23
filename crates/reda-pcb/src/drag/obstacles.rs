//! What a drag does at copper of other Nets in its way: the routing obstacle mode as a
//! drag reads it.
//!
//! - `stop` (and `walkaround`, which acts as `stop`) ends the drag at the last clear
//!   position ([`super::last_clear`]).
//! - `push` (and `hug_push`, `auto` and `auto_multilayer`, which act as `push`) moves the
//!   other-Net lines in the way aside ([`crate::route::push_drag`]). Where that finds no
//!   legal result, a Command stops as `stop` would; the Tool keeps its last good position
//!   instead.
//! - `ignore` and `highlight` let the drag through, for DRC to report.

use reda_model::geom::Point;
use reda_model::{PcbDocument, Uuid};

use super::Plan;
use crate::copper::Copper;
use crate::route::{FellBack, ObstacleMode, Pushed, SmoothingOptions, push_drag};

/// How a drag meets copper in its way: the obstacle mode, the smoothing of what it pushes
/// and the Pad entry stability.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Obstacles {
    /// `pcb.route.obstacle_mode`, as given: [`Obstacles::mode`] says how a drag reads it.
    pub obstacle_mode: ObstacleMode,
    pub smoothing: SmoothingOptions,
}

impl Obstacles {
    /// The mode the drag works in: `stop`, `push`, `ignore` or `highlight`.
    pub fn mode(&self) -> ObstacleMode {
        self.obstacle_mode.in_drag()
    }
}

/// What the pointer holds in a drag: smoothing the dragged copper in `push` leaves it
/// where the pointer put it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// A Track segment (a slide, or the first half of a break): both its ends.
    Track(Uuid),
    /// A point on the board (a Track end or corner, a Via, a Free Pad), where it was.
    Point(Point),
}

impl Held {
    /// The held points once `plan` has moved them.
    pub fn points(self, plan: &Plan) -> Vec<Point> {
        match self {
            Held::Track(uuid) => (plan.modified.iter().chain(&plan.created))
                .find(|t| t.uuid == uuid)
                .map(|t| {
                    let (a, b) = t.geometry.ends();
                    vec![a, b]
                })
                .or_else(|| {
                    let mut gone = plan.collapsed.iter();
                    gone.find(|(t, _)| *t == uuid).map(|(_, at)| vec![*at])
                })
                .unwrap_or_default(),
            Held::Point(at) => vec![at + plan.by],
        }
    }
}

/// A drag as its obstacle mode leaves it.
#[derive(Clone, Debug, PartialEq)]
pub struct Dragged {
    pub plan: Plan,
    /// The neighbours it pushed, each in its new shape.
    pub pushed: Vec<Pushed>,
    /// Set when `push` found no legal result and the drag stopped as `stop` would.
    pub fell_back: Option<FellBack>,
    /// The push's work, in steps.
    pub steps: u64,
}

/// The drag `plan_for` makes of the offset `want`, in `obstacles`' mode: stopped short,
/// pushing (and smoothed, `held` staying put), or let through. `previous` is the last
/// result of the same drag (the hint that keeps a pushed line on its side). Fails where
/// `plan_for` refuses the offset it lands on.
pub fn in_mode(
    pcb: &PcbDocument,
    copper: &Copper,
    want: Point,
    obstacles: Obstacles,
    held: Held,
    previous: &[Pushed],
    plan_for: impl Fn(Point) -> Result<Plan, String>,
) -> Result<Dragged, String> {
    let stopped = |fell_back| -> Result<Dragged, String> {
        let by = super::last_clear(pcb, copper, want, |b| plan_for(b).ok());
        Ok(Dragged {
            plan: plan_for(by)?,
            pushed: Vec::new(),
            fell_back,
            steps: 0,
        })
    };
    match obstacles.mode() {
        ObstacleMode::Stop => stopped(None),
        ObstacleMode::Push => {
            let plan = plan_for(want)?;
            let held = held.points(&plan);
            let push = push_drag(copper, pcb, &plan, &held, obstacles.smoothing, previous);
            match push.pushed {
                Ok(pushed) => Ok(Dragged {
                    plan: push.plan,
                    pushed,
                    fell_back: None,
                    steps: push.steps,
                }),
                Err(reason) => {
                    let mut out = stopped(Some(FellBack {
                        to: ObstacleMode::Stop,
                        reason,
                    }))?;
                    out.steps = push.steps;
                    Ok(out)
                }
            }
        }
        _ => Ok(Dragged {
            plan: plan_for(want)?,
            pushed: Vec::new(),
            fell_back: None,
            steps: 0,
        }),
    }
}
