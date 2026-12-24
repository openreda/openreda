//! The true shapes of what a Scene draws:
//! each Body's exact geometry,
//! or that there is only a mesh of it, and the board with how far its mesh may be off. A
//! distance or a height comes from these. A mesh drawn of an exact shape is never measured
//! in its place, and a doubt is said and not measured away.

use std::sync::Arc;

use reda_model::geom::Vertex;
use reda_model::{ExtrudedBody, ModelUse, Uuid};
use reda_package::measure::{Mechanical, Within};
use reda_package::{Package, Rigid};
use reda_step::Transform;

use crate::clearance::Solid;
use crate::pick::Hit;
use crate::scene::{Scene, SceneMesh, Source};
use crate::snap::Span;

/// How far a round hole's chords may stray from its wall, in nm, with the rounding of the
/// mesh's coordinates.
const ROUND: f64 = 5_010.0;

/// The true shape of one Body, or of the board.
#[derive(Clone, Debug, PartialEq)]
pub struct TrueShape {
    pub source: Source,
    /// The placed Footprint, for a Body.
    pub object: Option<Uuid>,
    /// Takes the shape's own coordinates to the board's.
    pub transform: Transform,
    pub kind: TrueKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrueKind {
    /// One of REDA's own Models, in the state it is used in.
    Native {
        package: Arc<Package>,
        configuration: Uuid,
    },
    Extruded(Box<ExtrudedBody>),
    /// A STEP Model, of which REDA keeps no geometry but its mesh.
    Imported,
    /// The board: its mesh, whose rims may be this far off sideways, in nm.
    Board(f64),
}

/// How well a distance or a height is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Known {
    /// To a nm.
    Exact,
    /// Surely between two values.
    Bounded,
    /// From the mesh of an imported Model: no proof of anything.
    Estimate,
}

/// The shortest distance between two solids.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clearance {
    /// From the first to the second, between the two nearest places found.
    pub span: Span,
    pub known: Known,
    /// What the distance surely lies between, in mm; both ends the span's length for an
    /// estimate.
    pub within: [f64; 2],
}

impl Clearance {
    /// Whether it keeps at least `least` mm. `None` when it can't be told, which it never
    /// can from an estimate.
    pub fn keeps(&self, least: f64) -> Option<bool> {
        let [low, high] = self.within;
        let within = Within { low, high };
        within
            .at_least(least)
            .filter(|_| self.known != Known::Estimate)
    }
}

/// How high something stands above the board on its side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Height {
    pub known: Known,
    /// What it surely lies between, in mm; twice the same for an estimate.
    pub within: [f64; 2],
}

/// Why something can't be measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unknown {
    /// Nothing is drawn of this one.
    Nothing(Solid),
    /// REDA hasn't proved the shape of this one, so it can't say where its surface is.
    Unproven(Solid),
}

impl TrueKind {
    /// Of the Model used as `model`, with the package it was made from. `None` for one that
    /// couldn't be read, which draws nothing.
    pub(crate) fn of_model(model: &ModelUse, package: Option<&Arc<Package>>) -> Option<TrueKind> {
        match (&model.native, package) {
            (None, _) => Some(TrueKind::Imported),
            (Some(native), Some(package)) => Some(TrueKind::Native {
                package: package.clone(),
                configuration: native.configuration,
            }),
            (Some(_), None) => None,
        }
    }
}

impl TrueShape {
    /// Its surface in nm on the board; `None` where there is only a mesh.
    fn mechanical(&self) -> Option<Result<Mechanical, String>> {
        let native = |package: &Package, configuration: Option<Uuid>| {
            let state = package
                .configuration(configuration)
                .map_err(|issue| issue.message)?;
            Mechanical::of(package, state, true).map_err(|issue| issue.to_string())
        };
        let made = match &self.kind {
            TrueKind::Native {
                package,
                configuration,
            } => native(package, Some(*configuration)),
            TrueKind::Extruded(body) => {
                // The package places its solid in the Footprint, and so does this shape's
                // transform: taken back to the solid's own coordinates, it is placed once.
                let back = reda_package::extrusion::offset(body).map(|v| -(v as f64));
                let back = Rigid::moving(Transform::IDENTITY.rotation, back);
                crate::native::extrusion(body)
                    .and_then(|package| native(&package, None))
                    .map(|m| m.placed(&back))
            }
            TrueKind::Imported | TrueKind::Board(_) => return None,
        };
        let Transform {
            rotation,
            translation,
        } = self.transform;
        let at = Rigid::moving(rotation, translation.map(|v| v * 1e6));
        Some(made.map(|m| m.placed(&at)))
    }
}

/// How far the chords drawn for the arcs of these outlines may be inside them, in nm.
pub(crate) fn rim_error<'a>(outlines: impl IntoIterator<Item = &'a [Vertex]>) -> f64 {
    let mut most = ROUND;
    for outline in outlines {
        let next = outline.iter().cycle().skip(1);
        for (v, next) in outline.iter().zip(next) {
            let sweep = (v.sweep.0 as f64 / 1000.0).to_radians().abs();
            if sweep == 0.0 {
                continue;
            }
            let chord = ((next.x.0 - v.x.0) as f64).hypot((next.y.0 - v.y.0) as f64);
            let radius = chord / 2.0 / (sweep / 2.0).sin().abs().max(1e-12);
            let half = (crate::flat::ARC_STEP / 2.0).to_radians().min(sweep / 2.0);
            most = most.max(radius * (1.0 - half.cos()) + 10.0);
        }
    }
    most
}

/// Something ready to be measured.
enum Ready {
    Exact(Mechanical),
    /// The board's facets, and how far a rim of it may be off sideways.
    Board {
        facets: Vec<[[f64; 3]; 3]>,
        off: f64,
    },
}

impl Ready {
    fn mechanical(self) -> (Mechanical, Option<Rims>) {
        match self {
            Ready::Exact(m) => (m, None),
            Ready::Board { facets, off } => {
                let rims = Rims::of(&facets, off);
                (Mechanical::of_facets(facets, 0.0), Some(rims))
            }
        }
    }
}

/// The board's walls seen from above, and how far they may be off.
struct Rims {
    walls: Vec<[[f64; 2]; 2]>,
    /// From the bottom to the top.
    slab: [f64; 2],
    off: f64,
}

impl Rims {
    fn of(facets: &[[[f64; 3]; 3]], off: f64) -> Rims {
        let level = |f: fn(f64, f64) -> f64, from| {
            (facets.iter().flatten()).fold(from, |m: f64, p| f(m, p[2]))
        };
        let walls = facets.iter().filter_map(|t| {
            let flat = t.map(|p| [p[0], p[1]]);
            // Upright, its three corners lie over one line: the longest side is the wall.
            let sides = [[flat[0], flat[1]], [flat[1], flat[2]], [flat[2], flat[0]]];
            let long = |s: &[[f64; 2]; 2]| (s[0][0] - s[1][0]).hypot(s[0][1] - s[1][1]);
            let upright = !(t[0][2] == t[1][2] && t[1][2] == t[2][2]);
            (sides.into_iter())
                .filter(|_| upright)
                .max_by(|a, b| long(a).total_cmp(&long(b)))
        });
        Rims {
            walls: walls.collect(),
            slab: [
                level(f64::min, f64::INFINITY),
                level(f64::max, f64::NEG_INFINITY),
            ],
            off,
        }
    }

    /// How far a place on the board is from the nearest wall, seen from above.
    fn off_wall(&self, p: [f64; 3]) -> f64 {
        (self.walls.iter())
            .map(|[a, b]| {
                let (x, y) = (b[0] - a[0], b[1] - a[1]);
                let long = x * x + y * y;
                let t = match long > 0.0 {
                    true => (((p[0] - a[0]) * x + (p[1] - a[1]) * y) / long).clamp(0.0, 1.0),
                    false => 0.0,
                };
                (p[0] - a[0] - x * t).hypot(p[1] - a[1] - y * t)
            })
            .fold(f64::INFINITY, f64::min)
    }
}

impl Scene {
    /// Whether what `hit` is on is a Body of which there is nothing but the mesh.
    pub(crate) fn is_only_mesh(&self, hit: &Hit) -> bool {
        let Some(m) = self.meshes.get(hit.mesh) else {
            return false;
        };
        let exact =
            (m.mesh.hotspots.as_deref()).is_some_and(|h| !h.of_triangle(hit.triangle).is_empty());
        let known = || {
            (self.shapes.iter())
                .filter(|s| s.source == m.source && s.object == m.object)
                .any(|s| !matches!(s.kind, TrueKind::Imported))
        };
        matches!(m.source, Source::Body(_)) && !exact && !known()
    }

    /// How `solid` can be measured: exactly, or only by its mesh (`None`).
    fn ready(&self, solid: Solid) -> Result<Option<Ready>, Unknown> {
        let drawn = || self.meshes.iter().filter(|m| solid.has(m));
        if drawn().all(|m| m.mesh.is_empty()) {
            return Err(Unknown::Nothing(solid));
        }
        let shape =
            (self.shapes.iter()).find(|s| s.source == solid.source && s.object == solid.object);
        match shape {
            None => Ok(None),
            Some(shape) => match (&shape.kind, shape.mechanical()) {
                (_, Some(Ok(made))) => Ok(Some(Ready::Exact(made))),
                (_, Some(Err(_))) => Err(Unknown::Unproven(solid)),
                (TrueKind::Board(off), None) => Ok(Some(Ready::Board {
                    facets: drawn().flat_map(facets).collect(),
                    off: *off,
                })),
                (_, None) => Ok(None),
            },
        }
    }

    /// The shortest distance between `a` and `b`, from `a` to `b`: 0 where they touch or
    /// one is in the other. Each Body is taken as large as its drawing allows, where its
    /// Model says so.
    pub fn clearance(&self, a: Solid, b: Solid) -> Result<Clearance, Unknown> {
        let (Some(first), Some(second)) = (self.ready(a)?, self.ready(b)?) else {
            let span = self.mesh_span(a, b).ok_or(Unknown::Nothing(a))?;
            return Ok(Clearance {
                span,
                known: Known::Estimate,
                within: [span.length(); 2],
            });
        };
        let ((first, rim), (second, other)) = (first.mechanical(), second.mechanical());
        let found = first.distance(&second).ok_or(Unknown::Nothing(a))?;
        let mut within = found.distance;
        let boards = [(rim, 0, &second), (other, 1, &first)];
        for (rims, end, body) in boards {
            let Some(rims) = rims else {
                continue;
            };
            // The board's faces are where they are drawn, and only its rims may be off: over
            // a face, what is apart in height stays so.
            let up = body.reach([0.0, 0.0, 1.0]).ok_or(Unknown::Nothing(a))?;
            let down = body.reach([0.0, 0.0, -1.0]).ok_or(Unknown::Nothing(a))?;
            let above = -down.high - rims.slab[1];
            let below = rims.slab[0] - up.high;
            within.low = (within.low - rims.off).max(above).max(below).max(0.0);
            if rims.off_wall(found.points[end]) <= rims.off {
                within.high += rims.off;
            }
        }
        let known = match within.is_exact() {
            true => Known::Exact,
            false => Known::Bounded,
        };
        let [from, to] = found.points.map(|p| p.map(|v| v / 1e6));
        Ok(Clearance {
            span: Span { from, to },
            known,
            within: [within.low / 1e6, within.high.max(within.low) / 1e6],
        })
    }

    /// How high the Body `solid` stands above the board, out from the side it is on, as
    /// large as its drawing allows. `None` for a Scene without a board.
    pub fn height_of(&self, solid: Solid) -> Option<Result<Height, Unknown>> {
        let board = (self.meshes.iter())
            .filter(|m| m.source == Source::Board)
            .flat_map(facets);
        let levels: Vec<f64> = board.flatten().map(|p| p[2]).collect();
        let bottom = levels.iter().copied().reduce(f64::min)?;
        let top = levels.iter().copied().reduce(f64::max)?;
        let ready = match self.ready(solid) {
            Ok(ready) => ready,
            Err(why) => return Some(Err(why)),
        };
        // It stands on the side it reaches further out from.
        let [up, down, known] = match ready.map(Ready::mechanical) {
            Some((body, _)) => {
                let (Some(up), Some(down)) =
                    (body.reach([0.0, 0.0, 1.0]), body.reach([0.0, 0.0, -1.0]))
                else {
                    return Some(Err(Unknown::Nothing(solid)));
                };
                [Some(up), Some(down), None]
            }
            None => {
                let points = (self.meshes.iter())
                    .filter(|m| solid.has(m))
                    .flat_map(facets)
                    .flatten();
                let most = points.fold([f64::NEG_INFINITY; 2], |m, p| {
                    [m[0].max(p[2]), m[1].max(-p[2])]
                });
                let [up, down] = most.map(|v| Some(Within { low: v, high: v }));
                [up, down, up]
            }
        };
        let (up, down) = (up?, down?);
        let (above, below) = (up.high - top, down.high + bottom);
        let (far, level) = match above >= below {
            true => (up, -top),
            false => (down, bottom),
        };
        let within = [(far.low + level) / 1e6, (far.high + level) / 1e6];
        let known = match (known.is_some(), far.is_exact()) {
            (true, _) => Known::Estimate,
            (_, true) => Known::Exact,
            _ => Known::Bounded,
        };
        Some(Ok(Height { known, within }))
    }
}

/// A mesh's triangles on the board, in nm, its levels whole.
fn facets(m: &SceneMesh) -> impl Iterator<Item = [[f64; 3]; 3]> + '_ {
    let p = |i: u32| {
        let at = m
            .transform
            .apply(m.mesh.positions[i as usize].map(f64::from));
        [at[0] * 1e6, at[1] * 1e6, (at[2] * 1e6).round()]
    };
    (m.mesh.indices.chunks_exact(3)).map(move |t| [p(t[0]), p(t[1]), p(t[2])])
}
