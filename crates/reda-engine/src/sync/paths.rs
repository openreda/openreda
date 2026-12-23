//! The Notes Sync gives the rows that break a Signal Path:
//! a removed Component that holds an end
//! Pad or a hop, a Footprint change that loses such a Pad number, and Pad Net changes or Net merges
//! that leave a hop's two Pads on one Net. Sync never removes a path; the Note says it is kept.
//!
//! The rows are judged as if every row applied, and a path already broken is not noted.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::{PathEnd, PcbDocument, Uuid};
use reda_pcb::signal_path::{is_broken, pad_net};

use super::components::Components;
use super::{Change, ChangeKind};

/// A Net a Pad is on after the Sync: an existing one, or one the Sync adds, by name.
#[derive(Clone, Debug, PartialEq, Eq)]
enum After {
    Existing(Uuid),
    New(String),
}

/// What the rows do to Pads, with the index of the row that does it.
#[derive(Default)]
struct Rows {
    removed: BTreeMap<Uuid, usize>,
    /// A changed Footprint: its row and the Pad numbers the new Footprint has.
    swapped: BTreeMap<Uuid, (usize, BTreeSet<String>)>,
    /// A Pad moved to another Net (or none), by instance and Pad number.
    pads: BTreeMap<(Uuid, String), (usize, Option<After>)>,
    /// A Net merged into another one, whose Pads go with it unless moved on their own.
    merged: BTreeMap<Uuid, (usize, Uuid)>,
}

impl Rows {
    fn gather(components: &Components, changes: &[Change]) -> Rows {
        let mut rows = Rows::default();
        for (i, change) in changes.iter().enumerate() {
            if change.is_problem() {
                continue;
            }
            match &change.change {
                ChangeKind::RemoveComponent { instance, .. } => {
                    rows.removed.insert(*instance, i);
                }
                ChangeKind::ChangeFootprint {
                    component,
                    instance,
                    ..
                } => {
                    let numbers = components.get(component).map_or_else(BTreeSet::new, |c| {
                        c.copy
                            .footprint
                            .pads
                            .iter()
                            .map(|p| p.number.clone())
                            .collect()
                    });
                    rows.swapped.insert(*instance, (i, numbers));
                }
                ChangeKind::PadNet {
                    instance: Some(instance),
                    number,
                    to,
                    ..
                } => {
                    let after = to.as_ref().map(|to| match to.net {
                        Some(net) => After::Existing(net),
                        None => After::New(to.name.clone()),
                    });
                    rows.pads.insert((*instance, number.clone()), (i, after));
                }
                ChangeKind::RemoveNet {
                    net,
                    merge_into: Some(into),
                    ..
                } => {
                    rows.merged.insert(*net, (i, *into));
                }
                _ => {}
            }
        }
        rows
    }

    /// The Net Pad `number` of `instance` is on after the Sync: `None` when it is gone.
    fn pad(&self, pcb: &PcbDocument, instance: Uuid, number: &str) -> Option<Option<After>> {
        if self.removed.contains_key(&instance) {
            return None;
        }
        let key = (instance, number.to_owned());
        if let Some((_, numbers)) = self.swapped.get(&instance) {
            if !numbers.contains(number) {
                return None;
            }
            if !self.pads.contains_key(&key) {
                return Some(
                    pad_net(pcb, instance, number)
                        .flatten()
                        .map(After::Existing),
                );
            }
        }
        if let Some((_, after)) = self.pads.get(&key) {
            return Some(after.clone());
        }
        pad_net(pcb, instance, number).map(|net| net.map(|n| After::Existing(self.merged_into(n))))
    }

    /// Where Net `net`'s Pads go: the Net it merges into, or itself.
    fn merged_into(&self, net: Uuid) -> Uuid {
        self.merged.get(&net).map_or(net, |(_, into)| *into)
    }

    /// The rows that move Pad `number` of `instance`: its own Pad Net row, or the merge of
    /// its Net.
    fn movers(&self, pcb: &PcbDocument, instance: Uuid, number: &str) -> Option<usize> {
        if let Some((i, _)) = self.pads.get(&(instance, number.to_owned())) {
            return Some(*i);
        }
        let net = pad_net(pcb, instance, number).flatten()?;
        self.merged.get(&net).map(|(i, _)| *i)
    }

    /// The row that takes Pad `number` of `instance` away.
    fn taker(&self, instance: Uuid) -> Option<usize> {
        self.removed
            .get(&instance)
            .or_else(|| self.swapped.get(&instance).map(|(i, _)| i))
            .copied()
    }
}

/// Notes every row that breaks a path that holds now.
pub(super) fn add(pcb: &PcbDocument, components: &Components, changes: &mut [Change]) {
    if pcb.signal_paths().next().is_none() {
        return;
    }
    let rows = Rows::gather(components, changes);
    let mut breaks: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
    for path in pcb.signal_paths().filter(|p| !is_broken(pcb, p)) {
        let mut culprits: BTreeSet<usize> = BTreeSet::new();
        for end in [&path.start, &path.end] {
            if let PathEnd::Pad(p) = end
                && rows.pad(pcb, p.component, &p.pad).is_none()
            {
                culprits.extend(rows.taker(p.component));
            }
        }
        for hop in &path.hops {
            let from = rows.pad(pcb, hop.component, &hop.from);
            let to = rows.pad(pcb, hop.component, &hop.to);
            match (from, to) {
                (Some(a), Some(b)) if a == b => {
                    let moved: Vec<usize> = [&hop.from, &hop.to]
                        .into_iter()
                        .filter_map(|n| rows.movers(pcb, hop.component, n))
                        .collect();
                    if moved.is_empty() {
                        culprits.extend(rows.taker(hop.component));
                    }
                    culprits.extend(moved);
                }
                (Some(_), Some(_)) => {}
                _ => culprits.extend(rows.taker(hop.component)),
            }
        }
        for row in culprits {
            breaks.entry(row).or_default().push(path.name.as_str());
        }
    }
    for (row, mut names) in breaks {
        names.sort_unstable();
        changes[row].note(note(&names));
    }
}

/// The Note for a row that breaks the paths `names`.
fn note(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    match &quoted[..] {
        [one] => format!(
            "It breaks Signal Path {one}: the path is kept, to be repaired with new ends or \
             hops."
        ),
        [rest @ .., last] => format!(
            "It breaks Signal Paths {} and {last}: the paths are kept, to be repaired with \
             new ends or hops.",
            rest.join(", ")
        ),
        [] => String::new(),
    }
}
