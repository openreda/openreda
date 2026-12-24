//! `.reda/proved/`: the shapes of one Library that this checker has proved, so that a Library
//! of thousands isn't proved again for a change to one.
//! [`reda_3d::Proofs`] keeps them, here
//! and in the user's cache folder, where a board that has the same shapes finds them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use reda_3d::{Faces, Footings};
use reda_command::{CommandError, Context, Signals};
use reda_model::Uuid;
use reda_package::{Issue, Package, PackageFiles};

pub(crate) use reda_3d::Did;
pub(super) use reda_3d::How;

use super::files;

/// Where the proofs are, below the Library's folder.
pub(super) const PROVED: &str = ".reda/proved";

/// What a run of the checks is given besides what it checks.
#[derive(Clone, Debug, Default)]
pub struct Tools {
    /// Who hears how far it is, and may stop it.
    pub signals: Signals,
    /// The user's proofs, which every Library and board shares.
    pub proofs: reda_3d::Proofs,
}

impl Tools {
    /// Those of the Command that runs in `cx`.
    pub fn of(cx: &Context<'_>) -> Tools {
        Tools {
            signals: cx.signals().clone(),
            proofs: crate::mesh_cache::proofs(cx.user_dirs()),
        }
    }

    /// Why a run came to nothing: `why`, unless it was cancelled.
    pub fn refused(&self, why: String) -> CommandError {
        match self.signals.cancel.is_cancelled() {
            true => CommandError::cancelled(),
            false => CommandError::rejected(why),
        }
    }
}

/// A shape that was read and proved, now or before.
pub(super) struct Proved {
    pub package: Package,
    /// Whether its geometry was proved, so that the faces and footings are known.
    pub whole: bool,
    pub faces: Faces,
    /// Where its contacts meet the board.
    pub footings: Footings,
}

/// The proofs of one Library, for one run.
pub(super) struct Proofs {
    /// Where the Library has its own, unless that isn't a folder of it.
    folder: Option<PathBuf>,
    kept: reda_3d::Proofs,
    how: How,
    pub signals: Signals,
    /// How many steps of the phase under way are done.
    done: AtomicUsize,
    /// The digests of the packages read since.
    used: Mutex<BTreeSet<String>>,
    /// What was done for each shape read since.
    log: Mutex<BTreeMap<Uuid, Did>>,
}

/// A part of a run, and which part of its whole progress, in percent, that is.
#[derive(Clone, Copy)]
pub(super) enum Phase {
    Models,
    Parts,
}

impl Phase {
    fn span(self) -> (f64, f64, &'static str) {
        match self {
            Phase::Models => (0.0, 70.0, "Checking Models"),
            Phase::Parts => (70.0, 95.0, "Checking Parts"),
        }
    }
}

impl Proofs {
    /// The proofs of the Library at `root`, and the user's. New ones are kept in the Library
    /// too with `keep`.
    pub fn of(root: &Path, keep: bool, tools: &Tools) -> Proofs {
        let folder = files::below(root, PROVED).ok();
        let kept = match &folder {
            Some(folder) => tools.proofs.after(folder, keep),
            None => tools.proofs.clone(),
        };
        Proofs {
            folder,
            kept,
            how: How::default(),
            signals: tools.signals.clone(),
            done: AtomicUsize::new(0),
            used: Mutex::default(),
            log: Mutex::default(),
        }
    }

    pub fn how(mut self, how: How) -> Proofs {
        self.how = how;
        self
    }

    /// The proofs themselves, for whoever reads a Model otherwise.
    pub fn kept(&self) -> &reda_3d::Proofs {
        &self.kept
    }

    /// What was done for each shape read so far.
    pub fn log(&self) -> BTreeMap<Uuid, Did> {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Whether the run was asked to stop. What it found until then is no result.
    pub fn is_stopped(&self) -> bool {
        self.signals.cancel.is_cancelled()
    }

    /// Starts a phase.
    pub fn start(&self, phase: Phase) {
        self.done.store(0, Ordering::Relaxed);
        let (from, _, what) = phase.span();
        self.signals.report(from, Some(100.0), what);
    }

    /// Says that one more of the `all` steps of the phase is done.
    pub fn step(&self, phase: Phase, all: usize) {
        let done = self.done.fetch_add(1, Ordering::Relaxed) + 1;
        // A Library has tens of thousands of Parts; a hundred reports are enough.
        if all > 100 && !done.is_multiple_of(all / 100) {
            return;
        }
        let (from, to, what) = phase.span();
        let part = done.min(all) as f64 / all.max(1) as f64;
        let message = format!("{what}: {done} of {all}");
        (self.signals).report(from + (to - from) * part, Some(100.0), &message);
    }

    /// Reads and checks the package `files`, proving its shape unless that was done. The
    /// issues are all that [`reda_package::read`] gives, and the solids that run into each
    /// other.
    pub fn read(&self, files: PackageFiles) -> (Option<Proved>, Vec<Issue>) {
        let read = self.kept.read(files, self.how, true);
        let Some(package) = read.package else {
            return (None, read.issues);
        };
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        used.insert(package.revision.clone());
        let id = package.manifest.id;
        (self.log.lock().unwrap_or_else(|e| e.into_inner())).insert(id, read.did);
        let findings = read.findings.unwrap_or_default();
        let proved = Proved {
            whole: read.did != Did::Skipped,
            package,
            faces: findings.faces,
            footings: findings.footings,
        };
        (Some(proved), read.issues)
    }

    /// Removes the Library's proofs that weren't used, which are of shapes it no longer has.
    pub fn tidy(&self) {
        let used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(folder) = &self.folder {
            reda_3d::Proofs::tidy(folder, &used);
        }
    }
}

/// Why print on a shape can't be drawn or checked yet, each reason once.
pub(super) fn unprintable(shape: &Proved) -> BTreeSet<String> {
    let why = shape.faces.values().filter_map(|f| f.as_ref().err());
    why.map(ToString::to_string).collect()
}
