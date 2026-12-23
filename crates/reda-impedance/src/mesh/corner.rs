//! How the charge density goes at a copper corner or a strip's free edge: as s^α, with s
//! the distance from the corner. The panel at each such corner carries that density in
//! place of a pulse.

use std::f64::consts::PI;

/// The charge density at the free edge of a zero-thickness strip goes as s^(−1/2), whatever
/// the Dielectrics on its two sides.
pub(crate) const STRIP_EDGE: f64 = -0.5;

/// The exponent at a copper corner of interior angle `angle` standing in one Dielectric.
///
/// The potential outside a conducting wedge of angle φ goes as r^ν with ν = π / (2π − φ),
/// so the density goes as r^(ν − 1): r^(−1/3) at a right angle.
pub(crate) fn in_one_dielectric(angle: f64) -> f64 {
    PI / (2.0 * PI - angle) - 1.0
}

/// The exponent at a copper corner of interior angle `angle` whose base face lies on a
/// Dielectric of Dk `below` and whose side rises through Dk `beside`.
///
/// With the copper filling 0 < θ < φ, `beside` filling φ < θ < π and `below` filling
/// π < θ < 2π, the potential vanishing on the copper and the normal displacement
/// continuous at θ = π give `beside · cot(ν(π − φ)) + below · cot(νπ) = 0`. Its left side
/// falls from +∞ to −∞ as ν runs over (0, 1), so it has one root there. At a right angle
/// it is `cot²(νπ/2) = below / (2 beside + below)`; in one Dielectric, ν = π / (2π − φ).
pub(crate) fn on_a_boundary(angle: f64, beside: f64, below: f64) -> f64 {
    let f = |nu: f64| beside / (nu * (PI - angle)).tan() + below / (nu * PI).tan();
    let (mut lo, mut hi) = (1e-9, 1.0 - 1e-12);
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if f(mid) > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
        if hi - lo < 1e-15 {
            break;
        }
    }
    0.5 * (lo + hi) - 1.0
}
