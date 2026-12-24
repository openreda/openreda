//! Disk writes. Every file REDA writes goes through a temp file and a rename, at once
//! ([`write_atomic`]) or, for the files it keeps for itself, by the front end's
//! [`FileWriter`](reda_command::FileWriter) ([`write`], read back with [`read`]).

use std::io::Write;
use std::path::{Path, PathBuf};

use reda_command::Files;

pub(crate) mod folder;
pub(crate) mod lock;

/// Writes `bytes` to `path` by writing a temp file beside it and renaming it into place,
/// so a crash never leaves a half-written file. The temp file is removed on failure.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other(format!("{} has no file name", path.display())))?;
    let mut temp_name = std::ffi::OsString::from(".");
    temp_name.push(name);
    temp_name.push(format!(".{}.tmp", process_id()));
    let temp = path.with_file_name(temp_name);

    let result = (|| {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Makes the content of `files`, which were just written, last through a power cut. Many at
/// once take little longer than one, as the disk writes them together.
pub(crate) fn flush(files: &[PathBuf]) -> std::io::Result<()> {
    many_at_once(files, |path| {
        // Windows flushes only a file opened to write.
        (std::fs::OpenOptions::new().write(true).open(path))?.sync_all()
    })
}

/// [`sync_folder`] for each of `folders`.
pub(crate) fn sync_folders(folders: &[PathBuf]) -> std::io::Result<()> {
    many_at_once(folders, sync_folder)
}

/// Makes the names in `folder` last through a power cut. Windows has no such call, and
/// writes them in order itself.
pub(crate) fn sync_folder(folder: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(folder)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = folder;
    Ok(())
}

fn many_at_once(
    paths: &[PathBuf],
    sync: impl Fn(&Path) -> std::io::Result<()> + Sync,
) -> std::io::Result<()> {
    const AT_ONCE: usize = 16;
    let sync = |paths: &[PathBuf]| paths.iter().try_for_each(|path| sync(path));
    if paths.len() < 4 {
        return sync(paths);
    }
    std::thread::scope(|scope| {
        let threads: Vec<_> = (paths.chunks(paths.len().div_ceil(AT_ONCE)))
            .map(|paths| scope.spawn(|| sync(paths)))
            .collect();
        threads.into_iter().try_for_each(|t| {
            t.join()
                .unwrap_or_else(|_| Err(std::io::Error::other("flushing failed")))
        })
    })
}

/// The folder in `folder` where REDA keeps its working files, made when it isn't there and
/// hidden from Git. One that is a link is refused: what goes on there would go on elsewhere.
pub(crate) fn state_folder(folder: &Path) -> std::io::Result<PathBuf> {
    let state = folder.join(".reda");
    if crate::resolve::files::is_link(&state) {
        return Err(std::io::Error::other(
            "it is a link, and REDA keeps its working files in the folder itself; put a \
             folder there instead",
        ));
    }
    std::fs::create_dir_all(&state)?;
    let ignore =
        (std::fs::OpenOptions::new().write(true).create_new(true)).open(state.join(".gitignore"));
    match ignore {
        Ok(mut file) => file.write_all(b"*\n")?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    Ok(state)
}

/// Writes `bytes` to `path`, creating its folder: handed to the writer in `files` when there
/// is one, which reports a failure itself, else done with [`write_atomic`] on return.
pub fn write(files: &Files, path: &Path, bytes: Vec<u8>) -> std::io::Result<()> {
    match files.writer() {
        Some(writer) => {
            writer.write(path, bytes);
            Ok(())
        }
        None => write_in_folder(path, &bytes),
    }
}

/// [`write_atomic`], creating the folder first.
pub fn write_in_folder(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    write_atomic(path, bytes)
}

/// The newest content of `path`: what the writer in `files` has yet to write, else the file.
pub fn read(files: &Files, path: &Path) -> std::io::Result<Vec<u8>> {
    match files.writer().and_then(|w| w.unwritten(path)) {
        Some(bytes) => Ok(bytes.to_vec()),
        None => std::fs::read(path),
    }
}

/// [`read`] for a text file.
pub fn read_to_string(files: &Files, path: &Path) -> std::io::Result<String> {
    String::from_utf8(read(files, path)?)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// This process's id, for temp file names; 0 on wasm32, whose `std` has no process ids.
pub(crate) fn process_id() -> u32 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::process::id()
    }
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
}

/// A path as the user should read it: Windows' verbatim prefix (`\\?\C:\…`, which
/// `std::fs::canonicalize` returns there and which lets paths past the legacy 260-character
/// limit through) is dropped, so `\\?\C:\Work\Demo` shows as `C:\Work\Demo` and
/// `\\?\UNC\server\share\Demo` as `\\server\share\Demo`. Other paths show as they are.
pub fn display_path(path: &Path) -> String {
    display_text(&path.display().to_string())
}

fn display_text(text: &str) -> String {
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    match text.strip_prefix(r"\\?\") {
        // Only a drive path: other verbatim forms (`\\?\Volume{…}`) have no plain spelling.
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        _ => text.to_owned(),
    }
}
