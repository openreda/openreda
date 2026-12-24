//! What a 3D frame is drawn into, and the passes that draw it: the shadow map the quality
//! asks for, then the board, once or as often as its antialiasing takes, then what smooths
//! its edges.
//!
//! A picture that is the mean of several can be drawn a piece at a time
//! ([`MeshTarget::refine`]), and one of a view that moves can carry the last ones along
//! ([`MeshTarget::follow`]).

use reda_model::Antialiasing;

use crate::memory::MemoryLimits;
use crate::quality::Quality;

use super::super::context::{GpuContext, Reservation};
use super::super::failure::{FailureKind, GpuFailure, Resource};
use super::super::target::clear_colour;
use super::motion::{Earlier, Fresh};
use super::post::{SUM_FORMAT, Step};
use super::shadow::{MAP_SIDE, MapFit};
use super::smaa::Smaa;
use super::{DEPTH_FORMAT, GpuMeshes, MeshCanvas, MeshRenderer, MeshView};

/// How a picture gets from the board to the finished one, with the textures between.
enum Way {
    /// Drawn straight into it.
    Straight,
    /// Drawn with several coverage samples a pixel, resolved into it.
    Coverage(wgpu::TextureView),
    /// Drawn once, then smoothed.
    Fxaa(wgpu::TextureView),
    Smaa(Box<Smaa>),
    /// Drawn once for each of [`places`] in the pixel, and their mean taken.
    Super {
        picture: wgpu::TextureView,
        sum: wgpu::TextureView,
    },
}

/// How much of a picture that is the mean of several is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Progress {
    /// How many of them are in the mean.
    samples: u32,
    /// How many rows the next one has.
    rows: u32,
}

/// What a view that moves carries along: its last picture, and what it saw.
struct History {
    sum: wgpu::TextureView,
    depth: wgpu::TextureView,
    look: MeshView,
    /// How many pictures are in it.
    pictures: u32,
    bytes: u64,
    _reserved: Reservation,
}

/// What one frame draws, and with what.
#[derive(Clone, Copy)]
pub struct MeshFrame<'a> {
    pub context: &'a GpuContext,
    pub limits: &'a MemoryLimits,
    pub renderer: &'a MeshRenderer,
    pub canvas: &'a MeshCanvas,
    pub meshes: &'a GpuMeshes,
    /// The copies drawn, in order (see [`MeshRenderer`]).
    pub order: &'a [usize],
}

impl MeshFrame<'_> {
    fn step(&self, step: Step, from: &wgpu::TextureView, to: &wgpu::TextureView, share: f64) {
        let (device, queue) = (&self.context.device, &self.context.queue);
        (self.renderer.post).run(device, queue, step, (from, to), share);
    }
}

/// What shadows are read from, and where the shadow map lies when there is one.
struct Light {
    sources: wgpu::BindGroup,
    fit: Option<MapFit>,
}

/// The offscreen textures pictures of one size and [`Quality`] are drawn through, the
/// finished one last.
pub struct MeshTarget {
    way: Way,
    depth: wgpu::TextureView,
    /// The finished picture in sRGB, where the last texture does the encoding itself.
    encoded: Option<wgpu::TextureView>,
    out: wgpu::Texture,
    out_view: wgpu::TextureView,
    shadow_map: Option<wgpu::TextureView>,
    size: (u32, u32),
    quality: Quality,
    progress: Progress,
    /// Whether its depths can be read, as [`follow`](Self::follow) does.
    follows: bool,
    history: Option<History>,
    bytes: u64,
    /// The textures' bytes, counted while they live.
    _reserved: Reservation,
}

/// A texture a target needs.
#[derive(Clone, Copy)]
struct Part {
    label: &'static str,
    format: wgpu::TextureFormat,
    samples: u32,
    usage: wgpu::TextureUsages,
    size: (u32, u32),
}

impl Part {
    fn bytes(&self) -> u64 {
        let texel = match self.format {
            DEPTH_FORMAT => 4,
            format => format.block_copy_size(None).unwrap_or(4),
        };
        let pixels = u64::from(self.size.0) * u64::from(self.size.1);
        pixels * u64::from(texel) * u64::from(self.samples)
    }

    fn make(
        &self,
        context: &GpuContext,
        limits: &MemoryLimits,
    ) -> Result<wgpu::Texture, GpuFailure> {
        context.admit(limits, Resource::Target, self.bytes())?;
        Ok(context.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(self.label),
            size: wgpu::Extent3d {
                width: self.size.0,
                height: self.size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: self.samples,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: self.usage,
            view_formats: &[],
        }))
    }
}

/// How many rows of a picture one submission draws, at `rays` rays a pixel and `at_once` a
/// submission.
fn band(at_once: u64, size: (u32, u32), rays: u32) -> u32 {
    let row = u64::from(size.0) * u64::from(rays.max(1));
    (at_once / row.max(1)).clamp(1, size.1.max(1).into()) as u32
}

impl MeshTarget {
    /// A `width` × `height` target in `renderer`'s format for pictures at `quality`.
    pub fn new(
        context: &GpuContext,
        limits: &MemoryLimits,
        renderer: &MeshRenderer,
        size: (u32, u32),
        quality: Quality,
    ) -> Result<MeshTarget, GpuFailure> {
        let resource = Resource::Target;
        let (width, height) = size;
        let max = context.device.limits().max_texture_dimension_2d;
        if width == 0 || height == 0 || width > max || height > max {
            return Err(context.failure(
                limits,
                FailureKind::Unsupported,
                resource,
                0,
                format!("{width} × {height} pixels, each side must be 1 to {max}"),
            ));
        }
        let (drawn, read) = (
            wgpu::TextureUsages::RENDER_ATTACHMENT,
            wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let antialiasing = quality.antialiasing;
        let picture = Part {
            label: "reda mesh picture",
            format: renderer.picture_format(),
            samples: 1,
            usage: drawn | read,
            size,
        };
        let coverage = Part {
            label: "reda mesh coverage",
            samples: antialiasing.coverage(),
            usage: drawn,
            ..picture
        };
        let follows = antialiasing.temporal();
        let depth = Part {
            label: "reda mesh depth",
            format: DEPTH_FORMAT,
            usage: match follows {
                true => drawn | read,
                false => drawn,
            },
            ..coverage
        };
        let sum = Part {
            label: "reda mesh sum",
            format: SUM_FORMAT,
            ..picture
        };
        let out = Part {
            label: "reda mesh out",
            format: renderer.format,
            usage: drawn | read | wgpu::TextureUsages::COPY_SRC,
            ..picture
        };
        let encoded = (renderer.format != picture.format).then_some(picture);
        let map = quality.shadows.mapped().then_some(Part {
            label: "reda mesh shadow map",
            format: DEPTH_FORMAT,
            size: (MAP_SIDE, MAP_SIDE),
            ..picture
        });
        let between: &[&Part] = match antialiasing {
            Antialiasing::Off | Antialiasing::SmaaHigh => &[],
            Antialiasing::Msaa2 | Antialiasing::Msaa4 | Antialiasing::Msaa8 => &[&coverage],
            Antialiasing::Fxaa => &[&picture],
            _ => &[&picture, &sum],
        };
        let sizes = || {
            ([&depth, &out].into_iter())
                .chain(between.iter().copied())
                .chain(&encoded)
                .chain(&map)
                .map(Part::bytes)
        };
        let smaa = match antialiasing {
            Antialiasing::SmaaHigh => Smaa::bytes(size),
            _ => 0,
        };
        let bytes = sizes().sum::<u64>() + smaa;
        let mut reserved = context.reserve(limits, resource, bytes)?;
        let largest = sizes().max().unwrap_or(0);
        context.guarded(limits, resource, largest, || {
            let view = |part: &Part| {
                let texture = part.make(context, limits)?;
                Ok::<_, GpuFailure>(texture.create_view(&Default::default()))
            };
            let way = match antialiasing {
                Antialiasing::Off => Way::Straight,
                Antialiasing::Msaa2 | Antialiasing::Msaa4 | Antialiasing::Msaa8 => {
                    Way::Coverage(view(&coverage)?)
                }
                Antialiasing::Fxaa => Way::Fxaa(view(&picture)?),
                Antialiasing::SmaaHigh => Way::Smaa(Box::new(Smaa::new(
                    context,
                    limits,
                    &renderer.smaa,
                    picture.format,
                    size,
                    reserved.split(smaa),
                )?)),
                _ => Way::Super {
                    picture: view(&picture)?,
                    sum: view(&sum)?,
                },
            };
            let out = out.make(context, limits)?;
            Ok(MeshTarget {
                way,
                depth: view(&depth)?,
                encoded: encoded.as_ref().map(view).transpose()?,
                shadow_map: map.as_ref().map(view).transpose()?,
                out_view: out.create_view(&Default::default()),
                out,
                size,
                quality,
                progress: Progress::default(),
                follows,
                history: None,
                bytes,
                _reserved: reserved,
            })
        })
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The quality it draws at.
    pub fn quality(&self) -> Quality {
        self.quality
    }

    /// What its textures take.
    pub fn bytes(&self) -> u64 {
        self.bytes + self.history.as_ref().map_or(0, |h| h.bytes)
    }

    /// Draws at `quality` from now on, keeping its finished picture until the first of the new
    /// ones. False, and nothing changed, when that takes textures it doesn't have. A shadow map
    /// it doesn't need for now stays, as a view goes back and forth between moving and rest.
    pub fn retune(&mut self, quality: Quality) -> bool {
        let fits = matches!(self.way, Way::Super { .. })
            && quality.antialiasing.passes() > 1
            && (self.follows || !quality.antialiasing.temporal())
            && (self.shadow_map.is_some() || !quality.shadows.mapped());
        if fits {
            self.quality = quality;
            self.progress = Progress::default();
            // Only a view that moves on needs it.
            self.history = None;
        }
        fits
    }

    /// The finished picture: what to copy into the window or read back.
    pub fn texture(&self) -> &wgpu::Texture {
        &self.out
    }

    /// What the shadows of `frame` are read from: its shadow map, drawn anew with `draw`, or
    /// its records. Fails when the quality traces rays and the meshes were never made ready
    /// for it ([`GpuMeshes::trace`]).
    fn light(&self, frame: &MeshFrame<'_>, draw: bool) -> Result<Light, GpuFailure> {
        let MeshFrame {
            context,
            renderer,
            canvas,
            meshes,
            ..
        } = *frame;
        let trace = meshes.geometry.trace.get();
        if self.quality.shadows.rays() > 0 && trace.is_none() {
            let why = "it was not made ready to trace shadows through";
            let (kind, resource) = (FailureKind::Geometry, Resource::Shadows);
            return Err(context.failure(frame.limits, kind, resource, 0, why));
        }
        let map = (self.shadow_map.as_ref()).filter(|_| self.quality.shadows.mapped());
        let fit = map.map(|_| MapFit::new(&canvas.look, meshes.casting()));
        let sources = renderer.shadow_sources(&context.device, trace.map(|t| t.view()), map);
        if let Some(map) = map.filter(|_| draw) {
            canvas.write(&context.queue, (0, [0.0; 2]), fit.as_ref());
            let mut encoder = context.device.create_command_encoder(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("reda mesh shadow map pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(depth_attachment(map, true, true)),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            renderer.draw_map(&mut pass, &context.device, canvas, meshes);
            drop(pass);
            context.queue.submit([encoder.finish()]);
        }
        Ok(Light { sources, fit })
    }

    /// Writes the camera for the picture `sample`, which looks `place` pixels off the middle of
    /// each.
    fn look(&self, frame: &MeshFrame<'_>, light: &Light, sample: u32, place: [f32; 2]) {
        let shift = [
            2.0 * place[0] / self.size.0 as f32,
            2.0 * place[1] / self.size.1 as f32,
        ];
        (frame.canvas).write(&frame.context.queue, (sample, shift), light.fit.as_ref());
    }

    /// Where a finished picture in sRGB goes.
    fn done(&self) -> &wgpu::TextureView {
        self.encoded.as_ref().unwrap_or(&self.out_view)
    }

    /// Puts the picture in [`done`](Self::done) out.
    fn store(&self, frame: &MeshFrame<'_>) {
        if let Some(encoded) = &self.encoded {
            frame.step(Step::Store, encoded, &self.out_view, 1.0);
        }
    }

    /// Puts the mean `sum` out.
    fn show(&self, frame: &MeshFrame<'_>, sum: &wgpu::TextureView) {
        let step = match self.quality.antialiasing {
            Antialiasing::TaaSharpen => Step::Sharpen,
            _ => Step::Encode,
        };
        frame.step(step, sum, self.done(), 1.0);
        self.store(frame);
    }

    /// Draws a whole frame of a view that stands still and submits it: clears to the canvas's
    /// background, draws the meshes and smooths the edges. Fails when the quality traces rays
    /// and the meshes were never made ready for it ([`GpuMeshes::trace`]).
    pub fn draw(&mut self, frame: &MeshFrame<'_>) -> Result<(), GpuFailure> {
        if matches!(self.way, Way::Super { .. }) {
            self.restart();
            return self.refine(frame, u64::MAX, 1).map(|_| ());
        }
        (frame.context).guarded(frame.limits, Resource::Frame, 0, || {
            let light = self.light(frame, true)?;
            self.look(frame, &light, 0, [0.0; 2]);
            let board = |into: &wgpu::TextureView, resolved: Option<&wgpu::TextureView>| {
                self.draw_board(frame, &light, into, resolved);
            };
            match &self.way {
                Way::Straight => board(self.done(), None),
                Way::Coverage(samples) => board(samples, Some(self.done())),
                Way::Fxaa(picture) => {
                    board(picture, None);
                    frame.step(Step::Fxaa, picture, self.done(), 1.0);
                }
                Way::Smaa(smaa) => smaa.draw(self.done(), |picture| board(picture, None)),
                Way::Super { .. } => unreachable!("drawn above"),
            }
            self.store(frame);
            Ok(())
        })
    }

    /// Gives up what is drawn of the mean of several pictures: the next
    /// [`refine`](Self::refine) starts with the first.
    pub fn restart(&mut self) {
        self.progress = Progress::default();
    }

    /// How many pictures are in the mean, and how many it takes.
    pub fn progress(&self) -> (u32, u32) {
        (self.progress.samples, self.quality.antialiasing.passes())
    }

    /// Whether every picture of the mean is in.
    pub fn is_whole(&self) -> bool {
        self.progress.samples >= self.quality.antialiasing.passes()
    }

    /// Draws up to `rows` more rows of the pictures whose mean is taken, and submits them.
    /// The mean so far becomes the finished picture when it has grown and `least` or all of
    /// them are in; returns whether it did. The pieces it is drawn in never show: the same
    /// frame gives the same picture. A frame that shows anything else needs a
    /// [`restart`](Self::restart) first.
    pub fn refine(
        &mut self,
        frame: &MeshFrame<'_>,
        rows: u64,
        least: u32,
    ) -> Result<bool, GpuFailure> {
        let Way::Super { picture, sum } = &self.way else {
            return Ok(false);
        };
        let context = frame.context;
        let (before, count) = (self.progress, self.quality.antialiasing.passes());
        let height = self.size.1;
        let places = places(self.quality.antialiasing);
        let drawn = context.guarded(frame.limits, Resource::Frame, 0, || {
            let (mut at, mut left) = (before, rows);
            let light = self.light(frame, at == Progress::default())?;
            while at.samples < count && left > 0 {
                let place = places[at.samples as usize];
                self.look(frame, &light, at.samples, place);
                let until = u64::from(at.rows).saturating_add(left).min(height.into()) as u32;
                self.draw_rows(frame, &light, (picture, None), at.rows..until, false);
                left -= u64::from(until - at.rows);
                at.rows = until;
                if until == height {
                    at.samples += 1;
                    at.rows = 0;
                    let share = 1.0 / f64::from(at.samples);
                    frame.step(Step::Add, picture, sum, share);
                }
            }
            Ok(at)
        });
        let after = match drawn {
            Ok(after) => after,
            Err(e) => {
                self.progress = Progress::default();
                return Err(e);
            }
        };
        let grown = after.samples > before.samples && after.samples >= least.min(count);
        if grown {
            self.show(frame, sum);
        }
        self.progress = after;
        Ok(grown)
    }

    /// Draws a frame of a view that moves with temporal antialiasing: one picture, mixed into
    /// the last ones where they show the same surface. `cut` forgets those first, as whatever
    /// but the camera changed, or it jumped.
    pub fn follow(&mut self, frame: &MeshFrame<'_>, cut: bool) -> Result<(), GpuFailure> {
        debug_assert!(self.follows, "made for {:?}", self.quality.antialiasing);
        let Way::Super { picture, sum } = &self.way else {
            return Ok(());
        };
        let context = frame.context;
        let mut history = match self.history.take() {
            Some(history) => history,
            None => self.history(frame)?,
        };
        if cut {
            history.pictures = 0;
        }
        let place = halton(history.pictures % REPEAT);
        context.guarded(frame.limits, Resource::Frame, 0, || {
            let light = self.light(frame, true)?;
            self.look(frame, &light, history.pictures % REPEAT, place);
            self.draw_rows(frame, &light, (picture, None), 0..self.size.1, true);
            let fresh = Fresh {
                picture,
                depth: &self.depth,
                look: &frame.canvas.look,
            };
            let earlier = Earlier {
                sum: &history.sum,
                depth: &history.depth,
                look: &history.look,
                pictures: history.pictures,
            };
            (frame.renderer.motion).carry(context, &fresh, &earlier, sum);
            self.show(frame, sum);
            Ok(())
        })?;
        history.look = frame.canvas.look;
        history.pictures += 1;
        if let Way::Super { sum, .. } = &mut self.way {
            std::mem::swap(sum, &mut history.sum);
        }
        std::mem::swap(&mut self.depth, &mut history.depth);
        self.history = Some(history);
        // The mean of a view that stands still starts from nothing.
        self.progress = Progress::default();
        Ok(())
    }

    /// Room for what a view that moves carries along.
    fn history(&self, frame: &MeshFrame<'_>) -> Result<History, GpuFailure> {
        let (context, limits) = (frame.context, frame.limits);
        let sum = Part {
            label: "reda mesh history",
            format: SUM_FORMAT,
            samples: 1,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            size: self.size,
        };
        let depth = Part {
            label: "reda mesh history depth",
            format: DEPTH_FORMAT,
            ..sum
        };
        let bytes = sum.bytes() + depth.bytes();
        let reserved = context.reserve(limits, Resource::Target, bytes)?;
        context.guarded(limits, Resource::Target, sum.bytes(), || {
            let view = |part: &Part| {
                let texture = part.make(context, limits)?;
                Ok::<_, GpuFailure>(texture.create_view(&Default::default()))
            };
            Ok(History {
                sum: view(&sum)?,
                depth: view(&depth)?,
                look: frame.canvas.look,
                pictures: 0,
                bytes,
                _reserved: reserved,
            })
        })
    }

    /// Draws the board as the camera was last written into `into`, resolved into `resolved`
    /// when it has several samples a pixel, and submits it.
    fn draw_board(
        &self,
        frame: &MeshFrame<'_>,
        light: &Light,
        into: &wgpu::TextureView,
        resolved: Option<&wgpu::TextureView>,
    ) {
        self.draw_rows(frame, light, (into, resolved), 0..self.size.1, false);
    }

    /// [`draw_board`](Self::draw_board) for some of its `rows`, in bands where they are dear;
    /// those above them are drawn already. `keep` leaves the depths to be read.
    fn draw_rows(
        &self,
        frame: &MeshFrame<'_>,
        light: &Light,
        (into, resolved): (&wgpu::TextureView, Option<&wgpu::TextureView>),
        rows: std::ops::Range<u32>,
        keep: bool,
    ) {
        let (context, renderer) = (frame.context, frame.renderer);
        let Quality {
            antialiasing,
            shadows,
        } = self.quality;
        let pipelines = {
            let what = (shadows, frame.meshes.has_relief());
            renderer.pipelines(&context.device, what, antialiasing.coverage())
        };
        let clear = clear_colour(renderer.picture_format(), frame.canvas.background);
        let (width, height) = self.size;
        let band = band(context.at_once(), self.size, shadows.rays());
        for top in rows.clone().step_by(band as usize) {
            let rows = band.min(rows.end - top);
            let last = top + rows == height;
            let mut encoder = context.device.create_command_encoder(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("reda mesh pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: into,
                    depth_slice: None,
                    resolve_target: resolved.filter(|_| last),
                    ops: wgpu::Operations {
                        load: match top {
                            0 => wgpu::LoadOp::Clear(clear),
                            _ => wgpu::LoadOp::Load,
                        },
                        store: match last && resolved.is_some() {
                            true => wgpu::StoreOp::Discard,
                            false => wgpu::StoreOp::Store,
                        },
                    },
                })],
                // Unless they are kept, each band has its own depths: nothing of the last
                // one is read.
                depth_stencil_attachment: Some(depth_attachment(
                    &self.depth,
                    keep,
                    !keep || top == 0,
                )),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_scissor_rect(0, top, width, rows);
            pass.set_bind_group(2, &light.sources, &[]);
            renderer.draw(
                &mut pass,
                &pipelines,
                frame.canvas,
                frame.meshes,
                frame.order,
            );
            drop(pass);
            context.queue.submit([encoder.finish()]);
        }
    }
}

/// How many places temporal antialiasing goes round.
const REPEAT: u32 = 16;

/// Where in a pixel each of the pictures `antialiasing` takes the mean of looks, in pixels
/// right and up of its middle.
fn places(antialiasing: Antialiasing) -> Vec<[f32; 2]> {
    let count = antialiasing.passes();
    match antialiasing.refines() {
        // Spread evenly however many are drawn yet.
        true => (0..count).map(halton).collect(),
        false => supersamples(count),
    }
}

/// Place `i` of the Halton sequence of bases 2 and 3 from its first place on, which is number
/// 1, in pixels off the middle of one.
fn halton(i: u32) -> [f32; 2] {
    [2, 3].map(|base| {
        let (mut left, mut unit, mut at) = (i + 1, 1.0f64, 0.0f64);
        while left > 0 {
            unit /= f64::from(base);
            at += unit * f64::from(left % base);
            left /= base;
        }
        (at - 0.5) as f32
    })
}

/// Where each of `count` supersamples looks. No two share a row or a column, so an edge that is nearly level or upright gets
/// as many steps as there are samples.
fn supersamples(count: u32) -> Vec<[f32; 2]> {
    let row = |i: u32| match count {
        4 => [1, 3, 0, 2][i as usize % 4],
        8 => i * 3 % 8,
        16 => i * 5 % 16,
        _ => i,
    };
    let at = |i: u32| (i as f32 + 0.5) / count as f32 - 0.5;
    (0..count).map(|i| [at(i), at(row(i))]).collect()
}

/// The depths in `view`, kept with `keep`, the farthest everywhere before with `clear`.
fn depth_attachment(
    view: &wgpu::TextureView,
    keep: bool,
    clear: bool,
) -> wgpu::RenderPassDepthStencilAttachment<'_> {
    wgpu::RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(wgpu::Operations {
            load: match clear {
                true => wgpu::LoadOp::Clear(1.0),
                false => wgpu::LoadOp::Load,
            },
            store: match keep {
                true => wgpu::StoreOp::Store,
                false => wgpu::StoreOp::Discard,
            },
        }),
        stencil_ops: None,
    }
}
