//! The shapes in the cross-section: each piece of copper, and the solder mask's surface.

use super::{P, Role};
use crate::structure::{SIDE_COPPER, Structure, Tracks};

/// One piece of copper on the Track's Layer, its base at height `h`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Piece {
    pub role: Role,
    /// The wide face's extent, W1.
    pub left: f64,
    pub right: f64,
}

/// The copper on the Track's Layer, left to right: the Tracks, and any coplanar copper
/// beside them.
pub(crate) fn pieces(st: &Structure) -> Vec<Piece> {
    let mut out = Vec::new();
    match st.tracks {
        Tracks::Single { width } => out.push(Piece {
            role: Role::Signal(0),
            left: -width / 2.0,
            right: width / 2.0,
        }),
        Tracks::Pair { width, gap } => {
            out.push(Piece {
                role: Role::Signal(0),
                left: -gap / 2.0 - width,
                right: -gap / 2.0,
            });
            out.push(Piece {
                role: Role::Signal(1),
                left: gap / 2.0,
                right: gap / 2.0 + width,
            });
        }
    }
    if let Some(gap) = st.coplanar {
        let (x0, x1) = (out[0].left, out[out.len() - 1].right);
        out.insert(
            0,
            Piece {
                role: Role::Ground,
                left: x0 - gap - SIDE_COPPER,
                right: x0 - gap,
            },
        );
        out.push(Piece {
            role: Role::Ground,
            left: x1 + gap,
            right: x1 + gap + SIDE_COPPER,
        });
    }
    out
}

/// A piece's four corners: base left, base right, top right, top left.
pub(crate) fn corners(st: &Structure, piece: &Piece, h: f64) -> [P; 4] {
    let (t, e) = (st.height(), st.run());
    let (l, r) = (piece.left, piece.right);
    let (base, top) = if st.etch.inverted {
        ((l + e, r - e), (l, r))
    } else {
        ((l, r), (l + e, r - e))
    };
    [
        P { x: base.0, y: h },
        P { x: base.1, y: h },
        P { x: top.1, y: h + t },
        P { x: top.0, y: h + t },
    ]
}

/// The interior angle of the copper at its base corners.
pub(crate) fn base_angle(st: &Structure) -> f64 {
    let angle = st.height().atan2(st.run());
    if st.etch.inverted {
        std::f64::consts::PI - angle
    } else {
        angle
    }
}

/// The mask's surface over a piece: the copper's outline grown by `over`, as a graph over
/// x from the copper's base level up and back down. Inverted copper is covered as the
/// rectangle under its wide face, so the mask fills the space under its overhang.
fn cover(st: &Structure, piece: &Piece, h: f64, over: f64) -> Vec<P> {
    let [bl, br, tr, tl] = corners(st, piece, h);
    let y = tl.y + over;
    let (t, e) = (st.height(), st.run());
    if st.etch.inverted || e == 0.0 || t == 0.0 {
        let (l, r) = (piece.left - over, piece.right + over);
        return vec![
            P { x: l, y: h },
            P { x: l, y },
            P { x: r, y },
            P { x: r, y: h },
        ];
    }
    // Each side moved out along its normal by `over`, as a line x(y).
    let len = e.hypot(t);
    let shift = over * len / t;
    let left = |at: f64| bl.x - shift + (at - h) * (tl.x - bl.x) / t;
    let right = |at: f64| br.x + shift - (at - h) * (br.x - tr.x) / t;
    vec![
        P { x: left(h), y: h },
        P { x: left(y), y },
        P { x: right(y), y },
        P { x: right(h), y: h },
    ]
}

/// The mask's surface from `xa` to `xb`, left to right: the higher of its surface over
/// laminate and every piece's cover.
pub(crate) fn mask_surface(st: &Structure, pieces: &[Piece], h: f64, xa: f64, xb: f64) -> Vec<P> {
    let mask = st.mask.expect("a mask");
    let slab = h + mask.thickness;
    let mut graphs = vec![vec![P { x: xa, y: slab }, P { x: xb, y: slab }]];
    graphs.extend(pieces.iter().map(|p| cover(st, p, h, mask.over_copper)));
    envelope(&graphs, xa, xb)
}

/// The value of a graph just left (`from_left`) or just right of `x`; −∞ off the graph.
/// A graph's points run left to right, a vertical step being two points at one x.
fn value(graph: &[P], x: f64, from_left: bool) -> f64 {
    graph
        .windows(2)
        .filter(|s| s[0].x < s[1].x)
        .find(|s| {
            if from_left {
                s[0].x < x && x <= s[1].x
            } else {
                s[0].x <= x && x < s[1].x
            }
        })
        .map_or(f64::NEG_INFINITY, |s| {
            s[0].y + (x - s[0].x) * (s[1].y - s[0].y) / (s[1].x - s[0].x)
        })
}

/// The upper envelope of `graphs` over [`xa`, `xb`], as a polyline left to right with
/// vertical steps where a graph has one, and no point where it runs straight on.
fn envelope(graphs: &[Vec<P>], xa: f64, xb: f64) -> Vec<P> {
    let mut xs: Vec<f64> = graphs.iter().flatten().map(|p| p.x).collect();
    let segments: Vec<(usize, P, P)> = graphs
        .iter()
        .enumerate()
        .flat_map(|(g, graph)| graph.windows(2).map(move |s| (g, s[0], s[1])))
        .filter(|(_, a, b)| a.x < b.x)
        .collect();
    for (i, &(g, a, b)) in segments.iter().enumerate() {
        for &(k, c, d) in &segments[i + 1..] {
            if g == k {
                continue;
            }
            let (m1, m2) = ((b.y - a.y) / (b.x - a.x), (d.y - c.y) / (d.x - c.x));
            if m1 == m2 {
                continue;
            }
            let x = (c.y - m2 * c.x - a.y + m1 * a.x) / (m1 - m2);
            if x > a.x.max(c.x) && x < b.x.min(d.x) {
                xs.push(x);
            }
        }
    }
    xs.retain(|&x| (xa..=xb).contains(&x));
    xs.sort_by(f64::total_cmp);
    xs.dedup_by(|a, b| (*a - *b).abs() <= 1e-12 * (1.0 + b.abs()));

    let top = |x: f64, from_left: bool| {
        graphs
            .iter()
            .map(|g| value(g, x, from_left))
            .fold(f64::NEG_INFINITY, f64::max)
    };
    let mut points: Vec<P> = Vec::new();
    for &x in &xs {
        if x > xa {
            points.push(P { x, y: top(x, true) });
        }
        if x < xb {
            let y = top(x, false);
            if points.last().is_none_or(|p| (p.y - y).abs() > 1e-12) {
                points.push(P { x, y });
            }
        }
    }
    // Drop points where the surface runs straight on.
    let mut out: Vec<P> = Vec::with_capacity(points.len());
    for p in points {
        while out.len() >= 2 {
            let (a, b) = (out[out.len() - 2], out[out.len() - 1]);
            let cross = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
            let scale = (p.x - a.x).hypot(p.y - a.y);
            if cross.abs() <= 1e-12 * scale * scale.max(1.0) {
                out.pop();
            } else {
                break;
            }
        }
        out.push(p);
    }
    out
}
