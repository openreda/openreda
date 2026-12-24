//! The Library collection that the user put in place of the built-in one.
//!
//! It is a copy with a fixed name in REDA's data folder. A new one is copied beside it,
//! read back and checked, and takes its place in one step, so the last one stays in use
//! when anything goes wrong before that, also when REDA is stopped.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reda_command::{CommandError, UserDirs};

use super::read::{Collection, Report, verify};

/// The copy's name, in `library/` of the data folder.
const NAME: &str = "own.redacollection";

/// How a copy that isn't checked yet ends.
const PART: &str = ".part";

/// How old a copy is that a stopped REDA left behind.
const LEFT_BEHIND: Duration = Duration::from_secs(24 * 60 * 60);

/// Where the user's own Library collection is, whether or not there is one.
pub(crate) fn own_file(dirs: &UserDirs) -> PathBuf {
    dirs.data.join("library").join(NAME)
}

/// Puts a copy of `file` in place of the user's own Library collection, once all of the
/// copy is checked. `go_on` stops it with an error.
pub(crate) fn install(
    dirs: &UserDirs,
    file: &Path,
    go_on: &dyn Fn() -> Result<(), CommandError>,
) -> Result<Report, CommandError> {
    let refused = |why: String| CommandError::rejected(format!("{}: {why}", file.display()));
    let io = |e: std::io::Error| refused(format!("it can't be copied: {e}"));
    // A foreign file is refused before any of it is copied.
    Collection::open(file).map_err(refused)?;
    let own = own_file(dirs);
    let folder = own.parent().expect("it is in a folder");
    std::fs::create_dir_all(folder).map_err(io)?;
    clean(folder);
    let copy = folder.join(format!("{NAME}.{}{PART}", crate::fs::process_id()));
    let installed = (|| {
        let mut from = File::open(file).map_err(io)?;
        let mut to = File::create(&copy).map_err(io)?;
        let mut some = vec![0; 1 << 20];
        loop {
            go_on()?;
            match from.read(&mut some).map_err(io)? {
                0 => break,
                n => to.write_all(&some[..n]).map_err(io)?,
            }
        }
        to.sync_all().map_err(io)?;
        drop(to);
        // The copy, since the file itself may change meanwhile.
        let report = verify(&copy).map_err(refused)?;
        go_on()?;
        std::fs::rename(&copy, &own).map_err(io)?;
        Ok(report)
    })();
    if installed.is_err() {
        let _ = std::fs::remove_file(&copy);
    }
    installed
}

/// Takes the user's own Library collection away, so that the built-in one is used again.
/// Whether there was one.
pub(crate) fn remove(dirs: &UserDirs) -> Result<bool, CommandError> {
    let own = own_file(dirs);
    match std::fs::remove_file(&own) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(CommandError::rejected(format!(
            "{} can't be removed: {e}",
            own.display()
        ))),
    }
}

/// Removes the copies that a stopped REDA left in `folder`.
fn clean(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(NAME)
            && entry.file_name().to_string_lossy().ends_with(PART);
        let age = (entry.metadata().and_then(|m| m.modified()).ok()).and_then(|t| t.elapsed().ok());
        if ours && age.is_some_and(|age| age > LEFT_BEHIND) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
