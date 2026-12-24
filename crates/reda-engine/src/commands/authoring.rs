//! `authoring.*`: Part drafts, from an incomplete proposal to records a Library accepts.
//!
//! A draft is no Document, so these are file Commands: an edit is on disk when it returns,
//! and the draft's own history takes the place of undo. Every one goes through
//! [`crate::authoring`], whoever runs it.

mod accept;
mod check;
mod definition;
mod draft;
mod family;
mod generator;
mod review;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use reda_command::permission::Permission;
use reda_command::{CommandError, Context, Need, Registry, Session};
use reda_model::Uuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::authoring::definition::{Beside, Content, Definition, refusal};
use crate::authoring::patch::Change;
use crate::authoring::store::{Author, DRAFTS, Draft, Owner, STANDALONE};
use crate::authoring::validate::{Asked, Bench, Diagnostic, Level, check as run_check};
use crate::library::{registered_roots, settle};
use crate::resolve::{Tools, library_info, parse_strict};

/// The largest definition read, with the files in it.
const LARGEST: u64 = 512 << 20;

pub(crate) fn register_all(registry: &mut Registry) {
    draft::register_all(registry);
    definition::register_all(registry);
    family::register_all(registry);
    generator::register_all(registry);
    check::register_all(registry);
    review::register_all(registry);
    accept::register_all(registry);
}

/// What reads a draft needs.
fn reads(params: &Value) -> Vec<Need> {
    let mut needs = vec![Need::own(Permission::Read)];
    needs.extend(Need::reads(params, &["path"]));
    needs
}

/// What changes a draft needs. Its files are REDA's own; a Library that isn't registered is
/// a folder like any other.
fn edits(params: &Value) -> Vec<Need> {
    let mut needs = vec![Need::own(Permission::DraftEdit)];
    needs.extend(Need::writes(params, &["path"]));
    needs
}

/// And reads the definition `source` names.
fn takes_source(params: &Value) -> Vec<Need> {
    let mut needs = edits(params);
    let source = params.get("source").cloned().unwrap_or_default();
    needs.extend(Need::reads(&source, &["path", "folder"]));
    needs
}

/// What a draft's history calls the user at the app.
const USER: &str = "user";

/// The name of an agent as a draft's history has it: never the user's.
fn agent_name(name: String) -> String {
    match name.trim().eq_ignore_ascii_case(USER) {
        true => format!("{} (agent)", name.trim()),
        false => name,
    }
}

/// Who runs the Command, and when.
fn author(cx: &Context<'_>) -> Result<Author, CommandError> {
    let granted = cx.authority().granted(0)?;
    let name = match granted.administrator || granted.actor.is_empty() {
        true => USER.to_owned(),
        false => agent_name(granted.actor),
    };
    Ok(Author {
        name,
        at: cx.now().utc(),
    })
}

/// Where drafts are, and what they belong to.
struct Desk {
    drafts: PathBuf,
    owner: Owner,
    /// The Library's folder.
    library: Option<PathBuf>,
}

fn library_desk(root: &Path) -> Result<Desk, CommandError> {
    // An accept that was interrupted has happened or it hasn't, before anything is read.
    settle(root);
    let info = library_info(root).map_err(CommandError::rejected)?;
    Ok(Desk {
        drafts: root.join(DRAFTS),
        owner: Owner::Library(info.uuid),
        library: Some(root.to_owned()),
    })
}

fn same(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Why nothing can be written in the Library at `root`.
fn read_only(session: &Session, root: &Path) -> Option<&'static str> {
    let roots = registered_roots(session);
    let given = roots.iter().find(|r| same(&r.path, root))?;
    given.origin.read_only()
}

/// The places drafts can be: the Library at `path`, or else every registered one that can be
/// written, the open Project, and the user's own.
fn desks(session: &Session, path: Option<&Path>) -> Result<Vec<Desk>, CommandError> {
    if let Some(path) = path {
        return Ok(vec![library_desk(path)?]);
    }
    let mut out: Vec<Desk> = (registered_roots(session).into_iter())
        .filter(|root| root.origin.read_only().is_none())
        .filter_map(|root| library_desk(&root.path).ok())
        .collect();
    if let (Some(project), Some(folder)) = (&session.project, &session.location) {
        out.push(Desk {
            drafts: folder.join(DRAFTS),
            owner: Owner::Project(project.uuid()),
            library: None,
        });
    }
    out.extend(session.user_dirs.as_ref().map(|dirs| Desk {
        drafts: dirs.data.join(STANDALONE),
        owner: Owner::Standalone,
        library: None,
    }));
    Ok(out)
}

/// What a draft in `desk` is checked against.
fn bench(cx: &mut Context<'_>, desk: &Desk, more: Vec<PathBuf>) -> Result<Bench, CommandError> {
    let tools = Tools::of(cx);
    let session = cx.session()?;
    let library = match &desk.library {
        Some(root) => {
            let info = library_info(root).map_err(CommandError::rejected)?;
            Some((root.clone(), info))
        }
        None => None,
    };
    let registered = registered_roots(session).into_iter().map(|r| r.path);
    Ok(Bench {
        library,
        registered: registered.chain(more).collect(),
        severities: crate::preferences::library_severities(session),
        tools,
    })
}

/// The draft `id`, and what it is checked against.
fn find(
    cx: &mut Context<'_>,
    id: Uuid,
    path: Option<&Path>,
) -> Result<(Draft, Bench), CommandError> {
    for desk in desks(cx.session()?, path)? {
        if let Some(draft) = Draft::open(&desk.drafts, id)? {
            return Ok((draft, bench(cx, &desk, Vec::new())?));
        }
    }
    let place = match path {
        Some(path) => format!("the Library in {}", path.display()),
        None => "a registered Library, the open Project or your own drafts".into(),
    };
    Err(CommandError::not_found(format!(
        "there is no draft {id} in {place}; authoring.draft.list lists those there are. For a \
         Library that isn't registered, give its `path`"
    )))
}

/// A definition, given one way or the other.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Source {
    /// The definition itself.
    pub inline: Option<Value>,
    /// A JSON file with it.
    pub path: Option<PathBuf>,
    /// The digest the file must have.
    pub sha256: Option<String>,
    /// The folder that `path` and `package` in the definition start from. Left out, the
    /// one the file is in.
    pub folder: Option<PathBuf>,
}

impl Source {
    /// Reads and checks it; `have` gives files that the draft has already.
    fn read(
        self,
        have: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) -> Result<(Definition, Content), CommandError> {
        let mut folder = self.folder;
        let value = match (self.inline, self.path) {
            (Some(value), None) => value,
            (None, Some(path)) => {
                let failed = |why: String| {
                    CommandError::rejected(format!("the definition {}: {why}", path.display()))
                };
                let size = std::fs::metadata(&path).map_err(|e| failed(e.to_string()))?;
                if size.len() > LARGEST {
                    return Err(failed("it is over 512 MiB".into()));
                }
                let bytes = std::fs::read(&path).map_err(|e| failed(e.to_string()))?;
                let digest = reda_package::sha256_hex(&bytes);
                if self.sha256.as_ref().is_some_and(|given| *given != digest) {
                    return Err(failed(format!(
                        "it has the digest {digest}, not the one given; it changed since"
                    )));
                }
                folder = folder.or_else(|| path.parent().map(Path::to_owned));
                parse_strict(&bytes).map_err(failed)?
            }
            _ => {
                return Err(CommandError::invalid_params(
                    "/source",
                    "give the definition `inline`, or the `path` of a file with it",
                ));
            }
        };
        let beside = Beside {
            folder: folder.as_deref(),
            have,
        };
        Definition::submitted(value, &beside).map_err(|wrong| refusal(&wrong))
    }
}

/// What an edit of a draft came to.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Edited {
    pub draft: Uuid,
    /// The revision to give as `expected_revision` with the next edit.
    pub revision: String,
    /// What is different from before.
    pub changed: Vec<Change>,
    /// What a quick check says about the draft as it is now.
    pub diagnostics: Vec<Diagnostic>,
}

impl Edited {
    fn of(draft: &Draft, bench: &Bench, changed: Vec<Change>) -> Result<Edited, CommandError> {
        let definition = draft.definition(None)?;
        let asked = Asked {
            level: Level::Quick,
            incremental: false,
            again: false,
        };
        // The edit is made, whatever the check comes to.
        let checked = run_check(draft, &definition, bench, asked);
        Ok(Edited {
            draft: draft.head.id,
            revision: draft.head.revision.clone(),
            changed,
            diagnostics: checked.map(|c| c.report.diagnostics).unwrap_or_default(),
        })
    }
}

/// The current revision, or one of those a draft had, by what it is called: a digest,
/// `current`, `saved`, or the name of a checkpoint.
fn revision_of(draft: &Draft, named: Option<&str>) -> Result<String, CommandError> {
    let head = &draft.head;
    match named {
        None | Some("current") => Ok(head.revision.clone()),
        Some("saved") => {
            (head.saved.clone()).ok_or_else(|| CommandError::not_found("the draft was never saved"))
        }
        Some(named) => {
            let checkpoint = head.checkpoints.iter().rev().find(|c| c.name == named);
            Ok(checkpoint.map_or_else(|| named.to_owned(), |c| c.revision.clone()))
        }
    }
}

fn set(ids: Option<Vec<Uuid>>) -> Option<BTreeSet<Uuid>> {
    ids.map(|ids| ids.into_iter().collect())
}
