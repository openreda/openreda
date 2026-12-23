//! Matched Groups as edits change the board:
//! a removed Net, pair or path leaves its groups, a removed target leaves its group
//! matched against the longest member, and the `length` records scoped to a removed
//! group, pair or path go with it.

use std::collections::BTreeSet;

use reda_command::CommandError;
use reda_model::{InDocument, MatchedGroup, Object, Transaction, Uuid};

/// After an edit: takes every member the edit removed out of its groups (clearing a
/// target that went), and removes the rule records scoped to a group, pair or path the
/// edit removed. A group left empty is kept.
pub fn settle(tx: &mut Transaction<'_>) -> Result<(), CommandError> {
    let Some(pcb) = tx.project().pcb() else {
        return Ok(());
    };
    let removed: BTreeSet<Uuid> = tx
        .changes()
        .iter()
        .filter(|(_, change)| {
            change.after.is_none()
                && matches!(
                    change.before,
                    Some(
                        Object::Net(_)
                            | Object::DiffPair(_)
                            | Object::SignalPath(_)
                            | Object::MatchedGroup(_)
                    )
                )
        })
        .map(|(uuid, _)| *uuid)
        .collect();
    if removed.is_empty() {
        return Ok(());
    }
    let document = pcb.uuid;
    let groups: Vec<MatchedGroup> = pcb
        .matched_groups()
        .filter_map(|group| without(group, &removed))
        .collect();
    let records: Vec<Uuid> = pcb
        .rules()
        .filter(|r| {
            [
                r.scope.matched_group,
                r.scope.signal_path,
                r.scope.diff_pair,
            ]
            .into_iter()
            .flatten()
            .any(|owner| removed.contains(&owner))
        })
        .map(|r| r.uuid)
        .collect();
    for group in groups {
        tx.replace(Object::MatchedGroup(InDocument::new(document, group)))?;
    }
    for record in records {
        tx.remove(record)?;
    }
    Ok(())
}

/// `group` without the members in `removed`, or `None` when it has none of them.
pub fn without(group: &MatchedGroup, removed: &BTreeSet<Uuid>) -> Option<MatchedGroup> {
    if !group.members.iter().any(|m| removed.contains(&m.id)) {
        return None;
    }
    let mut next = group.clone();
    next.members.retain(|m| !removed.contains(&m.id));
    if next.target.is_some_and(|t| removed.contains(&t.id)) {
        next.target = None;
    }
    Some(next)
}
