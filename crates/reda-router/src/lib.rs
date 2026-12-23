//! The interactive router's core, on bare geometry.
//!
//! It knows nothing of `PcbDocument`: it sees the board only through the [`Board`] trait,
//! which answers what is near a box on a Layer, whether an item is fixed or movable, and
//! what clearance applies between two items. `reda-pcb::route` implements that trait over
//! the Copper index and the overlay.
//!
//! Written from the prose notes of the push-and-shove research, never from GPL
//! router source.
//!
//! - [`hull`] makes the hull round each item shape. It is the only place that knows the
//!   horizontal, vertical and 45° limit: every hull is an octagon with edges in those eight
//!   directions, so a line walked round hulls runs in them too.
//! - [`walk`](mod@walk) walks a polyline round a set of convex hulls. It has no angle rule.
//! - [`walkaround`] walks a [`Line`] round everything near it on the board, on the
//!   shorter side of each obstacle.
//! - [`shove`](mod@shove) moves the movable lines in the head's way aside, each walked
//!   round the hulls of what pushed it, in a chain that ends at fixed copper.
//! - [`smooth`](mod@smooth) shortens a line and takes out its needless corners and
//!   micro-segments: the last pass of every move.
//! - Work is counted in steps against a [`Budget`], never in time, so every machine gives
//!   the same answer.

pub mod board;
pub mod budget;
pub mod collide;
pub mod hull;
pub mod shove;
pub mod smooth;
pub mod types;
pub mod walk;
pub mod walkaround;

pub use shove::{ShoveError, Shoved, shove, shove_in, shove_preferring, shove_preferring_in};

pub use smooth::{Angles, Entry, Smoothing, smooth};

pub use board::{Board, Item, ItemShape, Joint};
pub use budget::{Budget, OutOfSteps};
pub use hull::{Directions, Hull, SLACK};
pub use types::{
    End, Head, ItemId, Join, JointId, Layer, LayerSpan, Line, NetId, Path, Piece, Via,
};
pub use walk::{Side, Turn, Walk, WalkFail, walk};
pub use walkaround::{WalkError, walk_around, walk_around_in};
