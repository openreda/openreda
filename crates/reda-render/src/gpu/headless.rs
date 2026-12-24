//! Rendering without a window: a device of its own that draws a Scene into an RGBA image.
//! It takes the graphics card when there is one that works, and software otherwise.

use std::cell::RefCell;
use std::fmt;
use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Wake, Waker};

use crate::color::Palette;
use crate::image::Image;
use crate::layers::Composite;
use crate::memory::{MIB, MemoryLimits};
use crate::quality::{Quality, UnsupportedQuality};
use crate::scene::Scene;
use crate::view::View;

use super::context::{GpuContext, Memory};
use super::failure::{FailureKind, GpuFailure, Resource};
use super::{
    Canvas, GpuMeshes, GpuScene, Highlight, MeshCanvas, MeshFrame, MeshRenderer, MeshTarget,
    MeshView, Renderer, Target,
};

/// The largest image side `render` accepts, in pixels (WebGPU's default texture limit).
pub const MAX_SIDE: u32 = 8192;

/// Why a headless render failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// No GPU or software adapter could be opened. The message names the cause.
    NoAdapter(String),
    /// The adapter was found but would not give a device.
    NoDevice(String),
    /// The image size is zero or larger than [`MAX_SIDE`].
    BadSize { width: u32, height: u32 },
    /// The device can't draw the quality asked for.
    Quality(UnsupportedQuality),
    /// Memory, the device or the geometry failed the draw or the read-back.
    Failed(GpuFailure),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::NoAdapter(cause) => write!(
                f,
                "no GPU or software renderer is available ({cause}); on Linux, install \
                 Mesa's software renderer (llvmpipe or lavapipe)"
            ),
            RenderError::NoDevice(cause) => write!(f, "the GPU adapter refused a device: {cause}"),
            RenderError::BadSize { width, height } => write!(
                f,
                "cannot render a {width} × {height} image: each side must be 1 to {MAX_SIDE} \
                 pixels"
            ),
            RenderError::Quality(unsupported) => unsupported.fmt(f),
            RenderError::Failed(failure) => failure.fmt(f),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<GpuFailure> for RenderError {
    fn from(failure: GpuFailure) -> RenderError {
        RenderError::Failed(failure)
    }
}

thread_local! {
    /// What [`Headless::scoped`] put in the shared device's place.
    static SCOPED: RefCell<Option<Arc<Headless>>> = const { RefCell::new(None) };
}

/// A device for rendering without a window.
pub struct Headless {
    context: GpuContext,
    renderer: Renderer,
    meshes: MeshRenderer,
    adapter: wgpu::AdapterInfo,
}

impl Headless {
    /// Opens a device on the backends `WGPU_BACKEND` names (all by default): the graphics
    /// card when there is one that works, since 3D images take many times longer in software
    /// (llvmpipe, lavapipe, WARP), which is the way out when there is none.
    pub fn new() -> Result<Headless, RenderError> {
        let backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::all());
        Headless::with_backends(backends)
    }

    /// The process's one headless device, opened as [`new`](Self::new) does on first use:
    /// opening an adapter is slow, and a missing one stays missing. One that was lost is
    /// opened again. `document.render` and Board Images draw on it, and its 3D memory
    /// counts with the window's.
    pub fn shared() -> Result<Arc<Headless>, RenderError> {
        static SHARED: Mutex<Option<Result<Arc<Headless>, RenderError>>> = Mutex::new(None);
        if let Some(scoped) = SCOPED.with(|s| s.borrow().clone()) {
            return Ok(scoped);
        }
        let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        let lost = match &*shared {
            Some(Ok(gpu)) if gpu.context.is_lost() => true,
            Some(opened) => return opened.clone(),
            None => false,
        };
        let backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::all());
        let opened = Headless::open(backends, Memory::process).map(Arc::new);
        // A driver still resetting may refuse a device now and give one later.
        *shared = (opened.is_ok() || !lost).then(|| opened.clone());
        opened
    }

    /// Runs `f` with `gpu` as the [`shared`](Self::shared) device on this thread: how a
    /// test makes a Board Image fail without touching anyone else's.
    pub fn scoped<T>(gpu: Arc<Headless>, f: impl FnOnce() -> T) -> T {
        /// Puts the one before back, whatever `f` does.
        struct Restore(Option<Arc<Headless>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                SCOPED.with(|s| *s.borrow_mut() = self.0.take());
            }
        }
        let _restore = Restore(SCOPED.with(|s| s.borrow_mut().replace(gpu)));
        f()
    }

    /// Like [`new`](Self::new), on the given backends only. Its 3D memory has a count of
    /// its own.
    pub fn with_backends(backends: wgpu::Backends) -> Result<Headless, RenderError> {
        Headless::open(backends, Memory::new)
    }

    /// The first adapter that gives a device: the fastest card, then software.
    fn open(backends: wgpu::Backends, memory: fn() -> Memory) -> Result<Headless, RenderError> {
        Headless::open_on(backends, memory(), false)
            .or_else(|e| Headless::open_on(backends, memory(), true).map_err(|_| e))
    }

    fn open_on(
        backends: wgpu::Backends,
        memory: Memory,
        software: bool,
    ) -> Result<Headless, RenderError> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = backends;
        desc.flags = wgpu::InstanceFlags::from_build_config().with_env();
        let instance = wgpu::Instance::new(desc);
        // A request that isn't for software still takes a software adapter when there is no
        // other.
        let options = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: software,
            compatible_surface: None,
            apply_limit_buckets: false,
        };
        let adapter = block_on(instance.request_adapter(&options)).map_err(|e| {
            let tried = if backends.is_empty() {
                "no backends enabled".to_owned()
            } else {
                format!("backends tried: {backends:?}")
            };
            RenderError::NoAdapter(format!("{e}; {tried}"))
        })?;
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("reda headless"),
            required_features: super::wanted_features(&adapter),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| RenderError::NoDevice(e.to_string()))?;
        let renderer = Renderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let meshes = MeshRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        Ok(Headless {
            context: GpuContext::new(&adapter, device, queue, memory),
            renderer,
            meshes,
            adapter: adapter.get_info(),
        })
    }

    /// The adapter in use, such as "llvmpipe (LLVM 19.1.7, 256 bits)".
    pub fn adapter(&self) -> &wgpu::AdapterInfo {
        &self.adapter
    }

    /// Whether the adapter is a software renderer.
    pub fn is_software(&self) -> bool {
        self.adapter.device_type == wgpu::DeviceType::Cpu
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.context.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.context.queue
    }

    /// The device with its 3D memory count, for [`GpuMeshes`] and [`MeshTarget`].
    pub fn context(&self) -> &GpuContext {
        &self.context
    }

    pub fn renderer(&self) -> &Renderer {
        &self.renderer
    }

    /// The 3D pipelines, for [`GpuMeshes`] and [`MeshCanvas`] to draw with.
    pub fn mesh_renderer(&self) -> &MeshRenderer {
        &self.meshes
    }

    /// Draws uploaded meshes as `view` looks at them into a `width` × `height` image,
    /// cleared to `canvas`'s background, `order` as [`MeshRenderer::draw`] takes it, the
    /// target and the read-back within `limits`. Refuses a `quality` the device can't draw,
    /// and draws no other instead. Writes only the camera.
    pub fn render_meshes(
        &self,
        limits: &MemoryLimits,
        quality: Quality,
        meshes: &GpuMeshes,
        canvas: &mut MeshCanvas,
        (view, order): (&MeshView, &[usize]),
        (width, height): (u32, u32),
    ) -> Result<Image, RenderError> {
        check_size(width, height)?;
        let context = &self.context;
        (context.support().check(quality)).map_err(RenderError::Quality)?;
        let mut target = MeshTarget::new(context, limits, &self.meshes, (width, height), quality)?;
        canvas.set_view(view);
        let frame = MeshFrame {
            context,
            limits,
            renderer: &self.meshes,
            canvas,
            meshes,
            order,
        };
        match target.progress() {
            (_, 1) => target.draw(&frame)?,
            // One at a time: all of them may take a slow device longer than it is waited for.
            (_, count) => {
                while !target.is_whole() {
                    target.refine(&frame, height.into(), count)?;
                    context.wait(limits, Resource::Frame)?;
                }
            }
        }
        Ok(read_back(context, limits, target.texture())?)
    }

    /// Reads back what was last drawn into `target`, a target on this device.
    pub fn read_target(
        &self,
        limits: &MemoryLimits,
        target: &MeshTarget,
    ) -> Result<Image, RenderError> {
        Ok(read_back(&self.context, limits, target.texture())?)
    }

    /// Records and submits frames of `meshes` turning through `views` into one target,
    /// waiting for the GPU after each, as a 3D view does while it turns. Returns how long
    /// each frame took, recording to done.
    pub fn time_mesh_frames(
        &self,
        quality: Quality,
        meshes: &GpuMeshes,
        canvas: &mut MeshCanvas,
        views: &[(MeshView, Vec<usize>)],
        (width, height): (u32, u32),
    ) -> Result<Vec<std::time::Duration>, RenderError> {
        check_size(width, height)?;
        let (context, limits) = (&self.context, &MemoryLimits::AUTO);
        let mut target = MeshTarget::new(context, limits, &self.meshes, (width, height), quality)?;
        let mut took = Vec::with_capacity(views.len());
        for (view, order) in views {
            let start = std::time::Instant::now();
            canvas.set_view(view);
            target.draw(&MeshFrame {
                context,
                limits,
                renderer: &self.meshes,
                canvas,
                meshes,
                order,
            })?;
            context.wait(limits, Resource::Frame)?;
            took.push(start.elapsed());
        }
        Ok(took)
    }

    fn encoder(&self) -> wgpu::CommandEncoder {
        self.device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("reda headless frame"),
            })
    }

    /// Draws `scene` as `view` shows it, with `palette`'s colours and `highlight`'s marks.
    pub fn render(
        &self,
        scene: &Scene,
        view: &View,
        palette: &Palette,
        highlight: &Highlight,
    ) -> Result<Image, RenderError> {
        self.render_layers(scene, view, palette, highlight, None)
    }

    /// [`render`](Self::render), compositing `layers` (see [`Target::record_layers`]);
    /// `None` draws every Layer opaque in Scene order.
    pub fn render_layers(
        &self,
        scene: &Scene,
        view: &View,
        palette: &Palette,
        highlight: &Highlight,
        layers: Option<&[Composite]>,
    ) -> Result<Image, RenderError> {
        let mut gpu_scene = GpuScene::new(self.device(), self.queue(), scene);
        gpu_scene.set_highlight(self.queue(), highlight);
        let mut canvas = Canvas::new(self.device(), &self.renderer);
        canvas.set_palette(self.queue(), palette);
        self.frame(&gpu_scene, &mut canvas, view, layers, |_| {})
    }

    /// [`render`](Self::render) with `shade` blended over the frame at `opacity`, as the
    /// canvas blends the clearance display's (see [`Target::composite`]).
    pub fn render_shaded(
        &self,
        scene: &Scene,
        view: &View,
        palette: &Palette,
        shade: &Scene,
        opacity: f32,
    ) -> Result<Image, RenderError> {
        check_size(view.width, view.height)?;
        let gpu_scene = GpuScene::new(self.device(), self.queue(), scene);
        let mut canvas = Canvas::new(self.device(), &self.renderer);
        canvas.set_palette(self.queue(), palette);
        canvas.set_view(self.queue(), &gpu_scene, view);
        let gpu_shade = GpuScene::new(self.device(), self.queue(), shade);
        let mut shade_canvas = Canvas::new(self.device(), &self.renderer);
        shade_canvas.set_palette(self.queue(), palette);
        shade_canvas.set_view(self.queue(), &gpu_shade, view);
        let target = Target::new(self.device(), &self.renderer, view.width, view.height);
        let mut encoder = self.encoder();
        target.record(&mut encoder, &self.renderer, &canvas, &gpu_scene, None);
        target.composite(
            &mut encoder,
            &self.renderer,
            &shade_canvas,
            &gpu_shade,
            opacity,
        );
        self.read_back(encoder, target.texture())
    }

    /// Draws an uploaded Scene into a new target and reads it back. Writes only the view.
    pub fn render_frame(
        &self,
        scene: &GpuScene,
        canvas: &mut Canvas,
        view: &View,
    ) -> Result<Image, RenderError> {
        self.render_frame_with(scene, canvas, view, |_| {})
    }

    /// [`render_frame`](Self::render_frame), with `over` drawing into the pass after the
    /// Scene (see [`Target::record_with`]).
    pub fn render_frame_with(
        &self,
        scene: &GpuScene,
        canvas: &mut Canvas,
        view: &View,
        over: impl FnOnce(&mut wgpu::RenderPass<'_>),
    ) -> Result<Image, RenderError> {
        self.frame(scene, canvas, view, None, over)
    }

    fn frame(
        &self,
        scene: &GpuScene,
        canvas: &mut Canvas,
        view: &View,
        layers: Option<&[Composite]>,
        over: impl FnOnce(&mut wgpu::RenderPass<'_>),
    ) -> Result<Image, RenderError> {
        let (width, height) = (view.width, view.height);
        check_size(width, height)?;
        canvas.set_view(self.queue(), scene, view);
        let target = Target::new(self.device(), &self.renderer, width, height);
        let mut encoder = self.encoder();
        match layers {
            None => target.record_with(&mut encoder, &self.renderer, canvas, scene, None, over),
            Some(layers) => {
                target.record_layers(&mut encoder, &self.renderer, canvas, scene, layers, over)
            }
        }
        self.read_back(encoder, target.texture())
    }

    /// Submits the 2D frame `encoder` recorded and reads `texture` back. Not 3D memory, so
    /// no limit of the user's applies.
    fn read_back(
        &self,
        encoder: wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) -> Result<Image, RenderError> {
        self.queue().submit([encoder.finish()]);
        let context = self.context.uncounted();
        Ok(read_back(&context, &MemoryLimits::AUTO, texture)?)
    }
}

/// Copies `texture`, 4 bytes a pixel, out of the GPU: in bands of whole rows through one
/// buffer no larger than `limits` allow, halved as [`GpuMeshes::upload`] halves its own when
/// the driver refuses it.
fn read_back(
    context: &GpuContext,
    limits: &MemoryLimits,
    texture: &wgpu::Texture,
) -> Result<Image, GpuFailure> {
    let resource = Resource::Readback;
    let (width, height) = (texture.width(), texture.height());
    let row = u64::from(4 * width).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT.into());
    let mut cap = context.buffer_cap(limits);
    if row > cap {
        let why = format!("a 3D buffer may hold {cap} bytes, but one row of pixels needs {row}");
        return Err(context.failure(limits, FailureKind::Unsupported, resource, row, why));
    }
    let floor = cap.min(MIB).max(row);
    loop {
        let rows = (cap / row).min(height.into()) as u32;
        let size = row * u64::from(rows);
        match read_bands(context, limits, texture, row as u32, rows) {
            Err(e) if e.kind == FailureKind::Allocation && size > floor => {
                cap = (size / 2).max(floor);
            }
            Err(e) => return Err(e),
            Ok(mut rgba) => {
                unpremultiply(&mut rgba);
                return Ok(Image {
                    width,
                    height,
                    rgba,
                });
            }
        }
    }
}

/// [`read_back`]'s pixels, `rows` rows of `row` bytes at a time.
fn read_bands(
    context: &GpuContext,
    limits: &MemoryLimits,
    texture: &wgpu::Texture,
    row: u32,
    rows: u32,
) -> Result<Vec<u8>, GpuFailure> {
    let resource = Resource::Readback;
    let (width, height) = (texture.width(), texture.height());
    let size = u64::from(row) * u64::from(rows);
    let _reserved = context.reserve(limits, resource, size)?;
    let buffer = context.guarded(limits, resource, size, || {
        context.admit(limits, resource, size)?;
        Ok(context.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("reda readback"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        }))
    })?;
    let mut rgba = Vec::with_capacity(4 * width as usize * height as usize);
    for top in (0..height).step_by(rows as usize) {
        let band = rows.min(height - top);
        context.guarded(limits, resource, size, || {
            let mut encoder = context.device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: top, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row),
                        rows_per_image: Some(band),
                    },
                },
                wgpu::Extent3d {
                    width,
                    height: band,
                    depth_or_array_layers: 1,
                },
            );
            context.queue.submit([encoder.finish()]);
            Ok(())
        })?;
        let slice = buffer.slice(..u64::from(row) * u64::from(band));
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        context.wait(limits, resource)?;
        let failed =
            |why: String| context.failure(limits, FailureKind::Unsupported, resource, size, why);
        match rx.try_recv() {
            Ok(mapped) => mapped.map_err(|e| failed(e.to_string()))?,
            Err(_) => return Err(failed("the driver never answered".to_owned())),
        }
        let mapped = (slice.get_mapped_range()).map_err(|e| failed(e.to_string()))?;
        for y in 0..band as usize {
            let start = y * row as usize;
            rgba.extend_from_slice(&mapped[start..start + 4 * width as usize]);
        }
        drop(mapped);
        buffer.unmap();
    }
    Ok(rgba)
}

/// Refuses an image with a side of zero or over [`MAX_SIDE`].
fn check_size(width: u32, height: u32) -> Result<(), RenderError> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(RenderError::BadSize { width, height });
    }
    Ok(())
}

/// The target holds premultiplied colour; PNGs hold straight alpha.
fn unpremultiply(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8;
            }
        }
    }
}

/// Runs a future to completion on this thread. wgpu's native futures are ready at once or
/// woken by its own threads, so parking until woken is enough.
pub(super) fn block_on<F: Future>(future: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return out,
            Poll::Pending => std::thread::park(),
        }
    }
}
