//! Reading below one folder and nowhere else: a path that climbs out, or goes through a
//! link, is refused rather than followed.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The largest record or resource read.
const LIMIT: u64 = 64 << 20;

/// The largest manifest of an accepted state read. It has a row for every record, about
/// 110 MB for 100,000 Parts.
pub(crate) const MANIFEST_LIMIT: u64 = 1 << 30;

/// The file `relative` names below `root`, when that is what it does.
pub(crate) fn below(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = place(root, relative)?;
    match is_link(&path) {
        true => Err(through_a_link(relative)),
        false => Ok(path),
    }
}

/// [`below`], for whoever puts another file there or takes it away: what is there now may
/// itself be a link, but no folder on the way is one.
pub(crate) fn place(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let mut path = root.to_owned();
    let mut steps = relative.split('/').peekable();
    while let Some(step) = steps.next() {
        if matches!(step, "" | "." | "..") || step.contains(['\\', ':', '\0']) {
            return Err(format!("{relative:?} isn't a path below the folder"));
        }
        path.push(step);
        if steps.peek().is_some() && is_link(&path) {
            return Err(through_a_link(relative));
        }
    }
    Ok(path)
}

fn through_a_link(relative: &str) -> String {
    format!("{relative:?} goes through a link, which isn't followed")
}

pub(crate) fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// The bytes of `relative` below `root`; `None` when there is no such file.
pub(crate) fn read(root: &Path, relative: &str) -> Result<Option<Vec<u8>>, String> {
    read_up_to(root, relative, LIMIT)
}

/// [`read`], of a file with at most `limit` bytes.
pub(crate) fn read_up_to(
    root: &Path,
    relative: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, String> {
    let path = below(root, relative)?;
    let failed = |e: std::io::Error| match e.kind() {
        ErrorKind::NotFound => Ok(None),
        _ => Err(format!("{relative} can't be read: {e}")),
    };
    match std::fs::metadata(&path) {
        Err(e) => return failed(e),
        Ok(m) if m.len() > limit => {
            return Err(format!("{relative} is over {} MiB", limit >> 20));
        }
        Ok(_) => {}
    }
    std::fs::read(&path).map(Some).or_else(failed)
}

/// The names in the folder `relative` below `root`, sorted; none when there is no such
/// folder.
pub(crate) fn names(root: &Path, relative: &str) -> Result<Vec<String>, String> {
    let entries = match std::fs::read_dir(below(root, relative)?) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{relative} can't be listed: {e}")),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("{relative} can't be listed: {e}"))?;
        out.push(entry.file_name().to_string_lossy().into_owned());
    }
    out.sort();
    Ok(out)
}

/// Every file below the folder `relative`, by its path within it.
pub(crate) fn tree(root: &Path, relative: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for name in names(root, relative)? {
        let path = format!("{relative}/{name}");
        match below(root, &path)?.is_dir() {
            true => (tree(root, &path)?.into_iter()).for_each(|f| out.push(format!("{name}/{f}"))),
            false => out.push(name),
        }
    }
    Ok(out)
}
