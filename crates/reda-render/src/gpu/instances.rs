//! Turning a Scene into GPU instances: one fixed-size record per primitive, grouped by
//! Layer, plus the map from objects to their instances that the flag buffer is built from.

use std::collections::BTreeMap;
use std::ops::Range;

use reda_model::Uuid;
use reda_model::geom::{Nm, Point};

use super::atlas::{Atlas, TEXELS_PER_EM};
use crate::color::{ColorKey, SchematicColor};
use crate::scene::{GlyphRun, Look, Primitive, Scene, SceneLayer};
use crate::text::{filled_glyph, noto_sans};

/// Bytes per instance: four `vec2<f32>`, a `vec2<u32>` (kind and look bits, colour word)
/// and a `vec2<f32>` (the length hidden below the minimum label size, opacity).
pub(crate) const INSTANCE_SIZE: u64 = 48;

const CAPSULE: u32 = 0;
const RECT: u32 = 1;
const RING: u32 = 2;
const TRIANGLE: u32 = 3;
const GLYPH: u32 = 4;
/// The look bit of a checkered instance, above the kind.
const CHECKER: u32 = 1 << 8;

/// What an object is marked as. Combine with `|`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Flags(pub u32);

impl Flags {
    pub const NONE: Flags = Flags(0);
    /// Lightened, with a halo.
    pub const SELECTED: Flags = Flags(1);
    /// Faintly lightened.
    pub const HOVERED: Flags = Flags(2);
    /// Net-highlighted or cross-probed. While anything a Scene draws is highlighted,
    /// everything else it draws is dimmed.
    pub const HIGHLIGHTED: Flags = Flags(4);
    /// Faded towards the background.
    pub const DIMMED: Flags = Flags(8);
    /// In flight: drawn at the canvas's moving offset ([`Canvas::set_moving_offset`]), so
    /// a drag moves on screen with no geometry or flag writes.
    ///
    /// [`Canvas::set_moving_offset`]: super::Canvas::set_moving_offset
    pub const MOVING: Flags = Flags(16);
    /// Not drawn: a Wire a drag in flight redraws elsewhere.
    pub const HIDDEN: Flags = Flags(32);
    /// Greyed, and skipped by hit-testing: what a masking highlight leaves out. Separate
    /// from [`DIMMED`](Self::DIMMED), which shades but stays pickable.
    pub const MASKED: Flags = Flags(64);
    /// With [`SELECTED`](Self::SELECTED): the key object Align lines up on, drawn with a
    /// heavier halo. Alone it draws nothing.
    pub const KEY: Flags = Flags(128);

    pub const fn contains(self, other: Flags) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for Flags {
    type Output = Flags;
    fn bitor(self, rhs: Flags) -> Flags {
        Flags(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for Flags {
    fn bitor_assign(&mut self, rhs: Flags) {
        self.0 |= rhs.0;
    }
}

/// The marks on a Scene's objects. Objects not listed are drawn plainly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Highlight {
    marks: BTreeMap<Uuid, Flags>,
    /// What the rest gets while something is highlighted: masked instead of dimmed.
    mask_rest: bool,
}

impl Highlight {
    pub fn new() -> Highlight {
        Highlight::default()
    }

    /// Adds `flags` to `object`'s marks.
    pub fn mark(&mut self, object: Uuid, flags: Flags) -> &mut Highlight {
        *self.marks.entry(object).or_default() |= flags;
        self
    }

    /// Adds `flags` to each object's marks.
    pub fn mark_all(
        &mut self,
        objects: impl IntoIterator<Item = Uuid>,
        flags: Flags,
    ) -> &mut Highlight {
        for o in objects {
            self.mark(o, flags);
        }
        self
    }

    /// While anything is highlighted, masks everything else instead of dimming it.
    pub fn mask_rest(&mut self) -> &mut Highlight {
        self.mask_rest = true;
        self
    }

    /// What objects not highlighted get while something is.
    pub fn rest(&self) -> Flags {
        if self.mask_rest {
            Flags::MASKED
        } else {
            Flags::DIMMED
        }
    }

    pub fn get(&self, object: Uuid) -> Flags {
        self.marks.get(&object).copied().unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.marks.is_empty()
    }
}

/// A Scene laid out as instances.
pub(crate) struct Encoded {
    pub bytes: Vec<u8>,
    pub count: u32,
    /// Each Layer's instances, in the order the Layers first appear in the Scene.
    pub layers: Vec<(SceneLayer, LayerSlots)>,
    /// Every object's instance ranges.
    pub objects: BTreeMap<Uuid, Vec<Range<u32>>>,
    /// Instances that highlighting never dims: the paper.
    pub undimmed: Vec<Range<u32>>,
    /// The Document point instance coordinates are relative to.
    pub origin: Point,
    /// A board's: its Layers keep room for patches.
    pub board: bool,
}

/// Where one Layer's instances lie. A board's Layer keeps room after its shapes and after
/// its view labels for what later edits add ([`patch`]), so new copper still draws under
/// the labels; a sheet's Layer has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LayerSlots {
    /// The shapes drawn so far, then the room left after them, up to `shapes_end`.
    pub shapes: Range<u32>,
    pub shapes_end: u32,
    /// The view labels drawn so far (they start at `shapes_end`), then the room left, up
    /// to `labels_end`.
    pub labels: Range<u32>,
    pub labels_end: u32,
}

impl LayerSlots {
    /// The instance ranges to draw, in order.
    pub fn drawn(&self) -> impl Iterator<Item = Range<u32>> + '_ {
        [self.shapes.clone(), self.labels.clone()]
            .into_iter()
            .filter(|r| !r.is_empty())
    }
}

/// The room a board Layer keeps for added instances, after its shapes and after its
/// labels: an eighth of what it holds, and at least this many.
const MIN_ROOM: u32 = 64;

fn room(count: u32) -> u32 {
    (count / 8).max(MIN_ROOM)
}

/// Whether `item` is a view label: drawn after a board Layer's shapes, in their room.
fn is_label(item: &crate::scene::Item) -> bool {
    matches!(&item.primitive, Primitive::Glyphs(run) if run.view_label)
}

/// An instance that draws nothing: a triangle with no area. Fills the room a board's
/// Layers keep, and takes the place of a removed object's instances.
fn nothing() -> [u8; INSTANCE_SIZE as usize] {
    let mut bytes = [0; INSTANCE_SIZE as usize];
    bytes[32..36].copy_from_slice(&TRIANGLE.to_le_bytes());
    bytes
}

/// Lays out `scene` as instances, keeping draw order within each Layer. View labels'
/// glyphs with a cell in `atlas` are one instance each. A board's Layers keep room for
/// what later edits add, each Layer's shapes first, then its view labels (which a board
/// Scene draws after every shape of the Layer anyway).
pub(crate) fn encode(scene: &Scene, atlas: &Atlas) -> Encoded {
    let origin = scene
        .bounds()
        .map(|(lo, hi)| Point::new(Nm((lo.x.0 + hi.x.0) / 2), Nm((lo.y.0 + hi.y.0) / 2)))
        .unwrap_or_default();
    let board = matches!(scene.source, crate::scene::SceneSource::Pcb(_));
    let mut order: Vec<SceneLayer> = Vec::new();
    let mut by_layer: BTreeMap<SceneLayer, Vec<&crate::scene::Item>> = BTreeMap::new();
    for item in &scene.items {
        let items = by_layer.entry(item.layer).or_insert_with(|| {
            order.push(item.layer);
            Vec::new()
        });
        items.push(item);
    }
    let mut out = Writer {
        bytes: Vec::new(),
        count: 0,
        origin,
        look_bits: 0,
        opacity: 1.0,
        atlas,
    };
    let mut layers = Vec::new();
    let mut objects: BTreeMap<Uuid, Vec<Range<u32>>> = BTreeMap::new();
    let mut undimmed = Vec::new();
    let paper = ColorKey::Schematic(SchematicColor::Paper);
    let mut write = |out: &mut Writer, item: &crate::scene::Item| {
        let first = out.count;
        out.primitive(&item.primitive, item.color.gpu_word(), &item.look);
        if out.count > first {
            objects
                .entry(item.object)
                .or_default()
                .push(first..out.count);
            if let Some(child) = &item.child {
                objects
                    .entry(child.id())
                    .or_default()
                    .push(first..out.count);
            }
            if item.color == paper {
                undimmed.push(first..out.count);
            }
        }
    };
    for layer in order {
        let items = &by_layer[&layer];
        let start = out.count;
        if !board {
            for item in items {
                write(&mut out, item);
            }
            let end = out.count;
            layers.push((
                layer,
                LayerSlots {
                    shapes: start..end,
                    shapes_end: end,
                    labels: end..end,
                    labels_end: end,
                },
            ));
            continue;
        }
        for item in items.iter().filter(|i| !is_label(i)) {
            write(&mut out, item);
        }
        let shapes = start..out.count;
        out.nothing(room(shapes.len() as u32));
        let shapes_end = out.count;
        for item in items.iter().filter(|i| is_label(i)) {
            write(&mut out, item);
        }
        let labels = shapes_end..out.count;
        out.nothing(room(labels.len() as u32));
        layers.push((
            layer,
            LayerSlots {
                shapes,
                shapes_end,
                labels,
                labels_end: out.count,
            },
        ));
    }
    Encoded {
        bytes: out.bytes,
        count: out.count,
        layers,
        objects,
        undimmed,
        origin,
        board,
    }
}

/// Where a patch's writes go: byte ranges of the instance space and what to write there.
pub(crate) struct PatchWrites {
    /// (first instance, bytes) to write, the removed objects' instances made empty and the
    /// added ones in their Layer's room.
    pub writes: Vec<(u32, Vec<u8>)>,
}

/// An object's instances in a Layer's run: the object, its child and their range.
type ObjectRange = (Uuid, Option<Uuid>, Range<u32>);

/// Lays `patch` into `encoded`: the removed objects' instances become empty ones and the
/// added items go into their Layer's room, shapes after the Layer's shapes and view
/// labels after its labels. Returns what to write, or `None` (leaving `encoded` as it
/// was) when the Scene keeps no room, an item is on a Layer the Scene does not draw, a
/// Layer's room is used up or a label glyph has no cell in `atlas`: the caller then
/// uploads the whole Scene again.
pub(crate) fn patch(
    encoded: &mut Encoded,
    patch: &crate::scene::ScenePatch,
    atlas: &Atlas,
) -> Option<PatchWrites> {
    if !encoded.board {
        return None;
    }
    // Lay the added items out first, per Layer and kind, to check they fit.
    let mut added: BTreeMap<(usize, bool), (Writer, Vec<ObjectRange>)> = BTreeMap::new();
    for item in &patch.items {
        let at = encoded.layers.iter().position(|(l, _)| *l == item.layer)?;
        let label = is_label(item);
        if let Primitive::Glyphs(run) = &item.primitive
            && label
            && run.glyphs.iter().any(|g| !atlas.cells.contains_key(&g.id))
        {
            return None;
        }
        let (writer, objects) = added.entry((at, label)).or_insert_with(|| {
            (
                Writer {
                    bytes: Vec::new(),
                    count: 0,
                    origin: encoded.origin,
                    look_bits: 0,
                    opacity: 1.0,
                    atlas,
                },
                Vec::new(),
            )
        });
        let first = writer.count;
        writer.primitive(&item.primitive, item.color.gpu_word(), &item.look);
        if writer.count > first {
            let child = item.child.as_ref().map(|c| c.id());
            objects.push((item.object, child, first..writer.count));
        }
    }
    for ((at, label), (writer, _)) in &added {
        let slots = &encoded.layers[*at].1;
        let (used, end) = match label {
            false => (&slots.shapes, slots.shapes_end),
            true => (&slots.labels, slots.labels_end),
        };
        if used.end + writer.count > end {
            return None;
        }
    }
    let mut writes = Vec::new();
    let empty = nothing();
    for object in &patch.removed {
        for r in encoded.objects.remove(object).unwrap_or_default() {
            writes.push((r.start, empty.repeat(r.len())));
        }
    }
    for ((at, label), (writer, objects)) in added {
        let slots = &mut encoded.layers[at].1;
        let used = match label {
            false => &mut slots.shapes,
            true => &mut slots.labels,
        };
        let first = used.end;
        used.end += writer.count;
        for (object, child, r) in objects {
            let r = first + r.start..first + r.end;
            encoded.objects.entry(object).or_default().push(r.clone());
            if let Some(child) = child {
                encoded.objects.entry(child).or_default().push(r);
            }
        }
        writes.push((first, writer.bytes));
    }
    Some(PatchWrites { writes })
}

/// One flag word per instance, from `highlight`.
pub(crate) fn flag_words(encoded: &Encoded, highlight: &Highlight) -> Vec<u8> {
    let (count, objects) = (encoded.count, &encoded.objects);
    // Only a highlighted object this Scene draws dims the rest: a cross-probe marks the
    // other Document's objects on every canvas.
    let dim_rest = (highlight.marks.iter())
        .any(|(o, f)| f.contains(Flags::HIGHLIGHTED) && objects.contains_key(o));
    let base = if dim_rest {
        highlight.rest()
    } else {
        Flags::NONE
    };
    let undim = !(Flags::DIMMED.0 | Flags::MASKED.0);
    // Every instance starts at `base`, which is what an unmarked object gets: only the
    // marked objects are visited, so marking a few costs the same on any board.
    let mut words = vec![base.0; count as usize];
    let marked = (highlight.marks.iter()).filter_map(|(o, f)| Some((objects.get(o)?, *f)));
    for (ranges, mark) in marked {
        let mut flags = mark;
        if !flags.contains(Flags::HIGHLIGHTED) {
            flags |= base;
        }
        for r in ranges {
            for w in &mut words[r.start as usize..r.end as usize] {
                *w |= flags.0;
                if *w & Flags::HIGHLIGHTED.0 != 0 {
                    *w &= undim;
                }
            }
        }
    }
    if dim_rest {
        for r in &encoded.undimmed {
            for w in &mut words[r.start as usize..r.end as usize] {
                *w &= undim;
            }
        }
    }
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

struct Writer<'a> {
    bytes: Vec<u8>,
    count: u32,
    origin: Point,
    /// The look bits and opacity of the item being written.
    look_bits: u32,
    opacity: f32,
    atlas: &'a Atlas,
}

impl Writer<'_> {
    fn rel(&self, p: Point) -> [f32; 2] {
        [
            (p.x.0 - self.origin.x.0) as f32,
            (p.y.0 - self.origin.y.0) as f32,
        ]
    }

    fn push(&mut self, kind: u32, color: u32, v: [[f32; 2]; 4], label: f32) {
        for pair in v {
            for f in pair {
                self.bytes.extend_from_slice(&f.to_le_bytes());
            }
        }
        self.bytes
            .extend_from_slice(&(kind | self.look_bits).to_le_bytes());
        self.bytes.extend_from_slice(&color.to_le_bytes());
        self.bytes.extend_from_slice(&label.to_le_bytes());
        self.bytes.extend_from_slice(&self.opacity.to_le_bytes());
        self.count += 1;
    }

    /// `n` instances that draw nothing: room kept for later.
    fn nothing(&mut self, n: u32) {
        let empty = nothing();
        for _ in 0..n {
            self.bytes.extend_from_slice(&empty);
        }
        self.count += n;
    }

    fn capsule(&mut self, a: Point, b: Point, half_width: f32, color: u32, label: f32) {
        let (a, b) = (self.rel(a), self.rel(b));
        self.push(CAPSULE, color, [a, b, [half_width, 0.0], [0.0; 2]], label);
    }

    fn mesh(&mut self, mesh: &reda_text::Mesh, color: u32, label: f32) {
        for t in mesh.indices.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|k| self.rel(mesh.points[t[k] as usize]));
            self.push(TRIANGLE, color, [a, b, c, [0.0; 2]], label);
        }
    }

    /// A view label's glyphs: a quad on its atlas cell each, or its triangles when it has
    /// no cell.
    fn glyphs(&mut self, run: &GlyphRun, color: u32, label: f32) {
        let font = noto_sans();
        // nm per font unit, and the reading direction.
        let scale = run.height.0 as f64 / f64::from(font.cap_height());
        let angle = (run.rotation.0 as f64 / 1000.0).to_radians();
        let (sin, cos) = angle.sin_cos();
        let turn = |x: f64, y: f64| (x * cos - y * sin, x * sin + y * cos);
        let texel = scale * f64::from(font.units_per_em()) / f64::from(TEXELS_PER_EM);
        for g in &run.glyphs {
            let Some(cell) = self.atlas.cells.get(&g.id) else {
                let filled = filled_glyph(g.id, run.height);
                let mut mesh = filled.mesh.clone();
                for p in &mut mesh.points {
                    *p = run.place(g, *p);
                }
                self.mesh(&mesh, color, label);
                continue;
            };
            // The cell's lower-left corner, from the glyph's origin.
            let (ox, oy) = (
                g.x as f64 + f64::from(cell.origin.0) * scale,
                g.y as f64 + f64::from(cell.origin.1) * scale,
            );
            let (dx, dy) = turn(ox, oy);
            let corner = [
                (run.at.x.0 - self.origin.x.0) as f64 + dx,
                (run.at.y.0 - self.origin.y.0) as f64 + dy,
            ];
            self.push(
                GLYPH,
                color,
                [
                    corner.map(|v| v as f32),
                    [(cos * texel) as f32, (sin * texel) as f32],
                    [cell.x as f32, cell.y as f32],
                    [cell.width as f32, cell.height as f32],
                ],
                label,
            );
        }
    }

    fn primitive(&mut self, primitive: &Primitive, color: u32, look: &Look) {
        self.look_bits = if look.checker { CHECKER } else { 0 };
        self.opacity = f32::from(100 - look.transparency.min(100)) / 100.0;
        // Ink that gives way when zoomed out hides below the minimum label size, as a
        // view-only label does.
        let zoom_out = look.zoom_out.map_or(0.0, |l| l.0 as f32);
        match primitive {
            Primitive::Capsule { a, b, width } => {
                self.capsule(*a, *b, width.0 as f32 / 2.0, color, zoom_out);
            }
            Primitive::Hairline { a, b } => {
                // A capsule whose half width is given in pixels (p2.y) instead of nm.
                let (a, b) = (self.rel(*a), self.rel(*b));
                self.push(CAPSULE, color, [a, b, [0.0, 0.5], [0.0; 2]], zoom_out);
            }
            Primitive::Rect {
                center,
                size,
                rotation,
                corner_radius,
                stroke,
            } => {
                let angle = (rotation.0 as f64 / 1000.0).to_radians();
                let c = self.rel(*center);
                let half = [size.0.0 as f32 / 2.0, size.1.0 as f32 / 2.0];
                let stroke = stroke.map_or(-1.0, |w| w.0 as f32 / 2.0);
                self.push(
                    RECT,
                    color,
                    [
                        c,
                        half,
                        [angle.cos() as f32, angle.sin() as f32],
                        [corner_radius.0 as f32, stroke],
                    ],
                    zoom_out,
                );
            }
            Primitive::Ring {
                center,
                outer,
                inner,
            } => {
                let c = self.rel(*center);
                self.push(
                    RING,
                    color,
                    [c, [outer.0 as f32, inner.0 as f32], [0.0; 2], [0.0; 2]],
                    zoom_out,
                );
            }
            Primitive::Triangles(mesh) => self.mesh(mesh, color, zoom_out),
            Primitive::Glyphs(run) => {
                let label = if run.view_label {
                    run.height.0 as f32
                } else {
                    0.0
                };
                let hw = run.stroke_width.0 as f32 / 2.0;
                for s in &run.strokes {
                    self.capsule(s.a, s.b, hw, color, label);
                }
                self.mesh(&run.fill, color, label);
                self.glyphs(run, color, label);
            }
        }
    }
}
