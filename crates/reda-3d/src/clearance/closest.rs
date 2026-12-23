//! The nearest points of two triangles in space.
//!
//! Two triangles that do not meet are nearest at a vertex of one over the other, or at a
//! point on an edge of each; two that meet are 0 apart where an edge of one passes
//! through the other. The point and segment routines follow Ericson, *Real-Time Collision
//! Detection*, 5.1.5 and 5.1.9.

use crate::vec3::{cross, dot, sub};

pub(crate) type P = [f64; 3];

/// A triangle, in board coordinates (mm).
pub(crate) type Triangle = [P; 3];

fn add(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: P, k: f64) -> P {
    a.map(|v| v * k)
}

pub(crate) fn squared(a: P, b: P) -> f64 {
    let d = sub(a, b);
    dot(d, d)
}

/// The nearest points of `a` and `b`, on `a` then on `b`, and the square of how far apart
/// they are.
pub(crate) fn triangles(a: &Triangle, b: &Triangle) -> (f64, P, P) {
    let edges = |t: &Triangle| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])];
    for (p, q) in edges(a) {
        if let Some(x) = segment_through(p, q, b) {
            return (0.0, x, x);
        }
    }
    for (p, q) in edges(b) {
        if let Some(x) = segment_through(p, q, a) {
            return (0.0, x, x);
        }
    }
    let mut best = (f64::INFINITY, a[0], b[0]);
    let mut keep = |d: f64, p: P, q: P| {
        if d < best.0 {
            best = (d, p, q);
        }
    };
    for (p1, q1) in edges(a) {
        for (p2, q2) in edges(b) {
            let (x, y) = segments(p1, q1, p2, q2);
            keep(squared(x, y), x, y);
        }
    }
    for &p in a {
        let q = point_triangle(p, b);
        keep(squared(p, q), p, q);
    }
    for &q in b {
        let p = point_triangle(q, a);
        keep(squared(p, q), p, q);
    }
    best
}

/// Where segment `p q` passes through triangle `t`, either side; `None` when it misses or
/// lies in the triangle's plane (whose crossings the edge pairs find).
fn segment_through(p: P, q: P, t: &Triangle) -> Option<P> {
    let d = sub(q, p);
    let (e1, e2) = (sub(t[1], t[0]), sub(t[2], t[0]));
    let h = cross(d, e2);
    let det = dot(e1, h);
    // Relative to the sizes involved, so a millimetre and a micrometre scale alike.
    let size = dot(d, d).sqrt() * dot(e1, e1).sqrt() * dot(e2, e2).sqrt();
    if det.abs() <= 1e-12 * size || size == 0.0 {
        return None;
    }
    let s = sub(p, t[0]);
    let u = dot(s, h) / det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let k = cross(s, e1);
    let v = dot(d, k) / det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let along = dot(e2, k) / det;
    (0.0..=1.0)
        .contains(&along)
        .then(|| add(p, scale(d, along)))
}

/// The nearest points of segments `p1 q1` and `p2 q2`.
fn segments(p1: P, q1: P, p2: P, q2: P) -> (P, P) {
    let (d1, d2, r) = (sub(q1, p1), sub(q2, p2), sub(p1, p2));
    let (a, e, f) = (dot(d1, d1), dot(d2, d2), dot(d2, r));
    const EPS: f64 = 1e-18;
    let (s, t) = if a <= EPS && e <= EPS {
        (0.0, 0.0)
    } else if a <= EPS {
        (0.0, (f / e).clamp(0.0, 1.0))
    } else {
        let c = dot(d1, r);
        if e <= EPS {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = dot(d1, d2);
            let denom = a * e - b * b;
            // Parallel segments: any point of the first will do to start.
            let s = if denom > EPS * a * e {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let t = (b * s + f) / e;
            if t < 0.0 {
                ((-c / a).clamp(0.0, 1.0), 0.0)
            } else if t > 1.0 {
                (((b - c) / a).clamp(0.0, 1.0), 1.0)
            } else {
                (s, t)
            }
        }
    };
    (add(p1, scale(d1, s)), add(p2, scale(d2, t)))
}

/// The point of triangle `t` nearest `p`.
fn point_triangle(p: P, t: &Triangle) -> P {
    let [a, b, c] = *t;
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return add(a, scale(ab, d1 / (d1 - d3)));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return add(a, scale(ac, d2 / (d2 - d6)));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return add(b, scale(sub(c, b), w));
    }
    let sum = va + vb + vc;
    if sum <= 0.0 || !sum.is_finite() {
        // A triangle with no area: its edges hold its nearest point.
        let on = |(x, y): (P, P)| segments(p, p, x, y).1;
        return [on((a, b)), on((b, c)), on((c, a))]
            .into_iter()
            .min_by(|x, y| squared(p, *x).total_cmp(&squared(p, *y)))
            .expect("three edges");
    }
    let (v, w) = (vb / sum, vc / sum);
    add(a, add(scale(ab, v), scale(ac, w)))
}
