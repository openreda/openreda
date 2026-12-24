//! Bounding volume hierarchies for the rays the 3D pass traces (shadows, ambient
//! occlusion), without a GPU: a [`MeshTree`]
//! over the triangles of one mesh in its own coordinates, and a [`SceneTree`] over placed
//! copies. A mesh's tree depends on nothing but the mesh, so its copies share it and a moved
//! copy only changes the scene's.
//!
//! Trees are walked without a stack: nodes lie in depth-first order, so a hit goes on to the
//! next node and a miss to the node's `skip`. Both are written out as records of four 32-bit
//! words, which the shader (`gpu/shadow.wgsl`) reads from an integer texture.

/// Four words, as one texel holds them.
pub(crate) type Record = [u32; 4];

/// A placed copy's 3 × 4 transform, rows of rotation and translation.
pub(crate) type Rows = [[f32; 4]; 3];

/// How many triangles a leaf holds at most.
const LEAF: usize = 4;
/// How many places a split is tried at along an axis.
const BINS: usize = 12;
/// Past this depth a node is halved by count, so no input makes a tree deep.
const DEEP: usize = 40;

/// An axis-aligned box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Box3 {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Box3 {
    pub const EMPTY: Box3 = Box3 {
        min: [f32::INFINITY; 3],
        max: [f32::NEG_INFINITY; 3],
    };

    pub fn with(self, p: [f32; 3]) -> Box3 {
        Box3 {
            min: [0, 1, 2].map(|i| self.min[i].min(p[i])),
            max: [0, 1, 2].map(|i| self.max[i].max(p[i])),
        }
    }

    pub fn union(self, other: Box3) -> Box3 {
        // Not corner by corner: those of an empty box are infinitely far out.
        Box3 {
            min: [0, 1, 2].map(|i| self.min[i].min(other.min[i])),
            max: [0, 1, 2].map(|i| self.max[i].max(other.max[i])),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.min[0] > self.max[0]
    }

    pub fn corners(&self) -> [[f32; 3]; 8] {
        std::array::from_fn(|n| {
            [0, 1, 2].map(|i| match n >> i & 1 {
                0 => self.min[i],
                _ => self.max[i],
            })
        })
    }

    /// The box around this one placed by `rows`.
    pub fn placed(&self, rows: &Rows) -> Box3 {
        if self.is_empty() {
            return Box3::EMPTY;
        }
        (self.corners().iter()).fold(Box3::EMPTY, |b, c| b.with(place(rows, *c)))
    }

    fn centre(&self) -> [f32; 3] {
        [0, 1, 2].map(|i| 0.5 * (self.min[i] + self.max[i]))
    }

    fn area(&self) -> f32 {
        if self.is_empty() {
            return 0.0;
        }
        let [x, y, z] = [0, 1, 2].map(|i| self.max[i] - self.min[i]);
        x * y + y * z + z * x
    }
}

fn place(rows: &Rows, p: [f32; 3]) -> [f32; 3] {
    rows.map(|r| r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3])
}

/// One node: its box, where to go on when a ray misses it, and for a leaf the run of items
/// it holds.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Node {
    bounds: Box3,
    skip: u32,
    /// The first item and how many; none of them for an inner node.
    first: u32,
    count: u32,
}

impl Node {
    /// The lower corner and `skip`, then the upper corner and the run: 0 for an inner node,
    /// else 1 more than 4 × `first` + `count` − 1.
    fn records(&self) -> [Record; 2] {
        let [a, b, c] = self.bounds.min.map(f32::to_bits);
        let [d, e, f] = self.bounds.max.map(f32::to_bits);
        let run = match self.count {
            0 => 0,
            count => 4 * self.first + count,
        };
        [[a, b, c, self.skip], [d, e, f, run]]
    }
}

/// The nodes over items with `boxes`, up to `leaf` (4 at most) a leaf, and the items in the
/// order the leaves hold them.
fn grow(boxes: &[Box3], leaf: usize) -> (Vec<Node>, Vec<u32>) {
    let mut order: Vec<u32> = (0..boxes.len() as u32).collect();
    let mut nodes = Vec::with_capacity(boxes.len());
    if !boxes.is_empty() {
        let end = order.len();
        split(boxes, &mut order, 0..end, leaf, 0, &mut nodes);
    }
    (nodes, order)
}

fn split(
    boxes: &[Box3],
    order: &mut [u32],
    range: std::ops::Range<usize>,
    leaf: usize,
    depth: usize,
    nodes: &mut Vec<Node>,
) {
    let items = &mut order[range.clone()];
    let bounds = (items.iter()).fold(Box3::EMPTY, |b, i| b.union(boxes[*i as usize]));
    let at = nodes.len();
    let small = items.len() <= leaf;
    nodes.push(Node {
        bounds,
        skip: 0,
        first: if small { range.start as u32 } else { 0 },
        count: if small { items.len() as u32 } else { 0 },
    });
    if !small {
        let middle = range.start + part(boxes, items, depth);
        split(boxes, order, range.start..middle, leaf, depth + 1, nodes);
        split(boxes, order, middle..range.end, leaf, depth + 1, nodes);
    }
    nodes[at].skip = nodes.len() as u32;
}

/// Sorts `items` into two groups that rays tell apart cheaply, and says where the second
/// starts: neither is empty.
fn part(boxes: &[Box3], items: &mut [u32], depth: usize) -> usize {
    let centre = |i: u32| boxes[i as usize].centre();
    let centres = (items.iter()).fold(Box3::EMPTY, |b, i| b.with(centre(*i)));
    let size = [0, 1, 2].map(|i| centres.max[i] - centres.min[i]);
    let longest = (0..3)
        .max_by(|a, b| size[*a].total_cmp(&size[*b]))
        .expect("three axes");
    let half = items.len() / 2;
    let halves = |items: &mut [u32]| {
        items.select_nth_unstable_by(half, |a, b| {
            (centre(*a)[longest].total_cmp(&centre(*b)[longest])).then(a.cmp(b))
        });
        half
    };
    // Boxes about one point, or coordinates that are no numbers, only split by count.
    if depth >= DEEP || !size[longest].is_finite() || size[longest] <= 0.0 {
        return halves(items);
    }
    let mut best: Option<(f32, usize, usize)> = None;
    let bin = |axis: usize, i: u32| {
        let along = (centre(i)[axis] - centres.min[axis]) / size[axis];
        ((along * BINS as f32) as usize).min(BINS - 1)
    };
    for axis in (0..3).filter(|a| size[*a] > 0.0) {
        let mut bins = [(Box3::EMPTY, 0usize); BINS];
        for &i in items.iter() {
            let (bounds, count) = &mut bins[bin(axis, i)];
            *bounds = bounds.union(boxes[i as usize]);
            *count += 1;
        }
        // What lies above each cut, then a sweep from below.
        let mut above = [(Box3::EMPTY, 0usize); BINS];
        for k in (0..BINS - 1).rev() {
            let (bounds, count) = bins[k + 1];
            above[k] = (above[k + 1].0.union(bounds), above[k + 1].1 + count);
        }
        let mut below = (Box3::EMPTY, 0usize);
        for k in 0..BINS - 1 {
            below = (below.0.union(bins[k].0), below.1 + bins[k].1);
            if below.1 == 0 || above[k].1 == 0 {
                continue;
            }
            let cost = below.0.area() * below.1 as f32 + above[k].0.area() * above[k].1 as f32;
            if best.is_none_or(|(least, ..)| cost < least) {
                best = Some((cost, axis, k));
            }
        }
    }
    let Some((_, axis, cut)) = best else {
        return halves(items);
    };
    // Keeps the order within each group, so a tree is the same on every machine.
    let (low, high): (Vec<u32>, Vec<u32>) = items.iter().partition(|i| bin(axis, **i) <= cut);
    items[..low.len()].copy_from_slice(&low);
    items[low.len()..].copy_from_slice(&high);
    low.len()
}

/// The tree over one mesh's triangles.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshTree {
    bounds: Box3,
    nodes: Vec<Node>,
    /// Three corners each, in the order the leaves hold them, and the surface region.
    triangles: Vec<([[f32; 3]; 3], u16)>,
}

impl MeshTree {
    /// The tree of a triangle list: three `indices` into `positions` a triangle, and each
    /// vertex's surface region (none when all are region 0). A triangle with a corner that
    /// is not there is left out; an upload refuses such a mesh.
    pub fn new(positions: &[[f32; 3]], indices: &[u32], regions: &[u16]) -> MeshTree {
        let triangles: Vec<([[f32; 3]; 3], u16)> = (indices.chunks_exact(3))
            .filter_map(|t| {
                let corner = |i: usize| positions.get(t[i] as usize).copied();
                let region = regions.get(t[0] as usize).copied().unwrap_or(0);
                Some(([corner(0)?, corner(1)?, corner(2)?], region))
            })
            .collect();
        let boxes: Vec<Box3> = (triangles.iter())
            .map(|(corners, _)| corners.iter().fold(Box3::EMPTY, |b, p| b.with(*p)))
            .collect();
        let (nodes, order) = grow(&boxes, LEAF);
        MeshTree {
            bounds: nodes.first().map_or(Box3::EMPTY, |n| n.bounds),
            nodes,
            triangles: order.iter().map(|i| triangles[*i as usize]).collect(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// How many records it takes.
    pub(crate) fn len(&self) -> usize {
        2 * self.nodes.len() + 3 * self.triangles.len()
    }

    /// Appends the nodes, then the triangles: a corner with the region, and the two edges
    /// from it.
    pub(crate) fn write(&self, out: &mut Vec<Record>) {
        out.extend(self.nodes.iter().flat_map(Node::records));
        for ([a, b, c], region) in &self.triangles {
            let edge = |p: &[f32; 3]| [0, 1, 2].map(|i| (p[i] - a[i]).to_bits());
            let ([ax, ay, az], [bx, by, bz], [cx, cy, cz]) =
                (a.map(f32::to_bits), edge(b), edge(c));
            out.push([ax, ay, az, u32::from(*region)]);
            out.push([bx, by, bz, 0]);
            out.push([cx, cy, cz, 0]);
        }
    }
}

/// One placed copy that casts.
pub(crate) struct Caster<'a> {
    pub tree: &'a MeshTree,
    pub rows: Rows,
    /// The slot of its region 0's material.
    pub first_material: u32,
}

/// Everything rays are traced against: a tree over the placed copies, and each distinct
/// mesh's own tree once.
pub(crate) struct SceneTree;

impl SceneTree {
    /// The records of `casters`: how many nodes the scene has, those nodes, four records a
    /// copy (the rows taking the board's coordinates to the mesh's, then where the mesh's
    /// nodes and triangles start, how many nodes, and its first material), then the meshes.
    /// Which side of a triangle is outside is told in the mesh's own coordinates, so a
    /// mirrored copy is like any other. A copy squashed flat casts nothing.
    pub fn records(casters: &[Caster]) -> Vec<Record> {
        let casters: Vec<(&Caster, Rows)> = (casters.iter())
            .filter(|c| !c.tree.is_empty())
            .filter_map(|c| Some((c, inverse(&c.rows)?)))
            .collect();
        let boxes: Vec<Box3> = (casters.iter())
            .map(|(c, _)| c.tree.bounds.placed(&c.rows))
            .collect();
        let (nodes, order) = grow(&boxes, 1);
        let mut meshes: Vec<(&MeshTree, u32)> = Vec::new();
        let mut index = std::collections::HashMap::new();
        let mut next = 1 + 2 * nodes.len() + 4 * casters.len();
        let mut out: Vec<Record> = vec![[nodes.len() as u32, 0, 0, 0]];
        out.extend(nodes.iter().flat_map(Node::records));
        for i in order {
            let (caster, rows) = &casters[i as usize];
            let start = *index
                .entry(std::ptr::from_ref(caster.tree))
                .or_insert_with(|| {
                    let start = next as u32;
                    meshes.push((caster.tree, start));
                    next += caster.tree.len();
                    start
                });
            out.extend(rows.map(|r| r.map(f32::to_bits)));
            let count = caster.tree.nodes.len() as u32;
            out.push([start, start + 2 * count, count, caster.first_material]);
        }
        out.reserve(next - out.len());
        for (tree, start) in meshes {
            debug_assert_eq!(out.len(), start as usize);
            tree.write(&mut out);
        }
        out
    }
}

/// The transform undoing `rows`; `None` when it flattens space.
fn inverse(rows: &Rows) -> Option<Rows> {
    let m = rows.map(|r| r.map(f64::from));
    let cofactor = |r: usize, c: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let det: f64 = (0..3).map(|c| m[0][c] * cofactor(0, c)).sum();
    if !det.is_normal() {
        return None;
    }
    let linear: [[f64; 3]; 3] =
        std::array::from_fn(|r| std::array::from_fn(|c| cofactor(c, r) / det));
    Some(linear.map(|r| {
        let back = -(r[0] * m[0][3] + r[1] * m[1][3] + r[2] * m[2][3]);
        [r[0], r[1], r[2], back].map(|v| v as f32)
    }))
}
