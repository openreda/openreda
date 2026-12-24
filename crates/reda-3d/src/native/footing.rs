//! Where the contacts of a package meet the board:
//! what of each lies flat on it, and
//! what goes through it. Taken from the solids themselves, whose corners the triangles have
//! exactly; an arc is a chord of at most 2 µm less.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use i_triangle::i_overlay::i_shape::int::area::Area as _;
use reda_model::Uuid;
use reda_package::Package;
use reda_package::records::{Region, Seat};
use reda_step::Transform;

use super::{NativeSolid, mesh_solid, transform};
use crate::flat;
use crate::scene::Mesh;

/// How deep in the board a seat is before its contact goes through it, in nm. A part that
/// is drawn a little into its Pads still lies on them.
pub const THROUGH: f64 = 100_000.0;
/// How far from its seat's height a face may be to be what the contact lies on, in nm.
const LEVEL: f64 = 10_000.0;
/// How far above and below a corner a solid is cut, in nm.
const STEP: i64 = 1_000;

/// Rings of whole nm: an outline, then its holes.
pub type Rings = Vec<Vec<[i64; 2]>>;

/// Every contact of a package as it meets the board.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Footings {
    /// What the package takes for the same place, in nm.
    pub tolerance: i64,
    /// In the order of their UUIDs.
    pub contacts: Vec<ContactFooting>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContactFooting {
    pub id: Uuid,
    pub number: String,
    /// One per configuration it is in, in their order.
    pub seats: Vec<Footing>,
}

/// One contact in one configuration, in nm: x and y in the board, z from its surface.
#[derive(Clone, Debug, PartialEq)]
pub struct Footing {
    pub configuration: Uuid,
    pub seat: [f64; 3],
    /// Whether its solid is one that is drawn. One that isn't has no `flat` or `lead`.
    pub measured: bool,
    /// What of it is level with the board at its seat; `None` for one that isn't flat there,
    /// such as a ball.
    pub flat: Option<Flat>,
    /// What of it goes through the board; `None` when nothing does.
    pub lead: Option<Lead>,
}

/// The part of a contact that is in the board and below it, in nm.
#[derive(Clone, Debug, PartialEq)]
pub struct Lead {
    /// The corners of the level cut through it right below the board's surface, where it goes
    /// in.
    pub entry: Vec<[f64; 2]>,
    /// The corners around every level cut through it, each moved to its own middle: how thick
    /// it is anywhere. A lead that is bent to hold on in its hole is no thicker for that.
    pub girth: Vec<[f64; 2]>,
}

/// A level face of a contact.
#[derive(Clone, Debug, PartialEq)]
pub struct Flat {
    /// Whether it looks up, so that it lies against the bottom of the board.
    pub up: bool,
    pub area: Vec<Rings>,
}

impl Footing {
    /// Whether it goes through the board, as a lead does.
    pub fn goes_through(&self) -> bool {
        self.seat[2] < -THROUGH && !self.is_under()
    }

    /// Whether it lies against the bottom of the board.
    pub fn is_under(&self) -> bool {
        self.seat[2] < -THROUGH && self.flat.as_ref().is_some_and(|f| f.up)
    }
}

impl Flat {
    /// Its area, in nm².
    pub fn size(&self) -> f64 {
        size(&area(&self.area))
    }

    /// How much of it, in nm², lies on `pads`: outlines in nm, which may overlap.
    pub fn on(&self, pads: &[Vec<[i64; 2]>]) -> f64 {
        let own = area(&self.area);
        let pads: Vec<Rings> = pads.iter().map(|p| vec![p.clone()]).collect();
        (size(&own) - size(&flat::difference(&own, &area(&pads)))).max(0.0)
    }
}

fn area(pieces: &[Rings]) -> flat::Area {
    let ring = |r: &Vec<[i64; 2]>| r.iter().copied().map(flat::int_point).collect();
    pieces
        .iter()
        .map(|p| p.iter().map(ring).collect())
        .collect()
}

fn size(area: &flat::Area) -> f64 {
    let rings = area.iter().flatten();
    rings.map(|r| r.area_two() as f64 / 2.0).sum::<f64>().abs()
}

/// The solids that have the contacts of a package, meshed once, to be placed on a board any
/// number of times.
#[derive(Clone, Debug)]
pub struct ContactShapes {
    tolerance: i64,
    contacts: Vec<(Uuid, String, Vec<SeatShape>)>,
}

#[derive(Clone, Debug)]
struct SeatShape {
    configuration: Uuid,
    /// In mm, in the Model's coordinates.
    seat: [f64; 3],
    /// Takes the solid's coordinates to the Model's.
    at: Transform,
    region: Option<Arc<Mesh>>,
    /// What goes through the board with it: its whole solid, or only its region where
    /// other contacts have the solid too.
    whole: Vec<Arc<Mesh>>,
}

impl ContactShapes {
    pub fn of(package: &Package) -> ContactShapes {
        let mut solids: BTreeMap<Uuid, Option<NativeSolid>> = BTreeMap::new();
        let mut shape = |seat: &Seat, shared: bool| {
            let (solid, placement) = package.placement(&seat.path)?;
            let meshed = solids.entry(solid).or_insert_with(|| {
                let regions: Vec<&Region> = package.regions(solid).collect();
                mesh_solid(package, solid, package.solid(solid)?, &regions)
            });
            let regions = meshed.as_ref().map_or(&[][..], |s| &s.regions);
            let own = regions.iter().find(|(id, _)| *id == seat.region);
            let region = own.map(|(_, mesh)| mesh.clone());
            Some(SeatShape {
                configuration: seat.state,
                seat: placement.apply(seat.seat.f64()).map(|v| v / 1e6),
                at: transform(&placement),
                whole: match shared {
                    true => region.iter().cloned().collect(),
                    false => regions.iter().map(|(_, mesh)| mesh.clone()).collect(),
                },
                region,
            })
        };
        let mut users: BTreeMap<(Uuid, &[Uuid]), usize> = BTreeMap::new();
        for seat in package.contacts.values().flat_map(|c| &c.seats) {
            *users.entry((seat.state, &seat.path)).or_default() += 1;
        }
        let contacts = package.contacts.values().map(|contact| {
            let seats = (contact.seats.iter())
                .filter_map(|s| shape(s, users[&(s.state, &s.path[..])] > 1))
                .collect();
            (contact.id, contact.number.clone(), seats)
        });
        ContactShapes {
            tolerance: package.manifest.tolerance,
            contacts: contacts.collect(),
        }
    }

    /// The contacts with the Model placed by `at`, which takes its coordinates to the
    /// Footprint's (mm).
    pub fn placed(&self, at: &Transform) -> Footings {
        let contacts = self.contacts.iter().map(|(id, number, seats)| {
            let seats = seats.iter().map(|s| s.placed(at)).collect();
            ContactFooting {
                id: *id,
                number: number.clone(),
                seats,
            }
        });
        Footings {
            tolerance: self.tolerance,
            contacts: contacts.collect(),
        }
    }
}

impl SeatShape {
    fn placed(&self, model: &Transform) -> Footing {
        let at = model.compose(&self.at);
        let seat = model.apply(self.seat).map(|v| v * 1e6);
        let flat = self.region.as_ref().and_then(|region| {
            // What lies on the board looks down. Only a contact that has nothing there
            // can be one that holds it from below.
            [false, true]
                .into_iter()
                .find_map(|up| level(region, &at, seat[2], up))
        });
        let through = seat[2] < -THROUGH && !flat.as_ref().is_some_and(|f| f.up);
        let lead = through.then(|| lead(&self.whole, &at)).flatten();
        Footing {
            configuration: self.configuration,
            seat,
            measured: self.region.is_some(),
            flat,
            lead,
        }
    }
}

/// The faces of `mesh` that look straight up, or down, at the height `z`.
fn level(mesh: &Mesh, at: &Transform, z: f64, up: bool) -> Option<Flat> {
    let sign = if up { 1.0 } else { -1.0 };
    let point = |i: u32| at.apply(mesh.positions[i as usize].map(f64::from));
    let normal = |i: u32| at.apply_vector(mesh.normals[i as usize].map(f64::from));
    let mut triangles = Vec::new();
    for t in mesh.indices.chunks_exact(3) {
        let corners = [point(t[0]), point(t[1]), point(t[2])].map(|p| p.map(|v| v * 1e6));
        let level = corners.iter().all(|p| (p[2] - z).abs() <= LEVEL);
        if level && t.iter().all(|&i| normal(i)[2] * sign > 0.999_9) {
            triangles.push(corners.map(|p| [p[0].round() as i64, p[1].round() as i64]));
        }
    }
    let mut pieces = flat::Area::new();
    flat::Piece::Triangles(triangles).shapes(&mut pieces);
    let whole = flat::difference(&pieces, &flat::Area::new());
    let ring = |r: &flat::Contour| r.iter().map(|p| [p.x, p.y]).collect();
    (!whole.is_empty()).then(|| Flat {
        up,
        area: whole.iter().map(|p| p.iter().map(ring).collect()).collect(),
    })
}

/// What of `meshes` goes through the board, cut level at every height where their shape can
/// change.
fn lead(meshes: &[Arc<Mesh>], at: &Transform) -> Option<Lead> {
    let place = |m: &Mesh| -> Vec<[f64; 3]> {
        let points = m.positions.iter();
        points
            .map(|p| at.apply(p.map(f64::from)).map(|v| v * 1e6))
            .collect()
    };
    let points: Vec<Vec<[f64; 3]>> = meshes.iter().map(|m| place(m)).collect();
    // A shoulder is a step: both sides of each height are looked at.
    let corners = points.iter().flatten().map(|p| p[2].round() as i64);
    let heights: BTreeSet<i64> = corners
        .filter(|z| *z < 0)
        .flat_map(|z| [z - STEP, z + STEP])
        .chain([-STEP])
        .filter(|z| *z < 0)
        .collect();
    let mut inside = None;
    let mut within = Vec::new();
    for z in heights.into_iter().rev() {
        let cut = around(cut(meshes, &points, z as f64));
        if cut.len() < 3 {
            continue;
        }
        let middle = |i: usize| {
            let along = cut.iter().map(|p| p[i]);
            let ends = along.fold([f64::INFINITY, f64::NEG_INFINITY], |[a, b], v| {
                [a.min(v), b.max(v)]
            });
            (ends[0] + ends[1]) / 2.0
        };
        let [x, y] = [middle(0), middle(1)];
        within.extend(cut.iter().map(|p| [p[0] - x, p[1] - y]));
        inside.get_or_insert(cut);
    }
    Some(Lead {
        entry: inside?,
        girth: around(within),
    })
}

/// Where `meshes`, whose corners are at `points`, cross the height `z`.
fn cut(meshes: &[Arc<Mesh>], points: &[Vec<[f64; 3]>], z: f64) -> Vec<[f64; 2]> {
    let mut out = Vec::new();
    for (mesh, points) in meshes.iter().zip(points) {
        for t in mesh.indices.chunks_exact(3) {
            for (from, to) in [(0, 1), (1, 2), (2, 0)] {
                let (a, b) = (points[t[from] as usize], points[t[to] as usize]);
                if (a[2] < z) != (b[2] < z) {
                    let share = (z - a[2]) / (b[2] - a[2]);
                    out.push([a[0] + (b[0] - a[0]) * share, a[1] + (b[1] - a[1]) * share]);
                }
            }
        }
    }
    out
}

/// The corners of the smallest convex outline round `points`, counter-clockwise.
fn around(mut points: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    points.dedup();
    if points.len() < 3 {
        return points;
    }
    let turn = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let half = |points: &mut dyn Iterator<Item = [f64; 2]>| {
        let mut chain: Vec<[f64; 2]> = Vec::new();
        for p in points {
            while let [.., a, b] = chain[..] {
                if turn(a, b, p) > 0.0 {
                    break;
                }
                chain.pop();
            }
            chain.push(p);
        }
        chain.pop();
        chain
    };
    let mut out = half(&mut points.iter().copied());
    out.extend(half(&mut points.iter().rev().copied()));
    out
}
