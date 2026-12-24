//! What a Command needs permission for, and the check every run goes through.
//!
//! A Command says what it needs ([`crate::Command::needs`]); the registry asks the
//! [`Authority`] of the run before the Command starts, and for a `batch` before its first
//! step. Who is asking, and which grants there are, is the Authority's business: a Command
//! never sees a flag that says it is allowed.

use std::path::{Path, PathBuf};

use reda_model::Uuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{CommandError, Kind, Places, Timestamp};

/// One thing an agent may be allowed to do. Each is granted on its own.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    /// Read the open Project and the Libraries.
    Read,
    /// Edit in memory: undoable, and unsaved until someone saves it.
    DraftEdit,
    /// Accept a draft.
    Acceptance,
    /// Start an external generator.
    GeneratorRun,
    /// Read a file.
    FileRead,
    /// Write files.
    FileWrite,
    /// Install, activate or remove a Library collection.
    Installation,
    /// Change which publishers are trusted.
    TrustManagement,
    /// Sign with a key.
    Signing,
    /// Publish.
    Publication,
}

impl Permission {
    /// How it is written in params and messages.
    pub fn id(self) -> &'static str {
        match self {
            Permission::Read => "read",
            Permission::DraftEdit => "draft_edit",
            Permission::Acceptance => "acceptance",
            Permission::GeneratorRun => "generator_run",
            Permission::FileRead => "file_read",
            Permission::FileWrite => "file_write",
            Permission::Installation => "installation",
            Permission::TrustManagement => "trust_management",
            Permission::Signing => "signing",
            Permission::Publication => "publication",
        }
    }
}

/// Where a file permission is needed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Place {
    /// REDA's own folders and the registered Libraries, or nowhere in particular.
    #[default]
    Own,
    /// The open Project's folder.
    Project,
    /// This file or folder, as the caller named it ([`crate::Places`] says where that is).
    Path(PathBuf),
}

/// One permission a run needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    pub permission: Permission,
    pub place: Place,
    /// The digest of the candidate the run would accept, install, sign or publish: a grant
    /// for one candidate is no grant for another.
    pub candidate: Option<String>,
}

impl Need {
    pub fn new(permission: Permission, place: Place) -> Need {
        Need {
            permission,
            place,
            candidate: None,
        }
    }

    /// `permission` for the Project, the Libraries and REDA's own files.
    pub fn own(permission: Permission) -> Need {
        Need::new(permission, Place::Own)
    }

    /// `permission` for the files in the open Project's folder.
    pub fn project(permission: Permission) -> Need {
        Need::new(permission, Place::Project)
    }

    /// The same, its file by an absolute path: one that a Command keeps as it is given, such
    /// as a Project Library's, is relative till here.
    pub(crate) fn placed(mut self, places: &Places) -> Need {
        if let Place::Path(path) = &mut self.place {
            *path = places.place(path);
        }
        self
    }

    /// Reading the file each of `names` gives in `params`, where given.
    pub fn reads(params: &Value, names: &[&str]) -> Vec<Need> {
        Need::paths(Permission::FileRead, params, names)
    }

    /// Writing the file each of `names` gives in `params`, where given.
    pub fn writes(params: &Value, names: &[&str]) -> Vec<Need> {
        Need::paths(Permission::FileWrite, params, names)
    }

    /// Reading each file in the list or map `name` of `params`.
    pub fn reads_each(params: &Value, name: &str) -> Vec<Need> {
        let read = |path: &Value| {
            let place = Place::Path(path.as_str()?.into());
            Some(Need::new(Permission::FileRead, place))
        };
        match params.get(name) {
            Some(Value::Array(paths)) => paths.iter().filter_map(read).collect(),
            Some(Value::Object(paths)) => paths.values().filter_map(read).collect(),
            _ => Vec::new(),
        }
    }

    fn paths(permission: Permission, params: &Value, names: &[&str]) -> Vec<Need> {
        (names.iter())
            .filter_map(|name| params.get(name)?.as_str())
            .map(|path| Need::new(permission, Place::Path(path.into())))
            .collect()
    }

    /// What a Command of `kind` needs unless it says otherwise: a file Command writes its
    /// `path`, or REDA's own files; an edit or a query that takes a `path` reads it.
    pub fn of_kind(kind: Kind, params: &Value) -> Vec<Need> {
        match kind {
            Kind::View => Vec::new(),
            Kind::File => match Need::writes(params, &["path"]) {
                needs if needs.is_empty() => vec![Need::new(Permission::FileWrite, Place::Own)],
                needs => needs,
            },
            Kind::Query | Kind::Edit => {
                let own = match kind {
                    Kind::Query => Permission::Read,
                    _ => Permission::DraftEdit,
                };
                let mut needs = vec![Need::new(own, Place::Own)];
                needs.extend(Need::reads(params, &["path"]));
                needs
            }
        }
    }
}

/// How long a grant lasts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GrantScope {
    /// One run. A run that fails without having done anything leaves it.
    Once,
    /// Until this REDA closes.
    Session,
    /// Always, for one Project.
    Project,
    /// Always.
    Policy,
}

/// One grant, or a request for one ([`Authority::grant`] fills in what it decides).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub id: Uuid,
    /// The agent's name; every agent when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    pub permission: Permission,
    pub scope: GrantScope,
    /// The Project a `project` grant is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Uuid>,
    /// Only these Commands; any when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
    /// Only files in these folders; anywhere when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<PathBuf>,
    /// Only the candidate with this digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<String>,
    /// When it was given; left out for one REDA starts with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted: Option<String>,
    /// REDA starts with it, until it is revoked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub built_in: bool,
}

/// One run in the local audit history. It names what was done and to what, never the
/// params: those may quote a design or a prompt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuditEntry {
    pub time: String,
    pub actor: String,
    /// `gui`, `cli` or `mcp`.
    pub source: String,
    pub command: String,
    pub outcome: AuditOutcome,
    /// What it needed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<Permission>,
    /// The grants it ran under.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<Uuid>,
    /// The open Project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Uuid>,
    /// The files and folders it named.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PathBuf>,
    /// The objects it created, changed or deleted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected: Vec<Uuid>,
    /// The hash of what it changed, before and after: the changed Documents for an edit,
    /// the files it named for a file Command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    Done,
    Failed,
    /// It had no permission, and did not run.
    Denied,
}

/// What the caller of `permission.list` may see.
#[derive(Clone, Debug, Default)]
pub struct Granted {
    /// Who asks.
    pub actor: String,
    pub administrator: bool,
    pub grants: Vec<Grant>,
    pub history: Vec<AuditEntry>,
}

/// Who is running Commands, and what they may do.
pub trait Authority {
    /// Allows a run of `command` that needs `needs`, or says which grant is missing. Asked
    /// before anything happens.
    fn authorize(&self, command: &str, needs: &[Need]) -> Result<(), CommandError>;

    /// The grants and the newest `history` audit entries the caller may see: an agent its
    /// own, the administrator everyone's.
    fn granted(&self, history: usize) -> Result<Granted, CommandError>;

    /// Gives `grant`. Only the administrator can.
    fn grant(&self, grant: Grant, now: Timestamp) -> Result<Grant, CommandError>;

    /// Takes the grant `id` back and returns it. Only the administrator can.
    fn revoke(&self, id: Uuid) -> Result<Grant, CommandError>;
}

/// Lets everything run and keeps no grants: for tools that preview an edit, and tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct Unrestricted;

impl Authority for Unrestricted {
    fn authorize(&self, _: &str, _: &[Need]) -> Result<(), CommandError> {
        Ok(())
    }

    fn granted(&self, _: usize) -> Result<Granted, CommandError> {
        Ok(Granted::default())
    }

    fn grant(&self, _: Grant, _: Timestamp) -> Result<Grant, CommandError> {
        Err(CommandError::unavailable("this session keeps no grants"))
    }

    fn revoke(&self, _: Uuid) -> Result<Grant, CommandError> {
        Err(CommandError::unavailable("this session keeps no grants"))
    }
}

/// `path` with links and `..` resolved, whether or not it exists yet, so a grant for a folder
/// can't be stretched by a path that leads out of it. A link that leads to no file yet is
/// followed too: writing to it makes that file.
pub fn real_path(path: &Path) -> PathBuf {
    /// Where the system gives up on a circle of links, too.
    const LINKS: usize = 40;
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut left: Vec<PathBuf> = parts(&absolute);
    let mut real = PathBuf::new();
    let mut links = 0;
    while let Some(part) = left.pop() {
        if part == Path::new("..") {
            real.pop();
            continue;
        }
        real.push(&part);
        if links < LINKS
            && let Ok(target) = std::fs::read_link(&real)
        {
            links += 1;
            real.pop();
            left.extend(parts(&target));
        }
    }
    // The folder as the file system spells it, where that takes any case.
    let there = real
        .ancestors()
        .find_map(|a| Some((a.canonicalize().ok()?, a)));
    match there {
        Some((spelled, a)) => match real.strip_prefix(a) {
            Ok(rest) if rest.as_os_str().is_empty() => spelled,
            Ok(rest) => spelled.join(rest),
            Err(_) => real,
        },
        None => real,
    }
}

/// The parts of `path`, the last first.
fn parts(path: &Path) -> Vec<PathBuf> {
    (path.components().rev())
        .map(|part| PathBuf::from(part.as_os_str()))
        .collect()
}

/// The JSON pointer of the first private key or credential in `value`, if any. Command
/// data is kept in the Journal and may be exported, so neither belongs there.
/// `named` also looks at the names of fields, not only for keys in the PEM form.
pub fn secret_in(value: &Value, named: bool) -> Option<String> {
    const NAMES: &[&str] = &[
        "password",
        "passwd",
        "passphrase",
        "secret",
        "client_secret",
        "api_key",
        "apikey",
        "access_token",
        "auth_token",
        "private_key",
        "credential",
        "credentials",
    ];
    match value {
        Value::String(text) => {
            let pem = text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----");
            pem.then(String::new)
        }
        Value::Array(items) => (items.iter().enumerate())
            .find_map(|(i, item)| Some(format!("/{i}{}", secret_in(item, named)?))),
        Value::Object(fields) => fields.iter().find_map(|(key, item)| {
            let plain = key.to_lowercase().replace(['-', ' '], "_");
            let named_so = named
                && NAMES.contains(&plain.as_str())
                && item.as_str().is_some_and(|text| !text.is_empty());
            let below = match named_so {
                true => String::new(),
                false => secret_in(item, named)?,
            };
            let key = key.replace('~', "~0").replace('/', "~1");
            Some(format!("/{key}{below}"))
        }),
        _ => None,
    }
}
