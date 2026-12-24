//! Text printed on a part, laid out
//! without a GPU: one line of a [`LetterFont`]'s letters at a physical size, and where it
//! lies on a mesh ([`Print`]).
//!
//! The 3D pass draws a print inside the surface it lies on, so it adds no triangles, is no
//! part of the mesh, and takes the same light, shadows and antialiasing. A run is drawn in
//! one of two [`Treatment`]s, picked once for all of it: small letters straight from their
//! outlines, larger ones close up from cells of distances to the outline, unless those
//! would lose something of a letter.
//!
//! Everything here is in capital heights: 1 is the height of a capital letter, the
//! baseline is at 0 and y runs up.

mod cell;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use reda_model::geom::Nm;
use reda_text::{FontError, OutlineFont, outline_glyph};

use crate::texture::Profile;

pub(crate) use cell::{CELL_PAD, CELL_SPREAD, CELL_TEXELS, Cell};

/// Letters up to this high (nm) are always drawn from their outlines.
pub const OUTLINES_UP_TO: i64 = 400_000;

/// What glyph outlines are worked out at: a capital height in steps this fine.
const STEPS: i64 = 1_000_000;

/// A font as device print uses it: one glyph a character, each worked out once.
pub struct LetterFont {
    font: OutlineFont,
    glyphs: Mutex<HashMap<char, Option<Arc<Glyph>>>>,
    /// The letters drawn narrower or wider, by how much (the bits of a factor).
    stretched: Mutex<HashMap<(char, u32), Arc<Glyph>>>,
}

impl std::fmt::Debug for LetterFont {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.font.fmt(f)
    }
}

/// How the letters of a line are set, in capital heights.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Setting {
    /// What is added between letters. A fixed `pitch` says it all, and adds none.
    pub spacing: f64,
    /// How wide the letters are: all are drawn narrower or wider by one factor, so that
    /// the ink of a `0` is this wide. A letter that would still be wider, such as `M`, is
    /// drawn this wide itself.
    pub width: Option<f64>,
    /// How far each letter's place is from the next one's. A letter's ink is in the
    /// middle of its place, and a blank takes a place too.
    pub pitch: Option<f64>,
}

/// One letter's shape.
#[derive(Debug, PartialEq)]
pub struct Glyph {
    /// How far it moves the pen.
    advance: f32,
    /// The box round its ink, (left, bottom, right, top); `None` for a blank.
    bounds: Option<[f32; 4]>,
    /// Its outline, closed, the ink on the left.
    rings: Vec<Vec<[f32; 2]>>,
    /// Its distance cell; `None` for a blank, or when a cell would lose some of it.
    cell: Option<Cell>,
}

/// How a run of letters is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Treatment {
    /// From the filled outlines, at every distance.
    Outlines,
    /// From distance cells up close, and from the outlines where a pixel covers too much of
    /// a letter for them.
    Atlas,
}

/// A character the font has no letter for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MissingLetter(pub char);

/// One line of text at a physical size.
#[derive(Clone, Debug)]
pub struct Lettering {
    text: String,
    /// The capital height in nm.
    height: i64,
    treatment: Treatment,
    /// Each letter with ink, and where its origin is.
    glyphs: Vec<(Arc<Glyph>, f32)>,
    /// The box round the ink; `None` for a line without any.
    bounds: Option<[f32; 4]>,
}

/// Ink on a mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct Print {
    pub art: Art,
    /// Takes a point of the mesh (mm, and 1) to the art. For a line of text or a mark on a
    /// flat face: along the baseline and up from it, in capital heights, then out of the
    /// face, in mm. For a band, and for a line round a cylinder: two ways across the axis,
    /// and along it, in mm.
    pub rows: [[f32; 4]; 3],
    /// How much of the surface it hides, 0 to 1.
    pub opacity: f32,
    /// How it stands out of the surface; `None` for ink without any thickness.
    pub profile: Option<Profile>,
}

/// The shape of some ink.
#[derive(Clone, Debug)]
pub enum Art {
    /// On a flat face.
    Line(Arc<Lettering>),
    /// On the wall of a cylinder.
    Round(Arc<Lettering>, Round),
    Band(Band),
}

/// Where a line lies on the wall of a cylinder. The middle of its ink is where the first of
/// the print's rows points, so the cut in the way round is as far from the ink as it can be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Round {
    /// The cylinder's radius, in mm.
    pub radius: f32,
    /// Takes how far a point is round the wall from the ink's middle, how far along the axis
    /// (both in mm), and 1, to the line: along the baseline and up from it, in capital heights.
    pub rows: [[f32; 3]; 2],
}

/// Ink round a turned body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    /// Where it starts and ends along the axis, in mm.
    pub from: f32,
    pub to: f32,
    /// Where it starts round the axis and how far it goes, in radians counter-clockwise;
    /// `None` for all the way round.
    pub arc: Option<[f32; 2]>,
}

impl Print {
    /// The line of text or the mark; `None` for a band.
    pub fn lettering(&self) -> Option<&Arc<Lettering>> {
        match &self.art {
            Art::Line(line) | Art::Round(line, _) => Some(line),
            Art::Band(_) => None,
        }
    }

    /// The way out of the surface in the middle of a line, and the way it reads there, in the
    /// mesh's own axes; `None` for a band.
    pub fn facing(&self) -> Option<[[f32; 3]; 2]> {
        let [x, y, z] = self.rows.map(|[x, y, z, _]| [x, y, z]);
        match &self.art {
            Art::Line(_) => Some([z, x]),
            Art::Round(_, round) => {
                let [a, b, _] = round.rows[0];
                Some([x, [0, 1, 2].map(|i| a * y[i] + b * z[i])])
            }
            Art::Band(_) => None,
        }
    }
}

impl Print {
    /// Points round the ink of a line or a mark, in the mesh's own coordinates (mm); none for
    /// a band or a blank.
    pub fn reach(&self) -> Vec<[f32; 3]> {
        /// How many points are taken along the baseline, for a line that goes round.
        const ALONG: usize = 9;
        let Some([left, low, right, high]) = self.lettering().and_then(|l| l.bounds()) else {
            return Vec::new();
        };
        let place = |[x, y]: [f32; 2]| -> [f32; 3] {
            let at = match &self.art {
                Art::Round(_, Round { radius, rows }) => {
                    let ([a, b, c], [d, e, f]) = (rows[0], rows[1]);
                    let (x, y, det) = (x - c, y - f, a * e - b * d);
                    let (round, along) = ((x * e - y * b) / det, (y * a - x * d) / det);
                    let (sin, cos) = (round / radius).sin_cos();
                    [radius * cos, radius * sin, along]
                }
                _ => [x, y, 0.0],
            };
            // The rows stand at right angles, each with its own scale.
            let mut out = [0.0; 3];
            for (row, v) in self.rows.iter().zip(at) {
                let scale = row[0] * row[0] + row[1] * row[1] + row[2] * row[2];
                for i in 0..3 {
                    out[i] += row[i] * (v - row[3]) / scale;
                }
            }
            out
        };
        (0..ALONG)
            .map(|i| left + (right - left) * i as f32 / (ALONG - 1) as f32)
            .flat_map(|x| [place([x, low]), place([x, high])])
            .collect()
    }
}

impl LetterFont {
    pub fn new(font: OutlineFont) -> LetterFont {
        LetterFont {
            font,
            glyphs: Mutex::default(),
            stretched: Mutex::default(),
        }
    }

    /// The font in the TTF or OTF file `bytes`.
    pub fn from_bytes(bytes: &[u8]) -> Result<LetterFont, FontError> {
        OutlineFont::from_bytes(bytes).map(LetterFont::new)
    }

    /// Its units to the em, and the height of its capitals in them when the font says.
    pub fn measures(&self) -> (u16, Option<u16>) {
        let capital = self.font.says_cap_height();
        (
            self.font.units_per_em(),
            capital.then(|| self.font.cap_height()),
        )
    }

    /// The font with capitals `height` units high, for one that doesn't say.
    pub fn with_capital(self, height: u16) -> LetterFont {
        LetterFont::new(self.font.with_cap_height(height))
    }

    /// Inter Medium, which device print is set in where a Library names no other font.
    pub fn inter_medium() -> &'static Arc<LetterFont> {
        static FONT: OnceLock<Arc<LetterFont>> = OnceLock::new();
        FONT.get_or_init(|| Arc::new(LetterFont::new(OutlineFont::inter_medium())))
    }

    fn glyph(&self, c: char) -> Option<Arc<Glyph>> {
        let mut glyphs = self.glyphs.lock().unwrap_or_else(PoisonError::into_inner);
        let made = glyphs.entry(c).or_insert_with(|| {
            let (id, advance) = self.font.letter(c)?;
            let advance = advance / f32::from(self.font.cap_height());
            Some(Arc::new(Glyph::new(advance, self.rings(id))))
        });
        made.clone()
    }

    /// The letter `c` drawn `by` times as wide.
    fn stretched(&self, c: char, by: f32) -> Option<Arc<Glyph>> {
        let plain = self.glyph(c)?;
        if by == 1.0 {
            return Some(plain);
        }
        let mut stretched = (self.stretched.lock()).unwrap_or_else(PoisonError::into_inner);
        let made = stretched.entry((c, by.to_bits())).or_insert_with(|| {
            let ring = |r: &Vec<[f32; 2]>| r.iter().map(|[x, y]| [x * by, *y]).collect();
            let rings = plain.rings.iter().map(ring).collect();
            Arc::new(Glyph::new(plain.advance * by, rings))
        });
        Some(made.clone())
    }

    /// The outline of glyph `id`, pieces that overlap made one: round the outside
    /// counter-clockwise, round a hole clockwise.
    fn rings(&self, id: u32) -> Vec<Vec<[f32; 2]>> {
        let drawn = outline_glyph(&self.font, id, Nm(STEPS));
        let mut rings = Vec::new();
        for region in &drawn.regions {
            for (i, ring) in region.rings().enumerate() {
                let mut points: Vec<[f64; 2]> = (ring.iter())
                    .map(|p| [p.x.0, p.y.0].map(|v| v as f64 / STEPS as f64))
                    .collect();
                let turn: f64 = (0..points.len())
                    .map(|k| (points[k], points[(k + 1) % points.len()]))
                    .map(|([ax, ay], [bx, by])| ax * by - bx * ay)
                    .sum();
                if (turn > 0.0) != (i == 0) {
                    points.reverse();
                }
                rings.push(points.iter().map(|p| p.map(|v| v as f32)).collect());
            }
        }
        rings
    }
}

/// The smallest box round both.
fn around(a: Option<[f32; 4]>, b: [f32; 4]) -> Option<[f32; 4]> {
    let a = a.unwrap_or(b);
    Some([
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ])
}

impl Glyph {
    fn new(advance: f32, rings: Vec<Vec<[f32; 2]>>) -> Glyph {
        let bounds = (rings.iter().flatten()).fold(None, |b, &[x, y]| around(b, [x, y, x, y]));
        let mut glyph = Glyph {
            advance,
            bounds,
            rings,
            cell: None,
        };
        let edges: Vec<[f32; 4]> = glyph.edges().collect();
        glyph.cell = bounds.and_then(|b| Cell::faithful(&edges, b));
        glyph
    }

    /// Its outline's edges, x0, y0, x1, y1.
    pub(crate) fn edges(&self) -> impl Iterator<Item = [f32; 4]> {
        self.rings.iter().flat_map(|ring| {
            (0..ring.len()).map(|k| {
                let ([ax, ay], [bx, by]) = (ring[k], ring[(k + 1) % ring.len()]);
                [ax, ay, bx, by]
            })
        })
    }

    /// How wide its ink is; `None` for a blank.
    fn wide(&self) -> Option<f32> {
        self.bounds.map(|[left, _, right, _]| right - left)
    }

    pub(crate) fn bounds(&self) -> [f32; 4] {
        self.bounds.unwrap_or_default()
    }

    pub(crate) fn cell(&self) -> Option<&Cell> {
        self.cell.as_ref()
    }
}

impl Lettering {
    /// `text` in `font`, its capitals `height` nm high and each letter moved on by
    /// `spacing` capital heights more. Each character is drawn as it is: none are joined,
    /// kerned or swapped. Fails for the first character the font lacks, a line break
    /// included.
    pub fn new(
        font: &LetterFont,
        text: &str,
        height: i64,
        spacing: f64,
    ) -> Result<Lettering, MissingLetter> {
        let setting = Setting {
            spacing,
            ..Setting::default()
        };
        Lettering::set(font, text, height, &setting)
    }

    /// The same, the letters as wide and as far apart as `setting` says.
    pub fn set(
        font: &LetterFont,
        text: &str,
        height: i64,
        setting: &Setting,
    ) -> Result<Lettering, MissingLetter> {
        // The width a letter may have, and what brings a `0` to it.
        let width = match setting.width {
            None => None,
            Some(width) => {
                let zero = font.glyph('0').and_then(|g| g.wide());
                let zero = zero.filter(|w| *w > 0.0).ok_or(MissingLetter('0'))?;
                Some((width as f32, width as f32 / zero))
            }
        };
        let mut pen = 0.0;
        let mut glyphs = Vec::new();
        let mut bounds = None;
        for c in text.chars() {
            let mut glyph = font.glyph(c).ok_or(MissingLetter(c))?;
            if let Some((width, by)) = width {
                let by = glyph.wide().map_or(by, |wide| by.min(width / wide));
                glyph = font.stretched(c, by).ok_or(MissingLetter(c))?;
            }
            let x = match (setting.pitch, glyph.bounds) {
                (Some(pitch), Some([left, _, right, _])) => {
                    (pen + (pitch - f64::from(left + right)) / 2.0) as f32
                }
                _ => pen as f32,
            };
            pen += match setting.pitch {
                Some(pitch) => pitch,
                None => f64::from(glyph.advance) + setting.spacing,
            };
            if let Some([left, bottom, right, top]) = glyph.bounds {
                bounds = around(bounds, [left + x, bottom, right + x, top]);
                glyphs.push((glyph, x));
            }
        }
        let faithful = glyphs.iter().all(|(g, _)| g.cell.is_some());
        Ok(Lettering {
            text: text.to_owned(),
            height,
            treatment: match height > OUTLINES_UP_TO && faithful {
                true => Treatment::Atlas,
                false => Treatment::Outlines,
            },
            glyphs,
            bounds,
        })
    }

    /// Flat art drawn as print is: closed `rings`, the ink on their left, in millimetres
    /// and so with a height of 1 mm.
    pub fn art(rings: Vec<Vec<[f32; 2]>>) -> Lettering {
        // Drawn from its outline at every distance, so it needs no cell.
        let bounds = (rings.iter().flatten()).fold(None, |b, &[x, y]| around(b, [x, y, x, y]));
        let glyph = Glyph {
            advance: 0.0,
            bounds,
            rings,
            cell: None,
        };
        Lettering {
            text: String::new(),
            height: 1_000_000,
            treatment: Treatment::Outlines,
            glyphs: vec![(Arc::new(glyph), 0.0)],
            bounds,
        }
    }

    /// Whether the ink of one letter reaches into the next one's.
    pub fn touches(&self) -> bool {
        let ends = |(g, x): &(Arc<Glyph>, f32)| {
            let [left, _, right, _] = g.bounds();
            (left + x, right + x)
        };
        (self.glyphs.windows(2)).any(|pair| ends(&pair[0]).1 > ends(&pair[1]).0)
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The capital height in nm.
    pub fn height(&self) -> i64 {
        self.height
    }

    pub fn treatment(&self) -> Treatment {
        self.treatment
    }

    /// The box round the ink, (left, bottom, right, top); `None` when there is none.
    pub fn bounds(&self) -> Option<[f32; 4]> {
        self.bounds
    }

    /// Each letter with ink, and where its origin is along the baseline.
    pub fn glyphs(&self) -> &[(Arc<Glyph>, f32)] {
        &self.glyphs
    }

    /// The outline of all of it: closed rings, the ink on their left.
    pub fn rings(&self) -> impl Iterator<Item = Vec<[f32; 2]>> {
        (self.glyphs.iter()).flat_map(|(g, x)| {
            g.rings
                .iter()
                .map(move |r| r.iter().map(|p| [p[0] + x, p[1]]).collect())
        })
    }
}

impl PartialEq for Lettering {
    fn eq(&self, other: &Lettering) -> bool {
        (&self.text, self.height) == (&other.text, other.height)
            && self.glyphs.len() == other.glyphs.len()
            && self
                .glyphs
                .iter()
                .zip(&other.glyphs)
                .all(|((a, x), (b, y))| x == y && (Arc::ptr_eq(a, b) || a == b))
    }
}

impl PartialEq for Art {
    fn eq(&self, other: &Art) -> bool {
        // Every kind has its own arm, so a new one can't be left out and never equal itself.
        match (self, other) {
            (Art::Line(a), Art::Line(b)) => Arc::ptr_eq(a, b) || a == b,
            (Art::Round(a, on), Art::Round(b, other)) => {
                on == other && (Arc::ptr_eq(a, b) || a == b)
            }
            (Art::Band(a), Art::Band(b)) => a == b,
            (Art::Line(_) | Art::Round(..) | Art::Band(_), _) => false,
        }
    }
}
