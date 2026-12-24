//! `surfaces.json`: each solid's regions cover it once, and print lies on something that
//! can hold it.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::Uuid;

use super::{Finder, geometry::spans};
use crate::files::Document;
use crate::geometry::{Basis, CadSurface, Prism, Shape};
use crate::issue::{Code, Issue};
use crate::package::Package;
use crate::profile::check_loops;
use crate::records::{Profile, ProfileMode, Region, Scope};
use crate::rigid::{Rigid, cross, dot};
use crate::solid;

pub(super) fn check(p: &Package, issues: &mut Vec<Issue>) {
    let mut find = Finder::new(Document::Surfaces, issues);
    let mut by_solid: BTreeMap<Uuid, Vec<&Region>> = BTreeMap::new();
    let mut roles = BTreeSet::new();
    for (id, region) in &p.surfaces {
        match p.geometry.get(&region.solid) {
            None => {
                let why = format!("there is no solid {}", region.solid);
                find.add(Code::ReferenceMissing, *id, "/solid", why);
                continue;
            }
            Some(row) if !row.shape.is_solid() => {
                let why = format!("{} is a {}, not a solid", region.solid, row.shape.name());
                find.add(Code::ReferenceKind, *id, "/solid", why);
                continue;
            }
            Some(row) => one(p, region, &row.shape, &mut find),
        }
        if matches!(region.scope, Scope::Layout { .. } | Scope::Sequence {})
            && !roles.insert(region.role.as_deref())
        {
            find.add(
                Code::SurfaceRole,
                *id,
                "/role",
                "another layout or sequence has this role",
            );
        }
        by_solid.entry(region.solid).or_default().push(region);
    }
    for (id, row) in &p.geometry {
        if !row.shape.is_solid() {
            continue;
        }
        let regions = by_solid.get(id).map_or(&[][..], Vec::as_slice);
        let all = regions.iter().filter(|r| r.scope == Scope::All {}).count();
        if all != 1 {
            let mut find = Finder::new(Document::Geometry, find.issues);
            let why = format!("it has {all} `all` regions in surfaces.json, not one");
            find.add(Code::SurfaceDefault, *id, "", why);
        }
        halfspaces(p, *id, regions, p.manifest.tolerance as f64, &mut find);
        partitions(p, *id, regions, &mut find);
    }
    bands(p, &mut find);
}

/// What one region refers to, and whether it can lie where it says.
fn one(p: &Package, region: &Region, shape: &Shape, find: &mut Finder<'_>) {
    let id = region.id;
    if let Some(material) = region.material
        && !p.materials.contains_key(&material)
    {
        find.add(
            Code::ReferenceMissing,
            id,
            "/material",
            format!("there is no material {material}"),
        );
    }
    if let Some(logo) = region.logo
        && !p.evidence.contains_key(&logo)
    {
        find.add(
            Code::ReferenceMissing,
            id,
            "/logo",
            format!("there is no evidence {logo}"),
        );
    }
    if let Some(profile) = &region.profile {
        self::profile(p, profile, |code, at, why| {
            find.add(code, id, format!("/profile{at}"), why)
        });
    }
    let anchor = region.anchor().map(|a| (a, p.surfaces.get(&a)));
    match anchor {
        Some((a, None)) => {
            find.add(
                Code::ReferenceMissing,
                id,
                "/anchor",
                format!("there is no region {a}"),
            );
        }
        Some((a, Some(on))) if on.solid != region.solid || !on.is_surface() => {
            let why = format!("{a} isn't part of the same solid's surface");
            find.add(Code::SurfaceAnchor, id, "/anchor", why);
        }
        _ => {}
    }
    if region.wall().is_some_and(|w| w.axis.f64() == [0.0; 3]) {
        find.add(
            Code::SurfaceAnchor,
            id,
            "/wall/axis",
            "the axis has no direction",
        );
    }
    let faces: BTreeSet<Uuid> = match shape {
        Shape::Brep(b) => b
            .shells
            .iter()
            .flat_map(|s| s.1.iter().map(|f| f.id))
            .collect(),
        _ => BTreeSet::new(),
    };
    let mut on_face = |at: String, face: Uuid| {
        if !faces.contains(&face) {
            let why = format!("the solid has no face {face}; only a brep has named faces");
            find.add(Code::ReferenceMissing, id, at, why);
        }
    };
    match &region.scope {
        Scope::Halfspace { plane } => {
            let [x, y, z, _] = plane.f64();
            if [x, y, z] == [0.0; 3] {
                find.add(
                    Code::SurfacePlane,
                    id,
                    "/plane",
                    "the plane has no direction",
                );
            }
        }
        Scope::Partition { pieces } => {
            for (i, piece) in pieces.iter().enumerate() {
                on_face(format!("/pieces/{i}/face"), piece.face);
            }
            for (i, piece) in pieces.iter().enumerate() {
                let mut add = |code, at: String, why: &str| find.add(code, id, at, why);
                spans(&piece.loops, &format!("/pieces/{i}/loops"), &mut add);
                let [a, b, _, c, d, _] = piece.chart.f64();
                if a * d - b * c == 0.0 {
                    add(
                        Code::SurfacePlane,
                        format!("/pieces/{i}/chart"),
                        "the chart is flat",
                    );
                }
            }
        }
        Scope::Detail { face, .. } => on_face("/face".into(), *face),
        Scope::Mesh { triangles, .. } => {
            for (i, triangle) in triangles.iter().enumerate() {
                for (j, corner) in triangle.iter().enumerate() {
                    on_face(format!("/triangles/{i}/{j}/face"), corner.face);
                }
            }
        }
        Scope::Wrap { size, .. } => match shape {
            Shape::Cylinder(c) => once_round(c.radius, size[0], id, find),
            Shape::Brep(b)
                if (b.shells.iter().flat_map(|s| &s.1))
                    .any(|f| matches!(f.surface, CadSurface::Cylinder { .. })) =>
            {
                let why = "REDA can't yet check a wrap on a brep's cylinder";
                find.add(Code::SurfaceUnproven, id, "/solid", why);
            }
            _ => {
                let why = "a wrap needs a plain cylinder; use a ring on other turned bodies";
                find.add(Code::SurfaceAnchor, id, "/solid", why);
            }
        },
        Scope::Ring { .. } => ring(p, region, shape, find),
        Scope::Mark { loops, .. } => {
            for (code, i, corner, why) in check_loops(loops, p.manifest.tolerance) {
                find.add(code, id, format!("/loops/{i}/{corner}"), why);
            }
        }
        Scope::Art { .. } | Scope::All {} | Scope::Layout { .. } | Scope::Sequence {} => {}
    }
}

/// A profile that adds up, its evidence there. `add` takes the rule, the pointer inside
/// the profile and why.
pub(super) fn profile(
    p: &Package,
    profile: &Profile,
    mut add: impl FnMut(Code, &'static str, String),
) {
    if profile.mode != ProfileMode::Levelling && profile.smoothing != 0 {
        add(
            Code::MaterialProfile,
            "/smoothing",
            "must be zero unless the mode is levelling".into(),
        );
    }
    let evidence = profile.source.evidence;
    if !p.evidence.contains_key(&evidence) {
        add(
            Code::ReferenceMissing,
            "/source/evidence",
            format!("there is no evidence {evidence}"),
        );
    }
}

/// A wrap at most once round a cylinder: the nearest whole nm of its girth covers it.
fn once_round(radius: i64, width: i64, id: Uuid, find: &mut Finder<'_>) {
    let girth = (radius as f64 * std::f64::consts::TAU).round();
    if width as f64 > girth {
        let why = format!("{width} nm is more than once round; the girth is {girth} nm");
        find.add(Code::SurfaceBand, id, "/size/0", why);
    }
}

/// A ring lies on a body turned about its axis, and within it.
fn ring(p: &Package, region: &Region, shape: &Shape, find: &mut Finder<'_>) {
    let tolerance = p.manifest.tolerance as f64;
    let Scope::Ring {
        origin,
        axis,
        offset,
        length,
        start,
        sweep,
        ..
    } = &region.scope
    else {
        return;
    };
    let id = region.id;
    if start.is_some() != sweep.is_some() {
        find.add(Code::SurfaceBand, id, "", "start and sweep go together");
    }
    let (o, a) = (origin.f64(), axis.f64());
    let long = a.iter().map(|v| v * v).sum::<f64>().sqrt();
    if long == 0.0 {
        find.add(Code::SurfaceBand, id, "/axis", "the axis has no direction");
        return;
    }
    let depth = match shape {
        Shape::Cylinder(c) => c.depth,
        Shape::Prism(p) if turned(p) => p.depth,
        Shape::Prism(_) => {
            find.add(
                Code::SurfaceBand,
                id,
                "/solid",
                "the body isn't turned about the axis",
            );
            return;
        }
        _ if let (Some(proof), Some(b)) = (p.proof(region.solid), p.topology(region.solid)) => {
            let ring = Axis {
                at: o,
                along: a.map(|v| v / long),
            };
            let size = proof.furthest();
            let is_turned = |about: &Axis| {
                (b.shells.iter().flat_map(|s| &s.1))
                    .all(|f| Axis::turns(about, &f.surface, size, tolerance))
            };
            if is_turned(&ring) {
                let start = dot(o, ring.along);
                let ends = [*offset, offset.saturating_add(*length)].map(|v| start + v as f64);
                let low = -proof.reach(ring.along.map(|v| -v));
                let high = proof.reach(ring.along);
                if ends
                    .iter()
                    .any(|v| *v < low - tolerance || *v > high + tolerance)
                {
                    find.add(
                        Code::SurfaceBand,
                        id,
                        "/length",
                        "the ring runs over the end of the body",
                    );
                }
                return;
            }
            let own = (b.shells.iter().flat_map(|s| &s.1)).find_map(|f| Axis::of(&f.surface));
            if own.is_some_and(|own| is_turned(&own)) {
                let why = "the axis isn't the one the body is turned about";
                find.add(Code::SurfaceBand, id, "/axis", why);
            } else {
                let why = "REDA can't yet prove this body turned about the ring's axis";
                find.add(Code::SurfaceUnproven, id, "/axis", why);
            }
            return;
        }
        _ => {
            let why = "REDA can't yet prove this body turned about the ring's axis";
            find.add(Code::SurfaceUnproven, id, "/axis", why);
            return;
        }
    };
    // Both turn about Z through a centre: a disc's own, or the origin for a cylinder.
    let centre = match shape {
        Shape::Prism(p) => p.profile[0]
            .arc
            .map_or([0.0; 2], |a| a.centre.map(|v| v as f64)),
        _ => [0.0; 2],
    };
    let off = (o[0] - centre[0]).hypot(o[1] - centre[1]);
    let lean = a[0].hypot(a[1]) / long * depth as f64;
    if off > tolerance || lean > tolerance {
        find.add(
            Code::SurfaceBand,
            id,
            "/axis",
            "the axis isn't the one the body is turned about",
        );
        return;
    }
    let up = a[2].signum();
    let ends = [*offset, offset.saturating_add(*length)].map(|v| o[2] + up * v as f64);
    if ends
        .iter()
        .any(|z| *z < -tolerance || *z > depth as f64 + tolerance)
    {
        find.add(
            Code::SurfaceBand,
            id,
            "/length",
            "the ring runs over the end of the body",
        );
    }
}

/// A line through a point (nm) along a unit vector.
#[derive(Clone, Copy)]
struct Axis {
    at: [f64; 3],
    along: [f64; 3],
}

impl Axis {
    /// What a surface says it is turned about; `None` for one that has no single axis.
    fn of(surface: &CadSurface) -> Option<Axis> {
        let (at, along) = match surface {
            CadSurface::Cylinder { basis, .. }
            | CadSurface::Cone { basis, .. }
            | CadSurface::Torus { basis, .. } => (basis.0.f64(), normal(basis)),
            CadSurface::Revolution { origin, axis, .. } => (origin.f64(), axis.f64()),
            _ => return None,
        };
        let long = dot(along, along).sqrt();
        (long > 0.0).then(|| Axis {
            at: at.map(|v| v * 1e6),
            along: along.map(|v| v / long),
        })
    }

    /// Whether `surface` stays where it is when turned about this axis, to within
    /// `tolerance` anywhere on a body that reaches `size` from its origin. Two such
    /// surfaces only cross in circles about the axis, so a closed body of nothing else is
    /// turned about it too, however its faces are cut.
    fn turns(&self, surface: &CadSurface, size: f64, tolerance: f64) -> bool {
        let leans = |along: [f64; 3], from: [f64; 3]| {
            let far = size + dot(from, from).sqrt();
            let across = cross(along, self.along);
            dot(across, across).sqrt() * far > tolerance
        };
        let misses = |at: [f64; 3]| {
            let to = [0, 1, 2].map(|i| at[i] - self.at[i]);
            let across = cross(to, self.along);
            dot(across, across).sqrt() > tolerance
        };
        match surface {
            CadSurface::Plane(basis) => {
                let n = normal(basis);
                let long = dot(n, n).sqrt();
                long > 0.0 && !leans(n.map(|v| v / long), basis.0.f64().map(|v| v * 1e6))
            }
            CadSurface::Sphere { basis, .. } => !misses(basis.0.f64().map(|v| v * 1e6)),
            _ => Axis::of(surface).is_some_and(|own| !leans(own.along, own.at) && !misses(own.at)),
        }
    }
}

/// The Z of a basis.
fn normal(basis: &Basis<3>) -> [f64; 3] {
    match &basis.3 {
        Some(z) => z.f64(),
        None => cross(basis.1.f64(), basis.2.f64()),
    }
}

/// Whether a prism is a disc: nothing but arcs about one centre.
fn turned(p: &Prism) -> bool {
    let centre = p.profile[0].arc.map(|a| a.centre);
    centre.is_some() && p.profile.iter().all(|c| c.arc.map(|a| a.centre) == centre)
}

/// What two halfspaces have in common within a solid's box.
enum Common {
    Nothing,
    /// Something, this point well inside it.
    Around([f64; 3]),
    Unknown,
}

/// No two halfspaces of a solid take the same part of it.
fn halfspaces(
    p: &Package,
    solid: Uuid,
    regions: &[&Region],
    tolerance: f64,
    find: &mut Finder<'_>,
) {
    let planes: Vec<(Uuid, [f64; 4])> = (regions.iter())
        .filter_map(|r| match &r.scope {
            Scope::Halfspace { plane } => {
                let [x, y, z, d] = plane.f64();
                let long = (x * x + y * y + z * z).sqrt();
                (long > 0.0).then(|| (r.id, [x / long, y / long, z / long, d / long]))
            }
            _ => None,
        })
        .collect();
    if planes.len() < 2 {
        return;
    }
    let bounds = p.solid_bounds(solid, &Rigid::IDENTITY);
    for (i, (a, pa)) in planes.iter().enumerate() {
        for (b, pb) in &planes[i + 1..] {
            let common = match &bounds {
                Some(b) => {
                    let sides = (0..3).flat_map(|k| {
                        let mut up = [0.0; 4];
                        (up[k], up[3]) = (1.0, b.max[k] as f64);
                        let mut down = [0.0; 4];
                        (down[k], down[3]) = (-1.0, -b.min[k] as f64);
                        [up, down]
                    });
                    match common_point(&sides.chain([*pa, *pb]).collect::<Vec<_>>(), tolerance) {
                        Some(point) => Common::Around(point),
                        None => Common::Nothing,
                    }
                }
                // Facing away from each other with a gap between is all that can be told.
                None if opposite(pa, pb) && pa[3] + pb[3] <= tolerance => Common::Nothing,
                None => Common::Unknown,
            };
            match common {
                Common::Nothing => {}
                // Inside the solid as well, by more than any rounding: they overlap.
                Common::Around(point) if inside(p, solid, point) => {
                    let why = format!("it takes part of the solid that {b} takes too");
                    find.add(Code::SurfaceOverlap, *a, "/plane", why);
                }
                Common::Around(_) | Common::Unknown => {
                    let why = format!("REDA can't prove it apart from {b}");
                    find.add(Code::SurfaceUnproven, *a, "/plane", why);
                }
            }
        }
    }
}

/// No two regions take the same part of a face. Whole faces are told apart by their
/// names; a trimmed part, or a halfspace a face reaches into, isn't told apart yet.
fn partitions(p: &Package, solid: Uuid, regions: &[&Region], find: &mut Finder<'_>) {
    let Shape::Brep(brep) = &p.geometry[&solid].shape else {
        return;
    };
    let numbers: BTreeMap<Uuid, usize> = (brep.shells.iter().flat_map(|s| &s.1))
        .enumerate()
        .map(|(i, f)| (f.id, i))
        .collect();
    let mut taken: BTreeMap<Uuid, (Uuid, bool)> = BTreeMap::new();
    for region in regions {
        let Scope::Partition { pieces } = &region.scope else {
            continue;
        };
        for (i, piece) in pieces.iter().enumerate() {
            let whole = piece.loops.is_empty();
            let at = format!("/pieces/{i}");
            if !whole {
                let why = "REDA can't check a part of a face yet, only a whole one";
                find.add(Code::SurfaceUnproven, region.id, format!("{at}/loops"), why);
            }
            if let Some((other, all)) = taken.insert(piece.face, (region.id, whole))
                && (all || whole)
            {
                let why = format!("{other} takes this face too");
                find.add(Code::SurfaceOverlap, region.id, format!("{at}/face"), why);
            }
            for half in regions {
                let Scope::Halfspace { plane } = &half.scope else {
                    continue;
                };
                let [x, y, z, d] = plane.f64();
                let long = (x * x + y * y + z * z).sqrt();
                let clear = (p.proof(solid).zip(numbers.get(&piece.face))).is_some_and(|(s, f)| {
                    let nearest = -s.face_reach(*f, [x, y, z].map(|v| -v / long));
                    nearest >= d / long - 1e-3
                });
                if !clear {
                    let why = format!("REDA can't prove the face apart from {}", half.id);
                    find.add(Code::SurfaceUnproven, region.id, format!("{at}/face"), why);
                }
            }
        }
    }
}

fn opposite(a: &[f64; 4], b: &[f64; 4]) -> bool {
    (0..3).all(|i| (a[i] + b[i]).abs() < 1e-12)
}

/// Whether `point` is well inside the solid.
fn inside(p: &Package, solid: Uuid, point: [f64; 3]) -> bool {
    let shape = &p.geometry[&solid].shape;
    if let Some(proven) = p.proof(solid) {
        return proven.contains(point) == Some(true) && proven.distance(point) > 1.0;
    }
    let depth = match shape {
        Shape::Prism(p) => p.depth,
        Shape::Cylinder(c) => c.depth,
        _ => return false,
    } as f64;
    let wall = match shape {
        Shape::Prism(p) => solid::wall_distance(p, [point[0], point[1]]),
        Shape::Cylinder(c) => point[0].hypot(point[1]) - c.radius as f64,
        _ => return false,
    };
    wall < -1.0 && point[2] > 0.0 && point[2] < depth
}

/// A point more than `margin` inside every one of `planes`, or `None` when their common
/// part is empty or thinner than that. It is the middle of the common part's corners,
/// found from every three planes.
fn common_point(planes: &[[f64; 4]], margin: f64) -> Option<[f64; 3]> {
    let mut sum = [0.0; 3];
    let mut count = 0.0;
    let slack = |plane: &[f64; 4], p: [f64; 3]| {
        plane[3] - plane[0] * p[0] - plane[1] * p[1] - plane[2] * p[2]
    };
    for i in 0..planes.len() {
        for j in i + 1..planes.len() {
            for k in j + 1..planes.len() {
                let Some(p) = corner(&planes[i], &planes[j], &planes[k]) else {
                    continue;
                };
                if planes.iter().all(|plane| slack(plane, p) >= -1e-3) {
                    sum = [0, 1, 2].map(|i| sum[i] + p[i]);
                    count += 1.0;
                }
            }
        }
    }
    if count == 0.0 {
        return None;
    }
    let middle = sum.map(|v| v / count);
    planes
        .iter()
        .all(|plane| slack(plane, middle) > margin / 2.0)
        .then_some(middle)
}

/// Where three planes meet.
fn corner(a: &[f64; 4], b: &[f64; 4], c: &[f64; 4]) -> Option<[f64; 3]> {
    use crate::rigid::{cross, dot};
    let n = |p: &[f64; 4]| [p[0], p[1], p[2]];
    let (bc, ca, ab) = (cross(n(b), n(c)), cross(n(c), n(a)), cross(n(a), n(b)));
    let volume = dot(n(a), bc);
    if volume.abs() < 1e-9 {
        return None;
    }
    Some([0, 1, 2].map(|i| (a[3] * bc[i] + b[3] * ca[i] + c[3] * ab[i]) / volume))
}

/// Every sequence's slots, and their palettes.
fn bands(p: &Package, find: &mut Finder<'_>) {
    let mut slots: BTreeMap<Uuid, BTreeMap<u32, Uuid>> = BTreeMap::new();
    let mut doubled = BTreeSet::new();
    for (id, region) in &p.surfaces {
        let Some(band) = &region.band else {
            continue;
        };
        for (i, entry) in band.palette.iter().enumerate() {
            if !p.materials.contains_key(&entry.material) {
                let why = format!("there is no material {}", entry.material);
                find.add(
                    Code::ReferenceMissing,
                    *id,
                    format!("/band/palette/{i}/material"),
                    why,
                );
            }
        }
        if band.palette.windows(2).any(|w| w[0].colour >= w[1].colour) {
            find.add(
                Code::BandPalette,
                *id,
                "/band/palette",
                "the colours are not sorted, or repeat",
            );
        }
        let sequence = p.surfaces.get(&band.sequence);
        if !sequence.is_some_and(|s| s.scope == Scope::Sequence {} && s.solid == region.solid) {
            let why = format!("there is no sequence {} on this solid", band.sequence);
            find.add(Code::ReferenceMissing, *id, "/band/sequence", why);
        } else if slots
            .entry(band.sequence)
            .or_default()
            .insert(band.index, *id)
            .is_some()
        {
            doubled.insert(band.sequence);
            find.add(
                Code::BandIndex,
                *id,
                "/band/index",
                "another band has this place in the sequence",
            );
        }
    }
    // A place taken twice leaves another empty; saying it once is enough.
    slots.retain(|sequence, _| !doubled.contains(sequence));
    for (sequence, slots) in slots {
        if let Some((i, (_, band))) = slots
            .iter()
            .enumerate()
            .find(|(i, (index, _))| *i != **index as usize)
        {
            let why = format!("the bands of {sequence} skip place {i}");
            find.add(Code::BandIndex, *band, "/band/index", why);
        }
    }
}
