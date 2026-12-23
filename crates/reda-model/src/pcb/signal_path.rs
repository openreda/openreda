//! Signal Paths: a named route between two Pads or Vias, across series Components,
//! stored on the board.
//!
//! A path holds its ends and hops by identity only: a Pad by its Component (the Footprint
//! instance) and Pad number, a Via by its UUID. The copper between them is worked out live.
//! A path whose end or hop no longer resolves is kept as it is and reported as broken; it
//! is never a load error, so the model checks only the names.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Uuid;

/// A named route between two Pads or Vias, across series Components.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SignalPath {
    pub uuid: Uuid,
    /// Unique among the board's paths.
    pub name: String,
    pub start: PathEnd,
    pub end: PathEnd,
    /// The series Components crossed from `start` to `end`, in order; left out on a path
    /// that lies on one Net.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hops: Vec<Hop>,
}

/// One end of a Signal Path: a Pad of a placed Component, or a Via.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(untagged)]
pub enum PathEnd {
    Pad(PadEnd),
    Via(ViaEnd),
}

/// A Pad end: `{component, pad}`.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct PadEnd {
    /// The Component's Footprint instance on the board.
    pub component: Uuid,
    /// The Pad number.
    pub pad: String,
}

/// A Via end: `{via}`.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ViaEnd {
    pub via: Uuid,
}

impl PathEnd {
    /// The Pad numbered `pad` of the Component placed as Footprint instance `component`.
    pub fn pad(component: Uuid, pad: impl Into<String>) -> PathEnd {
        PathEnd::Pad(PadEnd {
            component,
            pad: pad.into(),
        })
    }

    /// The Via `via`.
    pub fn via(via: Uuid) -> PathEnd {
        PathEnd::Via(ViaEnd { via })
    }

    /// The Via it is, if it is one.
    pub fn as_via(&self) -> Option<Uuid> {
        match self {
            PathEnd::Via(v) => Some(v.via),
            PathEnd::Pad(_) => None,
        }
    }
}

/// One series Component a Signal Path crosses: the Pad it enters by and the Pad it leaves
/// by, which are on different Nets while the path holds.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct Hop {
    /// The Component's Footprint instance on the board.
    pub component: Uuid,
    /// The Pad number the path enters by.
    pub from: String,
    /// The Pad number the path leaves by.
    pub to: String,
}

impl SignalPath {
    /// Whether `other` runs between the same ends across the same hops, in either
    /// direction: the one kind of overlap the board refuses.
    pub fn same_route(&self, other: &SignalPath) -> bool {
        self.route_key() == other.route_key()
    }

    /// The ends and hops, read from whichever end sorts first, so a path and its reverse
    /// have one key.
    fn route_key(&self) -> (PathEnd, PathEnd, Vec<Hop>) {
        let forward = (self.start.clone(), self.end.clone(), self.hops.clone());
        let backward = (
            self.end.clone(),
            self.start.clone(),
            self.hops
                .iter()
                .rev()
                .map(|h| Hop {
                    component: h.component,
                    from: h.to.clone(),
                    to: h.from.clone(),
                })
                .collect(),
        );
        forward.min(backward)
    }

    /// The Via ends, start first.
    pub fn via_ends(&self) -> impl Iterator<Item = Uuid> + '_ {
        [&self.start, &self.end]
            .into_iter()
            .filter_map(PathEnd::as_via)
    }
}

/// What is wrong with the board's paths, if anything: a path with no name, or two of one
/// name. Ends and hops that no longer resolve are not wrong: such a path is broken, and
/// kept.
pub(crate) fn problem<'a>(paths: impl IntoIterator<Item = &'a SignalPath>) -> Option<String> {
    let mut names = BTreeSet::new();
    for path in paths {
        if path.name.trim().is_empty() {
            return Some(format!("Signal Path {} has no name", path.uuid));
        }
        if !names.insert(path.name.as_str()) {
            return Some(format!("two Signal Paths are named {:?}", path.name));
        }
    }
    None
}
