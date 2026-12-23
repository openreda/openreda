//! Finding the starter Library folder that ships with REDA: `REDA_STARTER_LIBRARY`, else
//! where the packages put it, else, in a
//! build that is not a release, the repo's own `library/starter`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The environment variable naming the starter Library folder; empty means none.
pub const REDA_STARTER_LIBRARY: &str = "REDA_STARTER_LIBRARY";

/// Where the starter Library sits inside a package's resources, as in the repo.
const SHIPPED: &str = "library/starter";

/// The repo this was built from, for a build run from a checkout. A release build
/// (`REDA_RELEASE=1`, set by the release workflow) has none: a package that lacks the folder
/// must not find one on the machine that built it.
const CHECKOUT: Option<&str> = match option_env!("REDA_RELEASE") {
    Some(set) if matches!(set.as_bytes(), b"1") => None,
    _ => Some(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")),
};

/// The starter Library for this process: [`resolve`] with `REDA_STARTER_LIBRARY` and the
/// running executable.
pub fn discover() -> Option<PathBuf> {
    resolve(
        std::env::var_os(REDA_STARTER_LIBRARY),
        std::env::current_exe().ok(),
    )
}

/// The starter Library folder given `REDA_STARTER_LIBRARY` and the executable's path. A
/// set variable wins (empty: no starter Library). Otherwise the first existing folder of
/// the [`shipped`] ones and, unless this is a release build, the repo's `library/starter`;
/// `None` when there is none.
pub fn resolve(variable: Option<OsString>, exe: Option<PathBuf>) -> Option<PathBuf> {
    find(variable, exe, CHECKOUT.map(Path::new))
}

fn find(
    variable: Option<OsString>,
    exe: Option<PathBuf>,
    checkout: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(folder) = variable {
        return (!folder.is_empty()).then(|| PathBuf::from(folder));
    }
    let mut candidates: Vec<PathBuf> = exe.iter().flat_map(|exe| shipped(exe)).collect();
    // The `reda` that `app.cli.install` links into /usr/local/bin: macOS names the link.
    if let Some(real) = exe.and_then(|exe| exe.canonicalize().ok()) {
        candidates.extend(shipped(&real));
    }
    candidates.extend(checkout.map(|repo| repo.join(SHIPPED)));
    candidates.into_iter().find(|folder| folder.is_dir())
}

/// Where each package puts the starter Library, from its executable `exe`: beside it (the
/// Windows installer and the plain archives), `Contents/Resources` of a macOS app, and
/// `usr/lib/reda-app` of a `.deb` or an AppImage, whose executables are in `usr/bin`.
fn shipped(exe: &Path) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else {
        return Vec::new();
    };
    let mut folders = vec![dir.join(SHIPPED)];
    if let Some(up) = dir.parent() {
        folders.push(up.join("Resources").join(SHIPPED));
        folders.push(up.join("lib/reda-app").join(SHIPPED));
    }
    folders
}
