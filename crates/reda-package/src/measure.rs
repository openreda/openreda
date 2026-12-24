//! Measuring what a configuration places:
//! how high it reaches, how far
//! it is from something else, and how wide it is where a plane cuts it. It is the exact
//! geometry that is measured, never a mesh drawn of it. Each answer is an interval that
//! surely holds the truth, so a doubt never passes for a result.

use crate::brep::curve::{V, length, times};
use crate::brep::free::Free;
use crate::brep::free::measure::Gap;
use crate::brep::free::placed::{Affine, Body};
use crate::geometry::Shape;
use crate::issue::{Code, Issue};
use crate::records::Configuration;
use crate::rigid::{Rigid, cross, dot};
use crate::solid::arc_miss;
use crate::{Bounds, Occurrence, Package};

/// How finely a distance is pinned down, in nm.
const FINE: f64 = 0.1;

/// A length in nm that is surely no less than `low` and no more than `high`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Within {
    pub low: f64,
    pub high: f64,
}

impl Within {
    /// Whether it is pinned down to a nm, REDA's smallest length.
    pub fn is_exact(&self) -> bool {
        self.high - self.low <= 1.0
    }

    /// Whether it is at least `least`; `None` when that can't be told.
    pub fn at_least(&self, least: f64) -> Option<bool> {
        match (self.low >= least, self.high < least) {
            (true, _) => Some(true),
            (_, true) => Some(false),
            _ => None,
        }
    }

    /// Whether it is at most `most`; `None` when that can't be told.
    pub fn at_most(&self, most: f64) -> Option<bool> {
        match (self.high <= most, self.low > most) {
            (true, _) => Some(true),
            (_, true) => Some(false),
            _ => None,
        }
    }

    fn widened(self, by: f64) -> Within {
        Within {
            low: self.low - by,
            high: self.high + by,
        }
    }
}

/// The least distance between two things, from the first to the second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Between {
    /// Zero where they touch or one is in the other.
    pub distance: Within,
    /// A place on each, `distance.high` apart but for how far either may be off.
    pub points: [V; 2],
}

/// Where a plane cuts something: how far the cut reaches along the plane's X and Y from
/// its origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Section {
    /// The least and the most along each.
    pub reach: [[Within; 2]; 2],
}

impl Section {
    /// How wide it is along the plane's X and Y.
    pub fn size(&self) -> [Within; 2] {
        self.reach.map(|[from, to]| Within {
            low: (to.low - from.high).max(0.0),
            high: to.high - from.low,
        })
    }
}

/// What a plane does to something it is put through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cut {
    /// It surely misses it.
    Missed,
    Through(Section),
    /// It touches it, or comes so near that it can't be told.
    Unclear,
}

/// Something whose surface is known, placed.
#[derive(Clone, Debug)]
struct Part {
    body: Body,
    at: Affine,
    /// How far its surface may be from the true one, in nm.
    off: f64,
}

/// Something with a known surface, ready to be measured, in nm.
#[derive(Clone, Debug, Default)]
pub struct Mechanical {
    parts: Vec<Part>,
}

impl Mechanical {
    /// Everything `configuration` places, in the Model's coordinates. With `largest`, also
    /// as large as its drawing allows where the configuration records that: sides grown
    /// equally and the top raised. The modelled size stays part of it, so a gap under a
    /// body never counts as wider than it is modelled. `Err` names the solid that isn't
    /// proven, as nothing is known of its surface.
    pub fn of(
        package: &Package,
        configuration: &Configuration,
        largest: bool,
    ) -> Result<Mechanical, Issue> {
        Mechanical::part_of(package, configuration, largest, |_| true)
    }

    /// [`of`](Self::of) for the occurrences `keep` says to.
    pub fn part_of(
        package: &Package,
        configuration: &Configuration,
        largest: bool,
        keep: impl Fn(&Occurrence) -> bool,
    ) -> Result<Mechanical, Issue> {
        let bounds = package.bounds(configuration)?;
        let grown = largest
            .then(|| Growth::of(configuration, &bounds))
            .flatten();
        let mut parts = Vec::new();
        for occurrence in package
            .occurrences(configuration)
            .iter()
            .filter(|o| keep(o))
        {
            let id = occurrence.solid;
            let unproven = || {
                let why = "REDA can't measure this solid, as it isn't proven";
                Issue::new(Code::GeometryUnproven, "geometry.json", why).row(id)
            };
            let body = package
                .solid(id)
                .filter(|_| package.is_proven(id))
                .and_then(|shape| solid(package, id, shape))
                .ok_or_else(unproven)?;
            let at = Affine::from(&occurrence.placement);
            let part = Part {
                body: Body::Solid(body),
                at: at.clone(),
                off: package.fitted(id) + rounding(package.solid(id)),
            };
            if let Some(growth) = &grown {
                let low = package
                    .solid_bounds(id, &occurrence.placement)
                    .ok_or_else(unproven)?
                    .min[2] as f64;
                parts.extend(growth.moves(low).map(|by| Part {
                    at: by.after(&at),
                    ..part.clone()
                }));
            }
            parts.push(part);
        }
        Ok(Mechanical { parts })
    }

    /// A closed surface of flat triangles, each wound counter-clockwise seen from outside,
    /// with the true surface no further than `off` nm from it.
    pub fn of_facets(facets: Vec<[V; 3]>, off: f64) -> Mechanical {
        Mechanical {
            parts: vec![Part {
                body: Body::Facets(facets),
                at: Affine::from(&Rigid::IDENTITY),
                off,
            }],
        }
    }

    /// It, moved by `by`.
    pub fn placed(mut self, by: &Rigid) -> Mechanical {
        let by = Affine::from(by);
        for part in &mut self.parts {
            part.at = by.after(&part.at);
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// The least distance to `other`; `None` when either is nothing.
    pub fn distance(&self, other: &Mechanical) -> Option<Between> {
        let mut pairs: Vec<(f64, &Part, &Part)> = Vec::new();
        for a in &self.parts {
            let [low, high] = a.body.span(&a.at)?;
            for b in &other.parts {
                let [from, to] = b.body.span(&b.at)?;
                let apart = [0, 1, 2].map(|i| (from[i] - high[i]).max(low[i] - to[i]).max(0.0));
                pairs.push((length(apart) - a.off - b.off, a, b));
            }
        }
        // The nearest boxes first, so that most others need no look.
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut best: Option<Between> = None;
        let mut low = f64::INFINITY;
        for (least, a, b) in pairs {
            let known = best.map_or(f64::INFINITY, |b| b.distance.high);
            if least > known {
                low = low.min(least);
                continue;
            }
            let off = a.off + b.off;
            let Gap {
                low: from,
                high,
                points,
            } = Body::gap((&a.body, &a.at), (&b.body, &b.at), FINE, known + off);
            low = low.min(from - off);
            if high + off < known {
                let distance = Within {
                    low: 0.0,
                    high: high + off,
                };
                best = Some(Between { distance, points });
            }
        }
        best.map(|mut b| {
            b.distance.low = low.clamp(0.0, b.distance.high);
            b
        })
    }

    /// How far it reaches along `way` from the origin, where `way` is any length but zero;
    /// `None` when it is nothing.
    pub fn reach(&self, way: V) -> Option<Within> {
        let n = times(way, 1.0 / length(way));
        (self.parts.iter())
            .map(|p| {
                let [low, high] = p.body.reach(&p.at, n);
                Within { low, high }.widened(p.off)
            })
            .reduce(|a, b| Within {
                low: a.low.max(b.low),
                high: a.high.max(b.high),
            })
    }

    /// Where the plane through `origin` with the unit axes `x` and `y` cuts it. Within
    /// `off` of the plane nothing is told apart for a part that was fitted.
    pub fn section(&self, origin: V, x: V, y: V) -> Cut {
        let n = cross(x, y);
        let level = dot(n, origin);
        let mut met = false;
        let mut reach: [[Option<Within>; 2]; 2] = Default::default();
        for part in &self.parts {
            for (k, axis) in [x, y].into_iter().enumerate() {
                for (end, sign) in [-1.0, 1.0].into_iter().enumerate() {
                    let along = times(axis, sign);
                    let found = part.body.cut_reach(&part.at, (n, level), part.off, along);
                    let Some([low, high]) = found else {
                        continue;
                    };
                    met = true;
                    if low == f64::NEG_INFINITY {
                        return Cut::Unclear;
                    }
                    let from = dot(along, origin);
                    let own = Within {
                        low: low - from,
                        high: high - from,
                    }
                    .widened(part.off);
                    let so_far = &mut reach[k][end];
                    *so_far = Some(so_far.map_or(own, |s| Within {
                        low: s.low.max(own.low),
                        high: s.high.max(own.high),
                    }));
                }
            }
        }
        match (met, reach) {
            (false, _) => Cut::Missed,
            (true, [[Some(a), Some(b)], [Some(c), Some(d)]]) => {
                let back = |w: Within| Within {
                    low: -w.high,
                    high: -w.low,
                };
                Cut::Through(Section {
                    reach: [[back(a), b], [back(c), d]],
                })
            }
            _ => Cut::Unclear,
        }
    }
}

/// `shape`, with its faces ready to be measured.
pub(crate) fn solid(package: &Package, id: reda_model::Uuid, shape: &Shape) -> Option<Free> {
    let mut tolerance = package.manifest.tolerance as f64;
    if let Shape::Prism(p) = shape {
        // Its arcs end this far from their corners, and a hair for the sums.
        tolerance = tolerance.max(arc_miss(p) + 1e-3);
    }
    let straight = crate::brep::straight(id, shape);
    let brep = straight.as_ref().or_else(|| package.topology(id))?;
    let mut free = Free::unproven(brep, tolerance)?;
    free.measure_span();
    Some(free)
}

impl Package {
    /// The box around `configuration`, as large as its drawing allows where it records that.
    pub fn largest_bounds(&self, configuration: &Configuration) -> Result<Bounds, Issue> {
        let mut bounds = self.bounds(configuration)?;
        if let Some(growth) = Growth::of(configuration, &bounds) {
            for i in 0..2 {
                let reach = (bounds.max[i] - bounds.min[i]) as f64 / 2.0 * growth.sides[i];
                bounds.min[i] = (growth.middle[i] - reach).floor() as i64;
                bounds.max[i] = (growth.middle[i] + reach).ceil() as i64;
            }
            bounds.max[2] += growth.raise as i64;
        }
        Ok(bounds)
    }
}

/// How a Model grows to the largest size its drawing allows.
struct Growth {
    /// The middle of its box.
    middle: [f64; 2],
    sides: [f64; 2],
    top: f64,
    raise: f64,
}

impl Growth {
    fn of(configuration: &Configuration, bounds: &Bounds) -> Option<Growth> {
        let maximum = configuration.maximum?;
        let more = |largest: Option<i64>, modelled: i64| match largest {
            Some(l) if l > modelled && modelled > 0 => l as f64 / modelled as f64,
            _ => 1.0,
        };
        let size = bounds.size();
        let top = bounds.max[2];
        let growth = Growth {
            middle: [0, 1].map(|i| (bounds.min[i] + bounds.max[i]) as f64 / 2.0),
            sides: [more(maximum.length, size[0]), more(maximum.width, size[1])],
            top: more(maximum.height, top),
            raise: maximum.height.map_or(0, |h| (h - top).max(0)) as f64,
        };
        (growth.sides != [1.0; 2] || growth.raise > 0.0).then_some(growth)
    }

    /// The moves that make a solid whose lowest point is `low` as large as it may be: wider,
    /// higher, and both. One that goes below the seating plane, as a pin does, is lifted and
    /// not stretched.
    fn moves(&self, low: f64) -> impl Iterator<Item = Affine> + '_ {
        let wide = self.sides != [1.0; 2];
        let high = self.raise > 0.0;
        [(true, false), (false, true), (true, true)]
            .into_iter()
            .filter(move |(w, h)| (!w || wide) && (!h || high))
            .map(move |(w, h)| {
                let [a, b] = if w { self.sides } else { [1.0; 2] };
                let (c, lift) = match (h, low < 0.0) {
                    (false, _) => (1.0, 0.0),
                    (true, true) => (1.0, self.raise),
                    (true, false) => (self.top, 0.0),
                };
                let [x, y] = self.middle;
                Affine {
                    matrix: [[a, 0.0, 0.0], [0.0, b, 0.0], [0.0, 0.0, c]],
                    translation: [x * (1.0 - a), y * (1.0 - b), lift],
                }
            })
    }
}

/// How far a prism's arc may miss its corner, as both are whole nm: 1 nm at least.
fn rounding(shape: Option<&Shape>) -> f64 {
    match shape {
        Some(Shape::Prism(p)) if p.profile.iter().any(|c| c.arc.is_some()) => arc_miss(p).max(1.0),
        _ => 0.0,
    }
}
