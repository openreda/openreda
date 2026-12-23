//! The glyph atlas: view labels' glyphs as signed-distance cells in one texture, so the
//! canvas draws each glyph of a label as one quad instead of its hundreds of triangles.
//!
//! A cell holds a glyph's signed distance to its outline, sampled at [`TEXELS_PER_EM`]
//! texels per em and coded in a byte: 0.5 on the outline, more inside. The shader turns
//! the sampled distance into on-screen pixels and anti-aliases the edge as it does the
//! other signed-distance shapes. Glyphs that do not fit the texture are drawn as triangles.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use crate::text::noto_sans;

/// Atlas texels per em of the font.
pub(crate) const TEXELS_PER_EM: f32 = 64.0;
/// How far from the outline, in texels, a cell's distance is coded on each side. A label
/// shows from 4 px high (`MIN_LABEL_PX` in the shader), about 0.09 px a texel, and the
/// anti-aliased edge needs the distance to half a pixel each side: 8 texels reach 0.7 px.
pub(crate) const SPREAD: f32 = 8.0;
/// Texels of room round a glyph's outline in its cell.
const PAD: f32 = SPREAD + 1.0;
/// The widest and tallest the atlas grows, in texels.
const MAX_SIZE: u32 = 2048;

/// One glyph's signed-distance cell.
pub(crate) struct GlyphSdf {
    pub width: u32,
    pub height: u32,
    /// The font-unit point at the cell's lower-left corner.
    pub origin: (f32, f32),
    /// Texel rows, top first.
    pub texels: Vec<u8>,
}

/// Where a glyph sits in the atlas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Cell {
    /// The cell's top-left texel.
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// The font-unit point at the cell's lower-left corner.
    pub origin: (f32, f32),
}

/// The atlas a Scene's view labels need: its cells and its texels.
#[derive(Default)]
pub(crate) struct Atlas {
    pub width: u32,
    pub height: u32,
    pub cells: HashMap<u32, Cell>,
    /// Rows of `width` texels, top first.
    pub texels: Vec<u8>,
}

impl Atlas {
    /// Packs the cells of `glyphs` in rows into a texture at most `max_size` texels
    /// square (and never over [`MAX_SIZE`]). Blank glyphs get no cell; glyphs past the
    /// texture's room get none either, and are drawn as triangles.
    pub fn build(glyphs: &BTreeSet<u32>, max_size: u32) -> Atlas {
        let size = max_size.min(MAX_SIZE);
        let mut sdfs: Vec<(u32, Arc<GlyphSdf>)> = glyphs
            .iter()
            .filter_map(|&id| glyph_sdf(id).map(|s| (id, s)))
            .collect();
        if sdfs.is_empty() {
            return Atlas::default();
        }
        // Tallest first packs rows tightly.
        sdfs.sort_by_key(|(id, s)| (std::cmp::Reverse(s.height), *id));
        let mut cells = HashMap::new();
        let (mut x, mut y, mut row, mut width) = (0u32, 0u32, 0u32, 0u32);
        for (id, sdf) in &sdfs {
            if sdf.width > size {
                continue;
            }
            if x + sdf.width > size {
                (x, y, row) = (0, y + row, 0);
            }
            if y + sdf.height > size {
                continue;
            }
            cells.insert(
                *id,
                Cell {
                    x,
                    y,
                    width: sdf.width,
                    height: sdf.height,
                    origin: sdf.origin,
                },
            );
            x += sdf.width;
            width = width.max(x);
            row = row.max(sdf.height);
        }
        let height = cells.values().map(|c| c.y + c.height).max().unwrap_or(0);
        let mut texels = vec![0u8; (width * height) as usize];
        for (id, sdf) in &sdfs {
            let Some(cell) = cells.get(id) else { continue };
            for r in 0..sdf.height {
                let from = (r * sdf.width) as usize;
                let to = ((cell.y + r) * width + cell.x) as usize;
                texels[to..to + sdf.width as usize]
                    .copy_from_slice(&sdf.texels[from..from + sdf.width as usize]);
            }
        }
        Atlas {
            width,
            height,
            cells,
            texels,
        }
    }
}

/// Glyph `id` of the bundled Noto Sans as a signed-distance cell, from a cache; `None`
/// for a blank glyph.
pub(crate) fn glyph_sdf(id: u32) -> Option<Arc<GlyphSdf>> {
    static CACHE: OnceLock<Mutex<HashMap<u32, Option<Arc<GlyphSdf>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().unwrap().get(&id) {
        return hit.clone();
    }
    let made = make_sdf(
        &noto_sans().contours(id),
        f32::from(noto_sans().units_per_em()),
    );
    cache.lock().unwrap().insert(id, made.clone());
    made
}

/// The signed-distance cell of `contours` (font units, non-zero winding).
fn make_sdf(contours: &[Vec<(f32, f32)>], units_per_em: f32) -> Option<Arc<GlyphSdf>> {
    let points = contours.iter().flatten();
    let (mut lo, mut hi) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
    for &(x, y) in points {
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    if lo.0 > hi.0 {
        return None;
    }
    let unit = units_per_em / TEXELS_PER_EM;
    let origin = (lo.0 - PAD * unit, lo.1 - PAD * unit);
    let width = ((hi.0 - lo.0) / unit + 2.0 * PAD).ceil() as u32;
    let height = ((hi.1 - lo.1) / unit + 2.0 * PAD).ceil() as u32;
    let edges: Vec<((f32, f32), (f32, f32))> = contours
        .iter()
        .flat_map(|c| (0..c.len()).map(move |i| (c[i], c[(i + 1) % c.len()])))
        .collect();
    let reach = SPREAD * unit;
    let mut texels = Vec::with_capacity((width * height) as usize);
    for r in 0..height {
        let y = origin.1 + (height - r) as f32 * unit - 0.5 * unit;
        for c in 0..width {
            let x = origin.0 + (c as f32 + 0.5) * unit;
            let mut nearest = reach * reach;
            let mut winding = 0i32;
            for &((ax, ay), (bx, by)) in &edges {
                // Non-zero winding: count edges crossing the ray to the right.
                if (ay <= y) != (by <= y) {
                    let t = (y - ay) / (by - ay);
                    if ax + t * (bx - ax) > x {
                        winding += if by > ay { 1 } else { -1 };
                    }
                }
                // Skip edges whose box is out of reach before measuring.
                if x < ax.min(bx) - reach
                    || x > ax.max(bx) + reach
                    || y < ay.min(by) - reach
                    || y > ay.max(by) + reach
                {
                    continue;
                }
                nearest = nearest.min(segment_distance2((x, y), (ax, ay), (bx, by)));
            }
            let distance = nearest.sqrt() / unit;
            let signed = if winding != 0 { distance } else { -distance };
            let coded = (0.5 + signed / (2.0 * SPREAD)).clamp(0.0, 1.0);
            texels.push((coded * 255.0).round() as u8);
        }
    }
    Some(Arc::new(GlyphSdf {
        width,
        height,
        origin,
        texels,
    }))
}

fn segment_distance2(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (pax, pay) = (p.0 - a.0, p.1 - a.1);
    let (bax, bay) = (b.0 - a.0, b.1 - a.1);
    let len2 = bax * bax + bay * bay;
    let h = if len2 > 0.0 {
        ((pax * bax + pay * bay) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (dx, dy) = (pax - bax * h, pay - bay * h);
    dx * dx + dy * dy
}
