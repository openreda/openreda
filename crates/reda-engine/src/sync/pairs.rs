//! Differential Pairs: the schematic's pairs, found from Net names
//! ([`reda_schematic::diff_pairs`]), matched with the board's pairs by their two Nets.
//!
//! - A schematic pair whose two Nets a board pair of schematic origin already has is that
//!   pair: renaming or swapping its Nets is a `change_pair` row, which keeps its UUID and
//!   its pair-scoped rule records.
//! - Any other schematic pair is an `add_pair` row. It replaces the board-made pairs that
//!   hold one of its Nets, and the row says so. A board-made pair over exactly its two Nets
//!   becomes the schematic pair, keeping its UUID and records.
//! - A board pair of schematic origin that the schematic no longer defines (or excludes, or
//!   while detection is off) is a `remove_pair` row.
//! - Board-made pairs are otherwise left alone. One holding a name the schematic wants
//!   makes that row a Problem, as does a second schematic pair of one name.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::{DiffPair, PcbDocument, Uuid};

use super::nets::{NetPlan, Target};
use super::{Change, ChangeKind, NetRef, PairRef, Status, change_id};

/// The planned pair changes, with what applying them needs.
pub(crate) struct PairPlan {
    pub(crate) changes: Vec<Change>,
    /// Each `add_pair` row's Nets and the board pair it takes over, by change id.
    pub(crate) adds: BTreeMap<String, AddPlan>,
}

/// What an `add_pair` row makes.
pub(crate) struct AddPlan {
    pub(crate) positive: Target,
    pub(crate) negative: Target,
    /// The board-made pair over the same two Nets that becomes this pair, if any.
    pub(crate) reuse: Option<Uuid>,
}

/// A schematic pair whose two Nets reach the board.
struct Wanted {
    name: String,
    positive: (Target, NetRef),
    negative: (Target, NetRef),
}

/// A change to one pair, before ids are tied together.
enum Row {
    Add {
        wanted: Box<Wanted>,
        replaces: Vec<Uuid>,
        reuse: Option<Uuid>,
        /// The schematic pairs that hold one of its Nets and so must go first.
        after: Vec<Uuid>,
    },
    Change {
        pair: Uuid,
        from: String,
        to: String,
        swap: bool,
    },
    Remove {
        pair: Uuid,
        name: String,
    },
}

impl PairPlan {
    pub(crate) fn new(pcb: &PcbDocument, nets: &NetPlan) -> PairPlan {
        let wanted: Vec<Wanted> = (nets.pairs.iter())
            .filter_map(|p| {
                let (positive, positive_name) = nets.named(&p.positive_board)?.clone();
                let (negative, negative_name) = nets.named(&p.negative_board)?.clone();
                if positive == negative {
                    return None;
                }
                let reference = |target: &Target, name: String| NetRef {
                    net: match target {
                        Target::Existing(uuid) => Some(*uuid),
                        Target::New(_) => None,
                    },
                    name,
                };
                Some(Wanted {
                    name: p.name.clone(),
                    positive: (positive.clone(), reference(&positive, positive_name)),
                    negative: (negative.clone(), reference(&negative, negative_name)),
                })
            })
            .collect();

        let existing: Vec<&DiffPair> = pcb.diff_pairs().collect();
        let mut matched: BTreeSet<Uuid> = BTreeSet::new();
        let mut rows = Vec::new();
        for w in wanted {
            let both = match (&w.positive.0, &w.negative.0) {
                (Target::Existing(p), Target::Existing(n)) => Some((*p, *n)),
                _ => None,
            };
            let same =
                both.and_then(|(p, n)| (existing.iter()).find(|e| e.has_net(p) && e.has_net(n)));
            match same {
                Some(pair) if pair.from_schematic() => {
                    matched.insert(pair.uuid);
                    let swap = Some(pair.positive) != both.map(|b| b.0);
                    if pair.name != w.name || swap {
                        rows.push(Row::Change {
                            pair: pair.uuid,
                            from: pair.name.clone(),
                            to: w.name,
                            swap,
                        });
                    }
                }
                _ => {
                    // A pair may hold one of the Nets while the other is new.
                    let on_board = [&w.positive.0, &w.negative.0].map(|t| match t {
                        Target::Existing(net) => Some(*net),
                        Target::New(_) => None,
                    });
                    let holders: Vec<&DiffPair> = (existing.iter())
                        .filter(|e| on_board.iter().flatten().any(|net| e.has_net(*net)))
                        .copied()
                        .collect();
                    rows.push(Row::Add {
                        replaces: (holders.iter())
                            .filter(|e| !e.from_schematic())
                            .map(|e| e.uuid)
                            .collect(),
                        reuse: same.map(|e| e.uuid),
                        after: (holders.iter())
                            .filter(|e| e.from_schematic())
                            .map(|e| e.uuid)
                            .collect(),
                        wanted: Box::new(w),
                    });
                }
            }
        }
        for pair in existing.iter().filter(|e| e.from_schematic()) {
            if !matched.contains(&pair.uuid) {
                rows.push(Row::Remove {
                    pair: pair.uuid,
                    name: pair.name.clone(),
                });
            }
        }
        tie(rows, pcb, &existing)
    }
}

/// The rows' ids, what each requires and its status.
fn tie(rows: Vec<Row>, pcb: &PcbDocument, existing: &[&DiffPair]) -> PairPlan {
    let id = |row: &Row| match row {
        Row::Add { wanted, .. } => change_id(
            "add_pair",
            &[
                &target_key(&wanted.positive.0),
                &target_key(&wanted.negative.0),
            ],
        ),
        Row::Change { pair, .. } => change_id("change_pair", &[&pair.to_string()]),
        Row::Remove { pair, .. } => change_id("remove_pair", &[&pair.to_string()]),
    };
    // The row after which each existing pair's name is free, and each pair's own row.
    let mut frees: BTreeMap<Uuid, String> = BTreeMap::new();
    for row in &rows {
        match row {
            Row::Add { replaces, .. } => {
                for pair in replaces {
                    frees.insert(*pair, id(row));
                }
            }
            Row::Change { pair, from, to, .. } if from != to => {
                frees.insert(*pair, id(row));
            }
            Row::Change { .. } => {}
            Row::Remove { pair, .. } => {
                frees.insert(*pair, id(row));
            }
        }
    }
    let by_name: BTreeMap<&str, &DiffPair> =
        existing.iter().map(|e| (e.name.as_str(), *e)).collect();
    let mut wanted_names: BTreeSet<String> = BTreeSet::new();
    let mut plan = PairPlan {
        changes: Vec::new(),
        adds: BTreeMap::new(),
    };
    for row in rows {
        let own = id(&row);
        let mut requires: BTreeSet<String> = BTreeSet::new();
        let mut problem = None;
        // The name this row gives a pair, and the pairs it may take it from.
        let named: Option<(&str, Vec<Uuid>)> = match &row {
            Row::Add {
                wanted, replaces, ..
            } => Some((wanted.name.as_str(), replaces.clone())),
            Row::Change { pair, to, .. } => Some((to.as_str(), vec![*pair])),
            Row::Remove { .. } => None,
        };
        if let Some((name, own_pairs)) = named {
            if !wanted_names.insert(name.to_owned()) {
                problem = Some(format!(
                    "Another schematic pair is named {name}: rename one of their Nets."
                ));
            } else if let Some(holder) = by_name.get(name)
                && !own_pairs.contains(&holder.uuid)
            {
                match frees.get(&holder.uuid) {
                    Some(by) => {
                        requires.insert(by.clone());
                    }
                    None if holder.from_schematic() => {
                        problem = Some(format!(
                            "Another schematic pair is named {name}: rename one of their \
                             Nets."
                        ));
                    }
                    None => {
                        problem = Some(format!(
                            "Board pair {name} already has this name: rename it with \
                             pcb.diff_pair.set, or rename the Nets in the schematic, then \
                             Sync again."
                        ));
                    }
                }
            }
        }
        let mut message = None;
        let change = match row {
            Row::Add {
                wanted,
                replaces,
                reuse,
                after,
            } => {
                for target in [&wanted.positive.0, &wanted.negative.0] {
                    if let Target::New(add) = target {
                        requires.insert(add.clone());
                    }
                }
                for pair in after {
                    if let Some(by) = frees.get(&pair) {
                        requires.insert(by.clone());
                    }
                }
                let replaces: Vec<PairRef> = (replaces.iter())
                    .filter_map(|uuid| existing.iter().find(|e| e.uuid == *uuid))
                    .map(|e| PairRef {
                        pair: e.uuid,
                        name: e.name.clone(),
                    })
                    .collect();
                let notes: Vec<String> = (replaces.iter())
                    .map(|r| {
                        if Some(r.pair) == reuse {
                            return format!(
                                "Replaces board pair {}, which has the same two Nets; it \
                                 keeps its UUID and pair rules.",
                                r.name
                            );
                        }
                        match reda_pcb::diff_pair::scoped_records(pcb, r.pair).len() {
                            0 => format!(
                                "Replaces board pair {}, which has one of its Nets.",
                                r.name
                            ),
                            n => format!(
                                "Replaces board pair {}, which has one of its Nets, and removes \
                                 its {n} pair rule record(s).",
                                r.name
                            ),
                        }
                    })
                    .collect();
                if !notes.is_empty() {
                    message = Some(notes.join(" "));
                }
                plan.adds.insert(
                    own.clone(),
                    AddPlan {
                        positive: wanted.positive.0,
                        negative: wanted.negative.0,
                        reuse,
                    },
                );
                ChangeKind::AddPair {
                    name: wanted.name,
                    positive: wanted.positive.1,
                    negative: wanted.negative.1,
                    replaces,
                }
            }
            Row::Change {
                pair,
                from,
                to,
                swap,
            } => ChangeKind::ChangePair {
                pair,
                from,
                to,
                swap,
            },
            Row::Remove { pair, name } => ChangeKind::RemovePair { pair, name },
        };
        requires.remove(&own);
        let mut change = Change {
            id: own,
            requires: requires.into_iter().collect(),
            status: Status::Ok,
            message: None,
            change,
        };
        if let Some(message) = message {
            change.note(message);
        }
        if let Some(problem) = problem {
            change.problem(problem);
        }
        plan.changes.push(change);
    }
    plan
}

/// A Net target as one string, for change ids.
fn target_key(target: &Target) -> String {
    match target {
        Target::Existing(uuid) => uuid.to_string(),
        Target::New(add) => add.clone(),
    }
}
