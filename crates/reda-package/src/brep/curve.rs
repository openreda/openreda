//! Straight lines and circles in space, in nm: the edges of a solid, and the curves two
//! analytic surfaces meet in. Every question is answered in closed form.

use std::f64::consts::TAU;

use crate::rigid::{cross, dot};

pub(crate) type V = [f64; 3];

/// Directions whose cross product is shorter than this are parallel; CAD programs write
/// theirs to about 1e-16.
pub(crate) const PARALLEL: f64 = 1e-9;

pub(crate) fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(crate) fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn times(a: V, s: f64) -> V {
    a.map(|v| v * s)
}

pub(crate) fn length(a: V) -> f64 {
    dot(a, a).sqrt()
}

pub(crate) fn distance(a: V, b: V) -> f64 {
    length(sub(a, b))
}

/// `a` made one long; `None` when it has no direction.
pub(crate) fn unit(a: V) -> Option<V> {
    let long = length(a);
    (long > 0.0 && long.is_finite()).then(|| times(a, 1.0 / long))
}

/// Any unit vector square to the unit vector `a`.
pub(crate) fn square_to(a: V) -> V {
    let other = match a[0].abs() < 0.9 {
        true => [1.0, 0.0, 0.0],
        false => [0.0, 1.0, 0.0],
    };
    unit(cross(a, other)).expect("the other axis isn't parallel")
}

/// The carrier of a curve. Its parameter is a length in nm along a line, and an angle in
/// radians round a circle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Path {
    Line { at: V, along: V },
    Circle { centre: V, x: V, y: V, radius: f64 },
}

/// A piece of a line or circle, `from` below `to`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Curve {
    pub path: Path,
    pub from: f64,
    pub to: f64,
}

impl Curve {
    /// `half` nm of a line either side of `at`.
    pub fn line(at: V, along: V, half: f64) -> Curve {
        Curve {
            path: Path::Line { at, along },
            from: -half,
            to: half,
        }
    }

    /// The whole circle about `centre` in the plane square to the unit vector `axis`.
    pub fn circle(centre: V, axis: V, radius: f64) -> Curve {
        let x = square_to(axis);
        Curve {
            path: Path::Circle {
                centre,
                x,
                y: cross(axis, x),
                radius,
            },
            from: 0.0,
            to: TAU,
        }
    }

    pub fn point(&self, s: f64) -> V {
        match self.path {
            Path::Line { at, along } => add(at, times(along, s)),
            Path::Circle {
                centre,
                x,
                y,
                radius,
            } => {
                let (sin, cos) = s.sin_cos();
                add(centre, add(times(x, radius * cos), times(y, radius * sin)))
            }
        }
    }

    /// The unit direction of a rising parameter.
    pub fn tangent(&self, s: f64) -> V {
        match self.path {
            Path::Line { along, .. } => along,
            Path::Circle { x, y, .. } => {
                let (sin, cos) = s.sin_cos();
                add(times(x, -sin), times(y, cos))
            }
        }
    }

    pub fn middle(&self) -> f64 {
        (self.from + self.to) / 2.0
    }

    /// Its length in nm.
    pub fn long(&self) -> f64 {
        (self.to - self.from) * self.radius().unwrap_or(1.0)
    }

    pub fn radius(&self) -> Option<f64> {
        match self.path {
            Path::Line { .. } => None,
            Path::Circle { radius, .. } => Some(radius),
        }
    }

    /// The parameter `s` stands for within the piece, or the nearer of its ends.
    fn clamp(&self, s: f64) -> f64 {
        if let Path::Circle { .. } = self.path {
            let turned = self.from + (s - self.from).rem_euclid(TAU);
            if turned <= self.to {
                return turned;
            }
            // Past the end: how far, against how far short of the start.
            return match turned - self.to < self.from + TAU - turned {
                true => self.to,
                false => self.from,
            };
        }
        s.clamp(self.from, self.to)
    }

    /// The parameter of its point nearest `p`, and how far that is.
    pub fn nearest(&self, p: V) -> (f64, f64) {
        let s = match self.path {
            Path::Line { at, along } => dot(sub(p, at), along),
            Path::Circle { centre, x, y, .. } => {
                let d = sub(p, centre);
                dot(d, y).atan2(dot(d, x))
            }
        };
        let s = self.clamp(s);
        (s, distance(self.point(s), p))
    }

    /// How far it reaches along `n`.
    pub fn reach(&self, n: V) -> f64 {
        let ends = dot(self.point(self.from), n).max(dot(self.point(self.to), n));
        let Path::Circle { x, y, .. } = self.path else {
            return ends;
        };
        let furthest = dot(y, n).atan2(dot(x, n));
        ends.max(dot(self.point(self.clamp(furthest)), n))
    }

    /// The box around it.
    pub fn span(&self) -> [V; 2] {
        span(|n| self.reach(n))
    }
}

/// The box around something that reaches `reach(n)` along each `n`.
pub(crate) fn span(reach: impl Fn(V) -> f64) -> [V; 2] {
    let axis = |i: usize, s: f64| {
        let mut n = [0.0; 3];
        n[i] = s;
        n
    };
    [
        std::array::from_fn(|i| -reach(axis(i, -1.0))),
        std::array::from_fn(|i| reach(axis(i, 1.0))),
    ]
}

/// Whether two boxes come within `gap` of each other.
pub(crate) fn boxes_meet(a: &[V; 2], b: &[V; 2], gap: f64) -> bool {
    (0..3).all(|i| a[0][i] <= b[1][i] + gap && b[0][i] <= a[1][i] + gap)
}

/// Where on `a` it meets `b`: every crossing, every touch and every end of one on the
/// other, to within `tolerance`. Pieces of one carrier that overlap give their ends and
/// a point between them.
pub(crate) fn meet(a: &Curve, b: &Curve, tolerance: f64) -> Vec<f64> {
    let mut out = Vec::new();
    let mut on_both = |s: f64| {
        let s = a.clamp(s);
        if b.nearest(a.point(s)).1 <= tolerance {
            out.push(s);
        }
    };
    for s in [a.from, a.to, a.middle()] {
        on_both(s);
    }
    for t in [b.from, b.to, b.middle()] {
        on_both(a.nearest(b.point(t)).0);
    }
    for s in crossings(&a.path, &b.path, tolerance) {
        on_both(s);
    }
    out
}

/// The parameters on `a` where the two carriers cross or touch. None when they are the
/// same or lie apart.
fn crossings(a: &Path, b: &Path, tolerance: f64) -> Vec<f64> {
    match (*a, *b) {
        (Path::Line { at, along }, Path::Line { at: o, along: d }) => {
            // The point of `a` nearest the other line.
            let across = cross(along, d);
            let square = dot(across, across);
            if square < PARALLEL * PARALLEL {
                return Vec::new();
            }
            vec![dot(cross(sub(o, at), d), across) / square]
        }
        (
            Path::Line { at, along },
            Path::Circle {
                centre,
                x,
                y,
                radius,
            },
        ) => {
            let n = cross(x, y);
            let rising = dot(along, n);
            if rising.abs() > PARALLEL {
                return vec![dot(sub(centre, at), n) / rising];
            }
            let foot = dot(sub(centre, at), along);
            let off = distance(add(at, times(along, foot)), centre);
            chord(off, radius, tolerance)
                .into_iter()
                .map(|half| foot + half)
                .collect()
        }
        (
            Path::Circle {
                centre,
                x,
                y,
                radius,
            },
            Path::Line { at, along },
        ) => {
            let n = cross(x, y);
            let rising = dot(along, n);
            let points = if rising.abs() > PARALLEL {
                vec![dot(sub(centre, at), n) / rising]
            } else {
                crossings(b, a, tolerance)
            };
            (points.into_iter())
                .filter(|_| radius > 0.0)
                .map(|t| {
                    let d = sub(add(at, times(along, t)), centre);
                    dot(d, y).atan2(dot(d, x))
                })
                .collect()
        }
        (
            Path::Circle {
                centre,
                x,
                y,
                radius,
            },
            Path::Circle {
                centre: c,
                x: x2,
                y: y2,
                radius: r2,
            },
        ) => {
            let (n, m) = (cross(x, y), cross(x2, y2));
            let apart = sub(c, centre);
            let (toward, level) = if length(cross(n, m)) > PARALLEL {
                // On `a`, the points in the other's plane: a chord square to `m`.
                let slope = [dot(x, m), dot(y, m)];
                let steep = slope[0].hypot(slope[1]);
                (slope[1].atan2(slope[0]), dot(apart, m) / steep)
            } else {
                let d = length(apart);
                if d <= tolerance {
                    return Vec::new();
                }
                // The chord two circles in one plane share.
                let level = (d * d + radius * radius - r2 * r2) / (2.0 * d);
                let level = match (d - (radius + r2)).abs() <= tolerance
                    || (d - (radius - r2).abs()).abs() <= tolerance
                {
                    true => radius.copysign(level),
                    false => level,
                };
                (dot(apart, y).atan2(dot(apart, x)), level)
            };
            if level.abs() > radius + tolerance {
                return Vec::new();
            }
            let half = (level / radius).clamp(-1.0, 1.0).acos();
            vec![toward - half, toward + half]
        }
    }
}

/// Half the chord a line `off` from the centre cuts from a circle, both ways: zero when
/// it only touches, nothing when it misses.
pub(crate) fn chord(off: f64, radius: f64, tolerance: f64) -> Vec<f64> {
    if (off - radius).abs() <= tolerance {
        vec![0.0]
    } else if off < radius {
        let half = ((radius - off) * (radius + off)).sqrt();
        vec![-half, half]
    } else {
        Vec::new()
    }
}
