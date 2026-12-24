//! A Library collection as a scan holds it: read-only, with its Parts listed and each
//! Part, Symbol and Footprint read when something asks for it. The engine implements it
//! over the file.

use std::fmt::Debug;
use std::ops::Deref;
use std::sync::Arc;

use reda_model::{Footprint, Symbol, Uuid};

use crate::listing::{Listing, Page};
use crate::scan::FamilyPart;

/// What a Library collection holds. Whatever can't be read isn't there, and
/// [`PackedLibrary::problems`] says why.
pub trait PackedLibrary: Debug + Send + Sync {
    /// Its Parts, as lists and searches need them. Read the first time it is asked for, but
    /// for the pages.
    fn listing(&self) -> &Listing;
    /// Page `i` of the listing.
    fn page(&self, i: usize) -> Option<Page>;
    /// Whether it holds a Part, Symbol or Footprint with this UUID.
    fn holds(&self, element: Uuid) -> bool;
    /// Those of `parts` that it holds as Parts.
    fn held(&self, parts: &[Uuid]) -> Vec<Uuid> {
        let own = parts.iter().filter(|id| self.part(**id).is_some());
        own.copied().collect()
    }
    /// The Part, with the Symbol and Footprints it was accepted with.
    fn part(&self, part: Uuid) -> Option<&FamilyPart>;
    fn symbol(&self, symbol: Uuid) -> Option<&Symbol>;
    fn footprint(&self, footprint: Uuid) -> Option<&Footprint>;
    /// What could not be read of it so far.
    fn problems(&self) -> Vec<String>;
}

/// A Library collection, shared by every scan that finds it. Two are the same when they
/// are one open file.
#[derive(Clone, Debug)]
pub struct Packed(pub Arc<dyn PackedLibrary>);

impl PartialEq for Packed {
    fn eq(&self, other: &Packed) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Packed {}

impl Deref for Packed {
    type Target = dyn PackedLibrary;

    fn deref(&self) -> &Self::Target {
        &*self.0
    }
}
