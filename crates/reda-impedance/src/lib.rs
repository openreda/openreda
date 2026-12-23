//! Track impedance.
//!
//! - [`solve`] is REDA's own 2D quasi-static boundary-element field solver, after Wei,
//!   Harrington, Mautz and Sarkar (1984): total charge on every conductor surface and
//!   every Dielectric boundary, pulse basis, point matching, the free-space Green's
//!   function, and the lower Reference Layer exact by image. The panel at each copper
//!   corner or strip edge carries the corner's own singularity, s^α, with α from the
//!   wedge's angle and its Dielectrics, in place of a pulse. Every structure is symmetric,
//!   so only half of it is solved, beside its mirror image. It covers surface and
//!   embedded microstrip, centred and offset stripline, edge-coupled pairs of each,
//!   coplanar single and differential with or without a plane, over any number of
//!   Dielectrics, under solder mask, for rectangular or trapezoidal copper with thickness
//!   and surface finish.
//! - It takes plain numbers in mm: a [`Structure`] says what lies below and above the
//!   Track, nearest sheet first. [`Material`] reads a Dielectric's Dk at the quoted
//!   frequency through the wideband Debye model, and [`Mask`] and [`Etch`] read the
//!   Stackup's entries.
//! - [`solve_dimension`] finds the width, gap or side gap that reaches a target
//!   impedance, by a bracketing root find on the forward solve.
//! - [`stackup`] turns a board's Stackup and a profile row into a [`Structure`],
//!   [`profile`] solves an Impedance Profile's rows, and [`readout`] is the Stackup
//!   editor's Z0 column, from the solver.
//! - [`formulas`] holds the v0.2 closed formulas. They are cross-checks on the solver and
//!   are not shown to the user.
//!
//! Written from the method's published description, never from other solver source.

mod cache;
pub mod formulas;
mod kernel;
mod material;
mod mesh;
pub mod profile;
pub mod readout;
mod solve;
pub mod stackup;
mod structure;
mod target;

pub use cache::{solve_cached, solve_dimension_cached};
pub use material::Material;
pub use mesh::Mesh;
pub use solve::{Solution, solve, solve_with};
pub use structure::{Etch, Invalid, Mask, SIDE_COPPER, Sheet, Side, Structure, Tracks, mm};
pub use target::{
    Dimension, FINEST, HEIGHTS, STOP, Solved, WIDEST_GAP, WIDEST_TRACK, solve_dimension,
    solve_dimension_within,
};
