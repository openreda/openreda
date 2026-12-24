//! The mechanical differences somebody must have looked at before a STEP Model gives way to
//! a native one. A STEP file records no
//! contacts and no configurations, and nothing can prove that it has the shape of a native Model, so
//! no such change goes through unseen, by whichever Command it comes.

use reda_command::{CommandError, Context};
use reda_model::local_edit::LocalEdit;
use reda_model::{Body, Footprint, ModelBody, Pad, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One kind of mechanical difference.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Mechanical {
    /// The exact shape and its size.
    Geometry,
    /// The native Model has several Named configurations, and one of them is shown.
    Configurations,
    /// Where it touches the board, and which Pad each contact is soldered to.
    Contacts,
    /// Where the Model stands on the Footprint.
    Placement,
    /// The Pads or graphics of the Footprint.
    Layout,
    /// Edits made to it on the board, which go.
    LocalEdits,
}

/// What somebody has looked at of one Component or Footprint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reviewed {
    /// The Component, or the Footprint instance of one that is on the board alone.
    pub of: Uuid,
    /// The differences that were looked at, of those in the preview's `review`.
    pub what: Vec<Mechanical>,
}

fn models(footprint: &Footprint, native: bool) -> impl Iterator<Item = &ModelBody> {
    footprint.bodies.iter().filter_map(move |body| match body {
        Body::Model(m) if m.native.is_some() == native => Some(m),
        _ => None,
    })
}

/// Whether a STEP Model stands on `footprint`.
pub fn has_step(footprint: &Footprint) -> bool {
    models(footprint, false).next().is_some()
}

/// Whether one of REDA's own Models does.
pub fn has_native(footprint: &Footprint) -> bool {
    models(footprint, true).next().is_some()
}

/// The Pads of `footprint` but for their UUIDs, which another Footprint has of its own.
fn pads(footprint: &Footprint) -> Vec<Pad> {
    let mut out = footprint.pads.clone();
    for pad in &mut out {
        pad.uuid = Uuid::from_u128(0);
    }
    out.sort_by(|a, b| (&a.number, a.at.x, a.at.y).cmp(&(&b.number, b.at.x, b.at.y)));
    out
}

/// What must be looked at when `old` becomes `new` and `lost` goes with it: nothing unless a
/// native Model comes in the place of a STEP one.
pub fn to_review(
    cx: &Context<'_>,
    old: &Footprint,
    new: &Footprint,
    lost: &[LocalEdit],
) -> Vec<Mechanical> {
    let steps: Vec<&ModelBody> = models(old, false).collect();
    let there = |m: &ModelBody| models(old, true).any(|o| o.uuid == m.uuid);
    let new_ones: Vec<&ModelBody> = models(new, true).filter(|m| !there(m)).collect();
    if steps.is_empty() || new_ones.is_empty() {
        return Vec::new();
    }
    let mut out = vec![Mechanical::Geometry];
    let configurations = |m: &ModelBody| match cx.model_choices(m) {
        Some(Ok(choices)) => choices.configurations.len(),
        // Its records can't be read, which the update says for itself.
        _ => 1,
    };
    if new_ones.iter().any(|m| configurations(m) > 1) {
        out.push(Mechanical::Configurations);
    }
    out.push(Mechanical::Contacts);
    // The one it comes for: the Body with its UUID, else the only one there was.
    let before = |m: &ModelBody| match (steps.iter().find(|s| s.uuid == m.uuid), &steps[..]) {
        (Some(same), _) => Some(*same),
        (None, [only]) => Some(*only),
        (None, _) => None,
    };
    let moved =
        |m: &&ModelBody| before(m).is_none_or(|b| (b.offset, b.rotation) != (m.offset, m.rotation));
    if new_ones.iter().any(moved) {
        out.push(Mechanical::Placement);
    }
    if (&old.graphics, &old.texts) != (&new.graphics, &new.texts) || pads(old) != pads(new) {
        out.push(Mechanical::Layout);
    }
    if !lost.is_empty() {
        out.push(Mechanical::LocalEdits);
    }
    out
}

/// What of `review` for `of` isn't in `reviewed`.
pub fn unreviewed(of: Uuid, review: &[Mechanical], reviewed: &[Reviewed]) -> Vec<Mechanical> {
    let seen = |what: &Mechanical| {
        let mut own = reviewed.iter().filter(|r| r.of == of);
        own.any(|r| r.what.contains(what))
    };
    review.iter().copied().filter(|what| !seen(what)).collect()
}

/// Refuses a `reviewed` about something that isn't in the preview, whose rows are `there`.
pub fn check_reviewed(reviewed: &[Reviewed], there: &[Uuid]) -> Result<(), CommandError> {
    match reviewed.iter().position(|r| !there.contains(&r.of)) {
        None => Ok(()),
        Some(i) => Err(CommandError::invalid_params(
            &format!("/reviewed/{i}/of"),
            format!("{} is not in the preview", reviewed[i].of),
        )),
    }
}

/// The words of a refusal: what has to be looked at first.
pub(crate) fn why(unreviewed: &[Mechanical]) -> Option<String> {
    let name = |what: &Mechanical| match what {
        Mechanical::Geometry => "its shape",
        Mechanical::Configurations => "its configurations",
        Mechanical::Contacts => "its contacts",
        Mechanical::Placement => "where it stands",
        Mechanical::Layout => "the Footprint's layout",
        Mechanical::LocalEdits => "the local edits that go",
    };
    let names: Vec<&str> = unreviewed.iter().map(name).collect();
    (!names.is_empty()).then(|| {
        format!(
            "a native Model comes in the place of a STEP one: compare {}, and say so in `reviewed`",
            names.join(", ")
        )
    })
}
