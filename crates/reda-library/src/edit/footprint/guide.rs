//! `library.footprint.guide.add / edit / remove`: an open Footprint's Guides, drawing aids
//! with a board Guide's shape. Moving and deleting
//! them with other objects go through `library.footprint.move` and `.delete`.

use reda_command::{
    Angle, AvailabilityContext, Command, CommandError, Context, GuideEdit as Edit, Meta, NewGuide,
    Registry, Unavailable, refuse_locked,
};
use reda_model::{Footprint, Guide, GuideKind, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::super::{PointParam, edit_footprint, find_mut, present};
use super::meta;

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(GuideAdd);
    registry.add(GuideEdit);
    registry.add(GuideRemove);
}

/// `rejected` when any of `objects` is a locked Guide of `f` and `include_locked` is not
/// given; `doing` names the change.
pub(super) fn refuse(
    f: &Footprint,
    objects: &[Uuid],
    include_locked: bool,
    doing: &str,
) -> Result<(), CommandError> {
    if include_locked {
        return Ok(());
    }
    let mut locked: Vec<(Uuid, String)> = Vec::new();
    for uuid in objects {
        if let Some(g) = f.guide(*uuid).filter(|g| g.locked)
            && !locked.iter().any(|(l, _)| l == uuid)
        {
            let name = g
                .name
                .as_ref()
                .map_or_else(|| "a Guide".to_owned(), |n| format!("Guide \"{n}\""));
            locked.push((g.uuid, name));
        }
    }
    refuse_locked(&locked, doing)
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct GuideResult {
    /// The new Guide's UUID.
    pub guide: Uuid,
}

pub struct GuideAdd;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuideAddParams {
    /// The open Footprint.
    pub footprint: Uuid,
    /// `line`, an infinite line through `at` at `angle`, or `point`.
    pub kind: GuideKind,
    /// The point a line runs through, or the point itself, relative to the Footprint
    /// origin (never snapped).
    pub at: PointParam,
    /// A line's direction, counter-clockwise from +x: required on a line, refused on a
    /// point. Kept in `[0°, 180°)`, since a line at θ + 180° is the same line.
    #[serde(default)]
    pub angle: Option<Angle>,
    /// An optional name for the Guides list.
    #[serde(default)]
    pub name: Option<String>,
    /// Drawn on the canvas; on when left out. A hidden Guide still snaps.
    #[serde(default)]
    pub shown: Option<bool>,
    /// The cursor snaps to it; on when left out.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Locked against moves and removal; off when left out.
    #[serde(default)]
    pub locked: bool,
}

impl Command for GuideAdd {
    const META: Meta = Meta {
        icon: "place_guides",
        ..meta(
            "library.footprint.guide.add",
            "Add Footprint Guide",
            "Places a Guide in an open Footprint: a `line` through `at` at any `angle`, or \
             a `point`. The Footprint editor's cursor snaps onto it; it is a drawing aid \
             only, never copied onto a board and no part of an Update from Libraries \
             comparison.",
        )
    };
    type Params = GuideAddParams;
    type Output = GuideResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: GuideAddParams) -> Result<GuideResult, CommandError> {
        let guide = NewGuide {
            kind: p.kind,
            at: p.at.point(),
            angle: p.angle,
            name: p.name,
            shown: p.shown,
            enabled: p.enabled,
            locked: p.locked,
        }
        .guide(|| cx.new_id())?;
        let uuid = guide.uuid;
        edit_footprint(cx, p.footprint, |f| {
            f.guides.push(guide);
            f.guides.sort_by_key(|g| g.uuid);
            Ok(GuideResult { guide: uuid })
        })
    }
}

pub struct GuideEdit;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuideEditParams {
    /// The open Footprint.
    pub footprint: Uuid,
    pub guide: Uuid,
    /// A new position, relative to the Footprint origin.
    #[serde(default)]
    pub at: Option<PointParam>,
    /// A new direction for a line, kept in `[0°, 180°)`; refused on a point.
    #[serde(default)]
    pub angle: Option<Angle>,
    /// A new name; `null` clears it.
    #[serde(default, deserialize_with = "present")]
    pub name: Option<Option<String>>,
    #[serde(default)]
    pub shown: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub locked: Option<bool>,
    /// Moves a locked Guide too; without it `at` or `angle` on a locked one is refused.
    #[serde(default)]
    pub include_locked: bool,
}

impl Command for GuideEdit {
    const META: Meta = Meta {
        icon: "place_guides",
        ..meta(
            "library.footprint.guide.edit",
            "Edit Footprint Guide",
            "Changes the given fields of one of an open Footprint's Guides and keeps the \
             rest: its position, a line's angle, its name, and the shown, enabled and \
             locked switches.",
        )
    };
    type Params = GuideEditParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: GuideEditParams) -> Result<(), CommandError> {
        let edit = Edit {
            at: p.at.map(PointParam::point),
            angle: p.angle,
            name: p.name,
            shown: p.shown,
            enabled: p.enabled,
            locked: p.locked,
        };
        edit_footprint(cx, p.footprint, |f| {
            if edit.moves() {
                find(f, p.guide)?;
                refuse(f, &[p.guide], p.include_locked, "move")?;
            }
            edit.apply(find_mut(&mut f.guides, p.guide, |g| g.uuid, "Guide")?)
        })
    }
}

fn find(f: &Footprint, uuid: Uuid) -> Result<&Guide, CommandError> {
    f.guide(uuid)
        .ok_or_else(|| CommandError::not_found(format!("no Guide has UUID {uuid}")))
}

pub struct GuideRemove;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GuideRemoveParams {
    /// The open Footprint.
    pub footprint: Uuid,
    pub guide: Uuid,
    /// Removes a locked Guide too; without it a locked one refuses the Command.
    #[serde(default)]
    pub include_locked: bool,
}

impl Command for GuideRemove {
    const META: Meta = Meta {
        icon: "delete",
        ..meta(
            "library.footprint.guide.remove",
            "Remove Footprint Guide",
            "Removes one Guide from an open Footprint.",
        )
    };
    type Params = GuideRemoveParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: GuideRemoveParams) -> Result<(), CommandError> {
        edit_footprint(cx, p.footprint, |f| {
            find(f, p.guide)?;
            refuse(f, &[p.guide], p.include_locked, "remove")?;
            f.guides.retain(|g| g.uuid != p.guide);
            Ok(())
        })
    }
}
