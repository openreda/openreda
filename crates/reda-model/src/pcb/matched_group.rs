//! Matched Groups: a named set of members whose lengths are matched within a tolerance,
//! stored on the board.
//!
//! A member is a Net, a Differential Pair or a Signal Path, named by kind and UUID, with an
//! offset. A member can be in any number of groups. The group's tolerance and every offset
//! are wholly a length or wholly a time, by the unit typed, and say whether the group is
//! matched in Signal Length or in delay.

use std::collections::{BTreeMap, BTreeSet};

use reda_geom::LengthOrTime;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{DiffPair, Net, SignalPath};
use crate::Uuid;

/// What a member is: a Net, a Differential Pair or a Signal Path.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum MemberKind {
    Net,
    DiffPair,
    SignalPath,
}

impl MemberKind {
    /// Its name in prose: "Net", "Differential Pair" or "Signal Path".
    pub fn title(self) -> &'static str {
        match self {
            MemberKind::Net => "Net",
            MemberKind::DiffPair => "Differential Pair",
            MemberKind::SignalPath => "Signal Path",
        }
    }
}

/// A member by kind and UUID: what a group lists and `pcb.length.report` measures.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub kind: MemberKind,
    pub id: Uuid,
}

/// One member of a group, with how much longer than the reference it is meant to be.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GroupMember {
    pub kind: MemberKind,
    pub id: Uuid,
    /// How much longer than the reference the member is meant to be, as a length or a
    /// time with its unit; it can be negative. Left out for 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<LengthOrTime>,
}

impl GroupMember {
    pub fn new(member: Member) -> GroupMember {
        GroupMember {
            kind: member.kind,
            id: member.id,
            offset: None,
        }
    }

    pub fn member(&self) -> Member {
        Member {
            kind: self.kind,
            id: self.id,
        }
    }
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

/// A named set of members matched in length (or delay) within a tolerance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatchedGroup {
    pub uuid: Uuid,
    /// Unique among the board's groups.
    pub name: String,
    /// How far below the reference (or either side of a target) a member may be, as a
    /// length or a time with its unit. Its unit says whether the group is matched in
    /// Signal Length or in delay.
    pub tolerance: LengthOrTime,
    /// The member every other is matched against; left out to match against the longest
    /// complete member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Member>,
    /// Whether the group is checked; left out when it is.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// The members, in the order they were added.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<GroupMember>,
}

impl MatchedGroup {
    /// Whether the group is matched in delay: its tolerance is a time.
    pub fn in_time(&self) -> bool {
        self.tolerance.is_time()
    }

    /// The entry for `member`, if it is one.
    pub fn entry(&self, member: Member) -> Option<&GroupMember> {
        self.members.iter().find(|m| m.member() == member)
    }

    pub fn has(&self, member: Member) -> bool {
        self.entry(member).is_some()
    }

    /// What is wrong with the group's own values, if anything: a negative tolerance, an
    /// offset in the other unit than the tolerance, a member listed twice, or a target
    /// that is not a member.
    pub fn values_problem(&self) -> Option<String> {
        if self.tolerance.is_negative() {
            return Some(format!(
                "Matched Group {:?}: the tolerance cannot be negative",
                self.name
            ));
        }
        if self
            .members
            .iter()
            .filter_map(|m| m.offset)
            .any(|o| o.is_time() != self.in_time())
        {
            return Some(format!(
                "Matched Group {:?} mixes length and time: its tolerance and offsets take \
                 one unit kind",
                self.name
            ));
        }
        let mut seen = BTreeSet::new();
        if let Some(m) = self.members.iter().find(|m| !seen.insert(m.member())) {
            return Some(format!(
                "Matched Group {:?} lists {} {} twice",
                self.name,
                m.kind.title(),
                m.id
            ));
        }
        if let Some(target) = self.target
            && !self.has(target)
        {
            return Some(format!(
                "the target of Matched Group {:?} is not one of its members",
                self.name
            ));
        }
        None
    }
}

/// The board's tables a member can name.
pub(crate) struct Objects<'a> {
    pub nets: &'a BTreeMap<Uuid, Net>,
    pub pairs: &'a BTreeMap<Uuid, DiffPair>,
    pub paths: &'a BTreeMap<Uuid, SignalPath>,
}

impl Objects<'_> {
    fn exists(&self, member: Member) -> bool {
        match member.kind {
            MemberKind::Net => self.nets.contains_key(&member.id),
            MemberKind::DiffPair => self.pairs.contains_key(&member.id),
            MemberKind::SignalPath => self.paths.contains_key(&member.id),
        }
    }
}

/// What is wrong with the board's groups, if anything: a group with no name, two of one
/// name, a group's own values, or a member that does not exist. Whatever removes a member
/// takes it out of its groups in the same transaction.
pub(crate) fn problem<'a>(
    groups: impl IntoIterator<Item = &'a MatchedGroup>,
    objects: &Objects<'_>,
) -> Option<String> {
    let mut names = BTreeSet::new();
    for group in groups {
        if group.name.trim().is_empty() {
            return Some(format!("Matched Group {} has no name", group.uuid));
        }
        if !names.insert(group.name.as_str()) {
            return Some(format!("two Matched Groups are named {:?}", group.name));
        }
        if let Some(why) = group.values_problem() {
            return Some(why);
        }
        if let Some(m) = group.members.iter().find(|m| !objects.exists(m.member())) {
            return Some(format!(
                "Matched Group {:?} names {} {}, which does not exist",
                group.name,
                m.kind.title(),
                m.id
            ));
        }
    }
    None
}
