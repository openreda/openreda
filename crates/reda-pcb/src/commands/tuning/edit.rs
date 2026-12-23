//! Changing placed Tuning Patterns:
//! `pcb.tuning.set`,
//! `pcb.tuning.resize`, `pcb.tuning.move`, `pcb.tuning.update` and `pcb.tuning.explode`.
//!
//! Each but the last takes the pattern off, puts back its straight path and places it
//! again there with its own UUID ([`refill`]). The retrace Commands do the same round
//! their own work ([`Carried`]).

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Registry, Unavailable,
};
use reda_model::geom::{Nm, Point};
use reda_model::{
    Member, Object, PcbDocument, TuningAim, TuningPattern, TuningSettings, TuningShape, Uuid,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Lifted, Placing, SettingsParam, Target, Tuned, Wanted, find, lift, place, settings};
use crate::commands::outline::{VertexParam, contour};
use crate::commands::{board_copper, needs_pcb, nullable, pcb};
use crate::tuning::edit::{Line, Stand, track_at};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(Set);
    registry.add(Resize);
    registry.add(Move);
    registry.add(Explode);
    registry.add(Update);
}

/// The pattern on its route, before it is lifted.
fn line(cx: &Context<'_>, pattern: &TuningPattern) -> Result<Line, CommandError> {
    let copper = board_copper(cx)?;
    Line::of(pcb(cx)?, &copper, pattern)
        .ok_or_else(|| CommandError::rejected("the pattern's straight path is missing"))
}

/// The pattern `uuid` to change, refused when locked; `doing` names the change.
fn unlocked(cx: &Context<'_>, uuid: Uuid, doing: &str) -> Result<TuningPattern, CommandError> {
    let pcb = pcb(cx)?;
    let pattern = find(pcb, uuid, "/pattern")?.clone();
    crate::lock::refuse(pcb, [uuid], false, doing)?;
    Ok(pattern)
}

/// How far a trombone's outline lets it reach; nothing for the others, whose settings say.
fn limit(pattern: &TuningPattern, line: &Line) -> Option<f64> {
    matches!(pattern.settings, TuningSettings::Trombone(_)).then(|| line.reach())
}

/// Places `pattern`, already lifted, with its UUID at `stand`.
fn refill(
    cx: &mut Context<'_>,
    pattern: &TuningPattern,
    settings: Wanted,
    stand: Stand,
    target: Target,
    reach: Option<f64>,
) -> Result<Tuned, CommandError> {
    let on = (pattern.net, pattern.layer);
    let gone = || CommandError::rejected("the straight Track the pattern stands on is gone");
    let board = pcb(cx)?;
    let (track, from) = track_at(board, on, stand.from).ok_or_else(gone)?;
    let (_, to) = track_at(board, on, stand.to).ok_or_else(gone)?;
    place(
        cx,
        Placing {
            track,
            from,
            to,
            settings,
            aim: pattern.aim,
            member: pattern.member,
            target,
            one_track: pattern.one_track,
            uuid: Some(pattern.uuid),
            reach,
        },
    )
}

struct Set;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetParams {
    /// The Tuning Pattern to change.
    pub pattern: Uuid,
    /// Another shape. Its settings start at the shipped values.
    #[serde(default)]
    pub shape: Option<TuningShape>,
    /// The settings to change; each one left out stays as it is.
    #[serde(default)]
    pub settings: Option<SettingsParam>,
    /// A new aim, as `pcb.tuning.add` takes it.
    #[serde(default)]
    pub aim: Option<TuningAim>,
    /// Tunes for this one member only; `null` for every member through the Track.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Member>")]
    pub member: Option<Option<Member>>,
}

impl Command for Set {
    const META: Meta = Meta {
        id: "pcb.tuning.set",
        title: "Change Tuning Pattern",
        description: "Changes a placed Tuning Pattern's shape, settings, aim or member and \
                      refills it on its stretch, up to its aim. What is left out stays as \
                      it is. A locked pattern is refused. Returns the figure reached, the \
                      aim and any shortfall.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = SetParams;
    type Output = Tuned;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: SetParams) -> Result<Tuned, CommandError> {
        let mut pattern = unlocked(cx, p.pattern, "change")?;
        let stand = line(cx, &pattern)?.stand(Nm(0));
        let shape = p.shape.unwrap_or(pattern.shape);
        let start = pattern
            .path
            .first()
            .map_or(Point::default(), |g| g.ends().0);
        let clearance = crate::tuning::least_space(pcb(cx)?, pattern.net, pattern.layer, start);
        let wanted = settings(shape, p.settings, clearance, Some(pattern.settings))?;
        let copper = board_copper(cx)?;
        lift(cx, &copper, p.pattern)?;
        drop(copper);
        pattern.aim = p.aim.unwrap_or(pattern.aim);
        pattern.member = p.member.unwrap_or(pattern.member);
        refill(cx, &pattern, Wanted::Kept(wanted), stand, Target::Aim, None)
    }
}

struct Resize;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResizeParams {
    /// The Tuning Pattern to resize.
    pub pattern: Uuid,
    /// The new outline, a closed polygon round the stretch of route it is to take. The
    /// pattern runs where the route is inside it, and folds no further out than its nearest
    /// edge: an accordion's box on its straight Track, a band round the route's bends for a
    /// trombone or a sawtooth.
    pub outline: Vec<VertexParam>,
}

impl Command for Resize {
    const META: Meta = Meta {
        id: "pcb.tuning.resize",
        title: "Resize Tuning Pattern",
        description: "Gives a placed Tuning Pattern a new outline and refills it there, up \
                      to its aim: the stretch of route inside the outline, folding as far \
                      out as its nearest edge lets it (which sets `amplitude.max` or \
                      `height.max`). A smaller outline may leave the member short. A locked \
                      pattern is refused. Returns the figure reached, the aim and any \
                      shortfall.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = ResizeParams;
    type Output = Tuned;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: ResizeParams) -> Result<Tuned, CommandError> {
        let pattern = unlocked(cx, p.pattern, "resize")?;
        let bad = |why: String| CommandError::invalid_params("/outline", why);
        let outline = contour(&p.outline).map_err(|e| bad(e.message))?;
        let asked = (line(cx, &pattern)?.asked(&outline)).ok_or_else(|| {
            bad("no part of the pattern's route is inside the outline".to_owned())
        })?;
        let most = Nm((asked.reach - asked.width / 2.0).floor() as i64);
        if most <= Nm(0) {
            return Err(bad(
                "the outline is no wider than the Track, so there is no room to fold".to_owned(),
            ));
        }
        let mut settings = pattern.settings;
        let mut reach = None;
        match &mut settings {
            TuningSettings::Accordion(s) => {
                s.amplitude.max = most;
                s.amplitude.min = s.amplitude.min.min(most);
            }
            TuningSettings::Sawtooth(s) => {
                s.height.max = most;
                s.height.min = s.height.min.min(most);
            }
            TuningSettings::Trombone(_) => reach = Some(asked.reach),
        }
        let copper = board_copper(cx)?;
        lift(cx, &copper, p.pattern)?;
        drop(copper);
        let wanted = Wanted::Kept(settings);
        refill(cx, &pattern, wanted, asked.stand, Target::Aim, reach)
    }
}

struct Move;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveParams {
    /// The Tuning Pattern to slide.
    pub pattern: Uuid,
    /// How far along its route, towards its `to` end; negative back towards its `from`
    /// end.
    pub along: Length,
}

impl Command for Move {
    const META: Meta = Meta {
        id: "pcb.tuning.move",
        title: "Slide Tuning Pattern",
        description: "Slides a placed Tuning Pattern along its route and fills it again \
                      there: an accordion along its straight Track, a trombone or a \
                      sawtooth round corners too, up to a Pad, a Via, a branch or another \
                      pattern. A locked pattern is refused.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = MoveParams;
    type Output = Tuned;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: MoveParams) -> Result<Tuned, CommandError> {
        let pattern = unlocked(cx, p.pattern, "move")?;
        let line = line(cx, &pattern)?;
        let (back, on) = line.room();
        let along = p.along.nm();
        if along < -back || along > on {
            let (room, way) = if along < Nm(0) {
                (back, "back")
            } else {
                (on, "on")
            };
            return Err(CommandError::invalid_params(
                "/along",
                format!(
                    "the pattern can slide {} {way} along its Track",
                    crate::tuning::aim::show(room.0, false)
                ),
            ));
        }
        let copper = board_copper(cx)?;
        let lifted = lift(cx, &copper, p.pattern)?;
        drop(copper);
        refill(
            cx,
            &pattern,
            Wanted::Kept(pattern.settings),
            line.stand(along),
            Target::Kept(lifted.added()),
            limit(&pattern, &line),
        )
    }
}

pub struct Explode;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExplodeParams {
    /// The Tuning Patterns to explode.
    pub patterns: Vec<Uuid>,
}

/// What `pcb.tuning.explode` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Exploded {
    /// The patterns that are gone, sorted.
    pub exploded: Vec<Uuid>,
    /// Their segments, plain Tracks now, pattern by pattern.
    pub tracks: Vec<Uuid>,
}

impl Command for Explode {
    const META: Meta = Meta {
        id: "pcb.tuning.explode",
        title: "Explode Tuning Pattern",
        description: "Turns Tuning Patterns into plain Tracks: the copper stays where it \
                      is, and each segment can be dragged, changed or deleted on its own. \
                      One way: a pattern is not made of Tracks again but by undo. A locked \
                      pattern is refused.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = ExplodeParams;
    type Output = Exploded;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: ExplodeParams) -> Result<Exploded, CommandError> {
        let mut exploded = p.patterns.clone();
        let board = pcb(cx)?;
        for (i, uuid) in p.patterns.iter().enumerate() {
            find(board, *uuid, &format!("/patterns/{i}"))?;
        }
        crate::lock::refuse(board, p.patterns.iter().copied(), false, "explode")?;
        exploded.sort();
        exploded.dedup();
        let tracks = (exploded.iter())
            .filter_map(|u| board.tuning_pattern(*u))
            .flat_map(|p| p.all_segments().copied())
            .collect();
        let tx = cx.tx()?;
        for uuid in &exploded {
            tx.remove(*uuid)?;
        }
        Ok(Exploded { exploded, tracks })
    }
}

struct Update;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateParams {
    /// The Tuning Patterns to refill; every pattern on the board when left out.
    #[serde(default)]
    pub patterns: Option<Vec<Uuid>>,
}

/// A pattern `pcb.tuning.update` left as it was.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Unfilled {
    pub pattern: Uuid,
    pub reason: String,
}

/// What `pcb.tuning.update` returns.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Updated {
    /// Each pattern refilled, with the figure it reached, by UUID.
    pub updated: Vec<Tuned>,
    /// Locked patterns, which are skipped, sorted.
    pub locked: Vec<Uuid>,
    /// Patterns that could not be refilled, and why; each keeps its copper.
    pub failed: Vec<Unfilled>,
}

impl Command for Update {
    const META: Meta = Meta {
        id: "pcb.tuning.update",
        title: "Update Tuning Patterns",
        description: "Refills the given Tuning Patterns, or every one, each to its current \
                      aim, as one undo step: the step to run after a rule, the Stackup, a \
                      Matched Group or its longest member changed, since a placed pattern \
                      keeps its copper until then. Locked patterns are skipped (`locked`); \
                      one that can't be refilled keeps its copper (`failed`, with the \
                      reason). Returns the figure each reached, its aim and any shortfall.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = UpdateParams;
    type Output = Updated;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: UpdateParams) -> Result<Updated, CommandError> {
        let board = pcb(cx)?;
        let mut wanted: Vec<Uuid> = match &p.patterns {
            None => board.tuning_patterns().map(|p| p.uuid).collect(),
            Some(given) => {
                for (i, uuid) in given.iter().enumerate() {
                    find(board, *uuid, &format!("/patterns/{i}"))?;
                }
                given.clone()
            }
        };
        wanted.sort();
        wanted.dedup();
        let mut out = Updated::default();
        for uuid in wanted {
            let pattern = find(pcb(cx)?, uuid, "/patterns")?.clone();
            if pattern.locked {
                out.locked.push(uuid);
                continue;
            }
            let line = line(cx, &pattern)?;
            let copper = board_copper(cx)?;
            let lifted = lift(cx, &copper, uuid)?;
            drop(copper);
            match refill(
                cx,
                &pattern,
                Wanted::Kept(pattern.settings),
                line.stand(Nm(0)),
                Target::Aim,
                limit(&pattern, &line),
            ) {
                Ok(tuned) => out.updated.push(tuned),
                Err(why) => {
                    lifted.put_back(cx)?;
                    out.failed.push(Unfilled {
                        pattern: uuid,
                        reason: why.message,
                    });
                }
            }
        }
        Ok(out)
    }
}

/// Patterns taken off while the Tracks they stand on are retraced, to be placed again on
/// the new lines.
pub(in crate::commands) struct Carried(Vec<(Lifted, Stand)>);

/// What became of [`Carried`] patterns.
#[derive(Default)]
pub(in crate::commands) struct SetDown {
    /// Made again on a line that changed.
    pub remade: Vec<Uuid>,
    /// Those that no longer fit; the caller rewinds the board.
    pub failed: Vec<Uuid>,
}

impl Carried {
    pub(in crate::commands) fn lift(
        cx: &mut Context<'_>,
        patterns: &[Uuid],
    ) -> Result<Carried, CommandError> {
        let mut out = Vec::new();
        for uuid in patterns {
            let pattern = find(pcb(cx)?, *uuid, "/patterns")?.clone();
            let stand = line(cx, &pattern)?.stand(Nm(0));
            let copper = board_copper(cx)?;
            out.push((lift(cx, &copper, *uuid)?, stand));
        }
        Ok(Carried(out))
    }

    /// Places each again, at the width and gap its Tracks have now, up to its aim. One
    /// whose straight path is as it was goes back as it was.
    pub(in crate::commands) fn set_down(
        self,
        cx: &mut Context<'_>,
    ) -> Result<SetDown, CommandError> {
        let mut out = SetDown::default();
        // The last lifted first: two patterns on one Track share the row between them.
        for (lifted, stand) in self.0.into_iter().rev() {
            let board = pcb(cx)?;
            let same = (lifted.rows.iter()).all(|t| board.track(t.uuid) == Some(t));
            if same {
                lifted.put_back(cx)?;
                continue;
            }
            let (uuid, added) = (lifted.pattern.uuid, lifted.added());
            let wanted = Wanted::Kept(lifted.pattern.settings);
            let target = Target::Kept(added);
            match refill(cx, &lifted.pattern, wanted, stand, target, None) {
                Ok(_) => out.remade.push(uuid),
                Err(_) => out.failed.push(uuid),
            }
        }
        Ok(out)
    }
}

/// Puts the board's Tracks, Vias, Free Pads and Tuning Patterns back as they were in
/// `before`.
pub(in crate::commands) fn rewind(
    cx: &mut Context<'_>,
    before: &PcbDocument,
) -> Result<(), CommandError> {
    let document = before.uuid;
    let objects = |pcb: &PcbDocument| -> std::collections::BTreeMap<Uuid, Object> {
        (pcb.tracks()
            .map(|t| (t.uuid, Object::Track(doc_of(document, t)))))
        .chain(
            pcb.vias()
                .map(|v| (v.uuid, Object::Via(doc_of(document, v)))),
        )
        .chain((pcb.free_pads()).map(|p| (p.uuid, Object::FreePad(doc_of(document, p)))))
        .chain(
            (pcb.tuning_patterns()).map(|p| (p.uuid, Object::TuningPattern(doc_of(document, p)))),
        )
        .collect()
    };
    let was = objects(before);
    let now = objects(pcb(cx)?);
    let tx = cx.tx()?;
    for uuid in now.keys().filter(|u| !was.contains_key(u)) {
        tx.remove(*uuid)?;
    }
    for (uuid, object) in was {
        match now.get(&uuid) {
            Some(there) if *there == object => {}
            Some(_) => tx.replace(object)?,
            None => tx.insert(object)?,
        }
    }
    Ok(())
}

fn doc_of<T: Clone>(document: Uuid, object: &T) -> reda_model::InDocument<T> {
    reda_model::InDocument::new(document, object.clone())
}
