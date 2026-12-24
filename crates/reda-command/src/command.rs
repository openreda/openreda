//! The Command trait, its kinds and its metadata.

use reda_model::{DocumentKind, PcbDocument, Project};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{CommandError, Context, Need};

/// What a Command may touch. Undoability follows from the kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Mutates Documents in one transaction; undoable. Gets [`Context::tx`].
    Edit,
    /// Read-only; returns data. Gets [`Context::project`].
    Query,
    /// GUI or session state. Never undoable, never dirties, unavailable headless.
    View,
    /// Touches disk: Project new/open/save/close and exports. Never undoable, works
    /// headless. Gets [`Context::session`].
    File,
}

/// A Command's static description, used by menus, the catalogue and MCP.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Meta {
    /// Dotted lowercase snake_case: `domain.noun.verb`, such as `project.save`.
    pub id: &'static str,
    /// English title, such as "Save Project".
    pub title: &'static str,
    /// One or two sentences, written for tooltips and agents alike.
    pub description: &'static str,
    pub category: &'static str,
    /// A semantic icon key, such as `"save"`.
    pub icon: &'static str,
    pub kind: Kind,
}

/// Why a Command cannot run now. Menus grey it out and show the reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unavailable {
    pub reason: String,
}

/// What [`Command::available`] can look at. The GUI adds the active Document and the
/// selection in a later ticket.
#[derive(Clone, Copy, Debug)]
pub struct AvailabilityContext<'a> {
    pub project: Option<&'a Project>,
    /// The open Library elements' holder while no Project is open
    /// ([`crate::Session::workbench`]).
    pub workbench: Option<&'a Project>,
}

impl AvailabilityContext<'_> {
    /// Available when a Project or the workbench holds open Library elements to work on:
    /// for Commands that only touch open elements.
    pub fn elements(&self) -> Result<(), Unavailable> {
        match self.project.or(self.workbench) {
            Some(_) => Ok(()),
            None => Err(Unavailable {
                reason: NO_ELEMENTS.into(),
            }),
        }
    }
}

/// The reason given when an element Command runs with neither a Project nor a Library
/// element open.
pub const NO_ELEMENTS: &str = "no Project or Library element is open";

/// The reason given when an edit or query runs with no Project open.
pub const NO_PROJECT: &str = "no Project is open";

/// The reason given when something needs the board and `project` has none to give, with
/// what to do about it: a missing PCB Document still takes the one place there is, so
/// `document.add` is no way out of that.
pub fn no_pcb(project: &Project) -> &'static str {
    let missing = &project.props().missing;
    if missing.iter().any(|d| d.kind == DocumentKind::Pcb) {
        "the Project's PCB Document is missing: relink it (`document.relink`) or remove it \
         from the Project (`document.delete`) first"
    } else {
        "the Project has no PCB Document; add one with `document.add {kind: pcb}`"
    }
}

/// The Project's PCB Document, or `unavailable` with the reason of [`no_pcb`].
pub fn pcb_of(project: &Project) -> Result<&PcbDocument, CommandError> {
    (project.pcb()).ok_or_else(|| CommandError::unavailable(no_pcb(project)))
}

/// The availability of a Command that works on the board: an open Project with a PCB
/// Document.
pub fn needs_pcb(cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
    let reason = match cx.project {
        None => NO_PROJECT,
        Some(project) if project.pcb().is_none() => no_pcb(project),
        Some(_) => return Ok(()),
    };
    Err(Unavailable {
        reason: reason.into(),
    })
}

/// One action. Define a unit struct, implement this, and add it to the crate's
/// `register_all(&mut Registry)`.
pub trait Command: Send + Sync + 'static {
    const META: Meta;
    /// Deserialised from the caller's JSON and described by its JSON Schema. Use
    /// `#[serde(deny_unknown_fields)]`, and [`crate::Length`] / [`crate::Angle`] for lengths
    /// and angles.
    type Params: DeserializeOwned + JsonSchema;
    /// Its schema is the MCP `output_schema`. Lengths and angles are integers here.
    type Output: Serialize + JsonSchema;

    /// Whether the Command can run now. The default asks edits and queries for an open
    /// Project and lets view and file Commands always run.
    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        match Self::META.kind {
            Kind::Edit | Kind::Query if cx.project.is_none() => Err(Unavailable {
                reason: NO_PROJECT.into(),
            }),
            _ => Ok(()),
        }
    }

    /// Named sets of fixed params, run as `<id>:<name>`. Menus, shortcuts and the Palette
    /// bind to them like Commands. Asked each time they are listed or run, so they may
    /// change while REDA runs; those present at registration are checked then.
    fn presets(&self) -> Vec<Preset> {
        Vec::new()
    }

    /// The params that name files and folders, each by its keys with `/` between them. One
    /// holds a path, or a list or a map of them. A relative path in them is made absolute
    /// before [`Command::needs`] and [`Command::run`] get it ([`crate::Places`]), so both
    /// mean the same file. A Command whose `path` is something else, or that has other
    /// ones, must say so here.
    fn paths(&self) -> &'static [&'static str] {
        &["path"]
    }

    /// What a run with `params`, already checked against the schema, needs permission for.
    /// The default goes by the kind ([`Need::of_kind`]). A Command that reads or writes
    /// other files than its `path`, or does more than its kind says, must say so here.
    fn needs(&self, params: &serde_json::Value) -> Vec<Need> {
        Need::of_kind(Self::META.kind, params)
    }

    /// Does the work. An edit that returns an error is rolled back by the registry.
    fn run(&self, cx: &mut Context<'_>, params: Self::Params)
    -> Result<Self::Output, CommandError>;
}

/// A named, fixed set of params for a Command, such as `panel.show:properties`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Preset {
    /// Lowercase snake_case; the Preset's id is `<command id>:<name>`.
    pub name: String,
    /// English title, such as "Show Properties".
    pub title: String,
    /// A semantic icon key.
    pub icon: String,
    /// The params the Command runs with. They must fit its params schema.
    pub params: serde_json::Value,
}

impl Preset {
    pub fn new(
        name: impl Into<String>,
        title: impl Into<String>,
        icon: impl Into<String>,
        params: serde_json::Value,
    ) -> Preset {
        Preset {
            name: name.into(),
            title: title.into(),
            icon: icon.into(),
            params,
        }
    }
}

/// Params for a Command that takes none: accepts `{}` (or `null`) and refuses any field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}
