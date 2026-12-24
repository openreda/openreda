//! What lies on the meshes as the shader reads it: the ink ([`Print`], `gpu/print.wgsl`), a
//! letter held once however many prints have it, and the textures of the materials
//! ([`super::textures`]).

use std::collections::HashMap;
use std::sync::Arc;

use crate::lettering::{Art, CELL_PAD, CELL_SPREAD, CELL_TEXELS, Glyph, Lettering, Treatment};
use crate::memory::MemoryLimits;
use crate::texture::{ProfileMode, Texture};

use super::super::context::GpuContext;
use super::super::failure::{GpuFailure, Resource};
use super::MeshInstance;
use super::records::{Record, Records};
use super::textures::Textures;

/// How many records a print takes: its three rows, the box round its ink, where its letters
/// are and how they are drawn, and its opacity and profile. One round a cylinder takes two
/// more: from the wall to the line, and the radius.
const PRINT: usize = 6;
const LAST: u32 = 1;
const ATLAS: u32 = 2;
const BAND: u32 = 4;
const ROUND: u32 = 8;
/// The profile of ink that lies flat.
const FLAT: u32 = 3;

/// Every print of a scene.
pub(super) struct Prints {
    records: Records,
    /// Per copy, the record its prints start at, and the one that lists its materials'
    /// textures; 0 for one without.
    pub first: Vec<[u32; 2]>,
    /// Whether anything on them has a texture or stands out.
    pub relief: bool,
}

/// The records while they are put together.
struct Writer {
    records: Vec<Record>,
    glyphs: HashMap<*const Glyph, u32>,
    lines: HashMap<*const Lettering, u32>,
    textures: Textures,
    relief: bool,
}

pub(super) fn reals(v: [f32; 4]) -> Record {
    v.map(f32::to_bits)
}

impl Writer {
    fn next(&self) -> u32 {
        self.records.len() as u32
    }

    /// Where `glyph`'s records start: its box; its edges' and its cell's places; the edges;
    /// the cell, sixteen texels a record.
    fn glyph(&mut self, glyph: &Arc<Glyph>) -> u32 {
        if let Some(at) = self.glyphs.get(&Arc::as_ptr(glyph)) {
            return *at;
        }
        let at = self.next();
        let edges = at + 2;
        let count = glyph.edges().count() as u32;
        let (cell, size) =
            (glyph.cell()).map_or((0, 0), |c| (edges + count, c.width | c.height << 16));
        self.records.push(reals(glyph.bounds()));
        self.records.push([edges, count, cell, size]);
        self.records.extend(glyph.edges().map(reals));
        for texels in glyph.cell().iter().flat_map(|c| c.texels.chunks(16)) {
            let mut bytes = [0; 16];
            bytes[..texels.len()].copy_from_slice(texels);
            let word = |i: usize| u32::from_le_bytes([0, 1, 2, 3].map(|k| bytes[4 * i + k]));
            self.records.push([0, 1, 2, 3].map(word));
        }
        self.glyphs.insert(Arc::as_ptr(glyph), at);
        at
    }

    /// Where the letters of `line` are listed: each one's origin and its records.
    fn line(&mut self, line: &Arc<Lettering>) -> u32 {
        if let Some(at) = self.lines.get(&Arc::as_ptr(line)) {
            return *at;
        }
        let placed: Vec<Record> = (line.glyphs().iter())
            .map(|(glyph, x)| [x.to_bits(), self.glyph(glyph), 0, 0])
            .collect();
        let at = self.next();
        self.records.extend(placed);
        self.lines.insert(Arc::as_ptr(line), at);
        at
    }

    /// Where the prints of a copy start, their inks the last of its materials and
    /// `textures`: first what the height they add stays within.
    fn prints(&mut self, copy: &MeshInstance) -> u32 {
        let regions = copy.materials.len() - copy.prints.len();
        let mut range = [0.0; 2];
        let mut inked = Vec::new();
        for (i, print) in copy.prints.iter().enumerate() {
            let (bounds, line, flags) = match &print.art {
                Art::Line(line) | Art::Round(line, _) => {
                    let Some(bounds) = line.bounds() else {
                        continue;
                    };
                    let flags = match line.treatment() {
                        Treatment::Atlas => ATLAS,
                        Treatment::Outlines => 0,
                    };
                    let flags = match print.art {
                        Art::Round(..) => flags | ROUND,
                        _ => flags,
                    };
                    let count = line.glyphs().len() as u32;
                    (bounds, [self.line(line), count], flags)
                }
                Art::Band(band) => {
                    let [start, sweep] = band.arc.unwrap_or([0.0, f32::MAX]);
                    ([band.from, band.to, start, sweep], [0; 2], BAND)
                }
            };
            let texture = copy.textures.get(regions + i).and_then(Option::as_ref);
            let texture = texture.map_or([0.0; 2], |t| t.range());
            let [low, high] = match &print.profile {
                Some(profile) => profile.range(texture),
                None => [texture[0].min(0.0), texture[1].max(0.0)],
            };
            range = [range[0] + low, range[1] + high];
            self.relief |= print.profile.is_some();
            inked.push((regions + i, print, bounds, line, flags));
        }
        let Some(last) = inked.len().checked_sub(1) else {
            return 0;
        };
        let at = self.next();
        self.records.push(reals([range[0], range[1], 0.0, 0.0]));
        for (i, (ink, print, bounds, [line, count], flags)) in inked.into_iter().enumerate() {
            let flags = if i == last { flags | LAST } else { flags };
            let start = self.records.len();
            self.records.extend(print.rows.map(reals));
            self.records.push(reals(bounds));
            self.records.push([line, count, ink as u32, flags]);
            let opacity = print.opacity.clamp(0.0, 1.0).to_bits();
            self.records.push(match &print.profile {
                None => [opacity, FLAT, 0, 0],
                Some(p) => {
                    let mode = match p.mode {
                        ProfileMode::Conformal => 0,
                        ProfileMode::Levelling => 1,
                        ProfileMode::Recessed => 2,
                    };
                    let smoothing = (p.smoothing.clamp(0.0, 1.0) * 100.0).round() as u32;
                    let mode = mode | smoothing << 8;
                    [opacity, mode, p.thickness.to_bits(), p.edge.to_bits()]
                }
            });
            debug_assert_eq!(self.records.len(), start + PRINT);
            if let Art::Round(_, round) = &print.art {
                let [[a, b, c], [d, e, f]] = round.rows;
                self.records.push(reals([a, b, c, round.radius]));
                self.records.push(reals([d, e, f, 0.0]));
            }
        }
        at
    }

    /// Where the textures of a copy's materials are listed, four to a record.
    fn textures(&mut self, textures: &[Option<Texture>]) -> u32 {
        if textures.iter().all(Option::is_none) {
            return 0;
        }
        self.relief = true;
        let places: Vec<u32> = (textures.iter())
            .map(|t| (t.as_ref()).map_or(0, |t| self.textures.write(t, &mut self.records)))
            .collect();
        let at = self.next();
        let four = places.chunks(4).map(|four| {
            let mut record = [0; 4];
            record[..four.len()].copy_from_slice(four);
            record
        });
        self.records.extend(four);
        at
    }
}

impl Prints {
    pub fn new(
        context: &GpuContext,
        limits: &MemoryLimits,
        instances: &[MeshInstance],
    ) -> Result<Prints, GpuFailure> {
        let (records, first, relief) = Prints::records(instances);
        let why = "there are too much print and texture on the parts";
        Ok(Prints {
            records: Records::new(context, limits, Resource::Geometry, records, why)?,
            first,
            relief,
        })
    }

    fn records(instances: &[MeshInstance]) -> (Vec<Record>, Vec<[u32; 2]>, bool) {
        let mut out = Writer {
            // No print starts at the first record, which says how the others are read.
            records: vec![reals([CELL_TEXELS, CELL_SPREAD, CELL_PAD as f32, 0.0])],
            glyphs: HashMap::new(),
            lines: HashMap::new(),
            textures: Textures::default(),
            relief: false,
        };
        let first = (instances.iter())
            .map(|i| [out.prints(i), out.textures(i.textures)])
            .collect();
        (out.records, first, out.relief)
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.records.view
    }
}
