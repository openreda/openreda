//! GUI state that view Commands change, kept in the session so that every way of running a
//! Command (menus, keys, scripts, a bridged CLI or MCP client) reaches it.

use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::fmt;

/// The front end's view state, one value per type. The engine knows nothing of what is in
/// it: the app installs its own types (such as its docking Layout) and the view Commands it
/// registers read them back with [`crate::Context::view`]. Headless sessions keep it empty.
#[derive(Default)]
pub struct ViewState {
    values: BTreeMap<TypeId, Box<dyn Any + Send>>,
}

impl ViewState {
    /// Installs `value`, replacing any earlier value of its type.
    pub fn set<T: Any + Send>(&mut self, value: T) {
        self.values.insert(TypeId::of::<T>(), Box::new(value));
    }

    pub fn get<T: Any + Send>(&self) -> Option<&T> {
        self.values.get(&TypeId::of::<T>())?.downcast_ref()
    }

    pub fn get_mut<T: Any + Send>(&mut self) -> Option<&mut T> {
        self.values.get_mut(&TypeId::of::<T>())?.downcast_mut()
    }
}

impl fmt::Debug for ViewState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ViewState({} values)", self.values.len())
    }
}

/// How a file Command reads what the front end has selected, such as `pcb.export_step
/// {selection_only}`: the app installs one that reads its own selection's objects. A
/// session without one (an engine with no app) has nothing selected.
#[derive(Clone, Copy)]
pub struct SelectionReader(pub fn(&ViewState) -> Vec<reda_model::Uuid>);

impl ViewState {
    /// The UUIDs of the objects the front end has selected, through its
    /// [`SelectionReader`]; none without one.
    pub fn selected(&self) -> Vec<reda_model::Uuid> {
        self.get::<SelectionReader>()
            .map_or_else(Vec::new, |read| (read.0)(self))
    }
}
