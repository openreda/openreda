//! `authoring.evidence.attach`, `authoring.review.*` and `authoring.reference.*`: comparing
//! a draft with its documents and with photos.

use std::path::{Path, PathBuf};

use reda_command::permission::Permission;
use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Registry};
use reda_model::Uuid;
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{Edited, author, edits, find, reads};
use crate::authoring::definition::{Content, Table, normal};
use crate::authoring::patch::diff;
use crate::authoring::review::{
    Claim, Photo, Placement, Review, Saying, Side, claims, forget_photos, keep_photo,
};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(Attach);
    registry.add(List);
    registry.add(Set);
    registry.add(AddPhoto);
    registry.add(AlignPhoto);
    registry.add(RemovePhoto);
}

const fn meta(id: &'static str, title: &'static str, description: &'static str) -> Meta {
    Meta {
        id,
        title,
        description,
        category: "library",
        icon: "inspect",
        kind: Kind::File,
    }
}

struct Attach;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AttachParams {
    draft: Uuid,
    expected_revision: String,
    /// The document's UUID in the draft: one that is there gets the new revision and
    /// measurements. A new document when left out.
    #[serde(default)]
    document: Option<Uuid>,
    /// Who published it, its number, title, revision, `url`, the `drawing` read and the
    /// `claims` it is for. A new document needs all of them; for one that is there only
    /// what changed.
    #[serde(default)]
    about: Map<String, Value>,
    /// Measurements read in it, each with `name`, `unit`, `page`, `place` and at least one
    /// of `min`, `typ`, `nominal`, `max`, `basic`, `reference`, or `scaled` with its
    /// `scale`. One with a name that is there takes its place.
    #[serde(default)]
    values: Vec<Value>,
    /// The document itself. Only its digest is kept, never the file.
    #[serde(default)]
    file: Option<PathBuf>,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for Attach {
    const META: Meta = meta(
        "authoring.evidence.attach",
        "Attach Evidence",
        "Adds a datasheet or drawing to a draft, or a new revision and measurements to one \
         that is there. Records name it by its UUID, and a dimension names a measurement. A \
         review of a claim that rests on it has to be made again. Of the `file` only the \
         digest is kept.",
    );
    type Params = AttachParams;
    type Output = Edited;

    fn paths(&self) -> &'static [&'static str] {
        &["file", "path"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = edits(params);
        needs.extend(Need::reads(params, &["file"]));
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: AttachParams) -> Result<Edited, CommandError> {
        let author = author(cx)?;
        let id = p.document.unwrap_or_else(|| cx.new_id());
        let (mut draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let held = draft.hold()?;
        draft.expect(&p.expected_revision)?;
        let before = draft.definition(None)?;
        let mut row = match before.get(id) {
            Some((Table::Evidence, row)) => row.clone(),
            Some(_) => {
                let why = format!("{id} is another record of the draft, not a document");
                return Err(CommandError::invalid_params("/document", why));
            }
            None => json!({"id": id}),
        };
        for (name, value) in p.about {
            if matches!(name.as_str(), "id" | "values" | "sha256") {
                let why = "give `document`, `values` and `file` for that";
                return Err(CommandError::invalid_params(&format!("/about/{name}"), why));
            }
            row[name] = value;
        }
        if let Some(file) = p.file {
            let bytes = std::fs::read(&file).map_err(|e| {
                CommandError::rejected(format!("the document {}: {e}", file.display()))
            })?;
            row["sha256"] = sha256_hex(&bytes).into();
        }
        if !p.values.is_empty() {
            let mut values = row["values"].as_array().cloned().unwrap_or_default();
            for value in p.values {
                match values.iter_mut().find(|v| v["name"] == value["name"]) {
                    Some(there) => *there = value,
                    None => values.push(value),
                }
            }
            row["values"] = values.into();
        }
        let row = normal(Table::Evidence, &row).map_err(|(at, why)| {
            let why = format!("{at} {why}");
            let mut error = CommandError::rejected(format!(
                "the document: {}. The draft is as it was",
                why.trim()
            ));
            error.details = Some(json!({"diagnostic": "record.invalid", "pointer": at}));
            error
        })?;
        let mut after = before.clone();
        after.put(Table::Evidence, id, row);
        let changed = diff(&before, &after);
        if after != before {
            let mut against = super::draft::taken_up(&bench, &after)?;
            against.retain(|id, _| before.get(*id).is_none());
            let what = ("attach", &author);
            draft.advance(&held, &after, &Content::new(), against, what)?;
        }
        drop(held);
        Edited::of(&draft, &bench, changed)
    }
}

struct List;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    draft: Uuid,
    /// Only the claims of this record.
    #[serde(default)]
    record: Option<Uuid>,
    /// Leave out those that are confirmed and rest on no assumption.
    #[serde(default)]
    open: bool,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Reviewed {
    draft: Uuid,
    revision: String,
    claims: Vec<Claim>,
    photos: Vec<Photo>,
}

fn reviewed(
    draft: &crate::authoring::store::Draft,
    record: Option<Uuid>,
    open: bool,
) -> Result<Reviewed, CommandError> {
    use crate::authoring::review::Standing;
    let review = Review::of(draft)?;
    let mut claims = claims(&draft.definition(None)?, &review);
    claims.retain(|claim| {
        record.is_none_or(|r| claim.record == r)
            && (!open || claim.assumption || claim.standing != Standing::Confirmed)
    });
    Ok(Reviewed {
        draft: draft.head.id,
        revision: draft.head.revision.clone(),
        claims,
        photos: review.photos,
    })
}

impl Command for List {
    const META: Meta = meta(
        "authoring.review.list",
        "List Claims",
        "Lists every value of a draft that was read somewhere, or assumed: the document, its \
         revision, page and measurement, whether it is an assumption, and what a person said \
         about it. A verdict given before the value or its document changed is `stale`.",
    );
    type Params = ListParams;
    type Output = Reviewed;

    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: ListParams) -> Result<Reviewed, CommandError> {
        let (draft, _) = find(cx, p.draft, p.path.as_deref())?;
        reviewed(&draft, p.record, p.open)
    }
}

struct Set;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetParams {
    draft: Uuid,
    /// The revision that was looked at.
    expected_revision: String,
    claims: Vec<Saying>,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for Set {
    const META: Meta = meta(
        "authoring.review.set",
        "Review Claims",
        "Notes what somebody found on comparing claims with their documents: `confirmed`, \
         `rejected`, or `unknown` when the sources don't settle it. A verdict needs the \
         permission to accept for this revision, as an agent's own word is no review. A note \
         needs only the permission to edit.",
    );
    type Params = SetParams;
    type Output = Reviewed;

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = edits(params);
        let claims = params["claims"].as_array().into_iter().flatten();
        if claims.into_iter().any(|c| !c["verdict"].is_null()) {
            needs.push(Need {
                candidate: params["expected_revision"].as_str().map(str::to_owned),
                ..Need::own(Permission::Acceptance)
            });
        }
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: SetParams) -> Result<Reviewed, CommandError> {
        let author = author(cx)?;
        let (mut draft, _) = find(cx, p.draft, p.path.as_deref())?;
        let held = draft.hold()?;
        draft.expect(&p.expected_revision)?;
        let mut review = Review::of(&draft)?;
        review.say(&draft.definition(None)?, &p.claims, &author)?;
        review.write(&draft, &held)?;
        reviewed(&draft, None, false)
    }
}

struct AddPhoto;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AddPhotoParams {
    draft: Uuid,
    /// A PNG or JPEG file. A copy is kept in the draft.
    file: PathBuf,
    /// The side of the Part it shows.
    side: Side,
    #[serde(default)]
    note: String,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Photos {
    draft: Uuid,
    photos: Vec<Photo>,
}

impl Command for AddPhoto {
    const META: Meta = meta(
        "authoring.reference.add",
        "Add Reference Photo…",
        "Keeps a photo with a draft, to lay over the view of its Model while reviewing it. It \
         is private: it is in no definition, export or Library, and changes nothing about the \
         draft.",
    );
    type Params = AddPhotoParams;
    type Output = Photos;

    fn paths(&self) -> &'static [&'static str] {
        &["file", "path"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = edits(params);
        needs.extend(Need::reads(params, &["file"]));
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: AddPhotoParams) -> Result<Photos, CommandError> {
        let id = cx.new_id();
        let (mut draft, _) = find(cx, p.draft, p.path.as_deref())?;
        let bytes = std::fs::read(&p.file)
            .map_err(|e| CommandError::rejected(format!("the photo {}: {e}", p.file.display())))?;
        let held = draft.hold()?;
        let mut review = Review::of(&draft)?;
        let sha256 = keep_photo(&draft, &held, &bytes)?;
        let name = p.file.file_name().unwrap_or_default().to_string_lossy();
        review.photos.push(Photo {
            id,
            name: name.into_owned(),
            sha256,
            side: p.side,
            placement: Placement::default(),
            note: p.note,
        });
        review.write(&draft, &held)?;
        Ok(Photos {
            draft: p.draft,
            photos: review.photos,
        })
    }
}

struct AlignPhoto;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AlignPhotoParams {
    draft: Uuid,
    photo: Uuid,
    #[serde(default)]
    side: Option<Side>,
    #[serde(default)]
    placement: Option<Placement>,
    #[serde(default)]
    note: Option<String>,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

/// Changes the photos of a draft.
fn change_photos(
    cx: &mut Context<'_>,
    (id, path): (Uuid, Option<&Path>),
    photo: Uuid,
    change: impl FnOnce(&mut Vec<Photo>, usize) -> Result<(), CommandError>,
) -> Result<Photos, CommandError> {
    let (mut draft, _) = find(cx, id, path)?;
    let held = draft.hold()?;
    let mut review = Review::of(&draft)?;
    let at = review.photos.iter().position(|p| p.id == photo);
    let at =
        at.ok_or_else(|| CommandError::not_found(format!("the draft has no photo {photo}")))?;
    change(&mut review.photos, at)?;
    review.write(&draft, &held)?;
    forget_photos(&draft, &held, &review);
    Ok(Photos {
        draft: id,
        photos: review.photos,
    })
}

impl Command for AlignPhoto {
    const META: Meta = meta(
        "authoring.reference.align",
        "Align Reference Photo",
        "Says where a photo lies over the view of its side: its centre and width in nm, its \
         turn, whether it is mirrored, how it is straightened, and how much of it shows.",
    );
    type Params = AlignPhotoParams;
    type Output = Photos;

    fn needs(&self, params: &Value) -> Vec<Need> {
        edits(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: AlignPhotoParams) -> Result<Photos, CommandError> {
        if let Some(Err(why)) = p.placement.map(|placement| placement.check()) {
            return Err(CommandError::invalid_params("/placement", why));
        }
        change_photos(cx, (p.draft, p.path.as_deref()), p.photo, |photos, at| {
            let photo = &mut photos[at];
            photo.side = p.side.unwrap_or(photo.side);
            photo.placement = p.placement.unwrap_or(photo.placement);
            if let Some(note) = p.note {
                photo.note = note;
            }
            Ok(())
        })
    }
}

struct RemovePhoto;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RemovePhotoParams {
    draft: Uuid,
    photo: Uuid,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for RemovePhoto {
    const META: Meta = meta(
        "authoring.reference.remove",
        "Remove Reference Photo",
        "Deletes a photo from a draft's review.",
    );
    type Params = RemovePhotoParams;
    type Output = Photos;

    fn needs(&self, params: &Value) -> Vec<Need> {
        edits(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: RemovePhotoParams) -> Result<Photos, CommandError> {
        change_photos(cx, (p.draft, p.path.as_deref()), p.photo, |photos, at| {
            photos.remove(at);
            Ok(())
        })
    }
}
