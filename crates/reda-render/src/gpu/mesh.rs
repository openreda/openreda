//! The 3D pass: placed triangle meshes with a depth buffer, each surface region in its own
//! metallic-roughness [material](SurfaceMaterial), in Studio light (`gpu/mesh.wgsl`).
//!
//! It takes plain slices, so any 3D Scene (the 3D view's, a Board Image's) can be drawn
//! without this crate knowing its types:
//!
//! - [`MeshRenderer`]: the pipelines for one target format, opaque and blended.
//! - [`GpuMeshes`]: the meshes ([`MeshData`]) and their placed copies ([`MeshInstance`]),
//!   uploaded once. A frame that only moves the camera writes nothing to them; a new
//!   Show set or selection rewrites only the copies' materials
//!   ([`GpuMeshes::set_materials`]).
//! - [`MeshCanvas`]: one view's camera ([`MeshView`]); a turning frame writes only it.
//! - [`MeshTarget`]: the offscreen textures a picture at one [`Quality`](crate::Quality) is
//!   drawn through, edges smoothed, to the one [`Blit`](super::Blit) copies into a window
//!   like the 2D [`Target`](super::Target).
//!
//! Text printed on a copy ([`MeshInstance::prints`]) is drawn as part of the surface it
//! lies on (`gpu/print.wgsl`), and so is what varies its materials
//! ([`MeshInstance::textures`], `gpu/relief.wgsl`).
//!
//! Opaque regions are drawn with depth writes, translucent ones (alpha below 255) after
//! them without, their copies in the order the caller gives (farthest first reads right).
//!
//! A scene larger than one buffer is split across several: the picture is the
//! same, whatever the limit. Every allocation goes through a [`GpuContext`], which counts it
//! against the user's limits.
//!
//! A triangle is seen from outside only, where it is counter-clockwise; from behind it
//! is not drawn. A copy whose transform mirrors keeps its outside.
//!
//! Copies marked [`casts`](MeshInstance::casts) throw shadows with their opaque regions, as
//! the target's quality says (`gpu/shadow.wgsl`). Treatments that trace rays need the
//! meshes' trees, which [`GpuMeshes::trace`] puts up once.

mod motion;
mod pack;
pub(super) mod post;
mod prints;
mod records;
mod shadow;
mod smaa;
mod target;
mod textures;
mod trace;

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use reda_model::Shadows;

use crate::color::Rgba;
use crate::lettering::Print;
use crate::memory::{MIB, MemoryLimits};
use crate::surface::SurfaceMaterial;
use crate::texture::Texture;
use crate::tree::{Box3, Caster, MeshTree, Rows};

use super::context::{GpuContext, Reservation};
use super::failure::{FailureKind, GpuFailure, Resource};
use motion::Motion;
use pack::{Pack, PackError, Piece};
use post::Post;
use prints::Prints;
use shadow::MapFit;
use smaa::Spare;
pub use target::{MeshFrame, MeshTarget};
use trace::Trace;

/// The depth buffer's format.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

const VIEW_SIZE: u64 = 208;
/// A vertex: its position as three `f32`, its normal as three 16-bit parts and its region.
const VERTEX_SIZE: u64 = 20;
/// An instance: three transform rows of four `f32`, the slot of its first material, and the
/// records of its first print and of the list of its textures.
const INSTANCE_SIZE: u64 = 60;
/// A material: four RGBA8 texels, as `TEXELS` in the shader says.
const MATERIAL_SIZE: usize = 4 * MATERIAL_TEXELS as usize;
const MATERIAL_TEXELS: u32 = 4;
/// How many texels a row of the materials' texture holds, where the device allows it.
const MATERIAL_ROW: u32 = 2048;

/// A mesh in its own coordinates (millimetres): each triangle is three indices into
/// `positions`, whose `normals` are the vertices' unit normals.
#[derive(Clone, Copy, Debug)]
pub struct MeshData<'a> {
    pub positions: &'a [[f32; 3]],
    pub normals: &'a [[f32; 3]],
    pub indices: &'a [u32],
    /// Each vertex's surface region: which of a copy's materials it is drawn in. A
    /// triangle's vertices share one. Empty when the whole mesh is region 0.
    pub regions: &'a [u16],
}

/// One placed copy of the mesh at index `mesh`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshInstance<'a> {
    pub mesh: usize,
    /// The rows of the transform taking the mesh's coordinates to the scene's: a
    /// rotation in the first three columns and a translation in the fourth.
    pub transform: [[f32; 4]; 3],
    /// The material of each of the mesh's surface regions, by number, then the ink of each
    /// of `prints`.
    pub materials: &'a [SurfaceMaterial],
    /// The text printed on it, the first undermost. Each lies on one flat face and hides
    /// its share of it.
    pub prints: &'a [Print],
    /// What varies each of `materials`, by its place; none past the last.
    pub textures: &'a [Option<Texture>],
    /// Whether it blocks light for others: its regions that are opaque and not unlit do.
    pub casts: bool,
}

/// How one frame looks at the meshes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshView {
    /// Scene coordinates to clip space (x and y −1..1, z 0..1 near to far), column-major.
    pub view_proj: [[f32; 4]; 4],
    /// The direction towards the key light, in scene coordinates.
    pub light: [f32; 3],
    /// The viewer, in scene coordinates: the direction towards them and 0 where they look
    /// along parallel lines, or the eye's position and 1.
    pub eye: [f32; 4],
}

impl MeshView {
    /// Straight at the board's top, before a view is set.
    const FLAT: MeshView = MeshView {
        view_proj: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
        light: [0.0, 0.0, 1.0],
        eye: [0.0, 0.0, 1.0, 0.0],
    };
}

/// Two pipelines alike, for copies kept as they are and copies mirrored.
type Pair = [wgpu::RenderPipeline; 2];

/// The pipelines of one shadow treatment.
pub(super) struct Pipelines {
    /// Depth alone, drawn first where shading a point is dear: then only the points that
    /// stay in sight are shaded.
    depth: Option<Pair>,
    opaque: Pair,
    blended: Pair,
}

/// The 3D pipelines for one target format, each made when it is first drawn with.
pub struct MeshRenderer {
    shader: wgpu::ShaderModule,
    /// The camera's bind group, group 0.
    view: wgpu::BindGroupLayout,
    /// What shadows are read from, group 2.
    shadows: wgpu::BindGroupLayout,
    layout: wgpu::PipelineLayout,
    /// The shadow map's pipelines and their layout: the camera and the materials alone.
    map_layout: wgpu::PipelineLayout,
    map: OnceLock<Pair>,
    /// By shadow treatment, coverage samples and whether anything has relief.
    made: Mutex<HashMap<(Shadows, u32, bool), Arc<Pipelines>>>,
    post: Post,
    motion: Motion,
    smaa: Spare,
    format: wgpu::TextureFormat,
}

/// What sets one pipeline apart.
struct Recipe {
    vertex: &'static str,
    fragment: Option<&'static str>,
    shadows: Shadows,
    relief: bool,
    colour: wgpu::ColorWrites,
    depth_write: bool,
    samples: u32,
}

impl MeshRenderer {
    /// For pictures that end up in `format`.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> MeshRenderer {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("reda mesh shader"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("srgb.wgsl"),
                    include_str!("mesh.wgsl"),
                    include_str!("print.wgsl"),
                    include_str!("relief.wgsl"),
                    include_str!("shadow.wgsl")
                )
                .into(),
            ),
        });
        let view = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
        let source = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let shadows = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("reda mesh shadows"),
            entries: &[
                source(0, wgpu::TextureSampleType::Uint),
                source(1, wgpu::TextureSampleType::Float { filterable: false }),
            ],
        });
        let materials = materials_layout(device);
        let layout = |label, groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        MeshRenderer {
            layout: layout(
                "reda mesh layout",
                &[Some(&view), Some(&materials), Some(&shadows)],
            ),
            map_layout: layout(
                "reda mesh shadow map layout",
                &[Some(&view), Some(&materials)],
            ),
            shader,
            view,
            shadows,
            map: OnceLock::new(),
            made: Mutex::new(HashMap::new()),
            post: Post::new(device, format.remove_srgb_suffix(), format),
            motion: Motion::new(device),
            smaa: Spare::default(),
            format,
        }
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// The format the board itself is drawn in: its colours are sRGB and blend as sRGB
    /// whatever the window takes, so every window and image has the same ones.
    pub(super) fn picture_format(&self) -> wgpu::TextureFormat {
        self.format.remove_srgb_suffix()
    }

    /// The pipelines that draw with `shadows` at `samples` coverage samples a pixel, and
    /// textures and `relief` when the meshes have any: without, nothing is paid for them.
    pub(super) fn pipelines(
        &self,
        device: &wgpu::Device,
        (shadows, relief): (Shadows, bool),
        samples: u32,
    ) -> Arc<Pipelines> {
        let mut made = self.made.lock().unwrap_or_else(PoisonError::into_inner);
        let make = || {
            let recipe = |vertex, fragment, depth_write| Recipe {
                vertex,
                fragment: Some(fragment),
                shadows,
                relief,
                colour: wgpu::ColorWrites::ALL,
                depth_write,
                samples,
            };
            let depth = || Recipe {
                colour: wgpu::ColorWrites::empty(),
                ..recipe("vs_opaque", "fs_depth", true)
            };
            Arc::new(Pipelines {
                depth: (shadows.rays() > 0).then(|| self.pair(device, &depth())),
                opaque: self.pair(device, &recipe("vs_opaque", "fs_main", true)),
                blended: self.pair(device, &recipe("vs_blended", "fs_main", false)),
            })
        };
        made.entry((shadows, samples, relief))
            .or_insert_with(make)
            .clone()
    }

    fn pair(&self, device: &wgpu::Device, recipe: &Recipe) -> Pair {
        [false, true].map(|mirrored| self.pipeline(device, recipe, mirrored))
    }

    fn pipeline(
        &self,
        device: &wgpu::Device,
        recipe: &Recipe,
        mirrored: bool,
    ) -> wgpu::RenderPipeline {
        let vertex_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Sint16x4];
        let instance_attrs = wgpu::vertex_attr_array![
            2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Uint32, 6 => Uint32, 7 => Uint32,
        ];
        let place = Shadows::ALL.iter().position(|s| *s == recipe.shadows);
        let constants = [
            ("SHADOWS", place.unwrap_or(0) as f64),
            ("RELIEF", recipe.relief.into()),
        ];
        let targets = [Some(wgpu::ColorTargetState {
            format: self.picture_format(),
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            write_mask: recipe.colour,
        })];
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("reda mesh pipeline"),
            layout: Some(match recipe.fragment {
                Some(_) => &self.layout,
                None => &self.map_layout,
            }),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some(recipe.vertex),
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
                depth_write_enabled: Some(recipe.depth_write),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: recipe.samples,
                ..Default::default()
            },
            fragment: recipe.fragment.map(|entry| wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &constants,
                    ..Default::default()
                },
                targets: &targets,
            }),
            multiview_mask: None,
            cache: None,
        })
    }

    /// What shadows are read from: `records` and `map`, or an empty texture where the
    /// treatment reads none.
    pub(super) fn shadow_sources(
        &self,
        device: &wgpu::Device,
        records: Option<&wgpu::TextureView>,
        map: Option<&wgpu::TextureView>,
    ) -> wgpu::BindGroup {
        let empty = |format| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("reda mesh no shadows"),
                size: wgpu::Extent3d::default(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            texture.create_view(&Default::default())
        };
        let records = records.cloned().unwrap_or_else(|| empty(trace::FORMAT));
        let map = (map.cloned()).unwrap_or_else(|| empty(wgpu::TextureFormat::R8Unorm));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("reda mesh shadows"),
            layout: &self.shadows,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&records),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&map),
                },
            ],
        })
    }

    /// Records the draw of `meshes` as `canvas` looks at them into `pass`, which must
    /// target the picture's format and [`DEPTH_FORMAT`] with the pipelines' samples and
    /// have the shadow sources in group 2. `order` lists the instances to draw: the opaque
    /// ones are drawn first, then the translucent ones in the order given.
    pub(super) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipelines: &Pipelines,
        canvas: &MeshCanvas,
        meshes: &GpuMeshes,
        order: &[usize],
    ) {
        pass.set_bind_group(0, &canvas.bind_group, &[]);
        pass.set_bind_group(1, &meshes.materials.bind_group, &[]);
        let opaque = |i: usize| meshes.passes[i].opaque;
        if let Some(depth) = &pipelines.depth {
            meshes.geometry.draw(pass, depth, order, opaque);
        }
        (meshes.geometry).draw(pass, &pipelines.opaque, order, opaque);
        let blended = |i: usize| meshes.passes[i].blended;
        (meshes.geometry).draw(pass, &pipelines.blended, order, blended);
    }

    /// Records the draw of everything that casts into `pass`, a shadow map alone.
    pub(super) fn draw_map(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        device: &wgpu::Device,
        canvas: &MeshCanvas,
        meshes: &GpuMeshes,
    ) {
        let map = self.map.get_or_init(|| {
            let recipe = Recipe {
                vertex: "vs_map",
                fragment: None,
                shadows: Shadows::Off,
                relief: false,
                colour: wgpu::ColorWrites::empty(),
                depth_write: true,
                samples: 1,
            };
            self.pair(device, &recipe)
        });
        pass.set_bind_group(0, &canvas.bind_group, &[]);
        pass.set_bind_group(1, &meshes.materials.bind_group, &[]);
        let casters: Vec<usize> = meshes.geometry.casters.iter().map(|c| c.copy).collect();
        let opaque = |i: usize| meshes.passes[i].opaque;
        meshes.geometry.draw(pass, map, &casters, opaque);
    }
}

/// Appends vertex `v` of `mesh` as the vertex buffer holds it.
fn encode_vertex(mesh: &MeshData, v: usize, out: &mut Vec<u8>) {
    for f in mesh.positions[v] {
        out.extend_from_slice(&f.to_le_bytes());
    }
    for f in mesh.normals[v] {
        let n = (f.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        out.extend_from_slice(&n.to_le_bytes());
    }
    let region = mesh.regions.get(v).copied().unwrap_or(0);
    out.extend_from_slice(&region.to_le_bytes());
}

/// Appends `instance`, whose materials start at slot `first` and whose prints and textures at
/// `records`, as the instance buffer holds it.
fn encode_instance(instance: &MeshInstance, first: u32, records: [u32; 2], out: &mut Vec<u8>) {
    for f in instance.transform.iter().flatten() {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out.extend_from_slice(&first.to_le_bytes());
    for at in records {
        out.extend_from_slice(&at.to_le_bytes());
    }
}

/// `material` as its texels hold it.
fn encode_material(material: &SurfaceMaterial) -> [u8; MATERIAL_SIZE] {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let [r, g, b, a] = material.base.0;
    let unlit = if material.unlit { 255 } else { 0 };
    let (metallic, roughness) = (byte(material.metallic), byte(material.roughness));
    let (coat, coat_roughness) = (material.coat).map_or((0, 0), |c| {
        // A coat at all is never rounded to none.
        let strength = byte(c.strength).max(u8::from(c.strength > 0.0));
        (strength, byte(c.roughness))
    });
    // Stretched one way is stretched the other way too, so half a turn is the whole range.
    let (grain, way) = (material.grain).map_or((0, 0), |g| {
        let turn = (g.angle / std::f32::consts::PI).rem_euclid(1.0);
        (byte(g.strength), (turn * 256.0).round() as u16 as u8)
    });
    let [er, eg, eb, scale] = shared_exponent(material.emission);
    [
        r,
        g,
        b,
        a,
        metallic,
        roughness,
        unlit,
        0,
        coat,
        coat_roughness,
        grain,
        way,
        er,
        eg,
        eb,
        scale,
    ]
}

/// A colour of any brightness in four bytes: its parts over 255, times two to the last byte
/// less 128. Black is all zeros.
fn shared_exponent(colour: [f32; 3]) -> [u8; 4] {
    let most = colour.into_iter().fold(0.0, f32::max);
    if most <= 0.0 || !most.is_finite() {
        return [0; 4];
    }
    let exponent = (most.log2().ceil() as i32).clamp(-127, 127);
    let part = |v: f32| {
        (v.max(0.0) / 2f32.powi(exponent) * 255.0)
            .round()
            .min(255.0) as u8
    };
    let [r, g, b] = colour.map(part);
    [r, g, b, (exponent + 128) as u8]
}

/// What drawing one copy needs that never changes.
#[derive(Clone, Copy, Debug)]
struct Placed {
    /// The mesh it copies; `None` when it names none, and it draws nothing.
    mesh: Option<usize>,
    mirrored: bool,
}

impl Placed {
    fn of(instance: &MeshInstance, meshes: usize) -> Placed {
        let [a, b, c] = instance.transform.map(|r| [r[0], r[1], r[2]]);
        let det = a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
            + a[2] * (b[0] * c[1] - b[1] * c[0]);
        Placed {
            mesh: (instance.mesh < meshes).then_some(instance.mesh),
            mirrored: det < 0.0,
        }
    }
}

/// Which passes a copy has regions in, as it is coloured now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Passes {
    opaque: bool,
    blended: bool,
}

impl Passes {
    fn of(materials: &[u8]) -> Passes {
        let alphas = || materials.chunks_exact(MATERIAL_SIZE).map(|m| m[3]);
        Passes {
            opaque: alphas().any(|a| a == 255),
            blended: alphas().any(|a| (1..255).contains(&a)),
        }
    }
}

/// Where everything is in the buffers, and what each copy draws.
#[derive(Debug, Default)]
struct Layout {
    /// Per mesh, its pieces in source order.
    pieces: Vec<Vec<Piece>>,
    placed: Vec<Placed>,
    /// How many copies each instance buffer but the last holds.
    per_chunk: u32,
}

/// One draw call.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Draw<'a> {
    piece: &'a Piece,
    mirrored: bool,
    /// The instance buffer, and the copies in it.
    chunk: usize,
    instances: Range<u32>,
}

impl Layout {
    /// The draws of the copies `order` lists that are `drawn` in the pass, in order: each
    /// copy's pieces in sequence. Copies next to each other in the order and in the buffer
    /// that draw the same uncut mesh the same way go in one draw.
    fn draws<'a>(
        &'a self,
        order: &[usize],
        drawn: impl Fn(usize) -> bool,
        mut draw: impl FnMut(Draw<'a>),
    ) {
        let mut order = order.iter().copied().peekable();
        while let Some(i) = order.next() {
            let Some(copy) = self.placed.get(i) else {
                continue;
            };
            let Some(mesh) = copy.mesh.filter(|_| drawn(i)) else {
                continue;
            };
            let pieces = &self.pieces[mesh];
            let chunk = i / self.per_chunk as usize;
            let mut end = i + 1;
            while pieces.len() == 1
                && order.peek() == Some(&end)
                && end / self.per_chunk as usize == chunk
                && (self.placed.get(end)).is_some_and(|next| {
                    next.mesh == copy.mesh && next.mirrored == copy.mirrored && drawn(end)
                })
            {
                order.next();
                end += 1;
            }
            let first = (i % self.per_chunk as usize) as u32;
            for piece in pieces {
                draw(Draw {
                    piece,
                    mirrored: copy.mirrored,
                    chunk,
                    instances: first..first + (end - i) as u32,
                });
            }
        }
    }
}

/// The meshes and where their copies stand, which no view changes.
struct Geometry {
    /// Vertex and index buffers, in pairs.
    pages: Vec<(wgpu::Buffer, wgpu::Buffer)>,
    /// Instance buffers, [`Layout::per_chunk`] copies in each but the last.
    chunks: Vec<wgpu::Buffer>,
    layout: Layout,
    /// Each copy's materials, as slots of the [`Materials`].
    slots: Vec<Slots>,
    /// The copies that cast.
    casters: Vec<Casting>,
    /// What rays are traced through, once a quality has asked for them.
    trace: OnceLock<Trace>,
    triangles: u64,
    /// The buffers' bytes, counted while they live.
    _reserved: Reservation,
}

/// Where a copy's materials are: its regions', then its prints'.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slots {
    start: u32,
    regions: u32,
    prints: u32,
}

impl Slots {
    /// Where all of them are in the materials' bytes.
    fn bytes(self) -> Range<usize> {
        let at = |slot: u32| slot as usize * MATERIAL_SIZE;
        at(self.start)..at(self.start + self.regions + self.prints)
    }

    /// The passes a copy with these materials is drawn in, which its regions decide.
    fn passes(self, bytes: &[u8]) -> Passes {
        Passes::of(&bytes[..self.regions as usize * MATERIAL_SIZE])
    }
}

/// A copy that casts.
struct Casting {
    copy: usize,
    mesh: usize,
    rows: Rows,
    /// The box around it on the board.
    bounds: Box3,
}

/// Every copy's materials, which a new Show set or selection rewrites.
struct Materials {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    /// What the texture holds, whole rows, so a restyling rewrites it whole.
    bytes: Vec<u8>,
    _reserved: Reservation,
}

/// Meshes and their placed copies on the GPU, in as many buffers as the device's limit on
/// one buffer needs. Views of the same board share the geometry ([`again`](Self::again));
/// each has its own materials.
pub struct GpuMeshes {
    geometry: Arc<Geometry>,
    prints: Arc<Prints>,
    materials: Materials,
    /// Per copy, the passes it is drawn in.
    passes: Vec<Passes>,
    restyles: u32,
}

/// How an upload is split into buffers no larger than `cap`.
struct Plan {
    cap: u64,
    pack: Pack,
    /// How many copies an instance buffer holds.
    per_chunk: u32,
    /// Each instance buffer's bytes.
    chunks: Vec<u64>,
}

impl Plan {
    fn new(meshes: &[MeshData], instances: usize, cap: u64) -> Result<Plan, PackError> {
        let per_chunk = pack::instances_per_buffer(cap)?;
        let full = instances / per_chunk as usize;
        let rest = (instances % per_chunk as usize) as u64;
        let mut chunks = vec![u64::from(per_chunk) * INSTANCE_SIZE; full];
        chunks.extend((rest > 0).then_some(rest * INSTANCE_SIZE));
        Ok(Plan {
            cap,
            pack: Pack::plan(meshes, cap)?,
            per_chunk,
            chunks,
        })
    }

    fn sizes(&self) -> impl Iterator<Item = u64> + '_ {
        (self.pack.pages.iter())
            .flat_map(|p| [p.vertex_bytes(), p.index_bytes()])
            .chain(self.chunks.iter().copied())
    }

    fn total(&self) -> u64 {
        self.sizes().sum()
    }

    fn largest(&self) -> u64 {
        self.sizes().max().unwrap_or(0)
    }
}

/// Each copy's material slots, one after another; the reason when a copy does not bring a
/// material for every region of its mesh and every print.
fn slots(meshes: &[MeshData], instances: &[MeshInstance]) -> Result<Vec<Slots>, String> {
    let regions: Vec<usize> = (meshes.iter())
        .map(|m| (m.regions.iter().max()).map_or(1, |r| usize::from(*r) + 1))
        .collect();
    let mut next = 0u32;
    (instances.iter().enumerate())
        .map(|(i, instance)| {
            let prints = instance.prints.len();
            let Some(given) = instance.materials.len().checked_sub(prints) else {
                return Err(format!(
                    "copy {i} has no ink for one of its {prints} prints"
                ));
            };
            let wanted = regions.get(instance.mesh).copied().unwrap_or(0);
            if given < wanted {
                return Err(format!(
                    "copy {i} has {given} materials for the {wanted} surface regions of mesh {}",
                    instance.mesh
                ));
            }
            let start = next;
            next = (u32::try_from(instance.materials.len()).ok())
                .and_then(|n| start.checked_add(n))
                .ok_or("there are too many surface materials")?;
            Ok(Slots {
                start,
                regions: given as u32,
                prints: prints as u32,
            })
        })
        .collect()
}

impl Geometry {
    /// Makes `plan`'s buffers and fills them.
    fn filled(
        context: &GpuContext,
        limits: &MemoryLimits,
        plan: Plan,
        meshes: &[MeshData],
        instances: &[MeshInstance],
        (slots, prints): (&[Slots], &Prints),
    ) -> Result<Geometry, GpuFailure> {
        let resource = Resource::Geometry;
        let (total, largest) = (plan.total(), plan.largest());
        let peak = total.saturating_add(GpuContext::staging(total, plan.cap));
        let mut reserved = context.reserve(limits, resource, peak)?;
        let (pages, chunks) = context.guarded(limits, resource, largest, || {
            let buffer = |label, size, usage| {
                context.admit(limits, resource, size)?;
                Ok(context.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage: usage | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }))
            };
            let (vertex, index) = (wgpu::BufferUsages::VERTEX, wgpu::BufferUsages::INDEX);
            let pages = (plan.pack.pages.iter())
                .map(|page| {
                    Ok((
                        buffer("reda mesh vertices", page.vertex_bytes(), vertex)?,
                        buffer("reda mesh indices", page.index_bytes(), index)?,
                    ))
                })
                .collect::<Result<Vec<_>, GpuFailure>>()?;
            let chunks = (plan.chunks.iter())
                .map(|&size| buffer("reda mesh instances", size, vertex))
                .collect::<Result<Vec<_>, GpuFailure>>()?;
            Ok((pages, chunks))
        })?;
        context.guarded(limits, resource, largest, || {
            let mut copier = context.copier(limits, resource, plan.cap);
            for (page, (vertices, indices)) in plan.pack.pages.iter().zip(&pages) {
                let (v, i) = page.fill(meshes);
                copier.buffer(vertices, &v)?;
                copier.buffer(indices, &i)?;
            }
            let per_chunk = plan.per_chunk as usize;
            let starts: Vec<(u32, [u32; 2])> = (slots.iter().map(|s| s.start))
                .zip(prints.first.iter().copied())
                .collect();
            let copies = instances.chunks(per_chunk).zip(starts.chunks(per_chunk));
            for (buffer, (instances, starts)) in chunks.iter().zip(copies) {
                let mut bytes = Vec::with_capacity(instances.len() * INSTANCE_SIZE as usize);
                for (instance, (material, print)) in instances.iter().zip(starts) {
                    encode_instance(instance, *material, *print, &mut bytes);
                }
                copier.buffer(buffer, &bytes)?;
            }
            copier.finish()
        })?;
        reserved.keep(total);
        let placed: Vec<Placed> = (instances.iter())
            .map(|i| Placed::of(i, meshes.len()))
            .collect();
        let triangles = (placed.iter().filter_map(|p| p.mesh))
            .map(|m| meshes[m].indices.len() as u64 / 3)
            .sum();
        let mut boxes: HashMap<usize, Box3> = HashMap::new();
        let casters: Vec<Casting> = (instances.iter().enumerate())
            .filter(|(_, i)| i.casts && i.mesh < meshes.len())
            .map(|(copy, i)| {
                let whole = boxes.entry(i.mesh).or_insert_with(|| {
                    let positions = meshes[i.mesh].positions;
                    positions.iter().fold(Box3::EMPTY, |b, p| b.with(*p))
                });
                Casting {
                    copy,
                    mesh: i.mesh,
                    rows: i.transform,
                    bounds: whole.placed(&i.transform),
                }
            })
            .collect();
        Ok(Geometry {
            pages,
            chunks,
            layout: Layout {
                pieces: plan.pack.pieces,
                placed,
                per_chunk: plan.per_chunk,
            },
            slots: slots.to_vec(),
            casters,
            trace: OnceLock::new(),
            triangles,
            _reserved: reserved,
        })
    }

    /// Draws the copies `order` lists that are `drawn` with `pipelines`.
    fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipelines: &Pair,
        order: &[usize],
        drawn: impl Fn(usize) -> bool,
    ) {
        let (mut set, mut page, mut chunk) = (None, None, None);
        self.layout.draws(order, drawn, |draw| {
            if set != Some(draw.mirrored) {
                pass.set_pipeline(&pipelines[usize::from(draw.mirrored)]);
                set = Some(draw.mirrored);
            }
            if page != Some(draw.piece.page) {
                let (vertices, indices) = &self.pages[draw.piece.page];
                pass.set_vertex_buffer(0, vertices.slice(..));
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                page = Some(draw.piece.page);
            }
            if chunk != Some(draw.chunk) {
                pass.set_vertex_buffer(1, self.chunks[draw.chunk].slice(..));
                chunk = Some(draw.chunk);
            }
            pass.draw_indexed(draw.piece.indices.clone(), draw.piece.base, draw.instances);
        });
    }
}

impl Materials {
    /// A texture holding `bytes`, one material after another, bound with the `prints` drawn
    /// in some of them.
    fn new(
        context: &GpuContext,
        limits: &MemoryLimits,
        mut bytes: Vec<u8>,
        prints: &Prints,
    ) -> Result<Materials, GpuFailure> {
        let resource = Resource::Geometry;
        let max = context.device.limits().max_texture_dimension_2d;
        let width = MATERIAL_ROW.min(max) / MATERIAL_TEXELS * MATERIAL_TEXELS;
        let row = 4 * width as usize;
        // Whole rows, and never an empty texture.
        bytes.resize(bytes.len().max(1).next_multiple_of(row), 0);
        let size = bytes.len() as u64;
        let height = bytes.len() / row;
        if height > max as usize {
            let why = "there are too many surface materials";
            return Err(context.failure(limits, FailureKind::Unsupported, resource, size, why));
        }
        let cap = context.buffer_cap(limits);
        let peak = size + GpuContext::staging(size, cap);
        let mut reserved = context.reserve(limits, resource, peak)?;
        let (texture, bind_group) = context.guarded(limits, resource, size, || {
            context.admit(limits, resource, size)?;
            let texture = context.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("reda mesh materials"),
                size: wgpu::Extent3d {
                    width,
                    height: height as u32,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                // Its colours are sRGB, but the shader wants them as they are.
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let bind_group = context
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("reda mesh materials"),
                    layout: &materials_layout(&context.device),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(prints.view()),
                        },
                    ],
                });
            Ok((texture, bind_group))
        })?;
        let materials = Materials {
            texture,
            bind_group,
            bytes,
            _reserved: reserved.split(size),
        };
        materials.write(context, limits)?;
        Ok(materials)
    }

    /// Copies the materials to the texture, their staging reserved by the caller.
    fn write(&self, context: &GpuContext, limits: &MemoryLimits) -> Result<(), GpuFailure> {
        let resource = Resource::Geometry;
        let cap = context.buffer_cap(limits);
        context.guarded(limits, resource, self.bytes.len() as u64, || {
            let mut copier = context.copier(limits, resource, cap);
            let width = self.texture.width();
            copier.texture(&self.texture, width, 4 * width, &self.bytes)?;
            copier.finish()
        })
    }
}

/// The layout of the materials' bind group, the shader's group 1: the materials, and the
/// prints.
fn materials_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let entry = |binding, visibility, sample_type| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let colour = wgpu::TextureSampleType::Float { filterable: false };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("reda mesh materials"),
        entries: &[
            entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, colour),
            entry(
                1,
                wgpu::ShaderStages::FRAGMENT,
                wgpu::TextureSampleType::Uint,
            ),
        ],
    })
}

impl GpuMeshes {
    /// Uploads `meshes` and `instances` whole, or not at all. An instance naming no mesh
    /// draws nothing.
    ///
    /// No buffer is larger than `limits` and the device allow: meshes are split between
    /// whole triangles and copies between whole records, and drawn in the same order. When
    /// the driver refuses a buffer, the upload is tried again in buffers half as large,
    /// down to 1 MiB.
    pub fn upload(
        context: &GpuContext,
        limits: &MemoryLimits,
        meshes: &[MeshData],
        instances: &[MeshInstance],
    ) -> Result<GpuMeshes, GpuFailure> {
        let resource = Resource::Geometry;
        let slots = slots(meshes, instances)
            .map_err(|why| context.failure(limits, FailureKind::Geometry, resource, 0, why))?;
        let prints = Prints::new(context, limits, instances)?;
        let mut cap = context.buffer_cap(limits);
        let floor = cap.min(MIB);
        let geometry = loop {
            let plan = Plan::new(meshes, instances.len(), cap).map_err(|e| {
                let (kind, needed, why) = match e {
                    PackError::Invalid(why) => (FailureKind::Geometry, 0, why),
                    PackError::TooSmall { needed } => (
                        FailureKind::Unsupported,
                        needed,
                        format!(
                            "a 3D buffer may hold {cap} bytes, but one triangle or placed copy \
                             needs {needed}"
                        ),
                    ),
                };
                context.failure(limits, kind, resource, needed, why)
            })?;
            let largest = plan.largest();
            match Geometry::filled(context, limits, plan, meshes, instances, (&slots, &prints)) {
                Ok(geometry) => break geometry,
                Err(e) if e.kind == FailureKind::Allocation && largest > floor => {
                    cap = (largest / 2).max(floor);
                }
                Err(e) => return Err(e),
            }
        };
        let materials: Vec<u8> = (instances.iter())
            .flat_map(|i| i.materials)
            .flat_map(encode_material)
            .collect();
        let materials = Materials::new(context, limits, materials, &prints)?;
        Ok(GpuMeshes::of(
            Arc::new(geometry),
            Arc::new(prints),
            materials,
        ))
    }

    fn of(geometry: Arc<Geometry>, prints: Arc<Prints>, materials: Materials) -> GpuMeshes {
        let passes = (geometry.slots.iter())
            .map(|slots| slots.passes(&materials.bytes[slots.bytes()]))
            .collect();
        GpuMeshes {
            geometry,
            prints,
            materials,
            passes,
            restyles: 0,
        }
    }

    /// The same meshes and copies for another view, which takes only materials of its own.
    pub fn again(
        &self,
        context: &GpuContext,
        limits: &MemoryLimits,
    ) -> Result<GpuMeshes, GpuFailure> {
        let bytes = self.materials.bytes.clone();
        let materials = Materials::new(context, limits, bytes, &self.prints)?;
        Ok(GpuMeshes::of(
            self.geometry.clone(),
            self.prints.clone(),
            materials,
        ))
    }

    /// Gives the copies new materials, a list per instance in order, a material per region
    /// and then one per print (extra ones are ignored, missing ones stay as they were): a region below 255 alpha is
    /// drawn translucent from then on. Writes only the materials.
    pub fn set_materials(
        &mut self,
        context: &GpuContext,
        limits: &MemoryLimits,
        materials: &[&[SurfaceMaterial]],
    ) -> Result<(), GpuFailure> {
        let size = self.materials.bytes.len() as u64;
        let staging = GpuContext::staging(size, context.buffer_cap(limits));
        let _staged = context.reserve(limits, Resource::Geometry, staging)?;
        for (i, (new, slots)) in materials.iter().zip(&self.geometry.slots).enumerate() {
            let bytes = &mut self.materials.bytes[slots.bytes()];
            for (texels, material) in bytes.chunks_exact_mut(MATERIAL_SIZE).zip(*new) {
                texels.copy_from_slice(&encode_material(material));
            }
            self.passes[i] = slots.passes(bytes);
        }
        self.materials.write(context, limits)?;
        self.restyles += 1;
        Ok(())
    }

    /// The box around what casts as it is coloured now.
    fn casting(&self) -> Box3 {
        (self.geometry.casters.iter())
            .filter(|c| self.passes[c.copy].opaque && !c.bounds.is_empty())
            .fold(Box3::EMPTY, |b, c| b.union(c.bounds))
    }

    /// Whether rays can be traced through them ([`trace`](Self::trace)).
    pub fn is_traced(&self) -> bool {
        self.geometry.trace.get().is_some()
    }

    /// The meshes, by index, that a copy that casts is of: those [`trace`](Self::trace)
    /// needs a tree of.
    pub fn casting_meshes(&self) -> std::collections::BTreeSet<usize> {
        self.geometry.casters.iter().map(|c| c.mesh).collect()
    }

    /// Puts up what the shadow treatments that trace rays read, for every view of these
    /// meshes: `tree` gives each of the [`casting_meshes`](Self::casting_meshes)' trees.
    /// Whole, or not at all; nothing when it is up already.
    pub fn trace<'t>(
        &self,
        context: &GpuContext,
        limits: &MemoryLimits,
        tree: impl Fn(usize) -> &'t MeshTree,
    ) -> Result<(), GpuFailure> {
        if self.is_traced() {
            return Ok(());
        }
        let casters: Vec<Caster> = (self.geometry.casters.iter())
            .map(|c| Caster {
                tree: tree(c.mesh),
                rows: c.rows,
                first_material: self.geometry.slots[c.copy].start,
            })
            .collect();
        let trace = Trace::new(context, limits, &casters)?;
        // Another thread's is as good.
        let _ = self.geometry.trace.set(trace);
        Ok(())
    }

    /// Whether anything on them has a texture or stands out of its surface.
    pub(super) fn has_relief(&self) -> bool {
        self.prints.relief
    }

    /// How many times the copies have been given new materials.
    pub fn restyles(&self) -> u32 {
        self.restyles
    }

    /// How many instances were uploaded.
    pub fn instance_count(&self) -> usize {
        self.geometry.layout.placed.len()
    }

    /// How many triangles a frame drawing every instance draws.
    pub fn triangle_count(&self) -> u64 {
        self.geometry.triangles
    }

    /// How many vertex and index buffer pairs the meshes, and how many instance buffers the
    /// copies, are split across.
    pub fn buffer_counts(&self) -> (usize, usize) {
        (self.geometry.pages.len(), self.geometry.chunks.len())
    }
}

/// One 3D view's camera on the GPU.
pub struct MeshCanvas {
    view: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    look: MeshView,
    background: Rgba,
    /// How strong the light is, 1 in the Studio.
    power: f32,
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
            layout: &renderer.view,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: view.as_entire_binding(),
            }],
        });
        MeshCanvas {
            view,
            bind_group,
            look: MeshView::FLAT,
            background: Rgba::rgb(0, 0, 0),
            power: 1.0,
            writes: 0,
        }
    }

    /// Sets the camera, which is written with the next frame: the only write a turning
    /// frame needs.
    pub fn set_view(&mut self, view: &MeshView) {
        self.look = *view;
        self.writes += 1;
    }

    /// Writes the camera for picture `sample` of those whose mean is taken, looking `shift` to
    /// the right and up (in clip space, a picture 2 wide), and where the shadow map lies when
    /// there is one, for what is submitted next.
    fn write(&self, queue: &wgpu::Queue, (sample, shift): (u32, [f32; 2]), map: Option<&MapFit>) {
        let [across, along, towards] = shadow::light_axes(&self.look);
        let texel = map.map_or([0.0; 2], |m| m.texel);
        let rows = map.map_or([[0.0; 4]; 3], |m| m.rows);
        let last = [0.0, 0.0, 0.0, 1.0];
        let columns =
            [0, 1, 2, 3].map(|c| [rows[0][c], rows[1][c], rows[2][c], last[c]].map(f32::to_bits));
        let axis = |a: [f32; 3], w: u32| [a[0].to_bits(), a[1].to_bits(), a[2].to_bits(), w];
        let mut words: Vec<[u32; 4]> = Vec::with_capacity(VIEW_SIZE as usize / 16);
        words.extend(
            (self.look.view_proj)
                .map(|[x, y, z, w]| [x - shift[0] * w, y - shift[1] * w, z, w].map(f32::to_bits)),
        );
        words.push(axis(towards, sample));
        words.push(self.look.eye.map(f32::to_bits));
        words.push(axis(across, texel[0].to_bits()));
        words.push(axis(along, texel[1].to_bits()));
        words.extend(columns);
        let depth = map.map_or(0.0, |m| m.depth);
        words.push([depth, self.power, 0.0, 0.0].map(f32::to_bits));
        let bytes: Vec<u8> = (words.iter().flatten())
            .flat_map(|w| w.to_le_bytes())
            .collect();
        debug_assert_eq!(bytes.len() as u64, VIEW_SIZE);
        queue.write_buffer(&self.view, 0, &bytes);
    }

    /// Sets how strong all the light is, 1 as the Studio has it.
    pub fn set_power(&mut self, power: f32) {
        self.power = power;
    }

    /// Sets what a frame clears to.
    pub fn set_background(&mut self, background: Rgba) {
        self.background = background;
    }

    pub fn background(&self) -> Rgba {
        self.background
    }

    /// How many times the camera has been set.
    pub fn view_writes(&self) -> u32 {
        self.writes
    }
}
