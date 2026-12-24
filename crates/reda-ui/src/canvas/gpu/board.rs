//! A board canvas in 3D, on the GPU: its 3D Scene uploaded once per build, drawn by
//! `reda-render`'s 3D pass into its own target, and copied into egui's pass. A frame
//! re-records only when the Scene, camera, size, quality or background changed: a view that
//! moves is drawn at one quality, and its first frame at rest at the other.
//!
//! Where the quality at rest is the mean of many pictures (Progressive, temporal
//! antialiasing), a view that stands still gets them a piece at a time:
//! each piece about what the
//! GPU draws between two frames of the window, and none before the last is done, so whatever
//! the user does next waits for one piece at most. [`BoardGpu::refining`] says that there is
//! more to come; once it is false the window draws nothing.
//!
//! What the GPU can't do ends in the
//! canvas's [`BoardStatus`]: the last whole Scene stays up, marked stale, or the view is
//! unavailable. A failed try is not made again until the Scene, the size or the memory
//! limits change or the user asks ([`BoardStatus::retry`]).
//!
//! A quality level the GPU can't draw is another matter:
//! the next one below it is
//! drawn, and [`BoardStatus::fallbacks`] says so while it lasts.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use reda_engine::model::Uuid;
use reda_engine::render::gpu::{
    Blit, BlitSource, Drawn, FailureKind, GpuContext, GpuFailure, MeshCanvas, MeshFrame,
    MeshRenderer, MeshTarget, wgpu,
};
use reda_engine::render::{MemoryLimits, Quality, QualityFallback, Rgba};

use super::CanvasResources;
use crate::view3d::gpu::{BoardMeshes, mesh_view, upload};
use crate::view3d::{Orbit, Scene3dHandle};

/// What a board canvas in 3D has up.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum BoardView {
    /// What was last asked for.
    #[default]
    Ready,
    /// An earlier picture: the last one asked for failed.
    Stale(GpuFailure),
    /// Nothing.
    Unavailable(GpuFailure),
}

impl BoardView {
    /// Why it is not what was asked for.
    pub fn failure(&self) -> Option<&GpuFailure> {
        match self {
            BoardView::Ready => None,
            BoardView::Stale(failure) | BoardView::Unavailable(failure) => Some(failure),
        }
    }
}

/// A board canvas's [`BoardView`], shared between its paint callback, which finds out, and
/// the canvas's widgets, which say so.
#[derive(Clone, Debug, Default)]
pub struct BoardStatus(Arc<Mutex<Status>>);

/// The same canvas's.
impl PartialEq for BoardStatus {
    fn eq(&self, other: &BoardStatus) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Debug, Default)]
struct Status {
    view: BoardView,
    fallbacks: Vec<QualityFallback>,
    retries: u32,
}

impl BoardStatus {
    fn lock(&self) -> MutexGuard<'_, Status> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn view(&self) -> BoardView {
        self.lock().view.clone()
    }

    /// Tries what failed again with the next frame.
    pub fn retry(&self) {
        self.lock().retries += 1;
    }

    /// Notes what is up now; returns whether that is news.
    pub fn set(&self, view: BoardView) -> bool {
        let mut status = self.lock();
        let news = status.view != view;
        status.view = view;
        news
    }

    /// The quality settings drawn at a lower level than asked, and why.
    pub fn fallbacks(&self) -> Vec<QualityFallback> {
        self.lock().fallbacks.clone()
    }

    /// Notes what quality was given up; returns whether that is news.
    pub fn set_fallbacks(&self, fallbacks: Vec<QualityFallback>) -> bool {
        let mut status = self.lock();
        let news = status.fallbacks != fallbacks;
        status.fallbacks = fallbacks;
        news
    }

    fn retries(&self) -> u32 {
        self.lock().retries
    }
}

/// Everything one frame of one board canvas in 3D shows.
#[derive(Clone)]
pub struct BoardFrame {
    /// Which canvas: its GPU state is kept under this id between frames.
    pub canvas: egui::Id,
    pub scene: Scene3dHandle,
    pub orbit: Orbit,
    /// The canvas's size in points, which the camera's zoom is in.
    pub points: egui::Vec2,
    /// Its size in physical pixels: the offscreen target's.
    pub pixels: (u32, u32),
    /// What the frame clears to; transparent shows what the canvas painted behind it.
    pub background: Rgba,
    /// What the Show set draws, and the objects selected.
    pub show: reda_3d::Show,
    pub selected: Arc<BTreeSet<Uuid>>,
    /// The quality asked for at rest and while the view moves; what the GPU can't do falls
    /// back.
    pub quality: Quality,
    pub moving_quality: Quality,
    /// Whether the user has hold of the view, or it is on its way somewhere: then it moves
    /// even in a frame it stands still in. A changed camera counts as moving without.
    pub held: bool,
    /// The user's limits on 3D GPU memory.
    pub limits: MemoryLimits,
    /// Where the frame says what came of it.
    pub status: BoardStatus,
}

/// What a recorded frame depended on.
#[derive(Clone, PartialEq)]
struct FrameKey {
    generation: u64,
    show: reda_3d::Show,
    selected: Arc<BTreeSet<Uuid>>,
    orbit: Orbit,
    points: egui::Vec2,
    pixels: (u32, u32),
    background: Rgba,
    /// As drawn, not as asked for.
    quality: Quality,
    /// Whether it carries the pictures before it along, as temporal antialiasing does while
    /// the view moves and never at rest.
    carries: bool,
}

/// What a failed try depended on: until one of these changes, it would fail again.
#[derive(Clone, PartialEq)]
struct Attempt {
    generation: u64,
    pixels: (u32, u32),
    quality: Quality,
    carries: bool,
    limits: MemoryLimits,
    retries: u32,
}

/// How many pictures the first mean shown at rest is of: as many as the default takes while
/// the view moves, so no edge gets worse as it stops or an object is selected.
const FIRST: u32 = 4;

/// How many updates a view held still gets from temporal antialiasing: all its places.
const HELD: u32 = 16;

/// How much of a picture at rest is drawn at a time.
#[derive(Default)]
struct Pace {
    /// How many rows; 0 before the first.
    rows: u64,
    /// The last piece, and in how many frames since it was not done yet.
    last: Option<(Drawn, u32)>,
}

impl Pace {
    /// Whether the last piece is done. Then the next is larger when there was time to spare,
    /// and smaller when frames had to wait.
    fn ready(&mut self, context: &GpuContext) -> bool {
        let Some((drawn, waited)) = &mut self.last else {
            return true;
        };
        if !drawn.yet(context) {
            *waited += 1;
            return false;
        }
        self.rows = Pace::after(self.rows, *waited);
        self.last = None;
        true
    }

    /// How many rows to draw after a piece of `rows` that `waited` frames found not done.
    fn after(rows: u64, waited: u32) -> u64 {
        match waited {
            0 => rows.saturating_mul(2),
            waited => rows / u64::from(waited),
        }
    }

    /// How many rows of a picture `height` high to draw now: at first an eighth of it, and
    /// never less than a 64th nor more than 4 of them.
    fn rows(&self, height: u32) -> u64 {
        let height = u64::from(height);
        match self.rows {
            0 => height.div_ceil(8),
            rows => rows.clamp(height.div_ceil(64), 4 * height),
        }
    }

    /// Notes that `rows` rows were just drawn.
    fn drew(&mut self, context: &GpuContext, rows: u64) {
        self.rows = rows;
        self.last = Some((context.mark(), 0));
    }
}

/// One board canvas's 3D state on the GPU.
pub struct BoardGpu {
    /// The Scene uploaded, its generation and its meshes: replaced only by a whole one.
    uploaded: Option<(u64, Arc<reda_3d::Scene>, BoardMeshes)>,
    canvas: MeshCanvas,
    target: Option<(MeshTarget, BlitSource)>,
    /// The Show set and selection the uploaded copies are coloured for.
    styled: Option<(reda_3d::Show, Arc<BTreeSet<Uuid>>)>,
    last: Option<FrameKey>,
    /// The camera of the last frame, drawn or not.
    looked: Option<Orbit>,
    /// Whether that frame was drawn as moving with nothing left to move it.
    settling: bool,
    /// Whether the next frame makes the same picture better.
    refining: bool,
    pace: Pace,
    /// How many updates temporal antialiasing had since the camera last changed.
    held: u32,
    failed: Option<Attempt>,
    recorded: u32,
    uploads: u32,
}

/// What drawing a board needs besides its own state.
struct Drawing<'a> {
    context: &'a GpuContext,
    renderer: &'a MeshRenderer,
    blit: &'a Blit,
    /// Every other board canvas's state, and the canvases on screen in 3D: the others'
    /// make room when the budget is short.
    others: &'a mut HashMap<egui::Id, BoardGpu>,
    shown: &'a [egui::Id],
    /// Whether to draw a picture at rest in one go.
    whole: bool,
}

impl Drawing<'_> {
    /// Does `work`, once more after dropping what no canvas on screen uses when the budget
    /// is too small for it.
    fn with_room<T>(
        &mut self,
        mut work: impl FnMut(&Self) -> Result<T, GpuFailure>,
    ) -> Result<T, GpuFailure> {
        match work(self) {
            Err(e) if e.kind == FailureKind::Budget => {
                let before = self.others.len();
                self.others.retain(|id, _| self.shown.contains(id));
                match self.others.len() < before {
                    true => work(self),
                    false => Err(e),
                }
            }
            done => done,
        }
    }
}

impl BoardGpu {
    /// How many frames have been recorded.
    pub fn recorded(&self) -> u32 {
        self.recorded
    }

    /// What its last frame was drawn into, once there is one.
    pub fn target(&self) -> Option<&MeshTarget> {
        self.target.as_ref().map(|(target, _)| target)
    }

    /// Whether a view that has just stopped waits for its picture at rest: the next frame
    /// draws it.
    pub fn settling(&self) -> bool {
        self.settling
    }

    /// Whether what is up gets better with the next frames, though nothing changes. They say
    /// how: draws nothing while the last piece is still being drawn.
    pub fn refining(&self) -> bool {
        self.refining
    }

    /// How many Scenes have been put up, those shared with another view included.
    pub fn uploads(&self) -> u32 {
        self.uploads
    }

    /// Draws `frame`. `retried` is false while nothing a failed try depended on changed:
    /// then the Scene already uploaded is drawn, without trying the new one again. Returns
    /// what kept the frame's own Scene from being drawn, if anything did.
    fn draw(
        &mut self,
        drawing: &mut Drawing<'_>,
        frame: &BoardFrame,
        key: &FrameKey,
        retried: bool,
    ) -> Result<Option<GpuFailure>, GpuFailure> {
        let limits = &frame.limits;
        let mut old = None;
        let current = (self.uploaded.as_ref()).is_some_and(|(g, ..)| *g == key.generation);
        if !current && retried {
            // Nothing built yet draws the background alone.
            let scene = frame.scene.scene.clone().unwrap_or_default();
            // Another view of the same board has the meshes up already.
            let made = drawing.with_room(|d| {
                let other = (d.others.values().filter_map(|b| b.uploaded.as_ref()))
                    .find(|(_, theirs, _)| Arc::ptr_eq(theirs, &scene));
                match other {
                    Some((.., meshes)) => meshes.again(d.context, limits),
                    None => upload(d.context, limits, &scene),
                }
            });
            match made {
                Ok(meshes) => {
                    self.uploaded = Some((key.generation, scene, meshes));
                    self.uploads += 1;
                    self.styled = None;
                }
                // The last whole Scene stays; nothing on a lost device does.
                Err(e) if self.uploaded.is_some() && e.kind != FailureKind::DeviceLost => {
                    old = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        let Some((_, scene, meshes)) = &mut self.uploaded else {
            return Ok(None);
        };
        let quality = key.quality;
        let size = (frame.pixels.0.max(1), frame.pixels.1.max(1));
        // The mean of several pictures takes the same textures for any number of them.
        let fits = (self.target.as_mut()).is_some_and(|(t, _)| {
            t.size() == size && (t.quality() == quality || t.retune(quality))
        });
        let traced = quality.shadows.rays() == 0 || meshes.meshes.is_traced();
        let ready = fits && traced;
        if !(retried || ready)
            && let Some(failure) = frame.status.view().failure()
        {
            return Err(failure.clone());
        }
        drawing.with_room(|d| meshes.ready(d.context, limits, scene, quality))?;
        if !fits {
            let make =
                |d: &Drawing<'_>| MeshTarget::new(d.context, limits, d.renderer, size, quality);
            let made = match (drawing.with_room(make), &self.target) {
                // The old one's memory is enough: the last picture goes, as the next one is
                // sure to fit.
                (Err(e), Some((old, _)))
                    if e.kind == FailureKind::Budget
                        && (limits.budget)
                            .is_some_and(|b| e.required.saturating_sub(old.bytes()) <= b) =>
                {
                    self.target = None;
                    self.last = None;
                    make(drawing)
                }
                (made, _) => made,
            };
            let target = made?;
            let source = (drawing.blit).source_texture(&drawing.context.device, target.texture());
            self.target = Some((target, source));
        }
        let style = (frame.show, frame.selected.clone());
        if self.styled.as_ref() != Some(&style) {
            let (show, selected) = (&style.0, &style.1);
            self.styled = None;
            drawing.with_room(|d| meshes.restyle(d.context, limits, scene, show, selected))?;
            self.styled = Some(style);
        }
        self.canvas.set_background(frame.background);
        let view = mesh_view(&frame.orbit, frame.points, meshes.bounds());
        self.canvas.set_view(&view);
        // The picture up is of the same view, drawn as it moved: it stays until the one at
        // rest is no worse.
        let kept = fits && (self.last.as_ref()).is_some_and(|last| last.differs_in_quality(key));
        let cut = !(self.last.as_ref()).is_some_and(|last| last.leads_to(key));
        self.held = 0;
        self.pace.last = None;
        self.picture(drawing, frame, key, Some(Start { kept, cut }))?;
        self.recorded += 1;
        Ok(old)
    }

    /// Draws `frame`, or its next piece without a `start`, of what is uploaded and into the
    /// target there is.
    fn picture(
        &mut self,
        drawing: &Drawing<'_>,
        frame: &BoardFrame,
        key: &FrameKey,
        start: Option<Start>,
    ) -> Result<(), GpuFailure> {
        let (Some((.., meshes)), Some((target, _))) = (&self.uploaded, &mut self.target) else {
            return Ok(());
        };
        let context = drawing.context;
        let order = meshes.order(frame.orbit.basis().forward, frame.orbit.eye(frame.points));
        let mesh_frame = MeshFrame {
            context,
            limits: &frame.limits,
            renderer: drawing.renderer,
            canvas: &self.canvas,
            meshes: &meshes.meshes,
            order: &order,
        };
        let antialiasing = key.quality.antialiasing;
        let height = target.size().1;
        let mut rows = height.into();
        if key.carries {
            target.follow(&mesh_frame, start.is_some_and(|s| s.cut))?;
            self.held += 1;
            self.refining = frame.held && self.held < HELD;
        } else if !antialiasing.refines() {
            target.draw(&mesh_frame)?;
            self.refining = false;
        } else {
            let least = if frame.held { 1 } else { FIRST };
            rows = match start {
                _ if drawing.whole => u64::MAX,
                // Nothing of this view is up.
                Some(Start { kept: false, .. }) => u64::from(least) * u64::from(height),
                _ => self.pace.rows(height),
            };
            if start.is_some() {
                target.restart();
            }
            target.refine(&mesh_frame, rows, least)?;
            self.refining = !target.is_whole();
        }
        if self.refining {
            self.pace.drew(context, rows);
        }
        Ok(())
    }
}

/// How a picture that isn't the last one's next piece starts.
#[derive(Clone, Copy)]
struct Start {
    /// The one up may stay until there is a better one.
    kept: bool,
    /// Nothing of the one up may be carried along.
    cut: bool,
}

impl FrameKey {
    /// Whether `next` is the same view, drawn at another quality.
    fn differs_in_quality(&self, next: &FrameKey) -> bool {
        let same = FrameKey {
            quality: next.quality,
            carries: next.carries,
            ..self.clone()
        };
        same == *next
    }

    /// Whether only the camera moved on from this to `next`, and not in a jump.
    fn leads_to(&self, next: &FrameKey) -> bool {
        let same = FrameKey {
            orbit: next.orbit,
            ..self.clone()
        };
        let (a, b) = (&self.orbit, &next.orbit);
        let (f, g) = (a.basis().forward, b.basis().forward);
        let turned: f64 = (0..3).map(|i| f[i] * g[i]).sum();
        same == *next
            && a.projection == b.projection
            && turned > JUMP.cos()
            && (0.5..2.0).contains(&(a.mm_per_point / b.mm_per_point))
    }
}

/// How far a view turns in one frame at most without counting as a jump, in radians.
const JUMP: f64 = std::f64::consts::FRAC_PI_6;

impl CanvasResources {
    /// One board canvas's 3D state, once it has been prepared.
    pub fn board(&self, id: egui::Id) -> Option<&BoardGpu> {
        self.boards.get(&id)
    }

    /// Notes which board canvases are on screen in 3D: the memory of the others is given
    /// up before a budget refuses one of these.
    pub fn note_shown(&mut self, boards: Vec<egui::Id>) {
        self.shown = boards;
    }

    /// Draws every picture at rest in one go from now on, as a test that looks at it needs.
    pub fn draw_whole(&mut self) {
        self.whole = true;
    }

    /// The window's device, whose support a test may pretend.
    pub fn context(&self) -> &GpuContext {
        &self.context
    }

    /// Brings `frame.canvas`'s 3D frame up to date, drawing only when something it shows
    /// changed, and says how it went in `frame.status`. Returns whether it drew.
    pub fn prepare_board(&mut self, frame: &BoardFrame) -> bool {
        // Looked up every time: a level the GPU lacked is back as soon as it can draw it.
        let support = self.context.support();
        let (rest, mut fallbacks) = support.resolve(frame.quality);
        let (moving, more) = support.resolve(frame.moving_quality);
        for fallback in more {
            if !fallbacks.contains(&fallback) {
                fallbacks.push(fallback);
            }
        }
        frame.status.set_fallbacks(fallbacks);
        let (context, renderer) = (&self.context, &self.meshes);
        let mut board = (self.boards.remove(&frame.canvas)).unwrap_or_else(|| BoardGpu {
            uploaded: None,
            canvas: MeshCanvas::new(&context.device, renderer),
            target: None,
            styled: None,
            last: None,
            looked: None,
            settling: false,
            refining: false,
            pace: Pace::default(),
            held: 0,
            failed: None,
            recorded: 0,
            uploads: 0,
        });
        let turned = (board.looked.replace(frame.orbit)).is_some_and(|o| o != frame.orbit);
        let moves = turned || frame.held;
        let quality = if moves { moving } else { rest };
        let carries = moves && moving.antialiasing.temporal();
        board.settling = turned && !frame.held && (moving != rest || carries);
        let key = FrameKey {
            generation: frame.scene.generation,
            show: frame.show,
            selected: frame.selected.clone(),
            orbit: frame.orbit,
            points: frame.points,
            pixels: frame.pixels,
            background: frame.background,
            quality,
            carries,
        };
        let attempt = Attempt {
            generation: frame.scene.generation,
            pixels: frame.pixels,
            quality,
            carries,
            limits: frame.limits,
            retries: frame.status.retries(),
        };
        let again = board.failed.as_ref() == Some(&attempt);
        let unavailable = matches!(frame.status.view(), BoardView::Unavailable(_));
        let same = board.last.as_ref() == Some(&key);
        let mut drawing = Drawing {
            context,
            renderer,
            blit: &self.blit,
            others: &mut self.boards,
            shown: &self.shown,
            whole: self.whole,
        };
        let finer = same && board.refining && (again || board.failed.is_none());
        let idle = (again && (same || unavailable)) || (same && board.failed.is_none());
        let recorded = if idle && !finer {
            false
        } else if finer && !board.pace.ready(context) {
            // Nothing piles up on a slow GPU.
            false
        } else {
            let drawn = match finer {
                true => (board.picture(&drawing, frame, &key, None)).map(|()| {
                    board.recorded += 1;
                    None
                }),
                false => {
                    board.refining = false;
                    board.draw(&mut drawing, frame, &key, !again)
                }
            };
            let recorded = drawn.is_ok();
            let view = match drawn {
                // Not tried again: what it failed for still stands.
                Ok(None) if again => frame.status.view(),
                Ok(None) => BoardView::Ready,
                Ok(Some(failure)) => BoardView::Stale(failure),
                Err(failure) => match (&board.last, failure.kind) {
                    (Some(_), kind) if kind != FailureKind::DeviceLost => BoardView::Stale(failure),
                    _ => BoardView::Unavailable(failure),
                },
            };
            if !recorded {
                board.refining = false;
            }
            board.failed = (view != BoardView::Ready).then_some(attempt);
            if recorded {
                board.last = Some(key);
            }
            frame.status.set(view);
            recorded
        };
        self.boards.insert(frame.canvas, board);
        recorded
    }

    /// Lays board canvas `canvas`'s last 3D frame over `pass`: a frame on a transparent
    /// background shows what the canvas painted behind it (the gradient background).
    pub fn paint_board(&self, canvas: egui::Id, pass: &mut wgpu::RenderPass<'_>) {
        let board = self.boards.get(&canvas).filter(|b| b.last.is_some());
        if let Some((_, source)) = board.and_then(|b| b.target.as_ref()) {
            self.blit.draw_over(pass, source);
        }
    }
}

/// The paint callback egui runs for a board canvas in 3D.
struct PaintBoard {
    frame: BoardFrame,
    ctx: egui::Context,
}

impl egui_wgpu::CallbackTrait for PaintBoard {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(res) = resources.get_mut::<CanvasResources>() {
            let status = &self.frame.status;
            let before = (status.view(), status.fallbacks());
            res.prepare_board(&self.frame);
            let more = (res.board(self.frame.canvas)).is_some_and(|b| b.settling() || b.refining());
            if more || (status.view(), status.fallbacks()) != before {
                // The view stands still from the next frame on or gets better with it, or the
                // canvas's widgets were laid out before this was known.
                self.ctx.request_repaint();
            }
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let up = !matches!(self.frame.status.view(), BoardView::Unavailable(_));
        if up && let Some(res) = resources.get::<CanvasResources>() {
            res.paint_board(self.frame.canvas, pass);
        }
    }
}

/// Adds the paint callback that draws `frame` into `rect`.
pub fn paint_board(painter: &egui::Painter, rect: egui::Rect, frame: BoardFrame) {
    painter.add(egui_wgpu::Callback::new_paint_callback(
        rect,
        PaintBoard {
            frame,
            ctx: painter.ctx().clone(),
        },
    ));
}
