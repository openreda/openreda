//! The v0.2 closed formulas for a rectangular Track, kept as cross-checks on the solver.
//! All lengths in any one calculation use the
//! same unit. The result is in ohms.
//!
//! Each function's numerical check is its unit test here; its cross-check against the
//! solver is in `tests/reference.rs`. [`readout`] is the v0.2 readout that chose among
//! them per Layer, kept as a cross-check for migrated boards.

pub mod readout;

use std::f64::consts::{E, PI};

/// Hammerstad–Jensen surface microstrip with the finite-thickness effective width.
pub fn surface(width: f64, thickness: f64, height: f64, dk: f64) -> f64 {
    let u = width / height;
    let tau = thickness / height;
    let delta_air = if tau == 0.0 {
        0.0
    } else {
        tau / PI * (4.0 * E / tau * (6.517 * u).sqrt().tanh().powi(2)).ln_1p()
    };
    let x = u + delta_air * 0.5 * (1.0 + 1.0 / (dk - 1.0).sqrt().cosh());
    let fringe = 6.0 + (2.0 * PI - 6.0) * (-(30.666 / x).powf(0.7528)).exp();
    let air_impedance = 376.730313668 / (2.0 * PI) * (fringe / x + 1.0_f64.hypot(2.0 / x)).ln();
    let fourth = x.powi(4);
    let a = 1.0
        + ((fourth + (x / 52.0).powi(2)) / (fourth + 0.432)).ln() / 49.0
        + (x / 18.1).powi(3).ln_1p() / 18.7;
    let beta = 0.564 * ((dk - 0.9) / (dk + 3.0)).powf(0.053);
    let effective_dk = (dk + 1.0) / 2.0 + (dk - 1.0) / 2.0 * (1.0 + 10.0 / x).powf(-a * beta);
    air_impedance / effective_dk.sqrt()
}

/// Wheeler 1978 stripline with the same clear dielectric gap on both sides.
pub fn centred(width: f64, thickness: f64, gap: f64, dk: f64) -> f64 {
    let spacing = 2.0 * gap + thickness;
    let t = thickness / spacing;
    let added_width = if thickness == 0.0 {
        0.0
    } else {
        let m = 6.0 * (1.0 - t) / (3.0 - t);
        let q = (t / (2.0 - t)).powi(2) + (0.0796 * t / (width / spacing + 1.1 * t)).powf(m);
        thickness / PI * (1.0 - 0.5 * q.ln())
    };
    let x = 8.0 * (spacing - thickness) / (PI * (width + added_width));
    30.0 / dk.sqrt() * (0.5 * x * (x + (x * x + 6.27).sqrt())).ln_1p()
}

/// Offset stripline fit using both facing-surface gaps and their weighted permittivity.
pub fn offset(width: f64, thickness: f64, top: f64, bottom: f64, dk: f64) -> f64 {
    let near = top.min(bottom);
    let far = top.max(bottom);
    80.0 / dk.sqrt()
        * (1.9 * (2.0 * near + thickness) / (0.8 * width + thickness)).ln()
        * (1.0 - near / (4.0 * far))
}

/// Brooks embedded microstrip with finite dielectric cover to the board surface.
pub fn embedded(width: f64, thickness: f64, height: f64, cover: f64, dk: f64) -> f64 {
    let total = height + thickness + cover;
    let effective_dk = dk * -(-1.55 * total / height).exp_m1();
    60.0 / effective_dk.sqrt() * (5.98 * height / (0.8 * width + thickness)).ln()
}
