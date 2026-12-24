//! The full-screen steps after the board is drawn (`gpu/post.wgsl`).

use std::sync::OnceLock;

/// What supersampled pictures are added up in: linear light, premultiplied.
pub(crate) const SUM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// One full-screen step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// Adds an sRGB picture to a running mean in linear light, by the share it is run with.
    Add,
    /// The mean back in sRGB.
    Encode,
    /// The same, sharpened within what lies around each pixel.
    Sharpen,
    Fxaa,
    /// An sRGB picture into a target that does the encoding itself.
    Store,
}

/// The pipelines of the steps, each made when it is first run.
pub(super) struct Post {
    shader: wgpu::ShaderModule,
    group: wgpu::BindGroupLayout,
    layout: wgpu::PipelineLayout,
    sampler: wgpu::Sampler,
    steps: [OnceLock<wgpu::RenderPipeline>; 5],
    /// Of the pictures, and of what the window takes.
    picture: wgpu::TextureFormat,
    out: wgpu::TextureFormat,
}

impl Post {
    pub fn new(
        device: &wgpu::Device,
        picture: wgpu::TextureFormat,
        out: wgpu::TextureFormat,
    ) -> Post {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("reda mesh post shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(include_str!("../srgb.wgsl"), include_str!("../post.wgsl")).into(),
            ),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let group = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("reda mesh post"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("reda mesh post layout"),
            bind_group_layouts: &[Some(&group)],
            immediate_size: 0,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("reda mesh post sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Post {
            shader,
            group,
            layout,
            sampler,
            steps: Default::default(),
            picture,
            out,
        }
    }

    fn pipeline(&self, device: &wgpu::Device, step: Step) -> &wgpu::RenderPipeline {
        let mix = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Constant,
            dst_factor: wgpu::BlendFactor::OneMinusConstant,
            operation: wgpu::BlendOperation::Add,
        };
        let (entry, format, blend) = match step {
            Step::Add => (
                "fs_decode",
                SUM_FORMAT,
                Some(wgpu::BlendState {
                    color: mix,
                    alpha: mix,
                }),
            ),
            Step::Encode => ("fs_encode", self.picture, None),
            Step::Sharpen => ("fs_sharpen", self.picture, None),
            Step::Fxaa => ("fs_fxaa", self.picture, None),
            Step::Store => ("fs_decode", self.out, None),
        };
        self.steps[step as usize].get_or_init(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("reda mesh post pipeline"),
                layout: Some(&self.layout),
                vertex: wgpu::VertexState {
                    module: &self.shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &self.shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }

    /// Runs `step` over all of `from` into `to` and submits it. [`Step::Add`] counts `from`
    /// for `share` of the mean, a share of 1 starting it anew.
    pub fn run(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        step: Step,
        (from, to): (&wgpu::TextureView, &wgpu::TextureView),
        share: f64,
    ) {
        let source = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("reda mesh post"),
            layout: &self.group,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(from),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("reda mesh post pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: to,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: match step == Step::Add && share < 1.0 {
                        true => wgpu::LoadOp::Load,
                        false => wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    },
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(self.pipeline(device, step));
        pass.set_bind_group(0, &source, &[]);
        pass.set_blend_constant(wgpu::Color {
            r: share,
            g: share,
            b: share,
            a: share,
        });
        pass.draw(0..3, 0..1);
        drop(pass);
        queue.submit([encoder.finish()]);
    }
}
