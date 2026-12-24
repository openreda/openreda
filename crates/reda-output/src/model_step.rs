//! One of REDA's own Models as an exact STEP:
//! its solids' own planes,
//! cylinders, cones, spheres and rings, never a mesh, as an AP214 assembly that follows
//! the package's occurrences.
//!
//! The same Model is written twice. The *ordinary* file has a product for every
//! occurrence; the *shared* one has a product for each solid and assembly that looks the
//! same, placed as often as it occurs. Each is packed the same way and read back from its
//! final bytes by [`verify_model_step`], and the shared one is taken when it passes and is
//! strictly smaller. When neither passes there is no file, so whatever was at the
//! destination stays.
//!
//! The tree is `<name>` holding one product per root occurrence, and so on down. Each use
//! is named by the UUID of its row in `geometry.json`, which is how the check finds it.
//! Coordinates are the Model's own, in mm.

use std::collections::{BTreeMap, HashMap};

use reda_3d::{NativeModel, native_transform, step_movement, write_solid};
use reda_model::Uuid;
use reda_package::geometry::Shape;
use reda_package::records::{Configuration, Material, Scope, Seat, Variant};
use reda_package::{Occurrence, Package, Rigid};
use reda_step::build::{AssemblyBuilder, ProductId, Rgba};
use reda_step::{Compression, Header, MeshOptions, Node, StepModel, Transform};

/// Above this many placed solids only the shared file is made: the ordinary one could
/// never be the smaller.
pub const SHARE_LIMIT: usize = 2_000;

/// How finely the file is meshed to check it, in mm.
const CHORD: f64 = 0.0005;

/// What a Model's STEP is made from.
#[derive(Clone, Copy, Debug)]
pub struct ModelStepInput<'a> {
    pub package: &'a Package,
    pub configuration: &'a Configuration,
    /// Whose finishes colour it; the base ones when `None`.
    pub variant: Option<&'a Variant>,
    /// The finishes a Part chooses, by the role of a surface, over those.
    pub finishes: Option<&'a BTreeMap<String, Material>>,
    /// The Model's name: the top assembly's.
    pub name: &'a str,
    /// The REDA version, for the header's originating system.
    pub version: &'a str,
    pub compression: Compression,
}

/// A contact of the Model found in the file, by the occurrence that carries it.
#[derive(Clone, Debug, PartialEq)]
pub struct StepContact {
    pub id: Uuid,
    pub number: String,
    /// The occurrences from a root down to the solid the contact is on, as the file names
    /// them.
    pub path: Vec<Uuid>,
    /// Where the file puts its seat, in the Model's coordinates, in nm.
    pub seat: [f64; 3],
}

/// A STEP that was read back and found to be the Model.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelStep {
    pub bytes: Vec<u8>,
    /// Whether repeated solids are one product placed several times.
    pub shared: bool,
    /// How many solids the file defines, and how many it places.
    pub definitions: usize,
    pub occurrences: usize,
    /// The furthest a decimal moved an authored point, in nm: over zero only for a `brep`
    /// whose `allowanceNm` lets it.
    pub movement: f64,
    /// The furthest anything read back was from the exact Model, in nm.
    pub drift: f64,
    /// The configuration's contacts, as they were found in the file.
    pub contacts: Vec<StepContact>,
    /// Finishes the file can't show, and why.
    pub notes: Vec<String>,
}

/// Writes and checks the STEP. `Err` says why there is none.
pub fn model_step(input: &ModelStepInput<'_>) -> Result<ModelStep, String> {
    let occurrences = input.package.occurrences(input.configuration);
    let movement = movement(input, &occurrences)?;
    let looks = Looks::of(input, &occurrences);
    let candidate = |shared: bool| -> Result<ModelStep, String> {
        let (model, definitions) = build(input, &looks, shared)?;
        let bytes = reda_step::encode(&model, input.compression);
        let Verified { drift, contacts } = verify(&bytes, input, &occurrences, &looks)?;
        Ok(ModelStep {
            bytes,
            shared,
            definitions,
            occurrences: occurrences.len(),
            movement,
            drift,
            contacts,
            notes: looks.notes.clone(),
        })
    };
    let shared = candidate(true);
    if occurrences.len() > SHARE_LIMIT {
        return shared;
    }
    match (candidate(false), shared) {
        (Ok(ordinary), Ok(shared)) if shared.bytes.len() < ordinary.bytes.len() => Ok(shared),
        (Ok(ordinary), _) => Ok(ordinary),
        (Err(_), shared) => shared,
    }
}

/// Reads the final bytes back and holds them against the exact Model. The same number of
/// solids must be placed by the same occurrences within the package's tolerance; each must
/// be closed, face outwards, have every corner of its mesh on the exact surface, and have
/// the exact box and volume; each face must have its colour; and each contact's seat must
/// be where the Model has it, on the solid at the end of its path. Returns the furthest
/// anything was off, in nm.
pub fn verify_model_step(bytes: &[u8], input: &ModelStepInput<'_>) -> Result<f64, String> {
    let occurrences = input.package.occurrences(input.configuration);
    let looks = Looks::of(input, &occurrences);
    verify(bytes, input, &occurrences, &looks).map(|found| found.drift)
}

/// The furthest a decimal moves a point, when every solid it moves allows that much.
fn movement(input: &ModelStepInput<'_>, occurrences: &[Occurrence]) -> Result<f64, String> {
    let package = input.package;
    let mut most = 0.0f64;
    let mut seen: BTreeMap<Uuid, f64> = BTreeMap::new();
    for occurrence in occurrences {
        let own = *(seen.entry(occurrence.solid))
            .or_insert_with(|| step_movement(package, occurrence.solid));
        let bounds = (package.solid_bounds(occurrence.solid, &Rigid::IDENTITY))
            .ok_or_else(|| unproven(package, occurrence.solid))?;
        let reach = (bounds.min.iter().chain(&bounds.max))
            .fold(0.0, |m: f64, v| m.max(v.unsigned_abs() as f64));
        let mut moved = own;
        for id in &occurrence.path {
            let Some(Shape::Placement(at)) = package.geometry.get(id).map(|g| &g.shape) else {
                continue;
            };
            let error = |p: &reda_package::geometry::Point<3>| {
                p.0.iter().map(|r| r.decimal_error()).fold(0.0, f64::max)
            };
            let far = reach
                + occurrence
                    .placement
                    .translation
                    .iter()
                    .fold(0.0, |m: f64, v| m.max(v.abs()));
            let turn = error(&at.frame.x).max(error(&at.frame.y));
            moved += 3f64.sqrt() * (error(&at.frame.origin) + 4.0 * turn * far);
        }
        let allowed = match package.solid(occurrence.solid) {
            Some(Shape::Brep(b)) => b.allowance_nm as f64,
            Some(Shape::TraceExtrusion(e)) => e.allowance_nm.f64(),
            // A bar along a line or an arc is a cylinder or a ring whose middle is worked
            // out, and a winding is fitted: both within what the package may be off.
            Some(Shape::RoundSweep(_)) => package.manifest.tolerance as f64,
            _ => 0.0,
        };
        if moved.is_infinite() {
            return Err(format!(
                "a knot, weight or focal length of solid {} is a fraction no decimal can write, \
                 and REDA can't bound how far that moves its surface, whatever its \
                 `allowanceNm`",
                occurrence.solid
            ));
        }
        if moved > allowed {
            let why = match allowed == 0.0 {
                true => "it has no `allowanceNm`".to_owned(),
                false => format!("its `allowanceNm` is {allowed}"),
            };
            return Err(format!(
                "a coordinate of solid {} is a fraction no decimal can write; writing it would \
                 move the solid by up to {moved:.1e} nm, and {why}",
                occurrence.solid
            ));
        }
        most = most.max(moved);
    }
    Ok(most)
}

fn unproven(package: &Package, solid: Uuid) -> String {
    let kind = package.solid(solid).map_or("row", Shape::name);
    format!("REDA hasn't proved the {kind} {solid} closed and sound, so it can't be exported")
}

/// The colour of each face of each placed solid.
struct Looks {
    /// By occurrence path: the solid's own colour, and those of its faces that differ.
    faces: BTreeMap<Vec<Uuid>, Look>,
    notes: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct Look {
    base: Option<[u8; 4]>,
    faces: BTreeMap<usize, [u8; 4]>,
}

impl Look {
    fn face(&self, face: usize) -> Option<[u8; 4]> {
        self.faces.get(&face).copied().or(self.base)
    }
}

impl Looks {
    /// From the solids as they are drawn, which are cut where regions meet. A STEP face has
    /// one colour, so one that several regions share keeps the solid's own.
    fn of(input: &ModelStepInput<'_>, occurrences: &[Occurrence]) -> Looks {
        let package = input.package;
        let mut drawn = NativeModel::of(package, input.configuration, input.variant);
        if let Some(finishes) = input.finishes {
            drawn = drawn.with_finishes(package, finishes);
        }
        let mut parts: HashMap<&[Uuid], Vec<&reda_3d::NativePart>> = HashMap::new();
        for part in &drawn.parts {
            parts.entry(&part.path).or_default().push(part);
        }
        let mut faces = BTreeMap::new();
        let mut cut: BTreeMap<Uuid, usize> = BTreeMap::new();
        for occurrence in occurrences {
            let mut look = Look::default();
            let mut taken: BTreeMap<usize, Vec<(Uuid, [u8; 4])>> = BTreeMap::new();
            for part in parts.get(&occurrence.path[..]).into_iter().flatten() {
                let colour = part.finish.base.0;
                let region = &package.surfaces[&part.region];
                if region.scope == (Scope::All {}) {
                    look.base = Some(colour);
                }
                let owned = part.mesh.hotspots.iter().flat_map(|h| &h.triangle_face);
                let mut owned: Vec<usize> = owned.map(|f| *f as usize).collect();
                owned.sort_unstable();
                owned.dedup();
                for face in owned {
                    taken.entry(face).or_default().push((part.region, colour));
                }
            }
            let round = matches!(package.solid(occurrence.solid), Some(Shape::Cylinder(_)));
            for (face, regions) in taken {
                match &regions[..] {
                    [(_, colour)] if Some(*colour) != look.base => {
                        look.faces.insert(face, *colour);
                        // A cylinder's wall is written as two halves.
                        if round && face == 2 {
                            look.faces.insert(3, *colour);
                        }
                    }
                    [_] => {}
                    several => {
                        for (region, colour) in several {
                            if Some(*colour) != look.base {
                                *cut.entry(*region).or_default() += 1;
                            }
                        }
                    }
                }
            }
            faces.insert(occurrence.path.clone(), look);
        }
        let mut notes: Vec<String> = cut
            .into_iter()
            .map(|(region, count)| {
                format!(
                    "region {region} covers part of {count} placed faces, which keep the \
                     solid's own colour: a STEP face has one colour"
                )
            })
            .collect();
        notes.extend(
            drawn
                .undrawn
                .iter()
                .map(|u| format!("{} {} isn't written", u.kind, u.row)),
        );
        // Ink is no part of a solid. Bands that wait for a value are named above.
        let waits = |id: &Uuid| drawn.undrawn.iter().any(|u| u.row == *id);
        let placed = |solid: Uuid| occurrences.iter().any(|o| o.solid == solid);
        notes.extend(
            (package.surfaces.values())
                .filter(|r| !r.is_surface() && !matches!(r.scope, Scope::Sequence {}))
                .filter(|r| placed(r.solid) && !waits(&r.id))
                .map(|r| {
                    let what = match r.scope {
                        Scope::Layout { .. } => "the text in the layout",
                        _ => r.scope.name(),
                    };
                    let id = r.id.to_string();
                    let name = r.role.as_deref().unwrap_or(&id);
                    format!("{what} {name} isn't written: a STEP holds no print")
                }),
        );
        Looks { faces, notes }
    }
}

/// A product already made, by what it is and how it looks.
#[derive(PartialEq, Eq, Hash)]
enum Made {
    Solid(Uuid, Look),
    /// The assembly and the numbers of its children's products.
    Assembly(Uuid, Vec<usize>),
}

struct Tree<'a> {
    b: AssemblyBuilder,
    input: &'a ModelStepInput<'a>,
    looks: &'a Looks,
    shared: bool,
    made: HashMap<Made, usize>,
    products: Vec<ProductId>,
    definitions: usize,
}

fn build(
    input: &ModelStepInput<'_>,
    looks: &Looks,
    shared: bool,
) -> Result<(StepModel, usize), String> {
    let header = Header {
        name: input.name.to_owned(),
        originating_system: format!("REDA {}", input.version),
        ..Header::default()
    };
    let mut b = AssemblyBuilder::new(header).precise();
    let top = b.product(input.name);
    let mut tree = Tree {
        b,
        input,
        looks,
        shared,
        made: HashMap::new(),
        products: Vec::new(),
        definitions: 0,
    };
    let mut path = Vec::new();
    tree.children(top, &input.configuration.roots, &mut path)?;
    Ok((tree.b.finish(), tree.definitions))
}

impl Tree<'_> {
    /// Makes the product of each of `rows` and places them all in `parent`.
    fn children(
        &mut self,
        parent: ProductId,
        rows: &[Uuid],
        path: &mut Vec<Uuid>,
    ) -> Result<(), String> {
        let made = self.products_of(rows, path)?;
        self.place(parent, rows, &made);
        Ok(())
    }

    fn products_of(&mut self, rows: &[Uuid], path: &mut Vec<Uuid>) -> Result<Vec<usize>, String> {
        rows.iter()
            .map(|row| {
                path.push(*row);
                let made = self.target(*row, path);
                path.pop();
                made
            })
            .collect()
    }

    fn place(&mut self, parent: ProductId, rows: &[Uuid], made: &[usize]) {
        for (row, child) in rows.iter().zip(made) {
            let at = match &self.input.package.geometry[row].shape {
                Shape::Instance(i) => Rigid::of_instance(i),
                Shape::Placement(p) => Rigid::of_frame(&p.frame),
                _ => Rigid::IDENTITY,
            };
            let child = self.products[*child];
            (self.b).place(parent, child, &row.to_string(), &native_transform(&at));
        }
    }

    /// The number of the product occurrence `row` places.
    fn target(&mut self, row: Uuid, path: &mut Vec<Uuid>) -> Result<usize, String> {
        let package = self.input.package;
        let missing = || format!("{row} places nothing");
        let target = (package.geometry.get(&row))
            .and_then(|g| g.shape.target())
            .ok_or_else(missing)?;
        let shape = &package.geometry.get(&target).ok_or_else(missing)?.shape;
        if let Shape::Assembly { children } = shape {
            let made = self.products_of(children, path)?;
            let key = Made::Assembly(target, made.clone());
            if let Some(known) = self.made.get(&key).filter(|_| self.shared) {
                return Ok(*known);
            }
            let product = self.b.product(&target.to_string());
            self.place(product, children, &made);
            return Ok(self.keep(key, product));
        }
        let look = self.looks.faces.get(&path[..]).cloned().unwrap_or_default();
        let key = Made::Solid(target, look.clone());
        if let Some(known) = self.made.get(&key).filter(|_| self.shared) {
            return Ok(*known);
        }
        let product = self.b.product(&target.to_string());
        let written = write_solid(&mut self.b, product, package, target)
            .map_err(|why| format!("solid {target}: {why}"))?;
        if let Some(base) = look.base {
            self.b.colour(written.solid, Rgba(base));
        }
        for (face, colour) in &look.faces {
            if let Some(face) = written.faces.get(*face) {
                self.b.colour(*face, Rgba(*colour));
            }
        }
        self.definitions += 1;
        Ok(self.keep(key, product))
    }

    fn keep(&mut self, key: Made, product: ProductId) -> usize {
        self.products.push(product);
        let number = self.products.len() - 1;
        self.made.insert(key, number);
        number
    }
}

/// One solid read back, in its own coordinates.
struct Found {
    path: Vec<String>,
    at: Transform,
    part: usize,
}

fn found(node: &Node, parent: &Transform, path: &mut Vec<String>, out: &mut Vec<Found>) {
    let at = parent.compose(&node.transform);
    path.extend(node.occurrence.clone());
    if let Some(part) = node.part {
        out.push(Found {
            path: path.clone(),
            at,
            part,
        });
    }
    for child in &node.children {
        found(child, &at, path, out);
    }
    if node.occurrence.is_some() {
        path.pop();
    }
}

/// What reading the file back found.
struct Verified {
    /// The furthest anything was off, in nm.
    drift: f64,
    contacts: Vec<StepContact>,
}

fn verify(
    bytes: &[u8],
    input: &ModelStepInput<'_>,
    occurrences: &[Occurrence],
    looks: &Looks,
) -> Result<Verified, String> {
    let package = input.package;
    let failed = |why: String| format!("the written STEP doesn't read back as the Model: {why}");
    let options = MeshOptions {
        chord: CHORD,
        ..MeshOptions::default()
    };
    let read = reda_step::load(bytes, &options).map_err(|e| failed(e.message))?;
    if let Some(warning) = read.warnings.first() {
        return Err(failed(warning.clone()));
    }
    let mut placed = Vec::new();
    for root in &read.meshed.roots {
        found(root, &Transform::IDENTITY, &mut Vec::new(), &mut placed);
    }
    placed.retain(|f| !read.meshed.parts[f.part].solids.is_empty());
    let mut by_path: HashMap<Vec<String>, Found> = HashMap::new();
    let count = placed.len();
    by_path.extend(placed.into_iter().map(|f| (f.path.clone(), f)));
    if count != occurrences.len() || by_path.len() != count {
        let why = format!("it places {count} solids, not {}", occurrences.len());
        return Err(failed(why));
    }
    let tolerance = package.manifest.tolerance as f64;
    let mut drift = 0.0f64;
    let mut checked: HashMap<(usize, Uuid), f64> = HashMap::new();
    for occurrence in occurrences {
        let path: Vec<String> = occurrence.path.iter().map(Uuid::to_string).collect();
        let name = path.join("/");
        let Some(there) = by_path.get(&path) else {
            return Err(failed(format!("occurrence {name} is missing")));
        };
        let bounds = (package.solid_bounds(occurrence.solid, &Rigid::IDENTITY))
            .ok_or_else(|| unproven(package, occurrence.solid))?;
        // A rigid move is where it takes the corners of the box.
        let wanted = native_transform(&occurrence.placement);
        for corner in 0..8 {
            let p = [0, 1, 2].map(|i| match corner >> i & 1 {
                0 => bounds.min[i] as f64 / 1e6,
                _ => bounds.max[i] as f64 / 1e6,
            });
            let off = apart(wanted.apply(p), there.at.apply(p)) * 1e6;
            if off > tolerance {
                let why = format!("occurrence {name} is {off:.1} nm from its place");
                return Err(failed(why));
            }
            drift = drift.max(off);
        }
        let [solid] = &read.meshed.parts[there.part].solids[..] else {
            return Err(failed(format!("occurrence {name} isn't one solid")));
        };
        let own = match checked.get(&(there.part, occurrence.solid)) {
            Some(known) => *known,
            None => {
                let off = same_solid(package, occurrence.solid, solid, tolerance)
                    .map_err(|why| failed(format!("solid {}: {why}", occurrence.solid)))?;
                checked.insert((there.part, occurrence.solid), off);
                off
            }
        };
        drift = drift.max(own);
        let look = looks.faces.get(&occurrence.path);
        for (i, face) in solid.mesh.faces.iter().enumerate() {
            let read = face
                .colour
                .map(|c| [c.red, c.green, c.blue, c.alpha].map(|v| (v * 255.0).round() as u8));
            // Written top first, so a prism's first two faces change places.
            let number = match package.solid(occurrence.solid) {
                Some(Shape::Brep(_) | Shape::RoundSweep(_) | Shape::TraceExtrusion(_)) => i,
                _ => [1, 0].get(i).copied().unwrap_or(i),
            };
            if read != look.and_then(|l| l.face(number)) {
                return Err(failed(format!(
                    "face {number} of {name} has another colour"
                )));
            }
        }
    }
    let mut contacts = Vec::new();
    for contact in package.contacts.values() {
        let own = |s: &&Seat| s.state == input.configuration.id;
        let Some(seat) = contact.seats.iter().find(own) else {
            continue;
        };
        let number = &contact.number;
        let path: Vec<String> = seat.path.iter().map(Uuid::to_string).collect();
        let (Some(there), Some(wanted)) = (by_path.get(&path), package.seat(seat)) else {
            return Err(failed(format!("contact {number} is on no solid of it")));
        };
        let at = there.at.apply(seat.seat.f64().map(|v| v / 1e6));
        let off = apart(at, wanted.map(|v| v / 1e6)) * 1e6;
        if off > tolerance {
            let why = format!("contact {number} is {off:.1} nm from its seat");
            return Err(failed(why));
        }
        drift = drift.max(off);
        contacts.push(StepContact {
            id: contact.id,
            number: number.clone(),
            path: seat.path.clone(),
            seat: at.map(|v| v * 1e6),
        });
    }
    Ok(Verified { drift, contacts })
}

fn apart(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// How far the solid read back is from the exact one, in nm.
fn same_solid(
    package: &Package,
    id: Uuid,
    read: &reda_step::Solid,
    tolerance: f64,
) -> Result<f64, String> {
    if !read.closed || !read.mesh.is_closed() {
        return Err("it isn't closed".into());
    }
    if read.turned {
        return Err("a shell faces the wrong way".into());
    }
    let mut drift = 0.0f64;
    let distance = package
        .distances_to_surface(id)
        .ok_or_else(|| unproven(package, id))?;
    for p in &read.mesh.positions {
        let off = distance(p.map(|v| v * 1e6));
        if off > tolerance {
            return Err(format!(
                "a point of it is {off:.1} nm off the surface{:?}",
                p
            ));
        }
        drift = drift.max(off);
    }
    // Every corner is on the surface, so what is left is a part that is missing. Chords
    // cut a bulge short by the deviation, twice where it bends both ways, as a ball does.
    let bounds =
        (package.solid_bounds(id, &Rigid::IDENTITY)).ok_or_else(|| unproven(package, id))?;
    let drawn = read.mesh.bounding_box().ok_or("it draws nothing")?;
    let slack = CHORD * 2.2 + tolerance / 1e6;
    for i in 0..3 {
        let ends = [
            (drawn.min[i], bounds.min[i] as f64 / 1e6),
            (drawn.max[i], bounds.max[i] as f64 / 1e6),
        ];
        for (drawn, exact) in ends {
            if (drawn - exact).abs() > slack {
                return Err(format!("its box ends at {drawn} mm, not {exact} mm"));
            }
        }
    }
    let exact = (package.volume(id)).ok_or_else(|| unproven(package, id))? / 1e18;
    let volume = read.mesh.volume();
    let area: f64 = (read.mesh.triangles.iter())
        .map(|t| {
            let [a, b, c] = t.map(|i| read.mesh.positions[i as usize]);
            let (u, v) = (
                [0, 1, 2].map(|i| b[i] - a[i]),
                [0, 1, 2].map(|i| c[i] - a[i]),
            );
            let n = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            apart(n, [0.0; 3]) / 2.0
        })
        .sum();
    if (volume - exact).abs() > area * slack + 1e-9 * exact.abs() {
        return Err(format!("its volume is {volume} mm³, not {exact} mm³"));
    }
    Ok(drift)
}
