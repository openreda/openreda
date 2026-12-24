//! Native packages as the 3D Scene draws them:
//! each solid meshed once in
//! its own coordinates, its triangles split where its surface regions meet, and shared by
//! every occurrence that places it. The meshes come from the exact geometry of a checked
//! [`Package`] and are never measured: exact sizes come from `reda-package`.
//!
//! Prisms, cylinders and proven `brep`s are drawn, their marks, wraps and rings, the text a
//! Part puts in their layouts ([`NativeModel::with_print`]) and the colours it gives their
//! bands ([`NativeModel::with_bands`]). A solid that isn't proven, and pictures as print, are
//! not drawn yet; [`NativeModel::undrawn`] names each, so a view can say what it leaves out. A
//! region's finish is its material's base colour, opacity, metal, roughness, coat, emission
//! and anisotropy, varied by its recipe, height image and maps where the surface has a place
//! for them. What light does inside it is not drawn yet, and is named too.

mod bands;
mod exact;
mod finish;
mod footing;
mod print;
mod sheet;
mod texture;
mod wall;

pub use bands::{PrintBands, band_inks, misplaced_rings};
pub use exact::{Written, movement as step_movement, write as write_solid};
pub use footing::{ContactFooting, ContactShapes, Flat, Footing, Footings, Lead, Rings, THROUGH};
pub use print::{
    PartPrint, PrintFace, PrintLogo, PrintText, Support, Unprintable, Unprinted, face_key, lay,
    misplaced_marks, print_faces,
};
pub use sheet::{Tile, sheet};
pub use wall::RoundWall;

use std::collections::{BTreeMap, HashMap};
use std::f64::consts::{PI, TAU};
use std::sync::Arc;

use i_triangle::i_overlay::i_float::int::point::IntPoint;
use reda_model::{ExtrudedBody, Uuid};
use reda_package::extrusion::Look;
use reda_package::geometry::{Brep, Cylinder, Prism, Shape};
use reda_package::records::{Configuration, Material, Region, Scope, Variant};
use reda_package::{Package, Rigid, solid};
use reda_render::{SurfaceMaterial, Texture};
use reda_step::build::AssemblyBuilder;
use reda_step::{Circle, Header, Hotspot, HotspotKind, MeshOptions, Transform};

use crate::colour::material_surface;
use crate::flat;
use crate::mesh_cache::{Key, Made, MeshCache, Part};
use crate::missing::Fault;
use crate::model::Model;
use crate::scene::{Bounds3, FaceHotspots, Mesh, Scene, SceneMesh, Source};

/// How far a chord may stray inside its arc: 2 µm, well within the 10 µm a display mesh
/// may be off.
const DEVIATION: f64 = 2_000.0;
/// The largest turn one chord may take, so a small round part still looks round.
const MAX_STEP: f64 = PI / 18.0;
/// The most chords in a whole turn.
const MAX_CHORDS: usize = 720;
/// How near a plane a point counts as on it, in nm.
const ON_PLANE: f64 = 1e-3;

/// One solid's triangles in its own coordinates (mm): a mesh per region that has any.
#[derive(Clone, Debug, PartialEq)]
pub struct NativeSolid {
    pub regions: Vec<(Uuid, Arc<Mesh>)>,
}

/// One region of one occurrence, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct NativePart {
    /// The occurrences that lead to it, from a root down.
    pub path: Vec<Uuid>,
    pub solid: Uuid,
    pub region: Uuid,
    /// The material it is finished in.
    pub material: Uuid,
    pub finish: SurfaceMaterial,
    /// What varies it from place to place.
    pub texture: Option<Texture>,
    /// Takes the solid's coordinates to the Model's (mm).
    pub transform: Transform,
    /// Shared by every occurrence of the solid.
    pub mesh: Arc<Mesh>,
    /// The marks and the text on it, the first undermost.
    pub prints: Vec<PartPrint>,
}

/// Something of a package that isn't drawn yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Undrawn {
    /// The row of `geometry.json`, `surfaces.json` or `materials.json`.
    pub row: Uuid,
    /// Its `type` or `scope`, or the field of the material, as written.
    pub kind: &'static str,
}

/// One configuration of a package, finished for one variant.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NativeModel {
    pub parts: Vec<NativePart>,
    pub undrawn: Vec<Undrawn>,
    /// The marks and texts left out, and why.
    pub unprinted: Vec<Unprinted>,
    /// How many of `unprinted`, its first, are marks.
    unmarked: usize,
    /// How many of `undrawn`, its last, are effects of inks only.
    ink_effects: usize,
}

impl NativePart {
    /// Its finish, then its prints' inks.
    fn materials(&self) -> Arc<[SurfaceMaterial]> {
        let inks = self.prints.iter().map(|p| p.ink);
        std::iter::once(self.finish).chain(inks).collect()
    }

    /// What varies each of its materials; none when nothing does.
    fn textures(&self) -> Arc<[Option<Texture>]> {
        let inks = self.prints.iter().map(|p| p.texture.clone());
        let all: Vec<_> = std::iter::once(self.texture.clone()).chain(inks).collect();
        match all.iter().any(Option::is_some) {
            true => all.into(),
            false => Arc::default(),
        }
    }

    /// It as a Scene mesh, the whole Model placed by `at`, tagged with the occurrence that
    /// places its solid, and selecting its region.
    pub(crate) fn scene_mesh(&self, at: &Transform) -> SceneMesh {
        SceneMesh {
            source: Source::Body(self.path.last().copied().unwrap_or(self.solid)),
            object: Some(self.region),
            transform: at.compose(&self.transform),
            materials: self.materials(),
            prints: self.prints.iter().map(|p| p.print.clone()).collect(),
            textures: self.textures(),
            mesh: self.mesh.clone(),
        }
    }
}

impl NativeModel {
    /// `configuration` of `package` in the finishes of `variant`, or the base ones, meshed for
    /// this once.
    pub fn of(
        package: &Package,
        configuration: &Configuration,
        variant: Option<&Variant>,
    ) -> NativeModel {
        NativeModel::cached(&MeshCache::default(), package, configuration, variant)
    }

    /// [`of`](Self::of) with the meshes `cache` has, and keeping there those it hasn't.
    pub fn cached(
        cache: &MeshCache,
        package: &Package,
        configuration: &Configuration,
        variant: Option<&Variant>,
    ) -> NativeModel {
        let mut model = NativeModel::default();
        let mut solids: BTreeMap<Uuid, Option<NativeSolid>> = BTreeMap::new();
        for occurrence in package.occurrences(configuration) {
            let solid = solids.entry(occurrence.solid).or_insert_with(|| {
                let regions: Vec<&Region> = package.regions(occurrence.solid).collect();
                let shape = package.solid(occurrence.solid)?;
                let meshed = cached_solid(cache, package, occurrence.solid, shape, &regions);
                if meshed.is_none() {
                    model.undrawn.push(Undrawn {
                        row: occurrence.solid,
                        kind: shape.name(),
                    });
                }
                let print = package.surfaces.values().filter(|r| {
                    let place = matches!(
                        r.scope,
                        Scope::Layout { .. } | Scope::Sequence {} | Scope::Mark { .. }
                    );
                    let part = matches!(&r.scope, Scope::Partition { pieces }
                        if pieces.iter().any(|p| !p.loops.is_empty()));
                    let bare = matches!(r.scope, Scope::Wrap { .. } | Scope::Ring { .. })
                        && r.band.is_none();
                    r.solid == occurrence.solid && (part || !r.is_surface() && !place && !bare)
                });
                model.undrawn.extend(print.map(|r| Undrawn {
                    row: r.id,
                    kind: r.scope.name(),
                }));
                meshed
            });
            let Some(solid) = solid else {
                continue;
            };
            let transform = transform(&occurrence.placement);
            for (id, mesh) in &solid.regions {
                let region = &package.surfaces[id];
                let Some(material) =
                    package.material(variant, configuration.id, &occurrence.path, region)
                else {
                    continue;
                };
                let mut part = NativePart {
                    path: occurrence.path.clone(),
                    solid: occurrence.solid,
                    region: *id,
                    material: material.id,
                    finish: finish::shaded(material),
                    texture: None,
                    transform,
                    mesh: mesh.clone(),
                    prints: Vec::new(),
                };
                let left = part.finish(package, region, material);
                model.cannot_draw(left.into_iter());
                model.parts.push(part);
            }
        }
        model.mark(package, configuration.id, variant);
        model
    }

    /// The Model in the finishes a Part chooses by the role of a surface or a mark.
    pub fn with_finishes(
        &self,
        package: &Package,
        finishes: &BTreeMap<String, Material>,
    ) -> NativeModel {
        let mut model = self.clone();
        let chosen = |row: Uuid| {
            let row = package.surfaces.get(&row)?;
            Some((row, finishes.get(row.role.as_ref()?)?))
        };
        // Those of the texts stay the last.
        let inks = model
            .undrawn
            .split_off(model.undrawn.len() - model.ink_effects);
        let mut left = Vec::new();
        for part in &mut model.parts {
            if let Some((region, material)) = chosen(part.region) {
                left.extend(part.finish(package, region, material));
            }
            for print in &mut part.prints {
                if let Some((row, material)) = chosen(print.row) {
                    left.extend(print.finish(package, Some(material), row.profile.as_ref()));
                }
            }
        }
        model.cannot_draw(left.into_iter());
        model.undrawn.extend(inks);
        model
    }

    /// What of the Model isn't there when it is drawn: solids, marks and text. A finish
    /// drawn without all its effects is not among them.
    pub fn left_out(&self) -> impl Iterator<Item = String> + '_ {
        let undrawn = (self.undrawn.iter()).filter(|u| !finish::EFFECTS.contains(&u.kind));
        let unprinted = self.unprinted.iter();
        (undrawn.map(|u| format!("its {} {} isn't drawn", u.kind, u.row)))
            .chain(unprinted.map(|u| format!("its print {} isn't drawn: {}", u.role, u.why)))
    }

    /// What of it can't be drawn; `None` when it is drawn whole.
    pub fn fault(&self) -> Option<Fault> {
        let left_out: Vec<String> = self.left_out().collect();
        match (self.parts.is_empty(), left_out.first()) {
            (true, _) => Some(Fault::DrawsNothing),
            (false, Some(first)) => Some(Fault::Partly {
                first: first.clone(),
                count: left_out.len(),
            }),
            (false, None) => None,
        }
    }

    /// The parts as Scene meshes, the whole Model placed by `at`. Each is tagged with the
    /// occurrence that places its solid, and selects its region.
    pub fn scene_meshes(&self, at: &Transform) -> impl Iterator<Item = SceneMesh> {
        self.parts.iter().map(move |part| part.scene_mesh(at))
    }

    /// The box around what is drawn, for framing a view; `None` when nothing is.
    pub fn drawn_bounds(&self) -> Option<Bounds3> {
        (self.parts.iter())
            .filter_map(|p| Some(p.mesh.bounds()?.transformed(&p.transform)))
            .reduce(Bounds3::union)
    }
}

/// The Scene of a preview: `native` where its own coordinates put it, and an imported
/// STEP Model, when given, standing clear to its right at the same height.
pub fn preview(native: &NativeModel, step: Option<&Model>) -> Scene {
    let mut meshes: Vec<SceneMesh> = native.scene_meshes(&Transform::IDENTITY).collect();
    let step = step.filter(|m| !m.draws_nothing());
    if let Some(step) = step {
        let around = |b: Option<Bounds3>, m: &Mesh| match (b, m.bounds()) {
            (Some(a), Some(b)) => Some(a.union(b)),
            (a, b) => a.or(b),
        };
        let size = step.meshes.iter().fold(None, |b, (_, m)| around(b, m));
        let shift = match (native.drawn_bounds(), size) {
            (Some(n), Some(s)) => {
                let largest = (0..3).map(|i| n.max[i] - n.min[i]).fold(0.0, f64::max);
                n.max[0] - s.min[0] + 0.25 * largest
            }
            _ => 0.0,
        };
        let transform = Transform {
            translation: [shift, 0.0, 0.0],
            ..Transform::IDENTITY
        };
        meshes.extend(step.meshes.iter().map(|(colour, mesh)| SceneMesh {
            source: Source::Body(Uuid::NIL),
            object: None,
            transform,
            materials: Arc::from([SurfaceMaterial::matte(Model::colour(*colour, None))]),
            prints: Arc::default(),
            textures: Arc::default(),
            mesh: mesh.clone(),
        }));
    }
    Scene {
        document: Uuid::NIL,
        meshes,
        missing: Vec::new(),
        shapes: Vec::new(),
        pending: 0,
    }
}

/// An occurrence's placement in the Scene's millimetres.
pub fn transform(placement: &Rigid) -> Transform {
    Transform {
        rotation: placement.rotation,
        translation: placement.translation.map(|v| v / 1e6),
    }
}

/// A corner of a triangle: its point (nm, in the solid's coordinates) and unit normal.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Corner {
    at: [f64; 3],
    normal: [f64; 3],
}

/// A solid's triangles and faces, before its regions split them.
#[derive(Default)]
struct Raw {
    /// Each triangle and its face.
    triangles: Vec<([Corner; 3], u32)>,
    faces: FaceHotspots,
    /// The row of each face, when the solid has named ones.
    names: Vec<Option<Uuid>>,
}

impl Raw {
    fn face(
        &mut self,
        plane: Option<[f64; 3]>,
        circles: Vec<Circle>,
        points: Vec<[f64; 3]>,
    ) -> u32 {
        let centres = circles.iter().map(|c| Hotspot {
            point: c.centre,
            kind: HotspotKind::Centre,
        });
        let corners = (points.iter()).map(|p| Hotspot {
            point: p.map(|v| v / 1e6),
            kind: HotspotKind::Vertex,
        });
        self.faces.faces.push(corners.chain(centres).collect());
        self.faces.planes.push(plane);
        self.faces.circles.push(circles);
        self.faces.faces.len() as u32 - 1
    }

    /// Two triangles for the wall over the chord from `a` to `b`.
    fn wall(&mut self, a: ([f64; 2], [f64; 2]), b: ([f64; 2], [f64; 2]), depth: f64, face: u32) {
        let corner = |(p, n): ([f64; 2], [f64; 2]), z| Corner {
            at: [p[0], p[1], z],
            normal: [n[0], n[1], 0.0],
        };
        let [low_a, low_b, high_a, high_b] = [
            corner(a, 0.0),
            corner(b, 0.0),
            corner(a, depth),
            corner(b, depth),
        ];
        self.triangles.push(([low_a, low_b, high_b], face));
        self.triangles.push(([low_a, high_b, high_a], face));
    }

    /// The two flat ends of a solid: `area`'s triangles at both heights, facing out.
    fn ends(&mut self, area: &[[[f64; 2]; 3]], depth: f64, faces: [u32; 2]) {
        for t in area {
            let corner = |p: [f64; 2], z: f64, up: f64| Corner {
                at: [p[0], p[1], z],
                normal: [0.0, 0.0, up],
            };
            let [a, b, c] = *t;
            self.triangles
                .push(([a, c, b].map(|p| corner(p, 0.0, -1.0)), faces[0]));
            self.triangles
                .push(([a, b, c].map(|p| corner(p, depth, 1.0)), faces[1]));
        }
    }
}

/// [`mesh_solid`], from `cache` where it has it. The key is what the triangles come from: the
/// exact shape, the regions that take some of them, by their ids, and how finely it is cut.
/// Finishes, prints and where it is placed are no part of it.
fn cached_solid(
    cache: &MeshCache,
    package: &Package,
    solid: Uuid,
    shape: &Shape,
    regions: &[&Region],
) -> Option<NativeSolid> {
    let splits: Vec<(Uuid, &Scope)> = (regions.iter())
        .map(|r| (r.id, &r.scope))
        .filter(|(_, scope)| {
            let (all, half) = (Scope::All {}, matches!(scope, Scope::Halfspace { .. }));
            **scope == all || half || matches!(scope, Scope::Partition { .. })
        })
        .collect();
    let inputs = [
        format!("{shape:?}"),
        format!("{splits:?}"),
        format!("{DEVIATION:?} {MAX_STEP:?} {MAX_CHORDS} {ON_PLANE:?}"),
    ];
    let key = Key::of("native", &inputs.each_ref().map(|i| i.as_bytes()));
    let made = cache.get(&key, || {
        let meshed = mesh_solid(package, solid, shape, regions)?;
        Some(Made {
            meshes: (meshed.regions.into_iter())
                .map(|(region, mesh)| (Part::Region(region), mesh))
                .collect(),
            undrawn: None,
        })
    })?;
    let regions = made
        .meshes
        .into_iter()
        .filter_map(|(part, mesh)| match part {
            Part::Region(region) => Some((region, mesh)),
            Part::Colour(_) => None,
        });
    Some(NativeSolid {
        regions: regions.collect(),
    })
}

/// `shape` meshed and split by `regions`; `None` for a kind that isn't drawn yet.
fn mesh_solid(
    package: &Package,
    solid: Uuid,
    shape: &Shape,
    regions: &[&Region],
) -> Option<NativeSolid> {
    let raw = match shape {
        Shape::Prism(p) => prism(p),
        Shape::Cylinder(c) => cylinder(c),
        Shape::Brep(_) | Shape::RoundSweep(_) | Shape::TraceExtrusion(_) => {
            brep(package, solid, package.topology(solid)?)?
        }
        _ => return None,
    };
    Some(split(raw, regions))
}

/// A proven `brep`, meshed as the STEP file it would be exported as.
fn brep(package: &Package, solid: Uuid, b: &Brep) -> Option<Raw> {
    let mut builder = AssemblyBuilder::new(Header::default()).precise();
    let product = builder.product("solid");
    let written = exact::write(&mut builder, product, package, solid).ok()?;
    let options = MeshOptions {
        chord: DEVIATION / 1e6,
        angle: MAX_STEP,
    };
    let meshed = builder.finish().mesh(&options);
    let [part] = &meshed.parts[..] else {
        return None;
    };
    let [drawn] = &part.solids[..] else {
        return None;
    };
    if !meshed.warnings.is_empty() {
        return None;
    }
    let mut names: HashMap<_, Uuid> = HashMap::new();
    let rows = b.shells.iter().flat_map(|s| &s.1);
    names.extend(written.faces.iter().copied().zip(rows.map(|f| f.id)));
    let mut raw = Raw::default();
    for face in &drawn.mesh.faces {
        raw.names.push(names.get(&face.face).copied());
        raw.faces.faces.push(face.hotspots.clone());
        raw.faces.planes.push(face.plane);
        raw.faces.circles.push(face.circles.clone());
        let index = raw.faces.faces.len() as u32 - 1;
        for t in &drawn.mesh.triangles[face.triangles.clone()] {
            let corners = t.map(|i| Corner {
                at: drawn.mesh.positions[i as usize].map(|v| v * 1e6),
                normal: drawn.mesh.normals[i as usize],
            });
            raw.triangles.push((corners, index));
        }
    }
    Some(raw)
}

/// How many chords an arc of `radius` nm turning `sweep` radians is drawn with.
fn chords(radius: f64, sweep: f64) -> usize {
    let step = (2.0 * (1.0 - DEVIATION / radius).clamp(-1.0, 1.0).acos()).min(MAX_STEP);
    ((sweep.abs() / step).ceil() as usize).clamp(1, MAX_CHORDS)
}

fn cylinder(c: &Cylinder) -> Raw {
    let (radius, depth) = (c.radius as f64, c.depth as f64);
    // A multiple of four, so the box around the mesh is the solid's own.
    let count = chords(radius, TAU).next_multiple_of(4);
    let normal = |i: usize| {
        let i = i % count;
        // Exact at the quarters.
        match (4 * i).is_multiple_of(count) {
            true => [[1.0, 0.0], [0.0, 1.0], [-1.0, 0.0], [0.0, -1.0]][4 * i / count],
            false => {
                let (s, c) = (TAU * i as f64 / count as f64).sin_cos();
                [c, s]
            }
        }
    };
    let rim = |i: usize| (normal(i).map(|v| v * radius), normal(i));
    let mut raw = Raw::default();
    let circle = |z: f64| Circle {
        centre: [0.0, 0.0, z / 1e6],
        axis: [0.0, 0.0, 1.0],
        radius: radius / 1e6,
    };
    let low = raw.face(Some([0.0, 0.0, -1.0]), vec![circle(0.0)], Vec::new());
    let high = raw.face(Some([0.0, 0.0, 1.0]), vec![circle(depth)], Vec::new());
    let side = raw.face(None, vec![circle(0.0), circle(depth)], Vec::new());
    for i in 0..count {
        raw.wall(rim(i), rim(i + 1), depth, side);
        raw.ends(&[[[0.0; 2], rim(i).0, rim(i + 1).0]], depth, [low, high]);
    }
    raw
}

fn prism(p: &Prism) -> Raw {
    let depth = p.depth as f64;
    let mut raw = Raw::default();
    let corners: Vec<[f64; 2]> = p.profile.iter().map(|c| c.at.map(|v| v as f64)).collect();
    let at_height = |z: f64| corners.iter().map(|c| [c[0], c[1], z]).collect::<Vec<_>>();
    let low = raw.face(Some([0.0, 0.0, -1.0]), Vec::new(), at_height(0.0));
    let high = raw.face(Some([0.0, 0.0, 1.0]), Vec::new(), at_height(depth));
    let mut outline: Vec<IntPoint<i64>> = Vec::new();
    for (corner, next) in solid::edges(p) {
        let (a, b) = (corner.at.map(|v| v as f64), next.at.map(|v| v as f64));
        let point = |p: [f64; 2]| IntPoint::new(p[0] as i64, p[1] as i64);
        outline.push(point(a));
        let ends = [
            [a[0], a[1], 0.0],
            [b[0], b[1], 0.0],
            [a[0], a[1], depth],
            [b[0], b[1], depth],
        ];
        let Some(arc) = corner.arc else {
            // The profile runs counter-clockwise, so outside is to the right.
            let d = [b[0] - a[0], b[1] - a[1]];
            let length = d[0].hypot(d[1]);
            let n = [d[1] / length, -d[0] / length];
            let face = raw.face(Some([n[0], n[1], 0.0]), Vec::new(), ends.to_vec());
            raw.wall((a, n), (b, n), depth, face);
            continue;
        };
        let centre = arc.centre.map(|v| v as f64);
        let radius = solid::arc_radius(&arc, corner.at, next.at);
        let sweep = solid::arc_sweep(&arc, corner.at, next.at);
        let circle = |z: f64| Circle {
            centre: [centre[0] / 1e6, centre[1] / 1e6, z / 1e6],
            axis: [0.0, 0.0, 1.0],
            radius: radius / 1e6,
        };
        let face = raw.face(None, vec![circle(0.0), circle(depth)], ends.to_vec());
        let count = chords(radius, sweep);
        let start = (a[1] - centre[1]).atan2(a[0] - centre[0]);
        // Outwards from the centre where the profile bulges, towards it where it is cut in.
        let out = if arc.counter_clockwise { 1.0 } else { -1.0 };
        let rim = |i: usize| {
            let (s, c) = (start + sweep * i as f64 / count as f64).sin_cos();
            let p = match i {
                0 => a,
                i if i == count => b,
                // Whole nm, as the flat ends are triangulated on them.
                _ => [
                    (centre[0] + radius * c).round(),
                    (centre[1] + radius * s).round(),
                ],
            };
            (p, [c * out, s * out])
        };
        for i in 0..count {
            if i > 0 {
                outline.push(point(rim(i).0));
            }
            raw.wall(rim(i), rim(i + 1), depth, face);
        }
    }
    outline.dedup();
    let mut area = Vec::new();
    flat::triangulate(&vec![vec![outline]], &mut area);
    let area: Vec<_> = area
        .iter()
        .map(|t| t.map(|p| p.map(|v| v as f64)))
        .collect();
    raw.ends(&area, depth, [low, high]);
    raw
}

/// The triangles of each region: those of the faces a partition takes, those of a
/// halfspace cut off at its plane, and the rest for the `all` region. The rows come in UUID order, so a boundary two of them share
/// goes to the smaller.
fn split(raw: Raw, regions: &[&Region]) -> NativeSolid {
    let planes: Vec<(Uuid, [f64; 4])> = (regions.iter())
        .filter_map(|r| match &r.scope {
            Scope::Halfspace { plane } => {
                let [x, y, z, d] = plane.f64();
                let long = (x * x + y * y + z * z).sqrt();
                Some((r.id, [x / long, y / long, z / long, d / long]))
            }
            _ => None,
        })
        .collect();
    let rest = regions
        .iter()
        .find(|r| r.scope == Scope::All {})
        .map(|r| r.id);
    let mut faces: HashMap<Uuid, Uuid> = HashMap::new();
    for region in regions {
        if let Scope::Partition { pieces } = &region.scope {
            // A part of a face isn't drawn yet, so the face keeps its finish.
            let whole = pieces.iter().filter(|p| p.loops.is_empty());
            faces.extend(whole.map(|p| (p.face, region.id)));
        }
    }
    let mut out: BTreeMap<Uuid, Pieces> = BTreeMap::new();
    for (triangle, face) in &raw.triangles {
        let name = raw.names.get(*face as usize).copied().flatten();
        if let Some(region) = name.and_then(|n| faces.get(&n)) {
            out.entry(*region).or_default().add(triangle, *face);
            continue;
        }
        let mut left = vec![triangle.to_vec()];
        for (region, plane) in &planes {
            let mut outside = Vec::new();
            for polygon in left {
                let (taken, kept) = cut(&polygon, plane);
                if let Some(taken) = taken {
                    out.entry(*region).or_default().add(&taken, *face);
                }
                outside.extend(kept);
            }
            left = outside;
        }
        if let Some(rest) = rest {
            for polygon in &left {
                out.entry(rest).or_default().add(polygon, *face);
            }
        }
    }
    let regions = (out.into_iter())
        .filter(|(_, p)| !p.mesh.is_empty())
        .map(|(region, pieces)| (region, Arc::new(pieces.finish(&raw.faces))))
        .collect();
    NativeSolid { regions }
}

/// A region's mesh while it is put together, equal corners shared.
#[derive(Default)]
struct Pieces {
    mesh: Mesh,
    seen: HashMap<[u32; 6], u32>,
    triangle_face: Vec<u32>,
}

impl Pieces {
    /// Adds a convex polygon of `face`.
    fn add(&mut self, polygon: &[Corner], face: u32) {
        let indices: Vec<u32> = polygon.iter().map(|c| self.corner(c)).collect();
        for i in 1..indices.len().saturating_sub(1) {
            let [a, b, c] = [indices[0], indices[i], indices[i + 1]];
            // Two corners that round to one point make no triangle.
            if a != b && b != c && a != c {
                self.mesh.triangle(a, b, c);
                self.triangle_face.push(face);
            }
        }
    }

    fn corner(&mut self, c: &Corner) -> u32 {
        let at = c.at.map(|v| v / 1e6);
        let bits = |v: f64| (v as f32 + 0.0).to_bits();
        let key = [at[0], at[1], at[2], c.normal[0], c.normal[1], c.normal[2]].map(bits);
        match self.seen.get(&key) {
            Some(index) => *index,
            None => {
                let index = self.mesh.vertex(at, c.normal);
                self.seen.insert(key, index);
                index
            }
        }
    }

    fn finish(mut self, faces: &FaceHotspots) -> Mesh {
        self.mesh.hotspots = Some(Arc::new(FaceHotspots {
            triangle_face: self.triangle_face,
            ..faces.clone()
        }));
        self.mesh
    }
}

/// `polygon` cut by a plane: what is on or behind it, and what is in front.
fn cut(polygon: &[Corner], plane: &[f64; 4]) -> (Option<Vec<Corner>>, Option<Vec<Corner>>) {
    let height =
        |c: &Corner| plane[0] * c.at[0] + plane[1] * c.at[1] + plane[2] * c.at[2] - plane[3];
    let heights: Vec<f64> = polygon.iter().map(height).collect();
    if heights.iter().all(|h| *h <= ON_PLANE) {
        return (Some(polygon.to_vec()), None);
    }
    if heights.iter().all(|h| *h >= -ON_PLANE) {
        return (None, Some(polygon.to_vec()));
    }
    let (mut behind, mut front) = (Vec::new(), Vec::new());
    for i in 0..polygon.len() {
        let j = (i + 1) % polygon.len();
        let (a, b) = (&polygon[i], &polygon[j]);
        let (ha, hb) = (heights[i], heights[j]);
        if ha <= ON_PLANE {
            behind.push(*a);
        }
        if ha >= -ON_PLANE {
            front.push(*a);
        }
        if (ha < -ON_PLANE && hb > ON_PLANE) || (ha > ON_PLANE && hb < -ON_PLANE) {
            let c = crossing((a, ha), (b, hb));
            behind.push(c);
            front.push(c);
        }
    }
    (Some(behind), Some(front))
}

/// Where the edge from `a` to `b` meets the plane, at heights `ha` and `hb` over it. The
/// same point whichever way round the edge is given, so the triangles on both sides of it
/// still meet.
fn crossing((a, ha): (&Corner, f64), (b, hb): (&Corner, f64)) -> Corner {
    let ((a, ha), (b, hb)) = match a.at.partial_cmp(&b.at) {
        Some(std::cmp::Ordering::Greater) => ((b, hb), (a, ha)),
        _ => ((a, ha), (b, hb)),
    };
    let t = ha / (ha - hb);
    let mix = |p: [f64; 3], q: [f64; 3]| [0, 1, 2].map(|i| p[i] + (q[i] - p[i]) * t);
    let n = mix(a.normal, b.normal);
    let long = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    let normal = if long > 0.0 {
        n.map(|v| v / long)
    } else {
        a.normal
    };
    Corner {
        at: mix(a.at, b.at),
        normal,
    }
}

/// The native construction of an Extruded Body in the look of its Material,
/// or why its outline makes no exact solid.
pub fn extrusion(body: &ExtrudedBody) -> Result<Package, String> {
    let look = material_surface(body.material);
    let [r, g, b, alpha] = look.base.0.map(|c| f64::from(c) / 255.0);
    let linear = |c: f64| match c <= 0.040_45 {
        true => c / 12.92,
        false => ((c + 0.055) / 1.055).powf(2.4),
    };
    let look = Look {
        base: [r, g, b].map(linear),
        roughness: f64::from(look.roughness),
        metallic: f64::from(look.metallic),
        opacity: alpha,
    };
    reda_package::extrusion::package(body, &look)
}
