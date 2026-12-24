//! Part drafts: a proposed
//! definition is kept apart from the Library until a person accepts it. An agent and a
//! person edit the same draft through the same Commands, and every check is the one
//! `library.resolve` makes.

pub(crate) mod accept;
pub mod completeness;
pub mod definition;
pub mod family;
pub(crate) mod folder;
pub mod generator;
pub mod patch;
pub mod review;
pub mod store;
pub(crate) mod validate;
