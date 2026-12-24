//! What Measure Clearance picks, and the shortest span
//! between the meshes of two [`Solid`]s, each a Body or the board. The meshes are measured
//! only for an imported Model; [`mechanical`](crate::mechanical) measures the rest.
//!
//! Each solid's triangles go into a box tree, and the two trees are walked together,
//! nearest boxes first, leaving out every pair of boxes farther apart than the best span
//! found so far, so a Body of thousands of triangles over the board is measured in a
//! click.

mod closest;

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use reda_model::Uuid;

use crate::missing::Missing;
use crate::pick::Ray;
use crate::scene::{Bounds3, Scene, SceneMesh, Source};
use crate::show::Show;
use crate::snap::Span;
use closest::{P, Triangle};

/// What Measure Clearance takes: one Body of a placed Footprint, or the board, with every mesh of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Solid {
    /// [`Source::Body`] or [`Source::Board`].
    pub source: Source,
    /// The placed Footprint, for a Body; `None` for the board.
    pub object: Option<Uuid>,
}

impl Solid {
    /// The solid `mesh` belongs to; `None` for a mesh that is no solid (copper, the
    /// mask, silkscreen, a Height Area).
    pub fn of(mesh: &SceneMesh) -> Option<Solid> {
        matches!(mesh.source, Source::Body(_) | Source::Board).then_some(Solid {
            source: mesh.source,
            object: mesh.object,
        })
    }

    pub(crate) fn has(&self, mesh: &SceneMesh) -> bool {
        mesh.source == self.source && mesh.object == self.object
    }
}

/// What Measure Clearance finds under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target<'s> {
    Solid(Solid),
    /// A Component nothing is drawn of: it has no surface to measure to, and the board
    /// under it is not what the pointer is on.
    Missing(&'s Missing),
}

impl Scene {
    /// What `ray` meets first, of the solids drawn with `show` and the Components whose
    /// Models are missing. A Body in front of a missing one still takes the ray.
    pub fn target_at(&self, ray: &Ray, show: &Show) -> Option<Target<'_>> {
        let solid = self.solid_at(ray, show);
        if show.bodies.on
            && solid.is_none_or(|s| s.object.is_none())
            && let Some(missing) = self.missing_at(ray)
        {
            return Some(Target::Missing(missing));
        }
        solid.map(Target::Solid)
    }

    /// The solid `ray` meets first, of those drawn with `show`. Nothing else takes the
    /// ray or stops it, so a ray through the mask, copper or silkscreen reaches the
    /// board under them. `None` when it meets no solid.
    pub fn solid_at(&self, ray: &Ray, show: &Show) -> Option<Solid> {
        let hit = self.pick_where(ray, show, |m| Solid::of(m).is_some())?;
        Solid::of(&self.meshes[hit.mesh])
    }

    /// The shortest span between the meshes of `a` and `b`, from `a` to `b`: 0 long
    /// where they touch or pass through each other. `None` when either has no
    /// triangles in the Scene.
    pub(crate) fn mesh_span(&self, a: Solid, b: Solid) -> Option<Span> {
        let (ta, tb) = (Tree::of(self, a)?, Tree::of(self, b)?);
        let (_, from, to) = nearest(&ta, &tb);
        Some(Span { from, to })
    }
}

/// Triangles in a box tree: each node holds a run of `triangles`, split in two along the
/// longest side of its box until a run is short.
struct Tree {
    triangles: Vec<Triangle>,
    nodes: Vec<Node>,
}

struct Node {
    bounds: Bounds3,
    /// The run of triangles under it.
    start: usize,
    end: usize,
    /// Its two halves, `None` for a leaf.
    halves: Option<(usize, usize)>,
}

/// The most triangles a leaf holds.
const LEAF: usize = 4;

impl Tree {
    fn of(scene: &Scene, solid: Solid) -> Option<Tree> {
        let mut triangles = Vec::new();
        for m in scene.meshes.iter().filter(|m| solid.has(m)) {
            let p = |i: u32| {
                m.transform
                    .apply(m.mesh.positions[i as usize].map(f64::from))
            };
            triangles.extend((m.mesh.indices.chunks_exact(3)).map(|t| [p(t[0]), p(t[1]), p(t[2])]));
        }
        if triangles.is_empty() {
            return None;
        }
        let mut tree = Tree {
            triangles,
            nodes: Vec::new(),
        };
        tree.split(0, tree.triangles.len());
        Some(tree)
    }

    /// Adds the node over triangles `start..end`, and those under it; returns its index.
    fn split(&mut self, start: usize, end: usize) -> usize {
        let bounds = (self.triangles[start..end].iter())
            .flatten()
            .fold(Bounds3::of_point(self.triangles[start][0]), |b, &p| {
                b.with(p)
            });
        let index = self.nodes.len();
        self.nodes.push(Node {
            bounds,
            start,
            end,
            halves: None,
        });
        if end - start > LEAF {
            let size = [0, 1, 2].map(|i| bounds.max[i] - bounds.min[i]);
            let axis = (0..3)
                .max_by(|&i, &j| size[i].total_cmp(&size[j]))
                .unwrap_or(0);
            let centre = |t: &Triangle| t[0][axis] + t[1][axis] + t[2][axis];
            let middle = (start + end) / 2;
            self.triangles[start..end]
                .select_nth_unstable_by(middle - start, |a, b| centre(a).total_cmp(&centre(b)));
            let low = self.split(start, middle);
            let high = self.split(middle, end);
            self.nodes[index].halves = Some((low, high));
        }
        index
    }
}

/// Two nodes to look into, and the least their triangles can be apart (squared).
struct Pair {
    least: f64,
    a: usize,
    b: usize,
}

impl PartialEq for Pair {
    fn eq(&self, other: &Self) -> bool {
        self.least == other.least
    }
}

impl Eq for Pair {}

impl PartialOrd for Pair {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Pair {
    /// The nearest pair first out of a [`BinaryHeap`], a max-heap.
    fn cmp(&self, other: &Self) -> Ordering {
        other.least.total_cmp(&self.least)
    }
}

/// How far apart, squared, boxes `a` and `b` are at least.
fn apart(a: &Bounds3, b: &Bounds3) -> f64 {
    (0..3)
        .map(|i| {
            (a.min[i] - b.max[i])
                .max(b.min[i] - a.max[i])
                .max(0.0)
                .powi(2)
        })
        .sum()
}

/// The nearest points of the triangles of `a` and `b`, and how far apart they are
/// squared.
fn nearest(a: &Tree, b: &Tree) -> (f64, P, P) {
    let mut best = (f64::INFINITY, a.triangles[0][0], b.triangles[0][0]);
    let mut queue = BinaryHeap::new();
    queue.push(Pair {
        least: apart(&a.nodes[0].bounds, &b.nodes[0].bounds),
        a: 0,
        b: 0,
    });
    while let Some(Pair { least, a: i, b: j }) = queue.pop() {
        if least >= best.0 {
            break;
        }
        let (na, nb) = (&a.nodes[i], &b.nodes[j]);
        let span = |n: &Node| {
            let d = closest::squared(n.bounds.min, n.bounds.max);
            (n.halves.is_some(), d)
        };
        // Open the bigger of two boxes, or the one that is not a leaf.
        let open_a = match (span(na), span(nb)) {
            ((false, _), (false, _)) => {
                for ta in &a.triangles[na.start..na.end] {
                    for tb in &b.triangles[nb.start..nb.end] {
                        let found = closest::triangles(ta, tb);
                        if found.0 < best.0 {
                            best = found;
                        }
                    }
                }
                if best.0 == 0.0 {
                    break;
                }
                continue;
            }
            ((true, da), (true, db)) => da >= db,
            ((open, _), _) => open,
        };
        let (halves, other) = match open_a {
            true => (na.halves, j),
            false => (nb.halves, i),
        };
        let Some((low, high)) = halves else {
            continue;
        };
        for half in [low, high] {
            let (x, y) = if open_a { (half, other) } else { (other, half) };
            let least = apart(&a.nodes[x].bounds, &b.nodes[y].bounds);
            if least < best.0 {
                queue.push(Pair { least, a: x, b: y });
            }
        }
    }
    best
}
