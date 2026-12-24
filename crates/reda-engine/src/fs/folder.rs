//! Replacing a folder whole. It takes two renames, so REDA can be stopped between them with
//! nothing in the folder's place; [`recover`] puts that right.

use std::io::{Error, Result};
use std::path::Path;

/// Puts back what a stopped [`swap`] had moved to `aside`. No one else may be swapping the
/// folder now, or this could undo it halfway.
pub(crate) fn recover(place: &Path, aside: &Path) -> Result<()> {
    match !place.exists() && aside.is_dir() {
        true => std::fs::rename(aside, place),
        false => Ok(()),
    }
}

/// Puts the folder `staged` in `place`, and removes what was there. That waits at `aside`
/// in between, and is put back when this fails.
pub(crate) fn swap(staged: &Path, place: &Path, aside: &Path) -> Result<()> {
    // On the disk for good, where that can be asked for.
    let settle = || place.parent().map_or(Ok(()), super::sync_folder);
    recover(place, aside)?;
    if !place.exists() {
        std::fs::rename(staged, place)?;
        return settle();
    }
    // One left by a stopped run, after the new one was in its place.
    if aside.exists() {
        std::fs::remove_dir_all(aside)?;
    }
    std::fs::rename(place, aside)?;
    std::fs::rename(staged, place).inspect_err(|_| {
        let _ = std::fs::rename(aside, place);
    })?;
    // The old one goes only once the new one is there for good.
    settle()?;
    let _ = std::fs::remove_dir_all(aside);
    Ok(())
}

/// Copies the files of `from` that `own` doesn't claim into `to`, at the same paths. `own`
/// gets a path within `from`, its steps parted by `/`. A folder with something that is
/// claimed in it is only made in `to` for the rest of it.
pub(crate) fn carry_over(from: &Path, to: &Path, own: &dyn Fn(&str) -> bool) -> Result<()> {
    carry(from, to, "", own)
}

fn carry(from: &Path, to: &Path, within: &str, own: &dyn Fn(&str) -> bool) -> Result<()> {
    let mut entries = std::fs::read_dir(from)?.collect::<Result<Vec<_>>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    let empty = entries.is_empty();
    if empty && !within.is_empty() {
        std::fs::create_dir_all(to)?;
    }
    for entry in entries {
        let name = entry.file_name();
        let path = match within {
            "" => name.to_string_lossy().into_owned(),
            _ => format!("{within}/{}", name.to_string_lossy()),
        };
        let (source, target) = (entry.path(), to.join(&name));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            carry(&source, &target, &path, own)?;
        } else if !own(&path) {
            std::fs::create_dir_all(to)?;
            if target.symlink_metadata().is_ok() {
                let why = format!("{} would be written over", source.display());
                return Err(Error::other(why));
            }
            match kind.is_symlink() {
                true => link(&source, &target)?,
                false => std::fs::copy(&source, &target).map(|_| ())?,
            }
        }
    }
    Ok(())
}

/// The same link at `target` as at `source`.
#[cfg(unix)]
fn link(source: &Path, target: &Path) -> Result<()> {
    std::os::unix::fs::symlink(std::fs::read_link(source)?, target)
}

/// Making a link takes special rights on Windows, so its file is copied.
#[cfg(not(unix))]
fn link(source: &Path, target: &Path) -> Result<()> {
    std::fs::copy(source, target).map(|_| ())
}
