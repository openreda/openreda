//! A letter as a cell of signed distances to its outline, and whether that cell still
//! holds the whole letter.

/// Texels to a capital height.
pub(crate) const CELL_TEXELS: f32 = 96.0;
/// Texels round a letter's box.
pub(crate) const CELL_PAD: u32 = 5;
/// The furthest distance a cell tells apart, in texels.
pub(crate) const CELL_SPREAD: f32 = 4.0;

/// A letter's distances: over 127.5 inside the ink. The first row is the lowest.
#[derive(Debug, PartialEq)]
pub(crate) struct Cell {
    pub width: u32,
    pub height: u32,
    pub texels: Vec<u8>,
    /// Where the first texel's centre is, in capital heights.
    origin: [f32; 2],
}

/// Whether `p` is in the ink.
fn inside(edges: &[[f32; 4]], [x, y]: [f32; 2]) -> bool {
    let mut winding = 0;
    for &[ax, ay, bx, by] in edges {
        if (ay <= y) != (by <= y) && ax + (y - ay) / (by - ay) * (bx - ax) > x {
            winding += if by > ay { 1 } else { -1 };
        }
    }
    winding != 0
}

/// How far `p` is from the nearest edge, no further than `reach`.
fn distance(edges: &[[f32; 4]], [x, y]: [f32; 2], reach: f32) -> f32 {
    let mut nearest = reach * reach;
    for &[ax, ay, bx, by] in edges {
        if x < ax.min(bx) - reach
            || x > ax.max(bx) + reach
            || y < ay.min(by) - reach
            || y > ay.max(by) + reach
        {
            continue;
        }
        let (dx, dy) = (bx - ax, by - ay);
        let long = dx * dx + dy * dy;
        let t = match long > 0.0 {
            true => (((x - ax) * dx + (y - ay) * dy) / long).clamp(0.0, 1.0),
            false => 0.0,
        };
        let (ex, ey) = (x - ax - t * dx, y - ay - t * dy);
        nearest = nearest.min(ex * ex + ey * ey);
    }
    nearest.sqrt()
}

impl Cell {
    /// The cell of the letter with `edges` in the box `bounds`, or `None` when it would lose
    /// a thin stroke, close a narrow gap or fill a small hole.
    pub fn faithful(edges: &[[f32; 4]], bounds: [f32; 4]) -> Option<Cell> {
        let cell = Cell::new(edges, bounds);
        (cell.follows(edges) && cell.keeps_pieces(edges)).then_some(cell)
    }

    fn new(edges: &[[f32; 4]], [left, bottom, right, top]: [f32; 4]) -> Cell {
        let texels = |v: f32| (v * CELL_TEXELS).ceil() as u32 + 2 * CELL_PAD;
        let (width, height) = (texels(right - left), texels(top - bottom));
        let first = |v: f32| v + (0.5 - CELL_PAD as f32) / CELL_TEXELS;
        let origin = [first(left), first(bottom)];
        let reach = CELL_SPREAD / CELL_TEXELS;
        let mut out = Vec::with_capacity((width * height) as usize);
        for row in 0..height {
            for column in 0..width {
                let p = [
                    origin[0] + column as f32 / CELL_TEXELS,
                    origin[1] + row as f32 / CELL_TEXELS,
                ];
                let d = distance(edges, p, reach) / reach;
                let signed = if inside(edges, p) { d } else { -d };
                out.push(((0.5 + 0.5 * signed) * 255.0).round() as u8);
            }
        }
        Cell {
            width,
            height,
            texels: out,
            origin,
        }
    }

    /// Whether the cell, read between its texels as the 3D pass reads it, has ink at `p`.
    fn ink(&self, p: [f32; 2]) -> bool {
        let at = |i: usize, most: u32| {
            let t = ((p[i] - self.origin[i]) * CELL_TEXELS).clamp(0.0, (most - 1) as f32);
            let first = (t as u32).min(most - 2);
            (first, t - first as f32)
        };
        let ((x, fx), (y, fy)) = (at(0, self.width), at(1, self.height));
        let texel = |x: u32, y: u32| f32::from(self.texels[(y * self.width + x) as usize]);
        let row = |y: u32| texel(x, y) + (texel(x + 1, y) - texel(x, y)) * fx;
        row(y) + (row(y + 1) - row(y)) * fy > 127.5
    }

    /// Whether there is both ink and none within three texels of every part of the outline: a
    /// sharp corner is rounded by one or two, while a lost stroke has no ink anywhere near.
    fn follows(&self, edges: &[[f32; 4]]) -> bool {
        let step = 1.0 / CELL_TEXELS;
        let near: Vec<[f32; 2]> = (0..8)
            .map(|i| (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos())
            .flat_map(|(s, c)| [0.5, 1.0, 2.0, 3.0].map(|r| [c * r * step, s * r * step]))
            .collect();
        edges.iter().all(|&[ax, ay, bx, by]| {
            let long = (bx - ax).hypot(by - ay);
            let steps = (2.0 * long / step).ceil().max(1.0) as usize;
            (0..steps).all(|i| {
                let t = i as f32 / steps as f32;
                let p = [ax + (bx - ax) * t, ay + (by - ay) * t];
                let ink = |d: &[f32; 2]| self.ink([p[0] + d[0], p[1] + d[1]]);
                near.iter().any(ink) && !near.iter().all(ink)
            })
        })
    }

    /// Whether the cell's ink falls into as many pieces, with as many holes, as the letter.
    fn keeps_pieces(&self, edges: &[[f32; 4]]) -> bool {
        // Four points a texel, on none of its lines.
        let (columns, rows) = (2 * self.width as usize, 2 * self.height as usize);
        let count = |ink: &dyn Fn([f32; 2]) -> bool| {
            let points: Vec<bool> = (0..rows * columns)
                .map(|i| {
                    let at =
                        |k: usize, i: usize| self.origin[k] + (i as f32 / 2.0 - 0.27) / CELL_TEXELS;
                    ink([at(0, i % columns), at(1, i / columns)])
                })
                .collect();
            pieces(&points, columns)
        };
        count(&|p| self.ink(p)) == count(&|p| inside(edges, p))
    }
}

/// How many connected pieces the points that are set fall into, and those that aren't. Ink
/// joins across corners, so what is between doesn't.
fn pieces(points: &[bool], columns: usize) -> [usize; 2] {
    let mut seen = vec![false; points.len()];
    let mut found = [0; 2];
    let mut open = Vec::new();
    for start in 0..points.len() {
        if seen[start] {
            continue;
        }
        let set = points[start];
        seen[start] = true;
        open.push(start);
        let mut size = 0;
        while let Some(i) = open.pop() {
            size += 1;
            let (x, y) = ((i % columns) as isize, (i / columns) as isize);
            for (dx, dy) in [
                (1, 0),
                (-1, 0),
                (0, 1),
                (0, -1),
                (1, 1),
                (1, -1),
                (-1, 1),
                (-1, -1),
            ] {
                let (nx, ny) = (x + dx, y + dy);
                if (!set && dx != 0 && dy != 0) || nx < 0 || ny < 0 || nx >= columns as isize {
                    continue;
                }
                let next = ny as usize * columns + nx as usize;
                if next < points.len() && !seen[next] && points[next] == set {
                    seen[next] = true;
                    open.push(next);
                }
            }
        }
        // Less than a texel is what the points make of a sharp notch.
        found[usize::from(!set)] += usize::from(size >= 4);
    }
    found
}
