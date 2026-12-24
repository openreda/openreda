//! Print on a native Model:
//! the Model's own `mark` rows, and a Part's texts, each in the `layout` its role names.
//! Both lie on a flat face of the region they are anchored to, or go round the cylindrical
//! [`wall`](super::wall) their row names. They add nothing to the mesh, so Parts that print
//! different values share the shape.
//!
//! [`lay`] places one text for everyone who asks: the 3D view draws what it gives, and a
//! Library's checks ask it whether every Part's texts fit. Neither has rules of its own.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use i_triangle::i_overlay::i_float::int::point::IntPoint;
use i_triangle::i_overlay::i_shape::int::area::Area as _;
use reda_model::Uuid;
use reda_package::geometry::Corner;
use reda_package::records::{Material, Profile, Region, Scope, Variant};
use reda_package::{Package, solid};
use reda_render::{
    Art, LetterFont, Lettering, MissingLetter, Print, Rgba, Setting, SurfaceMaterial, Texture,
};

use crate::flat;
use crate::scene::Mesh;

use super::wall::{self, RoundWall};
use super::{NativeModel, Undrawn, bands, finish, texture};

/// The ink of a text that names none: the off-white of laser marks and common ink.
const INK: SurfaceMaterial = SurfaceMaterial::matte(Rgba([0xde, 0xdb, 0xd1, 0xff]));

/// How much of a text may lie off its face, in nm²: what rounding makes of its outline.
const OFF_FACE: f64 = 1e8;

/// How far ink may reach over the edge of its face, in nm. An arc of the ink along an arc
/// of the face is drawn with other chords, each up to [`super::DEVIATION`] off.
const OFF_EDGE: f64 = 2.5e3;

/// One text a Part prints, its rules already resolved.
#[derive(Clone, Debug)]
pub struct PrintText {
    /// The `role` of the layout it goes in.
    pub role: String,
    /// One line. An empty one is a Part confirmed to print nothing there.
    pub text: String,
    /// What it is set in: the font its rule names.
    pub font: Arc<LetterFont>,
    /// The finish of its ink; `None` for off-white.
    pub ink: Option<Material>,
    /// What is added between letters, in thousandths of the letter height.
    pub spacing: i64,
    /// How it stands out of its face, instead of as its ink says.
    pub profile: Option<Profile>,
}

/// A manufacturer's logo a Part shows: flat ink like a `mark`, which the Model knows nothing
/// of.
#[derive(Clone, Debug, PartialEq)]
pub struct PrintLogo {
    pub id: Uuid,
    /// What it is called when it can't be shown.
    pub name: String,
    /// The region it lies on.
    pub region: Uuid,
    /// Shapes of ink in nm, each an outline and the holes in it, whichever way they run.
    pub shapes: Vec<Vec<Vec<Corner>>>,
    /// Where its origin is in the region's chart, in nm.
    pub at: [i64; 2],
    /// Its size, in thousandths of what `shapes` says.
    pub scale: i64,
    /// How far it is turned, in thousandths of a degree.
    pub angle: i64,
    /// The undermost is the lowest, counted with the marks and layouts.
    pub layer: i64,
    /// The finish of its ink; `None` for off-white.
    pub ink: Option<Material>,
}

/// A text or a mark on one part of a Model.
#[derive(Clone, Debug, PartialEq)]
pub struct PartPrint {
    /// The `layout` a text is in, or the `mark`.
    pub row: Uuid,
    /// The undermost is the lowest.
    layer: i64,
    /// Whether it is the Model's own, and so there whatever a Part prints.
    pub(super) mark: bool,
    pub print: Print,
    /// The ink, its opacity left to the print.
    pub ink: SurfaceMaterial,
    /// What varies the ink from place to place.
    pub texture: Option<Texture>,
}

impl PartPrint {
    /// `print` in off-white, until it is [finished](Self::finish).
    pub(super) fn new(row: Uuid, layer: i64, mark: bool, print: Print) -> PartPrint {
        PartPrint {
            row,
            layer,
            mark,
            print,
            ink: INK,
            texture: None,
        }
    }

    /// Prints it in `ink`, off-white for `None`, standing out as `profile` says or else as
    /// the ink does. Gives what of the ink isn't drawn.
    pub(super) fn finish(
        &mut self,
        package: &Package,
        ink: Option<&Material>,
        profile: Option<&Profile>,
    ) -> Vec<Undrawn> {
        (self.ink, self.print.opacity) = inked(ink);
        self.print.profile = bands::profile_of(profile, ink).map(texture::profile);
        self.texture = None;
        let Some(ink) = ink else {
            return Vec::new();
        };
        let left;
        (self.texture, left) = texture::texture(package, ink, texture::print_chart(&self.print));
        let left = left.into_iter().map(|kind| Undrawn { row: ink.id, kind });
        finish::undrawn(ink).chain(left).collect()
    }
}

/// A text or a mark that isn't on the Model.
#[derive(Clone, Debug, PartialEq)]
pub struct Unprinted {
    /// Its role, or the id of a mark that has none.
    pub role: String,
    pub why: Unprintable,
}

/// Why a text or a mark can't be printed. It is left out whole: never cut short,
/// shrunk or drawn with another letter.
#[derive(Clone, Debug, PartialEq)]
pub enum Unprintable {
    /// The Model has no layout of that role.
    NoLayout,
    /// Another text is in the layout already.
    Taken,
    /// The font has no such letter.
    MissingLetter(char),
    /// It is longer than the layout's box, both in nm.
    TooLong { text: f64, room: f64 },
    /// Its letters are higher than the layout's box, both in nm.
    TooHigh { letter: f64, room: f64 },
    /// At the layout's pitch, two of its letters run into each other.
    Crowded,
    /// The layout's region has no flat face across the solid's z axis.
    NotFlat,
    /// The layout names a wall, and its region is no cylinder about that axis there.
    NotRound,
    /// It goes round its wall more than once, both lengths in nm.
    Wrapped { print: f64, girth: f64 },
    /// Some of it would lie off its face or wall.
    OffFace,
    /// The solid it lies on isn't drawn.
    NotDrawn,
    /// The body under a wrap or a ring isn't turned about its axis there, once round and
    /// without a flat step, a fold or its end.
    NotTurned,
    /// A sequence has another number of bands.
    BandCount { given: usize, there: usize },
    /// A band, counted from 1, has no Material for its colour.
    NoColour { band: u32, colour: String },
}

impl fmt::Display for Unprintable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mm = |nm: &f64| format!("{:.3} mm", nm / 1e6);
        match self {
            Unprintable::NoLayout => f.write_str("the Model has no layout with this role"),
            Unprintable::Taken => f.write_str("another text is in this layout already"),
            Unprintable::MissingLetter(c) => write!(f, "the font has no letter for {c:?}"),
            Unprintable::TooLong { text, room } => write!(
                f,
                "it is {} long and its layout has room for {}",
                mm(text),
                mm(room)
            ),
            Unprintable::TooHigh { letter, room } => write!(
                f,
                "its letters are {} high and its layout has room for {}",
                mm(letter),
                mm(room)
            ),
            Unprintable::Crowded => {
                f.write_str("its letters are wider than the layout's pitch, so they would touch")
            }
            Unprintable::NotFlat => f.write_str(
                "its region has no flat top or bottom, and it names no `wall` to go round",
            ),
            Unprintable::NotRound => f.write_str(
                "its region is no cylinder about the axis of its `wall` there, and print goes \
                 round cylinders only: no cones, domes or free shapes",
            ),
            Unprintable::Wrapped { print, girth } => write!(
                f,
                "it goes {} round a wall that is {} round, so it would run into itself",
                mm(print),
                mm(girth)
            ),
            Unprintable::OffFace => f.write_str("some of it lies off the face it is printed on"),
            Unprintable::NotDrawn => f.write_str("the solid it is printed on isn't drawn"),
            Unprintable::NotTurned => f.write_str(
                "the body under it isn't turned about its axis there, or has a step, a fold or \
                 its end",
            ),
            Unprintable::BandCount { given, there } => {
                write!(f, "it gives {given} bands, and the shape has {there}")
            }
            Unprintable::NoColour { band, colour } => {
                write!(f, "band {band} has no Material for {colour}")
            }
        }
    }
}

/// What print lies on: a flat face of a region, or the wall its row names.
#[derive(Clone, Debug, PartialEq)]
pub struct PrintFace {
    pub support: Support,
    /// What there is of it, in nm: pieces, each an outline and its holes. Of a flat face in
    /// the solid's x and y, of a wall in its chart.
    pub area: Vec<Vec<Vec<[i64; 2]>>>,
}

/// The surface under some print.
#[derive(Clone, Debug, PartialEq)]
pub enum Support {
    /// The highest face of a region that looks along +z, or the lowest one that looks along
    /// −z when there is none.
    Flat {
        /// Whether it looks along +z.
        up: bool,
        /// Its height in the solid's coordinates, in mm.
        z: f32,
    },
    Wall(RoundWall),
}

/// What [`print_faces`] keeps the face of `row` under: its region for all that is on one flat
/// face, and the row itself for print on a wall, as a body may have several.
pub fn face_key(row: &Region) -> Option<Uuid> {
    match (row.wall(), row.anchor()) {
        (Some(_), _) => Some(row.id),
        (None, anchor) => anchor,
    }
}

/// `triangles` as pieces, each an outline and its holes.
pub(super) fn pieces(triangles: Vec<[[i64; 2]; 3]>) -> Vec<Vec<Vec<[i64; 2]>>> {
    let mut apart = flat::Area::new();
    flat::Piece::Triangles(triangles).shapes(&mut apart);
    let whole = flat::difference(&apart, &flat::Area::new());
    let ring = |r: &flat::Contour| r.iter().map(|p| [p.x, p.y]).collect();
    whole.iter().map(|p| p.iter().map(ring).collect()).collect()
}

/// How far (nm) the middle of what `row` prints is along its wall.
fn along_wall(row: &Region) -> f64 {
    match &row.scope {
        Scope::Layout {
            origin,
            angle,
            size,
            ..
        } => {
            let (s, c) = (*angle as f64 / 1000.0).to_radians().sin_cos();
            origin.f64()[1] + (size[0] as f64 * s + size[1] as f64 * c) / 2.0
        }
        Scope::Mark { loops, .. } => {
            let ends = loops.first().map(|l| outline(l, 1.0)).unwrap_or_default();
            let ends = ends.iter().map(|p| p[1]);
            (ends.clone().fold(f64::MAX, f64::min) + ends.fold(f64::MIN, f64::max)) / 2.0
        }
        _ => 0.0,
    }
}

impl PrintFace {
    /// What `row` prints on, in the mesh of its region.
    fn under(row: &Region, mesh: &Mesh) -> Result<PrintFace, Unprintable> {
        match row.wall() {
            Some(wall) => wall::find(mesh, wall, along_wall(row)),
            None => PrintFace::of(mesh).ok_or(Unprintable::NotFlat),
        }
    }

    /// The flat face of `mesh`.
    fn of(mesh: &Mesh) -> Option<PrintFace> {
        let looking = |up: bool| {
            let sign = if up { 1.0 } else { -1.0 };
            let flat = move |t: &&[u32]| {
                (t.iter()).all(|&i| mesh.normals[i as usize][2] * sign > 0.999_999)
            };
            let height = |t: &[u32]| mesh.positions[t[0] as usize][2];
            let triangles = mesh.indices.chunks_exact(3);
            let z = (triangles.clone().filter(flat).map(height))
                .max_by(|a, b| (a * sign).total_cmp(&(b * sign)))?;
            let nm = |i: u32| {
                let [x, y, _] = mesh.positions[i as usize];
                [x, y].map(|v| (f64::from(v) * 1e6).round() as i64)
            };
            let level = triangles
                .filter(flat)
                .filter(|t| (height(t) - z).abs() < 1e-6);
            let triangles = level.map(|t| [nm(t[0]), nm(t[1]), nm(t[2])]).collect();
            Some(PrintFace {
                support: Support::Flat { up, z },
                area: pieces(triangles),
            })
        };
        looking(true).or_else(|| looking(false))
    }

    /// Which way the chart's u runs along `area`'s first direction: to the right, seen from
    /// outside with the second up.
    fn right(&self) -> f64 {
        match self.support {
            Support::Flat { up: false, .. } => -1.0,
            _ => 1.0,
        }
    }

    /// Whether all of `ink`, rings in what `area` is in, lies on it.
    fn holds(&self, ink: impl Iterator<Item = Vec<[f64; 2]>>) -> bool {
        let point = |[x, y]: [f64; 2]| IntPoint::new(x.round() as i64, y.round() as i64);
        let ink = vec![ink.map(|r| r.into_iter().map(point).collect()).collect()];
        let ring = |r: &Vec<[i64; 2]>| r.iter().copied().map(flat::int_point).collect();
        let under: flat::Area = (self.area.iter())
            .map(|p| p.iter().map(ring).collect())
            .collect();
        let under = match &self.support {
            Support::Flat { .. } => under,
            Support::Wall(cylinder) => wall::repeated(under, cylinder.girth()),
        };
        let off = flat::difference(&ink, &under);
        let area = |c: &flat::Contour| c.area_two() as f64 / 2.0;
        let off = off.iter().filter(|piece| !self.along_an_edge(piece));
        off.flatten().map(area).sum::<f64>().abs() <= OFF_FACE
    }

    /// Whether `off`, a piece of ink off the face, is only what chords leave of an arc that
    /// runs along the face's own: a sliver, no point of which is away from the face.
    fn along_an_edge(&self, off: &[flat::Contour]) -> bool {
        let sides = |ring: &flat::Contour| -> Vec<[[f64; 2]; 2]> {
            let points: Vec<_> = ring.iter().map(|p| [p.x as f64, p.y as f64]).collect();
            let next = points.iter().cycle().skip(1);
            points.iter().zip(next).map(|(a, b)| [*a, *b]).collect()
        };
        let long = |[a, b]: &[[f64; 2]; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
        let area: f64 = off.iter().map(|c| c.area_two() as f64 / 2.0).sum();
        let round: f64 = off.iter().flat_map(&sides).map(|s| long(&s)).sum();
        if area.abs() > OFF_EDGE * round / 2.0 {
            return false;
        }
        let edges: Vec<[[f64; 2]; 2]> = (self.area.iter().flatten())
            .flat_map(|ring| sides(&ring.iter().copied().map(flat::int_point).collect()))
            .collect();
        (off.iter().flatten()).all(|p| {
            let p = [p.x as f64, p.y as f64];
            edges.iter().any(|side| to_side(p, side) <= OFF_EDGE)
        })
    }
}

/// How far the point `p` is from the straight `side`.
fn to_side(p: [f64; 2], [a, b]: &[[f64; 2]; 2]) -> f64 {
    let along = [b[0] - a[0], b[1] - a[1]];
    let off = [p[0] - a[0], p[1] - a[1]];
    let square = along[0] * along[0] + along[1] * along[1];
    let t = (off[0] * along[0] + off[1] * along[1]) / square.max(1.0);
    let t = t.clamp(0.0, 1.0);
    (off[0] - along[0] * t).hypot(off[1] - along[1] * t)
}

/// Where a line lies in its region's chart: its baseline's left end (nm) and the way it runs.
pub(super) struct Place {
    pub origin: [f64; 2],
    pub along: [f64; 2],
    /// The capital height in nm.
    pub letter: f64,
}

impl Place {
    /// The place of `line` in the box of `layout`, turned about the box's lower left corner.
    fn of(layout: &Layout, line: &Lettering) -> Result<Place, Unprintable> {
        let letter = layout.letter as f64;
        let [width, height] = layout.size.map(|v| v as f64);
        let [left, _, right, _] = line.bounds().unwrap_or_default().map(f64::from);
        let long = (right - left) * letter;
        if long > width + 1.0 {
            return Err(Unprintable::TooLong {
                text: long,
                room: width,
            });
        }
        if letter > height {
            return Err(Unprintable::TooHigh {
                letter,
                room: height,
            });
        }
        let share = |word: &str| match word {
            "left" | "bottom" => 0.0,
            "right" | "top" => 1.0,
            _ => 0.5,
        };
        let x = share(&layout.align.0) * (width - long) - left * letter;
        let y = share(&layout.align.1) * (height - letter);
        let (s, c) = (layout.angle as f64 / 1000.0).to_radians().sin_cos();
        let [u, v] = layout.origin;
        Ok(Place {
            origin: [u + x * c - y * s, v + x * s + y * c],
            along: [c, s],
            letter,
        })
    }

    /// Where a point of the line is in what the face's `area` is in.
    fn on(&self, face: &PrintFace, [x, y]: [f32; 2]) -> [f64; 2] {
        let (x, y) = (f64::from(x) * self.letter, f64::from(y) * self.letter);
        let ([u, v], [c, s]) = (self.origin, self.along);
        [face.right() * (u + x * c - y * s), v + x * s + y * c]
    }

    /// The rows of a [`Print`] here on a flat face at the height `z` (mm).
    fn rows(&self, up: bool, z: f32) -> [[f32; 4]; 3] {
        let ([u, v], [c, s]) = (self.origin, self.along);
        let right = if up { 1.0 } else { -1.0 };
        // From millimetres.
        let k = 1e6 / self.letter;
        let row = |a: f64, b: f64| {
            [right * a * k, b * k, 0.0, -(a * u + b * v) / self.letter].map(|v| v as f32)
        };
        let out = right as f32;
        [row(c, s), row(-s, c), [0.0, 0.0, out, -out * z]]
    }

    /// `line` here on `face`, unless some of it would lie off.
    fn print(mut self, line: Lettering, face: &PrintFace) -> Result<Print, Unprintable> {
        let rings = |place: &Place| -> Vec<Vec<[f64; 2]>> {
            let ring = |r: Vec<[f32; 2]>| r.iter().map(|p| place.on(face, *p)).collect();
            line.rings().map(ring).collect()
        };
        let mut middle = 0.0;
        if let Support::Wall(cylinder) = &face.support {
            let ink = rings(&self);
            let round = ink.iter().flatten().map(|p| p[0]);
            let low = round.clone().fold(f64::MAX, f64::min);
            let high = round.fold(f64::MIN, f64::max);
            if low > high {
                return Err(Unprintable::OffFace);
            }
            let shift = wall::shift(cylinder, low, high)?;
            self.origin[0] += shift;
            middle = (low + high) / 2.0 + shift;
        }
        if !face.holds(rings(&self).into_iter()) {
            return Err(Unprintable::OffFace);
        }
        let line = Arc::new(line);
        let (rows, art) = match &face.support {
            Support::Flat { up, z } => (self.rows(*up, *z), Art::Line(line)),
            Support::Wall(cylinder) => {
                let (rows, round) = cylinder.round(&self, middle);
                (rows, Art::Round(line, round))
            }
        };
        Ok(Print {
            rows,
            art,
            opacity: 1.0,
            profile: None,
        })
    }
}

/// A `layout` row.
struct Layout<'a> {
    origin: [f64; 2],
    angle: i64,
    size: [i64; 2],
    letter: i64,
    width: Option<i64>,
    pitch: Option<i64>,
    align: &'a (String, String),
}

impl<'a> Layout<'a> {
    fn of(row: &'a Region) -> Option<Layout<'a>> {
        match &row.scope {
            Scope::Layout {
                origin,
                angle,
                size,
                letter,
                width,
                pitch,
                align,
                ..
            } => Some(Layout {
                origin: origin.f64(),
                angle: *angle,
                size: *size,
                letter: *letter,
                width: *width,
                pitch: *pitch,
                align,
            }),
            _ => None,
        }
    }
}

/// `text` in the `layout` row, on `face`, which is the face of the region it lies on. This
/// is the only thing that lays a text out. `None` for a text with no ink: a deliberate
/// blank.
pub fn lay(
    layout: &Region,
    face: &PrintFace,
    text: &PrintText,
) -> Result<Option<Print>, Unprintable> {
    let layout = Layout::of(layout).ok_or(Unprintable::NoLayout)?;
    let of_letter = |nm: i64| nm as f64 / layout.letter as f64;
    let setting = Setting {
        spacing: text.spacing as f64 / 1000.0,
        width: layout.width.map(of_letter),
        pitch: layout.pitch.map(of_letter),
    };
    let line = Lettering::set(&text.font, &text.text, layout.letter, &setting)
        .map_err(|MissingLetter(c)| Unprintable::MissingLetter(c))?;
    if line.bounds().is_none() {
        return Ok(None);
    }
    if setting.pitch.is_some() && line.touches() {
        return Err(Unprintable::Crowded);
    }
    let place = Place::of(&layout, &line)?;
    place.print(line, face).map(Some)
}

/// The `mark` with these `loops`, on `face`.
fn mark(loops: &[Vec<Corner>], face: &PrintFace) -> Result<Print, Unprintable> {
    // In millimetres of the chart, which is what the art of a line is drawn in.
    let place = Place {
        origin: [0.0; 2],
        along: [1.0, 0.0],
        letter: 1e6,
    };
    let rings = loops.iter().enumerate().map(|(i, corners)| {
        let points = outline(corners, 1.0).into_iter();
        let mut ring: Vec<[f32; 2]> = points.map(|p| p.map(|v| (v / 1e6) as f32)).collect();
        // Round a hole the other way, so the ink is on the left there too.
        if i > 0 {
            ring.reverse();
        }
        ring
    });
    place.print(Lettering::art(rings.collect()), face)
}

/// `logo`, on `face`.
fn logo_print(logo: &PrintLogo, face: &PrintFace) -> Result<Print, Unprintable> {
    let (s, c) = (logo.angle as f64 / 1000.0).to_radians().sin_cos();
    // The rings are in millimetres, and a scale of 1000 leaves them as large as they are.
    let place = Place {
        origin: logo.at.map(|v| v as f64),
        along: [c, s],
        letter: logo.scale as f64 * 1000.0,
    };
    let mut rings = Vec::new();
    for shape in &logo.shapes {
        for (i, corners) in shape.iter().enumerate() {
            let points = outline(corners, logo.scale as f64 / 1000.0);
            let next = points.iter().cycle().skip(1);
            let turns: f64 = (points.iter().zip(next))
                .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
                .sum();
            let ring = points.into_iter();
            let mut ring: Vec<[f32; 2]> = ring.map(|p| p.map(|v| (v / 1e6) as f32)).collect();
            // The ink is on the left of an outline and of a hole.
            if (turns > 0.0) != (i == 0) {
                ring.reverse();
            }
            rings.push(ring);
        }
    }
    place.print(Lettering::art(rings), face)
}

/// `line` in capitals `letter` mm high on a card that looks up at z = 0, its baseline from
/// `at`, in mm.
pub(super) fn on_card(line: Lettering, letter: f64, at: [f64; 2]) -> Print {
    let place = Place {
        origin: at.map(|v| v * 1e6),
        along: [1.0, 0.0],
        letter: letter * 1e6,
    };
    Print {
        rows: place.rows(true, 0.0),
        art: Art::Line(Arc::new(line)),
        opacity: 1.0,
        profile: None,
    }
}

/// The points of a closed outline, its arcs as chords that are fine enough when it is drawn
/// at `scale`, in nm.
fn outline(corners: &[Corner], scale: f64) -> Vec<[f64; 2]> {
    let mut out = Vec::new();
    let next = corners.iter().cycle().skip(1);
    for (corner, next) in corners.iter().zip(next) {
        out.push(corner.at.map(|v| v as f64));
        let Some(arc) = corner.arc else {
            continue;
        };
        let [cx, cy] = arc.centre.map(|v| v as f64);
        let radius = solid::arc_radius(&arc, corner.at, next.at);
        let sweep = solid::arc_sweep(&arc, corner.at, next.at);
        let [x, y] = corner.at.map(|v| v as f64);
        let start = (y - cy).atan2(x - cx);
        let count = super::chords(radius * scale, sweep);
        out.extend((1..count).map(|i| {
            let (s, c) = (start + sweep * i as f64 / count as f64).sin_cos();
            [cx + radius * c, cy + radius * s]
        }));
    }
    out
}

/// The face for each layout and mark of `package`, by its [`face_key`], or why there is none.
/// It takes meshing the solids, so keep it for as long as the shape is the same.
pub fn print_faces(package: &Package) -> BTreeMap<Uuid, Result<PrintFace, Unprintable>> {
    let holds = |r: &&Region| matches!(r.scope, Scope::Layout { .. } | Scope::Mark { .. });
    let rows: BTreeMap<Uuid, &Region> = (package.surfaces.values().filter(holds))
        .filter_map(|r| Some((face_key(r)?, r)))
        .collect();
    let mut solids: BTreeMap<Uuid, Option<super::NativeSolid>> = BTreeMap::new();
    let mut face = |row: &Region| {
        let solid = row.solid;
        let meshed = solids.entry(solid).or_insert_with(|| {
            let regions: Vec<&Region> = package.regions(solid).collect();
            super::mesh_solid(package, solid, package.solid(solid)?, &regions)
        });
        let regions = &meshed.as_ref().ok_or(Unprintable::NotDrawn)?.regions;
        let found = regions.iter().find(|(id, _)| Some(*id) == row.anchor());
        let (_, mesh) = found.ok_or(Unprintable::NotDrawn)?;
        PrintFace::under(row, mesh)
    };
    (rows.into_iter())
        .map(|(key, row)| (key, face(row)))
        .collect()
}

/// The marks of `package` that can't be printed on its `faces`, and why.
pub fn misplaced_marks(
    package: &Package,
    faces: &BTreeMap<Uuid, Result<PrintFace, Unprintable>>,
) -> Vec<(Uuid, Unprintable)> {
    let why = |row: &Region| {
        let Scope::Mark { loops, .. } = &row.scope else {
            return None;
        };
        let face = face_key(row).and_then(|key| faces.get(&key)).cloned();
        let laid = face.unwrap_or(Err(Unprintable::NotDrawn));
        laid.and_then(|face| mark(loops, &face)).err()
    };
    (package.surfaces.values())
        .filter_map(|row| Some((row.id, why(row)?)))
        .collect()
}

/// An ink for a [`PartPrint`]: its opacity is the print's, so fading the part isn't mixed
/// up with it.
fn inked(ink: Option<&Material>) -> (SurfaceMaterial, f32) {
    let mut ink = ink.map_or(INK, finish::shaded);
    let opacity = f32::from(ink.base.0[3]) / 255.0;
    ink.base.0[3] = 255;
    (ink, opacity)
}

impl NativeModel {
    /// The Model with `texts` printed on it, instead of any it has; its marks stay. Its
    /// meshes stay the same ones, so each Part of a family can print its own values on one
    /// shape. A text that can't be printed is left out and named in
    /// [`unprinted`](NativeModel::unprinted).
    pub fn with_print(&self, package: &Package, texts: &[PrintText]) -> NativeModel {
        let mut model = self.clone();
        model.unprinted.truncate(model.unmarked);
        let bare = model.undrawn.len() - model.ink_effects;
        model.undrawn.truncate(bare);
        for part in &mut model.parts {
            part.prints.retain(|p| p.mark);
        }
        let mut taken: Vec<Uuid> = Vec::new();
        for text in texts {
            let role = Some(text.role.as_str());
            let mut layouts = (package.surfaces.values())
                .filter(|r| matches!(r.scope, Scope::Layout { .. }) && r.role.as_deref() == role);
            let done = match layouts.next() {
                None => Err(Unprintable::NoLayout),
                Some(l) if taken.contains(&l.id) => Err(Unprintable::Taken),
                Some(layout) => {
                    taken.push(layout.id);
                    model.print(package, layout, text)
                }
            };
            if let Err(why) = done {
                model.unprinted.push(Unprinted {
                    role: text.role.clone(),
                    why,
                });
            }
        }
        model.stack();
        model.ink_effects = model.undrawn.len() - bare;
        model
    }

    /// The Model with `logos` on it, besides what is there. One that can't be printed is left
    /// out and named in [`unprinted`](NativeModel::unprinted).
    pub fn with_logos(&self, package: &Package, logos: &[PrintLogo]) -> NativeModel {
        let mut model = self.clone();
        for logo in logos {
            if let Err(why) = model.logo(package, logo) {
                let role = logo.name.clone();
                model.unprinted.push(Unprinted { role, why });
            }
        }
        model.stack();
        model
    }

    fn logo(&mut self, package: &Package, logo: &PrintLogo) -> Result<(), Unprintable> {
        let region = package.surfaces.get(&logo.region);
        let region = region.ok_or(Unprintable::NotDrawn)?;
        let flat = |mesh: &Mesh| PrintFace::of(mesh).ok_or(Unprintable::NotFlat);
        let (face, parts) = self.face(region.solid, logo.region, flat)?;
        let print = logo_print(logo, &face)?;
        let mut print = PartPrint::new(logo.id, logo.layer, false, print);
        let effects = print.finish(package, logo.ink.as_ref(), None);
        for part in parts {
            part.prints.push(print.clone());
        }
        self.cannot_draw(effects.into_iter());
        Ok(())
    }

    /// Puts every part's print in the order of its layers.
    pub(super) fn stack(&mut self) {
        for part in &mut self.parts {
            part.prints.sort_by_key(|p| (p.layer, p.row));
        }
    }

    /// The parts that show the region `anchor` of `solid`, and what `find` says of their mesh,
    /// which they all share.
    fn face(
        &mut self,
        solid: Uuid,
        anchor: Uuid,
        find: impl Fn(&Mesh) -> Result<PrintFace, Unprintable>,
    ) -> Result<(PrintFace, impl Iterator<Item = &mut super::NativePart>), Unprintable> {
        let on = move |p: &&mut super::NativePart| p.solid == solid && p.region == anchor;
        let mut parts = self.parts.iter_mut().filter(on).peekable();
        let mesh = &parts.peek().ok_or(Unprintable::NotDrawn)?.mesh;
        let face = find(mesh)?;
        Ok((face, parts))
    }

    /// Puts `text` in `layout` on every occurrence of its solid.
    fn print(
        &mut self,
        package: &Package,
        layout: &Region,
        text: &PrintText,
    ) -> Result<(), Unprintable> {
        let Scope::Layout { anchor, layer, .. } = layout.scope else {
            return Err(Unprintable::NoLayout);
        };
        let under = |mesh: &Mesh| PrintFace::under(layout, mesh);
        let (face, parts) = self.face(layout.solid, anchor, under)?;
        let Some(print) = lay(layout, &face, text)? else {
            return Ok(());
        };
        let mut print = PartPrint::new(layout.id, layer, false, print);
        let effects = print.finish(package, text.ink.as_ref(), text.profile.as_ref());
        for part in parts {
            part.prints.push(print.clone());
        }
        self.cannot_draw(effects.into_iter());
        Ok(())
    }

    /// Prints the Model's own marks, each in the finish `variant` gives it where it is.
    pub(super) fn mark(&mut self, package: &Package, state: Uuid, variant: Option<&Variant>) {
        for row in package.surfaces.values() {
            let Scope::Mark { loops, .. } = &row.scope else {
                continue;
            };
            if let Err(why) = self.mark_one(package, state, variant, row, loops) {
                let role = row.role.clone().unwrap_or_else(|| row.id.to_string());
                self.unprinted.push(Unprinted { role, why });
            }
        }
        self.wrap(package, state, variant);
        self.stack();
        self.unmarked = self.unprinted.len();
    }

    fn mark_one(
        &mut self,
        package: &Package,
        state: Uuid,
        variant: Option<&Variant>,
        row: &Region,
        loops: &[Vec<Corner>],
    ) -> Result<(), Unprintable> {
        let Scope::Mark { anchor, layer, .. } = row.scope else {
            return Ok(());
        };
        let mut effects = Vec::new();
        // A solid this configuration doesn't place shows no mark either.
        if package.is_proven(row.solid) && !self.parts.iter().any(|p| p.solid == row.solid) {
            return Ok(());
        }
        let under = |mesh: &Mesh| PrintFace::under(row, mesh);
        let (face, parts) = self.face(row.solid, anchor, under)?;
        let print = mark(loops, &face)?;
        for part in parts {
            let material = package.material(variant, state, &part.path, row);
            let mut print = PartPrint::new(row.id, layer, true, print.clone());
            effects.extend(print.finish(package, material, row.profile.as_ref()));
            part.prints.push(print);
        }
        self.cannot_draw(effects.into_iter());
        Ok(())
    }

    /// Names `effects` as not drawn, each once.
    pub(super) fn cannot_draw(&mut self, effects: impl Iterator<Item = Undrawn>) {
        for effect in effects {
            if !self.undrawn.contains(&effect) {
                self.undrawn.push(effect);
            }
        }
    }
}
