//! Transactions: the only way design data changes.

use std::fmt;

use crate::{ChangeSet, Object, Project, Uuid};

/// Why a transaction step or commit was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TxError {
    /// No object has this UUID.
    NotFound(Uuid),
    /// An object with this UUID already exists.
    Conflict(Uuid),
    /// The object is not in the state a replayed change set expects, because something
    /// else changed it since. Undo and redo refuse such an entry.
    Stale(Uuid),
    /// A replayed change set would restore an object whose UUID now exists in another
    /// scope, such as a Unit moved to another sheet since: that scope's step has to be
    /// undone (or redone) first.
    Elsewhere { uuid: Uuid, scope: crate::Scope },
    /// The step or the resulting Project breaks a model invariant.
    Invalid(String),
}

impl fmt::Display for TxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TxError::NotFound(uuid) => write!(f, "no object has UUID {uuid}"),
            TxError::Conflict(uuid) => write!(f, "an object with UUID {uuid} already exists"),
            TxError::Stale(uuid) => write!(
                f,
                "object {uuid} has changed since, so this change can no longer be replayed"
            ),
            TxError::Elsewhere { uuid, scope } => write!(
                f,
                "object {uuid} now exists in {scope:?}, so this change cannot restore it"
            ),
            TxError::Invalid(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for TxError {}

/// An open transaction on a Project. Each step applies at once and is recorded in a
/// [`ChangeSet`]. [`Transaction::commit`] checks the invariants and hands the change set
/// back; dropping the transaction without committing rolls every step back.
pub struct Transaction<'p> {
    project: &'p mut Project,
    changes: ChangeSet,
    committed: bool,
}

impl Project {
    pub fn transaction(&mut self) -> Transaction<'_> {
        Transaction {
            project: self,
            changes: ChangeSet::default(),
            committed: false,
        }
    }
}

impl Transaction<'_> {
    /// The Project as the steps so far have left it.
    pub fn project(&self) -> &Project {
        self.project
    }

    /// The steps so far, as one change set: what a settle step reads to follow an edit.
    pub fn changes(&self) -> &ChangeSet {
        &self.changes
    }

    /// Adds a new object. Refused if its UUID is taken.
    pub fn insert(&mut self, object: Object) -> Result<(), TxError> {
        let uuid = object.uuid();
        if self.project.object(uuid).is_some() {
            return Err(TxError::Conflict(uuid));
        }
        if matches!(object.scope(), crate::Scope::Element(_)) {
            return Err(TxError::Invalid(
                "a Library element is opened, not inserted".into(),
            ));
        }
        self.project.check_home(&object)?;
        crate::text::check_object(&object).map_err(TxError::Invalid)?;
        self.set(uuid, None, Some(object));
        Ok(())
    }

    /// Replaces an existing object of the same kind.
    pub fn replace(&mut self, object: Object) -> Result<(), TxError> {
        let uuid = object.uuid();
        let before = self.project.object(uuid).ok_or(TxError::NotFound(uuid))?;
        if !before.same_kind(&object) {
            return Err(TxError::Invalid(format!(
                "object {uuid} cannot change its kind"
            )));
        }
        if before.scope() != object.scope() {
            return Err(TxError::Invalid(format!(
                "object {uuid} cannot move to another Document"
            )));
        }
        crate::text::check_object(&object).map_err(TxError::Invalid)?;
        self.set(uuid, Some(before), Some(object));
        Ok(())
    }

    /// Removes an object and returns it.
    pub fn remove(&mut self, uuid: Uuid) -> Result<Object, TxError> {
        if uuid == self.project.uuid() {
            return Err(TxError::Invalid(
                "the Project itself cannot be removed".into(),
            ));
        }
        let before = self.project.object(uuid).ok_or(TxError::NotFound(uuid))?;
        if matches!(before.scope(), crate::Scope::Element(_)) {
            return Err(TxError::Invalid(
                "a Library element is closed, not removed".into(),
            ));
        }
        if matches!(before, Object::Document(_)) && !self.project.body_is_empty(uuid) {
            return Err(TxError::Invalid(format!(
                "Document {uuid} still holds objects; remove them first"
            )));
        }
        self.set(uuid, Some(before.clone()), None);
        Ok(before)
    }

    /// Replays a change set, such as an undo entry inverted: every object must be in its
    /// `before` state, or the step is refused as [`TxError::Stale`] and nothing changes.
    /// Restoring an object whose UUID now exists in another scope is refused first, as
    /// [`TxError::Elsewhere`] naming that scope.
    pub fn apply(&mut self, changes: &crate::ChangeSet) -> Result<(), TxError> {
        let ordered = changes.in_apply_order();
        for (uuid, change) in &ordered {
            if change.before.is_some() || change.after.is_none() {
                continue;
            }
            if let Some(now) = self.project.object(**uuid)
                && now.scope() != change.scope
            {
                return Err(TxError::Elsewhere {
                    uuid: **uuid,
                    scope: now.scope(),
                });
            }
        }
        if let Some((uuid, _)) = ordered
            .iter()
            .find(|(uuid, c)| self.project.object(**uuid) != c.before)
        {
            return Err(TxError::Stale(**uuid));
        }
        for (uuid, change) in ordered {
            if let Some(after) = &change.after {
                self.project.check_home(after)?;
                crate::text::check_object(after).map_err(TxError::Invalid)?;
            }
            self.set(*uuid, change.before.clone(), change.after.clone());
        }
        Ok(())
    }

    /// Checks the Project's invariants and keeps the changes. On failure everything is
    /// rolled back.
    pub fn commit(mut self) -> Result<ChangeSet, TxError> {
        self.project
            .check_changes(&self.changes)
            .map_err(TxError::Invalid)?;
        self.committed = true;
        Ok(std::mem::take(&mut self.changes))
    }

    /// Reverts every step. Same as dropping the transaction.
    pub fn rollback(self) {}

    fn set(&mut self, uuid: Uuid, before: Option<Object>, after: Option<Object>) {
        self.project.put(uuid, before.as_ref(), after.clone());
        self.changes.record(uuid, before, after);
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let undo = std::mem::take(&mut self.changes).inverted();
            self.project.apply(&undo);
        }
    }
}
