//! Planes, cylinders, cones, spheres and rings (tori) in nm, and the lines and circles
//! two of them meet in.
//!
//! A surface's *chart* is its two parameters, scaled so that a step in it is no shorter
//! than the same step on the surface. Its *outside* is where its plain normal points: Z
//! for a plane, away from the axis or the centre for the others.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use super::curve::{
    Curve, PARALLEL, Path, V, add, chord, distance, length, square_to, sub, times, unit,
};
use crate::rigid::{cross, dot};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    Plane,
    Cylinder {
        radius: f64,
    },
    /// `radius` at the origin, growing by `sin` over each unit of its slope.
    Cone {
        radius: f64,
        sin: f64,
        cos: f64,
    },
    Sphere {
        radius: f64,
    },
    Torus {
        major: f64,
        minor: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Surface {
    pub kind: Kind,
    pub origin: V,
    pub x: V,
    pub y: V,
    pub z: V,
}

/// What two surfaces have in common.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Common {
    /// They are one surface, to within the tolerance.
    Same,
    /// These lines, circles and single points; none when they lie apart.
    Curves(Vec<Curve>, Vec<V>),
    /// A curve REDA has no closed form for.
    Unknown,
}

/// How two unit directions lie to each other.
#[derive(Clone, Copy, PartialEq)]
enum Lie {
    Parallel,
    Square,
    Askew,
    /// Too near parallel or square to be told from it.
    Unclear,
}

fn lie(a: V, b: V) -> Lie {
    let (across, along) = (length(cross(a, b)), dot(a, b).abs());
    if across < PARALLEL {
        Lie::Parallel
    } else if along < PARALLEL {
        Lie::Square
    } else if across < 1e-5 || along < 1e-5 {
        Lie::Unclear
    } else {
        Lie::Askew
    }
}

impl Surface {
    pub fn plane(origin: V, normal: V) -> Surface {
        let x = square_to(normal);
        Surface {
            kind: Kind::Plane,
            origin,
            x,
            y: cross(normal, x),
            z: normal,
        }
    }

    /// +1 when X, Y and Z are right-handed, else −1: which way the chart's own normal
    /// (along U, turned to V) points against the outside.
    pub fn hand(&self) -> f64 {
        dot(cross(self.x, self.y), self.z).signum()
    }

    fn local(&self, p: V) -> V {
        let d = sub(p, self.origin);
        [dot(d, self.x), dot(d, self.y), dot(d, self.z)]
    }

    /// A chart step of one parameter unit in nm.
    pub fn scale(&self, widest: f64) -> [f64; 2] {
        match self.kind {
            Kind::Plane => [1.0, 1.0],
            Kind::Cylinder { radius } => [radius, 1.0],
            Kind::Cone { .. } => [widest, 1.0],
            Kind::Sphere { radius } => [radius, radius],
            Kind::Torus { major, minor } => [major + minor, minor],
        }
    }

    /// The turn after which each parameter repeats.
    pub fn period(&self) -> [Option<f64>; 2] {
        match self.kind {
            Kind::Plane => [None, None],
            Kind::Torus { .. } => [Some(TAU), Some(TAU)],
            _ => [Some(TAU), None],
        }
    }

    /// Whether the surface bends as each parameter grows, which is an angle then. A sphere's
    /// second does and never repeats, as it stops at the poles.
    pub fn turns(&self) -> [bool; 2] {
        match self.kind {
            Kind::Plane => [false, false],
            Kind::Cylinder { .. } | Kind::Cone { .. } => [true, false],
            Kind::Sphere { .. } | Kind::Torus { .. } => [true, true],
        }
    }

    /// The parameters of the surface point nearest `p`.
    pub fn chart(&self, p: V) -> [f64; 2] {
        let [x, y, z] = self.local(p);
        let out = x.hypot(y);
        match self.kind {
            Kind::Plane => [x, y],
            Kind::Cylinder { .. } => [y.atan2(x), z],
            Kind::Cone { radius, sin, cos } => [y.atan2(x), (out - radius) * sin + z * cos],
            Kind::Sphere { .. } => [y.atan2(x), z.atan2(out)],
            Kind::Torus { major, .. } => [y.atan2(x), z.atan2(out - major)],
        }
    }

    pub fn point(&self, [u, v]: [f64; 2]) -> V {
        let (out, z) = match self.kind {
            Kind::Plane => {
                return add(self.origin, add(times(self.x, u), times(self.y, v)));
            }
            Kind::Cylinder { radius } => (radius, v),
            Kind::Cone { radius, sin, cos } => (radius + v * sin, v * cos),
            Kind::Sphere { radius } => (radius * v.cos(), radius * v.sin()),
            Kind::Torus { major, minor } => (major + minor * v.cos(), minor * v.sin()),
        };
        let (sin, cos) = u.sin_cos();
        let round = add(times(self.x, out * cos), times(self.y, out * sin));
        add(self.origin, add(round, times(self.z, z)))
    }

    /// How far outside the surface `p` is. It never changes faster than `p` moves, and is
    /// zero on the surface only.
    pub fn off(&self, p: V) -> f64 {
        let [x, y, z] = self.local(p);
        let out = x.hypot(y);
        match self.kind {
            Kind::Plane => z,
            Kind::Cylinder { radius } => out - radius,
            Kind::Cone { radius, sin, cos } => (out - radius) * cos - z * sin,
            Kind::Sphere { radius } => out.hypot(z) - radius,
            Kind::Torus { major, minor } => (out - major).hypot(z) - minor,
        }
    }

    /// The unit normal at a point of the surface, pointing outside.
    pub fn normal(&self, p: V) -> V {
        let [x, y, z] = self.local(p);
        let out = x.hypot(y).max(f64::MIN_POSITIVE);
        let radial = add(times(self.x, x / out), times(self.y, y / out));
        let n = match self.kind {
            Kind::Plane => return self.z,
            Kind::Cylinder { .. } => radial,
            Kind::Cone { sin, cos, .. } => sub(times(radial, cos), times(self.z, sin)),
            Kind::Sphere { .. } => sub(p, self.origin),
            Kind::Torus { major, .. } => add(times(radial, out - major), times(self.z, z)),
        };
        unit(n).unwrap_or(self.z)
    }

    /// The nm² of surface at `p` for one unit of each parameter.
    pub fn spread(&self, p: V) -> f64 {
        let [x, y, _] = self.local(p);
        let out = x.hypot(y);
        match self.kind {
            Kind::Plane => 1.0,
            Kind::Cylinder { .. } | Kind::Cone { .. } => out,
            Kind::Sphere { radius } => radius * out,
            Kind::Torus { minor, .. } => minor * out,
        }
    }

    /// The tightest radius it bends to at `p`; `None` where it is flat.
    pub fn bend(&self, p: V) -> Option<f64> {
        match self.kind {
            Kind::Plane => None,
            Kind::Cylinder { radius } | Kind::Sphere { radius } => Some(radius),
            Kind::Cone { .. } => {
                let [x, y, _] = self.local(p);
                Some(x.hypot(y))
            }
            Kind::Torus { major, minor } => Some(minor.min(major - minor)),
        }
    }

    /// The points inside its own chart where it reaches furthest along `n`. The other
    /// kinds are straight one way, so they reach furthest on a face's edge.
    pub fn crests(&self, n: V) -> Vec<V> {
        match self.kind {
            Kind::Sphere { radius } => vec![add(self.origin, times(n, radius))],
            Kind::Torus { major, minor } => {
                let flat = sub(n, times(self.z, dot(n, self.z)));
                let out = unit(flat).map_or(self.origin, |f| add(self.origin, times(f, major)));
                vec![add(out, times(n, minor))]
            }
            _ => Vec::new(),
        }
    }

    /// Its profile in the half-plane through the axis from `at` along `axis`, when it is
    /// turned about it.
    fn profile(&self, at: V, axis: V, tolerance: f64) -> Option<Profile> {
        let from = sub(self.origin, at);
        let up = dot(from, axis);
        let aside = distance(from, times(axis, up));
        if let Kind::Sphere { radius } = self.kind {
            return (aside <= tolerance).then_some(Profile::Round {
                at: [0.0, up],
                radius,
            });
        }
        if lie(self.z, axis) != Lie::Parallel {
            return None;
        }
        if self.kind == Kind::Plane {
            return Some(Profile::Straight {
                at: [0.0, up],
                along: [1.0, 0.0],
            });
        }
        if aside > tolerance {
            return None;
        }
        let same = dot(self.z, axis).signum();
        Some(match self.kind {
            Kind::Cylinder { radius } => Profile::Straight {
                at: [radius, up],
                along: [0.0, 1.0],
            },
            Kind::Cone { radius, sin, cos } => Profile::Straight {
                at: [radius, up],
                along: [sin, cos * same],
            },
            Kind::Torus { major, minor } => Profile::Round {
                at: [major, up],
                radius: minor,
            },
            Kind::Plane | Kind::Sphere { .. } => unreachable!("answered above"),
        })
    }
}

/// A line or circle in the half-plane through an axis: the distance from it, then along.
#[derive(Clone, Copy)]
enum Profile {
    Straight { at: [f64; 2], along: [f64; 2] },
    Round { at: [f64; 2], radius: f64 },
}

enum Crossing {
    Same,
    At(Vec<[f64; 2]>),
    Unclear,
}

fn cross_profiles(a: Profile, b: Profile, tolerance: f64) -> Crossing {
    use Profile::{Round, Straight};
    let minus = |a: [f64; 2], b: [f64; 2]| [a[0] - b[0], a[1] - b[1]];
    let along = |at: [f64; 2], d: [f64; 2], t: f64| [at[0] + d[0] * t, at[1] + d[1] * t];
    match (a, b) {
        (Straight { at, along: d }, Straight { at: o, along: e }) => {
            let across = d[0] * e[1] - d[1] * e[0];
            let to = minus(o, at);
            let off = to[0] * d[1] - to[1] * d[0];
            if across.abs() < PARALLEL {
                match off.abs() <= tolerance {
                    true => Crossing::Same,
                    false => Crossing::At(Vec::new()),
                }
            } else if across.abs() < 1e-5 {
                Crossing::Unclear
            } else {
                let t = (to[0] * e[1] - to[1] * e[0]) / across;
                Crossing::At(vec![along(at, d, t)])
            }
        }
        (Straight { at, along: d }, Round { at: c, radius })
        | (Round { at: c, radius }, Straight { at, along: d }) => {
            let to = minus(c, at);
            let foot = to[0] * d[0] + to[1] * d[1];
            let off = (to[0] * d[1] - to[1] * d[0]).abs();
            let halves = chord(off, radius, tolerance).into_iter();
            Crossing::At(halves.map(|h| along(at, d, foot + h)).collect())
        }
        (Round { at, radius }, Round { at: c, radius: r2 }) => {
            let to = minus(c, at);
            let d = to[0].hypot(to[1]);
            if d <= tolerance {
                return match (radius - r2).abs() <= tolerance {
                    true => Crossing::Same,
                    false if d == 0.0 || (radius - r2).abs() > 2.0 * tolerance => {
                        Crossing::At(Vec::new())
                    }
                    false => Crossing::Unclear,
                };
            }
            let toward = [to[0] / d, to[1] / d];
            let level = (d * d + radius * radius - r2 * r2) / (2.0 * d);
            let touch = (d - (radius + r2)).abs() <= tolerance
                || (d - (radius - r2).abs()).abs() <= tolerance;
            let level = if touch { radius.copysign(level) } else { level };
            let foot = along(at, toward, level);
            let halves = match touch {
                true => vec![0.0],
                false => chord(level.abs(), radius, 0.0),
            };
            let aside = [-toward[1], toward[0]];
            Crossing::At(halves.into_iter().map(|h| along(foot, aside, h)).collect())
        }
    }
}

/// What `a` and `b` have in common within `size` of `middle`.
pub(crate) fn common(a: &Surface, b: &Surface, middle: V, size: f64, tolerance: f64) -> Common {
    if let (Kind::Plane, Kind::Plane) = (a.kind, b.kind) {
        return planes(a, b, middle, size, tolerance);
    }
    // Turned about one axis: circles.
    let axis = match (a.kind, b.kind) {
        (Kind::Sphere { .. }, Kind::Sphere { .. }) => {
            Some((a.origin, unit(sub(b.origin, a.origin)).unwrap_or(a.z)))
        }
        (Kind::Sphere { .. }, Kind::Plane) => Some((a.origin, b.z)),
        (Kind::Plane, Kind::Sphere { .. }) => Some((b.origin, a.z)),
        (Kind::Sphere { .. } | Kind::Plane, _) => Some((b.origin, b.z)),
        _ => Some((a.origin, a.z)),
    };
    let profiles = axis.and_then(|(o, z)| {
        Some((
            a.profile(o, z, tolerance)?,
            b.profile(o, z, tolerance)?,
            o,
            z,
        ))
    });
    if let Some((p, q, o, z)) = profiles {
        return match cross_profiles(p, q, tolerance) {
            Crossing::Same => Common::Same,
            Crossing::Unclear => Common::Unknown,
            Crossing::At(points) => {
                let (mut curves, mut single) = (Vec::new(), Vec::new());
                for [out, up] in points {
                    let centre = add(o, times(z, up));
                    if out > tolerance {
                        curves.push(Curve::circle(centre, z, out));
                    } else if out >= -tolerance {
                        single.push(centre);
                    }
                }
                Common::Curves(curves, single)
            }
        };
    }
    match (a.kind, b.kind) {
        (Kind::Plane, _) => with_plane(b, a, middle, size, tolerance),
        (_, Kind::Plane) => with_plane(a, b, middle, size, tolerance),
        (Kind::Cylinder { radius }, Kind::Cylinder { radius: r2 })
            if lie(a.z, b.z) == Lie::Parallel =>
        {
            // Two circles seen along the axis.
            let seen = |s: &Surface| {
                let d = sub(s.origin, a.origin);
                add(a.origin, sub(d, times(a.z, dot(d, a.z))))
            };
            let one = Curve::circle(a.origin, a.z, radius);
            let other = Curve::circle(seen(b), a.z, r2);
            // As a coaxial pair was answered above, equal circles don't get here.
            let points = super::curve::meet(&one, &other, tolerance);
            let up = dot(sub(middle, a.origin), a.z);
            let lines = points.into_iter().map(|s| {
                let at = add(one.point(s), times(a.z, up));
                Curve::line(at, a.z, size)
            });
            Common::Curves(lines.collect(), Vec::new())
        }
        _ => Common::Unknown,
    }
}

fn planes(a: &Surface, b: &Surface, middle: V, size: f64, tolerance: f64) -> Common {
    let across = cross(a.z, b.z);
    match lie(a.z, b.z) {
        Lie::Parallel => match b.off(a.origin).abs() <= tolerance {
            true => Common::Same,
            false => Common::Curves(Vec::new(), Vec::new()),
        },
        Lie::Unclear if length(across) < 1e-5 => Common::Unknown,
        _ => {
            // From `middle` onto the line both planes share.
            let square = dot(across, across);
            let (ha, hb) = (-a.off(middle), -b.off(middle));
            let step = add(times(cross(b.z, across), ha), times(cross(across, a.z), hb));
            let at = add(middle, times(step, 1.0 / square));
            let along = times(across, 1.0 / square.sqrt());
            Common::Curves(vec![Curve::line(at, along, size)], Vec::new())
        }
    }
}

/// What a plane that isn't square to `s`'s axis cuts from it.
fn with_plane(s: &Surface, plane: &Surface, middle: V, size: f64, tolerance: f64) -> Common {
    let n = plane.z;
    let off = plane.off(s.origin);
    let lies = lie(s.z, n);
    match s.kind {
        Kind::Cylinder { radius } if lies == Lie::Square => {
            let foot = sub(s.origin, times(n, off));
            let foot = add(foot, times(s.z, dot(sub(middle, foot), s.z)));
            let aside = cross(s.z, n);
            let lines = (chord(off.abs(), radius, tolerance).into_iter())
                .map(|h| Curve::line(add(foot, times(aside, h)), s.z, size));
            Common::Curves(lines.collect(), Vec::new())
        }
        // Through the axis of a cone: two of its straight lines, each from the tip.
        Kind::Cone { radius, sin, cos } if lies == Lie::Square && off.abs() <= tolerance => {
            let aside = cross(s.z, n);
            let tip = add(s.origin, times(s.z, -radius / sin * cos));
            let lines = [1.0, -1.0].map(|side| {
                let along = add(
                    times(aside, side * sin.abs()),
                    times(s.z, cos * sin.signum()),
                );
                Curve {
                    from: 0.0,
                    ..Curve::line(tip, along, size + distance(tip, middle))
                }
            });
            Common::Curves(lines.to_vec(), Vec::new())
        }
        // Through the axis of a ring: its section, on both sides.
        Kind::Torus { major, minor } if lies == Lie::Square && off.abs() <= tolerance => {
            let aside = cross(s.z, n);
            let rounds = [1.0, -1.0]
                .map(|side| Curve::circle(add(s.origin, times(aside, side * major)), n, minor));
            Common::Curves(rounds.to_vec(), Vec::new())
        }
        // Clear of a ring: further off than its section and the tilt of its ring reach.
        Kind::Torus { major, minor }
            if off.abs() > minor + major * length(cross(s.z, n)) + tolerance =>
        {
            Common::Curves(Vec::new(), Vec::new())
        }
        _ => Common::Unknown,
    }
}

/// `curve` as a smooth function of the edge parameter `t`:
/// `constant + rate·t + cos·cos t + sin·sin t`. Two such curves are compared over a
/// whole interval by their coefficients, with no sampling.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Wave {
    pub constant: V,
    pub rate: V,
    pub cos: V,
    pub sin: V,
}

impl Wave {
    pub fn at(&self, t: f64) -> V {
        let (sin, cos) = t.sin_cos();
        let round = add(times(self.cos, cos), times(self.sin, sin));
        add(add(self.constant, times(self.rate, t)), round)
    }

    pub fn minus(&self, o: &Wave) -> Wave {
        Wave {
            constant: sub(self.constant, o.constant),
            rate: sub(self.rate, o.rate),
            cos: sub(self.cos, o.cos),
            sin: sub(self.sin, o.sin),
        }
    }

    /// No less than how long it gets anywhere from `from` to `to`: the straight part is
    /// longest at an end, and the round part never passes its two halves together.
    pub fn most(&self, from: f64, to: f64) -> f64 {
        let straight = |t: f64| length(add(self.constant, times(self.rate, t)));
        let round = (dot(self.cos, self.cos) + dot(self.sin, self.sin)).sqrt();
        straight(from).max(straight(to)) + round
    }

    /// `c + turned`, where `turned` goes round at `sign` times `t` from `phase`:
    /// `cos·cos(phase + sign·t) + sin·sin(phase + sign·t)`.
    pub fn turning(constant: V, cos: V, sin: V, phase: f64, sign: f64) -> Wave {
        let (s, c) = phase.sin_cos();
        Wave {
            constant,
            rate: [0.0; 3],
            cos: add(times(cos, c), times(sin, s)),
            sin: add(times(cos, -s * sign), times(sin, c * sign)),
        }
    }
}

/// A curve in a chart as an edge's parameter runs: straight, or a circle in a plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Track {
    Straight {
        at: [f64; 2],
        rate: [f64; 2],
    },
    Round {
        centre: [f64; 2],
        x: [f64; 2],
        y: [f64; 2],
        radius: f64,
    },
}

impl Track {
    pub fn at(&self, t: f64) -> [f64; 2] {
        match *self {
            Track::Straight { at, rate } => [at[0] + rate[0] * t, at[1] + rate[1] * t],
            Track::Round {
                centre,
                x,
                y,
                radius,
            } => {
                let (sin, cos) = t.sin_cos();
                [0, 1].map(|i| centre[i] + radius * (x[i] * cos + y[i] * sin))
            }
        }
    }
}

impl Surface {
    /// Where the chart curve `track` runs on this surface, over every `t`. `None` when
    /// it is none of the lines and circles that have a closed form.
    pub fn follow(&self, track: &Track) -> Option<Wave> {
        let flat = |p: [f64; 2]| add(times(self.x, p[0]), times(self.y, p[1]));
        let (at, rate) = match (*track, self.kind) {
            (Track::Straight { at, rate }, Kind::Plane) => {
                return Some(Wave {
                    constant: add(self.origin, flat(at)),
                    rate: flat(rate),
                    cos: [0.0; 3],
                    sin: [0.0; 3],
                });
            }
            (
                Track::Round {
                    centre,
                    x,
                    y,
                    radius,
                },
                Kind::Plane,
            ) => {
                return Some(Wave {
                    constant: add(self.origin, flat(centre)),
                    rate: [0.0; 3],
                    cos: times(flat(x), radius),
                    sin: times(flat(y), radius),
                });
            }
            (Track::Round { .. }, _) => return None,
            (Track::Straight { at, rate }, _) => (at, rate),
        };
        let turns = |r: f64| (r.abs() - 1.0).abs() <= 1e-12;
        if rate[1] == 0.0 && turns(rate[0]) {
            // Round the axis, at one height.
            let ring = self.point([0.0, at[1]]);
            let d = sub(ring, self.origin);
            let (out, up) = (dot(d, self.x), dot(d, self.z));
            return Some(Wave::turning(
                add(self.origin, times(self.z, up)),
                times(self.x, out),
                times(self.y, out),
                at[0],
                rate[0].signum(),
            ));
        }
        if rate[0] != 0.0 {
            return None;
        }
        let (sin, cos) = at[0].sin_cos();
        let radial = add(times(self.x, cos), times(self.y, sin));
        match self.kind {
            Kind::Cylinder { .. } | Kind::Cone { .. } => {
                let start = self.point(at);
                let slope = match self.kind {
                    Kind::Cone { sin, cos, .. } => add(times(radial, sin), times(self.z, cos)),
                    _ => self.z,
                };
                Some(Wave {
                    constant: start,
                    rate: times(slope, rate[1]),
                    cos: [0.0; 3],
                    sin: [0.0; 3],
                })
            }
            Kind::Sphere { radius } if turns(rate[1]) => Some(Wave::turning(
                self.origin,
                times(radial, radius),
                times(self.z, radius),
                at[1],
                rate[1].signum(),
            )),
            Kind::Torus { major, minor } if turns(rate[1]) => Some(Wave::turning(
                add(self.origin, times(radial, major)),
                times(radial, minor),
                times(self.z, minor),
                at[1],
                rate[1].signum(),
            )),
            _ => None,
        }
    }

    /// Whether chart height `v` is one a point of the surface has.
    pub fn has_height(&self, v: f64, tolerance: f64) -> bool {
        match self.kind {
            Kind::Sphere { radius } => (v.abs() - FRAC_PI_2) * radius <= tolerance,
            Kind::Cone { radius, sin, .. } => radius + v * sin >= -tolerance,
            _ => true,
        }
    }

    /// Whether both surfaces run the same way at `p`, to within a degree.
    pub fn is_tangent(&self, other: &Surface, p: V) -> bool {
        length(cross(self.normal(p), other.normal(p))) < (PI / 180.0)
    }
}

/// The circle or line an edge runs on, as a [`Wave`] over its parameter.
pub(crate) fn wave_of(path: &Path, scale: f64) -> Wave {
    match *path {
        Path::Line { at, along } => Wave {
            constant: at,
            rate: times(along, scale),
            cos: [0.0; 3],
            sin: [0.0; 3],
        },
        Path::Circle {
            centre,
            x,
            y,
            radius,
        } => Wave {
            constant: centre,
            rate: [0.0; 3],
            cos: times(x, radius),
            sin: times(y, radius),
        },
    }
}
