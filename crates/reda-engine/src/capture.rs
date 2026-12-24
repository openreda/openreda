//! Inspection views: pictures of a
//! Model, a Part, a Footprint or a board for whoever checks it, from named or exact cameras.
//!
//! - [`subject`]: what is drawn, as it is at one revision, and what a view may look for on it.
//! - [`view`]: where a view looks from.
//! - [`store`]: the renders kept, each under a handle that names its very content.
//!
//! The drawing itself is [`crate::board_image`]'s, so a view here looks as the same thing
//! does in the 3D view and in a Board Image.

pub mod store;
pub mod subject;
pub mod view;
