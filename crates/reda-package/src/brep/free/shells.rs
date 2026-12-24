//! Which side of each shell the material is on, the voids inside the solid, and whether
//! a point is in it: all by counting what a straight line goes through.

use super::apart::solve;
use super::face::{Cell, Cut, State};
use super::{Found, Free, Rect};
use crate::brep::RAYS;
use crate::brep::curve::{V, add, distance, length, square_to, sub, times, unit};
use crate::issue::Code;
use crate::rigid::{cross, dot};

/// Where a line goes through a face.
struct Hit {
    /// How far along the line, in nm.
    at: f64,
    /// Whether it leaves the material there.
    leaves: bool,
}

/// What a line has in one cell.
enum Through {
    Nothing,
    Once(Hit),
    /// Too near an edge, or along the face.
    Unclear,
    Split,
}

impl Free {
    /// Where the whole line through `p` along the unit vector `ray` goes through shell
    /// `s`, in order; `None` where that can't be told.
    fn line(&self, s: usize, p: V, ray: V) -> Option<Vec<Hit>> {
        let side = square_to(ray);
        let square = [side, cross(ray, side)];
        let mut all: Vec<Hit> = Vec::new();
        for face in self.faces.iter().filter(|f| f.shell == s) {
            let cut = Cut::new(face);
            let mut own: Vec<Hit> = Vec::new();
            let mut open = vec![(0usize, 0)];
            while let Some((i, depth)) = open.pop() {
                let found = self.through(&cut, i, p, ray, square);
                match found {
                    Through::Nothing => {}
                    Through::Unclear => return None,
                    Through::Once(hit) => {
                        // Two cells side by side may both see it on their border.
                        if own.iter().all(|h| (h.at - hit.at).abs() > 1e-2) {
                            own.push(hit);
                        }
                    }
                    Through::Split if depth > 80 || cut.is_spent() => return None,
                    Through::Split => open.extend(cut.halves(i).map(|k| (k, depth + 1))),
                }
            }
            all.extend(own);
        }
        all.sort_by(|a, b| a.at.total_cmp(&b.at));
        Some(all)
    }

    fn through(&self, cut: &Cut<'_>, i: usize, p: V, ray: V, square: [V; 2]) -> Through {
        let cell = cut.cell(i);
        if cell.state == State::Out || misses(&cell, p, ray, square) {
            return Through::Nothing;
        }
        let Some(slopes) = cut.face.slopes(&cell.part) else {
            return Through::Split;
        };
        // Seen along the line, the cell must lie flat, or it could be met twice.
        let normal = cross(slopes.u, slopes.v);
        let [a, b] = slopes.off.map(length);
        let turn = a * length(slopes.v) + b * length(slopes.u) + a * b;
        if dot(normal, ray).abs() <= turn * 1.05 || !slopes.is_single() {
            return Through::Split;
        }
        let Some((q, at)) = pierce(cut, &cell, p, ray) else {
            return Through::Split;
        };
        let hair = [0, 1].map(|k| cell.h[k] * 1e-9 + 1e-15);
        if (0..2).any(|k| q[k] < cell.part[0][k] - hair[k] || q[k] > cell.part[1][k] + hair[k]) {
            return Through::Split;
        }
        let jet = cut.face.surface.jet(q[0], q[1]);
        if cell.state != State::In {
            let near = (cut.face.edges().into_iter())
                .any(|e| self.edges[e].is_near(jet.at, 4.0 * self.tolerance));
            match cut.face.winding(q) {
                _ if near => return Through::Unclear,
                None => return Through::Unclear,
                Some(around) if around <= 0 => return Through::Nothing,
                Some(_) => {}
            }
        }
        let slope = dot(cut.face.outward(&jet), ray) / length(jet.normal());
        if slope.abs() < 1e-3 {
            return Through::Unclear;
        }
        Through::Once(Hit {
            at,
            leaves: slope > 0.0,
        })
    }

    /// How often shell `s` goes round `p`: 1 inside a shell that faces out, −1 inside one
    /// that faces in. `None` when no line through `p` is clear.
    fn around(&self, s: usize, p: V) -> Option<i64> {
        RAYS.iter().find_map(|ray| {
            let hits = self.line(s, p, unit(*ray)?)?;
            if hits.iter().any(|h| h.at.abs() <= self.tolerance) {
                return None;
            }
            let ahead = hits.iter().filter(|h| h.at > 0.0);
            Some(ahead.map(|h| if h.leaves { 1 } else { -1 }).sum())
        })
    }

    /// Whether `p` is in the material; `None` when it is too near the surface to say.
    pub fn contains(&self, p: V) -> Option<bool> {
        let around = (0..self.shells)
            .map(|s| self.around(s, p))
            .sum::<Option<i64>>()?;
        Some(around > 0)
    }

    /// Points well inside the faces of shell `s`.
    fn seats(&self, s: usize) -> Vec<V> {
        let mut out = Vec::new();
        for face in self.faces.iter().filter(|f| f.shell == s) {
            let cut = Cut::new(face);
            let mut open = std::collections::VecDeque::from([(0usize, 0)]);
            while let Some((i, depth)) = open.pop_front() {
                let (state, at, wide) = {
                    let cell = cut.cell(i);
                    let least =
                        (length(cell.mid.u) * cell.h[0]).min(length(cell.mid.v) * cell.h[1]);
                    (cell.state, cell.mid.at, least)
                };
                if state == State::In && wide > 8.0 * self.tolerance {
                    out.push(at);
                    break;
                }
                if state != State::Out && depth < 16 {
                    open.extend(cut.halves(i).map(|k| (k, depth + 1)));
                }
            }
            if out.len() >= RAYS.len() {
                break;
            }
        }
        out
    }
}

/// Whether the line through `p` along `ray` can't touch the cell.
fn misses(cell: &Cell, p: V, ray: V, [e, f]: [V; 2]) -> bool {
    let off = sub(cell.mid.at, p);
    let off = sub(off, times(ray, dot(off, ray)));
    let apart = |n: V| {
        // Rounding of a point far along the line is far below this.
        dot(off, n).abs() > cell.half(n) + 1e-6 * length(n)
    };
    apart(off)
        || apart(e)
        || apart(f)
        || apart(cross(cell.mid.u, ray))
        || apart(cross(cell.mid.v, ray))
}

/// The place in the cell's surface the line goes through, and how far along it.
fn pierce(cut: &Cut<'_>, cell: &Cell, p: V, ray: V) -> Option<([f64; 2], f64)> {
    let mut q = cell.middle();
    let part: &Rect = &cell.part;
    for _ in 0..20 {
        let jet = cut.face.surface.jet(q[0], q[1]);
        // at + u·du + v·dv = p + ray·t
        let columns = [jet.u, jet.v, times(ray, -1.0)];
        let m = [0, 1, 2].map(|r| [columns[0][r], columns[1][r], columns[2][r]]);
        let [du, dv, t] = solve(m, sub(p, jet.at))?;
        q = [q[0] + du, q[1] + dv];
        if (0..2).any(|k| {
            let wide = part[1][k] - part[0][k];
            q[k] < part[0][k] - wide || q[k] > part[1][k] + wide
        }) {
            return None;
        }
        let at = cut.face.surface.point(q);
        if distance(at, add(p, times(ray, t))) <= 1e-5 {
            return Some((q, t));
        }
    }
    None
}

pub(super) fn check(solid: &Free, found: &mut Found) {
    let mut seats = Vec::new();
    for s in 0..solid.shells {
        let at = format!("/shells/{s}");
        let inner = solid.seats(s);
        let Some(seat) = inner.first() else {
            found.open(at, "no face is wide enough to look through");
            return;
        };
        seats.push(*seat);
        // Coming from outside, the first face met is seen from its outside.
        let enters = inner.iter().find_map(|p| {
            RAYS.iter().find_map(|ray| {
                let hits = solid.line(s, *p, unit(*ray)?)?;
                let turns = hits.windows(2).all(|w| w[0].leaves != w[1].leaves);
                let whole = hits.len() % 2 == 0 && turns;
                hits.first().filter(|_| whole).map(|h| !h.leaves)
            })
        });
        match (enters, s) {
            (None, _) => found.open(at, "REDA can't tell which way it faces"),
            (Some(true), 0) | (Some(false), 1..) => {}
            (Some(false), 0) => {
                let why = "the outside shell faces inwards";
                found.wrong(Code::GeometryOrientation, at, why);
            }
            (Some(true), _) => {
                let why = "the shell of a void must face into the void";
                found.wrong(Code::GeometryOrientation, at, why);
            }
        }
    }
    if !found.is_clean() {
        return;
    }
    for (s, seat) in seats.iter().enumerate().skip(1) {
        let at = format!("/shells/{s}");
        for other in (0..solid.shells).filter(|o| *o != s) {
            let wanted = i64::from(other == 0);
            match solid.around(other, *seat) {
                None => found.open(at.clone(), "REDA can't tell what it is inside of"),
                Some(around) if around.abs() == wanted => {}
                Some(_) if other == 0 => {
                    let why = "the void isn't inside the solid";
                    found.wrong(Code::GeometryContact, at.clone(), why);
                }
                Some(_) => {
                    let why = format!("the void is inside /shells/{other}");
                    found.wrong(Code::GeometryContact, at.clone(), why);
                }
            }
        }
    }
}
