//! The last package that passed its checks, kept while a later one doesn't.

use std::sync::Arc;

use crate::check::Reading;
use crate::issue::Issue;
use crate::package::Package;

/// The last valid snapshot of one Model, and what the last reading found.
#[derive(Clone, Debug, Default)]
pub struct Latest {
    package: Option<Arc<Package>>,
    issues: Vec<Issue>,
    stale: bool,
}

impl Latest {
    /// Takes a new reading. A refused one changes only [`Latest::issues`]: the package
    /// stays the last valid one, whole. Returns whether the reading was taken.
    pub fn offer(&mut self, reading: Reading) -> bool {
        self.issues = reading.issues;
        let taken = reading.package.is_some();
        match reading.package {
            Some(package) => self.package = Some(Arc::new(package)),
            None => self.stale = self.package.is_some(),
        }
        if taken {
            self.stale = false;
        }
        taken
    }

    /// The last valid package; `None` before the first.
    pub fn package(&self) -> Option<&Arc<Package>> {
        self.package.as_ref()
    }

    /// What the last reading found, whether or not it was taken.
    pub fn issues(&self) -> &[Issue] {
        &self.issues
    }

    /// Whether the package is an earlier one than the last reading.
    pub fn is_stale(&self) -> bool {
        self.stale
    }
}
