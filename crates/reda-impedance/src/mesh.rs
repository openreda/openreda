//! Splitting the cross-section into panels.
//!
//! Every structure is symmetric about x = 0, so only its right half is meshed and solved,
//! with a mirror image across x = 0 standing for the left half. The section is built with
//! the bottom of `below` at y = 0 and turned upside down when only `above` has a Reference
//! Layer, so the Reference Layer the image stands for is always at y = 0.

mod corner;
mod outline;

use crate::structure::Structure;

/// How finely the cross-section is split into panels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mesh {
    /// A panel at a copper corner, as a fraction of the smallest feature: copper
    /// thickness, Track width, the gap of a pair, the side gap of coplanar copper, a
    /// Dielectric height, or the mask over copper.
    pub corner: f64,
    /// How much each panel may grow over its neighbour, away from a corner.
    pub growth: f64,
    /// A panel on a copper face is at most this fraction of the Track width.
    pub face: f64,
    /// Under solder mask, a panel on a copper face is also at most this multiple of the
    /// mask's thickness over copper.
    pub under_mask: f64,
    /// Far from the Track a panel is at most this fraction of the stack height.
    pub far: f64,
    /// How far Dielectric boundaries and an upper Reference Layer run beyond the copper
    /// on each side, in stack heights.
    pub extent: f64,
}

impl Mesh {
    /// The mesh the program solves with.
    pub const SHIPPED: Self = Self {
        corner: 1.0 / 32.0,
        growth: 1.5,
        face: 0.25,
        under_mask: 2.0,
        far: 0.5,
        extent: 8.0,
    };

    /// The same mesh with every panel limit halved, as if each panel were split in two.
    /// The boundaries are cut at the same place.
    pub fn finer(self) -> Self {
        Self {
            corner: self.corner / 2.0,
            growth: self.growth.sqrt(),
            face: self.face / 2.0,
            under_mask: self.under_mask / 2.0,
            far: self.far / 2.0,
            extent: self.extent,
        }
    }
}

impl Default for Mesh {
    fn default() -> Self {
        Self::SHIPPED
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct P {
    pub x: f64,
    pub y: f64,
}

/// What a panel is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Copper of the Track, or of the pair's Track with this index, left to right.
    Signal(usize),
    /// Reference copper that is meshed rather than imaged: an upper Reference Layer, or
    /// coplanar copper.
    Ground,
    /// A boundary between two Dielectrics.
    Boundary,
}

/// The end of a panel at a copper corner or a strip's free edge, where the charge
/// density goes as the distance `s` from that end to the power `exponent`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct End {
    pub at_a: bool,
    pub exponent: f64,
}

/// A straight piece of boundary carrying one unknown charge density: uniform, or
/// singular towards an [`End`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Panel {
    pub a: P,
    pub b: P,
    pub role: Role,
    /// Dk on the side the left normal of `a → b` points to.
    pub ep: f64,
    /// Dk on the other side.
    pub em: f64,
    pub end: Option<End>,
}

impl Panel {
    pub fn len(&self) -> f64 {
        (self.b.x - self.a.x).hypot(self.b.y - self.a.y)
    }

    pub fn centre(&self) -> P {
        P {
            x: 0.5 * (self.a.x + self.b.x),
            y: 0.5 * (self.a.y + self.b.y),
        }
    }

    pub fn is_copper(&self) -> bool {
        self.role != Role::Boundary
    }

    /// The panel mirrored across x = 0, with its ends swapped so its Dk stay on the same
    /// sides.
    pub fn mirrored(&self) -> Panel {
        Panel {
            a: P {
                x: -self.b.x,
                y: self.b.y,
            },
            b: P {
                x: -self.a.x,
                y: self.a.y,
            },
            end: self.end.map(|e| End {
                at_a: !e.at_a,
                exponent: e.exponent,
            }),
            ..*self
        }
    }
}

/// The panels of a structure, copper first, and how many of them are copper.
pub(crate) struct Panels {
    pub panels: Vec<Panel>,
    pub copper: usize,
}

/// Splits `a → b` into panels starting at `da` and `db` at the two ends, each panel at most
/// `growth` times its neighbour and at most `cap(x)` long.
fn graded(a: P, b: P, da: f64, db: f64, growth: f64, cap: &dyn Fn(f64) -> f64) -> Vec<(P, P)> {
    let len = (b.x - a.x).hypot(b.y - a.y);
    if len <= 0.0 {
        return Vec::new();
    }
    let x_at = |s: f64| a.x + (b.x - a.x) * s / len;
    // The longest panel from `from`, in direction `dir`, no longer than `limit` and no
    // longer than `cap` at either of its ends, so panels shrink towards the Track by the
    // same factor they grow away from it.
    let fit = |from: f64, dir: f64, limit: f64| {
        let start = limit.min(cap(x_at(from)));
        let ok = |l: f64| l <= cap(x_at(from + dir * l));
        if ok(start) {
            return start;
        }
        let (mut lo, mut hi) = (0.0, start);
        for _ in 0..40 {
            let mid = 0.5 * (lo + hi);
            if ok(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    };
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let (mut next_l, mut next_r, mut sl, mut sr) = (da, db, 0.0, 0.0);
    while sl + sr < len {
        let l = fit(sl, 1.0, next_l);
        let r = fit(len - sr, -1.0, next_r);
        if l <= r {
            left.push(l);
            sl += l;
            next_l = l * growth;
        } else {
            right.push(r);
            sr += r;
            next_r = r * growth;
        }
    }
    right.reverse();
    left.extend(right);
    let k = len / (sl + sr);
    let at = |s: f64| P {
        x: a.x + (b.x - a.x) * s / len,
        y: a.y + (b.y - a.y) * s / len,
    };
    let mut s = 0.0;
    let mut pieces: Vec<(P, P)> = left
        .into_iter()
        .map(|d| {
            let s2 = s + d * k;
            let piece = (at(s), at(s2));
            s = s2;
            piece
        })
        .collect();
    // The last panel ends exactly at `b`, which rounding in the sum can miss.
    if let Some(last) = pieces.last_mut() {
        last.1 = b;
    }
    pieces
}

/// A straight run of boundary before it is split into panels.
#[derive(Clone, Copy, Debug)]
struct Run {
    a: P,
    b: P,
    /// The first panel's length at each end; ∞ to take the cap.
    size: (f64, f64),
    /// The charge density's exponent at an end that is a copper corner or strip edge.
    corner: (Option<f64>, Option<f64>),
    role: Role,
    ep: f64,
    em: f64,
    /// The cap on a panel next to the Track; it grows away from the Track.
    near: f64,
}

impl Run {
    /// The part of the run with x ≥ 0. A cut end takes the cap and is no corner.
    fn right_half(mut self) -> Option<Run> {
        if self.a.x.max(self.b.x) <= 0.0 {
            return None;
        }
        if self.a.x.min(self.b.x) >= 0.0 {
            return Some(self);
        }
        let t = -self.a.x / (self.b.x - self.a.x);
        let cut = P {
            x: 0.0,
            y: self.a.y + t * (self.b.y - self.a.y),
        };
        if self.a.x < 0.0 {
            self.a = cut;
            self.size.0 = f64::INFINITY;
            self.corner.0 = None;
        } else {
            self.b = cut;
            self.size.1 = f64::INFINITY;
            self.corner.1 = None;
        }
        Some(self)
    }
}

/// The section's runs, copper first, how many are copper, and how they are capped.
struct Layout {
    copper: Vec<Run>,
    boundary: Vec<Run>,
    /// Distance from the Track region: (x0, x1).
    track: (f64, f64),
    growth: f64,
    far: f64,
    /// The height the section is turned over about, when it is.
    turn: Option<f64>,
}

fn layout(st: &Structure, mesh: &Mesh) -> Layout {
    let inf = f64::INFINITY;
    let h = st.base();
    let t = st.height();
    let width = st.tracks.width();
    let pieces = outline::pieces(st);
    let signals: Vec<_> = pieces
        .iter()
        .filter(|p| matches!(p.role, Role::Signal(_)))
        .collect();
    let track = (signals[0].left, signals[signals.len() - 1].right);

    let mut scale = width;
    if t > 0.0 {
        scale = scale.min(t);
    }
    for pair in pieces.windows(2) {
        scale = scale.min(pair[1].left - pair[0].right);
    }
    for sheet in st.below.sheets.iter().chain(&st.above.sheets) {
        scale = scale.min(sheet.thickness);
    }
    if let Some(m) = st.mask {
        scale = scale.min(m.over_copper);
    }
    let d0 = scale * mesh.corner;
    let stack = st.top().max(scale);
    let ext = mesh.extent * stack;
    let (xa, xb) = (pieces[0].left - ext, pieces[pieces.len() - 1].right + ext);
    let mut face = width * mesh.face;
    if let Some(m) = st.mask {
        face = face.min(m.over_copper * mesh.under_mask);
    }

    let dk_base = st.below.sheets.first().map_or(1.0, |s| s.dk);
    let dk_fill = match st.mask {
        Some(m) => m.dk,
        None => st.above.sheets.first().map_or(1.0, |s| s.dk),
    };

    // The charge density's exponent at the copper's base corners, and at its top corners.
    let (base_corner, top_corner) = if t == 0.0 {
        (corner::STRIP_EDGE, corner::STRIP_EDGE)
    } else {
        let angle = outline::base_angle(st);
        (
            corner::on_a_boundary(angle, dk_fill, dk_base),
            corner::in_one_dielectric(std::f64::consts::PI - angle),
        )
    };
    let run = |a: P, b: P, size: (f64, f64), corner, (role, ep, em)| Run {
        a,
        b,
        size,
        corner,
        role,
        ep,
        em,
        near: face,
    };

    let mut copper = Vec::new();
    let (bc, tc) = (Some(base_corner), Some(top_corner));
    for piece in &pieces {
        let [bl, br, tr, tl] = outline::corners(st, piece, h);
        let role = piece.role;
        if t == 0.0 {
            copper.push(run(bl, br, (d0, d0), (bc, bc), (role, dk_fill, dk_base)));
        } else {
            copper.push(run(bl, br, (d0, d0), (bc, bc), (role, dk_base, dk_base)));
            for (from, to, corners) in [(br, tr, (bc, tc)), (tr, tl, (tc, tc)), (tl, bl, (tc, bc))]
            {
                copper.push(run(from, to, (d0, d0), corners, (role, dk_fill, dk_fill)));
            }
        }
    }

    let mut boundary = Vec::new();
    // The boundary at the Track's base, beside and between the copper.
    if dk_fill != dk_base {
        let kind = (Role::Boundary, dk_fill, dk_base);
        let mut x = (xa, inf, None);
        for piece in &pieces {
            let [bl, br, ..] = outline::corners(st, piece, h);
            let from = P { x: x.0, y: h };
            boundary.push(run(from, bl, (x.1, d0), (x.2, bc), kind));
            x = (br.x, d0, bc);
        }
        let (from, to) = (P { x: x.0, y: h }, P { x: xb, y: h });
        boundary.push(run(from, to, (d0, inf), (bc, None), kind));
    }

    // The mask's surface, mask below and air above.
    if let Some(m) = st.mask {
        let surface = outline::mask_surface(st, &pieces, h, xa, xb);
        let last = surface.len() - 2;
        for (i, s) in surface.windows(2).enumerate() {
            let size = (
                if i == 0 { inf } else { d0 },
                if i == last { inf } else { d0 },
            );
            boundary.push(run(
                s[0],
                s[1],
                size,
                (None, None),
                (Role::Boundary, 1.0, m.dk),
            ));
        }
    }

    // Flat boundaries: panels near the Track scale with the boundary's distance from it.
    let flat = |out: &mut Vec<Run>, y: f64, role: Role, below: f64, above: f64| {
        let d = (y - h - t).abs().max((y - h).abs()).max(scale);
        out.push(Run {
            near: 2.0 * d * mesh.corner,
            ..run(
                P { x: xa, y },
                P { x: xb, y },
                (inf, inf),
                (None, None),
                (role, above, below),
            )
        });
    };
    let mut y = h;
    for (i, sheet) in st.below.sheets.iter().enumerate() {
        y -= sheet.thickness;
        match st.below.sheets.get(i + 1) {
            Some(next) if next.dk != sheet.dk => {
                flat(&mut boundary, y, Role::Boundary, next.dk, sheet.dk)
            }
            None if !st.below.reference && sheet.dk != 1.0 => {
                flat(&mut boundary, y, Role::Boundary, 1.0, sheet.dk)
            }
            _ => {}
        }
    }
    let mut y = h + t;
    for (i, sheet) in st.above.sheets.iter().enumerate() {
        y += sheet.thickness;
        match st.above.sheets.get(i + 1) {
            Some(next) if next.dk != sheet.dk => {
                flat(&mut boundary, y, Role::Boundary, sheet.dk, next.dk)
            }
            None if !st.above.reference && sheet.dk != 1.0 => {
                flat(&mut boundary, y, Role::Boundary, sheet.dk, 1.0)
            }
            // The upper Reference Layer is meshed; the lower one is the image.
            None if st.above.reference && st.below.reference => {
                flat(&mut copper, y, Role::Ground, 1.0, 1.0)
            }
            _ => {}
        }
    }

    Layout {
        copper,
        boundary,
        track,
        growth: mesh.growth,
        far: stack * mesh.far,
        turn: (st.above.reference && !st.below.reference).then(|| st.top()),
    }
}

impl Layout {
    fn panels(&self, runs: &[Run]) -> Vec<Panel> {
        let (x0, x1) = self.track;
        let grow = self.growth - 1.0;
        let mut out = Vec::new();
        for r in runs {
            let cap = |x: f64| (r.near + grow * (x0 - x).max(x - x1).max(0.0)).min(self.far);
            let first = out.len();
            let pieces = graded(r.a, r.b, r.size.0, r.size.1, self.growth, &cap);
            out.extend(pieces.into_iter().map(|(a, b)| Panel {
                a,
                b,
                role: r.role,
                ep: r.ep,
                em: r.em,
                end: None,
            }));
            if let Some(exponent) = r.corner.0 {
                out[first].end = Some(End {
                    at_a: true,
                    exponent,
                });
            }
            if let Some(exponent) = r.corner.1 {
                let last = out.len() - 1;
                // A run of one panel keeps the start's singularity.
                if last != first || r.corner.0.is_none() {
                    out[last].end = Some(End {
                        at_a: false,
                        exponent,
                    });
                }
            }
        }
        if let Some(top) = self.turn {
            // Only `above` has a Reference Layer: turn the section over so it is at y = 0.
            // Swapping the ends keeps each panel's Dk on the same side.
            for p in &mut out {
                let (a, b) = (p.a, p.b);
                p.a = P {
                    x: b.x,
                    y: top - b.y,
                };
                p.b = P {
                    x: a.x,
                    y: top - a.y,
                };
                if let Some(end) = &mut p.end {
                    end.at_a = !end.at_a;
                }
            }
        }
        out
    }
}

/// The right half of `st`, x ≥ 0, which has passed [`Structure::check`]. The solver
/// mirrors it across x = 0.
pub(crate) fn half(st: &Structure, mesh: &Mesh) -> Panels {
    let l = layout(st, mesh);
    let right = |runs: &[Run]| -> Vec<Run> { runs.iter().filter_map(|r| r.right_half()).collect() };
    let mut panels = l.panels(&right(&l.copper));
    let copper = panels.len();
    panels.extend(l.panels(&right(&l.boundary)));
    Panels { panels, copper }
}
