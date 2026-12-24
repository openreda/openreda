//! The 3D Scene: what a board looks like in 3D, as a list of placed, coloured meshes.

use std::fmt::Write as _;
use std::sync::Arc;

use reda_model::{Side, Uuid};
use reda_render::{Art, Print, Rgba, SurfaceMaterial, Texture};
use reda_step::{Circle, Hotspot, Transform};

use crate::mechanical::TrueShape;
use crate::missing::Missing;

/// A board drawn in 3D: every mesh a 3D view or a Board Image draws, in build order.
///
/// Coordinates are millimetres in the board's own frame: x and y as on the 2D canvas
/// (y up), z up out of the top side. The board's bottom surface is at z = 0 and its top
/// surface at its Stackup thickness. It holds no design data of its own and no camera.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    /// The PCB Document it was built from.
    pub document: Uuid,
    pub meshes: Vec<SceneMesh>,
    /// The Bodies it should show and can't. Nothing is drawn for them.
    pub missing: Vec<Missing>,
    /// The true shapes of the Bodies and the board drawn, which distances and heights come
    /// from. One that isn't here is only a mesh.
    pub shapes: Vec<TrueShape>,
    /// How many Models it places that are still being read or meshed. They are not drawn yet,
    /// which is no fault of theirs.
    pub pending: usize,
}

/// One mesh, placed, with its surface materials and print.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneMesh {
    /// What the mesh draws: the Show set kind and the snapshot name come from it.
    pub source: Source,
    /// The object selecting the mesh selects: a Footprint instance for its Pads,
    /// silkscreen and Body, a Track, a Via, a Zone, a text. `None` for the board and the
    /// mask, which belong to no one object.
    pub object: Option<Uuid>,
    /// Takes the mesh's own coordinates to the board's.
    pub transform: Transform,
    /// The material of each of the mesh's surface regions ([`Mesh::regions`]), never none,
    /// and then the ink of each of `prints`. Below 255 alpha a region is translucent and is
    /// drawn after the opaque ones, the meshes back to front ([`Scene::draw_order`]).
    pub materials: Arc<[SurfaceMaterial]>,
    /// The text printed on it, the first undermost. It is no part of the mesh: nothing is
    /// measured from it or picked on it.
    pub prints: Arc<[Print]>,
    /// What varies each of `materials` from place to place; empty when nothing does. It is no
    /// part of the mesh either.
    pub textures: Arc<[Option<Texture>]>,
    /// Shared with the build that made it when an edit left it unchanged.
    pub mesh: Arc<Mesh>,
}

/// What a [`SceneMesh`] draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// The bare board: its faces, its edge and its hole walls, in the core colour.
    Board,
    /// The solder mask over one side, with its openings cut out.
    SolderMask(Side),
    /// Copper on one outer Layer, other than Pads: Tracks, Vias, Zone fills, copper text
    /// and drawing.
    Copper(Side),
    /// A Pad's copper on one outer Layer, in the surface finish colour.
    Finish(Side),
    /// Copper on an inner Layer, by the Layer's UUID, Pads included: a thin slab inside
    /// the board solid, seen from either side when the board is faded.
    InnerCopper(Uuid),
    Silkscreen(Side),
    /// One of a Footprint's Bodies, by the Body's UUID; its `object` is the placed
    /// Footprint.
    Body(Uuid),
    /// A Height Area on one side: its Keepout's area as a translucent prism from the
    /// board surface out to its `max_height`; its `object` is the Keepout.
    HeightArea(Side),
}

impl Source {
    /// The Show set kind it belongs to.
    pub fn kind(self) -> ShowKind {
        match self {
            Source::Board => ShowKind::Board,
            Source::SolderMask(_) => ShowKind::SolderMask,
            Source::Copper(_) | Source::Finish(_) | Source::InnerCopper(_) => ShowKind::Copper,
            Source::Silkscreen(_) => ShowKind::Silkscreen,
            Source::Body(_) => ShowKind::Bodies,
            Source::HeightArea(_) => ShowKind::HeightAreas,
        }
    }

    /// Whether it throws shadows: the
    /// solids do. A film lies on the board, whose shadow would hide its own, and a Height
    /// Area is a mark, not a part.
    pub fn casts(self) -> bool {
        match self {
            Source::Board | Source::Body(_) => true,
            Source::SolderMask(_)
            | Source::Copper(_)
            | Source::Finish(_)
            | Source::InnerCopper(_)
            | Source::Silkscreen(_)
            | Source::HeightArea(_) => false,
        }
    }

    /// The side of the board it is on, for a film on one side (a Height Area is a solid,
    /// not a film).
    pub fn side(self) -> Option<Side> {
        match self {
            Source::SolderMask(s)
            | Source::Copper(s)
            | Source::Finish(s)
            | Source::Silkscreen(s) => Some(s),
            Source::Board | Source::InnerCopper(_) | Source::Body(_) | Source::HeightArea(_) => {
                None
            }
        }
    }

    /// The name a snapshot writes.
    pub fn name(self) -> String {
        let side = |s: Side| match s {
            Side::Top => "top",
            Side::Bottom => "bottom",
        };
        match self {
            Source::Board => "board".into(),
            Source::SolderMask(s) => format!("mask_{}", side(s)),
            Source::Copper(s) => format!("copper_{}", side(s)),
            Source::Finish(s) => format!("finish_{}", side(s)),
            Source::InnerCopper(_) => "copper_inner".into(),
            Source::Silkscreen(s) => format!("silkscreen_{}", side(s)),
            Source::Body(_) => "body".into(),
            Source::HeightArea(s) => format!("height_area_{}", side(s)),
        }
    }
}

pub use reda_model::ShowKind;

/// A triangle list in its own coordinates (millimetres): each triangle is three indices
/// into `positions`, counter-clockwise seen from outside, where its vertices' `normals`
/// point.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    /// Each vertex's surface region, an index into its [`SceneMesh::materials`]; a
    /// triangle's vertices share one. Empty when the whole mesh is region 0.
    pub regions: Vec<u16>,
    /// The Hotspots of the faces its triangles came from, for a mesh of a Model read
    /// with its exact geometry; `None` for one that has only triangles, whose Hotspots
    /// are its vertices ([`Scene::snap`]).
    pub hotspots: Option<Arc<FaceHotspots>>,
}

/// Which face each triangle of a [`Mesh`] belongs to, and what each face offers a
/// pointer from its exact geometry, in the mesh's own coordinates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FaceHotspots {
    /// Each face's Hotspots.
    pub faces: Vec<Vec<Hotspot>>,
    /// Each face's outward unit normal when it is planar ([`reda_step::MeshFace::plane`]).
    pub planes: Vec<Option<[f64; 3]>>,
    /// Each face's circular edges.
    pub circles: Vec<Vec<Circle>>,
    /// For each triangle, its face: an index into `faces`.
    pub triangle_face: Vec<u32>,
}

impl FaceHotspots {
    /// The Hotspots of the face triangle `triangle` belongs to.
    pub fn of_triangle(&self, triangle: usize) -> &[Hotspot] {
        (self.triangle_face.get(triangle))
            .and_then(|&f| self.faces.get(f as usize))
            .map_or(&[], Vec::as_slice)
    }
}

impl Mesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// The box around its vertices, in its own coordinates; `None` when it has none.
    pub fn bounds(&self) -> Option<Bounds3> {
        let mut it = self.positions.iter().map(|p| p.map(f64::from));
        let first = it.next()?;
        Some(it.fold(Bounds3::of_point(first), |b, p| b.with(p)))
    }

    /// Adds a vertex and returns its index.
    pub(crate) fn vertex(&mut self, position: [f64; 3], normal: [f64; 3]) -> u32 {
        let index = self.positions.len() as u32;
        self.positions.push(position.map(|v| v as f32));
        self.normals.push(normal.map(|v| v as f32));
        index
    }

    pub(crate) fn triangle(&mut self, a: u32, b: u32, c: u32) {
        self.indices.extend([a, b, c]);
    }

    /// Appends `other`'s vertices and triangles.
    pub(crate) fn append(&mut self, other: &Mesh) {
        let base = self.positions.len() as u32;
        if !self.regions.is_empty() || !other.regions.is_empty() {
            self.regions.resize(self.positions.len(), 0);
            self.regions.extend_from_slice(&other.regions);
            self.regions
                .resize(self.positions.len() + other.positions.len(), 0);
        }
        self.positions.extend_from_slice(&other.positions);
        self.normals.extend_from_slice(&other.normals);
        self.indices.extend(other.indices.iter().map(|i| i + base));
    }
}

/// An axis-aligned box, in millimetres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds3 {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Bounds3 {
    pub fn of_point(p: [f64; 3]) -> Bounds3 {
        Bounds3 { min: p, max: p }
    }

    pub fn with(self, p: [f64; 3]) -> Bounds3 {
        Bounds3 {
            min: [0, 1, 2].map(|i| self.min[i].min(p[i])),
            max: [0, 1, 2].map(|i| self.max[i].max(p[i])),
        }
    }

    pub fn union(self, other: Bounds3) -> Bounds3 {
        self.with(other.min).with(other.max)
    }

    pub fn centre(&self) -> [f64; 3] {
        [0, 1, 2].map(|i| (self.min[i] + self.max[i]) / 2.0)
    }

    /// The box around this one moved by `t`.
    pub fn transformed(&self, t: &Transform) -> Bounds3 {
        let corners = (0..8).map(|n| {
            let pick = |i: usize| match n >> i & 1 {
                0 => self.min[i],
                _ => self.max[i],
            };
            t.apply([pick(0), pick(1), pick(2)])
        });
        let mut corners = corners.map(Bounds3::of_point);
        let first = corners.next().expect("eight corners");
        corners.fold(first, Bounds3::union)
    }
}

/// Which way a view looks at the board, for ordering translucent meshes and snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Facing {
    /// From above, looking down −z.
    Top,
    /// From below, looking up +z.
    Bottom,
}

impl SceneMesh {
    /// Whether any of it is see-through.
    pub fn is_translucent(&self) -> bool {
        self.materials.iter().any(SurfaceMaterial::is_translucent)
    }

    /// The colour of its first surface region: the whole of it, for a mesh with one.
    pub fn colour(&self) -> Rgba {
        self.materials.first().map_or(Rgba([0; 4]), |m| m.base)
    }

    /// Gives every region the colour `f` makes of its own, its finish kept.
    pub fn recolour(&mut self, f: impl Fn(Rgba) -> Rgba) {
        self.materials = (self.materials.iter())
            .map(|m| m.recoloured(f(m.base)))
            .collect();
    }

    /// Gives every region `share` of the light it gives off.
    pub fn dim_glow(&mut self, share: f32) {
        self.materials = self.materials.iter().map(|m| m.glowing(share)).collect();
    }

    /// The box around it on the board; `None` for an empty mesh.
    pub fn bounds(&self) -> Option<Bounds3> {
        Some(self.mesh.bounds()?.transformed(&self.transform))
    }
}

impl Scene {
    /// The box around every mesh; `None` for an empty Scene.
    pub fn bounds(&self) -> Option<Bounds3> {
        self.meshes
            .iter()
            .filter_map(SceneMesh::bounds)
            .reduce(Bounds3::union)
    }

    /// The meshes of `source`.
    pub fn of(&self, source: Source) -> impl Iterator<Item = &SceneMesh> {
        self.meshes.iter().filter(move |m| m.source == source)
    }

    /// The meshes `object` draws.
    pub fn of_object(&self, object: Uuid) -> impl Iterator<Item = &SceneMesh> {
        self.meshes.iter().filter(move |m| m.object == Some(object))
    }

    /// The order to draw the meshes in, seen from `direction` (the way the view looks,
    /// in board coordinates): the opaque meshes in build order, then the translucent ones
    /// farthest first, ties kept in build order.
    pub fn draw_order(&self, direction: [f64; 3]) -> Vec<usize> {
        let depth = |i: usize| {
            let c = self.meshes[i].bounds().map_or([0.0; 3], |b| b.centre());
            c[0] * direction[0] + c[1] * direction[1] + c[2] * direction[2]
        };
        let (mut clear, opaque): (Vec<usize>, Vec<usize>) =
            (0..self.meshes.len()).partition(|&i| self.meshes[i].is_translucent());
        clear.sort_by(|&a, &b| depth(b).total_cmp(&depth(a)));
        opaque.into_iter().chain(clear).collect()
    }

    /// The Scene as text for snapshot tests, one mesh per line in [`draw_order`] seen
    /// from `facing`: its source, the object it selects, its transform, the colour of
    /// each surface region and its triangle count. Vertices are left out, so a snapshot does not churn with
    /// tessellation details.
    ///
    /// [`draw_order`]: Scene::draw_order
    pub fn to_text(&self, facing: Facing) -> String {
        let direction = match facing {
            Facing::Top => [0.0, 0.0, -1.0],
            Facing::Bottom => [0.0, 0.0, 1.0],
        };
        let mut out = String::new();
        for i in self.draw_order(direction) {
            let m = &self.meshes[i];
            let object = m.object.map_or("-".to_owned(), |o| o.to_string());
            let colours: Vec<String> = (m.materials.iter())
                .map(|m| {
                    let [r, g, b, a] = m.base.0;
                    format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
                })
                .collect();
            write!(
                out,
                "{} {} {} {} {}",
                m.source.name(),
                object,
                transform_text(&m.transform),
                colours.join(","),
                m.mesh.triangle_count(),
            )
            .expect("writing to a String");
            for print in m.prints.iter() {
                match &print.art {
                    Art::Line(line) => write!(out, " {:?}", line.text()),
                    Art::Round(line, _) => write!(out, " round {:?}", line.text()),
                    Art::Band(b) => write!(out, " band {:.3}..{:.3}", b.from, b.to),
                }
                .expect("writing to a String");
            }
            out.push('\n');
        }
        out
    }
}

/// A transform as `[r00 r01 r02 tx; r10 r11 r12 ty; r20 r21 r22 tz]`, rounded to the
/// micrometre and the millionth.
fn transform_text(t: &Transform) -> String {
    let n = |v: f64, digits: usize| {
        let s = format!("{v:.digits$}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        match s {
            "-0" | "" => "0".to_owned(),
            s => s.to_owned(),
        }
    };
    let rows: Vec<String> = (0..3)
        .map(|i| {
            let r = &t.rotation[i];
            format!(
                "{} {} {} {}",
                n(r[0], 6),
                n(r[1], 6),
                n(r[2], 6),
                n(t.translation[i], 3)
            )
        })
        .collect();
    format!("[{}]", rows.join("; "))
}
