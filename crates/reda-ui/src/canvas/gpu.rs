//! The canvas's GPU side, kept in egui-wgpu's callback resources.
//!
//! Each canvas draws its Scene with `reda_render::gpu` into its own 4× MSAA offscreen
//! [`Target`], and a [`Blit`] copies the resolved frame into egui's pass. The frame is
//! re-recorded only when the Scene, theme, view, size or grid changed; otherwise the last
//! one is copied again and nothing is written to the GPU. A board canvas in 3D draws its
//! 3D Scene the same way ([`BoardFrame`], `gpu/board.rs`).

mod board;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use reda_engine::model::Uuid;
use reda_engine::render::gpu::{
    Blit, BlitSource, Canvas, Flags, GpuContext, GpuScene, Grid, GridSpec, Highlight, MeshRenderer,
    Renderer, Target, Writes, wgpu,
};

pub use board::{BoardFrame, BoardGpu, BoardStatus, BoardView, paint_board};
use reda_engine::render::{ColorKey, Composite, Palette, Rgba, Scene, Theme, View};

/// A Scene shared with the paint callback. `generation` changes whenever the Scene does,
/// so the GPU knows when to upload it again.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneHandle {
    pub generation: u64,
    pub scene: Arc<Scene>,
    /// For a PCB: the Layers to composite, bottom first, at their opacity. `None` draws
    /// every Layer opaque in Scene order (a sheet).
    pub layers: Option<Arc<[Composite]>>,
    /// A board's Guides as this Scene's Project holds them (a move in flight carries
    /// them): editor aids drawn over the canvas, never part of the Scene.
    pub guides: Arc<Vec<reda_engine::model::Guide>>,
    /// A board's Local Grids in priority order, as `guides` are carried: drawn by the
    /// canvas's grid, never part of the Scene.
    pub local_grids: Arc<Vec<reda_engine::model::LocalGrid>>,
    /// How this Scene differs from the one of generation `from`, when an edit patched
    /// that one: a GPU holding it writes only the patch ([`GpuScene::patch`]).
    pub patch: Option<Arc<PatchFrom>>,
}

/// A Scene's patch from an earlier generation of it.
#[derive(Clone, Debug, PartialEq)]
pub struct PatchFrom {
    pub from: u64,
    pub patch: reda_engine::render::ScenePatch,
}

/// The selected and highlighted objects shared with the paint callback. `generation`
/// changes whenever either does, so the GPU knows when to rewrite the flags.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectionHandle {
    pub generation: u64,
    pub objects: Arc<[Uuid]>,
    /// The key object Align lines up on, drawn with a heavier outline: only while
    /// several objects are selected, so there is one to tell apart.
    pub key: Option<Uuid>,
    /// Cross-probed or Net-highlighted objects: marked highlighted, and everything else
    /// on a canvas that shows any of them dims.
    pub highlighted: Arc<[Uuid]>,
    /// Everything not highlighted is masked (greyed, not pickable) rather than dimmed.
    pub mask: bool,
    /// How strongly (dim, mask) the rest fades, each 0..1.
    pub strengths: (f32, f32),
}

impl Default for SelectionHandle {
    fn default() -> SelectionHandle {
        SelectionHandle {
            generation: 0,
            objects: Arc::from([]),
            key: None,
            highlighted: Arc::from([]),
            mask: false,
            strengths: reda_engine::render::gpu::DEFAULT_STRENGTHS,
        }
    }
}

/// What a Tool shows on a canvas this frame besides the selection: the object under the
/// pointer, and what a move in flight draws at its offset or hides (Wires it redraws
/// rubber-banded). `generation` changes whenever the marks do, so the GPU knows when to
/// rewrite the flags; the offset itself is only a view write.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveHandle {
    pub generation: u64,
    pub hovered: Option<Uuid>,
    pub moving: Arc<[Uuid]>,
    pub hidden: Arc<[Uuid]>,
}

impl Default for LiveHandle {
    fn default() -> LiveHandle {
        LiveHandle {
            generation: 0,
            hovered: None,
            moving: Arc::from([]),
            hidden: Arc::from([]),
        }
    }
}

impl LiveHandle {
    /// These marks, with a generation no other marks have had.
    pub fn new(hovered: Option<Uuid>, moving: &[Uuid], hidden: &[Uuid]) -> LiveHandle {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        LiveHandle {
            generation: NEXT.fetch_add(1, Ordering::Relaxed),
            hovered,
            moving: Arc::from(moving),
            hidden: Arc::from(hidden),
        }
    }

    /// Whether these marks show the same as `hovered`, `moving` and `hidden`.
    pub fn shows(&self, hovered: Option<Uuid>, moving: &[Uuid], hidden: &[Uuid]) -> bool {
        self.hovered == hovered && self.moving[..] == *moving && self.hidden[..] == *hidden
    }
}

/// A shade over the canvas, such as the clearance display's: a Scene of its own, kept apart
/// from the Document's so it uploads alone when it changes. It is drawn opaque into a Layer
/// texture and blended over the frame at `opacity`, so where its shapes overlap the shade
/// is as deep as where they don't. `generation` changes whenever the Scene does.
#[derive(Clone, Debug, PartialEq)]
pub struct ShadeHandle {
    pub generation: u64,
    pub scene: Arc<Scene>,
    /// 0 (invisible) to 1 (opaque).
    pub opacity: f32,
}

impl ShadeHandle {
    /// `scene` at `opacity`, with a generation no other shade has had.
    pub fn new(scene: Scene, opacity: f32) -> ShadeHandle {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        ShadeHandle {
            generation: NEXT.fetch_add(1, Ordering::Relaxed),
            scene: Arc::new(scene),
            opacity,
        }
    }
}

/// Colour overrides (Preferences) shared with the paint callback, for both themes.
/// `generation` changes whenever they do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaletteHandle {
    pub generation: u64,
    pub dark: Arc<[(ColorKey, Rgba)]>,
    pub light: Arc<[(ColorKey, Rgba)]>,
}

impl PaletteHandle {
    /// The shipped scheme of `theme` with this handle's overrides.
    pub fn palette(&self, theme: Theme) -> Palette {
        let mut palette = Palette::shipped(theme);
        let overrides = match theme {
            Theme::Dark => &self.dark,
            Theme::Light => &self.light,
        };
        for (key, color) in overrides.iter() {
            palette.set(*key, *color);
        }
        palette
    }
}

/// Everything one frame of one canvas shows.
#[derive(Clone)]
pub struct CanvasFrame {
    /// Which canvas: its GPU state is kept under this id between frames.
    pub canvas: egui::Id,
    pub scene: SceneHandle,
    pub theme: Theme,
    /// The view in physical pixels; its size is the offscreen target's.
    pub view: View,
    pub grid: Option<GridSpec>,
    /// A board's Local Grids, drawn after `grid`, each inside its own area.
    pub local_grids: Vec<GridSpec>,
    /// The objects drawn selected.
    pub selection: SelectionHandle,
    /// The hovered object and a move in flight.
    pub live: LiveHandle,
    /// How far (nm, y up) the objects in flight are drawn from where they are.
    pub moving_offset: (f64, f64),
    /// Colour overrides.
    pub palette: PaletteHandle,
    /// A shade blended over everything else.
    pub shade: Option<ShadeHandle>,
}

/// What a recorded frame depended on.
#[derive(Clone, PartialEq)]
struct FrameKey {
    generation: u64,
    selection: u64,
    live: u64,
    moving_offset: (u64, u64),
    palette: u64,
    shade: Option<(u64, u32)>,
    theme: Theme,
    view: View,
    grid: Option<GridSpec>,
    local_grids: Vec<GridSpec>,
}

impl FrameKey {
    fn of(frame: &CanvasFrame) -> FrameKey {
        FrameKey {
            generation: frame.scene.generation,
            selection: frame.selection.generation,
            live: frame.live.generation,
            moving_offset: (
                frame.moving_offset.0.to_bits(),
                frame.moving_offset.1.to_bits(),
            ),
            palette: frame.palette.generation,
            shade: (frame.shade.as_ref()).map(|s| (s.generation, s.opacity.to_bits())),
            theme: frame.theme,
            view: frame.view,
            grid: frame.grid.clone(),
            local_grids: frame.local_grids.clone(),
        }
    }
}

/// One canvas's GPU state.
pub struct CanvasGpu {
    scene: GpuScene,
    generation: u64,
    /// The (selection, live) generations the flags were last written for.
    selection: Option<(u64, u64)>,
    canvas: Canvas,
    theme: Option<(Theme, u64)>,
    grid: Grid,
    target: Option<(Target, BlitSource)>,
    /// The shade's Scene, by generation, with the canvas uniforms it is drawn with.
    shade: Option<(u64, GpuScene, Canvas)>,
    last: Option<FrameKey>,
    recorded: u32,
}

impl CanvasGpu {
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &Renderer,
        frame: &CanvasFrame,
    ) -> CanvasGpu {
        CanvasGpu {
            scene: GpuScene::new(device, queue, &frame.scene.scene),
            generation: frame.scene.generation,
            selection: None,
            canvas: Canvas::new(device, renderer),
            theme: None,
            grid: Grid::new(device, renderer),
            target: None,
            shade: None,
            last: None,
            recorded: 0,
        }
    }

    /// How many frames have been recorded.
    pub fn recorded(&self) -> u32 {
        self.recorded
    }

    /// What has been written so far: (Scene buffers, canvas uniforms).
    pub fn writes(&self) -> (Writes, Writes) {
        (self.scene.writes(), self.canvas.writes())
    }
}

/// The pipelines and every canvas's GPU state. The app inserts one into egui-wgpu's
/// callback resources at start-up.
pub struct CanvasResources {
    /// The window's device, counting what the 3D pass allocates.
    context: GpuContext,
    renderer: Renderer,
    /// The 3D pass, for board canvases in 3D.
    meshes: MeshRenderer,
    blit: Blit,
    canvases: HashMap<egui::Id, CanvasGpu>,
    boards: HashMap<egui::Id, BoardGpu>,
    /// The board canvases on screen in 3D.
    shown: Vec<egui::Id>,
    /// Whether a picture at rest is drawn in one go.
    whole: bool,
}

impl CanvasResources {
    /// Pipelines for a window whose egui pass has `format` and `sample_count` samples. The
    /// offscreen frames share the format, so the copy changes no colour.
    pub fn new(
        context: GpuContext,
        format: wgpu::TextureFormat,
        sample_count: u32,
    ) -> CanvasResources {
        let device = &context.device;
        CanvasResources {
            renderer: Renderer::new(device, format),
            meshes: MeshRenderer::new(device, format),
            blit: Blit::new(device, format, sample_count),
            canvases: HashMap::new(),
            boards: HashMap::new(),
            shown: Vec::new(),
            whole: false,
            context,
        }
    }

    /// One canvas's GPU state, once it has been prepared.
    pub fn canvas(&self, id: egui::Id) -> Option<&CanvasGpu> {
        self.canvases.get(&id)
    }

    /// Brings `frame.canvas`'s offscreen frame up to date, recording into `encoder` only
    /// when something it shows changed. Returns whether it recorded.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        frame: &CanvasFrame,
    ) -> bool {
        let renderer = &self.renderer;
        let gpu = self
            .canvases
            .entry(frame.canvas)
            .or_insert_with(|| CanvasGpu::new(device, queue, renderer, frame));
        let key = FrameKey::of(frame);
        if gpu.last.as_ref() == Some(&key) {
            return false;
        }
        if gpu.generation != frame.scene.generation {
            // An edit's patch of the Scene uploaded writes only what changed; a Scene
            // further on, or a patch that does not fit, uploads the whole Scene.
            let patched = (frame.scene.patch.as_ref())
                .filter(|p| p.from == gpu.generation)
                .is_some_and(|p| gpu.scene.patch(queue, &p.patch));
            if !patched {
                gpu.scene.replace(device, queue, &frame.scene.scene);
            }
            gpu.generation = frame.scene.generation;
            // A new Scene starts with no marks; a patched one keeps the old marks, and
            // its new instances have none yet: marked again below, whatever they are.
            gpu.selection = patched.then_some((u64::MAX, u64::MAX));
        }
        let marks = (frame.selection.generation, frame.live.generation);
        if gpu.selection != Some(marks) {
            let live = &frame.live;
            let unmarked = frame.selection.objects.is_empty()
                && frame.selection.highlighted.is_empty()
                && live.hovered.is_none()
                && live.moving.is_empty()
                && live.hidden.is_empty();
            // A Scene with no marks needs no write for no marks.
            if gpu.selection.is_some() || !unmarked {
                let mut highlight = Highlight::new();
                if frame.selection.mask {
                    highlight.mask_rest();
                }
                highlight.mark_all(
                    frame.selection.highlighted.iter().copied(),
                    Flags::HIGHLIGHTED,
                );
                highlight.mark_all(frame.selection.objects.iter().copied(), Flags::SELECTED);
                highlight.mark_all(frame.selection.key, Flags::KEY);
                highlight.mark_all(live.hovered, Flags::HOVERED);
                highlight.mark_all(live.moving.iter().copied(), Flags::MOVING);
                highlight.mark_all(live.hidden.iter().copied(), Flags::HIDDEN);
                gpu.scene.set_highlight(queue, &highlight);
            }
            gpu.selection = Some(marks);
        }
        let colors = (frame.theme, frame.palette.generation);
        if gpu.theme != Some(colors) {
            gpu.canvas
                .set_palette(queue, &frame.palette.palette(frame.theme));
            gpu.theme = Some(colors);
        }
        let size = (frame.view.width.max(1), frame.view.height.max(1));
        if gpu.target.as_ref().map(|(t, _)| t.size()) != Some(size) {
            let target = Target::new(device, renderer, size.0, size.1);
            let source = self.blit.source(device, &target);
            gpu.target = Some((target, source));
        }
        gpu.canvas.set_moving_offset(frame.moving_offset);
        let (dim, mask) = frame.selection.strengths;
        gpu.canvas.set_strengths(dim, mask);
        gpu.canvas.set_view(queue, &gpu.scene, &frame.view);
        let grids: Vec<GridSpec> = (frame.grid.iter())
            .chain(&frame.local_grids)
            .cloned()
            .collect();
        gpu.grid.set_all(device, queue, &frame.view, &grids);
        let (target, _) = gpu.target.as_ref().expect("made above");
        let grid = &gpu.grid;
        match &frame.scene.layers {
            None => target.record_with(encoder, renderer, &gpu.canvas, &gpu.scene, None, |pass| {
                grid.draw(pass)
            }),
            Some(layers) => {
                target.record_layers(encoder, renderer, &gpu.canvas, &gpu.scene, layers, |pass| {
                    grid.draw(pass)
                })
            }
        }
        match &frame.shade {
            Some(shade) => {
                if gpu.shade.as_ref().map(|(g, ..)| *g) != Some(shade.generation) {
                    let scene = GpuScene::new(device, queue, &shade.scene);
                    // Its own uniforms: the view is relative to its own Scene's origin.
                    let mut canvas = Canvas::new(device, renderer);
                    canvas.set_palette(queue, &frame.palette.palette(frame.theme));
                    gpu.shade = Some((shade.generation, scene, canvas));
                }
                let (_, scene, canvas) = gpu.shade.as_mut().expect("set above");
                canvas.set_view(queue, scene, &frame.view);
                target.composite(encoder, renderer, canvas, scene, shade.opacity);
            }
            None => gpu.shade = None,
        }
        gpu.last = Some(key);
        gpu.recorded += 1;
        true
    }

    /// Copies `canvas`'s last frame into `pass`, whose viewport is the canvas's rectangle.
    pub fn paint(&self, canvas: egui::Id, pass: &mut wgpu::RenderPass<'_>) {
        if let Some((_, source)) = self.canvases.get(&canvas).and_then(|c| c.target.as_ref()) {
            self.blit.draw(pass, source);
        }
    }

    /// Drops the GPU state of canvases not in `keep` (closed tabs).
    pub fn retain(&mut self, keep: &[egui::Id]) {
        self.canvases.retain(|id, _| keep.contains(id));
        self.boards.retain(|id, _| keep.contains(id));
    }
}

/// The paint callback egui runs for a canvas. It holds the Scene weakly: the Shell holds
/// it while it is the one shown, and a frame's output kept after it was drawn never
/// shares it, so an edit patches the Scene in place rather than copying it.
struct PaintCanvas {
    frame: CanvasFrame,
    scene: std::sync::Weak<Scene>,
}

impl egui_wgpu::CallbackTrait for PaintCanvas {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        // A Scene gone since this frame was laid out has a newer frame coming.
        if let (Some(res), Some(scene)) =
            (resources.get_mut::<CanvasResources>(), self.scene.upgrade())
        {
            let frame = CanvasFrame {
                scene: SceneHandle {
                    scene,
                    ..self.frame.scene.clone()
                },
                ..self.frame.clone()
            };
            res.prepare(device, queue, encoder, &frame);
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        if let Some(res) = resources.get::<CanvasResources>() {
            res.paint(self.frame.canvas, pass);
        }
    }
}

/// Adds the paint callback that draws `frame` into `rect`.
pub fn paint(painter: &egui::Painter, rect: egui::Rect, mut frame: CanvasFrame) {
    let scene = Arc::downgrade(&std::mem::take(&mut frame.scene.scene));
    painter.add(egui_wgpu::Callback::new_paint_callback(
        rect,
        PaintCanvas { frame, scene },
    ));
}
