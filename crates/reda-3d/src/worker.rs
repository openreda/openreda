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
    /// Whether the job goes on, and gives a Scene with more in it next.
    pub early: bool,
    /// How long the build took, making its input included.
    pub took: Duration,
    /// The thread it ran on: the worker's, never the caller's.
    pub thread: ThreadId,
}

/// Takes what a job has so far, builds it and hands it over, while the job goes on. False once
/// a newer job waits: what this one still makes is of no use, and it ends as soon as it can.
pub type Early<'a> = dyn FnMut(Input) -> bool + 'a;

/// What the worker builds next: a job that makes the [`Input`] on the worker's thread
/// (`None` when there is nothing to build).
type Job = Box<dyn FnOnce(&mut Early<'_>) -> Option<Input> + Send>;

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
        self.submit_with(move |_| Some(input));
    }

    /// Asks for a build of the input `make` makes, on the worker's thread: the slow part
    /// of making one (the board's 2D Scene) stays off the caller's thread too. A job
    /// that makes `None` builds nothing. One that takes long can show what it has [`Early`].
    pub fn submit_with(&self, make: impl FnOnce(&mut Early<'_>) -> Option<Input> + Send + 'static) {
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

    /// Waits for the next build of all a job made; `None` if the thread has stopped.
    pub fn wait(&self) -> Option<Built> {
        self.built.iter().find(|b| !b.early)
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
    // Found waiting while the last job ran.
    let mut next: Option<Job> = None;
    while let Some(mut job) = next.take().or_else(|| jobs.recv().ok()) {
        let mut taken = 1;
        while let Ok(newer) = jobs.try_recv() {
            job = newer;
            taken += 1;
        }
        if dropped.load(Ordering::SeqCst) {
            return;
        }
        let start = Instant::now();
        let mut build = |input: Input, early: bool| {
            let (scene, rebuilt) = builder.build(&input);
            // Off the UI thread too, though only some shadow treatments read them.
            crate::casters::warm(&scene);
            let done = Built {
                scene: Arc::new(scene),
                rebuilt,
                early,
                took: start.elapsed(),
                thread: std::thread::current().id(),
            };
            built.send(done).is_ok()
        };
        let made = job(&mut |input| {
            next = next.take().or_else(|| jobs.try_recv().ok());
            next.is_none() && !dropped.load(Ordering::SeqCst) && build(input, true)
        });
        // Superseded: the newer job's Scene comes instead.
        if let Some(input) = made.filter(|_| next.is_none())
            && !build(input, false)
        {
            return;
        }
        // After the send, so a caller that sees the worker idle finds the Scene.
        outstanding.fetch_sub(taken, Ordering::SeqCst);
    }
}
