//! The free-space Green's function integrated over a panel, and a dense LU solve.
//!
//! Charge is in units where ε0 = 1, so a line charge q gives the potential
//! −q ln(r) / 2π.

use std::f64::consts::PI;

use crate::mesh::{End, P, Panel};

/// Beyond this many panel lengths from its centre, a uniform panel is integrated by
/// two-point Gauss–Legendre rather than in closed form. Most of the matrix is that far, and
/// the rule costs one logarithm in place of six transcendental functions.
const FAR: f64 = 5.0;

/// ∫ ln|p − s| ds over the panel, and its gradient at `p`.
fn integral(panel: &Panel, p: P) -> (f64, f64, f64) {
    let (dx, dy) = (panel.b.x - panel.a.x, panel.b.y - panel.a.y);
    let (cx, cy) = (p.x - panel.centre().x, p.y - panel.centre().y);
    if cx * cx + cy * cy > FAR * FAR * (dx * dx + dy * dy) {
        far_integral(panel, p)
    } else {
        closed_integral(panel, p)
    }
}

/// [`integral`] by two-point Gauss–Legendre. Its error is about L (L / r)^4 / 720, under
/// 3e-6 L beyond [`FAR`].
fn far_integral(panel: &Panel, p: P) -> (f64, f64, f64) {
    let (dx, dy) = (panel.b.x - panel.a.x, panel.b.y - panel.a.y);
    let (cx, cy) = (p.x - panel.centre().x, p.y - panel.centre().y);
    let h = 0.5 / 3f64.sqrt();
    let (r1x, r1y) = (cx + h * dx, cy + h * dy);
    let (r2x, r2y) = (cx - h * dx, cy - h * dy);
    let (q1, q2) = (r1x * r1x + r1y * r1y, r2x * r2x + r2y * r2y);
    let len = panel.len();
    (
        0.25 * len * (q1 * q2).ln(),
        0.5 * len * (r1x / q1 + r2x / q2),
        0.5 * len * (r1y / q1 + r2y / q2),
    )
}

/// [`integral`] in closed form. On the panel's own line the normal gradient is its
/// principal value, zero.
fn closed_integral(panel: &Panel, p: P) -> (f64, f64, f64) {
    let (dx, dy) = (panel.b.x - panel.a.x, panel.b.y - panel.a.y);
    let len = dx.hypot(dy);
    let (tx, ty) = (dx / len, dy / len);
    let (nx, ny) = (-ty, tx);
    let (rx, ry) = (p.x - panel.a.x, p.y - panel.a.y);
    let u1 = rx * tx + ry * ty;
    let u2 = u1 - len;
    let y = rx * nx + ry * ny;
    let on_line = y.abs() < 1e-12 * len.max(1.0);
    let antiderivative = |u: f64| {
        let r2 = u * u + y * y;
        let ln_r = if r2 > 0.0 { 0.5 * r2.ln() } else { 0.0 };
        u * ln_r - u + if on_line { 0.0 } else { y * (u / y).atan() }
    };
    let ln1 = 0.5 * (u1 * u1 + y * y).max(1e-300).ln();
    let ln2 = 0.5 * (u2 * u2 + y * y).max(1e-300).ln();
    let along = ln1 - ln2;
    let across = if on_line {
        0.0
    } else {
        (u1 / y).atan() - (u2 / y).atan()
    };
    (
        antiderivative(u1) - antiderivative(u2),
        along * tx + across * nx,
        along * ty + across * ny,
    )
}

/// Gauss–Legendre nodes and weights on [−1, 1], eight points.
const GAUSS: [(f64, f64); 8] = [
    (-0.960_289_856_497_536_3, 0.101_228_536_290_376_26),
    (-0.796_666_477_413_626_7, 0.222_381_034_453_374_47),
    (-0.525_532_409_916_329, 0.313_706_645_877_887_3),
    (-0.183_434_642_495_649_8, 0.362_683_783_378_362),
    (0.183_434_642_495_649_8, 0.362_683_783_378_362),
    (0.525_532_409_916_329, 0.313_706_645_877_887_3),
    (0.796_666_477_413_626_7, 0.222_381_034_453_374_47),
    (0.960_289_856_497_536_3, 0.101_228_536_290_376_26),
];

/// ∫ f over [a, b] by eight-point Gauss–Legendre on `pieces` equal parts.
fn gauss(f: &mut dyn FnMut(f64, f64), a: f64, b: f64, pieces: usize) {
    let h = (b - a) / pieces as f64;
    for k in 0..pieces {
        let left = a + h * k as f64;
        for (node, weight) in GAUSS {
            f(left + 0.5 * h * (node + 1.0), 0.5 * h * weight);
        }
    }
}

/// ∫ f over [a, b], on parts halving towards `a`, for an integrand that is steep or
/// logarithmically singular there.
fn gauss_towards(f: &mut dyn FnMut(f64, f64), a: f64, b: f64) {
    let mut far = b;
    for _ in 0..30 {
        let near = a + 0.5 * (far - a);
        gauss(f, near.min(far), near.max(far), 1);
        far = near;
    }
    gauss(f, a.min(far), a.max(far), 1);
}

/// ∫₀¹ ln|c − u^p| du.
fn log_integral(c: f64, p: f64) -> f64 {
    let mut sum = 0.0;
    if !(-4.0..=5.0).contains(&c) {
        // Far along the line the integrand is smooth.
        gauss(
            &mut |u, w| sum += w * (c - u.powf(p)).abs().ln(),
            0.0,
            1.0,
            1,
        );
    } else if c <= 0.0 {
        let mut f = |u: f64, w: f64| sum += w * (u.powf(p) - c).ln();
        gauss(&mut f, 0.5, 1.0, 2);
        gauss_towards(&mut f, 0.0, 0.5);
    } else if c < 1.0 {
        // ln|c − u^p| = ln|u0 − u| + ln((c − u^p) / (u0 − u)): the first in closed form,
        // the second smooth and positive.
        let u0 = c.powf(1.0 / p);
        let xlnx = |x: f64| if x > 0.0 { x * x.ln() } else { 0.0 };
        sum = xlnx(u0) + xlnx(1.0 - u0) - 1.0;
        let mut f = |u: f64, w: f64| {
            let ratio = if (u - u0).abs() < 1e-9 * u0 {
                p * u0.powf(p - 1.0)
            } else {
                (c - u.powf(p)) / (u0 - u)
            };
            sum += w * ratio.ln();
        };
        gauss(&mut f, 0.5 * u0, u0, 2);
        gauss_towards(&mut f, 0.0, 0.5 * u0);
        // Beyond u0 the remainder is steep near u0 when u0 is small (ln(u0 + u) for p = 2).
        gauss_towards(&mut f, u0, 1.0);
    } else {
        let mut f = |u: f64, w: f64| sum += w * (c - u.powf(p)).ln();
        gauss(&mut f, 0.0, 0.5, 2);
        gauss_towards(&mut f, 1.0, 0.5);
    }
    sum
}

/// The same as [`integral`] for a panel whose charge density goes as s^α, with `s` the
/// distance from its singular [`End`], scaled to mean 1 over the panel:
/// (1 + α) (s / L)^α.
///
/// With s = L u^p, p = 1 / (1 + α), the density times ds is L du, so the integral is
/// L ∫₀¹ ln|q − x(u)| du. On the panel's own line it is done with the logarithm taken out;
/// there the normal gradient is zero, and the gradient along the line, which no panel on
/// that line can use, is left at zero.
fn singular_integral(panel: &Panel, end: End, q: P) -> (f64, f64, f64) {
    let (corner, other) = if end.at_a {
        (panel.a, panel.b)
    } else {
        (panel.b, panel.a)
    };
    let (dx, dy) = (other.x - corner.x, other.y - corner.y);
    let len = dx.hypot(dy);
    let (tx, ty) = (dx / len, dy / len);
    let (rx, ry) = (q.x - corner.x, q.y - corner.y);
    let s = rx * tx + ry * ty;
    let y = rx * -ty + ry * tx;
    let p = 1.0 / (1.0 + end.exponent);
    if y.abs() < 1e-12 * len.max(1.0) {
        return (len * (len.ln() + log_integral(s / len, p)), 0.0, 0.0);
    }
    let (mut v, mut gx, mut gy) = (0.0, 0.0, 0.0);
    let mut f = |u: f64, w: f64| {
        let along = len * u.powf(p);
        let (qx, qy) = (rx - along * tx, ry - along * ty);
        let r2 = qx * qx + qy * qy;
        v += w * len * 0.5 * r2.ln();
        gx += w * len * qx / r2;
        gy += w * len * qy / r2;
    };
    let near = rx.hypot(ry).min((q.x - other.x).hypot(q.y - other.y)) < 4.0 * len;
    if near {
        gauss(&mut f, 0.5, 1.0, 8);
        gauss_towards(&mut f, 0.0, 0.5);
    } else {
        gauss(&mut f, 0.0, 1.0, 1);
    }
    (v, gx, gy)
}

/// The density of a singular panel at its centre, as a multiple of its mean.
pub(crate) fn centre_density(end: Option<End>) -> f64 {
    end.map_or(1.0, |end| (1.0 + end.exponent) * 0.5f64.powf(end.exponent))
}

fn mirrored(panel: &Panel) -> Panel {
    let mut m = *panel;
    m.a.y = -m.a.y;
    m.b.y = -m.b.y;
    m
}

fn any_integral(panel: &Panel, p: P) -> (f64, f64, f64) {
    match panel.end {
        None => integral(panel, p),
        Some(end) => singular_integral(panel, end, p),
    }
}

/// The potential, and the field along `normal`, at `p` from unit mean charge density on
/// `panel`, and with `image` the opposite charge on its image below y = 0.
pub(crate) fn influence(panel: &Panel, p: P, normal: (f64, f64), image: bool) -> (f64, f64) {
    let (mut v, mut gx, mut gy) = any_integral(panel, p);
    if image {
        let (vi, gxi, gyi) = any_integral(&mirrored(panel), p);
        (v, gx, gy) = (v - vi, gx - gxi, gy - gyi);
    }
    let potential = -v / (2.0 * PI);
    let field = (gx * normal.0 + gy * normal.1) / (2.0 * PI);
    (potential, field)
}

/// The unit left normal of a panel.
pub(crate) fn normal(panel: &Panel) -> (f64, f64) {
    let len = panel.len();
    (
        -(panel.b.y - panel.a.y) / len,
        (panel.b.x - panel.a.x) / len,
    )
}

/// Solves `a · x = rhs` in place for each right-hand side, by LU with partial pivoting.
/// `a` is `n × n`, row-major.
pub(crate) fn lu_solve(a: &mut [f64], n: usize, rhs: &mut [Vec<f64>]) {
    for k in 0..n {
        let mut pivot = k;
        for i in k + 1..n {
            if a[i * n + k].abs() > a[pivot * n + k].abs() {
                pivot = i;
            }
        }
        if pivot != k {
            for j in 0..n {
                a.swap(k * n + j, pivot * n + j);
            }
            for r in rhs.iter_mut() {
                r.swap(k, pivot);
            }
        }
        let d = a[k * n + k];
        let (top, rest) = a.split_at_mut((k + 1) * n);
        let row_k = &top[k * n + k + 1..k * n + n];
        for (offset, row) in rest.chunks_exact_mut(n).enumerate() {
            let i = k + 1 + offset;
            let f = row[k] / d;
            if f == 0.0 {
                continue;
            }
            row[k] = f;
            for (x, y) in row[k + 1..].iter_mut().zip(row_k) {
                *x -= f * y;
            }
            for r in rhs.iter_mut() {
                r[i] -= f * r[k];
            }
        }
    }
    for r in rhs.iter_mut() {
        for i in (0..n).rev() {
            let row = &a[i * n..(i + 1) * n];
            let s: f64 = r[i]
                - row[i + 1..]
                    .iter()
                    .zip(&r[i + 1..])
                    .map(|(a, x)| a * x)
                    .sum::<f64>();
            r[i] = s / row[i];
        }
    }
}
