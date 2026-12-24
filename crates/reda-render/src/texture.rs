//! What varies a 3D surface from place to place,
//! without a GPU: a recipe as the
//! shader evaluates it ([`Field`]), pictures with the smaller ones that far views read
//! ([`Picture`]), where they lie ([`Chart`]), and the relief of paint ([`Profile`]). A
//! [`Texture`] goes with one material of a copy and multiplies its values.
//!
//! None of it is geometry: outlines, shadows, picking and measurements know nothing of it.

use std::io::Cursor;
use std::sync::Arc;

use crate::lettering::Round;

/// One, in a recipe's own numbers.
const UNIT: f64 = 1e6;
/// How many values the shader holds at a time.
pub const REGISTERS: usize = 16;
/// The most texels all of a picture's sizes may have: 256 MiB of them.
const MOST_TEXELS: usize = 32 << 20;

/// What varies one material over the surface it is on.
#[derive(Clone, Debug, PartialEq)]
pub struct Texture {
    pub field: Option<Arc<Field>>,
    /// Pictures, each with the value it varies.
    pub maps: Vec<Map>,
    /// Where on the surface pictures and a surface field lie.
    pub chart: Chart,
}

/// Distances along a surface, in nm, from the mesh's own coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Chart {
    /// On flat faces: along the face's horizontal and up from it, from the mesh's own origin.
    /// On top that is x and y, underneath −x and y, and on a wall the way round and z.
    Faces,
    /// Round the wall of a cylinder about z of this radius (mm), from +x, and up it. Its ends
    /// are flat faces.
    Around(f32),
    /// Two rows that take a point of the mesh (mm, and 1) to it.
    Rows([[f32; 4]; 2]),
    /// Of a line round a cylinder: the three rows of its [`Print`](crate::Print), and the
    /// [`Round`] that takes the wall to the line, here in nm.
    Round([[f32; 4]; 3], Round),
}

/// The value of a material a picture varies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Base,
    Emission,
    Rough,
    Metal,
    /// How much of the surface there is: opacity, and a mask over it.
    Cover,
    Coat,
    Grain,
    /// The tilt of the surface.
    Normal,
    /// Its height, in nm.
    Height,
}

/// What a picture does past its edges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrap {
    Repeat,
    Clamp,
    Mirror,
}

/// A picture on a surface.
#[derive(Clone, Debug, PartialEq)]
pub struct Map {
    pub channel: Channel,
    pub picture: Arc<Picture>,
    pub wrap: Wrap,
    /// Whether close up each texel is one square of colour.
    pub nearest: bool,
    /// Which of the picture's parts a single value is read from.
    pub part: u8,
    /// Two rows that take the chart (nm, and 1) to the picture, 1 wide and high, from its
    /// lower left corner.
    pub rows: [[f32; 3]; 2],
}

/// How paint sits on what is under it, in nm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Profile {
    pub mode: ProfileMode,
    pub thickness: f32,
    /// How far in from its edge the paint reaches its thickness.
    pub edge: f32,
    /// How much of what is under it levelling paint evens out, 0 to 1.
    pub smoothing: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileMode {
    Conformal,
    Levelling,
    Recessed,
}

/// One step of a [`Field`], which reads earlier steps by their place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FieldStep {
    Constant(i64),
    Axis(usize),
    Add([usize; 2]),
    Multiply([usize; 2]),
    /// From the first to the second, by the third.
    Mix([usize; 3]),
    Gradient {
        of: usize,
        low: i64,
        high: i64,
    },
    Noise {
        at: [usize; 3],
        spacing: [i64; 3],
        seed: u32,
    },
}

/// The steps a field's results are; `None` leaves a value as the material has it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FieldOutputs {
    pub base: Option<[usize; 3]>,
    pub rough: Option<usize>,
    pub metal: Option<usize>,
    pub cover: Option<usize>,
    pub height: Option<usize>,
}

/// A step ready for the shader: what it does, the registers it reads and writes, and its
/// numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Instruction {
    pub op: u8,
    pub to: u8,
    pub from: [u8; 3],
    pub seed: u32,
    pub numbers: [f32; 3],
}

/// A recipe as the shader evaluates it.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    /// Whether it is evaluated in the chart rather than the mesh's own coordinates.
    pub(crate) charted: bool,
    /// The rows that take a point (mm, and 1) to the recipe's axes, in nm.
    pub(crate) frame: [[f32; 4]; 3],
    pub(crate) code: Vec<Instruction>,
    /// The registers of base (three), rough, metal, cover and height at the end.
    pub(crate) results: [Option<u8>; 7],
    /// What the height stays within, in nm.
    range: [f32; 2],
}

impl Field {
    /// `steps` in the frame of `origin` (nm) and `axes` (in millionths). `None` when they need
    /// more than [`REGISTERS`] values at a time, or one refers to a step that isn't before it.
    pub fn new(
        charted: bool,
        origin: [i64; 3],
        axes: [[i64; 3]; 3],
        steps: &[FieldStep],
        outputs: &FieldOutputs,
    ) -> Option<Field> {
        let outs = |o: &FieldOutputs| {
            let [r, g, b] = o.base.map_or([None; 3], |b| b.map(Some));
            [r, g, b, o.rough, o.metal, o.cover, o.height]
        };
        let outs = outs(outputs);
        // The last step that reads each one; the results are read after all of them.
        let mut last: Vec<usize> = (0..steps.len()).collect();
        for (i, step) in steps.iter().enumerate() {
            for from in step.reads() {
                *last.get_mut(from).filter(|_| from < i)? = i;
            }
        }
        for out in outs.into_iter().flatten() {
            *last.get_mut(out)? = steps.len();
        }
        let mut free: Vec<u8> = (0..REGISTERS as u8).rev().collect();
        let mut held: Vec<u8> = Vec::with_capacity(steps.len());
        let mut code = Vec::with_capacity(steps.len());
        let mut ranges: Vec<[f64; 2]> = Vec::with_capacity(steps.len());
        for (i, step) in steps.iter().enumerate() {
            let mut from = [0; 3];
            let mut done: Vec<usize> = Vec::new();
            for (k, at) in step.reads().enumerate() {
                from[k] = held[at];
                if last[at] == i && !done.contains(&at) {
                    done.push(at);
                }
            }
            free.extend(done.iter().map(|at| held[*at]));
            let to = free.pop()?;
            held.push(to);
            let (op, seed, numbers) = step.encoded();
            code.push(Instruction {
                op,
                to,
                from,
                seed,
                numbers,
            });
            ranges.push(step.range(&ranges));
        }
        let frame = axes.map(|row| {
            let [x, y, z] = row.map(|v| v as f64);
            let from = origin.map(|v| v as f64);
            let shift = -(x * from[0] + y * from[1] + z * from[2]) / UNIT;
            [x, y, z, shift].map(|v| v as f32)
        });
        Some(Field {
            charted,
            frame,
            code,
            results: outs.map(|o| o.map(|o| held[o])),
            range: outputs
                .height
                .map_or([0.0; 2], |h| ranges[h].map(|v| v as f32)),
        })
    }
}

impl FieldStep {
    fn reads(&self) -> impl Iterator<Item = usize> + use<> {
        let (all, count) = match *self {
            FieldStep::Constant(_) | FieldStep::Axis(_) => ([0; 3], 0),
            FieldStep::Add([a, b]) | FieldStep::Multiply([a, b]) => ([a, b, 0], 2),
            FieldStep::Mix(all) => (all, 3),
            FieldStep::Gradient { of, .. } => ([of, 0, 0], 1),
            FieldStep::Noise { at, .. } => (at, 3),
        };
        all.into_iter().take(count)
    }

    /// Its number in `gpu/relief.wgsl`, its seed and its numbers there.
    fn encoded(&self) -> (u8, u32, [f32; 3]) {
        match *self {
            FieldStep::Constant(value) => (0, 0, [value as f32, 0.0, 0.0]),
            FieldStep::Axis(axis) => (1, axis as u32, [0.0; 3]),
            FieldStep::Add(_) => (2, 0, [0.0; 3]),
            FieldStep::Multiply(_) => (3, 0, [0.0; 3]),
            FieldStep::Mix(_) => (4, 0, [0.0; 3]),
            FieldStep::Gradient { low, high, .. } => {
                let steep = UNIT / (high - low) as f64;
                (5, 0, [low as f32, steep as f32, 0.0])
            }
            FieldStep::Noise { spacing, seed, .. } => {
                (6, seed, spacing.map(|s| (1.0 / s as f64) as f32))
            }
        }
    }

    /// What its value stays within, given that of the steps before it.
    fn range(&self, of: &[[f64; 2]]) -> [f64; 2] {
        let hull = |all: &[f64]| {
            let least = all.iter().copied().fold(f64::INFINITY, f64::min);
            [least, all.iter().copied().fold(f64::NEG_INFINITY, f64::max)]
        };
        match *self {
            FieldStep::Constant(value) => [value as f64; 2],
            // Farther than any part reaches.
            FieldStep::Axis(_) => [-1e9, 1e9],
            FieldStep::Add([a, b]) => [of[a][0] + of[b][0], of[a][1] + of[b][1]],
            FieldStep::Multiply([a, b]) => {
                let ([a, b], [c, d]) = (of[a], of[b]);
                hull(&[a * c, a * d, b * c, b * d].map(|v| v / UNIT))
            }
            FieldStep::Mix([a, b, _]) => hull(&[of[a], of[b]].concat()),
            FieldStep::Gradient { .. } | FieldStep::Noise { .. } => [0.0, UNIT],
        }
    }
}

impl Texture {
    /// What the height stays within, in nm.
    pub(crate) fn range(&self) -> [f32; 2] {
        let field = self.field.as_ref().map_or([0.0; 2], |f| f.range);
        let maps = self.maps.iter().filter(|m| m.channel == Channel::Height);
        maps.fold(field, |[low, high], m| {
            [low + m.picture.range[0], high + m.picture.range[1]]
        })
    }

    /// Whether it leaves some of the surface out, so it has to be drawn as a translucent one.
    pub fn thins(&self) -> bool {
        let field = self.field.as_ref().is_some_and(|f| f.results[5].is_some());
        field || self.maps.iter().any(|m| m.channel == Channel::Cover)
    }
}

impl Profile {
    /// What it adds to the height under it stays within these, its paint's own texture
    /// within `texture`.
    pub(crate) fn range(&self, texture: [f32; 2]) -> [f32; 2] {
        let lift = match self.mode {
            ProfileMode::Recessed => -self.thickness,
            _ => self.thickness,
        };
        [(texture[0] + lift).min(0.0), (texture[1] + lift).max(0.0)]
    }
}

/// A picture and the smaller ones made of it, each texel two words the shader unpacks. The
/// first row is the lowest.
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub(crate) size: [u32; 2],
    /// Every size, one after another: each half the last, a half texel counting as one.
    pub(crate) texels: Vec<[u32; 2]>,
    range: [f32; 2],
}

/// Two halves in a word, as WGSL's `unpack2x16float` reads them.
fn halves([a, b]: [f32; 2]) -> u32 {
    u32::from(half(a)) | u32::from(half(b)) << 16
}

/// The nearest half-precision number, the largest one for what is past it.
fn half(v: f32) -> u16 {
    let sign = if v < 0.0 { 0x8000 } else { 0 };
    let v = v.abs().min(65_504.0);
    if v < 6.103_515_6e-5 {
        return sign | (v * 16_777_216.0).round() as u16;
    }
    let bits = v.to_bits() + 0x1000;
    sign | ((bits >> 13) - (112 << 10)) as u16
}

/// A picture as its file has it: rows from the lowest, four parts a texel, 0 to 1.
struct Decoded {
    size: [u32; 2],
    texels: Vec<[f32; 4]>,
}

fn decoded(bytes: &[u8]) -> Result<Decoded, String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let info = reader.info();
    let size = [info.width, info.height];
    let count = size[0] as usize * size[1] as usize;
    if count + count / 2 > MOST_TEXELS {
        return Err(format!("{} × {} texels are too many", size[0], size[1]));
    }
    let room = reader.output_buffer_size().ok_or("it is too large")?;
    let mut data = vec![0; room];
    let frame = reader.next_frame(&mut data).map_err(|e| e.to_string())?;
    let parts = frame.color_type.samples();
    let wide = frame.bit_depth == png::BitDepth::Sixteen;
    let part = |i: usize| match wide {
        true => f32::from(u16::from_be_bytes([data[2 * i], data[2 * i + 1]])) / 65_535.0,
        false => f32::from(data[i]) / 255.0,
    };
    let texels = (0..size[1] as usize)
        .rev()
        .flat_map(|y| (0..size[0] as usize).map(move |x| parts * (y * size[0] as usize + x)));
    let texels = texels.map(|i| match parts {
        1 => [part(i), part(i), part(i), 1.0],
        2 => [part(i), part(i), part(i), part(i + 1)],
        3 => [part(i), part(i + 1), part(i + 2), 1.0],
        _ => [part(i), part(i + 1), part(i + 2), part(i + 3)],
    });
    Ok(Decoded {
        size,
        texels: texels.collect(),
    })
}

/// The size of the next smaller picture.
fn halved(size: [u32; 2]) -> [u32; 2] {
    size.map(|v| v.div_ceil(2))
}

/// `texels` of a picture of `size` and all the smaller ones, each texel the mean of the four
/// it covers.
fn pyramid<const N: usize>(
    size: [u32; 2],
    texels: Vec<[f32; N]>,
) -> Vec<([u32; 2], Vec<[f32; N]>)> {
    let mut all = vec![(size, texels)];
    while let Some((size, last)) = all.last().filter(|(size, _)| *size != [1, 1]) {
        let next = halved(*size);
        let at =
            |x: u32, y: u32| last[(y.min(size[1] - 1) * size[0] + x.min(size[0] - 1)) as usize];
        let mean = |x: u32, y: u32| {
            let four = [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)];
            std::array::from_fn(|k| four.iter().map(|t| t[k]).sum::<f32>() / 4.0)
        };
        let texels = (0..next[1]).flat_map(|y| (0..next[0]).map(move |x| (2 * x, 2 * y)));
        let texels = texels.map(|(x, y)| mean(x, y)).collect();
        all.push((next, texels));
    }
    all
}

impl Picture {
    /// The PNG `bytes` as colours or single values. `srgb` decodes its colours, before
    /// anything is averaged.
    pub fn values(bytes: &[u8], srgb: bool) -> Result<Picture, String> {
        let mut picture = decoded(bytes)?;
        if srgb {
            let linear = |v: f32| match v <= 0.040_45 {
                true => v / 12.92,
                false => ((v + 0.055) / 1.055).powf(2.4),
            };
            for [r, g, b, _] in &mut picture.texels {
                [*r, *g, *b] = [*r, *g, *b].map(linear);
            }
        }
        let unorm = |v: f32| (v.clamp(0.0, 1.0) * 65_535.0).round() as u32;
        let word = |a: f32, b: f32| unorm(a) | unorm(b) << 16;
        let texels = (pyramid(picture.size, picture.texels).iter())
            .flat_map(|(_, level)| level)
            .map(|[r, g, b, a]| [word(*r, *g), word(*b, *a)])
            .collect();
        Ok(Picture {
            size: picture.size,
            texels,
            range: [0.0; 2],
        })
    }

    /// The PNG `bytes` as heights from `low` to `high`, in nm. A texel holds its height, and
    /// how far the slopes that its size no longer shows spread, in nm a texel of the whole
    /// picture.
    pub fn heights(bytes: &[u8], low: i64, high: i64) -> Result<Picture, String> {
        let picture = decoded(bytes)?;
        let [width, height] = picture.size.map(|v| v as usize);
        let (low, high) = (low as f32, high as f32);
        let at = |x: usize, y: usize| {
            let v = picture.texels[y % height * width + x % width][0];
            low + (high - low) * v
        };
        let first = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        let first = first.map(|(x, y)| {
            let h = at(x, y);
            let slope = [at(x + 1, y) - h, at(x, y + 1) - h];
            [h, slope[0] * slope[0], slope[1] * slope[1]]
        });
        let levels = pyramid(picture.size, first.collect());
        let mut texels = Vec::new();
        for (k, ([w, h], level)) in levels.iter().enumerate() {
            let read = |x: u32, y: u32| level[(y % h * w + x % w) as usize];
            let far = 2.0 * (1u32 << k.min(31)) as f32;
            for (x, y) in (0..*h).flat_map(|y| (0..*w).map(move |x| (x, y))) {
                let [here, su, sv] = read(x, y);
                // What this size still shows of them is not lost.
                let shown = [
                    (read(x + 1, y)[0] - read(x + w - 1, y)[0]) / far,
                    (read(x, y + 1)[0] - read(x, y + h - 1)[0]) / far,
                ];
                let lost = |all: f32, shown: f32| (all - shown * shown).max(0.0).sqrt();
                let lost = match k {
                    0 => [0.0; 2],
                    _ => [lost(su, shown[0]), lost(sv, shown[1])],
                };
                texels.push([here.to_bits(), halves(lost)]);
            }
        }
        Ok(Picture {
            size: picture.size,
            texels,
            range: [low, high],
        })
    }

    /// The PNG `bytes` as a tangent-space normal map, its tilt `scale` times as steep. A
    /// texel holds its slopes, and how far those it averages spread. Fails for a texel
    /// without a direction, or that faces into the surface.
    pub fn normals(bytes: &[u8], scale: f32) -> Result<Picture, String> {
        let picture = decoded(bytes)?;
        let slopes = (picture.texels.iter())
            .map(|t| {
                let [x, y, z] = [t[0], t[1], t[2]].map(|v| 2.0 * v - 1.0);
                if z <= 0.0 {
                    return Err("one of its normals doesn't point out of the surface");
                }
                let s = [-scale * x / z, -scale * y / z];
                Ok([s[0], s[1], s[0] * s[0], s[1] * s[1]])
            })
            .collect::<Result<Vec<_>, _>>()?;
        let texels = (pyramid(picture.size, slopes).iter())
            .flat_map(|(_, level)| level)
            .map(|[u, v, uu, vv]| {
                let lost = [uu - u * u, vv - v * v].map(|v| v.max(0.0).sqrt());
                [halves([*u, *v]), halves(lost)]
            })
            .collect();
        Ok(Picture {
            size: picture.size,
            texels,
            range: [0.0; 2],
        })
    }
}
