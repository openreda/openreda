//! A board canvas in 3D, on the GPU: its 3D Scene uploaded once per build, drawn by
//! `reda-render`'s 3D pass into its own 4× MSAA target, and copied into egui's pass. A
//! frame re-records only when the Scene, camera, size or background changed.

use std::collections::BTreeSet;
use std::sync::Arc;

use reda_engine::model::Uuid;
use reda_engine::render::Rgba;
use reda_engine::render::gpu::{BlitSource, MeshCanvas, MeshTarget, wgpu};

use super::CanvasResources;
use crate::view3d::gpu::{BoardMeshes, mesh_view, upload};
use crate::view3d::{Orbit, Scene3dHandle};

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
}

/// One board canvas's 3D state on the GPU.
pub struct BoardGpu {
    generation: Option<u64>,
    meshes: Option<BoardMeshes>,
    canvas: MeshCanvas,
    target: Option<(MeshTarget, BlitSource)>,
    last: Option<FrameKey>,
    recorded: u32,
    uploads: u32,
}

impl BoardGpu {
    /// How many frames have been recorded.
    pub fn recorded(&self) -> u32 {
        self.recorded
    }

    /// How many Scenes have been uploaded.
    pub fn uploads(&self) -> u32 {
        self.uploads
    }
}

impl CanvasResources {
    /// One board canvas's 3D state, once it has been prepared.
    pub fn board(&self, id: egui::Id) -> Option<&BoardGpu> {
        self.boards.get(&id)
    }

    /// Brings `frame.canvas`'s 3D frame up to date, recording into `encoder` only when
    /// something it shows changed. Returns whether it recorded.
    pub fn prepare_board(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        frame: &BoardFrame,
    ) -> bool {
        let renderer = &self.meshes;
        let gpu = self.boards.entry(frame.canvas).or_insert_with(|| BoardGpu {
            generation: None,
            meshes: None,
            canvas: MeshCanvas::new(device, renderer),
            target: None,
            last: None,
            recorded: 0,
            uploads: 0,
        });
        let key = FrameKey {
            generation: frame.scene.generation,
            show: frame.show,
            selected: frame.selected.clone(),
            orbit: frame.orbit,
            points: frame.points,
            pixels: frame.pixels,
            background: frame.background,
        };
        if gpu.last.as_ref() == Some(&key) {
            return false;
        }
        // Nothing built yet draws the background alone.
        let empty = reda_3d::Scene::default();
        let scene = frame.scene.scene.as_deref().unwrap_or(&empty);
        let uploaded = gpu.generation != Some(frame.scene.generation) || gpu.meshes.is_none();
        if uploaded {
            gpu.meshes = Some(upload(device, scene));
            gpu.generation = Some(frame.scene.generation);
            gpu.uploads += 1;
        }
        let restyle = gpu
            .last
            .as_ref()
            .is_none_or(|last| uploaded || last.show != key.show || last.selected != key.selected);
        if restyle && let Some(meshes) = gpu.meshes.as_mut() {
            meshes.restyle(queue, scene, &frame.show, &frame.selected);
        }
        let size = (frame.pixels.0.max(1), frame.pixels.1.max(1));
        if gpu.target.as_ref().map(|(t, _)| t.size()) != Some(size) {
            let target = MeshTarget::new(device, renderer, size.0, size.1);
            let source = self.blit.source_texture(device, target.texture());
            gpu.target = Some((target, source));
        }
        gpu.canvas.set_background(frame.background);
        let (target, _) = gpu.target.as_ref().expect("made above");
        let meshes = gpu.meshes.as_ref().expect("uploaded above");
        let view = mesh_view(&frame.orbit, frame.points, meshes.bounds());
        gpu.canvas.set_view(queue, &view);
        let eye = frame.orbit.eye(frame.points);
        let order = meshes.order(frame.orbit.basis().forward, eye);
        target.record(encoder, renderer, &gpu.canvas, &meshes.meshes, &order);
        gpu.last = Some(key);
        gpu.recorded += 1;
        true
    }

    /// Lays board canvas `canvas`'s last 3D frame over `pass`: a frame on a transparent
    /// background shows what the canvas painted behind it (the gradient background).
    pub fn paint_board(&self, canvas: egui::Id, pass: &mut wgpu::RenderPass<'_>) {
        if let Some((_, source)) = self.boards.get(&canvas).and_then(|c| c.target.as_ref()) {
            self.blit.draw_over(pass, source);
        }
    }
}

/// The paint callback egui runs for a board canvas in 3D.
struct PaintBoard(BoardFrame);

impl egui_wgpu::CallbackTrait for PaintBoard {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(res) = resources.get_mut::<CanvasResources>() {
            res.prepare_board(device, queue, encoder, &self.0);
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
            res.paint_board(self.0.canvas, pass);
        }
    }
}

/// Adds the paint callback that draws `frame` into `rect`.
pub fn paint_board(painter: &egui::Painter, rect: egui::Rect, frame: BoardFrame) {
    painter.add(egui_wgpu::Callback::new_paint_callback(
        rect,
        PaintBoard(frame),
    ));
}
