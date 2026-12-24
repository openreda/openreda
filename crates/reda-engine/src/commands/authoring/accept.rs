//! `authoring.draft.preview` and `.accept`: what accepting would do, and doing it.

use std::collections::BTreeSet;
use std::path::PathBuf;

use reda_command::permission::Permission;
use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Registry};
use reda_model::Uuid;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{author, edits, find, read_only, reads, set};
use crate::authoring::accept::{Accepted, Approval, Preview, accept, preview};
use crate::store::transaction::Disk;

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(PreviewDraft);
    registry.add(AcceptDraft);
}

struct PreviewDraft;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PreviewParams {
    draft: Uuid,
    /// Only these records and what they need. Everything when left out.
    #[serde(default)]
    selection: Option<Vec<Uuid>>,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for PreviewDraft {
    const META: Meta = Meta {
        id: "authoring.draft.preview",
        title: "Preview Part Draft",
        description: "Shows what accepting a draft would do: each record that would change \
                      with its old and new revision, every Part that needs one of them, the \
                      files, all faults and the warnings to acknowledge. `candidate` is the \
                      digest of all that, and an approval is for that digest alone. Changes \
                      nothing.",
        category: "library",
        icon: "part_edit",
        kind: Kind::File,
    };
    type Params = PreviewParams;
    type Output = Preview;

    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: PreviewParams) -> Result<Preview, CommandError> {
        let (draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        preview(&draft, &bench, set(p.selection).as_ref())
    }
}

struct AcceptDraft;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AcceptParams {
    draft: Uuid,
    /// The digest from `authoring.draft.preview` that was approved.
    candidate: String,
    /// The same selection the preview was made for.
    #[serde(default)]
    selection: Option<Vec<Uuid>>,
    /// The `id` of each warning that was seen. All of them must be given.
    #[serde(default)]
    acknowledgements: BTreeSet<String>,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for AcceptDraft {
    const META: Meta = Meta {
        id: "authoring.draft.accept",
        title: "Accept Part Draft",
        description: "Puts the records of a draft in its Library, in its files and in its \
                      accepted state: all of them, or none when anything fails. It needs the \
                      permission to accept this very `candidate`: the user at the app has it, \
                      an agent only when the user granted it. If the draft, the Library, a \
                      check or the review changed since the preview, it is refused with \
                      `conflict`.",
        category: "library",
        icon: "part_edit",
        kind: Kind::File,
    };
    type Params = AcceptParams;
    type Output = Accepted;

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = edits(params);
        needs.push(Need {
            candidate: params["candidate"].as_str().map(str::to_owned),
            ..Need::own(Permission::Acceptance)
        });
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: AcceptParams) -> Result<Accepted, CommandError> {
        let author = author(cx)?;
        let (mut draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let session = cx.session()?;
        let library = bench.library.as_ref().map(|(root, _)| root.as_path());
        if let Some(why) = library.and_then(|root| read_only(session, root)) {
            return Err(CommandError::rejected(format!(
                "{why}; choose your own Library"
            )));
        }
        let held = draft.hold()?;
        let selection = set(p.selection);
        let approval = Approval {
            candidate: &p.candidate,
            selection: selection.as_ref(),
            acknowledged: &p.acknowledgements,
            author: &author,
        };
        accept(&mut draft, &held, &bench, &approval, &mut Disk::default())
    }
}
