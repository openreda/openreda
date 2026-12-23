//! Matched Groups on the board: add, set, remove, the membership edits and a member's
//! offset. What a member leaving the board does
//! to its groups is [`crate::matched_group::settle`]'s, run after every edit.

use std::collections::BTreeSet;

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Registry, Unavailable,
};
use reda_model::geom::LengthOrTime;
use reda_model::{
    GroupMember, InDocument, MatchedGroup, Member, MemberKind, Object, PcbDocument, Uuid,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{needs_pcb, nullable, pcb};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(Add);
    registry.add(Set);
    registry.add(Remove);
    registry.add(AddMembers);
    registry.add(RemoveMembers);
    registry.add(SetOffset);
    registry.add_settle(crate::matched_group::settle);
}

fn group(pcb: &PcbDocument, uuid: Uuid) -> Result<&MatchedGroup, CommandError> {
    pcb.matched_group(uuid)
        .ok_or_else(|| CommandError::not_found(format!("no Matched Group has UUID {uuid}")))
}

/// A trimmed name that no other group (but `except`) has.
fn free_name(pcb: &PcbDocument, name: &str, except: Option<Uuid>) -> Result<String, CommandError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(CommandError::invalid_params("/name", "the name is empty"));
    }
    if let Some(other) = pcb.matched_group_named(name)
        && Some(other.uuid) != except
    {
        return Err(CommandError::invalid_params(
            "/name",
            format!("a Matched Group named {name:?} already exists"),
        ));
    }
    Ok(name.to_owned())
}

/// Refuses a member (at `pointer`) that is not on the board.
fn existing(pcb: &PcbDocument, member: Member, pointer: &str) -> Result<(), CommandError> {
    let found = match member.kind {
        MemberKind::Net => pcb.net(member.id).is_some(),
        MemberKind::DiffPair => pcb.diff_pair(member.id).is_some(),
        MemberKind::SignalPath => pcb.signal_path(member.id).is_some(),
    };
    if found {
        Ok(())
    } else {
        Err(CommandError::invalid_params(
            pointer,
            format!("no {} has UUID {}", member.kind.title(), member.id),
        ))
    }
}

/// `group` with `members` added at the end, each once; one already in it is refused.
fn with_members(
    pcb: &PcbDocument,
    mut group: MatchedGroup,
    members: &[Member],
) -> Result<MatchedGroup, CommandError> {
    let mut seen = BTreeSet::new();
    for (i, member) in members.iter().enumerate() {
        let pointer = format!("/members/{i}");
        existing(pcb, *member, &pointer)?;
        if group.has(*member) || !seen.insert(*member) {
            return Err(CommandError::invalid_params(
                &pointer,
                format!(
                    "{} {} is already a member of {:?}",
                    member.kind.title(),
                    member.id,
                    group.name
                ),
            ));
        }
        group.members.push(GroupMember::new(*member));
    }
    Ok(group)
}

/// Refuses a group whose values do not hold together (a mixed unit, a negative tolerance)
/// with the problem at `pointer`.
fn checked(group: MatchedGroup, pointer: &str) -> Result<MatchedGroup, CommandError> {
    match group.values_problem() {
        Some(why) => Err(CommandError::invalid_params(pointer, why)),
        None => Ok(group),
    }
}

fn write(cx: &mut Context<'_>, group: MatchedGroup, new: bool) -> Result<(), CommandError> {
    let document = pcb(cx)?.uuid;
    let object = Object::MatchedGroup(InDocument::new(document, group));
    let tx = cx.tx()?;
    if new {
        tx.insert(object)?;
    } else {
        tx.replace(object)?;
    }
    Ok(())
}

struct Add;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddParams {
    /// Unique among the board's groups.
    pub name: String,
    /// How far below the reference a member may be, as a length or a time with its unit
    /// (`"0.5mm"` or `"5ps"`): the unit says whether the group is matched in Signal Length
    /// or in delay.
    pub tolerance: LengthOrTime,
    /// The members, each `{kind, id}` with `kind` one of `net`, `diff_pair` and
    /// `signal_path`.
    #[serde(default)]
    pub members: Vec<Member>,
    /// The new group's UUID; a fresh one when left out.
    #[serde(default)]
    pub uuid: Option<Uuid>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct AddResult {
    pub uuid: Uuid,
}

impl Command for Add {
    const META: Meta = Meta {
        id: "pcb.matched_group.add",
        title: "Add Matched Group",
        description: "Makes a Matched Group: a name, a tolerance and its members (Nets, \
                      Differential Pairs and Signal Paths). The tolerance's unit decides \
                      whether the group is matched in Signal Length (`\"0.5mm\"`) or in \
                      delay (`\"5ps\"`). With no target, each member is matched against \
                      the longest complete member. A member can be in several groups.",
        category: "pcb",
        icon: "net",
        kind: Kind::Edit,
    };
    type Params = AddParams;
    type Output = AddResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: AddParams) -> Result<AddResult, CommandError> {
        let pcb = pcb(cx)?;
        let name = free_name(pcb, &p.name, None)?;
        if let Some(uuid) = p.uuid
            && pcb.matched_group(uuid).is_some()
        {
            return Err(CommandError::invalid_params(
                "/uuid",
                format!("a Matched Group has UUID {uuid} already"),
            ));
        }
        let group = MatchedGroup {
            uuid: Uuid::NIL,
            name,
            tolerance: p.tolerance,
            target: None,
            enabled: true,
            members: Vec::new(),
        };
        let mut group = checked(with_members(pcb, group, &p.members)?, "/tolerance")?;
        let uuid = p.uuid.unwrap_or_else(|| cx.new_id());
        group.uuid = uuid;
        write(cx, group, true)?;
        Ok(AddResult { uuid })
    }
}

struct Set;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetParams {
    /// The group to change.
    pub group: Uuid,
    /// Its new name, unique among the board's groups.
    #[serde(default)]
    pub name: Option<String>,
    /// A new tolerance, as a length or a time with its unit, of the same kind as the
    /// members' offsets.
    #[serde(default)]
    pub tolerance: Option<LengthOrTime>,
    /// The member every other is matched against, `{kind, id}`; `null` clears it, so the
    /// group matches against its longest complete member.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Member>")]
    pub target: Option<Option<Member>>,
    /// Whether the group is checked.
    #[serde(default)]
    pub enabled: Option<bool>,
}

impl Command for Set {
    const META: Meta = Meta {
        id: "pcb.matched_group.set",
        title: "Set Matched Group",
        description: "Renames a Matched Group or changes its tolerance, target or whether it \
                      is checked. The target must be a member; a null target clears it, so \
                      the group matches against its longest complete member. A tolerance \
                      of the other unit kind than the members' offsets is refused.",
        category: "pcb",
        icon: "net",
        kind: Kind::Edit,
    };
    type Params = SetParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: SetParams) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        let mut next = group(pcb, p.group)?.clone();
        if let Some(name) = &p.name {
            next.name = free_name(pcb, name, Some(next.uuid))?;
        }
        if let Some(tolerance) = p.tolerance {
            next.tolerance = tolerance;
        }
        if let Some(target) = p.target {
            if let Some(member) = target
                && !next.has(member)
            {
                return Err(CommandError::invalid_params(
                    "/target",
                    format!(
                        "{} {} is not a member of {:?}",
                        member.kind.title(),
                        member.id,
                        next.name
                    ),
                ));
            }
            next.target = target;
        }
        if let Some(enabled) = p.enabled {
            next.enabled = enabled;
        }
        let next = checked(next, "/tolerance")?;
        write(cx, next, false)
    }
}

struct Remove;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveParams {
    /// The groups to remove. Their members stay.
    pub groups: Vec<Uuid>,
}

impl Command for Remove {
    const META: Meta = Meta {
        id: "pcb.matched_group.remove",
        title: "Remove Matched Groups",
        description: "Removes Matched Groups and the `length` records scoped to them; their \
                      members stay.",
        category: "pcb",
        icon: "delete",
        kind: Kind::Edit,
    };
    type Params = RemoveParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: RemoveParams) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        for (i, &uuid) in p.groups.iter().enumerate() {
            if pcb.matched_group(uuid).is_none() {
                return Err(CommandError::invalid_params(
                    &format!("/groups/{i}"),
                    format!("no Matched Group has UUID {uuid}"),
                ));
            }
        }
        let gone: BTreeSet<Uuid> = p.groups.into_iter().collect();
        let records: Vec<Uuid> = pcb
            .rules()
            .filter(|r| r.scope.matched_group.is_some_and(|g| gone.contains(&g)))
            .map(|r| r.uuid)
            .collect();
        let tx = cx.tx()?;
        for uuid in records.into_iter().chain(gone) {
            tx.remove(uuid)?;
        }
        Ok(())
    }
}

struct AddMembers;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MembersParams {
    /// The group to change.
    pub group: Uuid,
    /// The members, each `{kind, id}`.
    pub members: Vec<Member>,
}

impl Command for AddMembers {
    const META: Meta = Meta {
        id: "pcb.matched_group.add_members",
        title: "Add Members to Matched Group",
        description: "Adds Nets, Differential Pairs or Signal Paths (`{kind, id}`) to a \
                      Matched Group, each with an offset of 0. One already in the group is \
                      refused.",
        category: "pcb",
        icon: "net",
        kind: Kind::Edit,
    };
    type Params = MembersParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: MembersParams) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        let next = with_members(pcb, group(pcb, p.group)?.clone(), &p.members)?;
        write(cx, next, false)
    }
}

struct RemoveMembers;

impl Command for RemoveMembers {
    const META: Meta = Meta {
        id: "pcb.matched_group.remove_members",
        title: "Remove Members from Matched Group",
        description: "Takes members (`{kind, id}`) out of a Matched Group; the objects \
                      stay. Removing the target clears it, so the group matches against its \
                      longest complete member. A group left empty is kept.",
        category: "pcb",
        icon: "net",
        kind: Kind::Edit,
    };
    type Params = MembersParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: MembersParams) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        let mut next = group(pcb, p.group)?.clone();
        for (i, member) in p.members.iter().enumerate() {
            if !next.has(*member) {
                return Err(CommandError::invalid_params(
                    &format!("/members/{i}"),
                    format!(
                        "{} {} is not a member of {:?}",
                        member.kind.title(),
                        member.id,
                        next.name
                    ),
                ));
            }
        }
        next.members.retain(|m| !p.members.contains(&m.member()));
        if next.target.is_some_and(|t| p.members.contains(&t)) {
            next.target = None;
        }
        write(cx, next, false)
    }
}

struct SetOffset;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetOffsetParams {
    /// The group.
    pub group: Uuid,
    /// The member, `{kind, id}`.
    pub member: Member,
    /// How much longer than the reference the member is meant to be, as a length or a
    /// time with its unit, of the group tolerance's kind; it can be negative. `null` sets
    /// it back to 0.
    #[serde(deserialize_with = "nullable")]
    #[schemars(with = "Option<LengthOrTime>")]
    pub offset: Option<Option<LengthOrTime>>,
}

impl Command for SetOffset {
    const META: Meta = Meta {
        id: "pcb.matched_group.set_offset",
        title: "Set Member Offset",
        description: "Sets how much longer than the group's reference one member is meant \
                      to be, as a length or a time of the tolerance's kind (`\"20mm\"`); it \
                      can be negative, and null sets it back to 0. A target member's own \
                      offset is ignored.",
        category: "pcb",
        icon: "net",
        kind: Kind::Edit,
    };
    type Params = SetOffsetParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: SetOffsetParams) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        let mut next = group(pcb, p.group)?.clone();
        let name = next.name.clone();
        let Some(entry) = next.members.iter_mut().find(|m| m.member() == p.member) else {
            return Err(CommandError::invalid_params(
                "/member",
                format!(
                    "{} {} is not a member of {name:?}",
                    p.member.kind.title(),
                    p.member.id
                ),
            ));
        };
        entry.offset = p.offset.flatten();
        let next = checked(next, "/offset")?;
        write(cx, next, false)
    }
}
