//! Contours the Gerber format can carry: points under 1 µm apart merged, and a shape with
//! holes joined into one contour by cut-ins.
//!
//! A cut-in runs from a hole's rightmost point straight to the right, to the nearest edge
//! of what is already joined, and comes back along the same line, so the contour stays
//! one closed path whose only overlaps are the fully coincident cut-in pairs the Gerber
//! specification allows. Holes are joined rightmost first, so the line never crosses a
//! hole that is still to be joined.

use reda_model::geom::{Nm, Point};

/// Contour points closer than this are merged (Gerber specification §4.14.2).
pub(crate) const MIN_SEPARATION: Nm = Nm(1_000);

pub(crate) fn close_points(a: Point, b: Point) -> bool {
    let (dx, dy) = (i128::from((a.x - b.x).0), i128::from((a.y - b.y).0));
    let d = i128::from(MIN_SEPARATION.0);
    dx * dx + dy * dy < d * d
}

/// `ring` (closed back to its first point implicitly) with every point under 1 µm from
/// the last kept one dropped, the closing point included. Empty when fewer than three
/// points are left, which bound no area.
pub(crate) fn merged(ring: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(ring.len());
    for &p in ring {
        if out.last().is_none_or(|&last| !close_points(last, p)) {
            out.push(p);
        }
    }
    while out.len() > 1 && close_points(out[out.len() - 1], out[0]) {
        out.pop();
    }
    if out.len() < 3 { Vec::new() } else { out }
}

/// Twice the signed area of `ring`: positive when counter-clockwise.
pub(crate) fn twice_area(ring: &[Point]) -> i128 {
    let n = ring.len();
    (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            i128::from(a.x.0) * i128::from(b.y.0) - i128::from(b.x.0) * i128::from(a.y.0)
        })
        .sum()
}

fn oriented(mut ring: Vec<Point>, ccw: bool) -> Vec<Point> {
    if (twice_area(&ring) > 0) != ccw {
        ring.reverse();
    }
    ring
}

/// The shape bounded by `outer` less `holes` as one contour: the outer ring
/// counter-clockwise, each hole clockwise, joined by cut-ins. Rings are merged first;
/// a hole merged away is left out. Empty when the outer ring is.
pub(crate) fn joined(outer: &[Point], holes: &[Vec<Point>]) -> Vec<Point> {
    let mut contour = oriented(merged(outer), true);
    if contour.is_empty() {
        return contour;
    }
    let mut holes: Vec<Vec<Point>> = holes
        .iter()
        .map(|h| merged(h))
        .filter(|h| !h.is_empty())
        .map(|h| oriented(h, false))
        .collect();
    let rightmost = |h: &[Point]| {
        (0..h.len())
            .max_by_key(|&i| (h[i].x, std::cmp::Reverse(h[i].y)))
            .expect("a merged ring has points")
    };
    holes.sort_by_key(|h| std::cmp::Reverse(h[rightmost(h)].x));
    for hole in holes {
        let start = rightmost(&hole);
        let p = hole[start];
        let Some((edge, hit)) = nearest_crossing(&contour, p) else {
            continue;
        };
        // The hole, from its rightmost point round to it again.
        let mut loop_: Vec<Point> = (0..=hole.len())
            .map(|k| hole[(start + k) % hole.len()])
            .collect();
        let (a, b) = (contour[edge], contour[(edge + 1) % contour.len()]);
        // A crossing within 1 µm of an end of the edge uses that end, so no new point
        // lands closer than the format allows.
        let joint = if close_points(hit, a) {
            a
        } else if close_points(hit, b) {
            b
        } else {
            hit
        };
        let mut insert = Vec::with_capacity(loop_.len() + 2);
        if joint != a {
            insert.push(joint);
        }
        insert.append(&mut loop_);
        // On `b`, the point that follows closes the cut-in.
        if joint != b {
            insert.push(joint);
        }
        let at = edge + 1;
        contour.splice(at..at, insert);
    }
    contour
}

/// The edge of `contour` that a ray from `p` to the right reaches first, leaving the
/// filled side (an upward edge, with the fill on its left), and the point it meets.
fn nearest_crossing(contour: &[Point], p: Point) -> Option<(usize, Point)> {
    let n = contour.len();
    let mut best: Option<(i128, usize, Point)> = None;
    for i in 0..n {
        let (a, b) = (contour[i], contour[(i + 1) % n]);
        if a.y >= b.y || p.y < a.y || p.y > b.y {
            continue;
        }
        // x where the edge meets y = p.y, rounded to the nanometre.
        let (dy, t) = (i128::from((b.y - a.y).0), i128::from((p.y - a.y).0));
        let num = i128::from((b.x - a.x).0) * t;
        let x = i128::from(a.x.0) + div_round(num, dy);
        if x < i128::from(p.x.0) {
            continue;
        }
        if best.is_none_or(|(bx, _, _)| x < bx) {
            best = Some((x, i, Point::new(Nm(x as i64), p.y)));
        }
    }
    best.map(|(_, i, hit)| (i, hit))
}

fn div_round(num: i128, den: i128) -> i128 {
    let q = num.div_euclid(den);
    if 2 * num.rem_euclid(den) >= den {
        q + 1
    } else {
        q
    }
}
