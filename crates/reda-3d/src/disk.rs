//! A cache folder, of meshes or of proofs: one file an entry, named by its key. A file is
//! written whole under another name and then renamed, so nobody reads half of one, whichever
//! process writes it. The least recently used go when the limit is passed. A file's time is when it was last used. Nothing
//! here fails loudly: a folder that can't be read or written keeps nothing.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

/// What a file is called until it is whole.
const UNFINISHED: &str = "part";
/// How old an unfinished one is before it counts as left behind by a crash.
const ABANDONED: Duration = Duration::from_secs(60 * 60);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a cache folder holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stored {
    pub entries: u64,
    pub bytes: u64,
}

#[derive(Debug)]
pub struct Folder {
    path: PathBuf,
    /// What its entries' names end in.
    extension: &'static str,
    /// The most bytes it may hold.
    limit: AtomicU64,
    /// How many bytes it holds, as far as this process knows; `None` before the first look.
    /// Held while files are removed, so two threads don't count one twice.
    held: Mutex<Option<u64>>,
    /// Numbers the unfinished files of this process.
    next: AtomicU64,
}

struct File {
    path: PathBuf,
    bytes: u64,
    used: SystemTime,
}

impl Folder {
    /// The folder `path` of files with this `extension`. Without a `limit` nothing is ever
    /// removed for room, and so nobody notes when a file was used.
    pub fn new(path: &Path, extension: &'static str, limit: Option<u64>) -> Folder {
        let limit = limit.unwrap_or(u64::MAX);
        Folder {
            path: path.to_owned(),
            extension,
            limit: AtomicU64::new(limit),
            held: Mutex::new(None),
            next: AtomicU64::new(0),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn set_limit(&self, limit: u64) {
        if self.limit.swap(limit, Ordering::Relaxed) > limit {
            self.evict(&mut locked(&self.held));
        }
    }

    fn file(&self, key: &str) -> PathBuf {
        self.path.join(format!("{key}.{}", self.extension))
    }

    /// `key`'s file, noted as used now.
    pub fn read(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.file(key);
        let bytes = fs::read(&path).ok()?;
        if self.limit.load(Ordering::Relaxed) == u64::MAX {
            return Some(bytes);
        }
        // Only a write handle may set the time; a read-only folder keeps the old one.
        if let Ok(file) = fs::OpenOptions::new().write(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some(bytes)
    }

    pub fn remove(&self, key: &str) {
        let mut held = locked(&self.held);
        let path = self.file(key);
        let bytes = fs::metadata(&path).map_or(0, |m| m.len());
        if fs::remove_file(&path).is_ok()
            && let Some(held) = &mut *held
        {
            *held = held.saturating_sub(bytes);
        }
    }

    /// Keeps `bytes` for `key`, unless they alone are over the limit.
    pub fn write(&self, key: &str, bytes: &[u8]) {
        let long = bytes.len() as u64;
        if long > self.limit.load(Ordering::Relaxed) {
            // What was kept under a higher limit goes all the same.
            self.evict(&mut locked(&self.held));
            return;
        }
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let unfinished = self.path.join(format!(
            "{}.{}.{number}.{UNFINISHED}",
            key,
            std::process::id()
        ));
        let path = self.file(key);
        let mut held = locked(&self.held);
        let before = fs::metadata(&path).map_or(0, |m| m.len());
        let written = fs::create_dir_all(&self.path)
            .and_then(|()| fs::write(&unfinished, bytes))
            .and_then(|()| fs::rename(&unfinished, &path));
        if written.is_err() {
            let _ = fs::remove_file(&unfinished);
            return;
        }
        if let Some(held) = &mut *held {
            *held = held.saturating_sub(before) + long;
        }
        self.evict(&mut held);
    }

    /// Removes the least recently used files until the rest are within the limit. The folder
    /// is only looked through when it may be over it.
    fn evict(&self, held: &mut Option<u64>) {
        let limit = self.limit.load(Ordering::Relaxed);
        if held.is_some_and(|held| held <= limit) {
            return;
        }
        // Another process may have written or removed some since.
        let mut files = self.files();
        let mut bytes: u64 = files.iter().map(|f| f.bytes).sum();
        files.sort_by(|a, b| (a.used, &a.path).cmp(&(b.used, &b.path)));
        for file in files {
            if bytes <= limit {
                break;
            }
            if fs::remove_file(&file.path).is_ok() {
                bytes -= file.bytes;
            }
        }
        *held = Some(bytes);
    }

    /// The entries there are. Clears away what a crash left unfinished.
    fn files(&self) -> Vec<File> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.path).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(data) = entry.metadata() else {
                continue;
            };
            let used = data.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            match path.extension().and_then(|e| e.to_str()) {
                Some(e) if e == self.extension && data.is_file() => out.push(File {
                    path,
                    bytes: data.len(),
                    used,
                }),
                Some(UNFINISHED) if used.elapsed().is_ok_and(|age| age > ABANDONED) => {
                    let _ = fs::remove_file(path);
                }
                _ => {}
            }
        }
        out
    }

    /// Removes every entry whose key `keep` says no to.
    pub fn retain(&self, keep: &dyn Fn(&str) -> bool) {
        let mut held = locked(&self.held);
        *held = None;
        for file in self.files() {
            let key = file.path.file_stem().and_then(|key| key.to_str());
            if key.is_some_and(|key| !keep(key)) {
                let _ = fs::remove_file(&file.path);
            }
        }
    }

    pub fn stored(&self) -> Stored {
        let files = self.files();
        Stored {
            entries: files.len() as u64,
            bytes: files.iter().map(|f| f.bytes).sum(),
        }
    }

    /// Removes every entry and says what they were. Stops at the first that won't go.
    pub fn clear(&self) -> io::Result<Stored> {
        let mut held = locked(&self.held);
        *held = None;
        let mut gone = Stored::default();
        for file in self.files() {
            match fs::remove_file(&file.path) {
                Ok(()) => {
                    gone.entries += 1;
                    gone.bytes += file.bytes;
                }
                // Another process was quicker.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        *held = Some(0);
        Ok(gone)
    }
}
