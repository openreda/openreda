//! Library collections, a `.redacollection`:
//! which Parts of some editable Libraries go into one ([`select`]), pinned in a lock
//! ([`lock`]), built into a file ([`build`]) and read back ([`read`]). [`container`] is the
//! only place that knows the bytes.
//!
//! Everything comes from what `library.resolve` accepted. Nothing here runs a generator,
//! uses the network, or takes the clock, a path or the number of threads into a result.

mod build;
mod container;
mod content;
mod definition;
mod lock;
mod own;
mod packed;
mod read;
mod select;

pub use build::build;
pub use definition::{Definition, Filter, LibraryPin, Publisher};
pub use lock::{Encoder, Generator, Lock, LockedPart, Tools, locked, read_lock, write_lock};
pub(crate) use own::{install, own_file, remove};
pub(crate) use packed::{opened, opened_at};
pub use read::{Report, Share, verify};
pub use select::{Input, Selection, inputs, select};

/// The extension of a Library collection, without the dot.
pub const COLLECTION_EXTENSION: &str = "redacollection";

/// The format of a collection's file.
pub const CONTAINER_FORMAT: u32 = 1;

/// How hard the encoder tries: the most it can. At this level it takes the same steps on
/// every processor.
const LEVEL: u32 = 9;

/// The encoder a build uses. Another one gives other bytes, so the lock names it.
fn encoder() -> Encoder {
    Encoder {
        codec: "deflate".into(),
        build: "zlib-rs 0.6".into(),
        level: LEVEL,
    }
}
