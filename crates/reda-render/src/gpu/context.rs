//! The device the 3D pass draws on, with what every 3D allocation goes through: the
//! process's running total ([`Memory`]) held against the user's
//! [`MemoryLimits`](crate::MemoryLimits), and error scopes, so a refused allocation or a
//! lost device comes back as a [`GpuFailure`] rather than ending the app.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use crate::memory::{MIB, MemoryLimits};
use crate::quality::Support;

use super::failure::{FailureKind, GpuFailure, Resource};
use super::headless::block_on;

/// How many rays, or pixels where none are traced, one submission to the GPU draws at most:
/// a driver takes work that runs for seconds for a hung GPU and resets it.
const AT_ONCE: u64 = 128 << 20;

/// The most an upload has waiting to be copied at a time.
const STAGE: u64 = 64 * MIB;

/// How long a wait for the GPU goes on before it counts as never answered.
const LONGEST: std::time::Duration = std::time::Duration::from_secs(120);

thread_local! {
    /// What [`Memory::with_window_support`] put in the window's place.
    static PRETENDED: RefCell<Option<Support>> = const { RefCell::new(None) };
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A running total of live 3D GPU allocations: REDA's own count of what it asked for, not
/// what the driver spends.
#[derive(Clone, Debug, Default)]
pub struct Memory(Arc<Mutex<Total>>);

#[derive(Debug, Default)]
struct Total {
    in_use: u64,
    peak: u64,
    window_buffer_limit: Option<u64>,
    window_support: Option<Support>,
}

impl Memory {
    /// A count of its own, starting at nothing.
    pub fn new() -> Memory {
        Memory::default()
    }

    /// The process's count, which every open 3D view and Board Image adds to.
    pub fn process() -> Memory {
        static PROCESS: OnceLock<Memory> = OnceLock::new();
        PROCESS.get_or_init(Memory::new).clone()
    }

    /// The bytes reserved now.
    pub fn in_use(&self) -> u64 {
        lock(&self.0).in_use
    }

    /// The most bytes ever reserved at once.
    pub fn peak(&self) -> u64 {
        lock(&self.0).peak
    }

    /// The largest buffer the window's device allows, once there is a window.
    pub fn window_buffer_limit(&self) -> Option<u64> {
        lock(&self.0).window_buffer_limit
    }

    /// What the window's device can draw, once there is a window.
    pub fn window_support(&self) -> Option<Support> {
        let pretended = PRETENDED.with(|p| p.borrow().clone());
        pretended.or_else(|| lock(&self.0).window_support.clone())
    }

    /// Runs `f` as if the window's device could draw only what `support` says, on this
    /// thread: how a test reads what the Preferences say of a GPU that lacks something.
    pub fn with_window_support<T>(support: Support, f: impl FnOnce() -> T) -> T {
        /// Puts the one before back, whatever `f` does.
        struct Restore(Option<Support>);
        impl Drop for Restore {
            fn drop(&mut self) {
                PRETENDED.with(|p| *p.borrow_mut() = self.0.take());
            }
        }
        let _restore = Restore(PRETENDED.with(|p| p.borrow_mut().replace(support)));
        f()
    }

    /// Notes the window's device, for the Preferences to say what they come to on it.
    pub fn note_window(&self, window: &GpuContext) {
        let limit = window.device.limits().max_buffer_size;
        let support = window.support();
        let mut total = lock(&self.0);
        total.window_buffer_limit = Some(limit);
        total.window_support = Some(support);
    }

    /// Counts `bytes` more, or refuses when the total would pass `budget`: then the error
    /// is that total.
    fn reserve(&self, budget: Option<u64>, bytes: u64) -> Result<Reservation, u64> {
        let mut total = lock(&self.0);
        let after = total.in_use.saturating_add(bytes);
        if budget.is_some_and(|budget| after > budget) {
            return Err(after);
        }
        total.in_use = after;
        total.peak = total.peak.max(after);
        Ok(Reservation {
            memory: self.clone(),
            bytes,
        })
    }
}

/// Bytes counted in a [`Memory`] until this is dropped, with what they were for.
#[derive(Debug)]
pub struct Reservation {
    memory: Memory,
    bytes: u64,
}

impl Reservation {
    /// Takes `bytes` of it as a reservation of their own.
    pub(super) fn split(&mut self, bytes: u64) -> Reservation {
        let bytes = bytes.min(self.bytes);
        self.bytes -= bytes;
        Reservation {
            memory: self.memory.clone(),
            bytes,
        }
    }

    /// Gives back all but `bytes`: an upload's staging, once it is done.
    pub(super) fn keep(&mut self, bytes: u64) {
        let kept = bytes.min(self.bytes);
        let mut total = lock(&self.memory.0);
        total.in_use = total.in_use.saturating_sub(self.bytes - kept);
        drop(total);
        self.bytes = kept;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.keep(0);
    }
}

/// A device and its queue, as the 3D pass uses them. Clones share the device, its count
/// and whether it is lost.
#[derive(Clone)]
pub struct GpuContext {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    memory: Memory,
    /// Why the device was lost, once it is.
    lost: Arc<Mutex<Option<String>>>,
    /// Buffers and textures over this many bytes are refused, as a driver short of memory
    /// refuses them.
    refuse_over: Arc<AtomicU64>,
    /// How much one submission draws at most, in rays or pixels.
    at_once: Arc<AtomicU64>,
    /// Which quality levels it can draw.
    support: Arc<Mutex<Support>>,
}

/// Whether the GPU has done what was submitted before a [`mark`](GpuContext::mark).
#[derive(Clone, Debug)]
pub struct Drawn(Arc<AtomicBool>);

impl Drawn {
    /// Asks without waiting.
    pub fn yet(&self, context: &GpuContext) -> bool {
        // A lost device never gets there; what is submitted next says so.
        self.0.load(Ordering::Acquire)
            || context.poll(wgpu::PollType::Poll).is_err()
            || self.0.load(Ordering::Acquire)
    }
}

impl GpuContext {
    /// Makes one per device of `adapter`: it takes the device's lost callback.
    pub fn new(
        adapter: &wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        memory: Memory,
    ) -> GpuContext {
        let lost = Arc::new(Mutex::new(None));
        let note = lost.clone();
        device.set_device_lost_callback(move |reason, message| {
            let why = match message.is_empty() {
                true => format!("{reason:?}").to_lowercase(),
                false => message,
            };
            *lock(&note) = Some(why);
        });
        let support = Support::of(adapter, &device);
        GpuContext {
            device,
            queue,
            memory,
            lost,
            refuse_over: Arc::new(AtomicU64::new(u64::MAX)),
            at_once: Arc::new(AtomicU64::new(AT_ONCE)),
            support: Arc::new(Mutex::new(support)),
        }
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    /// Which quality levels the device can draw.
    pub fn support(&self) -> Support {
        lock(&self.support).clone()
    }

    /// Takes the device to draw only what `support` says from now on: the seam the tests of
    /// a GPU that lacks something use.
    pub fn pretend_support(&self, support: Support) {
        *lock(&self.support) = support;
    }

    /// Draws at most `rays` a submission from now on, a larger picture in bands: the seam
    /// the tests of those bands use.
    pub fn draw_at_once(&self, rays: u64) {
        self.at_once.store(rays, Ordering::Relaxed);
    }

    /// How many rays, or pixels where none are traced, one submission draws at most.
    pub(super) fn at_once(&self) -> u64 {
        self.at_once.load(Ordering::Relaxed)
    }

    /// Refuses allocations of more than `bytes` from now on (none with `None`), as a
    /// driver out of memory does: the seam the recovery tests use.
    pub fn refuse_allocations_over(&self, bytes: Option<u64>) {
        self.refuse_over
            .store(bytes.unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    /// The same device, counting in a count of its own: for what is not 3D memory.
    pub(super) fn uncounted(&self) -> GpuContext {
        GpuContext {
            memory: Memory::new(),
            ..self.clone()
        }
    }

    /// The largest 3D buffer under `limits` on this device.
    pub fn buffer_cap(&self, limits: &MemoryLimits) -> u64 {
        limits.effective_buffer(self.device.limits().max_buffer_size)
    }

    /// A failure of `kind` with the limits in force.
    pub(super) fn failure(
        &self,
        limits: &MemoryLimits,
        kind: FailureKind,
        resource: Resource,
        required: u64,
        reason: impl Into<String>,
    ) -> GpuFailure {
        GpuFailure {
            kind,
            resource,
            required,
            budget: limits.budget,
            max_buffer: self.buffer_cap(limits),
            reason: reason.into(),
        }
    }

    /// Counts `bytes` for `resource` against the budget.
    pub(super) fn reserve(
        &self,
        limits: &MemoryLimits,
        resource: Resource,
        bytes: u64,
    ) -> Result<Reservation, GpuFailure> {
        (self.memory.reserve(limits.budget, bytes))
            .map_err(|total| self.failure(limits, FailureKind::Budget, resource, total, ""))
    }

    /// Whether the device is gone, which nothing on it survives.
    pub fn is_lost(&self) -> bool {
        // A device destroyed rather than crashed says so only when it is polled.
        self.poll(wgpu::PollType::Poll).is_err()
    }

    /// [`DeviceLost`](FailureKind::DeviceLost) when the device is gone.
    pub(super) fn check(
        &self,
        limits: &MemoryLimits,
        resource: Resource,
    ) -> Result<(), GpuFailure> {
        if !self.is_lost() {
            return Ok(());
        }
        let why = lock(&self.lost).clone().unwrap_or_default();
        Err(self.failure(limits, FailureKind::DeviceLost, resource, 0, why))
    }

    /// Polls the device; whether it still has work to do, `Err` when it is lost.
    fn poll(&self, how: wgpu::PollType) -> Result<bool, ()> {
        if lock(&self.lost).is_some() {
            return Err(());
        }
        // wgpu ends a poll of a device that crashed in a panic, with no error to handle.
        let polled = catch_unwind(AssertUnwindSafe(|| self.device.poll(how)));
        let mut lost = lock(&self.lost);
        if polled.is_err() && lost.is_none() {
            *lost = Some("the driver stopped answering".to_owned());
        }
        match *lost {
            Some(_) => Err(()),
            None => Ok(matches!(polled, Ok(Err(wgpu::PollError::Timeout)))),
        }
    }

    /// A mark behind everything submitted so far: [`Drawn::yet`] says when the GPU is there.
    pub fn mark(&self) -> Drawn {
        let drawn = Drawn(Arc::default());
        let flag = drawn.0.clone();
        (self.queue).on_submitted_work_done(move || flag.store(true, Ordering::Release));
        drawn
    }

    /// Waits for everything submitted.
    pub(super) fn wait(&self, limits: &MemoryLimits, resource: Resource) -> Result<(), GpuFailure> {
        // On OpenGL "indefinitely" ends after two seconds, and a large picture takes longer.
        let start = std::time::Instant::now();
        while self.poll(wgpu::PollType::wait_indefinitely()) == Ok(true)
            && start.elapsed() < LONGEST
        {}
        self.check(limits, resource)
    }

    /// Runs `work`, which asks the GPU for up to `bytes` for `resource`, and catches what
    /// goes wrong: what it made is dropped then.
    pub(super) fn guarded<T>(
        &self,
        limits: &MemoryLimits,
        resource: Resource,
        bytes: u64,
        work: impl FnOnce() -> Result<T, GpuFailure>,
    ) -> Result<T, GpuFailure> {
        self.check(limits, resource)?;
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let made = work();
        let (memory, internal, validation) = (
            block_on(memory.pop()),
            block_on(internal.pop()),
            block_on(validation.pop()),
        );
        // A lost device fails everything after it: that is the cause to report.
        self.check(limits, resource)?;
        if let Some(e) = memory {
            drop(made);
            let kind = FailureKind::Allocation;
            return Err(self.failure(limits, kind, resource, bytes, e.to_string()));
        }
        let made = made?;
        match internal.or(validation) {
            Some(e) => {
                drop(made);
                let kind = FailureKind::Unsupported;
                Err(self.failure(limits, kind, resource, bytes, e.to_string()))
            }
            None => Ok(made),
        }
    }

    /// Refuses `bytes` when [`refuse_allocations_over`](Self::refuse_allocations_over) says
    /// so.
    pub(super) fn admit(
        &self,
        limits: &MemoryLimits,
        resource: Resource,
        bytes: u64,
    ) -> Result<(), GpuFailure> {
        if bytes > self.refuse_over.load(Ordering::Relaxed) {
            return Err(self.failure(
                limits,
                FailureKind::Allocation,
                resource,
                bytes,
                "Out of Memory",
            ));
        }
        Ok(())
    }

    /// What copying `bytes` to the GPU holds in staging at its peak, in buffers of up to
    /// `cap`.
    pub(super) fn staging(bytes: u64, cap: u64) -> u64 {
        bytes.min(stage(cap))
    }

    /// Starts copying data to buffers and textures, for `resource`.
    pub(super) fn copier<'a>(
        &'a self,
        limits: &'a MemoryLimits,
        resource: Resource,
        cap: u64,
    ) -> Copier<'a> {
        Copier {
            context: self,
            limits,
            resource,
            stage: stage(cap),
            pending: 0,
        }
    }
}

/// How much one copy stages at a time with buffers of up to `cap`: whole words.
fn stage(cap: u64) -> u64 {
    (STAGE.min(cap) & !(wgpu::COPY_BUFFER_ALIGNMENT - 1)).max(wgpu::COPY_BUFFER_ALIGNMENT)
}

/// Copies data to the GPU a stage at a time, waiting for one before it fills the next, so
/// staging never grows past what was reserved.
pub(super) struct Copier<'a> {
    context: &'a GpuContext,
    limits: &'a MemoryLimits,
    resource: Resource,
    stage: u64,
    pending: u64,
}

impl Copier<'_> {
    /// Copies `contents`, whole words, to the start of `buffer`.
    pub fn buffer(&mut self, buffer: &wgpu::Buffer, contents: &[u8]) -> Result<(), GpuFailure> {
        let mut offset = 0;
        for part in contents.chunks(self.stage as usize) {
            self.room(part.len() as u64)?;
            self.context.queue.write_buffer(buffer, offset, part);
            offset += part.len() as u64;
        }
        Ok(())
    }

    /// Copies `rows` of `row_bytes` each to `texture`, whose rows hold `width` texels.
    pub fn texture(
        &mut self,
        texture: &wgpu::Texture,
        width: u32,
        row_bytes: u32,
        rows: &[u8],
    ) -> Result<(), GpuFailure> {
        let at_once = (self.stage / u64::from(row_bytes)).max(1) as usize;
        for (i, part) in rows.chunks(at_once * row_bytes as usize).enumerate() {
            self.room(part.len() as u64)?;
            self.context.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: (i * at_once) as u32,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                part,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width,
                    height: (part.len() / row_bytes as usize) as u32,
                    depth_or_array_layers: 1,
                },
            );
        }
        Ok(())
    }

    /// Makes room for `bytes` more, sending what is staged first when they don't fit.
    fn room(&mut self, bytes: u64) -> Result<(), GpuFailure> {
        if self.pending > 0 && self.pending + bytes > self.stage {
            self.finish()?;
        }
        self.pending += bytes;
        Ok(())
    }

    /// Sends what is staged and waits until it has arrived.
    pub fn finish(&mut self) -> Result<(), GpuFailure> {
        self.context.queue.submit([]);
        self.pending = 0;
        self.context.wait(self.limits, self.resource)
    }
}
