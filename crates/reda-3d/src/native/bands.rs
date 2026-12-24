//! Ink round a turned body: the
//! `wrap` rows of plain cylinders and the `ring` rows of any other turned body, and the
//! sequences of coloured bands a Part's value gives. Like all print it adds nothing to the
//! mesh.

use std::collections::BTreeMap;
use std::f64::consts::{PI, TAU};

use reda_model::Uuid;
use reda_package::Package;
use reda_package::geometry::Shape;
use reda_package::records::{Band as Slot, Material, Profile, Region, Scope, Variant};
use reda_render::{Art, Band, Print};

use crate::scene::Mesh;
use crate::vec3::{cross, dot, unit};

use super::{NativeModel, PartPrint, PrintText, Unprintable, Unprinted};

/// How far (mm) a body's step may reach into a band: what rounding leaves.
const EDGE: f64 = 1e-4;
/// The slot of a sequence that stays unpainted.
const NONE: &str = "none";

/// The bands a Part prints, its rule already resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct PrintBands {
    /// The `role` of the sequence they go in.
    pub role: String,
    /// The colour of each, in reading order.
    pub colours: Vec<String>,
}

/// Where a wrap or a ring goes: its rows and extent as a [`Print`] has them, and the region
/// it is kept to.
struct Place {
    rows: [[f64; 4]; 3],
    band: Band,
    anchor: Option<Uuid>,
}

impl Place {
    fn of(package: &Package, row: &Region) -> Option<Place> {
        let mm = |nm: i64| (nm as f64 / 1e6) as f32;
        match &row.scope {
            Scope::Wrap {
                size,
                start,
                offset,
                ..
            } => {
                let Some(Shape::Cylinder(c)) = package.solid(row.solid) else {
                    return None;
                };
                let radius = c.radius as f64;
                // The whole nm nearest the girth is all of it.
                let whole = size[0] as f64 >= (radius * TAU).round();
                let arc = [angle(*start), size[0] as f64 / radius].map(|v| v as f32);
                Some(Place {
                    rows: frame([0.0; 3], [0.0, 0.0, 1.0]),
                    band: Band {
                        from: mm(*offset),
                        to: mm(offset + size[1]),
                        arc: (!whole).then_some(arc),
                    },
                    anchor: None,
                })
            }
            Scope::Ring {
                anchor,
                origin,
                axis,
                offset,
                length,
                start,
                sweep,
                ..
            } => {
                let sweep = sweep.map(angle).filter(|s| *s < TAU);
                let arc = sweep.map(|s| [angle(start.unwrap_or(0)), s].map(|v| v as f32));
                Some(Place {
                    rows: frame(origin.f64(), unit(axis.f64())?),
                    band: Band {
                        from: mm(*offset),
                        to: mm(offset + length),
                        arc,
                    },
                    anchor: Some(*anchor),
                })
            }
            _ => None,
        }
    }

    fn at(&self, p: [f64; 3]) -> [f64; 3] {
        (self.rows).map(|r| r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3])
    }

    /// Whether the body under it is turned about its axis, one radius at each point along
    /// it: every triangle there looks away from the axis, and together they go round it
    /// exactly once.
    fn is_turned(&self, meshes: &[&Mesh]) -> bool {
        let (from, to) = (f64::from(self.band.from), f64::from(self.band.to));
        let [start, sweep] = self.band.arc.map_or([0.0, TAU], |a| a.map(f64::from));
        let mut covered = 0.0;
        for mesh in meshes {
            for t in mesh.indices.chunks_exact(3) {
                let corner = |i: u32| {
                    let at = self.at(mesh.positions[i as usize].map(f64::from));
                    let n = mesh.normals[i as usize].map(f64::from);
                    let n = (self.rows).map(|r| dot([r[0], r[1], r[2]], n));
                    (at, n)
                };
                let corners = [corner(t[0]), corner(t[1]), corner(t[2])];
                let heights = corners.map(|(p, _)| p[2]);
                let low = heights.into_iter().fold(f64::MAX, f64::min);
                let high = heights.into_iter().fold(f64::MIN, f64::max);
                if high < from + EDGE || low > to - EDGE {
                    continue;
                }
                // The wall of a hole through it.
                if corners
                    .iter()
                    .all(|(p, n)| p[0] * n[0] + p[1] * n[1] < -1e-9)
                {
                    continue;
                }
                let turned = corners.iter().all(|(p, n)| {
                    let radius = p[0].hypot(p[1]);
                    let round = (p[0] * n[1] - p[1] * n[0]).abs();
                    radius > EDGE && round < 0.02 * radius && n[2].abs() < 0.9999
                });
                if !turned {
                    return false;
                }
                let first = corners[0].0[1].atan2(corners[0].0[0]);
                let round = corners.map(|(p, _)| {
                    let turn = p[1].atan2(p[0]) - first;
                    first + turn - TAU * ((turn + PI) / TAU).floor()
                });
                for shift in [-2.0, -1.0, 0.0, 1.0, 2.0] {
                    let mut left: Vec<[f64; 2]> = (0..3)
                        .map(|i| [round[i] + shift * TAU - start, heights[i]])
                        .collect();
                    for (axis, limit, up) in [
                        (0, 0.0, true),
                        (0, sweep, false),
                        (1, from, true),
                        (1, to, false),
                    ] {
                        left = clipped(&left, axis, limit, up);
                    }
                    covered += area(&left);
                }
            }
        }
        let whole = sweep * (to - from);
        whole > 0.0 && (covered - whole).abs() < 2e-3 * whole
    }
}

pub(super) fn angle(millideg: i64) -> f64 {
    (millideg as f64 / 1000.0).to_radians()
}

/// The rows that take a point (mm) to two ways across `axis` from `origin` (nm), and along
/// it. The first is the solid's x as far as that is across the axis, or its y where the axis
/// runs along x.
pub(super) fn frame(origin: [f64; 3], axis: [f64; 3]) -> [[f64; 4]; 3] {
    let from = if axis[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let y = unit(cross(axis, from)).unwrap_or([0.0, 1.0, 0.0]);
    let x = cross(y, axis);
    [x, y, axis].map(|r| [r[0], r[1], r[2], -dot(r, origin) / 1e6])
}

/// The part of a polygon on one side of a line across `axis`.
fn clipped(polygon: &[[f64; 2]], axis: usize, limit: f64, above: bool) -> Vec<[f64; 2]> {
    let inside = |p: &[f64; 2]| {
        if above {
            p[axis] - limit
        } else {
            limit - p[axis]
        }
    };
    let next = polygon.iter().cycle().skip(1);
    let mut out = Vec::new();
    for (a, b) in polygon.iter().zip(next) {
        let (da, db) = (inside(a), inside(b));
        if da >= 0.0 {
            out.push(*a);
        }
        if (da > 0.0 && db < 0.0) || (da < 0.0 && db > 0.0) {
            let t = da / (da - db);
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    }
    out
}

/// A polygon's area, below zero for one that runs clockwise.
fn area(polygon: &[[f64; 2]]) -> f64 {
    let next = polygon.iter().cycle().skip(1);
    let doubled = polygon.iter().zip(next);
    doubled.map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum::<f64>() / 2.0
}

/// The rings of `package` that lie where there is no turned body under them.
pub fn misplaced_rings(package: &Package) -> Vec<(Uuid, Unprintable)> {
    let rings = |r: &&Region| matches!(r.scope, Scope::Ring { .. });
    let why = |row: &Region| {
        let regions: Vec<&Region> = package.regions(row.solid).collect();
        let shape = package.solid(row.solid)?;
        // One that isn't drawn can't be told.
        let solid = super::mesh_solid(package, row.solid, shape, &regions)?;
        let meshes: Vec<&Mesh> = solid.regions.iter().map(|(_, m)| &**m).collect();
        let place = Place::of(package, row)?;
        (!place.is_turned(&meshes)).then_some((row.id, Unprintable::NotTurned))
    };
    package
        .surfaces
        .values()
        .filter(rings)
        .filter_map(why)
        .collect()
}

impl NativeModel {
    /// Paints `row`, a wrap or a ring, on every occurrence of its solid, in the material
    /// `ink` picks for the path of each.
    pub(super) fn band<'p>(
        &mut self,
        package: &'p Package,
        row: &Region,
        own: bool,
        ink: impl Fn(&[Uuid]) -> Option<&'p Material>,
    ) -> Result<(), Unprintable> {
        // A solid this configuration doesn't place shows none either.
        if package.is_proven(row.solid) && !self.parts.iter().any(|p| p.solid == row.solid) {
            return Ok(());
        }
        let place = Place::of(package, row).ok_or(Unprintable::NotTurned)?;
        let first = (self.parts.iter().find(|p| p.solid == row.solid))
            .ok_or(Unprintable::NotDrawn)?
            .path
            .clone();
        let one = self
            .parts
            .iter()
            .filter(|p| p.solid == row.solid && p.path == first);
        let meshes: Vec<&Mesh> = one.map(|p| &*p.mesh).collect();
        if !place.is_turned(&meshes) {
            return Err(Unprintable::NotTurned);
        }
        let layer = match row.scope {
            Scope::Wrap { layer, .. } | Scope::Ring { layer, .. } => layer.unwrap_or(0),
            _ => 0,
        };
        let mut effects = Vec::new();
        for part in &mut self.parts {
            let on = place.anchor.is_none_or(|a| a == part.region);
            if part.solid != row.solid || !on {
                continue;
            }
            let Some(material) = ink(&part.path) else {
                continue;
            };
            let print = Print {
                art: Art::Band(place.band),
                rows: place.rows.map(|r| r.map(|v| v as f32)),
                opacity: 1.0,
                profile: None,
            };
            let mut print = PartPrint::new(row.id, layer, own, print);
            let profile = row.profile.as_ref();
            effects.extend(print.finish(package, Some(material), profile));
            part.prints.push(print);
        }
        self.cannot_draw(effects.into_iter());
        Ok(())
    }

    /// The Model's own wraps and rings. Those of a sequence wait for its colours.
    pub(super) fn wrap(&mut self, package: &Package, state: Uuid, variant: Option<&Variant>) {
        for row in package.surfaces.values() {
            if row.band.is_some() || !matches!(row.scope, Scope::Wrap { .. } | Scope::Ring { .. }) {
                continue;
            }
            let ink = |path: &[Uuid]| package.material(variant, state, path, row);
            if let Err(why) = self.band(package, row, true, ink) {
                let role = row.role.clone().unwrap_or_else(|| row.id.to_string());
                self.unprinted.push(Unprinted { role, why });
            }
        }
    }

    /// The Model as a Part shows it: in its `finishes`, by the role of a surface or mark, with
    /// its `texts` and `bands`. A board, a contact sheet and the Model Package window all
    /// dress a Model here.
    pub fn dressed(
        &self,
        package: &Package,
        finishes: &BTreeMap<String, Material>,
        texts: &[PrintText],
        bands: &[PrintBands],
    ) -> NativeModel {
        let model = match finishes.is_empty() {
            true => self.with_print(package, texts),
            false => (self.with_finishes(package, finishes)).with_print(package, texts),
        };
        model.with_bands(package, bands)
    }

    /// The Model with the bands of its sequences in these colours, besides what is on it. A
    /// sequence is painted whole or not at all: when the colours can't be shown as they are,
    /// it stays bare and is named in [`unprinted`](NativeModel::unprinted).
    pub fn with_bands(&self, package: &Package, bands: &[PrintBands]) -> NativeModel {
        let mut model = self.clone();
        for sequence in bands {
            let mut painted = model.clone();
            match painted.sequence(package, sequence) {
                Ok(()) => model = painted,
                Err(why) => model.unprinted.push(Unprinted {
                    role: sequence.role.clone(),
                    why,
                }),
            }
        }
        model.stack();
        model
    }

    fn sequence(&mut self, package: &Package, bands: &PrintBands) -> Result<(), Unprintable> {
        let place = (package.surfaces.values())
            .find(|r| matches!(r.scope, Scope::Sequence {}) && r.role.as_ref() == Some(&bands.role))
            .ok_or(Unprintable::NoLayout)?;
        let inks = band_inks(package, place.id, &bands.colours)?;
        if inks.iter().any(|(r, _)| self.has(r.id)) {
            return Err(Unprintable::Taken);
        }
        for (row, material) in &inks {
            if material.is_some() {
                self.band(package, row, false, |_| *material)?;
            }
        }
        // They wait for nothing any more.
        self.undrawn
            .retain(|u| !inks.iter().any(|(r, _)| r.id == u.row));
        Ok(())
    }

    fn has(&self, row: Uuid) -> bool {
        self.parts
            .iter()
            .flat_map(|p| &p.prints)
            .any(|p| p.row == row)
    }
}

/// The band each of `colours` goes on in the sequence `sequence`, with its Material: `None`
/// for one that stays unpainted. Refused unless every band has its colour.
pub fn band_inks<'p>(
    package: &'p Package,
    sequence: Uuid,
    colours: &[String],
) -> Result<Vec<(&'p Region, Option<&'p Material>)>, Unprintable> {
    let slots: BTreeMap<u32, (&Region, &Slot)> = (package.surfaces.values())
        .filter_map(|r| Some((r, r.band.as_ref()?)))
        .filter(|(_, b)| b.sequence == sequence)
        .map(|(r, b)| (b.index, (r, b)))
        .collect();
    if slots.len() != colours.len() {
        return Err(Unprintable::BandCount {
            given: colours.len(),
            there: slots.len(),
        });
    }
    let ink = |((row, slot), colour): (&(&'p Region, &'p Slot), &String)| {
        let entry = slot.palette.iter().find(|e| e.colour == *colour);
        let material = entry.and_then(|e| package.materials.get(&e.material));
        match material.is_some() || colour == NONE {
            true => Ok((*row, material)),
            false => Err(Unprintable::NoColour {
                band: slot.index + 1,
                colour: colour.clone(),
            }),
        }
    };
    slots.values().zip(colours).map(ink).collect()
}

/// The profile of a print: its own whole, or its material's.
pub(super) fn profile_of<'a>(
    own: Option<&'a Profile>,
    ink: Option<&'a Material>,
) -> Option<&'a Profile> {
    own.or_else(|| ink?.profile.as_ref())
}
