//! Every kind of surface in nm, by what a proof needs of it: its point and its two
//! directions anywhere, and how far those can change over a part of its parameters.
//!
//! The parameters are a `brep`'s own, with lengths in nm. Going up in U and turning to V
//! runs counter-clockwise seen from the side [`Jet::normal`] points to.

use std::cell::OnceCell;

use super::curve::Curve;
use super::spline::{Axis, DEGREE, Pole, Quotient, bernstein, less_plane};
use super::{Rect, UNIT};
use crate::brep::curve::{V, add, length, sub, times, unit};
use crate::geometry::{Basis, CadSurface};
use crate::real::Real;
use crate::rigid::{FRAME_TOLERANCE, cross, dot, residual};

/// A point of a surface, and how it moves with each parameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Jet {
    pub at: V,
    pub u: V,
    pub v: V,
}

impl Jet {
    /// Square to the surface, as long as the area one step of both parameters covers.
    pub fn normal(&self) -> V {
        cross(self.u, self.v)
    }

    /// The direction of a step `w` of the parameters.
    pub fn along(&self, w: [f64; 2]) -> V {
        add(times(self.u, w[0]), times(self.v, w[1]))
    }
}

/// What no component of a derivative passes over a part of a surface, either way.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Limits {
    pub u: V,
    pub v: V,
    pub uu: V,
    pub uv: V,
    pub vv: V,
}

impl Limits {
    fn with(&self, o: &Limits) -> Limits {
        let most = |a: V, b: V| [0, 1, 2].map(|i| a[i].max(b[i]));
        Limits {
            u: most(self.u, o.u),
            v: most(self.v, o.v),
            uu: most(self.uu, o.uu),
            uv: most(self.uv, o.uv),
            vv: most(self.vv, o.vv),
        }
    }

    /// How far a point can stray from its middle's flat piece, `h` either way in each
    /// parameter.
    pub fn stray(&self, h: [f64; 2]) -> V {
        [0, 1, 2].map(|i| {
            (self.uu[i] * h[0] * h[0] + self.vv[i] * h[1] * h[1]) / 2.0
                + self.uv[i] * h[0] * h[1]
                // What binary64 may have rounded off a coordinate.
                + 1e-7
        })
    }

    /// How far the direction of a step `w` can turn from the middle's.
    pub fn sway(&self, h: [f64; 2], w: [f64; 2]) -> V {
        let w = w.map(f64::abs);
        [0, 1, 2].map(|i| {
            w[0] * (self.uu[i] * h[0] + self.uv[i] * h[1])
                + w[1] * (self.uv[i] * h[0] + self.vv[i] * h[1])
        })
    }
}

/// How far from an axis, and how high, a surface turned about it is, by its V.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Profile {
    Straight {
        radius: f64,
        sin: f64,
        cos: f64,
    },
    /// `major` is zero for a ball.
    Round {
        major: f64,
        minor: f64,
    },
}

/// One polynomial patch of a spline surface.
#[derive(Clone, Debug, PartialEq)]
struct Patch {
    origin: V,
    /// Rows along V, one for each step of U.
    poles: Vec<Pole<3>>,
    limits: Limits,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Patches {
    u: Axis,
    v: Axis,
    list: Vec<Patch>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Kind {
    Plane,
    Turned(Profile),
    /// A curve moved along the frame's Z, by V.
    Extrusion(Curve<3>),
    /// A curve turned about the frame's Z by U; its parameter is V.
    Revolution(Curve<3>),
    Spline(Box<Patches>),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Surface {
    pub kind: Kind,
    origin: V,
    x: V,
    y: V,
    z: V,
}

fn frame(b: &Basis<3>) -> Result<[V; 4], &'static str> {
    const WHY: &str = "the axes are not square and of unit length";
    let (x, y) = (b.1.f64(), b.2.f64());
    let z = b.3.as_ref().ok_or(WHY)?.f64();
    let normal = cross(x, y);
    if residual(x, y) > FRAME_TOLERANCE || length(sub(times(normal, dot(normal, z)), z)) > 1e-11 {
        return Err(WHY);
    }
    Ok([b.0.f64().map(|v| v * UNIT), x, y, z])
}

impl Surface {
    /// `s` in nm, for a face whose parameters lie in `chart`, in the surface's own units.
    pub fn of(s: &CadSurface, chart: &Rect) -> Result<Surface, &'static str> {
        let positive = |r: &Real| {
            let r = r.f64() * UNIT;
            if r > 0.0 {
                Ok(r)
            } else {
                Err("a radius must be above zero")
            }
        };
        let turned = |basis: &Basis<3>, profile| {
            let [origin, x, y, z] = frame(basis)?;
            Ok(Surface {
                kind: Kind::Turned(profile),
                origin,
                x,
                y,
                z,
            })
        };
        let hair = |i: usize| 1e-9 * (chart[1][i] - chart[0][i]);
        match s {
            CadSurface::Plane(basis) => {
                let [origin, x, y, z] = frame(basis)?;
                Ok(Surface {
                    kind: Kind::Plane,
                    origin,
                    x,
                    y,
                    z,
                })
            }
            CadSurface::Cylinder { basis, radius } => {
                let radius = positive(radius)?;
                turned(
                    basis,
                    Profile::Straight {
                        radius,
                        sin: 0.0,
                        cos: 1.0,
                    },
                )
            }
            CadSurface::Cone {
                basis,
                angle,
                radius,
            } => {
                let (sin, cos) = angle.f64().sin_cos();
                let radius = radius.f64() * UNIT;
                if radius < 0.0 || sin == 0.0 || cos <= 0.0 {
                    return Err(
                        "a cone needs a radius of zero or more and an angle under a right one",
                    );
                }
                turned(basis, Profile::Straight { radius, sin, cos })
            }
            CadSurface::Sphere { basis, radius } => {
                let minor = positive(radius)?;
                turned(basis, Profile::Round { major: 0.0, minor })
            }
            CadSurface::Torus {
                basis,
                major,
                minor,
            } => {
                let (major, minor) = (positive(major)?, positive(minor)?);
                turned(basis, Profile::Round { major, minor })
            }
            CadSurface::Extrusion { curve, direction } => {
                let z = direction.f64();
                unit(z).ok_or("the direction has no length")?;
                let (from, to) = (chart[0][0] - hair(0), chart[1][0] + hair(0));
                Ok(Surface {
                    kind: Kind::Extrusion(Curve::of(curve, [UNIT; 3], from, to)?),
                    origin: [0.0; 3],
                    x: [0.0; 3],
                    y: [0.0; 3],
                    z,
                })
            }
            CadSurface::Revolution {
                curve,
                origin,
                axis,
            } => {
                let z = unit(axis.f64()).ok_or("the axis has no length")?;
                let (from, to) = (chart[0][1] - hair(1), chart[1][1] + hair(1));
                Ok(Surface {
                    kind: Kind::Revolution(Curve::of(curve, [UNIT; 3], from, to)?),
                    origin: origin.f64().map(|v| v * UNIT),
                    x: [0.0; 3],
                    y: [0.0; 3],
                    z,
                })
            }
            CadSurface::Spline { u, v, poles } => {
                let columns = poles.first().map_or(0, Vec::len);
                if poles.iter().any(|row| row.len() != columns) {
                    return Err("the rows of poles differ in length");
                }
                let (u, v) = (
                    Axis::new(u.degree, u.periodic, &u.knots, poles.len())?,
                    Axis::new(v.degree, v.periodic, &v.knots, columns)?,
                );
                for (i, axis) in [&u, &v].into_iter().enumerate() {
                    let ends = [axis.breaks[0], axis.breaks[axis.breaks.len() - 1]];
                    let slack = hair(i).max(1e-9 * (ends[1] - ends[0]));
                    if axis.period().is_none()
                        && (chart[0][i] < ends[0] - slack || chart[1][i] > ends[1] + slack)
                    {
                        return Err("the face leaves the spline's domain");
                    }
                }
                let all: Vec<Vec<(V, f64)>> = (poles.iter())
                    .map(|row| {
                        (row.iter())
                            .map(|(p, w)| (p.f64().map(|v| v * UNIT), w.f64()))
                            .collect()
                    })
                    .collect();
                if all.iter().flatten().any(|(_, w)| *w <= 0.0) {
                    return Err("a weight must be above zero");
                }
                Ok(Surface {
                    kind: Kind::Spline(Box::new(Patches::new(u, v, &all).tightened(&all))),
                    origin: [0.0; 3],
                    x: [0.0; 3],
                    y: [0.0; 3],
                    z: [0.0; 3],
                })
            }
        }
    }

    /// The nm or native units of a `brep`'s own parameters.
    pub fn units(s: &CadSurface) -> [f64; 2] {
        match s {
            CadSurface::Plane(_) => [UNIT, UNIT],
            CadSurface::Cylinder { .. }
            | CadSurface::Cone { .. }
            | CadSurface::Extrusion { .. } => [1.0, UNIT],
            _ => [1.0, 1.0],
        }
    }

    /// +1 when its plain side, away from an axis or a centre or along a plane's Z, is
    /// where [`Jet::normal`] points, else −1.
    pub fn hand(&self) -> f64 {
        match self.kind {
            Kind::Plane | Kind::Turned(_) => dot(cross(self.x, self.y), self.z).signum(),
            _ => 1.0,
        }
    }

    /// The turn after which each parameter comes back to the same point.
    pub fn period(&self) -> [Option<f64>; 2] {
        let turn = Some(std::f64::consts::TAU);
        match &self.kind {
            Kind::Plane => [None, None],
            Kind::Turned(Profile::Round { major, .. }) if *major > 0.0 => [turn, turn],
            Kind::Turned(_) | Kind::Revolution(_) => [turn, None],
            Kind::Extrusion(_) => [None, None],
            Kind::Spline(s) => [s.u.period(), s.v.period()],
        }
    }

    pub fn jet(&self, u: f64, v: f64) -> Jet {
        match &self.kind {
            Kind::Plane => Jet {
                at: add(self.origin, add(times(self.x, u), times(self.y, v))),
                u: self.x,
                v: self.y,
            },
            Kind::Turned(profile) => {
                let (out, up, dout, dup) = match *profile {
                    Profile::Straight { radius, sin, cos } => (radius + v * sin, v * cos, sin, cos),
                    Profile::Round { major, minor } => {
                        let (s, c) = v.sin_cos();
                        (major + minor * c, minor * s, -minor * s, minor * c)
                    }
                };
                let (s, c) = u.sin_cos();
                let radial = add(times(self.x, c), times(self.y, s));
                let round = add(times(self.x, -s), times(self.y, c));
                Jet {
                    at: add(self.origin, add(times(radial, out), times(self.z, up))),
                    u: times(round, out),
                    v: add(times(radial, dout), times(self.z, dup)),
                }
            }
            Kind::Extrusion(curve) => {
                let (at, du) = curve.at(u);
                Jet {
                    at: add(at, times(self.z, v)),
                    u: du,
                    v: self.z,
                }
            }
            Kind::Revolution(curve) => {
                let (at, dv) = curve.at(v);
                let (s, c) = u.sin_cos();
                let turn = |p: V| {
                    let up = times(self.z, dot(p, self.z));
                    let out = sub(p, up);
                    let aside = cross(self.z, out);
                    (
                        add(up, add(times(out, c), times(aside, s))),
                        add(times(out, -s), times(aside, c)),
                    )
                };
                let (p, round) = turn(sub(at, self.origin));
                Jet {
                    at: add(self.origin, p),
                    u: round,
                    v: turn(dv).0,
                }
            }
            Kind::Spline(s) => s.jet(u, v),
        }
    }

    pub fn point(&self, uv: [f64; 2]) -> V {
        self.jet(uv[0], uv[1]).at
    }

    /// The values of parameter `i` strictly inside `from` and `to` where its pieces meet.
    pub fn breaks(&self, i: usize, from: f64, to: f64) -> Vec<f64> {
        let hair = 1e-9 * (to - from);
        let mut out = Vec::new();
        let mut offer = |at: f64| {
            if at > from + hair && at < to - hair {
                out.push(at);
            }
        };
        match (&self.kind, i) {
            (Kind::Extrusion(curve), 0) | (Kind::Revolution(curve), 1) => {
                (curve.pieces.iter()).for_each(|p| offer(p.from));
            }
            (Kind::Spline(s), _) => {
                let axis = if i == 0 { &s.u } else { &s.v };
                match axis.period() {
                    None => axis.knots.iter().for_each(|b| offer(*b)),
                    Some(period) => {
                        let first = ((from - axis.knots[0]) / period).floor() as i64;
                        let last = ((to - axis.knots[0]) / period).ceil() as i64;
                        for turn in first..=last.min(first + 64) {
                            let ends = &axis.knots[..axis.knots.len() - 1];
                            ends.iter().for_each(|b| offer(b + turn as f64 * period));
                        }
                    }
                }
            }
            _ => {}
        }
        out
    }

    /// Bounds on its derivatives over `part` of its parameters.
    pub fn limits(&self, part: &Rect) -> Limits {
        // How long a vector turned about Z can be along each axis.
        let round = |r: f64| self.z.map(|z| r * (1.0 - z * z).max(0.0).sqrt());
        match &self.kind {
            Kind::Plane => Limits {
                u: self.x.map(f64::abs),
                v: self.y.map(f64::abs),
                ..Limits::default()
            },
            Kind::Turned(Profile::Straight { radius, sin, cos }) => {
                let out = (radius + part[0][1] * sin)
                    .abs()
                    .max((radius + part[1][1] * sin).abs());
                let slope = round(sin.abs());
                Limits {
                    u: round(out),
                    v: [0, 1, 2].map(|i| slope[i] + (cos * self.z[i]).abs()),
                    uu: round(out),
                    uv: slope,
                    vv: [0.0; 3],
                }
            }
            Kind::Turned(Profile::Round { major, minor }) => {
                let bend = [0, 1, 2].map(|i| round(*minor)[i].hypot(minor * self.z[i]));
                // The furthest from the axis, and the steepest, over this part of the turn.
                let middle = (part[0][1] + part[1][1]) / 2.0;
                let h = (part[1][1] - part[0][1]) / 2.0;
                let (s, c) = middle.sin_cos();
                let out = major + minor * (c.abs() + h).min(1.0);
                let slope = minor * (s.abs() + h).min(1.0);
                Limits {
                    u: round(out),
                    v: bend,
                    uu: round(out),
                    uv: round(slope),
                    vv: bend,
                }
            }
            Kind::Extrusion(curve) => {
                let mut out = Limits {
                    v: self.z.map(f64::abs),
                    ..Limits::default()
                };
                for (piece, ..) in curve.within(part[0][0], part[1][0]) {
                    out = out.with(&Limits {
                        u: piece.speed,
                        uu: piece.bend,
                        ..out
                    });
                }
                out
            }
            Kind::Revolution(curve) => {
                let mut out = Limits::default();
                for (piece, low, high) in curve.within(part[0][1], part[1][1]) {
                    let (middle, h) = ((low + high) / 2.0, (high - low) / 2.0);
                    let (at, d) = piece.at(middle);
                    // The furthest from the axis: no further than its middle and what
                    // its speed can add.
                    let off = |p: V| length(sub(p, times(self.z, dot(p, self.z))));
                    let speed =
                        [0, 1, 2].map(|i| (d[i].abs() + piece.bend[i] * h).min(piece.speed[i]));
                    let r = off(sub(at, self.origin)) + length(speed) * h;
                    let turned = |v: V| {
                        let up = (0..3).map(|i| v[i] * self.z[i].abs()).sum::<f64>();
                        let across = round(length(v));
                        [0, 1, 2].map(|i| (across[i] + up * self.z[i].abs()).min(length(v)))
                    };
                    out = out.with(&Limits {
                        u: round(r),
                        v: turned(speed),
                        uu: round(r),
                        uv: round(length(speed)),
                        vv: turned(piece.bend),
                    });
                }
                out
            }
            Kind::Spline(s) => s.limits(part),
        }
    }
}

impl Patches {
    fn new(u: Axis, v: Axis, all: &[Vec<(V, f64)>]) -> Patches {
        let mut list = Vec::new();
        Patches::each(&u, &v, all, &|_, _| true, &mut |patch| list.push(patch));
        Patches { u, v, list }
    }

    /// Works out the patches `wanted` names by their spans along U and V, in their order.
    fn each(
        u: &Axis,
        v: &Axis,
        all: &[Vec<(V, f64)>],
        wanted: &dyn Fn(usize, usize) -> bool,
        take: &mut dyn FnMut(Patch),
    ) {
        for su in 0..u.breaks.len() - 1 {
            // Along U first: for every column that is used, the pieces' poles.
            let origin = all[su.min(all.len() - 1)][0].0;
            let columns: Vec<OnceCell<Vec<Pole<3>>>> = vec![OnceCell::new(); all[0].len()];
            let column = |c: usize| {
                columns[c].get_or_init(|| {
                    u.piece(su, |r| {
                        let (p, weight) = all[r][c];
                        Pole {
                            at: times(sub(p, origin), weight),
                            weight,
                        }
                    })
                })
            };
            for sv in (0..v.breaks.len() - 1).filter(|sv| wanted(su, *sv)) {
                let rows: Vec<Vec<Pole<3>>> = (0..=u.degree)
                    .map(|r| v.piece(sv, |c| column(c)[r]))
                    .collect();
                // Measured from its own middle, for the bounds' sake.
                let flat: Vec<Pole<3>> = rows.concat();
                let centre = times(
                    flat.iter()
                        .fold([0.0; 3], |s, p| add(s, times(p.at, 1.0 / p.weight))),
                    1.0 / flat.len() as f64,
                );
                let poles: Vec<Pole<3>> = (flat.iter())
                    .map(|p| Pole {
                        at: sub(p.at, times(centre, p.weight)),
                        weight: p.weight,
                    })
                    .collect();
                let long = [
                    u.breaks[su + 1] - u.breaks[su],
                    v.breaks[sv + 1] - v.breaks[sv],
                ];
                take(Patch {
                    origin: add(origin, centre),
                    limits: patch_limits(&poles, [u.degree, v.degree], long),
                    poles,
                });
            }
        }
    }

    /// It cut into more pieces for as long as that makes a bound much tighter: over a
    /// long piece of a high degree they say very little. Of a surface with many pieces, a
    /// few spread over it say whether to cut; that only decides how tight the bounds get.
    fn tightened(self, all: &[Vec<(V, f64)>]) -> Patches {
        const TRIED: usize = 64;
        let whole = self.list.len();
        // A long helix has hundreds of pieces to begin with, and they need cutting as well.
        let pieces = (16 * whole).max(1024);
        let along = self.v.breaks.len() - 1;
        let every = whole.div_ceil(TRIED);
        let most = |u: &Axis, v: &Axis, cuts: [usize; 2]| {
            let mut most = [0.0f64; 3];
            let wanted = |su: usize, sv: usize| {
                ((su >> cuts[0]) * along + (sv >> cuts[1])).is_multiple_of(every)
            };
            Patches::each(u, v, all, &wanted, &mut |p| {
                let l = &p.limits;
                let own = [length(l.uu), length(l.uv), length(l.vv)];
                most = [0, 1, 2].map(|i| most[i].max(own[i]));
            });
            most
        };
        let (mut u, mut v, mut cuts) = (self.u.clone(), self.v.clone(), [0, 0]);
        let mut old = most(&u, &v, cuts);
        let mut settled = [false; 2];
        'cut: while settled != [true; 2] {
            for (k, settled) in settled.iter_mut().enumerate() {
                if (whole << (cuts[0] + cuts[1])) * 2 > pieces {
                    break 'cut;
                }
                let (finer_u, finer_v, by) = match k {
                    0 => (u.clone(), v.halved(), [cuts[0], cuts[1] + 1]),
                    _ => (u.halved(), v.clone(), [cuts[0] + 1, cuts[1]]),
                };
                let new = most(&finer_u, &finer_v, by);
                *settled = !(0..3).any(|i| new[i] < 0.8 * old[i]);
                if !*settled {
                    (u, v, cuts, old) = (finer_u, finer_v, by, new);
                }
            }
        }
        match cuts {
            [0, 0] => self,
            _ => Patches::new(u, v, all),
        }
    }

    /// The span of `axis` that `t` is on, and how far along it.
    fn span(axis: &Axis, t: f64) -> (usize, f64, f64) {
        let first = axis.breaks[0];
        let t = axis
            .period()
            .map_or(t, |p| first + (t - first).rem_euclid(p));
        let last = axis.breaks.len() - 2;
        let i = axis.breaks.partition_point(|b| *b <= t).saturating_sub(1);
        let i = i.min(last);
        let long = axis.breaks[i + 1] - axis.breaks[i];
        (i, (t - axis.breaks[i]) / long, long)
    }

    fn jet(&self, u: f64, v: f64) -> Jet {
        let (iu, su, lu) = Patches::span(&self.u, u);
        let (iv, sv, lv) = Patches::span(&self.v, v);
        let patch = &self.list[iu * (self.v.breaks.len() - 1) + iv];
        let j = evaluate(&patch.poles, [self.u.degree, self.v.degree], [su, sv]);
        Jet {
            at: add(patch.origin, j.at),
            u: times(j.u, 1.0 / lu),
            v: times(j.v, 1.0 / lv),
        }
    }

    fn limits(&self, part: &Rect) -> Limits {
        let spans = |axis: &Axis, from: f64, to: f64| -> Vec<usize> {
            let count = axis.breaks.len() - 1;
            let hair = 1e-9 * (to - from);
            if axis.period().is_some_and(|p| to - from >= p) {
                return (0..count).collect();
            }
            let a = Patches::span(axis, from + hair).0;
            let b = Patches::span(axis, to - hair).0;
            if a <= b && to - from <= axis.breaks[count] - axis.breaks[0] {
                (a..=b).collect()
            } else {
                (a..count).chain(0..=b).collect()
            }
        };
        let mut out = Limits::default();
        for i in spans(&self.u, part[0][0], part[1][0]) {
            for j in spans(&self.v, part[0][1], part[1][1]) {
                out = out.with(&self.list[i * (self.v.breaks.len() - 1) + j].limits);
            }
        }
        out
    }
}

/// A patch at a share of each of its two ways, measured from its origin and by those.
fn evaluate(poles: &[Pole<3>], [p, q]: [usize; 2], [su, sv]: [f64; 2]) -> Jet {
    let (bu, du) = bernstein(p, su);
    let (bv, dv) = bernstein(q, sv);
    let (mut at, mut along, mut up) = ([0.0; 4], [0.0; 4], [0.0; 4]);
    for (i, row) in poles.chunks(q + 1).enumerate() {
        let (mut a, mut b) = ([0.0; 4], [0.0; 4]);
        for (j, pole) in row.iter().enumerate() {
            let h = [pole.at[0], pole.at[1], pole.at[2], pole.weight];
            for k in 0..4 {
                a[k] += h[k] * bv[j];
                b[k] += h[k] * dv[j];
            }
        }
        for k in 0..4 {
            at[k] += a[k] * bu[i];
            along[k] += a[k] * du[i];
            up[k] += b[k] * bu[i];
        }
    }
    let p = [0, 1, 2].map(|k| at[k] / at[3]);
    let slope = |d: [f64; 4]| [0, 1, 2].map(|k| (d[k] - p[k] * d[3]) / at[3]);
    Jet {
        at: p,
        u: slope(along),
        v: slope(up),
    }
}

/// Bounds over one patch from its control points' differences, `long` in each parameter.
fn patch_limits(poles: &[Pole<3>], degree: [usize; 2], long: [f64; 2]) -> Limits {
    debug_assert!(degree.iter().all(|d| *d <= DEGREE));
    let middle = evaluate(poles, degree, [0.5; 2]);
    let start = sub(middle.at, times(add(middle.u, middle.v), 0.5));
    let poles = less_plane(poles, degree[1] + 1, start, [middle.u, middle.v]);
    let [p, q] = degree.map(|d| d + 1);
    let at = |i: usize, j: usize| &poles[i * (q + 1) + j];
    let most = |rows: usize, columns: usize, by: f64, f: &dyn Fn(usize, usize) -> [f64; 4]| {
        let mut out = [0.0f64; 4];
        for i in 0..rows {
            for j in 0..columns {
                let d = f(i, j);
                out = [0, 1, 2, 3].map(|k| out[k].max(d[k].abs()));
            }
        }
        let out = out.map(|v| v * by);
        ([out[0], out[1], out[2]], out[3])
    };
    let mix = |list: &[(usize, usize, f64)]| -> [f64; 4] {
        let mut out = [0.0; 4];
        for (i, j, by) in list {
            let pole = at(*i, *j);
            (0..3).for_each(|k| out[k] += pole.at[k] * by);
            out[3] += pole.weight * by;
        }
        out
    };
    let (fu, fv) = (p as f64 / long[0], q as f64 / long[1]);
    let (su, sv) = ((p - 1) as f64 / long[0], (q - 1) as f64 / long[1]);
    let u = most(p, q + 1, fu, &|i, j| mix(&[(i + 1, j, 1.0), (i, j, -1.0)]));
    let v = most(p + 1, q, fv, &|i, j| mix(&[(i, j + 1, 1.0), (i, j, -1.0)]));
    let uu = most(p - 1, q + 1, fu * su, &|i, j| {
        mix(&[(i + 2, j, 1.0), (i + 1, j, -2.0), (i, j, 1.0)])
    });
    let vv = most(p + 1, q - 1, fv * sv, &|i, j| {
        mix(&[(i, j + 2, 1.0), (i, j + 1, -2.0), (i, j, 1.0)])
    });
    let uv = most(p, q, fu * fv, &|i, j| {
        mix(&[
            (i + 1, j + 1, 1.0),
            (i + 1, j, -1.0),
            (i, j + 1, -1.0),
            (i, j, 1.0),
        ])
    });
    let quotient = Quotient {
        reach: poles.iter().fold([0.0f64; 3], |m, p| {
            [0, 1, 2].map(|k| m[k].max((p.at[k] / p.weight).abs()))
        }),
        least: poles.iter().fold(f64::INFINITY, |m, p| m.min(p.weight)),
    };
    let along = (quotient.first(u.0, u.1), u.1);
    let up = (quotient.first(v.0, v.1), v.1);
    let with = |own: V, step: V, long: f64| [0, 1, 2].map(|i| own[i] + step[i].abs() / long);
    Limits {
        u: with(along.0, middle.u, long[0]),
        v: with(up.0, middle.v, long[1]),
        uu: quotient.second(uu.0, uu.1, along, along),
        uv: quotient.second(uv.0, uv.1, along, up),
        vv: quotient.second(vv.0, vv.1, up, up),
    }
}
