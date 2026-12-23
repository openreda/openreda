//! Laying out text as [`GlyphRun`]s in Document coordinates.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::net_name::NameGlyph;
use reda_text::{Font, GlyphPlace, Mesh, OutlineFont, Segment, layout, place_outline};

use crate::scene::{Align, GlyphRun, HAlign, VAlign};
use crate::transform::rotate;

/// The bundled Noto Sans, the schematic text font, loaded once.
pub(crate) fn noto_sans() -> &'static OutlineFont {
    static FONT: OnceLock<OutlineFont> = OnceLock::new();
    FONT.get_or_init(OutlineFont::noto_sans)
}

/// How a run of text is placed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TextStyle {
    pub height: Nm,
    pub rotation: Millideg,
    pub align: Align,
    pub view_label: bool,
}

/// Lines are this many capital heights apart (the same pitch as PCB text).
pub(crate) const LINE_PITCH: (i64, i64) = (8, 5);

impl GlyphRun {
    /// A horizontal label in the bundled Noto Sans, with its geometry in Scene coordinates.
    pub fn label(text: &str, at: Point, height: Nm, align: Align) -> Self {
        glyph_run(
            text,
            at,
            TextStyle {
                height,
                align,
                rotation: Millideg(0),
                view_label: false,
            },
        )
    }
}

/// Lays out `text` (`\n` starts a new line, below the first) in Noto Sans, aligned on `at`.
///
/// Text never reads upside down: a direction in (90°, 270°] is turned half a turn, with
/// the alignment mirrored so the text stays on the same side of its anchor.
pub(crate) fn glyph_run(text: &str, at: Point, style: TextStyle) -> GlyphRun {
    let (rotation, align) = readable(style.rotation, style.align);
    let font = noto_sans();
    let h = style.height.0;
    let dy = match align.v {
        VAlign::Baseline => 0,
        VAlign::Middle => -h / 2,
        VAlign::Top => -h,
    };
    let mut glyphs = Vec::new();
    let (strokes, fill) = if style.view_label {
        // A view label keeps only where its glyphs go: a board has tens of thousands.
        for (i, line) in text.split('\n').enumerate() {
            let (places, advance) = place_outline(line, font, style.height);
            let dx = match align.h {
                HAlign::Left => 0,
                HAlign::Center => -advance.0 / 2,
                HAlign::Right => -advance.0,
            };
            let line_dy = dy - i as i64 * h * LINE_PITCH.0 / LINE_PITCH.1;
            glyphs.extend(places.into_iter().map(|g| GlyphPlace {
                id: g.id,
                x: g.x + dx,
                y: g.y + line_dy,
            }));
        }
        (Vec::new(), Mesh::default())
    } else {
        fill_lines(text, at, style.height, rotation, align)
    };
    GlyphRun {
        text: text.to_owned(),
        at,
        height: style.height,
        rotation,
        align,
        view_label: style.view_label,
        strokes,
        stroke_width: Nm(0),
        fill,
        glyphs,
    }
}

/// The strokes and filled glyphs of `text` in Noto Sans on `at`, already turned readable
/// (`rotation` and `align` as [`readable`] gives them).
fn fill_lines(
    text: &str,
    at: Point,
    height: Nm,
    rotation: Millideg,
    align: Align,
) -> (Vec<Segment>, Mesh) {
    let font = noto_sans();
    let h = height.0;
    let dy = match align.v {
        VAlign::Baseline => 0,
        VAlign::Middle => -h / 2,
        VAlign::Top => -h,
    };
    let mut strokes = Vec::new();
    let mut fill = Mesh::default();
    for (i, line) in text.split('\n').enumerate() {
        let geometry = layout(line, Font::Outline(font), height, font);
        let dx = match align.h {
            HAlign::Left => 0,
            HAlign::Center => -geometry.advance.0 / 2,
            HAlign::Right => -geometry.advance.0,
        };
        let line_dy = dy - i as i64 * h * LINE_PITCH.0 / LINE_PITCH.1;
        let place = |p: Point| {
            let (x, y) = rotate(p.x.0 + dx, p.y.0 + line_dy, rotation);
            Point::new(at.x + Nm(x), at.y + Nm(y))
        };
        strokes.extend(
            geometry
                .strokes
                .iter()
                .map(|s| Segment::new(place(s.a), place(s.b))),
        );
        let base = u32::try_from(fill.points.len()).expect("text mesh fits u32 indices");
        fill.points
            .extend(geometry.fill.points.iter().map(|p| place(*p)));
        fill.indices
            .extend(geometry.fill.indices.iter().map(|i| i + base));
    }
    (strokes, fill)
}

impl GlyphRun {
    /// The run's filled outline glyphs: [`fill`](Self::fill), or for a view label its text
    /// filled now, exactly as Document text is, so writers draw it as they always have.
    pub fn mesh(&self) -> Cow<'_, Mesh> {
        if self.glyphs.is_empty() {
            return Cow::Borrowed(&self.fill);
        }
        let (_, fill) = fill_lines(&self.text, self.at, self.height, self.rotation, self.align);
        Cow::Owned(fill)
    }

    /// Calls `f` with every point that can bound the run's [`glyphs`](Self::glyphs): the
    /// corners of each glyph's hull, so a label's bounds cost no mesh.
    pub(crate) fn glyph_hull_points(&self, mut f: impl FnMut(Point)) {
        for g in &self.glyphs {
            let filled = filled_glyph(g.id, self.height);
            filled.hull.iter().for_each(|p| f(self.place(g, *p)));
        }
    }

    /// A point of glyph `g`'s own frame, in Document coordinates.
    pub(crate) fn place(&self, g: &GlyphPlace, p: Point) -> Point {
        let (x, y) = rotate(p.x.0 + g.x, p.y.0 + g.y, self.rotation);
        Point::new(self.at.x + Nm(x), self.at.y + Nm(y))
    }
}

/// One Noto Sans glyph filled at one capital height, its origin at (0, 0).
pub(crate) struct FilledGlyph {
    pub mesh: Mesh,
    /// The mesh's convex hull: its extremes in every direction.
    pub hull: Vec<Point>,
}

/// Glyph `id` of the bundled Noto Sans filled at capital height `height`, from a cache:
/// a board's labels use a few dozen glyphs at a few heights, tens of thousands of times.
pub(crate) fn filled_glyph(id: u32, height: Nm) -> Arc<FilledGlyph> {
    /// Past this many entries the cache starts again, so odd heights can't grow it forever.
    const MAX_ENTRIES: usize = 20_000;
    /// Filled glyphs by (glyph, capital height in nm).
    type Cache = Mutex<HashMap<(u32, i64), Arc<FilledGlyph>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().unwrap().get(&(id, height.0)) {
        return hit.clone();
    }
    let mesh = reda_text::outline_glyph(noto_sans(), id, height).fill;
    let hull = convex_hull(&mesh.points);
    let filled = Arc::new(FilledGlyph { mesh, hull });
    let mut map = cache.lock().unwrap();
    if map.len() >= MAX_ENTRIES {
        map.clear();
    }
    map.insert((id, height.0), filled.clone());
    filled
}

/// The convex hull of `points` (Andrew's monotone chain), counter-clockwise.
fn convex_hull(points: &[Point]) -> Vec<Point> {
    let mut p: Vec<(i64, i64)> = points.iter().map(|p| (p.x.0, p.y.0)).collect();
    p.sort_unstable();
    p.dedup();
    if p.len() < 3 {
        return p
            .into_iter()
            .map(|(x, y)| Point::new(Nm(x), Nm(y)))
            .collect();
    }
    let cross = |o: (i64, i64), a: (i64, i64), b: (i64, i64)| {
        i128::from(a.0 - o.0) * i128::from(b.1 - o.1)
            - i128::from(a.1 - o.1) * i128::from(b.0 - o.0)
    };
    // One side of the hull, from the first point to the last (which it leaves off).
    let half = |points: &mut dyn Iterator<Item = (i64, i64)>| {
        let mut side: Vec<(i64, i64)> = Vec::new();
        for q in points {
            while side.len() >= 2 && cross(side[side.len() - 2], side[side.len() - 1], q) <= 0 {
                side.pop();
            }
            side.push(q);
        }
        side.pop();
        side
    };
    let mut hull = half(&mut p.iter().copied());
    hull.extend(half(&mut p.iter().rev().copied()));
    hull.into_iter()
        .map(|(x, y)| Point::new(Nm(x), Nm(y)))
        .collect()
}

/// The overbars of one line of text laid out as [`glyph_run`] lays out `glyphs`' characters
/// on `at`: one segment over each run of negated characters, a little above the capitals.
pub(crate) fn overbars(glyphs: &[NameGlyph], at: Point, style: TextStyle) -> Vec<(Point, Point)> {
    let (rotation, align) = readable(style.rotation, style.align);
    let h = style.height.0;
    let dy = match align.v {
        VAlign::Baseline => 0,
        VAlign::Middle => -h / 2,
        VAlign::Top => -h,
    };
    let chars: Vec<char> = glyphs.iter().map(|g| g.ch).collect();
    let reach = |n: usize| advance(&chars[..n].iter().collect::<String>(), style.height).0;
    let dx = match align.h {
        HAlign::Left => 0,
        HAlign::Center => -reach(chars.len()) / 2,
        HAlign::Right => -reach(chars.len()),
    };
    let y = dy + h * OVERBAR_LIFT.0 / OVERBAR_LIFT.1;
    let place = |x: i64| {
        let (x, y) = rotate(x + dx, y, rotation);
        Point::new(at.x + Nm(x), at.y + Nm(y))
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < glyphs.len() {
        if !glyphs[i].overbar {
            i += 1;
            continue;
        }
        let start = i;
        while i < glyphs.len() && glyphs[i].overbar {
            i += 1;
        }
        out.push((place(reach(start)), place(reach(i))));
    }
    out
}

/// The box round the characters at byte range `range` of one line of `text`, laid out as
/// [`glyph_run`] lays it out on `at`: from a quarter of a capital height below the
/// baseline to a quarter above the capitals.
pub(crate) fn span(
    text: &str,
    range: std::ops::Range<usize>,
    at: Point,
    style: TextStyle,
) -> (Point, Point) {
    let (rotation, align) = readable(style.rotation, style.align);
    let h = style.height.0;
    let dy = match align.v {
        VAlign::Baseline => 0,
        VAlign::Middle => -h / 2,
        VAlign::Top => -h,
    };
    let reach = |s: &str| advance(s, style.height).0;
    let dx = match align.h {
        HAlign::Left => 0,
        HAlign::Center => -reach(text) / 2,
        HAlign::Right => -reach(text),
    };
    let (x0, x1) = (
        dx + reach(&text[..range.start]),
        dx + reach(&text[..range.end]),
    );
    let (y0, y1) = (dy - h / 4, dy + h + h / 4);
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| {
        let (x, y) = rotate(x, y, rotation);
        Point::new(at.x + Nm(x), at.y + Nm(y))
    });
    let lo = corners
        .iter()
        .fold(corners[0], |a, p| Point::new(a.x.min(p.x), a.y.min(p.y)));
    let hi = corners
        .iter()
        .fold(corners[0], |a, p| Point::new(a.x.max(p.x), a.y.max(p.y)));
    (lo, hi)
}

/// An overbar sits this many capital heights above the baseline.
const OVERBAR_LIFT: (i64, i64) = (23, 20);

/// How far the longest line of `text` reaches at capital height `height`.
pub(crate) fn advance(text: &str, height: Nm) -> Nm {
    let font = noto_sans();
    text.split('\n')
        .map(|line| place_outline(line, font, height).1)
        .max()
        .unwrap_or(Nm(0))
}

/// Whether text in direction `r` would read upside down.
fn upside_down(r: Millideg) -> bool {
    let r = r.normalized().0;
    r > 90_000 && r <= 270_000
}

/// The direction text along `r` reads in: `r`, or half a turn on when that reads upside
/// down.
pub(crate) fn reading_direction(r: Millideg) -> Millideg {
    if upside_down(r) {
        (r + Millideg(180_000)).normalized()
    } else {
        r.normalized()
    }
}

fn readable(rotation: Millideg, align: Align) -> (Millideg, Align) {
    let r = rotation.normalized();
    if !upside_down(r) {
        return (r, align);
    }
    let h = match align.h {
        HAlign::Left => HAlign::Right,
        HAlign::Center => HAlign::Center,
        HAlign::Right => HAlign::Left,
    };
    let v = match align.v {
        VAlign::Baseline => VAlign::Top,
        VAlign::Middle => VAlign::Middle,
        VAlign::Top => VAlign::Baseline,
    };
    ((r + Millideg(180_000)).normalized(), Align::new(h, v))
}
