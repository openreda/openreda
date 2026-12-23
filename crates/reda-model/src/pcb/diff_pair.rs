//! Differential Pairs: a named positive and negative Net, stored on the board.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::Net;
use crate::Uuid;

/// Where a Differential Pair came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PairOrigin {
    /// Made by Sync from the schematic's Net names. It is changed in the schematic.
    Schematic,
    /// Made on the board. Sync leaves it alone.
    Board,
}

/// Two Nets that carry one signal as a positive and a negative half. A Net is in at most
/// one pair, and the two Nets differ.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiffPair {
    pub uuid: Uuid,
    /// Unique among the board's pairs.
    pub name: String,
    /// The positive Net, by UUID.
    pub positive: Uuid,
    /// The negative Net, by UUID.
    pub negative: Uuid,
    pub origin: PairOrigin,
}

impl DiffPair {
    /// Whether it came from the schematic, so the board refuses to change it.
    pub fn from_schematic(&self) -> bool {
        self.origin == PairOrigin::Schematic
    }

    /// The pair's Net beside `net`, one of its two.
    pub fn other(&self, net: Uuid) -> Uuid {
        if self.positive == net {
            self.negative
        } else {
            self.positive
        }
    }

    /// Whether `net` is one of its two Nets.
    pub fn has_net(&self, net: Uuid) -> bool {
        self.positive == net || self.negative == net
    }
}

/// What is wrong with the board's pairs, if anything: a pair with no name, two pairs of
/// one name, a Net that does not exist, a pair over one Net twice, or a Net in two pairs.
pub(crate) fn problem<'a>(
    pairs: impl IntoIterator<Item = &'a DiffPair>,
    nets: &BTreeMap<Uuid, Net>,
) -> Option<String> {
    let mut names = BTreeSet::new();
    let mut paired = BTreeSet::new();
    for pair in pairs {
        if pair.name.trim().is_empty() {
            return Some(format!("Differential Pair {} has no name", pair.uuid));
        }
        if !names.insert(pair.name.as_str()) {
            return Some(format!("two Differential Pairs are named {:?}", pair.name));
        }
        if pair.positive == pair.negative {
            return Some(format!(
                "Differential Pair {:?} has the same Net twice",
                pair.name
            ));
        }
        for net in [pair.positive, pair.negative] {
            if !nets.contains_key(&net) {
                return Some(format!(
                    "Differential Pair {:?} names Net {net}, which does not exist",
                    pair.name
                ));
            }
            if !paired.insert(net) {
                return Some(format!(
                    "Net {:?} is in two Differential Pairs",
                    nets[&net].name
                ));
            }
        }
    }
    None
}
