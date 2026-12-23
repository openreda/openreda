//! The exact clearance test: the measure DRC uses, at the real clearance.
//!
//! Hulls only guide the walk. Whether two items collide is decided here, on their copper
//! as [`reda_geom::grown::Shape`]s: a Track is its chain of segments (arcs flattened as
//! DRC flattens them) grown by half its width, a Via a disc, a Pad its primitives. An
//! area (a Zone or a Keepout) is its edges plus everything inside them, less a Zone's
//! holes.

use reda_geom::grown::{Limit, Shape, TOUCH, Work};
use reda_geom::{Nm, Point};

use crate::board::{Item, ItemShape};
use crate::budget::{BOX_TESTS_PER_STEP, Budget, OutOfSteps};

/// The copper an item is measured by.
enum Copper {
    Shape(Shape),
    /// The area inside the first of `rings` and outside the others (a Zone's holes),
    /// measured by the edges of every ring and by containment.
    Area {
        edges: Shape,
        rings: Vec<Vec<Point>>,
    },
}

/// An area bounded by `rings`, the outline first.
fn area<'a>(rings: impl IntoIterator<Item = &'a Vec<Point>>) -> Copper {
    let rings: Vec<Vec<Point>> = rings.into_iter().cloned().collect();
    let prims = rings
        .iter()
        .flat_map(|ring| {
            let mut closed = ring.clone();
            closed.extend(ring.first().copied());
            Shape::chain(&closed, 0).prims
        })
        .collect();
    Copper::Area {
        edges: Shape { prims },
        rings,
    }
}

fn copper(item: &Item) -> Copper {
    match &item.shape {
        ItemShape::Track { path, width } => {
            Copper::Shape(Shape::chain(&path.flattened().0, width.0 / 2))
        }
        ItemShape::Via { at, diameter } => Copper::Shape(Shape::disc(*at, *diameter)),
        ItemShape::Pad(shape) => Copper::Shape(shape.clone()),
        ItemShape::Zone { outline, holes } => area(std::iter::once(outline).chain(holes)),
        ItemShape::Keepout { outline } => area([outline]),
    }
}

/// Whether `p` lies inside the area the closed `rings` bound (even-odd over all of them,
/// so a point in a hole is outside).
fn inside(rings: &[Vec<Point>], p: Point) -> bool {
    let (x, y) = (p.x.0 as f64, p.y.0 as f64);
    let mut inside = false;
    for ring in rings {
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            let (ax, ay, bx, by) = (a.x.0 as f64, a.y.0 as f64, b.x.0 as f64, b.y.0 as f64);
            if (ay > y) != (by > y) && x < ax + (y - ay) / (by - ay) * (bx - ax) {
                inside = !inside;
            }
        }
    }
    inside
}

/// The first corner of the area's outline.
fn first(rings: &[Vec<Point>]) -> Option<Point> {
    rings.first().and_then(|r| r.first()).copied()
}

fn core_points(shape: &Shape) -> impl Iterator<Item = Point> + '_ {
    shape
        .prims
        .iter()
        .flat_map(|prim| prim.core.points())
        .map(|c| Point::new(Nm(c[0]), Nm(c[1])))
}

/// The gap between copper and an area: negative when any of the copper is inside it or
/// the area inside the copper. Each edge a point is tested against counts as a box test.
fn area_gap(shape: &Shape, edges: &Shape, rings: &[Vec<Point>], work: &mut Work) -> f64 {
    let (d, w) = shape.distance_and_work(edges);
    add(work, w);
    if d < 0.0 {
        return d;
    }
    let ring_edges: usize = rings.iter().map(Vec::len).sum();
    let mut within = false;
    for p in core_points(shape) {
        work.boxes += ring_edges as u64;
        if inside(rings, p) {
            within = true;
            break;
        }
    }
    if !within {
        for &c in rings.iter().flatten() {
            let (d, w) = shape.distance_and_work(&Shape::disc(c, Nm::ZERO));
            add(work, w);
            if d < -TOUCH {
                within = true;
                break;
            }
        }
    }
    if within { -1.0 } else { d }
}

fn add(work: &mut Work, more: Work) {
    work.measured += more.measured;
    work.boxes += more.boxes;
}

/// The gap between the two items' copper: negative where they overlap.
pub fn gap(a: &Item, b: &Item) -> f64 {
    gap_and_work(a, b).0
}

/// [`gap`], with the work it took: the pairs of segments (and other primitives) measured
/// exactly, and the box tests that ruled the rest out.
pub fn gap_and_work(a: &Item, b: &Item) -> (f64, Work) {
    gap_within(a, b, None).expect("no limit")
}

/// [`gap_and_work`], giving up (`None`) once measuring two pieces of copper (two Tracks,
/// say) passes `limit`. An area's test is not cut short: its edges are few.
fn gap_within(a: &Item, b: &Item, limit: Option<Limit>) -> Option<(f64, Work)> {
    let mut work = Work::default();
    let d = match (copper(a), copper(b)) {
        (Copper::Shape(x), Copper::Shape(y)) => {
            let (d, w) = match limit {
                Some(limit) => x.distance_within(&y, limit)?,
                None => x.distance_and_work(&y),
            };
            add(&mut work, w);
            d
        }
        (Copper::Shape(s), Copper::Area { edges, rings })
        | (Copper::Area { edges, rings }, Copper::Shape(s)) => {
            area_gap(&s, &edges, &rings, &mut work)
        }
        (Copper::Area { edges: e, rings: o }, Copper::Area { edges: f, rings: q }) => {
            let (d, w) = e.distance_and_work(&f);
            add(&mut work, w);
            work.boxes += (o.iter().map(Vec::len).sum::<usize>()
                + q.iter().map(Vec::len).sum::<usize>()) as u64;
            let nested = first(&o).is_some_and(|p| inside(&q, p))
                || first(&q).is_some_and(|p| inside(&o, p));
            if nested { d.min(-1.0) } else { d }
        }
    };
    Some((d, work))
}

/// Whether `a` and `b` come closer than `clearance`, as DRC measures it. Touching always
/// counts, even at no clearance.
pub fn breaches(a: &Item, b: &Item, clearance: Nm) -> bool {
    too_close(gap(a, b), clearance)
}

/// [`breaches`], paid for from `budget`: a step for each pair of segments (or other
/// primitives) it measures, and a step for each [`BOX_TESTS_PER_STEP`] box tests. A test
/// that would cost more than is left stops there and fails, so even two lines of
/// thousands of segments never take much longer than the steps left.
pub fn breaches_budgeted(
    a: &Item,
    b: &Item,
    clearance: Nm,
    budget: &mut Budget,
) -> Result<bool, OutOfSteps> {
    Ok(too_close(gap_budgeted(a, b, budget)?, clearance))
}

/// [`gap`], paid for from `budget` as [`breaches_budgeted`] pays.
pub fn gap_budgeted(a: &Item, b: &Item, budget: &mut Budget) -> Result<f64, OutOfSteps> {
    let limit = Limit {
        measure: BOX_TESTS_PER_STEP,
        most: budget
            .left()
            .saturating_add(1)
            .saturating_mul(BOX_TESTS_PER_STEP),
    };
    let Some((d, work)) = gap_within(a, b, Some(limit)) else {
        return budget
            .spend(budget.left().saturating_add(1))
            .map(|()| f64::INFINITY);
    };
    budget.spend_work(work)?;
    Ok(d)
}

/// Whether copper `gap` apart breaches `clearance`, as DRC measures it.
pub fn too_close(gap: f64, clearance: Nm) -> bool {
    gap <= TOUCH || gap < clearance.0 as f64
}
