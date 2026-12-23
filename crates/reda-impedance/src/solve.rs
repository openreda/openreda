//! The forward solve: capacitance with and without the Dielectrics, and from them the
//! impedance and delay.
//!
//! Every structure is symmetric about x = 0. A single Track's charge is symmetric; a pair
//! is solved twice, odd and even. So only the right half is solved, its mirror image
//! carrying the same charge (even) or the opposite charge (odd): a pair's odd mode is one
//! Track beside a grounded wall.

use crate::kernel::{centre_density, influence, lu_solve, normal};
use crate::mesh::{self, Mesh, Panel, Role};
use crate::structure::{Invalid, Structure, Tracks};

/// The impedance of free space, Ω.
const ETA0: f64 = 376.730_313_668;
/// The speed of light, mm per ps.
const C_MM_PER_PS: f64 = 0.299_792_458;

/// What a forward solve reports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Solution {
    /// Ω. A single Track's Z0, or a pair's differential impedance, twice its odd-mode
    /// impedance.
    pub impedance: f64,
    /// Ω. A pair's common-mode impedance, half its even-mode impedance.
    pub common_mode: Option<f64>,
    /// ps per mm, of the mode `impedance` names: the odd mode for a pair.
    pub delay: f64,
    /// The effective Dk of that mode.
    pub effective_dk: f64,
    /// How many panels, and so unknowns, the solve used.
    pub unknowns: usize,
}

/// Solves `st` on the shipped mesh.
pub fn solve(st: &Structure) -> Result<Solution, Invalid> {
    solve_with(st, &Mesh::SHIPPED)
}

/// Solves `st` on a given mesh.
pub fn solve_with(st: &Structure, mesh: &Mesh) -> Result<Solution, Invalid> {
    st.check()?;
    let mesh::Panels { panels, copper } = mesh::half(st, mesh);
    let image = st.has_plane();
    let inf = Influence::new(&panels, image, true);
    let signal = |role: Role| matches!(role, Role::Signal(_));
    let drive = |role: Role| if signal(role) { 1.0 } else { 0.0 };
    let mode = |sign: f64| {
        let (potential, field) = inf.matrices(sign);
        // Without a Reference Layer the even mode's potential at infinity is free, and
        // the total charge is zero.
        let neutral = !image && sign > 0.0;
        capacitance(
            &panels,
            copper,
            (&potential, &field),
            &drive,
            &signal,
            neutral,
        )
    };
    let modes = match st.tracks {
        // The half carries half the Track's charge.
        Tracks::Single { .. } => {
            let (c, c0) = mode(1.0);
            vec![(2.0 * c, 2.0 * c0)]
        }
        Tracks::Pair { .. } => vec![mode(-1.0), mode(1.0)],
    };
    Ok(solution(st, &modes, panels.len()))
}

/// Impedance and delay from each mode's capacitance per length with and without the
/// Dielectrics, in units of ε0: one mode for a single Track, odd then even for a pair.
fn solution(st: &Structure, modes: &[(f64, f64)], unknowns: usize) -> Solution {
    let z = |(with, air): (f64, f64)| (ETA0 / (with * air).sqrt(), with / air);
    let (z0, effective_dk) = z(modes[0]);
    let (impedance, common_mode) = match st.tracks {
        Tracks::Single { .. } => (z0, None),
        Tracks::Pair { .. } => (2.0 * z0, Some(z(modes[1]).0 / 2.0)),
    };
    Solution {
        impedance,
        common_mode,
        delay: effective_dk.sqrt() / C_MM_PER_PS,
        effective_dk,
        unknowns,
    }
}

/// The potential and normal field at every panel's centre from unit charge on every panel:
/// directly, and from its mirror image across x = 0 when the half is solved.
struct Influence {
    direct: (Vec<f64>, Vec<f64>),
    mirror: Option<(Vec<f64>, Vec<f64>)>,
}

impl Influence {
    fn new(panels: &[Panel], image: bool, mirror: bool) -> Self {
        let n = panels.len();
        let fill = |of: &dyn Fn(&Panel) -> Panel| {
            let (mut potential, mut field) = (vec![0.0; n * n], vec![0.0; n * n]);
            for (i, at) in panels.iter().enumerate() {
                let (c, nrm) = (at.centre(), normal(at));
                for (j, from) in panels.iter().enumerate() {
                    let (v, e) = influence(&of(from), c, nrm, image);
                    potential[i * n + j] = v;
                    field[i * n + j] = e;
                }
            }
            (potential, field)
        };
        Self {
            direct: fill(&|p| *p),
            mirror: mirror.then(|| fill(&Panel::mirrored)),
        }
    }

    /// With the mirror image carrying `sign` times each panel's charge.
    fn matrices(&self, sign: f64) -> (Vec<f64>, Vec<f64>) {
        let (p, f) = &self.direct;
        match &self.mirror {
            None => (p.clone(), f.clone()),
            Some((pm, fm)) => {
                let add =
                    |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a + sign * b).collect();
                (add(p, pm), add(f, fm))
            }
        }
    }
}

/// The free charge per length on the panels `measured` picks, in units of ε0, with the
/// copper at the voltages `drive` gives: once with the Dielectrics and once in air.
/// `panels[..copper]` are the copper panels. With `neutral`, the potential at infinity is
/// an unknown and the total charge is zero.
fn capacitance(
    panels: &[Panel],
    copper: usize,
    (potential, field): (&[f64], &[f64]),
    drive: &dyn Fn(Role) -> f64,
    measured: &dyn Fn(Role) -> bool,
    neutral: bool,
) -> (f64, f64) {
    let n = panels.len();
    let extra = usize::from(neutral);

    // With the Dielectrics: copper at its voltage, and on each boundary the normal
    // displacement continuous across it.
    let m = n + extra;
    let mut a = vec![0.0; m * m];
    for (i, p) in panels.iter().enumerate() {
        let row = &mut a[i * m..i * m + n];
        if p.is_copper() {
            row.copy_from_slice(&potential[i * n..(i + 1) * n]);
            if neutral {
                a[i * m + n] = 1.0;
            }
        } else {
            for (x, e) in row.iter_mut().zip(&field[i * n..(i + 1) * n]) {
                *x = (p.ep - p.em) * e;
            }
            // The jump in field across the panel is its density at the matching point.
            row[i] += 0.5 * (p.ep + p.em) * centre_density(p.end);
        }
    }
    let rhs = |count: usize| -> Vec<f64> {
        let mut r: Vec<f64> = panels[..count]
            .iter()
            .map(|p| if p.is_copper() { drive(p.role) } else { 0.0 })
            .collect();
        if neutral {
            r.push(0.0);
        }
        r
    };
    if neutral {
        for (j, p) in panels.iter().enumerate() {
            a[n * m + j] = p.len();
        }
    }
    let mut q = vec![rhs(n)];
    lu_solve(&mut a, m, &mut q);
    let q = &q[0][..n];
    let with = panels
        .iter()
        .enumerate()
        .filter(|(_, p)| measured(p.role))
        .map(|(i, p)| {
            // Free charge from total charge: ε+ E+ − ε− E− across the panel.
            let mut free = 0.5 * (p.ep + p.em) * q[i];
            if p.ep != p.em {
                let e: f64 = field[i * n..(i + 1) * n]
                    .iter()
                    .zip(q)
                    .map(|(f, q)| f * q)
                    .sum();
                free += (p.ep - p.em) * e;
            }
            free * p.len()
        })
        .sum();

    // In air the boundaries carry no charge: only the copper rows remain.
    let m0 = copper + extra;
    let mut a0 = vec![0.0; m0 * m0];
    for i in 0..copper {
        a0[i * m0..i * m0 + copper].copy_from_slice(&potential[i * n..i * n + copper]);
        if neutral {
            a0[i * m0 + copper] = 1.0;
        }
    }
    if neutral {
        for (j, p) in panels[..copper].iter().enumerate() {
            a0[copper * m0 + j] = p.len();
        }
    }
    let mut q0 = vec![rhs(copper)];
    lu_solve(&mut a0, m0, &mut q0);
    let air = panels[..copper]
        .iter()
        .zip(&q0[0])
        .filter(|(p, _)| measured(p.role))
        .map(|(p, q)| q * p.len())
        .sum();
    (with, air)
}
