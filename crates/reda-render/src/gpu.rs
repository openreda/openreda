//! The wgpu backend: draws a [`Scene`] as instanced SDF primitives with analytic
//! anti-aliasing into a 4× MSAA target.
//!
//! The pieces are independent of any window or surface, so the app can wrap them in an
//! `egui_wgpu` paint callback and `document.render` can run them headless:
//!
//! - [`Renderer`]: the pipeline for one target format. Make one per device and format.
//! - [`GpuScene`]: a Scene's geometry, uploaded once ([`GpuScene::new`], and
//!   [`GpuScene::replace`] when the Document changes), plus its per-instance flag buffer
//!   ([`GpuScene::set_highlight`]), which is written without touching the geometry. The
//!   instances are split across as many buffers as the device's `max_buffer_size` needs,
//!   and view labels' glyphs are drawn from a glyph atlas (`gpu/atlas.rs`), one quad each.
//! - [`Canvas`]: the per-canvas view transform and palette. A frame writes only the view.
//! - [`Renderer::draw`] records the draw into any render pass with the renderer's format
//!   and [`SAMPLE_COUNT`]; [`Target`] is an offscreen MSAA texture with its resolve texture.
//! - [`Grid`]: the canvas grid, drawn by a shader into the canvas pass after the Scene.
//! - [`Blit`]: copies a [`Target`]'s frame into a window's pass (egui's, in the app).
//! - [`Headless`]: a device of its own (a software adapter when there is one) that renders
//!   a Scene to an [`Image`].
//! - [`MeshRenderer`] and its [`GpuMeshes`], [`MeshCanvas`] and [`MeshTarget`]: the 3D
//!   pass, drawing placed triangle meshes in Studio light from plain slices (see `gpu/mesh.rs`).
//! - [`GpuContext`]: the device those allocate on, counting what they take against the
//!   user's [`MemoryLimits`](crate::MemoryLimits) and turning what fails into a
//!   [`GpuFailure`]. The 2D canvas is outside it.

mod atlas;
mod blit;
mod context;
mod failure;
mod grid;
mod headless;
mod instances;
mod mesh;
mod support;
mod target;

use std::ops::Range;

use reda_model::geom::Point;
use wgpu::util::DeviceExt;

use crate::color::{ColorKey, Palette, Rgba};
use crate::scene::{Scene, SceneLayer};
use crate::view::View;

pub use blit::{Blit, BlitSource};
pub use context::{Drawn, GpuContext, Memory, Reservation};
pub use failure::{FailureKind, GpuFailure, Resource};
pub use grid::{Grid, GridArea, GridQuad, GridSector, GridSpec, MAX_HOLES, PolarSpec};
pub use headless::{Headless, RenderError};

pub use crate::image::Image;
pub use instances::{Flags, Highlight};
pub use mesh::{
    DEPTH_FORMAT, GpuMeshes, MeshCanvas, MeshData, MeshFrame, MeshInstance, MeshRenderer,
    MeshTarget, MeshView,
};
pub use support::wanted_features;
pub use target::Target;
/// The wgpu this backend is built on, so embedders use the same version.
pub use wgpu;

/// The MSAA sample count every canvas pass uses (4× is guaranteed on WebGPU).
pub const SAMPLE_COUNT: u32 = 4;

const VIEW_SIZE: u64 = 48;
const PALETTE_SIZE: u64 = 16 * (1 + ColorKey::SLOTS as u64);

/// The canvas pipeline for one target format.
pub struct Renderer {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    composite: wgpu::RenderPipeline,
    composite_layout: wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
}

impl Renderer {
    /// Builds the pipeline for render passes into `format` with [`SAMPLE_COUNT`] samples.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Renderer {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("reda canvas shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gpu/scene.wgsl").into()),
        });
        let uniform = |binding, size| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("reda canvas uniforms"),
            entries: &[uniform(0, VIEW_SIZE), uniform(1, PALETTE_SIZE)],
        });
        let atlas = atlas_layout(device);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("reda canvas layout"),
            bind_group_layouts: &[Some(&layout), Some(&atlas)],
            immediate_size: 0,
        });
        let instance_attrs = wgpu::vertex_attr_array![
            0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Float32x2,
            4 => Uint32x2, 5 => Float32x2,
        ];
        let flag_attrs = wgpu::vertex_attr_array![6 => Uint32];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("reda canvas pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[
                    Some(wgpu::VertexBufferLayout {
                        array_stride: instances::INSTANCE_SIZE,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &instance_attrs,
                    }),
                    Some(wgpu::VertexBufferLayout {
                        array_stride: 4,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &flag_attrs,
                    }),
                ],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: SAMPLE_COUNT,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let (composite, composite_layout) = composite_pipeline(device, format);
        Renderer {
            pipeline,
            layout,
            composite,
            composite_layout,
            format,
        }
    }

    /// Blends a Layer texture bound by `source` over a single-sample pass at `opacity`.
    fn composite(&self, pass: &mut wgpu::RenderPass<'_>, source: &wgpu::BindGroup, opacity: f32) {
        let thousandths = (opacity.clamp(0.0, 1.0) * 1000.0).round() as u32;
        pass.set_pipeline(&self.composite);
        pass.set_bind_group(0, source, &[]);
        pass.draw(3 * thousandths..3 * thousandths + 3, 0..1);
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Records the draw of `scene` as `canvas` shows it into `pass`, which must target the
    /// renderer's format with [`SAMPLE_COUNT`] samples. `layers` picks the Layers to draw
    /// and their order (bottom first); `None` draws every Layer in Scene order.
    pub fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        canvas: &Canvas,
        scene: &GpuScene,
        layers: Option<&[SceneLayer]>,
    ) {
        if scene.encoded.count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &canvas.bind_group, &[]);
        pass.set_bind_group(1, &scene.atlas, &[]);
        let ranges: Vec<Range<u32>> = match layers {
            None => (scene.encoded.layers.iter())
                .flat_map(|(_, slots)| slots.drawn())
                .collect(),
            Some(layers) => layers
                .iter()
                .filter_map(|l| scene.layer_ranges(*l))
                .flatten()
                .collect(),
        };
        // Ranges in order, each across the buffers it spans, so draw order holds.
        let mut bound = None;
        for range in ranges {
            for (i, chunk) in scene.chunks.iter().enumerate() {
                let start = range.start.max(chunk.range.start);
                let end = range.end.min(chunk.range.end);
                if start >= end {
                    continue;
                }
                if bound != Some(i) {
                    pass.set_vertex_buffer(0, chunk.instances.slice(..));
                    pass.set_vertex_buffer(1, chunk.flags.slice(..));
                    bound = Some(i);
                }
                pass.draw(0..6, start - chunk.range.start..end - chunk.range.start);
            }
        }
    }
}

/// The glyph atlas binding: the texture and its sampler. Both [`Renderer`] and
/// [`GpuScene`] make it; equal layouts are interchangeable.
fn atlas_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("reda glyph atlas"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

/// The pipeline that blends a resolved Layer texture over the frame (`gpu/composite.wgsl`).
fn composite_pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> (wgpu::RenderPipeline, wgpu::BindGroupLayout) {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("reda composite shader"),
        source: wgpu::ShaderSource::Wgsl(include_str!("gpu/composite.wgsl").into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("reda composite source"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("reda composite layout"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("reda composite pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    (pipeline, layout)
}

/// How many times each kind of buffer has been written, for checking that a frame writes
/// only what it must.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Writes {
    /// Geometry uploads: one per [`GpuScene::new`] or [`GpuScene::replace`].
    pub geometry: u32,
    /// Flag buffer writes.
    pub flags: u32,
    /// View transform writes.
    pub view: u32,
    /// Palette writes.
    pub palette: u32,
    /// Patches: an edit's instances written into the uploaded geometry
    /// ([`GpuScene::patch`]).
    pub patches: u32,
}

/// A Scene's geometry on the GPU, with its per-instance flag buffers and glyph atlas.
pub struct GpuScene {
    chunks: Vec<Chunk>,
    atlas: wgpu::BindGroup,
    /// The atlas's cells (its texels are on the GPU), for laying out a patch's labels.
    cells: atlas::Atlas,
    encoded: instances::Encoded,
    bounds: Option<(Point, Point)>,
    writes: Writes,
}

/// One instance buffer and its flag buffer, holding the instances `range`.
struct Chunk {
    instances: wgpu::Buffer,
    flags: wgpu::Buffer,
    range: Range<u32>,
}

impl GpuScene {
    /// Uploads `scene`'s geometry, with no object marked, in buffers no larger than the
    /// device's `max_buffer_size`.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene) -> GpuScene {
        GpuScene::within(device, queue, scene, device.limits().max_buffer_size)
    }

    /// [`new`](Self::new), with no buffer over `max_bytes` (nor the device's limit).
    pub fn within(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &Scene,
        max_bytes: u64,
    ) -> GpuScene {
        let limits = device.limits();
        let mut atlas = atlas::Atlas::build(&label_glyphs(scene), limits.max_texture_dimension_2d);
        let mut encoded = instances::encode(scene, &atlas);
        let per_buffer = instances_per_buffer(max_bytes.min(limits.max_buffer_size));
        let chunks = chunk_ranges(encoded.count, per_buffer)
            .into_iter()
            .map(|range| Chunk::new(device, &encoded, range))
            .collect();
        // The geometry is on the GPU; only the layout is kept.
        encoded.bytes = Vec::new();
        let bind_group = atlas_bind_group(device, queue, &atlas);
        atlas.texels = Vec::new();
        GpuScene {
            chunks,
            atlas: bind_group,
            cells: atlas,
            encoded,
            bounds: scene.bounds(),
            writes: Writes {
                geometry: 1,
                ..Writes::default()
            },
        }
    }

    /// The sizes in bytes of the instance buffers [`GpuScene::within`] would make for
    /// `scene` under `max_bytes`, worked out without a GPU. The atlas is taken to be
    /// [`MAX_ATLAS`] texels square.
    pub fn buffer_sizes(scene: &Scene, max_bytes: u64) -> Vec<u64> {
        let atlas = atlas::Atlas::build(&label_glyphs(scene), MAX_ATLAS);
        let encoded = instances::encode(scene, &atlas);
        chunk_ranges(encoded.count, instances_per_buffer(max_bytes))
            .iter()
            .map(|r| u64::from(r.end - r.start).max(1) * instances::INSTANCE_SIZE)
            .collect()
    }

    /// How many instance buffers the Scene is split across.
    pub fn buffer_count(&self) -> usize {
        self.chunks.len()
    }

    /// Uploads the geometry of a changed Document's new Scene, clearing every mark.
    pub fn replace(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene) {
        let writes = self.writes;
        *self = GpuScene::new(device, queue, scene);
        self.writes = Writes {
            geometry: writes.geometry + 1,
            ..writes
        };
    }

    /// Writes what an edit changed into the uploaded geometry, as
    /// [`Scene::patch`](crate::Scene::patch) changes the Scene: the removed objects'
    /// instances are made empty and the added items written into the room their Layer
    /// keeps, shapes after its shapes and view labels after its labels. So a patch costs
    /// what it changes, not the board. Within a Layer the added shapes draw over the
    /// Layer's older shapes (a Pad, a Footprint's copper text) where they overlap, until
    /// the next whole upload; on copper that is the same colour. Returns false, changing
    /// nothing, when the Scene is not a board's, an item is on a Layer the Scene does not
    /// draw, the room is used up or a label glyph is not in the atlas: then
    /// [`replace`](Self::replace) the whole Scene. The marks are left for the caller to
    /// set again.
    pub fn patch(&mut self, queue: &wgpu::Queue, patch: &crate::ScenePatch) -> bool {
        let Some(out) = instances::patch(&mut self.encoded, patch, &self.cells) else {
            return false;
        };
        let size = instances::INSTANCE_SIZE;
        for (first, bytes) in out.writes {
            let end = first + (bytes.len() as u64 / size) as u32;
            for chunk in &self.chunks {
                let (start, stop) = (first.max(chunk.range.start), end.min(chunk.range.end));
                if start >= stop {
                    continue;
                }
                let from = u64::from(start - first) * size;
                let to = u64::from(stop - first) * size;
                queue.write_buffer(
                    &chunk.instances,
                    u64::from(start - chunk.range.start) * size,
                    &bytes[from as usize..to as usize],
                );
            }
        }
        for item in &patch.items {
            if let Some((lo, hi)) = item.primitive.bounds() {
                self.bounds = Some(match self.bounds {
                    None => (lo, hi),
                    Some((a, b)) => (
                        Point::new(a.x.min(lo.x), a.y.min(lo.y)),
                        Point::new(b.x.max(hi.x), b.y.max(hi.y)),
                    ),
                });
            }
        }
        self.writes.patches += 1;
        true
    }

    /// Marks objects selected, hovered, highlighted or dimmed. Writes only the flag buffer.
    pub fn set_highlight(&mut self, queue: &wgpu::Queue, highlight: &Highlight) {
        let words = instances::flag_words(&self.encoded, highlight);
        for chunk in &self.chunks {
            let (start, end) = (4 * chunk.range.start as usize, 4 * chunk.range.end as usize);
            if start < end {
                queue.write_buffer(&chunk.flags, 0, &words[start..end]);
            }
        }
        self.writes.flags += 1;
    }

    /// The Scene's bounds, as (min, max); `None` when it is empty.
    pub fn bounds(&self) -> Option<(Point, Point)> {
        self.bounds
    }

    /// How many instances the Scene uploaded.
    pub fn instance_count(&self) -> u32 {
        self.encoded.count
    }

    /// What has been written to this Scene's buffers so far.
    pub fn writes(&self) -> Writes {
        self.writes
    }

    /// The instance ranges Layer `layer` draws, in order; `None` when the Scene has none
    /// on it.
    fn layer_ranges(&self, layer: SceneLayer) -> Option<Vec<Range<u32>>> {
        self.encoded
            .layers
            .iter()
            .find(|(l, _)| *l == layer)
            .map(|(_, slots)| slots.drawn().collect())
    }
}

/// The largest glyph atlas, in texels across and up (WebGL2 guarantees 2048).
pub const MAX_ATLAS: u32 = 2048;

/// How many instances fit a buffer of `max_bytes`.
fn instances_per_buffer(max_bytes: u64) -> u32 {
    u32::try_from((max_bytes / instances::INSTANCE_SIZE).max(1)).unwrap_or(u32::MAX)
}

/// `count` instances split into runs of at most `per_buffer`; one empty run for none.
fn chunk_ranges(count: u32, per_buffer: u32) -> Vec<Range<u32>> {
    if count == 0 {
        return std::iter::once(0..0).collect();
    }
    (0..count.div_ceil(per_buffer))
        .map(|i| i * per_buffer..count.min((i + 1) * per_buffer))
        .collect()
}

impl Chunk {
    fn new(device: &wgpu::Device, e: &instances::Encoded, range: Range<u32>) -> Chunk {
        let size = instances::INSTANCE_SIZE as usize;
        let bytes = &e.bytes[range.start as usize * size..range.end as usize * size];
        // A zero-sized vertex buffer is not allowed; an empty Scene keeps one dummy record.
        let instances = if bytes.is_empty() {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("reda canvas instances"),
                size: instances::INSTANCE_SIZE,
                usage: wgpu::BufferUsages::VERTEX,
                mapped_at_creation: false,
            })
        } else {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("reda canvas instances"),
                contents: bytes,
                // Written again in place by a patch.
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            })
        };
        let flags = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("reda canvas flags"),
            size: 4 * u64::from((range.end - range.start).max(1)),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Chunk {
            instances,
            flags,
            range,
        }
    }
}

/// The glyphs a Scene's view labels draw.
fn label_glyphs(scene: &Scene) -> std::collections::BTreeSet<u32> {
    scene
        .items
        .iter()
        .filter_map(|i| match &i.primitive {
            crate::scene::Primitive::Glyphs(run) => Some(run.glyphs.iter().map(|g| g.id)),
            _ => None,
        })
        .flatten()
        .collect()
}

/// The atlas texture and its sampler, bound for the canvas shader. An empty atlas is one
/// blank texel.
fn atlas_bind_group(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    atlas: &atlas::Atlas,
) -> wgpu::BindGroup {
    let (width, height, texels) = if atlas.texels.is_empty() {
        (1, 1, &[0u8][..])
    } else {
        (atlas.width, atlas.height, &atlas.texels[..])
    };
    let texture = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some("reda glyph atlas"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        texels,
    );
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("reda glyph atlas"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("reda glyph atlas"),
        layout: &atlas_layout(device),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(
                    &texture.create_view(&Default::default()),
                ),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    })
}

/// One canvas's view transform and palette.
pub struct Canvas {
    view: wgpu::Buffer,
    palette: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    srgb: bool,
    background: Rgba,
    moving: (f64, f64),
    strengths: (f32, f32),
    writes: Writes,
}

/// How strongly dimmed and masked objects fade into the background by default, from 0
/// to 1: the shared highlight Preference's defaults.
pub const DEFAULT_STRENGTHS: (f32, f32) = (0.6, 0.75);

impl Canvas {
    pub fn new(device: &wgpu::Device, renderer: &Renderer) -> Canvas {
        let buffer = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let view = buffer("reda canvas view", VIEW_SIZE);
        let palette = buffer("reda canvas palette", PALETTE_SIZE);
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("reda canvas uniforms"),
            layout: &renderer.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: view.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: palette.as_entire_binding(),
                },
            ],
        });
        Canvas {
            view,
            palette,
            bind_group,
            srgb: renderer.format.is_srgb(),
            background: Rgba::rgb(0, 0, 0),
            moving: (0.0, 0.0),
            strengths: DEFAULT_STRENGTHS,
            writes: Writes::default(),
        }
    }

    /// Writes the view transform for drawing `scene`: the only write a frame needs.
    pub fn set_view(&mut self, queue: &wgpu::Queue, scene: &GpuScene, view: &View) {
        let px_per_nm = (1.0 / view.nm_per_px) as f32;
        let mirror = if view.mirrored { -1.0 } else { 1.0 };
        let floats = [
            (view.center.0 - scene.encoded.origin.x.0 as f64) as f32,
            (view.center.1 - scene.encoded.origin.y.0 as f64) as f32,
            px_per_nm * mirror,
            px_per_nm,
            view.width as f32 / 2.0,
            view.height as f32 / 2.0,
        ];
        let mut bytes: Vec<u8> = floats.iter().flat_map(|f| f.to_le_bytes()).collect();
        bytes.extend_from_slice(&u32::from(self.srgb).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        let (dim, mask) = self.strengths;
        for f in [self.moving.0 as f32, self.moving.1 as f32, dim, mask] {
            bytes.extend_from_slice(&f.to_le_bytes());
        }
        queue.write_buffer(&self.view, 0, &bytes);
        self.writes.view += 1;
    }

    /// Sets how far (nm, y up) objects marked [`Flags::MOVING`] are drawn from where they
    /// are: a drag in flight. It goes to the GPU with the next [`set_view`](Self::set_view),
    /// so moving the pointer writes nothing more than the view.
    pub fn set_moving_offset(&mut self, offset: (f64, f64)) {
        self.moving = offset;
    }

    /// Sets how strongly objects marked [`Flags::DIMMED`] and [`Flags::MASKED`] fade into
    /// the background, each from 0 (not at all) to 1 (gone). Like the moving offset it goes
    /// to the GPU with the next [`set_view`](Self::set_view).
    pub fn set_strengths(&mut self, dim: f32, mask: f32) {
        self.strengths = (dim.clamp(0.0, 1.0), mask.clamp(0.0, 1.0));
    }

    /// Writes the palette: on theme change or a colour override.
    pub fn set_palette(&mut self, queue: &wgpu::Queue, palette: &Palette) {
        let mut slots = vec![[0f32; 4]; 1 + ColorKey::SLOTS];
        slots[0] = unit(palette.background());
        for key in ColorKey::all() {
            slots[1 + key.slot()] = unit(palette.color(key));
        }
        let bytes: Vec<u8> = slots
            .iter()
            .flatten()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        queue.write_buffer(&self.palette, 0, &bytes);
        self.background = palette.background();
        self.writes.palette += 1;
    }

    /// The palette's background: what a frame clears to.
    pub fn background(&self) -> Rgba {
        self.background
    }

    /// What has been written to this canvas's buffers so far.
    pub fn writes(&self) -> Writes {
        self.writes
    }
}

fn unit(c: Rgba) -> [f32; 4] {
    c.0.map(|v| f32::from(v) / 255.0)
}
