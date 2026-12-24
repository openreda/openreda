//! Finding the starter Library folder that ships with REDA: `REDA_STARTER_LIBRARY`, else
//! where the packages put it, else, in a
//! build that is not a release, the repo's own `library/starter`. The Library collection
//! that ships with REDA is found the same way, beside that folder.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The environment variable naming the starter Library folder; empty means none.
pub const REDA_STARTER_LIBRARY: &str = "REDA_STARTER_LIBRARY";

/// Where the starter Library sits inside a package's resources, as in the repo.
const SHIPPED: &str = "library/starter";

/// The environment variable naming the Library collection; empty means none.
pub const REDA_COLLECTION: &str = "REDA_COLLECTION";

/// Where the Library collection sits inside a package's resources.
const COLLECTION: &str = "library/REDA.redacollection";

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

/// The Library collection for this process, found as [`discover`] finds the starter Library:
/// `REDA_COLLECTION`, else `library/REDA.redacollection` of the package or the checkout.
pub fn discover_collection() -> Option<PathBuf> {
    let variable = std::env::var_os(REDA_COLLECTION);
    let exe = std::env::current_exe().ok();
    find(COLLECTION, variable, exe, CHECKOUT.map(Path::new))
}

/// The starter Library folder given `REDA_STARTER_LIBRARY` and the executable's path. A
/// set variable wins (empty: no starter Library). Otherwise the first existing folder of
/// the [`shipped`] ones and, unless this is a release build, the repo's `library/starter`;
/// `None` when there is none.
pub fn resolve(variable: Option<OsString>, exe: Option<PathBuf>) -> Option<PathBuf> {
    find(SHIPPED, variable, exe, CHECKOUT.map(Path::new))
}

fn find(
    what: &str,
    variable: Option<OsString>,
    exe: Option<PathBuf>,
    checkout: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(folder) = variable {
        return (!folder.is_empty()).then(|| PathBuf::from(folder));
    }
    let mut candidates: Vec<PathBuf> = (exe.iter()).flat_map(|exe| shipped(what, exe)).collect();
    // The `reda` that `app.cli.install` links into /usr/local/bin: macOS names the link.
    if let Some(real) = exe.and_then(|exe| exe.canonicalize().ok()) {
        candidates.extend(shipped(what, &real));
    }
    candidates.extend(checkout.map(|repo| repo.join(what)));
    candidates.into_iter().find(|path| path.exists())
}

/// Where each package puts `what` it ships, from its executable `exe`: beside it (the
/// Windows installer and the plain archives), `Contents/Resources` of a macOS app, and
/// `usr/lib/reda-app` of a `.deb` or an AppImage, whose executables are in `usr/bin`.
fn shipped(what: &str, exe: &Path) -> Vec<PathBuf> {
    let Some(dir) = exe.parent() else {
        return Vec::new();
    };
    let mut folders = vec![dir.join(what)];
    if let Some(up) = dir.parent() {
        folders.push(up.join("Resources").join(what));
        folders.push(up.join("lib/reda-app").join(what));
    }
    folders
}
