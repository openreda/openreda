//! Where copper is, for the `area` scope:
//! which Rule Areas a point is in, and copper cut at the areas' edges into parts that each
//! lie in one set of areas.
//!
//! - A point's areas come highest rank first, the order the resolver tries them in.
//! - A Track's centre line is cut where it crosses an edge, each part judged by its
//!   middle; a Via or a Pad, whose copper is a disc or a polygon round its centre, is
//!   judged by its centre (a disc is a segment of no length); other copper polygons (Zone
//!   fills, text, graphics) are clipped at the edges.
//! - Only the areas some record of the kinds at hand names are looked at ([`Areas::named_by`]),
//!   so an area that no record names changes nothing, not even by a rounding.

use reda_model::geom::grown::ArcCore;
use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, RuleKind, Track, TrackGeometry, Uuid};

use crate::copper::shape::{Core, P, Prim, Shape};
use crate::zone::poly::{self, Area, Contour};

/// One Rule Area's outline, ready to test points against.
#[derive(Clone, Debug)]
struct Region {
    uuid: Uuid,
    area: Area,
    bounds: (P, P),
}

/// Where a rule value is asked for: a copper Layer, and the Rule Areas the copper is in,
/// highest rank first (none outside every area).
#[derive(Clone, Copy, Debug)]
pub struct Place<'a> {
    pub layer: Uuid,
    pub areas: &'a [Uuid],
}

/// The Rule Areas that matter for some rule kinds, highest rank first.
#[derive(Clone, Debug, Default)]
pub struct Areas {
    regions: Vec<Region>,
}

/// A run of a path inside one set of Rule Areas (highest rank first; none outside).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub areas: Vec<Uuid>,
    pub points: Vec<Point>,
}

impl Part {
    /// The middle of the part along its length.
    pub fn middle(&self) -> Point {
        let lengths: Vec<f64> = self
            .points
            .windows(2)
            .map(|w| ((w[1].x.0 - w[0].x.0) as f64).hypot((w[1].y.0 - w[0].y.0) as f64))
            .collect();
        let mut half = lengths.iter().sum::<f64>() / 2.0;
        for (w, length) in self.points.windows(2).zip(&lengths) {
            if half <= *length && *length > 0.0 {
                return lerp(w[0], w[1], half / length);
            }
            half -= length;
        }
        self.points[0]
    }
}

impl Areas {
    /// The Rule Areas that an enabled record of one of `kinds` names, highest rank first.
    pub fn named_by(pcb: &PcbDocument, kinds: &[RuleKind]) -> Areas {
        let named: std::collections::BTreeSet<Uuid> = pcb
            .rules()
            .filter(|r| r.enabled && kinds.contains(&r.kind))
            .filter_map(|r| r.scope.area)
            .collect();
        Areas::of(pcb, |uuid| named.contains(&uuid))
    }

    /// [`Areas::named_by`], kept per thread for as long as the named areas' outlines and
    /// ranks stay the same: what the router reads on every check of a move. A board with
    /// no Rule Area costs one look.
    pub fn named_by_cached(pcb: &PcbDocument, kinds: &[RuleKind]) -> std::sync::Arc<Areas> {
        use std::hash::{Hash, Hasher};
        thread_local! {
            static CACHE: std::cell::RefCell<Vec<(u64, std::sync::Arc<Areas>)>> =
                const { std::cell::RefCell::new(Vec::new()) };
        }
        if pcb.rule_areas().next().is_none() {
            return std::sync::Arc::new(Areas::default());
        }
        let named: std::collections::BTreeSet<Uuid> = pcb
            .rules()
            .filter(|r| r.enabled && kinds.contains(&r.kind))
            .filter_map(|r| r.scope.area)
            .collect();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for area in pcb.rule_areas().filter(|a| named.contains(&a.uuid)) {
            (area.uuid, area.rank, &area.vertices).hash(&mut hasher);
        }
        let key = hasher.finish();
        CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            if let Some((_, areas)) = cache.iter().find(|(k, _)| *k == key) {
                return areas.clone();
            }
            let areas = std::sync::Arc::new(Areas::of(pcb, |uuid| named.contains(&uuid)));
            if cache.len() >= 8 {
                cache.remove(0);
            }
            cache.push((key, areas.clone()));
            areas
        })
    }

    /// Every Rule Area of the board, highest rank first.
    pub fn all(pcb: &PcbDocument) -> Areas {
        Areas::of(pcb, |_| true)
    }

    fn of(pcb: &PcbDocument, keep: impl Fn(Uuid) -> bool) -> Areas {
        let regions = pcb
            .rule_areas()
            .filter(|a| keep(a.uuid) && a.vertices.len() >= 2)
            .filter_map(|a| {
                let area = poly::polygon(poly::contour(&a.vertices));
                Some(Region {
                    uuid: a.uuid,
                    bounds: poly::bounds(&area)?,
                    area,
                })
            })
            .collect();
        Areas { regions }
    }

    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    /// The areas `p` is inside, highest rank first.
    pub fn at(&self, p: Point) -> Vec<Uuid> {
        self.regions
            .iter()
            .filter(|r| poly::boxes_within(r.bounds, ([p.x.0, p.y.0], [p.x.0, p.y.0]), 0))
            .filter(|r| poly::inside(&r.area, p))
            .map(|r| r.uuid)
            .collect()
    }

    /// Where the line through `from` in direction `dir` crosses an area's edge that passes
    /// within a nanometre of `near`, to the nearest nanometre: the exact crossing of a line
    /// whose crossing `near` was found along a segment between rounded points. `None` where
    /// no edge passes that near, or the line runs along it.
    pub(crate) fn crossing_near(
        &self,
        from: [f64; 2],
        dir: [f64; 2],
        near: Point,
    ) -> Option<Point> {
        let (x, y) = (near.x.0 as f64, near.y.0 as f64);
        let mut best: Option<(f64, Point)> = None;
        let rings = self
            .regions
            .iter()
            .filter(|r| poly::boxes_within(r.bounds, (p(near), p(near)), 1))
            .flat_map(|r| r.area.iter().flatten());
        for ring in rings {
            for i in 0..ring.len() {
                let (c, d) = (ring[i], ring[(i + 1) % ring.len()]);
                let (cx, cy) = (c.x as f64, c.y as f64);
                let (ex, ey) = (d.x as f64 - cx, d.y as f64 - cy);
                let len2 = ex * ex + ey * ey;
                if len2 == 0.0 {
                    continue;
                }
                let t = (((x - cx) * ex + (y - cy) * ey) / len2).clamp(0.0, 1.0);
                if (x - cx - t * ex).hypot(y - cy - t * ey) > 1.0 {
                    continue;
                }
                // The line from + s·dir meets the edge's line where the cross products agree.
                let denominator = dir[0] * ey - dir[1] * ex;
                if denominator.abs() < f64::EPSILON {
                    continue;
                }
                let s = ((cx - from[0]) * ey - (cy - from[1]) * ex) / denominator;
                let at = Point::new(
                    Nm((from[0] + s * dir[0]).round() as i64),
                    Nm((from[1] + s * dir[1]).round() as i64),
                );
                let off = ((at.x.0 - near.x.0) as f64).hypot((at.y.0 - near.y.0) as f64);
                if best.is_none_or(|(b, _)| off < b) {
                    best = Some((off, at));
                }
            }
        }
        best.map(|(_, at)| at)
    }

    /// Each area whose edge comes near both `a` and `b`, with the farther of the two
    /// points' distances to its edge, in nm.
    pub fn edges_near(&self, a: Point, b: Point) -> Vec<(Uuid, f64)> {
        let to_edge = |region: &Region, q: Point| {
            let (x, y) = (q.x.0 as f64, q.y.0 as f64);
            region
                .area
                .iter()
                .flatten()
                .flat_map(|ring| {
                    (0..ring.len()).map(move |i| {
                        let (c, d) = (ring[i], ring[(i + 1) % ring.len()]);
                        let (cx, cy, dx, dy) = (c.x as f64, c.y as f64, d.x as f64, d.y as f64);
                        let (ex, ey) = (dx - cx, dy - cy);
                        let len2 = ex * ex + ey * ey;
                        let t = if len2 > 0.0 {
                            (((x - cx) * ex + (y - cy) * ey) / len2).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        (x - cx - t * ex).hypot(y - cy - t * ey)
                    })
                })
                .fold(f64::INFINITY, f64::min)
        };
        self.regions
            .iter()
            .map(|r| (r.uuid, to_edge(r, a).max(to_edge(r, b))))
            .collect()
    }

    /// The areas, highest rank first.
    pub(crate) fn uuids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.regions.iter().map(|r| r.uuid)
    }

    /// The areas whose own box meets the box `lo`–`hi`, highest rank first.
    pub(crate) fn meeting(&self, (lo, hi): (P, P)) -> Vec<Uuid> {
        self.regions
            .iter()
            .filter(|r| poly::boxes_within(r.bounds, (lo, hi), 0))
            .map(|r| r.uuid)
            .collect()
    }

    /// Whether any area comes within `reach` of the box `lo`–`hi`.
    pub(crate) fn near(&self, (lo, hi): (P, P), reach: i64) -> bool {
        self.regions
            .iter()
            .any(|r| poly::boxes_within(r.bounds, (lo, hi), reach))
    }

    /// The path through `points` cut where it crosses an area's edge, each run with the
    /// areas it is in; neighbouring runs in the same areas are one part.
    pub fn split_path(&self, points: &[Point]) -> Vec<Part> {
        let mut parts: Vec<Part> = Vec::new();
        for w in points.windows(2) {
            for (areas, a, b) in self.split_segment(w[0], w[1]) {
                match parts.last_mut() {
                    Some(last) if last.areas == areas => last.points.push(b),
                    _ => parts.push(Part {
                        areas,
                        points: vec![a, b],
                    }),
                }
            }
        }
        if parts.is_empty()
            && let Some(&p) = points.first()
        {
            parts.push(Part {
                areas: self.at(p),
                points: vec![p],
            });
        }
        parts
    }

    /// The segment `a`–`b` cut at every area edge it crosses, each piece with its areas,
    /// judged at its middle. A segment of no length is judged at its point.
    pub(crate) fn split_segment(&self, a: Point, b: Point) -> Vec<(Vec<Uuid>, Point, Point)> {
        if a == b {
            return vec![(self.at(a), a, b)];
        }
        let lo = [a.x.0.min(b.x.0), a.y.0.min(b.y.0)];
        let hi = [a.x.0.max(b.x.0), a.y.0.max(b.y.0)];
        let mut cuts = vec![0.0, 1.0];
        for region in self
            .regions
            .iter()
            .filter(|r| poly::boxes_within(r.bounds, (lo, hi), 0))
        {
            for ring in region.area.iter().flatten() {
                for i in 0..ring.len() {
                    let (c, d) = (ring[i], ring[(i + 1) % ring.len()]);
                    if let Some(t) = crossing(a, b, [c.x, c.y], [d.x, d.y]) {
                        cuts.push(t);
                    }
                }
            }
        }
        cuts.sort_by(f64::total_cmp);
        cuts.dedup_by(|x, y| (*x - *y).abs() < 1e-12);
        let mut out: Vec<(Vec<Uuid>, Point, Point)> = Vec::new();
        for w in cuts.windows(2) {
            let (from, to) = (lerp(a, b, w[0]), lerp(a, b, w[1]));
            if from == to {
                continue;
            }
            let areas = self.at(lerp(a, b, (w[0] + w[1]) / 2.0));
            match out.last_mut() {
                Some(last) if last.0 == areas => last.2 = to,
                _ => out.push((areas, from, to)),
            }
        }
        if out.is_empty() {
            out.push((self.at(a), a, b));
        }
        out
    }

    /// The arc in parts, each inside one set of areas, cut where it crosses an area's edge:
    /// each part is still an exact arc.
    fn split_arc(&self, arc: &ArcCore) -> Vec<(Vec<Uuid>, ArcCore)> {
        let (l, h) = arc.bounds();
        let lo = [l[0].floor() as i64, l[1].floor() as i64];
        let hi = [h[0].ceil() as i64, h[1].ceil() as i64];
        let mut cuts = vec![0.0, 1.0];
        for region in self
            .regions
            .iter()
            .filter(|r| poly::boxes_within(r.bounds, (lo, hi), 0))
        {
            for ring in region.area.iter().flatten() {
                for i in 0..ring.len() {
                    let (c, d) = (ring[i], ring[(i + 1) % ring.len()]);
                    let f = |q: &i_overlay::i_float::int::point::IntPoint<i64>| {
                        [q.x as f64, q.y as f64]
                    };
                    cuts.extend(arc.crossings(f(&c), f(&d)).into_iter().map(|(_, s)| s));
                }
            }
        }
        cuts.sort_by(f64::total_cmp);
        cuts.dedup_by(|x, y| (*x - *y).abs() < 1e-12);
        let at = |t: f64| {
            let q = arc.at(t);
            Point::new(Nm(q[0].round() as i64), Nm(q[1].round() as i64))
        };
        let mut out: Vec<(Vec<Uuid>, f64, f64)> = Vec::new();
        for w in cuts.windows(2) {
            let areas = self.at(at((w[0] + w[1]) / 2.0));
            match out.last_mut() {
                Some(last) if last.0 == areas => last.2 = w[1],
                _ => out.push((areas, w[0], w[1])),
            }
        }
        out.into_iter()
            .map(|(areas, t0, t1)| (areas, arc.part(t0, t1)))
            .collect()
    }

    /// `shape` in parts, each inside one set of areas (highest rank first), in the order
    /// the sets are first met. Without an area near it, the whole shape outside.
    pub(crate) fn split_shape(&self, shape: &Shape) -> Vec<(Vec<Uuid>, Shape)> {
        if !self.near(shape.bounds(), 0) {
            return vec![(Vec::new(), shape.clone())];
        }
        let mut parts: Vec<(Vec<Uuid>, Shape)> = Vec::new();
        let mut add =
            |areas: Vec<Uuid>, prim: Prim| match parts.iter_mut().find(|(a, _)| *a == areas) {
                Some((_, shape)) => shape.prims.push(prim),
                None => parts.push((areas, Shape { prims: vec![prim] })),
            };
        for prim in &shape.prims {
            match &prim.core {
                Core::Seg(a, b) => {
                    for (areas, from, to) in self.split_segment(point(*a), point(*b)) {
                        add(
                            areas,
                            Prim {
                                core: Core::Seg(p(from), p(to)),
                                radius: prim.radius,
                            },
                        );
                    }
                }
                Core::Poly(points) => {
                    for (areas, ring) in self.clip(points) {
                        add(
                            areas,
                            Prim {
                                core: Core::Poly(ring),
                                radius: prim.radius,
                            },
                        );
                    }
                }
                Core::Arc(arc) => {
                    for (areas, part) in self.split_arc(arc) {
                        add(
                            areas,
                            Prim {
                                core: Core::Arc(part),
                                radius: prim.radius,
                            },
                        );
                    }
                }
            }
        }
        parts
    }

    /// A polygon clipped into the areas' cells, each piece as convex polygons (a piece
    /// round an area wholly inside the polygon has a hole, and a cell need not be convex).
    fn clip(&self, points: &[P]) -> Vec<(Vec<Uuid>, Vec<P>)> {
        let lo = [
            points.iter().map(|p| p[0]).min().unwrap_or(0),
            points.iter().map(|p| p[1]).min().unwrap_or(0),
        ];
        let hi = [
            points.iter().map(|p| p[0]).max().unwrap_or(0),
            points.iter().map(|p| p[1]).max().unwrap_or(0),
        ];
        if !self.near((lo, hi), 0) {
            return vec![(Vec::new(), points.to_vec())];
        }
        let subject = poly::polygon(points.iter().map(|q| poly::ip(*q)).collect());
        let mut out = Vec::new();
        for (areas, cell) in self.cells((lo, hi)) {
            for piece in poly::intersection(&subject, &cell) {
                out.extend(convex(piece).into_iter().map(|r| (areas.clone(), r)));
            }
        }
        out
    }

    /// The box `lo`–`hi` cut into cells, each inside one set of the areas (highest rank
    /// first) and outside the others; empty cells are left out.
    pub(crate) fn cells(&self, (lo, hi): (P, P)) -> Vec<(Vec<Uuid>, Area)> {
        let rect: Contour = [
            [lo[0], lo[1]],
            [hi[0], lo[1]],
            [hi[0], hi[1]],
            [lo[0], hi[1]],
        ]
        .into_iter()
        .map(poly::ip)
        .collect();
        let mut cells = vec![(Vec::new(), poly::polygon(rect))];
        for region in self
            .regions
            .iter()
            .filter(|r| poly::boxes_within(r.bounds, (lo, hi), 0))
        {
            let mut next = Vec::new();
            for (areas, cell) in cells {
                let inside = poly::intersection(&cell, &region.area);
                let outside = poly::difference(&cell, &region.area);
                if !inside.is_empty() {
                    let mut with: Vec<Uuid> = areas.clone();
                    with.push(region.uuid);
                    next.push((with, inside));
                }
                if !outside.is_empty() {
                    next.push((areas, outside));
                }
            }
            cells = next;
        }
        cells
    }
}

/// A Track's middle along its length.
pub(crate) fn middle(track: &Track) -> Point {
    match track.geometry {
        TrackGeometry::Line { from, to } => Point::new(
            Nm(from.x.0 + (to.x.0 - from.x.0) / 2),
            Nm(from.y.0 + (to.y.0 - from.y.0) / 2),
        ),
        geometry => geometry.arc().map_or(geometry.ends().0, |arc| {
            let q = arc.at(0.5);
            Point::new(Nm(q[0].round() as i64), Nm(q[1].round() as i64))
        }),
    }
}

/// The areas in both `a` and `b`, in `a`'s order (both are highest rank first).
pub fn common(a: &[Uuid], b: &[Uuid]) -> Vec<Uuid> {
    a.iter().copied().filter(|id| b.contains(id)).collect()
}

/// `piece` (an outline and its holes) as convex polygons covering the same ground, as
/// copper polygons must be: itself when it is convex and has no hole, else its triangles.
fn convex(piece: Vec<Contour>) -> Vec<Vec<P>> {
    use i_triangle::int::triangulatable::IntTriangulatable;
    let ring = |c: &Contour| c.iter().map(|q| [q.x, q.y]).collect::<Vec<P>>();
    if piece.len() == 1 && is_convex(&ring(&piece[0])) {
        return vec![ring(&piece[0])];
    }
    let triangulation = piece.triangulate().into_triangulation::<u32>();
    let points = triangulation.points;
    triangulation
        .indices
        .chunks_exact(3)
        .map(|t| {
            t.iter()
                .map(|i| [points[*i as usize].x, points[*i as usize].y])
                .collect()
        })
        .collect()
}

/// Whether `ring` turns the same way at every corner.
fn is_convex(ring: &[P]) -> bool {
    let n = ring.len();
    let (mut pos, mut neg) = (false, false);
    for i in 0..n {
        let (a, b, c) = (ring[i], ring[(i + 1) % n], ring[(i + 2) % n]);
        let cross = i128::from(b[0] - a[0]) * i128::from(c[1] - b[1])
            - i128::from(b[1] - a[1]) * i128::from(c[0] - b[0]);
        pos |= cross > 0;
        neg |= cross < 0;
    }
    !(pos && neg)
}

/// Where along `a`–`b` (0 to 1, ends left out) it crosses the edge `c`–`d`.
fn crossing(a: Point, b: Point, c: P, d: P) -> Option<f64> {
    let (ax, ay) = (a.x.0 as f64, a.y.0 as f64);
    let (rx, ry) = (b.x.0 as f64 - ax, b.y.0 as f64 - ay);
    let (cx, cy) = (c[0] as f64, c[1] as f64);
    let (sx, sy) = (d[0] as f64 - cx, d[1] as f64 - cy);
    let denominator = rx * sy - ry * sx;
    if denominator.abs() < f64::EPSILON {
        return None;
    }
    let (qx, qy) = (cx - ax, cy - ay);
    let t = (qx * sy - qy * sx) / denominator;
    let u = (qx * ry - qy * rx) / denominator;
    ((0.0..=1.0).contains(&u) && t > 0.0 && t < 1.0).then_some(t)
}

fn lerp(a: Point, b: Point, t: f64) -> Point {
    let at = |x: Nm, y: Nm| Nm((x.0 as f64 + (y.0 - x.0) as f64 * t).round() as i64);
    Point::new(at(a.x, b.x), at(a.y, b.y))
}

fn point(q: P) -> Point {
    Point::new(Nm(q[0]), Nm(q[1]))
}

fn p(q: Point) -> P {
    [q.x.0, q.y.0]
}
