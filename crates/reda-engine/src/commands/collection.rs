//! `library.collection.*`: Library collections.

use std::path::{Path, PathBuf};

use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Permission, Registry};
use reda_model::Uuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::collection::{
    COLLECTION_EXTENSION, Definition, Lock, Report, Selection, build, inputs, install, locked,
    read_lock, remove, select, verify, write_lock,
};
use crate::fs::write_atomic;
use crate::logo::artwork;

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(CollectionLock);
    registry.add(CollectionBuild);
    registry.add(CollectionVerify);
    registry.add(CollectionRemove);
    register_detachable(registry);
}

/// The Commands here that a front end may run on a thread of their own.
pub(crate) fn register_detachable(registry: &mut Registry) {
    registry.add(CollectionInstall);
}

/// Selects the Parts of `definition` from `libraries`, and what a lock of them says now.
fn chosen(
    definition: &Path,
    libraries: &[PathBuf],
    logos: Option<&Path>,
    version: &str,
) -> Result<(Definition, Selection, Lock), CommandError> {
    let definition = Definition::read(definition).map_err(CommandError::rejected)?;
    let inputs = inputs(libraries).map_err(CommandError::rejected)?;
    let mut selection = select(&definition, inputs).map_err(CommandError::rejected)?;
    // With logos off the store isn't even looked at.
    if definition.logos {
        let folder = logos.ok_or_else(|| {
            CommandError::invalid_params(
                "/logos",
                "the definition turns logos on, so give the folder they are kept in",
            )
        })?;
        let artwork = artwork(folder).map_err(CommandError::rejected)?;
        selection = (selection.with_logos(artwork)).map_err(CommandError::rejected)?;
    }
    let lock = locked(&definition, &selection, version).map_err(CommandError::rejected)?;
    Ok((definition, selection, lock))
}

pub struct CollectionLock;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionLockParams {
    /// The collection's definition, a `.redacollection.json`: which Parts go in.
    pub definition: PathBuf,
    /// The lock file to write.
    pub lock: PathBuf,
    /// The folders of the editable Libraries the Parts come from, each resolved with
    /// `library.resolve` before.
    pub libraries: Vec<PathBuf>,
    /// The folder of manufacturers' logos, with its `removed.json`. Needed, and read, only
    /// when the definition turns logos on.
    #[serde(default)]
    pub logos: Option<PathBuf>,
}

/// What a lock pins.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CollectionLocked {
    pub collection: Uuid,
    /// How many Parts go in.
    pub parts: usize,
    /// How many records they need, themselves too.
    pub records: usize,
    /// The digest of the lock file.
    pub digest: String,
    /// Whether the file was written: one that says the same already is left alone.
    pub written: bool,
    /// What differs from the lock that was there.
    pub differences: Vec<String>,
}

impl Command for CollectionLock {
    const META: Meta = Meta {
        id: "library.collection.lock",
        title: "Lock Library Collection…",
        description: "Works out which Parts of some editable Libraries go into a Library \
                      collection, by the collection's `definition`, and writes the list to \
                      `lock` with the digest of everything a build takes. The same Libraries \
                      and definition always give the same lock, wherever they are. Refuses a \
                      definition that matches no Part, that names a Library, family or Part \
                      which isn't there, or that leaves out what a chosen Part needs; the \
                      lock then stays as it was.",
        category: "library",
        icon: "library_add",
        kind: Kind::File,
    };
    type Params = CollectionLockParams;
    type Output = CollectionLocked;

    fn paths(&self) -> &'static [&'static str] {
        &["definition", "lock", "libraries", "logos"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = Need::reads(params, &["definition", "logos"]);
        needs.extend(Need::reads_each(params, "libraries"));
        needs.extend(Need::writes(params, &["lock"]));
        needs
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: CollectionLockParams,
    ) -> Result<CollectionLocked, CommandError> {
        let (definition, _, lock) = chosen(
            &p.definition,
            &p.libraries,
            p.logos.as_deref(),
            cx.version(),
        )?;
        let bytes = write_lock(&lock);
        let before = std::fs::read(&p.lock).ok();
        let written = before.as_ref() != Some(&bytes);
        let differences = match before.as_deref().filter(|_| written) {
            Some(before) => match read_lock(before) {
                Ok(before) => before.differences(&lock),
                Err(why) => vec![format!("the lock that was there {why}")],
            },
            None => Vec::new(),
        };
        if written {
            write_atomic(&p.lock, &bytes).map_err(|e| {
                CommandError::rejected(format!("{} can't be written: {e}", p.lock.display()))
            })?;
        }
        Ok(CollectionLocked {
            collection: definition.id,
            parts: lock.parts.len(),
            records: lock.records,
            digest: lock.digest(),
            written,
            differences,
        })
    }
}

pub struct CollectionBuild;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionBuildParams {
    /// The collection's definition.
    pub definition: PathBuf,
    /// The lock that `library.collection.lock` wrote for it.
    pub lock: PathBuf,
    /// The folders of the editable Libraries the Parts come from.
    pub libraries: Vec<PathBuf>,
    /// The folder of manufacturers' logos, as `library.collection.lock` takes it.
    #[serde(default)]
    pub logos: Option<PathBuf>,
    /// The `.redacollection` to write. One that is there is replaced once the new one is
    /// whole and checked.
    pub output: PathBuf,
}

/// The most differences from a lock that a message lists.
const DIFFERENCES: usize = 20;

impl Command for CollectionBuild {
    const META: Meta = Meta {
        id: "library.collection.build",
        title: "Build Library Collection…",
        description: "Builds a Library in one read-only file from the Parts that `lock` names: \
                      their Symbols, Footprints, Models, print rules and Materials, and an \
                      index to search them without opening a Model. The same lock always \
                      gives the same bytes. Refuses to start when a Library, the definition \
                      or a tool isn't as it was locked, and says what differs. No datasheet, \
                      photo, STEP file or script can go in, and manufacturers' logos only \
                      when the definition turns them on. The file is read back and \
                      checked before it takes the place of the one that was there.",
        category: "library",
        icon: "library_add",
        kind: Kind::File,
    };
    type Params = CollectionBuildParams;
    type Output = Report;

    fn paths(&self) -> &'static [&'static str] {
        &["definition", "lock", "libraries", "logos", "output"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = Need::reads(params, &["definition", "lock", "logos"]);
        needs.extend(Need::reads_each(params, "libraries"));
        needs.extend(Need::writes(params, &["output"]));
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: CollectionBuildParams) -> Result<Report, CommandError> {
        if (p.output.extension()).is_none_or(|e| e != COLLECTION_EXTENSION) {
            return Err(CommandError::invalid_params(
                "/output",
                format!("the file must be called .{COLLECTION_EXTENSION}"),
            ));
        }
        let said = |why: String| CommandError::rejected(format!("{}: {why}", p.lock.display()));
        let lock = std::fs::read(&p.lock).map_err(|e| said(format!("can't be read: {e}")))?;
        let lock = read_lock(&lock).map_err(said)?;
        let (definition, selection, now) = chosen(
            &p.definition,
            &p.libraries,
            p.logos.as_deref(),
            cx.version(),
        )?;
        let mut differences = lock.differences(&now);
        if !differences.is_empty() {
            let more = differences.len().saturating_sub(DIFFERENCES);
            differences.truncate(DIFFERENCES);
            if more > 0 {
                differences.push(format!("and {more} more"));
            }
            return Err(CommandError::rejected(format!(
                "{} is out of date, so nothing was built. Look at what changed, then lock \
                 again: {}",
                p.lock.display(),
                differences.join("; ")
            )));
        }
        build(&selection, &definition, &lock, &p.output, &|done, of| {
            cx.progress(done as f64, Some(of as f64), "Packing");
            cx.check_cancelled()
        })
    }
}

pub struct CollectionVerify;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionVerifyParams {
    /// The `.redacollection` to check.
    pub file: PathBuf,
}

impl Command for CollectionVerify {
    const META: Meta = Meta {
        id: "library.collection.verify",
        title: "Check Library Collection…",
        description: "Reads all of a Library collection and checks it: every digest and \
                      length, that each record has all it needs, that the index lists the \
                      Parts as they are, and that no datasheet, photo, STEP file or script is \
                      in it. Returns what the file holds and its digest.",
        category: "library",
        icon: "find",
        kind: Kind::File,
    };
    type Params = CollectionVerifyParams;
    type Output = Report;

    fn paths(&self) -> &'static [&'static str] {
        &["file"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        Need::reads(params, &["file"])
    }

    fn run(
        &self,
        _cx: &mut Context<'_>,
        p: CollectionVerifyParams,
    ) -> Result<Report, CommandError> {
        verify(&p.file)
            .map_err(|why| CommandError::rejected(format!("{}: {why}", p.file.display())))
    }
}

pub struct CollectionInstall;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionInstallParams {
    /// The `.redacollection` to use.
    pub file: PathBuf,
}

impl Command for CollectionInstall {
    const META: Meta = Meta {
        id: "library.collection.install",
        title: "Use Own Library File…",
        description: "Uses a Library collection that you built or were given in place of the \
                      one that ships with REDA. The file is copied into REDA's data folder and \
                      checked as `library.collection.verify` does. Only then does it take the \
                      place of the Library in use, in one step, so that one stays when the \
                      file is damaged, foreign or the run is stopped. The file you gave isn't \
                      needed afterwards. Projects don't change.",
        category: "library",
        icon: "library_add",
        kind: Kind::File,
    };
    type Params = CollectionInstallParams;
    type Output = Report;

    fn paths(&self) -> &'static [&'static str] {
        &["file"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = Need::reads(params, &["file"]);
        needs.push(Need::own(Permission::Installation));
        needs
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: CollectionInstallParams,
    ) -> Result<Report, CommandError> {
        let dirs = super::preferences::user_dirs(cx)?;
        install(&dirs, &p.file, &|| cx.check_cancelled())
    }
}

pub struct CollectionRemove;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CollectionRemoveParams {}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CollectionRemoved {
    /// Whether there was a file of your own.
    pub removed: bool,
}

impl Command for CollectionRemove {
    const META: Meta = Meta {
        id: "library.collection.remove",
        title: "Use Built-in Library File",
        description: "Goes back to the Library collection that ships with REDA: removes the \
                      copy that `library.collection.install` made. Projects don't change.",
        category: "library",
        icon: "undo",
        kind: Kind::File,
    };
    type Params = CollectionRemoveParams;
    type Output = CollectionRemoved;

    fn needs(&self, _params: &Value) -> Vec<Need> {
        vec![Need::own(Permission::Installation)]
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        _: CollectionRemoveParams,
    ) -> Result<CollectionRemoved, CommandError> {
        let dirs = super::preferences::user_dirs(cx)?;
        let removed = remove(&dirs)?;
        Ok(CollectionRemoved { removed })
    }
}
