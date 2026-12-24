//! Files that more than one REDA changes: a lock beside each, waited for a while and never
//! without end, or a REDA that hangs would hang the others.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
use std::time::{Duration, Instant};

use reda_command::CommandError;
use serde::Serialize;

/// How long to wait for another REDA.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 60 } else { 10_000 });

/// Another REDA still had the lock when the wait was over.
#[derive(Debug)]
pub(crate) struct Busy;

/// The file at `path` to lock, made when it isn't there and `create` says so.
pub(crate) fn open(path: &Path, create: bool) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    (options.write(true).create(create).truncate(false)).open(path)
}

/// Locks `file` once no one else has it, for as long as it is open. `None` on a file system
/// without locks, as some network ones are: nothing keeps another REDA out there.
pub(crate) fn wait(file: File) -> Result<Option<File>, Busy> {
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if started.elapsed() < PATIENCE => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(TryLockError::WouldBlock) => return Err(Busy),
            Err(TryLockError::Error(_)) => return Ok(None),
        }
    }
}

/// Changes what the JSON file at `path` holds, as `read` gives it, with no other REDA in
/// between. It is written only when it changed; its folder is made.
pub(crate) fn change_json<S: Serialize, T>(
    path: &Path,
    read: impl FnOnce() -> Result<S, CommandError>,
    change: impl FnOnce(&mut S) -> T,
) -> Result<T, CommandError> {
    let failed =
        |e: std::io::Error| CommandError::internal(format!("writing {}: {e}", path.display()));
    let text = |held: &S| -> Result<Vec<u8>, CommandError> {
        let mut bytes = serde_json::to_vec_pretty(held)
            .map_err(|e| CommandError::internal(format!("{}: {e}", path.display())))?;
        bytes.push(b'\n');
        Ok(bytes)
    };
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    let lock = open(&path.with_extension("lock"), true).map_err(failed)?;
    let _held = wait(lock).map_err(|Busy| {
        CommandError::unavailable(format!(
            "another REDA is changing {}; try again",
            path.display()
        ))
    })?;
    let mut held = read()?;
    let before = text(&held)?;
    let out = change(&mut held);
    let after = text(&held)?;
    if after != before {
        super::write_atomic(path, &after).map_err(failed)?;
    }
    Ok(out)
}
