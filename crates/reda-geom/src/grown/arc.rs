//! The exact arc core: an Arc Track's centreline, measured as the true circle and never as
//! chords, so DRC and the outputs agree on where its copper is.
//!
//! Distances to an arc are the least of a few candidates: the ends of each curve against
//! the other, the pairs where the line joining them is normal to both (through the centre),
//! and zero where the two cross. Coordinates are taken relative to the centre, so the
//! squares stay small.

use super::P;
use crate::Millideg;
use std::f64::consts::{FRAC_PI_2, TAU};

type F = [f64; 2];

/// A circular arc about `centre` of `radius`, from the angle `start` (radians) sweeping
/// `sweep` (radians, counter-clockwise when positive, under a full turn either way).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcCore {
    pub centre: F,
    pub radius: f64,
    pub start: f64,
    pub sweep: f64,
    /// The two ends, exactly as given when the arc was made through them.
    pub from: F,
    pub to: F,
}

impl ArcCore {
    /// The arc from `from` to `to` sweeping `sweep`; `None` when it is no arc (no sweep, a
    /// whole turn or more, or ends that coincide).
    pub fn through(from: P, to: P, sweep: Millideg) -> Option<ArcCore> {
        if sweep.0 == 0 || sweep.0.abs() >= 360_000 || from == to {
            return None;
        }
        let (f, t) = (fp(from), fp(to));
        let (dx, dy) = (t[0] - f[0], t[1] - f[1]);
        let theta = (sweep.0 as f64 / 1000.0).to_radians();
        // centre = midpoint + left normal of the chord / 2 × cot(sweep / 2): exact for
        // quarter and half turns.
        let cot = match sweep.0 {
            90_000 | -270_000 => 1.0,
            180_000 | -180_000 => 0.0,
            270_000 | -90_000 => -1.0,
            _ => 1.0 / (theta / 2.0).tan(),
        };
        let centre = [
            (f[0] + t[0]) / 2.0 - cot * dy / 2.0,
            (f[1] + t[1]) / 2.0 + cot * dx / 2.0,
        ];
        let radius = (f[0] - centre[0]).hypot(f[1] - centre[1]);
        let start = (f[1] - centre[1]).atan2(f[0] - centre[0]);
        Some(ArcCore {
            centre,
            radius,
            start,
            sweep: theta,
            from: f,
            to: t,
        })
    }

    /// The arc about `centre` of `radius` from angle `start` sweeping `sweep` (radians).
    pub fn about(centre: F, radius: f64, start: f64, sweep: f64) -> ArcCore {
        let mut arc = ArcCore {
            centre,
            radius,
            start,
            sweep,
            from: [0.0; 2],
            to: [0.0; 2],
        };
        arc.from = arc.on_circle(start);
        arc.to = arc.on_circle(start + sweep);
        arc
    }

    /// The arc moved by `place`, a rigid motion (turns, flips and shifts) of whole
    /// nanometres: its ends are rounded, so a flip that reverses its turn is followed.
    pub fn placed(&self, place: impl Fn(P) -> P) -> ArcCore {
        let mid = self.at(0.5);
        let (f, m, t) = (
            place(round(self.from)),
            place(round(mid)),
            place(round(self.to)),
        );
        let turn = (m[0] - f[0]) as f64 * (t[1] - f[1]) as f64
            - (m[1] - f[1]) as f64 * (t[0] - f[0]) as f64;
        // Start, middle and end run counter-clockwise round a counter-clockwise arc.
        let sweep = self.sweep.abs() * turn.signum();
        let millideg = Millideg((sweep.to_degrees() * 1000.0).round() as i64);
        ArcCore::through(f, t, millideg).unwrap_or(*self)
    }

    fn on_circle(&self, angle: f64) -> F {
        [
            self.centre[0] + self.radius * angle.cos(),
            self.centre[1] + self.radius * angle.sin(),
        ]
    }

    /// The point a fraction `t` of the way along the arc.
    pub fn at(&self, t: f64) -> F {
        if t <= 0.0 {
            self.from
        } else if t >= 1.0 {
            self.to
        } else {
            self.on_circle(self.start + self.sweep * t)
        }
    }

    /// The part of the arc from fraction `t0` to `t1` of the way along it.
    pub fn part(&self, t0: f64, t1: f64) -> ArcCore {
        let mut arc = ArcCore::about(
            self.centre,
            self.radius,
            self.start + self.sweep * t0,
            self.sweep * (t1 - t0),
        );
        arc.from = self.at(t0);
        arc.to = self.at(t1);
        arc
    }

    /// The length along the curve.
    pub fn length(&self) -> f64 {
        self.radius * self.sweep.abs()
    }

    /// How far round from the start, in the sweep's direction, the direction `d` from the
    /// centre lies, as a fraction of the sweep; `None` when it is outside the arc.
    pub fn fraction(&self, d: F) -> Option<f64> {
        let angle = d[1].atan2(d[0]);
        let mut turned = (angle - self.start) * self.sweep.signum();
        turned = turned.rem_euclid(TAU);
        let span = self.sweep.abs();
        if turned <= span {
            Some(turned / span)
        } else {
            None
        }
    }

    fn holds(&self, d: F) -> bool {
        self.fraction(d).is_some()
    }

    /// The fraction of the way along the arc of its point nearest `p`, and how far `p` is
    /// from that point.
    pub fn nearest(&self, p: F) -> (f64, f64) {
        let d = sub(p, self.centre);
        let r = d[0].hypot(d[1]);
        let ends = [(0.0, dist(p, self.from)), (1.0, dist(p, self.to))];
        let mut best = if ends[0].1 <= ends[1].1 {
            ends[0]
        } else {
            ends[1]
        };
        if r > 0.0
            && let Some(t) = self.fraction(d)
            && (r - self.radius).abs() < best.1
        {
            best = (t, (r - self.radius).abs());
        }
        best
    }

    /// The box round the arc: its ends, and the circle's extremes it sweeps past.
    pub fn bounds(&self) -> (F, F) {
        let mut lo = [self.from[0].min(self.to[0]), self.from[1].min(self.to[1])];
        let mut hi = [self.from[0].max(self.to[0]), self.from[1].max(self.to[1])];
        for k in 0..4 {
            let a = FRAC_PI_2 * k as f64;
            if self.holds([a.cos(), a.sin()]) {
                let p = self.on_circle(a);
                lo = [lo[0].min(p[0]), lo[1].min(p[1])];
                hi = [hi[0].max(p[0]), hi[1].max(p[1])];
            }
        }
        (lo, hi)
    }

    /// The corners of chords along the arc, none further than `tolerance` from it (each
    /// chord's corners lie on the arc), starting at `from` and ending at `to`.
    pub fn points(&self, tolerance: f64) -> Vec<F> {
        let step = if self.radius > tolerance {
            2.0 * (1.0 - tolerance / self.radius).acos()
        } else {
            self.sweep.abs()
        };
        let n = ((self.sweep.abs() / step).ceil() as usize).clamp(1, 1 << 16);
        (0..=n).map(|i| self.at(i as f64 / n as f64)).collect()
    }

    /// The fractions along the segment `a`–`b` (and along the arc) where it crosses the
    /// arc.
    pub fn crossings(&self, a: F, b: F) -> Vec<(f64, f64)> {
        let a0 = sub(a, self.centre);
        let u = sub(b, a);
        let qa = dot(u, u);
        if qa == 0.0 {
            return Vec::new();
        }
        let qb = 2.0 * dot(a0, u);
        let qc = dot(a0, a0) - self.radius * self.radius;
        let disc = qb * qb - 4.0 * qa * qc;
        if disc < 0.0 {
            return Vec::new();
        }
        let root = disc.sqrt();
        let mut out = Vec::new();
        for t in [(-qb - root) / (2.0 * qa), (-qb + root) / (2.0 * qa)] {
            if (0.0..=1.0).contains(&t)
                && let Some(s) = self.fraction([a0[0] + t * u[0], a0[1] + t * u[1]])
                && !out.iter().any(|&(x, _): &(f64, f64)| x == t)
            {
                out.push((t, s));
            }
        }
        out
    }
}

fn round(p: F) -> P {
    [p[0].round() as i64, p[1].round() as i64]
}

fn fp(p: P) -> F {
    [p[0] as f64, p[1] as f64]
}

fn sub(a: F, b: F) -> F {
    [a[0] - b[0], a[1] - b[1]]
}

fn dot(a: F, b: F) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn dist(a: F, b: F) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn point_segment(p: F, a: F, b: F) -> f64 {
    let u = sub(b, a);
    let len2 = dot(u, u);
    let t = if len2 == 0.0 {
        0.0
    } else {
        (dot(sub(p, a), u) / len2).clamp(0.0, 1.0)
    };
    dist(p, [a[0] + t * u[0], a[1] + t * u[1]])
}

/// The distance from `p` to the arc.
pub(super) fn point_arc(p: F, arc: &ArcCore) -> f64 {
    arc.nearest(p).1
}

/// The distance between the segment `a`–`b` and the arc.
pub(super) fn segment_arc(a: F, b: F, arc: &ArcCore) -> f64 {
    if !arc.crossings(a, b).is_empty() {
        return 0.0;
    }
    let mut best = point_arc(a, arc)
        .min(point_arc(b, arc))
        .min(point_segment(arc.from, a, b))
        .min(point_segment(arc.to, a, b));
    // Inside both: the segment's foot of the centre, against the arc's points on the
    // line through the centre square to the segment.
    let u = sub(b, a);
    let len2 = dot(u, u);
    if len2 > 0.0 {
        let t = dot(sub(arc.centre, a), u) / len2;
        if t > 0.0 && t < 1.0 {
            let foot = [a[0] + t * u[0], a[1] + t * u[1]];
            let v = sub(foot, arc.centre);
            let r = v[0].hypot(v[1]);
            let dir = if r > 0.0 {
                [v[0] / r, v[1] / r]
            } else {
                let l = len2.sqrt();
                [-u[1] / l, u[0] / l]
            };
            for sign in [1.0, -1.0] {
                let d = [dir[0] * sign, dir[1] * sign];
                if arc.holds(d) {
                    let q = [
                        arc.centre[0] + arc.radius * d[0],
                        arc.centre[1] + arc.radius * d[1],
                    ];
                    best = best.min(dist(foot, q));
                }
            }
        }
    }
    best
}

/// The distance between two arcs.
pub(super) fn arc_arc(a: &ArcCore, b: &ArcCore) -> f64 {
    let mut best = point_arc(a.from, b)
        .min(point_arc(a.to, b))
        .min(point_arc(b.from, a))
        .min(point_arc(b.to, a));
    let c = sub(b.centre, a.centre);
    let d = c[0].hypot(c[1]);
    if d == 0.0 {
        // Concentric: where the spans overlap, an end of one lies in the other's span and
        // the ends already measured it.
        return best;
    }
    let u = [c[0] / d, c[1] / d];
    let (r1, r2) = (a.radius, b.radius);
    if d <= r1 + r2 && d >= (r1 - r2).abs() {
        let along = ((r1 - r2) * (r1 + r2) + d * d) / (2.0 * d);
        let h = (r1 * r1 - along * along).max(0.0).sqrt();
        for sign in [1.0, -1.0] {
            let p = [
                along * u[0] - sign * h * u[1],
                along * u[1] + sign * h * u[0],
            ];
            let q = [p[0] - c[0], p[1] - c[1]];
            if a.holds(p) && b.holds(q) {
                return 0.0;
            }
        }
    }
    for s1 in [1.0, -1.0] {
        for s2 in [1.0, -1.0] {
            let (d1, d2) = ([u[0] * s1, u[1] * s1], [u[0] * s2, u[1] * s2]);
            if a.holds(d1) && b.holds(d2) {
                let p = [a.centre[0] + r1 * d1[0], a.centre[1] + r1 * d1[1]];
                let q = [b.centre[0] + r2 * d2[0], b.centre[1] + r2 * d2[1]];
                best = best.min(dist(p, q));
            }
        }
    }
    best
}
