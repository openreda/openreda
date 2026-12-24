//! Solids of one Model that run into each other.
//!
//! Real Models are drawn with a lead that goes on inside the moulding, so metal set in
//! something else is never reported, and neither are faces that touch. What is left is
//! reported as a warning, since a Model may still mean it.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::Uuid;

use crate::brep::curve::V;
use crate::brep::free::placed::Affine;
use crate::brep::free::{Deep, Free};
use crate::files::Document;
use crate::geometry::{Curve, Shape, Surface};
use crate::issue::{Code, Issue};
use crate::measure::solid;
use crate::records::{Configuration, Scope};
use crate::rigid::Rigid;
use crate::{Occurrence, Package};

/// Solids go this deep into each other, in nm, before it is reported: less is how finely
/// a drawing is read, or a wire laid on its core.
const LEAST: f64 = 10_000.0;

/// How many places of one solid's surface are looked at in another.
const PLACES: usize = 600;

/// How many overlaps of a package are given, and how many pairs are looked at for them.
const MOST: usize = 16;
const PAIRS: usize = 5_000;

/// Two solids of a configuration that run into each other.
#[derive(Clone, Debug, PartialEq)]
pub struct Overlap {
    pub configuration: Uuid,
    /// The two, the one that starts further left first.
    pub solids: [Occurrence; 2],
    /// A place on the surface of one and inside the other, in the Model's coordinates.
    pub at: [f64; 3],
    /// How far inside it is, in nm. They may go deeper elsewhere.
    pub depth: f64,
}

impl Overlap {
    /// It as a finding, with `name` giving what to call the row with a UUID.
    fn issue(&self, package: &Package, name: &dyn Fn(Uuid) -> String) -> Issue {
        let [first, second] = self.solids.each_ref().map(|o| {
            let row = o.path.last().copied().unwrap_or(o.solid);
            let shape = package.solid(o.solid).map_or("solid", Shape::name);
            format!("{} (the {shape} {})", name(row), name(o.solid))
        });
        let [x, y, z] = self.at.map(|v| (v / 1e3).round() / 1e3);
        let state = (package.configurations.get(&self.configuration))
            .map_or_else(String::new, |c| c.name.clone());
        let why = format!(
            "{first} and {second} run {:.3} mm or more into each other at ({x}, {y}, {z}) mm in the \
             configuration {state:?}",
            self.depth / 1e6
        );
        let row = self.solids[0].path.last().copied();
        let issue = Issue::new(Code::GeometryOverlap, Document::Geometry.file_name(), why);
        issue.row(row.unwrap_or(self.solids[0].solid))
    }
}

/// What a solid is, as far as running into another goes.
struct Kind {
    metal: bool,
    /// Wire that goes round something. It is laid on what it goes round, never set in it.
    wound: bool,
}

impl Kind {
    /// Whether one of the two is a lead or a plate that the other is moulded round.
    fn is_set_in(&self, other: &Kind) -> bool {
        !self.wound && !other.wound && self.metal != other.metal
    }
}

impl Package {
    /// [`overlaps`](Self::overlaps) as findings, with `name` giving what to call the row with
    /// a UUID.
    pub fn overlap_issues(&self, name: &dyn Fn(Uuid) -> String) -> Vec<Issue> {
        let found = self.overlaps();
        found.iter().map(|o| o.issue(self, name)).collect()
    }

    /// The solids of each configuration that run more than 10 µm into each other, unless
    /// one is metal set in something that isn't. A pair that several configurations place
    /// alike is given once. Solids that aren't proven are left out.
    ///
    /// Everything given is so. Something that only just goes in, or in a place that is
    /// small beside the solids, may be missed: the time a pair takes is bounded.
    pub fn overlaps(&self) -> Vec<Overlap> {
        let mut shapes: BTreeMap<Uuid, Option<Free>> = BTreeMap::new();
        let mut kinds: BTreeMap<Uuid, Kind> = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for configuration in self.configurations.values() {
            let all = self.boxed(configuration);
            for (_, o, _) in &all {
                kinds
                    .entry(o.solid)
                    .or_insert_with(|| self.kind_of(o.solid));
            }
            for (i, (_, a, first)) in all.iter().enumerate() {
                for (_, b, second) in &all[i + 1..] {
                    if first[1][0] - second[0][0] <= LEAST {
                        break;
                    }
                    let apart = (1..3).any(|k| {
                        first[1][k] - second[0][k] <= LEAST || second[1][k] - first[0][k] <= LEAST
                    });
                    let apart = apart || self.is_round(a, b);
                    // Paths say it all, so a pair that another configuration has too is known.
                    if apart
                        || kinds[&a.solid].is_set_in(&kinds[&b.solid])
                        || !seen.insert([a.path.clone(), b.path.clone()])
                    {
                        continue;
                    }
                    if out.len() == MOST || seen.len() > PAIRS {
                        return out;
                    }
                    for id in [a.solid, b.solid] {
                        (shapes.entry(id)).or_insert_with(|| solid(self, id, self.solid(id)?));
                    }
                    let (Some(x), Some(y)) = (&shapes[&a.solid], &shapes[&b.solid]) else {
                        continue;
                    };
                    if let Some(found) = deepest((x, &a.placement), (y, &b.placement)) {
                        out.push(Overlap {
                            configuration: configuration.id,
                            solids: [a.clone(), b.clone()],
                            at: found.at,
                            depth: found.depth,
                        });
                    }
                }
            }
        }
        out
    }

    /// What `configuration` places that is proven, each with its number there and the box
    /// around it, from the lowest X on.
    fn boxed(&self, configuration: &Configuration) -> Vec<(usize, Occurrence, [V; 2])> {
        let mut all: Vec<_> = (self.occurrences(configuration).into_iter().enumerate())
            .filter(|(_, o)| self.is_proven(o.solid))
            .filter_map(|(i, o)| {
                let b = self.solid_bounds(o.solid, &o.placement)?;
                Some((i, o, [b.min, b.max].map(|p| p.map(|v| v as f64))))
            })
            .collect();
        all.sort_by(|a, b| a.2[0][0].total_cmp(&b.2[0][0]).then(a.0.cmp(&b.0)));
        all
    }

    /// Whether one is what lies round the other along the same path, as insulation does.
    fn is_round(&self, a: &Occurrence, b: &Occurrence) -> bool {
        let (Some(Shape::RoundSweep(x)), Some(Shape::RoundSweep(y))) =
            (self.solid(a.solid), self.solid(b.solid))
        else {
            return false;
        };
        let clear = x.radii[1] <= y.radii[0] || y.radii[1] <= x.radii[0];
        clear && x.trace == y.trace && a.placement == b.placement
    }

    fn kind_of(&self, id: Uuid) -> Kind {
        let base = self.regions(id).find(|r| matches!(r.scope, Scope::All {}));
        let material = base.and_then(|r| self.materials.get(&r.material?));
        let metal = material.is_some_and(|m| match &m.kind {
            Some(kind) => crate::kind::group(kind) == Some("metal"),
            None => m.metal.f64() >= 50.0,
        });
        Kind {
            metal,
            wound: self.solid(id).is_some_and(|shape| self.is_wound(shape)),
        }
    }

    /// Whether it is a wire that goes round a cylinder more than once.
    fn is_wound(&self, shape: &Shape) -> bool {
        let Shape::RoundSweep(sweep) = shape else {
            return false;
        };
        let round = (self.geometry.get(&sweep.trace.support)).is_some_and(|row| {
            matches!(&row.shape, Shape::Support { surface } if matches!(**surface, Surface::Cylinder { .. }))
        });
        let [from, to] = sweep.trace.interval.f64();
        match &sweep.trace.uv {
            Curve::Line { direction, .. } => {
                let [round_it, along] = direction.f64();
                round && along != 0.0 && (round_it * (to - from)).abs() > std::f64::consts::TAU
            }
            _ => false,
        }
    }
}

/// A place in both, in the Model's coordinates: the deepest found of the surface of the one
/// that is more work, in the other. When no surface of it goes in there, the other is
/// wholly in it, or outside, or the two are the same.
fn deepest(a: (&Free, &Rigid), b: (&Free, &Rigid)) -> Option<Deep> {
    let [(first, at), (second, by)] = match a.0.size() < b.0.size() {
        true => [b, a],
        false => [a, b],
    };
    let (at, by) = (Affine::from(at), Affine::from(by));
    let into = by.inverse().after(&at);
    let back = at.inverse().after(&by);
    let seen_from = |found: Deep, by: &Affine| Deep {
        at: by.apply(found.at),
        ..found
    };
    (first.deepest_in(&into, second, LEAST, PLACES))
        .or_else(|| first.both_under(&into, second, LEAST))
        .map(|found| seen_from(found, &by))
        .or_else(|| Some(seen_from(second.corner_in(&back, first, LEAST)?, &at)))
}
