//! A checked package, and what can be asked of it. One only comes from [`crate::read`],
//! so everything it refers to is there and its paths lead somewhere.

use std::collections::BTreeMap;
use std::sync::Arc;

use reda_model::Uuid;

use crate::brep::{self, Explicit, Flaw};
use crate::files::{Document, PackageFiles};
use crate::geometry::{
    Basis, Brep, CadCurve, CadSurface, EdgeCurve, Geometry, Point, Shape, Vertex,
};
use crate::issue::{Code, Issue};
use crate::real::Real;
use crate::records::{Configuration, Contact, Evidence, Manifest, Material, Region, Seat, Variant};
use crate::rigid::Rigid;
use crate::solid::{self, Bounds};

/// The most solids one configuration may place, over all nesting.
pub const MAX_OCCURRENCES: usize = 1_000_000;
/// The deepest an occurrence may nest.
pub const MAX_PATH: usize = 32;

/// One native Model: exact solids, where they are in each configuration, their contacts,
/// surface regions, materials and evidence, and the variants that finish it for a Part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    /// 1 or 2: the manifest's format.
    pub format: u8,
    /// 1 or 2: the format of the evidence and the variants, which always agree.
    pub evidence_format: u8,
    pub manifest: Manifest,
    /// The digest of `package.json`: which revision of the shape this is.
    pub revision: String,
    pub geometry: BTreeMap<Uuid, Geometry>,
    pub contacts: BTreeMap<Uuid, Contact>,
    pub configurations: BTreeMap<Uuid, Configuration>,
    pub surfaces: BTreeMap<Uuid, Region>,
    pub materials: BTreeMap<Uuid, Material>,
    pub evidence: BTreeMap<Uuid, Evidence>,
    pub variants: BTreeMap<Uuid, Variant>,
    /// Each variant's digest.
    pub variant_digests: BTreeMap<Uuid, String>,
    /// The bytes it was read from, resources included.
    pub files: PackageFiles,
    /// Each `brep` that was proved to be a sound solid.
    pub(crate) proven: BTreeMap<Uuid, Arc<brep::Solid>>,
    /// Each sweep as the `brep` it makes.
    pub(crate) swept: BTreeMap<Uuid, Explicit>,
}

/// One solid where a configuration places it.
#[derive(Clone, Debug, PartialEq)]
pub struct Occurrence {
    /// The occurrences from a root down to the one that places the solid. An `assembly`
    /// it goes through isn't one of them.
    pub path: Vec<Uuid>,
    pub solid: Uuid,
    /// From the solid's coordinates to the Model's.
    pub placement: Rigid,
}

impl Package {
    /// A row of `geometry.json` that is a solid.
    pub fn solid(&self, solid: Uuid) -> Option<&Shape> {
        self.geometry
            .get(&solid)
            .map(|g| &g.shape)
            .filter(|s| s.is_solid())
    }

    /// Whether `solid` is known to be closed and free of self-intersection: a prism or a
    /// cylinder that was accepted, or a `brep` that was proved so.
    pub fn is_proven(&self, solid: Uuid) -> bool {
        match self.solid(solid) {
            Some(Shape::Prism(_) | Shape::Cylinder(_)) => true,
            Some(_) => self.proven.contains_key(&solid),
            _ => false,
        }
    }

    /// The faces, edges and corners of a `brep`, or of the solid a sweep makes; `None` for
    /// the other solids, and for a sweep REDA can't work out.
    pub fn topology(&self, solid: Uuid) -> Option<&Brep> {
        match self.solid(solid)? {
            Shape::Brep(brep) => Some(brep),
            _ => Some(&self.sweep(solid)?.brep),
        }
    }

    /// The solid a `roundSweep` or a `traceExtrusion` makes; `None` for one REDA can't
    /// work out, and for any other row.
    pub fn sweep(&self, solid: Uuid) -> Option<&Explicit> {
        self.swept.get(&solid)
    }

    /// How far the solid that is proved, drawn and exported may be from what its row
    /// says, in nm: zero but for a winding, whose helix no STEP surface follows exactly.
    pub fn fitted(&self, solid: Uuid) -> f64 {
        self.sweep(solid).map_or(0.0, |sweep| sweep.error)
    }

    /// Works every sweep out as explicit topology, and says which it can't.
    pub(crate) fn work_out_sweeps(&mut self) -> Vec<(Uuid, Flaw)> {
        let support = |id: Uuid| match &self.geometry.get(&id)?.shape {
            Shape::Support { surface } => Some(&**surface),
            _ => None,
        };
        let tolerance = self.manifest.tolerance as f64;
        let (mut swept, mut flaws) = (BTreeMap::new(), Vec::new());
        for (id, row) in &self.geometry {
            match brep::explicit(*id, &row.shape, support, tolerance) {
                Some(Ok(sweep)) => _ = swept.insert(*id, sweep),
                Some(Err(flaw)) => flaws.push((*id, flaw)),
                None => {}
            }
        }
        self.swept = swept;
        flaws
    }

    /// What a `brep` or a sweep was proved to be.
    pub fn proof(&self, solid: Uuid) -> Option<&brep::Solid> {
        self.proven.get(&solid).map(Arc::as_ref)
    }

    /// The box around `solid` placed by `at`; `None` for one that isn't proven.
    pub fn solid_bounds(&self, solid: Uuid, at: &Rigid) -> Option<Bounds> {
        let own = solid::bounds(self.solid(solid)?, self.proof(solid), at)?;
        let fitted = self.fitted(solid).ceil() as i64;
        Some(Bounds {
            min: own.min.map(|v| v - fitted),
            max: own.max.map(|v| v + fitted),
            exact: own.exact && fitted == 0,
        })
    }

    /// The volume of `solid` in nm³; `None` for one that isn't proven.
    pub fn volume(&self, solid: Uuid) -> Option<f64> {
        solid::volume(self.solid(solid)?, self.proof(solid))
    }

    /// How far `point` (nm, in the solid's coordinates) is from the solid's surface;
    /// `None` for a solid that isn't proven.
    pub fn distance_to_surface(&self, solid: Uuid, point: [f64; 3]) -> Option<f64> {
        solid::distance_to_surface(self.solid(solid)?, self.proof(solid), point)
    }

    /// [`Package::distance_to_surface`] for many points of one solid, each of which makes
    /// the next faster where the solid has no closed form.
    pub fn distances_to_surface(&self, solid: Uuid) -> Option<impl Fn([f64; 3]) -> f64 + '_> {
        let shape = self.solid(solid)?;
        let proof = self.proof(solid);
        solid::distance_to_surface(shape, proof, [0.0; 3])?;
        let probe = proof.map(brep::Solid::probe);
        Some(move |p| match &probe {
            Some(probe) => probe.distance(p),
            None => solid::distance_to_surface(shape, None, p).unwrap_or(f64::INFINITY),
        })
    }

    /// The configuration `id`, or the first when `None`.
    pub fn configuration(&self, id: Option<Uuid>) -> Result<&Configuration, Issue> {
        let found = match id {
            Some(id) => self.configurations.get(&id),
            None => self.configurations.values().next(),
        };
        found.ok_or_else(|| {
            let issue = Issue::new(
                Code::SelectionUnknown,
                Document::Configurations.file_name(),
                "the package has no such configuration",
            );
            issue.row(id.unwrap_or(Uuid::NIL))
        })
    }

    /// The variant `id`; `Ok(None)` for `None`, which is the base finish.
    pub fn variant(&self, id: Option<Uuid>) -> Result<Option<&Variant>, Issue> {
        let Some(id) = id else {
            return Ok(None);
        };
        self.variants.get(&id).map(Some).ok_or_else(|| {
            Issue::new(
                Code::SelectionUnknown,
                format!("variants/{id}.json"),
                "the package has no such finish",
            )
        })
    }

    /// Every solid `configuration` places, in the order of its roots and their children.
    pub fn occurrences(&self, configuration: &Configuration) -> Vec<Occurrence> {
        let mut out = Vec::new();
        // The package was checked, so the walk ends within its limits.
        let _ = walk(
            &self.geometry,
            &configuration.roots,
            &mut |path, solid, placement| {
                out.push(Occurrence {
                    path: path.to_vec(),
                    solid,
                    placement: *placement,
                });
            },
        );
        out
    }

    /// The placement of the solid `path` leads to.
    pub fn placement(&self, path: &[Uuid]) -> Option<(Uuid, Rigid)> {
        resolve(&self.geometry, path)
    }

    /// The box around everything `configuration` places, from exact geometry. `Err` names
    /// a solid REDA can't measure yet.
    pub fn bounds(&self, configuration: &Configuration) -> Result<Bounds, Issue> {
        let mut out: Option<Bounds> = None;
        let mut unmeasured = None;
        let walked = walk(
            &self.geometry,
            &configuration.roots,
            &mut |_, solid, placement| match self.solid_bounds(solid, placement) {
                Some(b) => out = Some(out.map_or(b, |o| o.union(b))),
                None => unmeasured = unmeasured.or(Some(solid)),
            },
        );
        match (walked, unmeasured, out) {
            (Ok(()), None, Some(bounds)) => Ok(bounds),
            (_, Some(solid), _) => {
                let kind = self.geometry[&solid].shape.name();
                let message = format!("REDA can't measure this {kind}, as it isn't proven");
                let file = Document::Geometry.file_name();
                Err(Issue::new(Code::GeometryUnproven, file, message).row(solid))
            }
            _ => {
                let file = Document::Configurations.file_name();
                Err(Issue::new(Code::PathUnknown, file, "it places nothing").row(configuration.id))
            }
        }
    }

    /// About where `configuration` is, in nm, for a package read without its proof: the box
    /// around its solids' corners and their edges that go half round or more. A bulge between
    /// those isn't seen, so nothing is measured by it. `None` when it places nothing.
    pub fn rough_bounds(&self, configuration: &Configuration) -> Option<[[f64; 3]; 2]> {
        let mut out: Option<[[f64; 3]; 2]> = None;
        let mut reach = |at: [f64; 3], by: [f64; 3]| {
            let [min, max] = out.get_or_insert([at, at]);
            for i in 0..3 {
                min[i] = min[i].min(at[i] - by[i]);
                max[i] = max[i].max(at[i] + by[i]);
            }
        };
        for placed in self.occurrences(configuration) {
            let at = &placed.placement;
            let Some(brep) = self.topology(placed.solid) else {
                if let Some(b) = self.solid_bounds(placed.solid, at) {
                    reach(b.min.map(|v| v as f64), [0.0; 3]);
                    reach(b.max.map(|v| v as f64), [0.0; 3]);
                }
                continue;
            };
            let mm = |p: &Point<3>| p.f64().map(|v| v * 1e6);
            for Vertex(_, point, _) in &brep.vertices {
                reach(at.apply(mm(point)), [0.0; 3]);
            }
            let mut poles = |list: &[(Point<3>, Real)]| {
                for (pole, _) in list {
                    reach(at.apply(mm(pole)), [0.0; 3]);
                }
            };
            for face in brep.shells.iter().flat_map(|s| &s.1) {
                if let CadSurface::Spline { poles: rows, .. } = &face.surface {
                    rows.iter().for_each(|row| poles(row));
                }
            }
            for edge in &brep.edges {
                let Some(EdgeCurve::Exact(CadCurve::Circle { basis, radius })) = &edge.curve else {
                    continue;
                };
                let [from, to] = edge.interval.f64();
                if (to - from).abs() < std::f64::consts::PI - 1e-9 {
                    continue;
                }
                let Basis(centre, x, y, _) = basis;
                let [x, y] = [x, y].map(|v| at.apply_vector(v.f64()));
                let by = std::array::from_fn(|i| x[i].hypot(y[i]));
                reach(at.apply(mm(centre)), by.map(|v| v * radius.f64() * 1e6));
            }
        }
        out
    }

    /// The surface regions of `solid` (`all`, `halfspace` and `partition`).
    pub fn regions(&self, solid: Uuid) -> impl Iterator<Item = &Region> {
        self.surfaces
            .values()
            .filter(move |r| r.solid == solid && r.is_surface())
    }

    /// The finish of `region` on the occurrence at `path`: what `variant` binds there,
    /// else the region's own.
    pub fn material(
        &self,
        variant: Option<&Variant>,
        configuration: Uuid,
        path: &[Uuid],
        region: &Region,
    ) -> Option<&Material> {
        let bound = variant.and_then(|v| {
            let key = (configuration, path, region.id);
            let at = v
                .bindings
                .binary_search_by(|b| (b.state, &b.path[..], b.region).cmp(&key));
            Some(v.bindings[at.ok()?].material)
        });
        self.materials.get(&bound.or(region.material)?)
    }

    /// Where `seat` is in the Model's coordinates, in nm.
    pub fn seat(&self, seat: &Seat) -> Option<[f64; 3]> {
        let (_, placement) = self.placement(&seat.path)?;
        Some(placement.apply(seat.seat.f64()))
    }
}

/// Why a walk over occurrences stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Something on the way isn't there, or can't be placed.
    Broken,
    TooDeep,
    TooMany,
}

type Rows = BTreeMap<Uuid, Geometry>;

/// The placement of one occurrence row in its parent.
fn local(shape: &Shape) -> Option<Rigid> {
    match shape {
        Shape::Instance(i) => Some(Rigid::of_instance(i)),
        Shape::Placement(p) => Some(Rigid::of_frame(&p.frame)),
        _ => None,
    }
}

/// Calls `found` with the path, solid and placement of everything `roots` place.
pub(crate) fn walk(
    rows: &Rows,
    roots: &[Uuid],
    found: &mut dyn FnMut(&[Uuid], Uuid, &Rigid),
) -> Result<(), Stop> {
    fn step(
        rows: &Rows,
        id: Uuid,
        parent: &Rigid,
        path: &mut Vec<Uuid>,
        steps: &mut usize,
        found: &mut dyn FnMut(&[Uuid], Uuid, &Rigid),
    ) -> Result<(), Stop> {
        if path.len() == MAX_PATH {
            return Err(Stop::TooDeep);
        }
        *steps += 1;
        if *steps > MAX_OCCURRENCES {
            return Err(Stop::TooMany);
        }
        let shape = &rows.get(&id).ok_or(Stop::Broken)?.shape;
        let placement = parent.compose(&local(shape).ok_or(Stop::Broken)?);
        let target = shape.target().ok_or(Stop::Broken)?;
        path.push(id);
        let result = match &rows.get(&target).ok_or(Stop::Broken)?.shape {
            Shape::Assembly { children } => (children.iter())
                .try_for_each(|child| step(rows, *child, &placement, path, steps, found)),
            solid if solid.is_solid() => {
                found(path, target, &placement);
                Ok(())
            }
            _ => Err(Stop::Broken),
        };
        path.pop();
        result
    }
    let mut steps = 0;
    let mut path = Vec::new();
    (roots.iter())
        .try_for_each(|root| step(rows, *root, &Rigid::IDENTITY, &mut path, &mut steps, found))
}

/// The solid at the end of `path`, and its placement: each occurrence must be a child of
/// what the one before it places. The first isn't checked to be a root.
pub(crate) fn resolve(rows: &Rows, path: &[Uuid]) -> Option<(Uuid, Rigid)> {
    let mut placement = Rigid::IDENTITY;
    let mut target: Option<Uuid> = None;
    for id in path {
        if let Some(above) = target {
            match &rows.get(&above)?.shape {
                Shape::Assembly { children } if children.contains(id) => {}
                _ => return None,
            }
        }
        let shape = &rows.get(id)?.shape;
        placement = placement.compose(&local(shape)?);
        target = shape.target();
    }
    let solid = target?;
    rows.get(&solid)?
        .shape
        .is_solid()
        .then_some((solid, placement))
}
