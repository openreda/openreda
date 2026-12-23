//! The Notes Sync gives the rows that take a member out of a Matched Group:
//! a removed or merged Net, the
//! pair that goes with it, a removed schematic pair, and a board pair a new pair replaces.
//! Sync never makes or removes a group; a group left empty is kept, and one that loses its
//! target falls back to its longest member.

use reda_model::{Member, MemberKind, PcbDocument};

use super::pairs::PairPlan;
use super::{Change, ChangeKind};

/// Notes each row that takes a member out of a group.
pub(super) fn add(pcb: &PcbDocument, pairs: &PairPlan, changes: &mut [Change]) {
    if pcb.matched_groups().next().is_none() {
        return;
    }
    for change in changes.iter_mut() {
        if change.is_problem() {
            continue;
        }
        let pair = |id| Member {
            kind: MemberKind::DiffPair,
            id,
        };
        let gone: Vec<Member> = match &change.change {
            ChangeKind::RemoveNet { net, .. } => [Member {
                kind: MemberKind::Net,
                id: *net,
            }]
            .into_iter()
            .chain(pcb.diff_pair_of_net(*net).map(|p| pair(p.uuid)))
            .collect(),
            ChangeKind::RemovePair { pair: id, .. } => vec![pair(*id)],
            ChangeKind::AddPair { replaces, .. } => {
                let reuse = pairs.adds.get(&change.id).and_then(|a| a.reuse);
                replaces
                    .iter()
                    .filter(|r| Some(r.pair) != reuse)
                    .map(|r| pair(r.pair))
                    .collect()
            }
            _ => Vec::new(),
        };
        for member in gone {
            if let Some(note) = note(pcb, member) {
                change.note(note);
            }
        }
    }
}

/// The Note for `member` leaving its groups; `None` when it is in none.
fn note(pcb: &PcbDocument, member: Member) -> Option<String> {
    let name = match member.kind {
        MemberKind::Net => pcb.net(member.id)?.name.clone(),
        MemberKind::DiffPair => pcb.diff_pair(member.id)?.name.clone(),
        MemberKind::SignalPath => pcb.signal_path(member.id)?.name.clone(),
    };
    let mut groups: Vec<_> = pcb.groups_of(member).collect();
    if groups.is_empty() {
        return None;
    }
    groups.sort_by(|a, b| a.name.cmp(&b.name));
    let quoted: Vec<String> = groups.iter().map(|g| format!("\"{}\"", g.name)).collect();
    let list = match &quoted[..] {
        [one] => format!("Matched Group {one}"),
        [rest @ .., last] => format!("Matched Groups {} and {last}", rest.join(", ")),
        [] => unreachable!("checked above"),
    };
    let mut note = format!("It takes {} \"{name}\" out of {list}.", member.kind.title());
    for group in groups.iter().filter(|g| g.target == Some(member)) {
        note.push_str(&format!(
            " It was the target of \"{}\", which now matches against its longest member.",
            group.name
        ));
    }
    Some(note)
}
