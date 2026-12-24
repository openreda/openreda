//! The Appearance aspect of an update: what a
//! Footprint gets when the Library's layout and looks are taken apart, what that changes, and
//! why a mix of the two may not do. The sheet's update and the board's both go through it.

use reda_command::{CommandError, Context, Fingerprint};
use reda_model::local_edit::LocalEdit;
use reda_model::look::{Likeness, same_layout, with_look_of};
use reda_model::{Appearance, Body, Fields, FinishChoice, Footprint, ModelHash, Part, Uuid};

use super::diff::{FromTo, PartChange, body_name};
use super::{Aspect, Choice, Problem};

/// What a Component has of its Part that is drawn: the record of its print and its
/// Footprints.
#[derive(Clone, Debug, Default)]
pub struct Held<'a> {
    pub look: Option<&'a ModelHash>,
    pub footprints: Vec<&'a Footprint>,
}

impl<'a> Held<'a> {
    pub fn of(part: &'a Part, footprints: &[&'a Footprint]) -> Held<'a> {
        Held {
            look: part.appearance.as_ref(),
            footprints: footprints.to_vec(),
        }
    }
}

/// The print that is left out: its role, and why.
pub type Unprinted = Vec<(String, String)>;

/// The local edits that go from a Component on the board when it gets this Footprint, with
/// the hash of its copy (`None` for no Footprint).
pub type LostEdits = fn(&Context<'_>, Uuid, Option<(&Footprint, &str)>) -> Vec<LocalEdit>;

/// What an update needs to know that this crate can't tell. The engine gives it; the default
/// knows nothing, for a registry without the engine.
#[derive(Clone, Copy)]
pub struct UpdateHost {
    pub lost_local_edits: LostEdits,
    /// The content hash of a Footprint, as a copy of it has.
    pub footprint_hash: fn(&Footprint) -> Result<String, CommandError>,
    /// What the second needs that is lost or damaged and the first doesn't already need.
    pub missing: fn(&Context<'_>, &Held<'_>, &Held<'_>) -> Vec<String>,
    /// The print that is left out for a Component with these fields, by role and why.
    pub unprinted: fn(&Context<'_>, &Held<'_>, &Fields) -> Result<Unprinted, CommandError>,
}

impl Default for UpdateHost {
    fn default() -> UpdateHost {
        UpdateHost {
            lost_local_edits: |_, _, _| Vec::new(),
            footprint_hash: |footprint| {
                let mut f = Fingerprint::new();
                f.add(footprint);
                Ok(f.finish())
            },
            missing: |_, _, _| Vec::new(),
            unprinted: |_, _, _| Ok(Vec::new()),
        }
    }
}

/// A Footprint with the content hash of its copy.
pub type Mixed = (String, Footprint);

/// What a copy of `old` becomes when only `aspects` of `new`, the Library's, are taken.
pub fn mix(
    old: &Mixed,
    new: &Mixed,
    aspects: &[Aspect],
    alike: &dyn Likeness,
    host: &UpdateHost,
) -> Result<Mixed, CommandError> {
    let taken = |a| aspects.contains(&a);
    let mixed = match (taken(Aspect::Footprints), taken(Aspect::Appearance)) {
        (true, true) => return Ok(new.clone()),
        (false, false) => return Ok(old.clone()),
        (true, false) => with_look_of(&new.1, &old.1, alike),
        (false, true) => with_look_of(&old.1, &new.1, alike),
    };
    Ok(match () {
        () if mixed == new.1 => new.clone(),
        () if mixed == old.1 => old.clone(),
        () => ((host.footprint_hash)(&mixed)?, mixed),
    })
}

/// The Models of `old` whose looks can't be taken from `new` alone, because their geometry
/// changed too.
pub fn needs_footprints(old: &Footprint, new: &Footprint, alike: &dyn Likeness) -> Vec<Problem> {
    let mut out = Vec::new();
    for body in &old.bodies {
        let other = new.bodies.iter().find(|b| b.uuid() == body.uuid());
        if let (Body::Model(a), Some(Body::Model(b))) = (body, other)
            && a.model != b.model
            && b.native.is_some()
            && !alike.same_shape(&a.model, &b.model)
        {
            out.push(Problem::LookNeedsFootprints {
                body: a.uuid,
                name: body_name(body),
            });
        }
    }
    out
}

/// The print that `mixed` leaves out while neither `old` nor `new` does, for a Component
/// with these `fields`. `other` is the aspect that was not taken.
pub fn print_problems(
    cx: &Context<'_>,
    host: &UpdateHost,
    [old, new, mixed]: [&Held<'_>; 3],
    fields: &Fields,
    other: Aspect,
) -> Result<Vec<Problem>, CommandError> {
    let mut lost = (host.unprinted)(cx, mixed, fields)?;
    for whole in [old, new] {
        if !lost.is_empty() {
            let there = (host.unprinted)(cx, whole, fields)?;
            lost.retain(|(role, _)| !there.iter().any(|(r, _)| r == role));
        }
    }
    let problem = |(role, why)| Problem::PrintDoesNotFit {
        role,
        why,
        aspect: other,
    };
    Ok(lost.into_iter().map(problem).collect())
}

/// The configurations and finishes in `chosen` that the Models had in `old` and haven't in `new`.
pub fn gone_choices(
    cx: &Context<'_>,
    chosen: &Appearance,
    old: &[&Footprint],
    new: &[&Footprint],
) -> Vec<Problem> {
    let body = |footprints: &[&Footprint], uuid: Uuid| {
        let mut bodies = footprints.iter().flat_map(|f| &f.bodies);
        bodies.find_map(|b| match b {
            Body::Model(b) if b.uuid == uuid && b.native.is_some() => Some(b.clone()),
            _ => None,
        })
    };
    let mut out = Vec::new();
    for choice in &chosen.bodies {
        let (Some(old), Some(new)) = (body(old, choice.body), body(new, choice.body)) else {
            continue;
        };
        let mut gone = |what| {
            out.push(Problem::ChoiceGone {
                body: new.uuid,
                name: new.file_name.clone(),
                choice: what,
            });
        };
        let has_configuration = |body, id| {
            let choices = cx.model_choices(body).and_then(Result::ok);
            choices.map(|c| c.configurations.iter().any(|s| s.id == id))
        };
        if let Some(id) = choice.configuration
            && old.model != new.model
            && has_configuration(&new, id) == Some(false)
            && has_configuration(&old, id) != Some(false)
        {
            gone(Choice::Configuration);
        }
        let has_finish = |body: &reda_model::ModelBody, id| {
            (body.native.iter()).any(|n| n.variants.iter().any(|v| v.id == id))
        };
        if let Some(FinishChoice::Variant(id)) = choice.finish
            && has_finish(&old, id)
            && !has_finish(&new, id)
        {
            gone(Choice::Finish);
        }
    }
    out
}

/// What changes in how `old` looks when it becomes `new`: a row for each Model that keeps its
/// layout, and one for the print.
pub fn look_changes(
    old: &Held<'_>,
    new: &Held<'_>,
    alike: &dyn Likeness,
    out: &mut Vec<PartChange>,
) {
    for after in &new.footprints {
        let Some(before) = old.footprints.iter().find(|f| f.uuid == after.uuid) else {
            continue;
        };
        let taken = with_look_of(before, after, alike);
        for (a, b) in before.bodies.iter().zip(&taken.bodies) {
            if a == b {
                continue;
            }
            let row = |revision, finishes, finish, material| PartChange::Look {
                footprint: after.uuid,
                footprint_name: after.name.clone(),
                body: b.uuid(),
                name: body_name(b),
                revision,
                finishes,
                finish,
                material,
            };
            out.push(match (a, b) {
                (Body::Model(a), Body::Model(b)) => {
                    let native = a.native.as_ref().zip(b.native.as_ref());
                    let finish = native.filter(|(a, b)| a.finish != b.finish);
                    row(
                        (a.model != b.model).then(|| FromTo {
                            from: a.model.to_string(),
                            to: b.model.to_string(),
                        }),
                        native.is_some_and(|(a, b)| a.variants != b.variants),
                        finish.map(|(a, b)| FromTo {
                            from: a.finish,
                            to: b.finish,
                        }),
                        a.material != b.material,
                    )
                }
                _ => row(None, false, None, true),
            });
        }
    }
    if !alike.same_print(old.look, new.look) {
        out.push(PartChange::Print {
            from: old.look.map(ToString::to_string),
            to: new.look.map(ToString::to_string),
        });
    }
}

/// Whether `old` and `new` have one layout, for a change list that leaves looks out.
pub(crate) fn relaid(old: &Footprint, new: &Footprint, alike: &dyn Likeness) -> bool {
    !same_layout(old, new, alike)
}
