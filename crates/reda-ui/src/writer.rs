//! The one background thread that writes the files REDA keeps for itself, so the window
//! never waits on the disk: `view.json`, `state.json`, `preferences.toml`, the Zone fill
//! caches, the bridge's instance file, Recovery Snapshots and the Journal mirror.
//!
//! - **In order:** jobs run one at a time, in the order they were sent.
//! - **Newest only:** content sent for a file ([`FileWriter::write`]) replaces content of
//!   that file still waiting.
//! - **Read back:** until content is on disk, [`FileWriter::unwritten`] gives it, and
//!   `reda_engine::fs::read` asks there first. So reading a file back needs no wait.
//! - **Closing:** the window closes at once, and the process stays until everything sent is
//!   on disk, at most [`CLOSE_LIMIT`] ([`run`](crate::run)). A disk that hangs for longer
//!   loses what still waits, never the file that was there: each is replaced by a rename.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use reda_engine::command::{FileWriter, Files};

/// The longest the process outlives its window to finish writing. One small write has been
/// seen to take 86 s on a busy hard disk.
pub const CLOSE_LIMIT: Duration = Duration::from_secs(120);

/// A job that failed: the file or folder it was for, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    pub path: PathBuf,
    pub error: String,
}

enum Work {
    /// The whole new content of the job's file.
    Content(Arc<[u8]>),
    /// Anything else, on the job's file or folder.
    Run(Box<dyn FnOnce() -> std::io::Result<()> + Send>),
}

struct Job {
    path: PathBuf,
    work: Work,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Job>,
    /// The file or folder of the job running, and its content when it is a file's.
    running: Option<(PathBuf, Option<Arc<[u8]>>)>,
    failed: Vec<Failed>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
}

/// The background writer. The clones share one thread; the last one dropped waits for what
/// was sent, as [`Writer::wait`] does.
#[derive(Clone, Debug)]
pub struct Writer(Arc<Owner>);

#[derive(Debug)]
struct Owner(Arc<Shared>);

impl Default for Writer {
    fn default() -> Writer {
        Writer::new()
    }
}

impl Writer {
    pub fn new() -> Writer {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("reda-writer".into())
            .spawn(move || worker.work())
            .expect("the writer thread starts");
        Writer(Arc::new(Owner(shared)))
    }

    /// This writer for the engine's files. It does not keep the writer open: what is sent
    /// after the last [`Writer`] is gone is written at once, by the sender.
    pub fn files(&self) -> Files {
        Files::new(self.0.0.clone())
    }

    /// Takes `bytes` as the newest content of `path` ([`FileWriter::write`]).
    pub fn write(&self, path: &Path, bytes: Vec<u8>) {
        self.0.0.write(path, bytes);
    }

    /// Runs `job` on the writer's thread after everything sent before it. `path` is the
    /// file or folder it changes, for [`Writer::wait_for`] and [`Writer::take_failed`].
    pub fn send(
        &self,
        path: impl Into<PathBuf>,
        job: impl FnOnce() -> std::io::Result<()> + Send + 'static,
    ) {
        let mut queue = self.0.0.lock();
        queue.waiting.push_back(Job {
            path: path.into(),
            work: Work::Run(Box::new(job)),
        });
        self.0.0.changed.notify_all();
    }

    /// Waits until everything sent is done, at most `limit`; returns whether it is.
    pub fn wait(&self, limit: Duration) -> bool {
        self.0.0.wait_while(limit, |_| true)
    }

    /// Waits until every job on `path`, on what is in it or on a folder holding it is done,
    /// at most [`CLOSE_LIMIT`]. Returns at once when there is none.
    pub fn wait_for(&self, path: &Path) {
        (self.0.0).wait_while(CLOSE_LIMIT, |p| p.starts_with(path) || path.starts_with(p));
    }

    /// The jobs that failed since the last call, oldest first.
    pub fn take_failed(&self) -> Vec<Failed> {
        std::mem::take(&mut self.0.0.lock().failed)
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.wait_while(CLOSE_LIMIT, |_| true);
        self.0.lock().closed = true;
        self.0.changed.notify_all();
    }
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let queue = self.lock();
        let waiting: Vec<&Path> = queue.waiting.iter().map(|j| j.path.as_path()).collect();
        f.debug_struct("Writer")
            .field("running", &queue.running.as_ref().map(|(p, _)| p))
            .field("waiting", &waiting)
            .finish()
    }
}

impl FileWriter for Shared {
    fn write(&self, path: &Path, bytes: Vec<u8>) {
        let mut queue = self.lock();
        if queue.closed {
            drop(queue);
            if let Err(e) = reda_engine::fs::write_in_folder(path, &bytes) {
                self.fail(path.to_path_buf(), e.to_string());
            }
            return;
        }
        // The newest content goes last, so it stays behind jobs sent since the older.
        (queue.waiting).retain(|j| !(matches!(j.work, Work::Content(_)) && j.path == path));
        queue.waiting.push_back(Job {
            path: path.to_path_buf(),
            work: Work::Content(bytes.into()),
        });
        self.changed.notify_all();
    }

    fn unwritten(&self, path: &Path) -> Option<Arc<[u8]>> {
        let queue = self.lock();
        let waiting = queue.waiting.iter().rev().find_map(|j| match &j.work {
            Work::Content(bytes) if j.path == path => Some(bytes.clone()),
            _ => None,
        });
        waiting.or_else(|| match &queue.running {
            Some((p, Some(bytes))) if p == path => Some(bytes.clone()),
            _ => None,
        })
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn fail(&self, path: PathBuf, error: String) {
        self.lock().failed.push(Failed { path, error });
    }

    /// Waits while a job on a path `on` picks waits or runs, at most `limit`; returns
    /// whether there is none left.
    fn wait_while(&self, limit: Duration, on: impl Fn(&Path) -> bool) -> bool {
        let until = Instant::now() + limit;
        let mut queue = self.lock();
        loop {
            let busy = queue.running.as_ref().is_some_and(|(p, _)| on(p))
                || queue.waiting.iter().any(|j| on(&j.path));
            if !busy {
                return true;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            queue = self
                .changed
                .wait_timeout(queue, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// The thread: runs the jobs until the writer is closed and none is left.
    fn work(&self) {
        let mut queue = self.lock();
        loop {
            let Some(job) = queue.waiting.pop_front() else {
                if queue.closed {
                    return;
                }
                queue = (self.changed.wait(queue)).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let Job { path, work } = job;
            let content = match &work {
                Work::Content(bytes) => Some(bytes.clone()),
                Work::Run(_) => None,
            };
            queue.running = Some((path.clone(), content));
            drop(queue);
            // A job that panics must not leave the jobs behind it, and whoever waits for
            // them, waiting.
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match work {
                Work::Content(bytes) => reda_engine::fs::write_in_folder(&path, &bytes),
                Work::Run(job) => job(),
            }));
            let error = match done {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e.to_string()),
                Err(_) => Some("the write stopped unexpectedly".to_owned()),
            };
            queue = self.lock();
            queue.running = None;
            if let Some(error) = error {
                queue.failed.push(Failed { path, error });
            }
            self.changed.notify_all();
        }
    }
}
