//! Data computed from a Document and kept beside it until the Document changes, such as
//! a board's copper index. Crates above the model store their own types here, keyed by
//! type and Document; any change to a Document (through a transaction, undo or redo)
//! forgets what was computed from it.
//!
//! Data stored as *carried* ([`Derived::carried`]) is not forgotten: a change to its
//! Document sets it aside with the changes made since, and the next ask brings it up to
//! date from them instead of computing it again. A whole-board index then costs one
//! build when the board opens, and each commit after costs only what it touched.

use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::{ChangeSet, Object, Uuid};

type Slot = Arc<dyn Any + Send + Sync>;
type Key = (Uuid, TypeId);

/// What changed in a Document since carried data was last brought up to date.
#[derive(Clone, Debug, Default)]
pub struct Since {
    /// Every object of the Document that changed, from its state then to its state now.
    pub changes: ChangeSet,
    /// Whether the Document's Zone fills were set since.
    pub zone_fills: bool,
}

/// How many changed objects carried data waits with. Past this, catching up costs about
/// as much as computing it again, so it is forgotten instead.
pub const CARRY_LIMIT: usize = 20_000;

/// Up-to-date data, and whether it is carried across changes.
struct Kept {
    value: Slot,
    carried: bool,
}

#[derive(Default)]
struct Cache {
    fresh: BTreeMap<Key, Kept>,
    /// Carried data whose Document changed since, waiting to be brought up to date.
    stale: BTreeMap<Key, (Slot, Since)>,
}

/// The cache. It is not part of the Project's data: cloning a Project starts it empty and
/// comparing Projects ignores it.
#[derive(Default)]
pub(crate) struct Derived(Mutex<Cache>);

impl Derived {
    /// The `T` computed for `document`, computing it with `build` when there is none.
    pub(crate) fn get_or<T: Any + Send + Sync>(
        &self,
        document: Uuid,
        build: impl FnOnce() -> T,
    ) -> Arc<T> {
        let key = (document, TypeId::of::<T>());
        if let Some(found) = self.fresh::<T>(key) {
            return found;
        }
        // Built without the lock held, so `build` may read other derived data.
        let built = Arc::new(build());
        self.keep(key, built.clone(), false);
        built
    }

    /// The `T` computed for `document`, carried across changes: when the Document changed
    /// since it was last asked for, `refresh` brings the old value up to date from what
    /// changed; when there is none, `build` computes it.
    pub(crate) fn carried<T: Any + Send + Sync>(
        &self,
        document: Uuid,
        build: impl FnOnce() -> T,
        refresh: impl FnOnce(Arc<T>, &Since) -> T,
    ) -> Arc<T> {
        let key = (document, TypeId::of::<T>());
        if let Some(found) = self.fresh::<T>(key) {
            return found;
        }
        let stale = self.lock().stale.remove(&key);
        let value = match stale.and_then(|(old, since)| Some((old.downcast::<T>().ok()?, since))) {
            Some((old, since)) => refresh(old, &since),
            None => build(),
        };
        let value = Arc::new(value);
        self.keep(key, value.clone(), true);
        value
    }

    /// Object `uuid` of `document` went from `before` to `after`: forgets what was
    /// computed from the Document, and sets carried data aside with the change.
    pub(crate) fn changed(
        &mut self,
        document: Uuid,
        uuid: Uuid,
        before: Option<&Object>,
        after: Option<&Object>,
    ) {
        self.set_aside(document, |since| {
            since.changes.record(uuid, before.cloned(), after.cloned());
        });
    }

    /// `document`'s Zone fills were set: as [`Derived::changed`].
    pub(crate) fn fills_set(&mut self, document: Uuid) {
        self.set_aside(document, |since| since.zone_fills = true);
    }

    /// Forgets everything, carried data too.
    pub(crate) fn clear(&mut self) {
        *self.cache() = Cache::default();
    }

    fn set_aside(&mut self, document: Uuid, mut note: impl FnMut(&mut Since)) {
        let cache = self.cache();
        let ours: Vec<Key> = (cache.fresh.keys())
            .filter(|(d, _)| *d == document)
            .copied()
            .collect();
        for key in ours {
            let kept = cache.fresh.remove(&key).expect("a kept key");
            if kept.carried {
                cache.stale.insert(key, (kept.value, Since::default()));
            }
        }
        cache.stale.retain(|(d, _), (_, since)| {
            if *d == document {
                note(since);
            }
            since.changes.len() <= CARRY_LIMIT
        });
    }

    fn fresh<T: Any + Send + Sync>(&self, key: Key) -> Option<Arc<T>> {
        let found = self.lock().fresh.get(&key).map(|k| k.value.clone())?;
        found.downcast::<T>().ok()
    }

    fn keep(&self, key: Key, value: Slot, carried: bool) {
        self.lock().fresh.insert(key, Kept { value, carried });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn cache(&mut self) -> &mut Cache {
        self.0.get_mut().unwrap_or_else(|e| e.into_inner())
    }
}

impl Clone for Derived {
    fn clone(&self) -> Derived {
        Derived::default()
    }
}

impl PartialEq for Derived {
    fn eq(&self, _: &Derived) -> bool {
        true
    }
}

impl Eq for Derived {}

impl std::fmt::Debug for Derived {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Derived")
    }
}
