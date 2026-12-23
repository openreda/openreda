//! Building 3D Scenes off the UI thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use crate::build::{Builder, Rebuilt};
use crate::input::Input;
use crate::scene::Scene;

/// A finished build.
#[derive(Clone, Debug)]
pub struct Built {
    pub scene: Arc<Scene>,
    pub rebuilt: Rebuilt,
    /// How long the build took, making its input included.
    pub took: Duration,
    /// The thread it ran on: the worker's, never the caller's.
    pub thread: ThreadId,
}

/// What the worker builds next: a job that makes the [`Input`] on the worker's thread
/// (`None` when there is nothing to build).
type Job = Box<dyn FnOnce() -> Option<Input> + Send>;

/// A [`Builder`] on a thread of its own (3d-view.md#frame-time). The UI hands it each
/// edit's [`Input`], or a job that makes it, and keeps drawing the last Scene until
/// [`Worker::poll`] gives the next. Inputs sent while a build runs are folded into one:
/// only the newest is built, and older jobs never run. Dropping it never waits: a build
/// under way ends on its own and is thrown away.
pub struct Worker {
    inputs: Option<Sender<Job>>,
    built: Receiver<Built>,
    /// Jobs submitted and not yet done (built, folded into a newer one, or empty).
    outstanding: Arc<AtomicUsize>,
    /// Set when the Worker drops, so jobs still waiting never run.
    dropped: Arc<AtomicBool>,
}

impl Default for Worker {
    fn default() -> Worker {
        Worker::new()
    }
}

impl Worker {
    pub fn new() -> Worker {
        let (inputs, receive) = channel::<Job>();
        let (send, built) = channel();
        let outstanding = Arc::new(AtomicUsize::new(0));
        let counter = outstanding.clone();
        let dropped = Arc::new(AtomicBool::new(false));
        let stop = dropped.clone();
        std::thread::Builder::new()
            .name("reda-3d scene".into())
            .spawn(move || run(receive, send, &counter, &stop))
            .expect("the 3D scene thread starts");
        Worker {
            inputs: Some(inputs),
            built,
            outstanding,
            dropped,
        }
    }

    /// Asks for a build of `input`, returning at once.
    pub fn submit(&self, input: Input) {
        self.submit_with(move || Some(input));
    }

    /// Asks for a build of the input `make` makes, on the worker's thread: the slow part
    /// of making one (the board's 2D Scene) stays off the caller's thread too. A job
    /// that makes `None` builds nothing.
    pub fn submit_with(&self, make: impl FnOnce() -> Option<Input> + Send + 'static) {
        if let Some(inputs) = &self.inputs {
            self.outstanding.fetch_add(1, Ordering::SeqCst);
            // The thread only stops when the Worker drops.
            let _ = inputs.send(Box::new(make));
        }
    }

    /// Whether a submitted job is still to be done. Once it is not, [`poll`](Self::poll)
    /// gives every Scene built.
    pub fn busy(&self) -> bool {
        self.outstanding.load(Ordering::SeqCst) > 0
    }

    /// The newest build finished since the last call, if any, without waiting.
    pub fn poll(&self) -> Option<Built> {
        let mut last = None;
        loop {
            match self.built.try_recv() {
                Ok(built) => last = Some(built),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return last,
            }
        }
    }

    /// Waits for the next finished build; `None` if the thread has stopped.
    pub fn wait(&self) -> Option<Built> {
        self.built.recv().ok()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Not joined: this runs on the UI thread, when a canvas leaves 3D, and a build can
        // take seconds, or read a Model from a slow disk.
        self.dropped.store(true, Ordering::SeqCst);
        self.inputs = None;
    }
}

fn run(jobs: Receiver<Job>, built: Sender<Built>, outstanding: &AtomicUsize, dropped: &AtomicBool) {
    let mut builder = Builder::new();
    while let Ok(mut job) = jobs.recv() {
        let mut taken = 1;
        while let Ok(newer) = jobs.try_recv() {
            job = newer;
            taken += 1;
        }
        if dropped.load(Ordering::SeqCst) {
            return;
        }
        let start = Instant::now();
        if let Some(input) = job() {
            let (scene, rebuilt) = builder.build(&input);
            let done = Built {
                scene: Arc::new(scene),
                rebuilt,
                took: start.elapsed(),
                thread: std::thread::current().id(),
            };
            if built.send(done).is_err() {
                return;
            }
        }
        // After the send, so a caller that sees the worker idle finds the Scene.
        outstanding.fetch_sub(taken, Ordering::SeqCst);
    }
}
