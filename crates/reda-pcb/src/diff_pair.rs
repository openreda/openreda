//! Proposing Differential Pairs from Net names:
//! two Nets whose names share a base and end in the two halves of one suffix pair, such
//! as `USB_P` and `USB_N`. `pcb.diff_pair.candidates` returns them, and
//! `pcb.diff_pair.create_from_names` lists the same result to tick and add.

use std::collections::{BTreeMap, BTreeSet};

pub mod coupling;
pub mod list;
pub use coupling::{NetCoupling, coupling, gap_beside};

use reda_command::CommandError;
use reda_model::{PairDetection, PcbDocument, Project, Uuid};
use schemars::JsonSchema;
use serde::Serialize;

/// The suffix list a Project starts with: `_P`/`_N`, `+`/`-` and `P`/`N`, in the order
/// they are tried.
pub const SHIPPED_SUFFIXES: [(&str, &str); 3] = [("_P", "_N"), ("+", "-"), ("P", "N")];

/// The shipped suffix list, owned.
pub fn shipped_suffixes() -> Vec<(String, String)> {
    SHIPPED_SUFFIXES
        .iter()
        .map(|(p, n)| ((*p).to_owned(), (*n).to_owned()))
        .collect()
}

/// The suffix list `given`, checked (a bad entry is refused with a pointer into
/// `/suffixes`), else the Project's (`schematic.differential_pairs.suffixes`).
pub fn suffixes_or_project(
    given: Option<&[[String; 2]]>,
    project: &Project,
) -> Result<Vec<(String, String)>, CommandError> {
    match given {
        None => Ok(project.props().schematic.differential_pairs.suffixes()),
        Some(list) => PairDetection::check_suffixes(list)
            .map_err(|(i, why)| CommandError::invalid_params(&format!("/suffixes/{i}"), why)),
    }
}

/// The pairs that go with the Nets `removed` accepts: a pair is removed when one of its
/// Nets is removed or its two Nets merge, which removes one of them.
pub fn lost_with(pcb: &PcbDocument, removed: impl Fn(Uuid) -> bool) -> Vec<Uuid> {
    pcb.diff_pairs()
        .filter(|p| removed(p.positive) || removed(p.negative))
        .map(|p| p.uuid)
        .collect()
}

/// The rule records scoped to `pair`, which go with it: whatever removes a pair removes
/// them in the same transaction.
pub fn scoped_records(pcb: &PcbDocument, pair: Uuid) -> Vec<Uuid> {
    pcb.rules()
        .filter(|r| r.scope.diff_pair == Some(pair))
        .map(|r| r.uuid)
        .collect()
}

/// A pair the suffix list proposes: what `pcb.diff_pair.add` takes, with the Nets' names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Candidate {
    /// The shared base of the two Net names: the pair's name.
    pub name: String,
    /// The positive Net's UUID.
    pub positive: Uuid,
    /// The negative Net's UUID.
    pub negative: Uuid,
    pub positive_name: String,
    pub negative_name: String,
}

/// The pairs `suffixes` finds among the Nets that are in no pair, sorted by name.
///
/// Suffix pairs are tried in list order, and the Nets in name order within each, so the
/// first match takes a Net: `USB_P` pairs with `USB_N` by `_P`/`_N` (base `USB`) before
/// `P`/`N` could see base `USB_`. Styles do not mix: `USB+` and `USB_N` are no pair. The
/// base must not be empty, and a pair's name must be free: a match whose name an existing
/// pair or an earlier proposal holds is skipped (its Nets stay taken), so every proposal
/// can be added in one `batch`.
pub fn candidates(pcb: &PcbDocument, suffixes: &[(String, String)]) -> Vec<Candidate> {
    let paired: BTreeSet<Uuid> = pcb
        .diff_pairs()
        .flat_map(|p| [p.positive, p.negative])
        .collect();
    // The free Nets by name; of two Nets with one name, the first by UUID.
    let mut by_name: BTreeMap<&str, Uuid> = BTreeMap::new();
    for net in pcb.nets().filter(|n| !paired.contains(&n.uuid)) {
        by_name.entry(net.name.as_str()).or_insert(net.uuid);
    }
    let mut names: BTreeSet<String> = pcb.diff_pairs().map(|p| p.name.clone()).collect();
    let mut used: BTreeSet<Uuid> = BTreeSet::new();
    let mut out = Vec::new();
    for (plus, minus) in suffixes {
        if plus.is_empty() || minus.is_empty() || plus == minus {
            continue;
        }
        for (&name, &positive) in &by_name {
            let Some(base) = name.strip_suffix(plus.as_str()) else {
                continue;
            };
            if base.is_empty() {
                continue;
            }
            let partner = format!("{base}{minus}");
            let Some(&negative) = by_name.get(partner.as_str()) else {
                continue;
            };
            if positive == negative || used.contains(&positive) || used.contains(&negative) {
                continue;
            }
            // The match takes both Nets even when its name is taken, so a later style
            // cannot pair them under another base.
            used.extend([positive, negative]);
            if !names.insert(base.to_owned()) {
                continue;
            }
            out.push(Candidate {
                name: base.to_owned(),
                positive,
                negative,
                positive_name: name.to_owned(),
                negative_name: partner,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}
