//! The 3D pass: placed, coloured triangle meshes with a depth buffer, lit by one light.
//!
//! It takes plain slices, so any 3D Scene (the 3D view's, a Board Image's) can be drawn
//! without this crate knowing its types:
//!
//! - [`MeshRenderer`]: the pipelines for one target format, opaque and blended.
//! - [`GpuMeshes`]: the meshes ([`MeshData`]) and their placed copies ([`MeshInstance`]),
//!   uploaded once. A frame that only moves the camera writes nothing to them; a new
//!   Show set or selection rewrites only the copies' colours
//!   ([`GpuMeshes::set_colours`]).
//! - [`MeshCanvas`]: one view's camera ([`MeshView`]); a turning frame writes only it.
//! - [`MeshTarget`]: an offscreen 4× MSAA colour and depth target with its resolve
//!   texture, which [`Blit`](super::Blit) copies into a window like the 2D [`Target`](super::Target).
//!
//! Opaque copies are drawn with depth writes, translucent ones (alpha below 255) after them
//! without, in the order the caller gives (farthest first reads right).
//!
//! A triangle is seen from outside only, where it is counter-clockwise; from behind it
//! is not drawn. A copy whose transform mirrors keeps its outside.

use std::ops::Range;

use wgpu::util::DeviceExt;

use crate::color::Rgba;

use super::SAMPLE_COUNT;

/// The depth buffer's format.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

const VIEW_SIZE: u64 = 80;
/// A vertex: position and normal, three `f32` each.
const VERTEX_SIZE: u64 = 24;
/// An instance: three transform rows of four `f32`, and an RGBA8 colour.
const INSTANCE_SIZE: u64 = 52;

/// A mesh in its own coordinates (millimetres): each triangle is three indices into
/// `positions`, whose `normals` are the vertices' normals.
#[derive(Clone, Copy, Debug)]
pub struct MeshData<'a> {
    pub positions: &'a [[f32; 3]],
    pub normals: &'a [[f32; 3]],
    pub indices: &'a [u32],
}

/// One placed, coloured copy of the mesh at index `mesh`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshInstance {
    pub mesh: usize,
    /// The rows of the transform taking the mesh's coordinates to the scene's: a
    /// rotation in the first three columns and a translation in the fourth.
    pub transform: [[f32; 4]; 3],
    /// sRGB with straight alpha; below 255 the copy is drawn translucent.
    pub colour: Rgba,
}

/// How one frame looks at the meshes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshView {
    /// Scene coordinates to clip space (x and y −1..1, z 0..1 near to far), column-major.
    pub view_proj: [[f32; 4]; 4],
    /// The direction towards the light, in scene coordinates.
    pub light: [f32; 3],
}

/// The 3D pipelines for one target format.
pub struct MeshRenderer {
    /// Opaque and blended, for copies kept as they are and copies mirrored.
    opaque: [wgpu::RenderPipeline; 2],
    blended: [wgpu::RenderPipeline; 2],
    layout: wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
}

impl MeshRenderer {
    /// Builds the pipelines for passes into `format` and [`DEPTH_FORMAT`] with
    /// [`SAMPLE_COUNT`] samples.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> MeshRenderer {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("reda mesh shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("mesh.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("reda mesh view"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(VIEW_SIZE),
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("reda mesh layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |depth_write: bool, mirrored: bool| {
            let vertex_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
            let instance_attrs = wgpu::vertex_attr_array![
                2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Unorm8x4,
            ];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("reda mesh pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[
                        Some(wgpu::VertexBufferLayout {
                            array_stride: VERTEX_SIZE,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &vertex_attrs,
                        }),
                        Some(wgpu::VertexBufferLayout {
                            array_stride: INSTANCE_SIZE,
                            step_mode: wgpu::VertexStepMode::Instance,
                            attributes: &instance_attrs,
                        }),
                    ],
                },
                // A mirroring transform turns counter-clockwise into clockwise.
                primitive: wgpu::PrimitiveState {
                    front_face: if mirrored {
                        wgpu::FrontFace::Cw
                    } else {
                        wgpu::FrontFace::Ccw
                    },
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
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
            })
        };
        MeshRenderer {
            opaque: [pipeline(true, false), pipeline(true, true)],
            blended: [pipeline(false, false), pipeline(false, true)],
            layout,
            format,
        }
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Records the draw of `meshes` as `canvas` looks at them into `pass`, which must
    /// target the renderer's format and [`DEPTH_FORMAT`] with [`SAMPLE_COUNT`] samples.
    /// `order` lists the instances to draw: the opaque ones are drawn first, then the
    /// translucent ones in the order given.
    pub fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        canvas: &MeshCanvas,
        meshes: &GpuMeshes,
        order: &[usize],
    ) {
        if meshes.instances.is_empty() {
            return;
        }
        pass.set_bind_group(0, &canvas.bind_group, &[]);
        pass.set_vertex_buffer(0, meshes.vertices.slice(..));
        pass.set_vertex_buffer(1, meshes.instance_buffer.slice(..));
        pass.set_index_buffer(meshes.indices.slice(..), wgpu::IndexFormat::Uint32);
        for (pipelines, opaque) in [(&self.opaque, true), (&self.blended, false)] {
            let mut set = None;
            for &i in order {
                let Some(&(mesh, is_opaque, mirrored)) = meshes.instances.get(i) else {
                    continue;
                };
                let (indices, base) = meshes.ranges[mesh].clone();
                if is_opaque != opaque || indices.is_empty() {
                    continue;
                }
                if set != Some(mirrored) {
                    pass.set_pipeline(&pipelines[usize::from(mirrored)]);
                    set = Some(mirrored);
                }
                let i = i as u32;
                pass.draw_indexed(indices, base, i..i + 1);
            }
        }
    }
}

/// Meshes and their placed copies on the GPU.
pub struct GpuMeshes {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    /// Per mesh: its index range and base vertex.
    ranges: Vec<(Range<u32>, i32)>,
    instance_buffer: wgpu::Buffer,
    /// The instance buffer's contents, so a recolouring rewrites it whole.
    instance_bytes: Vec<u8>,
    /// Per instance: its mesh, whether it is opaque and whether its transform mirrors.
    instances: Vec<(usize, bool, bool)>,
    triangles: u64,
    colour_writes: u32,
}

impl GpuMeshes {
    /// Uploads `meshes` and `instances`. An instance naming no mesh draws nothing.
    pub fn new(device: &wgpu::Device, meshes: &[MeshData], instances: &[MeshInstance]) -> Self {
        let mut vertices: Vec<u8> = Vec::new();
        let mut indices: Vec<u8> = Vec::new();
        let mut ranges = Vec::with_capacity(meshes.len());
        let (mut vertex_count, mut index_count) = (0u32, 0u32);
        for m in meshes {
            for (p, n) in m.positions.iter().zip(m.normals) {
                for f in p.iter().chain(n) {
                    vertices.extend_from_slice(&f.to_le_bytes());
                }
            }
            for i in m.indices {
                indices.extend_from_slice(&i.to_le_bytes());
            }
            let count = m.indices.len() as u32;
            ranges.push((index_count..index_count + count, vertex_count as i32));
            vertex_count += m.positions.len().min(m.normals.len()) as u32;
            index_count += count;
        }
        // An instance naming no mesh keeps its slot, so the caller's instance numbers
        // hold, and draws this empty range.
        let none = ranges.len();
        ranges.push((0..0, 0));
        let mut placed = Vec::with_capacity(instances.len());
        let mut bytes: Vec<u8> = Vec::with_capacity(instances.len() * INSTANCE_SIZE as usize);
        let mut triangles = 0u64;
        for instance in instances {
            let mesh = if instance.mesh < none {
                instance.mesh
            } else {
                none
            };
            triangles += ranges[mesh].0.len() as u64 / 3;
            for row in &instance.transform {
                for f in row {
                    bytes.extend_from_slice(&f.to_le_bytes());
                }
            }
            bytes.extend_from_slice(&instance.colour.0);
            let [a, b, c] = instance.transform.map(|r| [r[0], r[1], r[2]]);
            let det = a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]);
            placed.push((mesh, instance.colour.0[3] == 255, det < 0.0));
        }
        let buffer = |label, mut contents: Vec<u8>, usage| {
            // A zero-sized buffer is not allowed.
            contents.resize(contents.len().max(64), 0);
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: &contents,
                usage,
            })
        };
        GpuMeshes {
            vertices: buffer("reda mesh vertices", vertices, wgpu::BufferUsages::VERTEX),
            indices: buffer("reda mesh indices", indices, wgpu::BufferUsages::INDEX),
            ranges,
            instance_buffer: buffer(
                "reda mesh instances",
                bytes.clone(),
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            ),
            instance_bytes: bytes,
            instances: placed,
            triangles,
            colour_writes: 0,
        }
    }

    /// Gives the copies new colours, one per instance in order (extra ones are ignored,
    /// missing ones keep theirs): a copy below 255 alpha is drawn translucent from then
    /// on. Writes only the instance buffer.
    pub fn set_colours(&mut self, queue: &wgpu::Queue, colours: &[Rgba]) {
        let size = INSTANCE_SIZE as usize;
        for (i, (colour, placed)) in colours.iter().zip(&mut self.instances).enumerate() {
            let at = i * size + size - 4;
            self.instance_bytes[at..at + 4].copy_from_slice(&colour.0);
            placed.1 = colour.0[3] == 255;
        }
        if !self.instance_bytes.is_empty() {
            queue.write_buffer(&self.instance_buffer, 0, &self.instance_bytes);
        }
        self.colour_writes += 1;
    }

    /// How many times the copies have been recoloured.
    pub fn colour_writes(&self) -> u32 {
        self.colour_writes
    }

    /// How many instances were uploaded.
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// How many triangles a frame drawing every instance draws.
    pub fn triangle_count(&self) -> u64 {
        self.triangles
    }
}

/// One 3D view's camera on the GPU.
pub struct MeshCanvas {
    view: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    srgb: bool,
    background: Rgba,
    writes: u32,
}

impl MeshCanvas {
    pub fn new(device: &wgpu::Device, renderer: &MeshRenderer) -> MeshCanvas {
        let view = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("reda mesh view"),
            size: VIEW_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("reda mesh view"),
            layout: &renderer.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: view.as_entire_binding(),
            }],
        });
        MeshCanvas {
            view,
            bind_group,
            srgb: renderer.format.is_srgb(),
            background: Rgba::rgb(0, 0, 0),
            writes: 0,
        }
    }

    /// Writes the camera: the only write a turning frame needs.
    pub fn set_view(&mut self, queue: &wgpu::Queue, view: &MeshView) {
        let mut bytes: Vec<u8> = view
            .view_proj
            .iter()
            .flatten()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        let l = view.light;
        let len = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2])
            .sqrt()
            .max(f32::MIN_POSITIVE);
        for f in l {
            bytes.extend_from_slice(&(f / len).to_le_bytes());
        }
        bytes.extend_from_slice(&u32::from(self.srgb).to_le_bytes());
        queue.write_buffer(&self.view, 0, &bytes);
        self.writes += 1;
    }

    /// Sets what a frame clears to.
    pub fn set_background(&mut self, background: Rgba) {
        self.background = background;
    }

    pub fn background(&self) -> Rgba {
        self.background
    }

    /// How many times the camera has been written.
    pub fn view_writes(&self) -> u32 {
        self.writes
    }
}

/// An offscreen 4× MSAA colour and depth target and its resolve texture.
pub struct MeshTarget {
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
    resolve: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    size: (u32, u32),
}

impl MeshTarget {
    /// A `width` × `height` target in `renderer`'s format.
    pub fn new(device: &wgpu::Device, renderer: &MeshRenderer, width: u32, height: u32) -> Self {
        let texture = |label, format, samples, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let msaa = texture("reda mesh msaa", renderer.format, SAMPLE_COUNT, attachment);
        let depth = texture("reda mesh depth", DEPTH_FORMAT, SAMPLE_COUNT, attachment);
        let resolve = texture(
            "reda mesh resolve",
            renderer.format,
            1,
            attachment | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        );
        MeshTarget {
            msaa: msaa.create_view(&Default::default()),
            depth: depth.create_view(&Default::default()),
            resolve_view: resolve.create_view(&Default::default()),
            resolve,
            size: (width, height),
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The resolved image: what to copy into the window or read back.
    pub fn texture(&self) -> &wgpu::Texture {
        &self.resolve
    }

    /// Records a frame into `encoder`: clears to the canvas's background, draws `meshes`
    /// in `order` (see [`MeshRenderer::draw`]) and resolves.
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        renderer: &MeshRenderer,
        canvas: &MeshCanvas,
        meshes: &GpuMeshes,
        order: &[usize],
    ) {
        let bg = super::target::clear_colour(renderer.format, canvas.background);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("reda mesh pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.msaa,
                depth_slice: None,
                resolve_target: Some(&self.resolve_view),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(bg),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        renderer.draw(&mut pass, canvas, meshes, order);
    }
}
