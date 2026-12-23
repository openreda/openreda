//! A Footprint's Pad layout, read from its surface-mount Pads in its own frame: the body
//! the `rows` style goes out of, the grid the `bga` style fans out, and what `auto` picks
//! for each Pad.
//!
//! - **The body** is the box round the anchors of all its Pads. A Pad's side is the edge of that box it
//!   is closest to, measured as a share of the box's half size. A Pad at a corner is on two
//!   edges and goes with its row: the edge that holds more Pads. A Pad at the centre has no
//!   side.
//! - **A row** is the Pads on one edge of the box. A two-row package has rows on two
//!   opposite edges, a quad package on all four.
//! - **A grid** has three or more rows and three or more columns of at least three Pads
//!   each, on one lattice. Its Pads are those on the lattice; missing balls are allowed.
//! - **`auto`:** a grid is `bga`; fewer than five Pads are `rows` `out`; Pads in rows along
//!   two or four sides are `rows` `alternating`. Any other Pad, such as a centre thermal
//!   Pad, takes a Via under it if the Via fits inside the Pad. "Fewer than five" goes
//!   before the rows, so the Pads of a small part all go out from its body.

use std::collections::BTreeMap;

use reda_model::Uuid;
use reda_model::geom::{Millideg, Nm, Point, rotate};

use super::{BgaDirection, Direction, PadLayout, Style};

/// A side of the body: the axis of the Footprint's frame (0 for x, 1 for y) and which way
/// is out (+1 or -1).
pub(super) type Side = (usize, i64);

/// How close two shares, or a share and an edge, count as the same.
const NEAR: f64 = 1e-9;

/// The Footprint's body in its own frame.
pub(super) struct Body {
    rotation: Millideg,
    origin: Point,
    centre: (f64, f64),
    half: (f64, f64),
    /// How many anchors lie on each edge of the box.
    on_edge: BTreeMap<Side, usize>,
}

impl Body {
    /// The box round `anchors`, taken in the frame turned by `rotation`.
    pub fn of(rotation: Millideg, anchors: impl Iterator<Item = Point>) -> Body {
        let anchors: Vec<Point> = anchors.collect();
        let origin = anchors.first().copied().unwrap_or_default();
        let mut body = Body {
            rotation,
            origin,
            centre: (0.0, 0.0),
            half: (0.0, 0.0),
            on_edge: BTreeMap::new(),
        };
        let local: Vec<(f64, f64)> = anchors.iter().map(|p| body.local(*p)).collect();
        let lo = local
            .iter()
            .fold((f64::MAX, f64::MAX), |a, p| (a.0.min(p.0), a.1.min(p.1)));
        let hi = local
            .iter()
            .fold((f64::MIN, f64::MIN), |a, p| (a.0.max(p.0), a.1.max(p.1)));
        if !local.is_empty() {
            body.centre = ((lo.0 + hi.0) / 2.0, (lo.1 + hi.1) / 2.0);
            body.half = ((hi.0 - lo.0) / 2.0, (hi.1 - lo.1) / 2.0);
        }
        for p in &local {
            let shares = body.shares(*p);
            for (axis, share) in [shares.0, shares.1].into_iter().enumerate() {
                if (share.abs() - 1.0).abs() < NEAR {
                    *body.on_edge.entry((axis, way(share))).or_default() += 1;
                }
            }
        }
        body
    }

    /// A board point in the body's frame.
    pub fn local(&self, p: Point) -> (f64, f64) {
        let (x, y) = rotate(
            p.x.0 - self.origin.x.0,
            p.y.0 - self.origin.y.0,
            -self.rotation,
        );
        (x as f64, y as f64)
    }

    /// A point of the body's frame on the board, to the nearest nanometre.
    pub fn board(&self, (x, y): (f64, f64)) -> Point {
        let (x, y) = rotate(x.round() as i64, y.round() as i64, self.rotation);
        Point::new(Nm(self.origin.x.0 + x), Nm(self.origin.y.0 + y))
    }

    /// Where a local point sits across the box on each axis, as a share of the half size:
    /// -1 and 1 are the edges.
    fn shares(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let share = |d: f64, half: f64| if half > 0.0 { d / half } else { 0.0 };
        (
            share(x - self.centre.0, self.half.0),
            share(y - self.centre.1, self.half.1),
        )
    }

    /// The side a Pad anchored at `at` is on, and where along it, in nm. A Pad at a corner
    /// is on the side whose edge holds more Pads, so it goes with its row; x when even.
    pub fn side(&self, at: Point) -> Option<(Side, i64)> {
        let (x, y) = self.local(at);
        let (sx, sy) = self.shares((x, y));
        if sx.abs() < NEAR && sy.abs() < NEAR {
            return None;
        }
        let (across_x, across_y) = ((0, way(sx)), (1, way(sy)));
        let on_x = if (sx.abs() - sy.abs()).abs() < NEAR {
            self.count(across_x) >= self.count(across_y)
        } else {
            sx.abs() > sy.abs()
        };
        Some(if on_x {
            (across_x, y.round() as i64)
        } else {
            (across_y, x.round() as i64)
        })
    }

    /// The side of a Pad on an edge of the box: in a row. `None` for a Pad inside the box.
    pub fn row(&self, at: Point) -> Option<Side> {
        let (side, _) = self.side(at)?;
        let shares = self.shares(self.local(at));
        let share = if side.0 == 0 { shares.0 } else { shares.1 };
        ((share.abs() - 1.0).abs() < NEAR).then_some(side)
    }

    fn count(&self, side: Side) -> usize {
        self.on_edge.get(&side).copied().unwrap_or(0)
    }

    /// The board direction, as a unit vector, of going `way` (+1 out, -1 in) across `side`.
    pub fn outward(&self, (axis, out): Side, way: i64) -> (f64, f64) {
        let s = (out * way) as f64;
        let (x, y) = if axis == 0 { (s, 0.0) } else { (0.0, s) };
        self.to_board_direction((x, y))
    }

    /// A direction of the body's frame on the board.
    fn to_board_direction(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let angle = (self.rotation.0 as f64 / 1000.0).to_radians();
        let (sin, cos) = angle.sin_cos();
        let (x, y) = (x * cos - y * sin, x * sin + y * cos);
        // Exact on the axes, so a Footprint at a right angle places Vias on whole nm.
        let snap = |v: f64| {
            if v.abs() < 1e-12 {
                0.0
            } else if (v.abs() - 1.0).abs() < 1e-12 {
                v.signum()
            } else {
                v
            }
        };
        (snap(x), snap(y))
    }

    /// A direction on the board in the body's frame.
    fn to_local_direction(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let angle = (-(self.rotation.0 as f64) / 1000.0).to_radians();
        let (sin, cos) = angle.sin_cos();
        (x * cos - y * sin, x * sin + y * cos)
    }
}

/// -1 below zero, else 1: a Pad on a centre line counts with the upper half.
fn way(v: f64) -> i64 {
    if v < 0.0 { -1 } else { 1 }
}

/// How far two coordinates may differ and still be one row or column: 1 µm.
const SAME: f64 = 1_000.0;

/// The Footprint's Pads on a lattice of rows and columns, in the body's frame.
pub(super) struct Grid {
    origin: (f64, f64),
    pitch: (f64, f64),
    /// Each lattice Pad's column and row.
    cells: BTreeMap<Uuid, (i64, i64)>,
    /// The lowest and highest column and row.
    lo: (i64, i64),
    hi: (i64, i64),
}

impl Grid {
    /// The grid of `pads` (each Pad and its anchor on the board), when they form one.
    pub fn of(body: &Body, pads: &[(Uuid, Point)]) -> Option<Grid> {
        let local: Vec<(Uuid, (f64, f64))> =
            pads.iter().map(|(u, p)| (*u, body.local(*p))).collect();
        // Rows are Pads sharing a y, columns Pads sharing an x; each needs three Pads.
        let rows = lines(local.iter().map(|(_, p)| p.1));
        let columns = lines(local.iter().map(|(_, p)| p.0));
        let full = |lines: &[(f64, usize)]| -> Vec<f64> {
            lines.iter().filter(|l| l.1 >= 3).map(|l| l.0).collect()
        };
        let (ys, xs) = (full(&rows), full(&columns));
        if ys.len() < 3 || xs.len() < 3 {
            return None;
        }
        let pitch = (smallest_step(&xs)?, smallest_step(&ys)?);
        let origin = (xs[0], ys[0]);
        let mut cells = BTreeMap::new();
        for (pad, (x, y)) in &local {
            let (c, r) = ((x - origin.0) / pitch.0, (y - origin.1) / pitch.1);
            let on = |n: f64, pitch: f64| (n - n.round()).abs() * pitch <= SAME;
            if on(c, pitch.0) && on(r, pitch.1) {
                cells.insert(*pad, (c.round() as i64, r.round() as i64));
            }
        }
        let lo = cells
            .values()
            .fold((i64::MAX, i64::MAX), |a, c| (a.0.min(c.0), a.1.min(c.1)));
        let hi = cells
            .values()
            .fold((i64::MIN, i64::MIN), |a, c| (a.0.max(c.0), a.1.max(c.1)));
        Some(Grid {
            origin,
            pitch,
            cells,
            lo,
            hi,
        })
    }

    /// Whether the Pad is on the lattice.
    pub fn holds(&self, pad: Uuid) -> bool {
        self.cells.contains_key(&pad)
    }

    /// How many columns and rows the lattice spans.
    pub fn size(&self) -> (u32, u32) {
        let span = |lo: i64, hi: i64| (hi - lo + 1).max(0) as u32;
        (span(self.lo.0, self.hi.0), span(self.lo.1, self.hi.1))
    }

    /// How many rows in from the grid's edge the Pad is: 0 on the outer ring.
    pub fn ring(&self, pad: Uuid) -> Option<i64> {
        let (c, r) = *self.cells.get(&pad)?;
        Some(
            (c - self.lo.0)
                .min(self.hi.0 - c)
                .min(r - self.lo.1)
                .min(self.hi.1 - r),
        )
    }

    /// Where the Pad's Via goes: centred in the gap between the four Pads on the diagonal
    /// `direction` picks, in the quadrant the Pad is in about the grid's centre lines.
    pub fn via(&self, body: &Body, pad: Uuid, direction: BgaDirection) -> Option<Point> {
        let (c, r) = *self.cells.get(&pad)?;
        // Twice the centre lines, so a grid with an odd count has whole numbers.
        let quadrant = (
            way((2 * c - self.lo.0 - self.hi.0) as f64),
            way((2 * r - self.lo.1 - self.hi.1) as f64),
        );
        let compass = |x: f64, y: f64| {
            let (x, y) = body.to_local_direction((x, y));
            (way(x), way(y))
        };
        let (dx, dy) = match direction {
            BgaDirection::AwayFromCenter => quadrant,
            BgaDirection::TowardCenter => (-quadrant.0, -quadrant.1),
            BgaDirection::NorthEast => compass(1.0, 1.0),
            BgaDirection::SouthEast => compass(1.0, -1.0),
            BgaDirection::SouthWest => compass(-1.0, -1.0),
            BgaDirection::NorthWest => compass(-1.0, 1.0),
        };
        let x = self.origin.0 + (c as f64 + dx as f64 / 2.0) * self.pitch.0;
        let y = self.origin.1 + (r as f64 + dy as f64 / 2.0) * self.pitch.1;
        Some(body.board((x, y)))
    }
}

/// The distinct values among `values` (within [`SAME`]), each with how many share it, in
/// ascending order.
fn lines(values: impl Iterator<Item = f64>) -> Vec<(f64, usize)> {
    let mut values: Vec<f64> = values.collect();
    values.sort_by(f64::total_cmp);
    let mut out: Vec<(f64, usize)> = Vec::new();
    for v in values {
        match out.last_mut() {
            Some((at, n)) if v - *at <= SAME => *n += 1,
            _ => out.push((v, 1)),
        }
    }
    out
}

/// The smallest gap between neighbouring values, ascending: the pitch.
fn smallest_step(values: &[f64]) -> Option<f64> {
    values
        .windows(2)
        .map(|w| w[1] - w[0])
        .min_by(f64::total_cmp)
        .filter(|step| *step > SAME)
}

/// How a Pad is fanned out once the style is settled for its Footprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pick {
    /// Out of the Pad across its side of the body, this way.
    Rows(Direction),
    /// To the gap of the grid.
    Bga,
    /// The Via at the Pad's centre.
    UnderPad,
    /// The Via at the Pad's centre if it fits inside the Pad, else no room.
    FitUnderPad,
    /// No way to go: no room.
    None,
}

/// A Footprint's surface-mount Pads, read once for every Pad of it a run fans out.
pub(super) struct Layout {
    pub body: Body,
    grid: Option<Grid>,
    /// Whether the Pads are in rows along two or four sides.
    in_rows: bool,
    /// How many sides hold a row of Pads.
    sides: usize,
    pads: usize,
}

impl Layout {
    /// The layout of a Footprint turned by `rotation`: its body is the box round
    /// `anchors`, every Pad's, and `pads` are its surface-mount Pads (each Pad and its
    /// anchor on the board).
    pub fn of(rotation: Millideg, anchors: &[Point], pads: &[(Uuid, Point)]) -> Layout {
        let body = Body::of(rotation, anchors.iter().copied());
        let grid = Grid::of(&body, pads);
        let mut sides: Vec<Side> = pads.iter().filter_map(|(_, at)| body.row(*at)).collect();
        sides.sort();
        sides.dedup();
        let in_rows = matches!(
            sides.as_slice(),
            [(0, -1), (0, 1)] | [(1, -1), (1, 1)] | [(0, -1), (0, 1), (1, -1), (1, 1)]
        );
        Layout {
            body,
            grid,
            in_rows,
            sides: sides.len(),
            pads: pads.len(),
        }
    }

    pub fn grid(&self) -> Option<&Grid> {
        self.grid.as_ref()
    }

    /// The layout as `auto` reads it, in the order it tests them.
    pub fn kind(&self) -> PadLayout {
        let pads = self.pads as u32;
        match &self.grid {
            Some(grid) => {
                let (columns, rows) = grid.size();
                PadLayout::Grid { rows, columns }
            }
            None if self.pads < 5 => PadLayout::Few { pads },
            None if self.in_rows => PadLayout::Rows {
                sides: self.sides as u32,
            },
            None => PadLayout::Other { pads },
        }
    }

    /// How `style` fans out the Pad anchored at `at`.
    pub fn pick(&self, style: Style, rows: Direction, pad: Uuid, at: Point) -> Pick {
        let on_grid = self.grid.as_ref().is_some_and(|g| g.holds(pad));
        match style {
            Style::Rows => Pick::Rows(rows),
            Style::UnderPad => Pick::UnderPad,
            Style::Bga if on_grid => Pick::Bga,
            Style::Bga => Pick::None,
            Style::Auto if self.grid.is_some() => {
                if on_grid {
                    Pick::Bga
                } else {
                    Pick::FitUnderPad
                }
            }
            Style::Auto if self.pads < 5 && self.body.side(at).is_some() => {
                Pick::Rows(Direction::Out)
            }
            Style::Auto if self.in_rows && self.body.row(at).is_some() => {
                Pick::Rows(Direction::Alternating)
            }
            Style::Auto => Pick::FitUnderPad,
        }
    }
}
