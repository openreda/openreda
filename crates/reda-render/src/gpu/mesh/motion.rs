//! Temporal antialiasing (`gpu/motion.wgsl`): mixes a new picture of a view that moves into
//! the last ones.

use std::sync::OnceLock;

use wgpu::util::DeviceExt as _;

use super::super::context::GpuContext;
use super::MeshView;
use super::post::SUM_FORMAT;

/// The least a new picture counts for, however many went before.
const LEAST: f32 = 0.12;

/// The picture just drawn.
pub(super) struct Fresh<'a> {
    /// In sRGB.
    pub picture: &'a wgpu::TextureView,
    pub depth: &'a wgpu::TextureView,
    pub look: &'a MeshView,
}

/// Those before it.
pub(super) struct Earlier<'a> {
    /// In linear light.
    pub sum: &'a wgpu::TextureView,
    pub depth: &'a wgpu::TextureView,
    pub look: &'a MeshView,
    /// How many there are; none of the above holds without any.
    pub pictures: u32,
}

/// The pipeline, made when it is first run.
pub(super) struct Motion {
    group: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipeline: OnceLock<wgpu::RenderPipeline>,
}

impl Motion {
    pub fn new(device: &wgpu::Device) -> Motion {
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let texture = |binding, filterable| {
            let ty = wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            };
            entry(binding, ty)
        };
        let uniform = wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let filtering = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let group = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("reda mesh motion"),
            entries: &[
                entry(0, uniform),
                texture(1, true),
                texture(2, false),
                texture(3, true),
                texture(4, false),
                entry(5, filtering),
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("reda mesh motion sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Motion {
            group,
            sampler,
            pipeline: OnceLock::new(),
        }
    }

    fn pipeline(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.pipeline.get_or_init(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("reda mesh motion shader"),
                source: wgpu::ShaderSource::Wgsl(
                    concat!(include_str!("../srgb.wgsl"), include_str!("../motion.wgsl")).into(),
                ),
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("reda mesh motion layout"),
                bind_group_layouts: &[Some(&self.group)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("reda mesh motion pipeline"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_carry"),
                    compilation_options: Default::default(),
                    targets: &[Some(SUM_FORMAT.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }

    /// Mixes `fresh` into `earlier`, into `to`, and submits it.
    pub fn carry(
        &self,
        context: &GpuContext,
        fresh: &Fresh<'_>,
        earlier: &Earlier<'_>,
        to: &wgpu::TextureView,
    ) {
        let device = &context.device;
        // A camera that sees nothing leaves nothing to carry.
        let to_scene = inverse(&fresh.look.view_proj);
        let share = match (&to_scene, earlier.pictures) {
            (None, _) | (_, 0) => 1.0,
            (_, pictures) => (1.0 / (pictures as f32 + 1.0)).max(LEAST),
        };
        let to_scene = to_scene.unwrap_or_default();
        let still = f32::from(u8::from(fresh.look == earlier.look));
        let bytes: Vec<u8> = (to_scene.iter())
            .chain(&earlier.look.view_proj)
            .chain([&earlier.look.eye, &[share, still, 0.0, 0.0]])
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("reda mesh motion"),
            contents: &bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let view = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let sources = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("reda mesh motion"),
            layout: &self.group,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                view(1, fresh.picture),
                view(2, fresh.depth),
                view(3, earlier.sum),
                view(4, earlier.depth),
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("reda mesh motion pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: to,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(self.pipeline(device));
        pass.set_bind_group(0, &sources, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        context.queue.submit([encoder.finish()]);
    }
}

/// The inverse of `m`, column by column; `None` when it has none.
fn inverse(m: &[[f32; 4]; 4]) -> Option<[[f32; 4]; 4]> {
    // Gauss and Jordan on the rows of the transpose, whose inverse is the inverse's.
    let mut rows: [[f64; 8]; 4] = std::array::from_fn(|r| {
        std::array::from_fn(|c| match c {
            0..4 => f64::from(m[r][c]),
            _ => f64::from(u8::from(c - 4 == r)),
        })
    });
    for i in 0..4 {
        let best = (i..4).max_by(|a, b| rows[*a][i].abs().total_cmp(&rows[*b][i].abs()))?;
        rows.swap(i, best);
        let by = rows[i][i];
        if by.abs() < 1e-30 {
            return None;
        }
        rows[i] = rows[i].map(|v| v / by);
        let pivot = rows[i];
        for (r, row) in rows.iter_mut().enumerate().filter(|(r, _)| *r != i) {
            debug_assert_ne!(r, i);
            let by = row[i];
            for (v, p) in row.iter_mut().zip(pivot) {
                *v -= by * p;
            }
        }
    }
    Some(rows.map(|row| std::array::from_fn(|c| row[c + 4] as f32)))
}
