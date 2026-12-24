//! What a run adds to the audit history besides who and which grant: the objects it
//! touched, and the hash of what it changed before and after.
//!
//! Recorded are the runs of agents that change something or were denied, and the user's own
//! changes to the grants. Never the params, nor an error's text: both may quote the design.

use std::path::{Path, PathBuf};

use reda_command::permission::{Permission, Place};
use reda_command::{CommandError, Kind, Places};
use reda_model::{Project, Scope, Uuid};
use serde_json::Value;

use crate::Engine;
use crate::permissions::RunAuthority;
use crate::recovery::hash;

/// The largest file hashed: an export can be far larger than what is worth waiting for.
const HASHED_BYTES: u64 = 64 << 20;

/// What there was before a run.
pub(crate) enum Audit {
    /// Only a denial is recorded.
    Denied,
    /// An edit, with the Project before it.
    Edit(Option<Box<Project>>),
    /// A file Command, with the files it names and their hash before.
    File(Vec<PathBuf>, Option<String>),
}

impl Audit {
    pub fn before(engine: &Engine, administrator: bool, id: &str, params: &Value) -> Audit {
        let base = id.split(':').next().unwrap_or(id);
        let kind = engine.registry().get(base).map(|meta| meta.kind);
        let grants = base.starts_with("permission.");
        match kind {
            Some(Kind::File) if grants => Audit::File(Vec::new(), None),
            _ if administrator => Audit::Denied,
            // Which Documents it changes is known only afterwards.
            Some(Kind::Edit) => Audit::Edit(engine.project().cloned().map(Box::new)),
            Some(Kind::File) => {
                let places = Places::of(engine.session());
                let files: Vec<PathBuf> =
                    (engine.registry().needs(id, params, &places).into_iter())
                        .filter(|need| need.permission == Permission::FileWrite)
                        .filter_map(|need| match need.place {
                            Place::Path(path) => Some(path),
                            _ => None,
                        })
                        .collect();
                let before = hash_files(&files);
                Audit::File(files, before)
            }
            _ => Audit::Denied,
        }
    }

    pub fn after(
        self,
        engine: &Engine,
        authority: &RunAuthority<'_>,
        id: &str,
        outcome: &Result<Value, CommandError>,
    ) {
        let denied = authority.denied();
        if matches!(self, Audit::Denied) && !denied {
            return;
        }
        let mut entry = authority.entry(id, engine.now(), outcome.is_err());
        match (self, outcome) {
            _ if denied => {}
            (Audit::Edit(before), Ok(out)) => {
                let changes = out["changes"].as_object();
                let scopes: Vec<Scope> = (changes.into_iter().flat_map(|c| c.keys()))
                    .filter_map(|key| match key.as_str() {
                        "project" => Some(Scope::Project),
                        key => key.parse().ok().map(Scope::Document),
                    })
                    .collect();
                entry.affected = (changes.into_iter().flat_map(|c| c.values()))
                    .flat_map(|summary| ["created", "modified", "deleted"].map(|k| &summary[k]))
                    .flat_map(|uuids| uuids.as_array().into_iter().flatten())
                    .filter_map(|uuid| uuid.as_str()?.parse::<Uuid>().ok())
                    .collect();
                entry.before = before.and_then(|project| hash_scopes(&project, &scopes));
                entry.after = (engine.project()).and_then(|p| hash_scopes(p, &scopes));
            }
            (Audit::File(files, before), _) => {
                entry.before = before;
                entry.after = hash_files(&files);
            }
            _ => {}
        }
        authority.record(entry);
    }
}

fn hash_scopes(project: &Project, scopes: &[Scope]) -> Option<String> {
    let mut hashes = String::new();
    for scope in scopes {
        hashes += &hash(&crate::store::encode_scope(project, *scope)?);
    }
    one(hashes, scopes.len())
}

fn hash_files(files: &[PathBuf]) -> Option<String> {
    let read = |path: &PathBuf| -> Option<Vec<u8>> {
        let small = |path: &Path| {
            std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= HASHED_BYTES)
        };
        small(path).then(|| std::fs::read(path).ok())?
    };
    let hashes: Vec<String> = files.iter().filter_map(read).map(|b| hash(&b)).collect();
    one(hashes.concat(), hashes.len())
}

/// The one hash there is, or the hash of all of them.
fn one(hashes: String, count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some(hashes),
        _ => Some(hash(hashes.as_bytes())),
    }
}
