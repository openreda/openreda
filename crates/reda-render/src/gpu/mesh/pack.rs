//! How meshes are laid out in buffers of a limited size:
//! worked out in full, sizes
//! included, before anything is sent to the GPU.
//!
//! Meshes fill [`Page`]s, each a vertex buffer and an index buffer, in the caller's order; a
//! page closes before either buffer would pass the limit. A mesh too large for one page is
//! cut between whole triangles, in source order, and each [`Piece`] of it gets the vertices
//! its triangles use, renumbered. So a drawing of a mesh's pieces in order is the drawing of
//! the mesh. Placed copies ([`INSTANCE_SIZE`] each) are cut between records.

use std::ops::Range;

use super::{INSTANCE_SIZE, MeshData, VERTEX_SIZE, encode_vertex};

const INDEX_SIZE: u64 = 4;

/// One run of a mesh's triangles in one page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Piece {
    pub page: usize,
    pub indices: Range<u32>,
    /// What the piece's indices count from.
    pub base: i32,
}

/// One vertex buffer and its index buffer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Page {
    /// How many vertices and indices it holds.
    pub vertices: u32,
    pub indices: u32,
    parts: Vec<Part>,
}

/// What of a mesh a page holds.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Part {
    mesh: usize,
    /// The triangles held of a mesh that was cut; `None` holds the mesh as it is.
    cut: Option<Range<usize>>,
}

impl Page {
    pub fn vertex_bytes(&self) -> u64 {
        u64::from(self.vertices) * VERTEX_SIZE
    }

    pub fn index_bytes(&self) -> u64 {
        u64::from(self.indices) * INDEX_SIZE
    }

    /// The page's vertex and index buffers, filled from the `meshes` it was planned for.
    pub fn fill(&self, meshes: &[MeshData]) -> (Vec<u8>, Vec<u8>) {
        let mut vertices = Vec::with_capacity(self.vertex_bytes() as usize);
        let mut indices = Vec::with_capacity(self.index_bytes() as usize);
        for part in &self.parts {
            let mesh = &meshes[part.mesh];
            match &part.cut {
                None => {
                    for v in 0..mesh.positions.len() {
                        encode_vertex(mesh, v, &mut vertices);
                    }
                    for i in mesh.indices {
                        indices.extend_from_slice(&i.to_le_bytes());
                    }
                }
                Some(triangles) => {
                    let mut local = Renumber::new(mesh.positions.len());
                    for i in &mesh.indices[3 * triangles.start..3 * triangles.end] {
                        let (n, new) = local.number(*i);
                        if new {
                            encode_vertex(mesh, *i as usize, &mut vertices);
                        }
                        indices.extend_from_slice(&n.to_le_bytes());
                    }
                }
            }
        }
        (vertices, indices)
    }
}

/// Numbers a mesh's vertices from zero, in the order a piece's triangles first use them.
struct Renumber {
    /// Per vertex, its number in the piece it was last used in, and that piece.
    numbers: Vec<(u32, u32)>,
    piece: u32,
    next: u32,
}

impl Renumber {
    fn new(vertices: usize) -> Renumber {
        Renumber {
            numbers: vec![(0, 0); vertices],
            piece: 1,
            next: 0,
        }
    }

    fn start_piece(&mut self) {
        self.piece += 1;
        self.next = 0;
    }

    /// Whether the piece has vertex `v` already.
    fn has(&self, v: u32) -> bool {
        self.numbers[v as usize].1 == self.piece
    }

    /// Vertex `v`'s number, and whether it is new to the piece.
    fn number(&mut self, v: u32) -> (u32, bool) {
        if self.has(v) {
            return (self.numbers[v as usize].0, false);
        }
        let n = self.next;
        self.numbers[v as usize] = (n, self.piece);
        self.next += 1;
        (n, true)
    }
}

/// Where every mesh goes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Pack {
    pub pages: Vec<Page>,
    /// Per mesh, its pieces in source order; none for a mesh with no triangles.
    pub pieces: Vec<Vec<Piece>>,
}

/// Why meshes cannot be laid out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PackError {
    /// A mesh is not a triangle list the GPU can be given.
    Invalid(String),
    /// Not even one triangle, or one placed copy, fits a buffer of the limit.
    TooSmall { needed: u64 },
}

impl Pack {
    /// Lays `meshes` out in buffers of at most `max_bytes` each.
    pub fn plan(meshes: &[MeshData], max_bytes: u64) -> Result<Pack, PackError> {
        // Every index and base vertex stays addressable, whatever the limit.
        let max_bytes = max_bytes.min(i32::MAX as u64);
        let max_vertices = (max_bytes / VERTEX_SIZE) as usize;
        let max_indices = (max_bytes / INDEX_SIZE) as usize;
        if max_vertices < 3 || max_indices < 3 {
            return Err(PackError::TooSmall {
                needed: 3 * VERTEX_SIZE,
            });
        }
        let mut pack = Pack::default();
        let mut page = Page::default();
        for (at, mesh) in meshes.iter().enumerate() {
            check(at, mesh)?;
            let (vertices, indices) = (mesh.positions.len(), mesh.indices.len());
            let mut pieces = Vec::new();
            if indices == 0 {
                pack.pieces.push(pieces);
                continue;
            }
            if vertices <= max_vertices && indices <= max_indices {
                if page.vertices as usize + vertices > max_vertices
                    || page.indices as usize + indices > max_indices
                {
                    pack.pages.push(std::mem::take(&mut page));
                }
                pieces.push(Piece {
                    page: pack.pages.len(),
                    indices: page.indices..page.indices + indices as u32,
                    base: page.vertices as i32,
                });
                page.vertices += vertices as u32;
                page.indices += indices as u32;
                page.parts.push(Part {
                    mesh: at,
                    cut: None,
                });
                pack.pieces.push(pieces);
                continue;
            }
            // Too large for a page of its own: fill pages with it, triangle by triangle.
            let mut local = Renumber::new(vertices);
            let mut start = 0;
            let count = indices / 3;
            for t in 0..=count {
                let triangle = (t < count).then(|| &mesh.indices[3 * t..3 * t + 3]);
                let fits = triangle.is_some_and(|triangle| {
                    // A vertex named twice counts twice: at worst a page closes early.
                    let new = triangle.iter().filter(|v| !local.has(**v)).count();
                    page.vertices as usize + local.next as usize + new <= max_vertices
                        && page.indices as usize + 3 * (t + 1 - start) <= max_indices
                });
                if !fits {
                    if t > start {
                        let held = 3 * (t - start) as u32;
                        pieces.push(Piece {
                            page: pack.pages.len(),
                            indices: page.indices..page.indices + held,
                            base: page.vertices as i32,
                        });
                        page.vertices += local.next;
                        page.indices += held;
                        page.parts.push(Part {
                            mesh: at,
                            cut: Some(start..t),
                        });
                    }
                    if triangle.is_none() {
                        break;
                    }
                    pack.pages.push(std::mem::take(&mut page));
                    local.start_piece();
                    start = t;
                }
                for v in triangle.into_iter().flatten() {
                    local.number(*v);
                }
            }
            pack.pieces.push(pieces);
        }
        if page.indices > 0 {
            pack.pages.push(page);
        }
        Ok(pack)
    }
}

/// Whether `mesh` is a triangle list whose every index has a vertex with every attribute.
fn check(at: usize, mesh: &MeshData) -> Result<(), PackError> {
    let invalid = |why: String| Err(PackError::Invalid(format!("mesh {at} {why}")));
    let vertices = mesh.positions.len();
    if mesh.normals.len() != vertices {
        return invalid(format!(
            "has {vertices} positions but {} normals",
            mesh.normals.len()
        ));
    }
    if !mesh.regions.is_empty() && mesh.regions.len() != vertices {
        return invalid(format!(
            "has {vertices} positions but {} regions",
            mesh.regions.len()
        ));
    }
    if !mesh.indices.len().is_multiple_of(3) {
        return invalid(format!(
            "has {} indices, which is not whole triangles",
            mesh.indices.len()
        ));
    }
    if let Some(i) = mesh.indices.iter().find(|i| **i as usize >= vertices) {
        return invalid(format!("has index {i} but only {vertices} vertices"));
    }
    if !mesh.regions.is_empty() {
        let region = |i: &u32| mesh.regions[*i as usize];
        let mixed = (mesh.indices.chunks_exact(3))
            .position(|t| region(&t[0]) != region(&t[1]) || region(&t[0]) != region(&t[2]));
        if let Some(t) = mixed {
            return invalid(format!("has triangle {t} in more than one surface region"));
        }
    }
    Ok(())
}

/// How many placed copies a buffer of at most `max_bytes` holds.
pub(super) fn instances_per_buffer(max_bytes: u64) -> Result<u32, PackError> {
    match u32::try_from(max_bytes / INSTANCE_SIZE).unwrap_or(u32::MAX) {
        0 => Err(PackError::TooSmall {
            needed: INSTANCE_SIZE,
        }),
        n => Ok(n),
    }
}
