//! The routing settings every Tool shares ([`RouteSettings`]), and what each router reads of
//! them.
//!
//! The Track, Differential Pair and Multi-Track Tools and every copper drag read the same
//! `pcb.route.*` Preferences. They are read once, into one value, and each router's own
//! settings are made from it here, so a Tool can't leave one out: a setting added to
//! [`RouteSettings`] doesn't compile until every conversion below takes or names it.

use reda_model::Uuid;
use reda_model::geom::{Nm, Point};

use super::bundle::BundleSettings;
use super::pair::PairSettings;
use super::{
    CornerMode, LoopOptions, ObstacleMode, Posture, Request, SmoothingOptions, ViaStagger,
};
use crate::drag::Obstacles;

/// The `pcb.route.*` Preferences the routers read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RouteSettings {
    /// `obstacle_mode`.
    pub mode: ObstacleMode,
    /// `arc_radius`.
    pub arc_radius: Nm,
    /// `auto_terminate`.
    pub auto_terminate: bool,
    /// `loop_removal`, `remove_antennas` and `remove_loops_through_vias`.
    pub loops: LoopOptions,
    /// `auto_shrink`.
    pub auto_shrink: bool,
    /// `smoothing`, `smoothing_neighbours`, `pad_entry_stability`, `push_vias` and the
    /// Hugging Style settings.
    pub smoothing: SmoothingOptions,
    /// `via_stagger`. A pair and a Bundle take it with each Layer change.
    pub via_stagger: ViaStagger,
    /// `pair_split`, for a pair alone.
    pub pair_split: bool,
}

/// How a Tool turns corners and looks ahead: its own state, not a Preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Steering {
    pub corner: CornerMode,
    pub posture: Posture,
    pub lookahead: bool,
}

impl RouteSettings {
    /// The Track Tool's request from `start` towards `cursor`, with every setting in place;
    /// the route's own state is left for the caller.
    pub fn request(
        &self,
        steering: Steering,
        (start, cursor): (Point, Point),
        layer: Uuid,
        width: Nm,
        net: Option<Uuid>,
    ) -> Request {
        let RouteSettings {
            mode,
            arc_radius,
            auto_terminate,
            loops,
            auto_shrink,
            smoothing,
            via_stagger,
            pair_split: _,
        } = *self;
        let Steering {
            corner,
            posture,
            lookahead,
        } = steering;
        Request {
            mode,
            corner,
            arc_radius,
            posture,
            lookahead,
            auto_terminate,
            loops,
            auto_shrink,
            via_stagger,
            smoothing,
            ..Request::new(start, cursor, layer, width, net)
        }
    }

    /// The Differential Pair Tool's settings.
    pub fn pair(&self, steering: Steering) -> PairSettings {
        let RouteSettings {
            mode,
            arc_radius,
            auto_terminate,
            loops,
            auto_shrink,
            smoothing,
            via_stagger: _,
            pair_split,
        } = *self;
        let Steering {
            corner,
            posture,
            lookahead,
        } = steering;
        PairSettings {
            mode,
            corner,
            arc_radius,
            posture,
            lookahead,
            auto_terminate,
            loops,
            smoothing,
            split: pair_split,
            auto_shrink,
        }
    }

    /// The Multi-Track Tool's settings.
    pub fn bundle(&self, steering: Steering) -> BundleSettings {
        let RouteSettings {
            mode,
            arc_radius,
            auto_terminate,
            loops,
            auto_shrink,
            smoothing,
            via_stagger: _,
            pair_split: _,
        } = *self;
        let Steering {
            corner,
            posture,
            lookahead,
        } = steering;
        BundleSettings {
            mode,
            corner,
            arc_radius,
            posture,
            lookahead,
            auto_terminate,
            loops,
            smoothing,
            auto_shrink,
        }
    }

    /// What a copper drag reads: the obstacle mode and the smoothing.
    pub fn drag(&self) -> Obstacles {
        Obstacles {
            obstacle_mode: self.mode,
            smoothing: self.smoothing,
        }
    }
}
