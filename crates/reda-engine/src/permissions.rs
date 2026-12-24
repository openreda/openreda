//! Who may run what.
//!
//! The person at the app is the administrator: their Commands run, and only they give and
//! take grants. Everyone else, the CLI, an MCP client, an agent bridged to the app, is an
//! agent, and each run needs a grant for every permission its Command asks for. No param,
//! environment variable or claim over the bridge makes a caller the administrator:
//! [`Engine::run`](crate::Engine::run) on the app's own engine does, and nothing else.
//!
//! Grants are kept in `permissions.json` in the data folder, session ones in memory. REDA
//! starts with [`built_in`] ones for what every agent could do in v0.4, which can be
//! revoked like any other. A file that can't be read allows nothing.
//!
//! This keeps honest programs within what they were given and shows what they did. It is no
//! sandbox: a program running as the same user can write the user's files without REDA.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use reda_command::permission::{
    AuditEntry, AuditOutcome, Authority, Grant, GrantScope, Granted, Need, Permission, Place,
    real_path,
};
use reda_command::{CommandError, ErrorCode, Places, Timestamp, UserDirs};
use reda_model::Uuid;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::fs::lock::change_json;
use crate::journal::Source;

/// The grants, in the data folder.
pub const GRANTS: &str = "permissions.json";
/// The audit history, one [`AuditEntry`] a line, in the data folder.
pub const AUDIT: &str = "audit.jsonl";
/// The history before [`AUDIT`], which takes its place when that is full.
const AUDIT_BEFORE: &str = "audit.1.jsonl";
/// How large [`AUDIT`] grows.
const AUDIT_BYTES: u64 = 4 << 20;
/// How many audit entries a session without a data folder keeps.
const AUDIT_ENTRIES: usize = 1_000;

/// An agent that runs Commands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Actor {
    /// The name it gives itself.
    pub name: String,
    pub source: Source,
}

impl Actor {
    pub fn new(name: impl Into<String>, source: Source) -> Actor {
        Actor {
            name: name.into(),
            source,
        }
    }
}

/// What every agent may do until it is revoked: what it could do in v0.4.
pub fn built_in() -> [Grant; 4] {
    [
        (Permission::Read, 1),
        (Permission::DraftEdit, 2),
        (Permission::FileRead, 3),
        (Permission::FileWrite, 4),
    ]
    .map(|(permission, n)| Grant {
        id: format!("00000000-0000-4000-8000-00009e2a170{n}")
            .parse()
            .expect("a UUID"),
        actor: None,
        permission,
        scope: GrantScope::Policy,
        project: None,
        commands: Vec::new(),
        roots: Vec::new(),
        candidate: None,
        granted: None,
        built_in: true,
    })
}

/// `permissions.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    grants: Vec<Grant>,
    /// The built-in grants taken back.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    revoked: BTreeSet<Uuid>,
}

impl Stored {
    fn read(file: &Path) -> Result<Stored, CommandError> {
        let unreadable = |why: String| {
            let mut error = CommandError::rejected(format!(
                "{} can't be read, so it allows nothing: {why}",
                file.display()
            ));
            error.details = Some(json!({ "diagnostic": "permission.unreadable" }));
            error
        };
        match std::fs::read(file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| unreadable(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Stored::default()),
            Err(e) => Err(unreadable(e.to_string())),
        }
    }

    fn all(&self) -> impl Iterator<Item = Grant> + '_ {
        (built_in().into_iter())
            .filter(|g| !self.revoked.contains(&g.id))
            .chain(self.grants.iter().cloned())
    }

    fn take(&mut self, id: Uuid) -> Option<Grant> {
        if let Some(i) = self.grants.iter().position(|g| g.id == id) {
            return Some(self.grants.remove(i));
        }
        let grant = built_in().into_iter().find(|g| g.id == id)?;
        self.revoked.insert(id).then_some(grant)
    }
}

/// What a session keeps itself.
#[derive(Debug, Default)]
pub(crate) struct Memory {
    /// Session grants.
    session: Vec<Grant>,
    /// All the rest, for a session without a data folder.
    stored: Stored,
    history: Vec<AuditEntry>,
}

/// What one run used.
#[derive(Default)]
struct Used {
    /// One-use grants taken out for this run.
    reserved: Vec<Grant>,
    grants: BTreeSet<Uuid>,
    needs: Vec<Need>,
    denied: bool,
}

/// The [`Authority`] of one run.
pub(crate) struct RunAuthority<'a> {
    pub actor: &'a Actor,
    /// The person at the app runs it.
    pub administrator: bool,
    pub dirs: Option<UserDirs>,
    /// The open Project and its folder.
    pub project: Option<Uuid>,
    pub location: Option<PathBuf>,
    memory: &'a RefCell<Memory>,
    used: RefCell<Used>,
}

impl<'a> RunAuthority<'a> {
    pub fn new(
        actor: &'a Actor,
        administrator: bool,
        memory: &'a RefCell<Memory>,
    ) -> RunAuthority<'a> {
        RunAuthority {
            actor,
            administrator,
            dirs: None,
            project: None,
            location: None,
            memory,
            used: RefCell::default(),
        }
    }

    fn stored(&self) -> Result<Stored, CommandError> {
        match &self.dirs {
            Some(dirs) => Stored::read(&dirs.data.join(GRANTS)),
            None => Ok(self.memory.borrow().stored.clone()),
        }
    }

    /// Changes the stored grants: on disk with no other REDA in between.
    fn update<T>(&self, change: impl FnOnce(&mut Stored) -> T) -> Result<T, CommandError> {
        let Some(dirs) = &self.dirs else {
            return Ok(change(&mut self.memory.borrow_mut().stored));
        };
        let file = dirs.data.join(GRANTS);
        // Without locks on this file system two programs could still use one grant at once.
        change_json(&file, || Stored::read(&file), change)
    }

    /// Where `need` is, with links and `..` followed: the place itself first, then the link
    /// that writing there would replace.
    fn places(&self, need: &Need) -> Vec<PathBuf> {
        let writes = need.permission == Permission::FileWrite;
        match &need.place {
            Place::Own => Vec::new(),
            Place::Project => self
                .location
                .as_deref()
                .map(real_path)
                .into_iter()
                .collect(),
            Place::Path(path) => {
                let mut places = Places::in_folder(self.location.clone()).written(path);
                places.truncate(if writes { 2 } else { 1 });
                places
            }
        }
    }

    fn place(&self, need: &Need) -> Option<PathBuf> {
        self.places(need).into_iter().next()
    }

    fn covers(&self, grant: &Grant, command: &str, need: &Need) -> bool {
        let inside = |place: &PathBuf| grant.roots.iter().any(|root| place.starts_with(root));
        let covered = || {
            let places = self.places(need);
            !places.is_empty() && places.iter().all(inside)
        };
        grant.permission == need.permission
            && (grant.actor.as_ref()).is_none_or(|name| *name == self.actor.name)
            && (grant.scope != GrantScope::Project
                || (grant.project.is_some() && grant.project == self.project))
            && (grant.commands.is_empty() || grant.commands.iter().any(|c| c == command))
            && (grant.roots.is_empty() || covered())
            && match (&grant.candidate, &need.candidate) {
                (Some(granted), needed) => Some(granted) == needed.as_ref(),
                // One approval is for the one candidate the administrator looked at, and a
                // program is only ever started by a grant for that very program.
                (None, Some(_)) => {
                    grant.scope != GrantScope::Once && grant.permission != Permission::GeneratorRun
                }
                (None, None) => true,
            }
    }

    /// Whether `need` is for REDA's own state, where the grants and the history are: no
    /// grant covers that.
    fn protected(&self, need: &Need) -> bool {
        let Some(dirs) = &self.dirs else {
            return false;
        };
        need.permission == Permission::FileWrite && {
            let data = real_path(&dirs.data);
            self.places(need).iter().any(|p| p.starts_with(&data))
        }
    }

    fn missing(&self, command: &str, need: &Need) -> CommandError {
        let permission = need.permission.id();
        let place = self.place(need);
        let at = match &place {
            Some(place) => format!(" at {}", place.display()),
            None => String::new(),
        };
        let mut details = json!({
            "diagnostic": "permission.required",
            "permission": permission,
            "actor": self.actor.name,
            "command": command,
        });
        if let Some(place) = place {
            details["place"] = json!(place);
        }
        if let Some(candidate) = &need.candidate {
            details["candidate"] = json!(candidate);
        }
        let mut error = CommandError::rejected(format!(
            "{} has no grant for {permission}{at}, which {command} needs. Only the user can \
             give one, in the REDA app under Preferences > Agents",
            self.actor.name
        ));
        error.details = Some(details);
        error
    }

    fn administrator(&self) -> Result<(), CommandError> {
        if self.administrator {
            return Ok(());
        }
        self.used.borrow_mut().denied = true;
        let mut error = CommandError::rejected(
            "only the user can give or take grants, in the REDA app under Preferences > Agents",
        );
        error.details = Some(json!({ "diagnostic": "permission.administrator_required" }));
        Err(error)
    }

    /// Takes a one-use grant out, so that no other run has it. `false` when one already did.
    fn reserve(&self, grant: &Grant) -> Result<bool, CommandError> {
        let taken = self.update(|stored| stored.take(grant.id).is_some())?;
        if taken {
            self.used.borrow_mut().reserved.push(grant.clone());
        }
        Ok(taken)
    }

    fn allow(&self, command: &str, need: &Need) -> Result<(), CommandError> {
        if self.protected(need) {
            return Err(self.missing(command, need));
        }
        let reserved = (self.used.borrow().reserved.iter())
            .find(|g| self.covers(g, command, need))
            .map(|g| g.id);
        if let Some(id) = reserved {
            self.used.borrow_mut().grants.insert(id);
            return Ok(());
        }
        let stored = self.stored()?;
        let session = self.memory.borrow().session.clone();
        let mut covering: Vec<Grant> = (stored.all().chain(session))
            .filter(|g| self.covers(g, command, need))
            .collect();
        // A one-use grant is spent only when nothing else would do.
        covering.sort_by_key(|g| g.scope == GrantScope::Once);
        for grant in covering {
            if grant.scope != GrantScope::Once || self.reserve(&grant)? {
                self.used.borrow_mut().grants.insert(grant.id);
                return Ok(());
            }
        }
        Err(self.missing(command, need))
    }

    /// Settles the run: a one-use grant is spent by a run that did something, or may have,
    /// and given back by one that was refused or rolled back.
    pub fn finish(&self, error: Option<&CommandError>) {
        let reserved = std::mem::take(&mut self.used.borrow_mut().reserved);
        let nothing_done = error.is_some_and(|e| e.code != ErrorCode::Internal);
        if nothing_done && !reserved.is_empty() {
            // If this can't be written the grant is lost, which is the safe way round.
            let _ = self.update(|stored| stored.grants.extend(reserved));
        }
    }

    /// The history entry of the run, but for what it changed.
    pub fn entry(&self, command: &str, now: Timestamp, failed: bool) -> AuditEntry {
        let used = self.used.borrow();
        let mut permissions: Vec<Permission> = used.needs.iter().map(|n| n.permission).collect();
        permissions.sort();
        permissions.dedup();
        let mut files: Vec<PathBuf> = (used.needs.iter())
            .filter(|need| matches!(need.place, Place::Path(_)))
            .filter_map(|need| self.place(need))
            .collect();
        files.sort();
        files.dedup();
        AuditEntry {
            time: now.utc(),
            actor: self.actor.name.clone(),
            source: self.actor.source.label().to_lowercase(),
            command: command.to_owned(),
            outcome: match (used.denied, failed) {
                (true, _) => AuditOutcome::Denied,
                (false, true) => AuditOutcome::Failed,
                (false, false) => AuditOutcome::Done,
            },
            permissions,
            grants: used.grants.iter().copied().collect(),
            project: self.project,
            files,
            affected: Vec::new(),
            before: None,
            after: None,
        }
    }

    /// Whether the run was refused for want of a grant.
    pub fn denied(&self) -> bool {
        self.used.borrow().denied
    }

    /// Adds `entry` to the history.
    pub fn record(&self, entry: AuditEntry) {
        let Some(dirs) = &self.dirs else {
            let mut memory = self.memory.borrow_mut();
            if memory.history.len() == AUDIT_ENTRIES {
                memory.history.remove(0);
            }
            memory.history.push(entry);
            return;
        };
        let file = dirs.data.join(AUDIT);
        let mut line = serde_json::to_vec(&entry).expect("an entry is plain data");
        line.push(b'\n');
        // A history that can't be written does not stop the work it is about.
        let _ = (|| {
            std::fs::create_dir_all(&dirs.data)?;
            if std::fs::metadata(&file).is_ok_and(|m| m.len() >= AUDIT_BYTES) {
                std::fs::rename(&file, dirs.data.join(AUDIT_BEFORE))?;
            }
            let mut options = std::fs::OpenOptions::new();
            // In one write, so entries of two programs don't mix.
            (options.create(true).append(true).open(&file)?).write_all(&line)
        })();
    }

    fn history(&self, count: usize) -> Vec<AuditEntry> {
        let mine = |e: &AuditEntry| self.administrator || e.actor == self.actor.name;
        let Some(dirs) = &self.dirs else {
            let memory = self.memory.borrow();
            let newest = memory.history.iter().rev().filter(|e| mine(e));
            return newest.take(count).cloned().collect();
        };
        let mut out = Vec::new();
        for name in [AUDIT, AUDIT_BEFORE] {
            if out.len() >= count {
                break;
            }
            let text = std::fs::read(dirs.data.join(name)).unwrap_or_default();
            let entries = (text.rsplit(|b| *b == b'\n'))
                // A line cut short, or one of a later REDA, is passed over.
                .filter_map(|line| serde_json::from_slice(line).ok())
                .filter(|e| mine(e));
            out.extend(entries.take(count - out.len()));
        }
        out
    }
}

impl Authority for RunAuthority<'_> {
    fn authorize(&self, command: &str, needs: &[Need]) -> Result<(), CommandError> {
        {
            let mut used = self.used.borrow_mut();
            for need in needs {
                if !used.needs.contains(need) {
                    used.needs.push(need.clone());
                }
            }
        }
        if self.administrator {
            return Ok(());
        }
        for need in needs {
            if let Err(error) = self.allow(command, need) {
                self.used.borrow_mut().denied = true;
                return Err(error);
            }
        }
        Ok(())
    }

    fn granted(&self, history: usize) -> Result<Granted, CommandError> {
        let mine = |g: &Grant| {
            self.administrator || g.actor.as_ref().is_none_or(|name| *name == self.actor.name)
        };
        let session = self.memory.borrow().session.clone();
        Ok(Granted {
            actor: self.actor.name.clone(),
            administrator: self.administrator,
            grants: (self.stored()?.all().chain(session)).filter(mine).collect(),
            history: self.history(history),
        })
    }

    fn grant(&self, mut grant: Grant, now: Timestamp) -> Result<Grant, CommandError> {
        self.administrator()?;
        grant.built_in = false;
        grant.granted = Some(now.utc());
        grant.project = None;
        if grant.scope == GrantScope::Project {
            grant.project = Some(self.project.ok_or_else(|| {
                CommandError::unavailable("a grant for a Project needs that Project open")
            })?);
        }
        for root in &mut grant.roots {
            *root = real_path(root);
        }
        match grant.scope {
            GrantScope::Session => self.memory.borrow_mut().session.push(grant.clone()),
            _ => self.update(|stored| stored.grants.push(grant.clone()))?,
        }
        Ok(grant)
    }

    fn revoke(&self, id: Uuid) -> Result<Grant, CommandError> {
        self.administrator()?;
        let mut memory = self.memory.borrow_mut();
        if let Some(i) = memory.session.iter().position(|g| g.id == id) {
            return Ok(memory.session.remove(i));
        }
        drop(memory);
        (self.update(|stored| stored.take(id))?)
            .ok_or_else(|| CommandError::not_found(format!("no grant {id}")))
    }
}
