//! Building a model in code (step.md, "Writing a board"): products and their assembly
//! placements, exact prisms of lines and arcs, and colours, as AP214 records the writer
//! writes and the reader reads back.
//!
//! - [`AssemblyBuilder::product`] adds a product (`PRODUCT` … `SHAPE_DEFINITION_REPRESENTATION`)
//!   with an empty shape; [`AssemblyBuilder::place`] uses one product in another
//!   (`NEXT_ASSEMBLY_USAGE_OCCURRENCE` with its `CONTEXT_DEPENDENT_SHAPE_REPRESENTATION`
//!   and `ITEM_DEFINED_TRANSFORMATION`), as ISO 10303-44 and AP214's assembly structure say.
//! - [`AssemblyBuilder::prism`] adds a solid to a product: a profile of lines and arcs swept
//!   straight up along z, as one `MANIFOLD_SOLID_BREP` of planes and cylinders (ISO 10303-42
//!   B-rep), with no 3D booleans and no approximation.
//! - [`AssemblyBuilder::colour`] styles a face or a solid (ISO 10303-46 surface styles,
//!   gathered in one `MECHANICAL_DESIGN_GEOMETRIC_PRESENTATION_REPRESENTATION`).
//! - [`AssemblyBuilder::model`] adds a model that was read as a product of its own: its
//!   records copied in, renumbered, in millimetres and under AP214, in its own colours or
//!   all in one.
//!
//! Lengths are millimetres. Every coordinate is written rounded to 1e-9 mm and every
//! direction ratio to 1e-12, so a model built from the same numbers writes the same bytes
//! whatever platform's sine and cosine went into them. [`AssemblyBuilder::precise`] turns
//! the rounding off: each number is then written with the digits that read back as the
//! same binary64.
//!
//! - [`AssemblyBuilder::exact`] adds a solid whose surfaces, edges and topology are already
//!   known, as one `MANIFOLD_SOLID_BREP` or `BREP_WITH_VOIDS`.

mod embed;
mod exact;

pub use exact::{
    Axes, ExactCurve, ExactEdge, ExactFace, ExactPatch, ExactSolid, ExactSpline, ExactSurface,
    Weighted,
};

use crate::Transform;
use crate::model::{AP214_APPLICATION, Header, StepModel};
use crate::records::*;

/// A colour as 8-bit red, green, blue and alpha (255 is opaque).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgba(pub [u8; 4]);

/// One edge of a [`Prism`] profile, from `from` to the next edge's `from`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProfileEdge {
    pub from: [f64; 2],
    /// `None` for a straight edge.
    pub arc: Option<Arc2>,
}

impl ProfileEdge {
    pub fn line(from: [f64; 2]) -> ProfileEdge {
        ProfileEdge { from, arc: None }
    }
}

/// An arc about `centre`, through both ends of its edge, under a full turn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Arc2 {
    pub centre: [f64; 2],
    /// `None` for the distance from `centre` to the edge's start. Given where rounding has
    /// the two ends at slightly different distances.
    pub radius: Option<f64>,
    /// Counter-clockwise seen from +z.
    pub ccw: bool,
}

/// A solid: a profile swept straight up from `bottom` to `top`. The material is on the
/// left of every edge, so `outer` runs counter-clockwise and each of `holes`, inside it,
/// clockwise. Each loop has at least two edges; a full circle is two arcs.
#[derive(Clone, Debug, PartialEq)]
pub struct Prism {
    pub outer: Vec<ProfileEdge>,
    pub holes: Vec<Vec<ProfileEdge>>,
    pub bottom: f64,
    pub top: f64,
}

/// The faces of a built prism, to colour: its solid, the top and bottom faces, and the
/// wall face of each edge, loop by loop in the order given.
#[derive(Clone, Debug, PartialEq)]
pub struct PrismFaces {
    pub solid: RecordId,
    pub top: RecordId,
    pub bottom: RecordId,
    pub outer: Vec<RecordId>,
    pub holes: Vec<Vec<RecordId>>,
}

/// Why a prism can't be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrismError(pub String);

impl std::fmt::Display for PrismError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PrismError {}

/// A product added with [`AssemblyBuilder::product`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProductId {
    definition: RecordId,
    shape: RecordId,
    origin: RecordId,
}

/// Builds a model of products, prisms, placements and colours; [`finish`](Self::finish)
/// gives the [`StepModel`] to write.
pub struct AssemblyBuilder {
    m: StepModel,
    application: RecordId,
    product_context: RecordId,
    definition_context: RecordId,
    context: RecordId,
    z: RecordId,
    x: RecordId,
    products: Vec<RecordId>,
    occurrences: usize,
    styles: Vec<(Rgba, RecordId)>,
    styled: Vec<RecordId>,
    precise: bool,
}

impl AssemblyBuilder {
    /// An empty AP214 model in millimetres with `header`.
    pub fn new(header: Header) -> AssemblyBuilder {
        let mut m = StepModel::new(header);
        let app = m.add(ApplicationContext {
            application: AP214_APPLICATION.into(),
        });
        m.add(ApplicationProtocolDefinition {
            status: "international standard".into(),
            schema_name: "automotive_design".into(),
            year: 2000,
            application: app,
        });
        let product_context = m.add(ProductContext {
            name: String::new(),
            frame_of_reference: app,
            discipline_type: "mechanical".into(),
        });
        let definition_context = m.add(ProductDefinitionContext {
            name: "part definition".into(),
            frame_of_reference: app,
            life_cycle_stage: "design".into(),
        });
        let mm = m.add(Unit::si(UnitKind::Length, Some("MILLI"), "METRE"));
        let rad = m.add(Unit::si(UnitKind::PlaneAngle, None, "RADIAN"));
        let sr = m.add(Unit::si(UnitKind::SolidAngle, None, "STERADIAN"));
        let tolerance = m.add(UncertaintyMeasureWithUnit {
            value: Measure::new("LENGTH_MEASURE", 1e-7),
            unit: mm,
            name: "distance_accuracy_value".into(),
            description: "confusion accuracy".into(),
        });
        let context = m.add(RepresentationContext {
            context_identifier: "3D".into(),
            context_type: "3D".into(),
            dimension: Some(3),
            parametric: false,
            uncertainty: Some(vec![tolerance]),
            units: Some(vec![mm, rad, sr]),
        });
        let z = m.add(direction([0.0, 0.0, 1.0]));
        let x = m.add(direction([1.0, 0.0, 0.0]));
        AssemblyBuilder {
            m,
            application: app,
            product_context,
            definition_context,
            context,
            z,
            x,
            products: Vec::new(),
            occurrences: 0,
            styles: Vec::new(),
            styled: Vec::new(),
            precise: false,
        }
    }

    /// Writes every number from here on unrounded.
    pub fn precise(mut self) -> AssemblyBuilder {
        self.precise = true;
        self
    }

    /// A length as it is written.
    fn long(&self, x: f64) -> f64 {
        match self.precise {
            true => x + 0.0,
            false => round(x, 1e9),
        }
    }

    /// Adds a product named `name`, with an empty shape whose origin is the model's.
    pub fn product(&mut self, name: &str) -> ProductId {
        let product = self.m.add(Product {
            id: name.into(),
            name: name.into(),
            description: String::new(),
            frame_of_reference: vec![self.product_context],
        });
        self.products.push(product);
        let formation = self.m.add(ProductDefinitionFormation {
            id: String::new(),
            description: String::new(),
            of_product: product,
        });
        let definition = self.m.add(ProductDefinition {
            id: "design".into(),
            description: String::new(),
            formation,
            frame_of_reference: self.definition_context,
        });
        let pds = self.m.add(ProductDefinitionShape {
            name: String::new(),
            description: String::new(),
            definition,
        });
        let origin = self.axis([0.0; 3], None, None);
        let shape = self.m.add(Representation {
            kind: RepresentationKind::Shape,
            name: name.into(),
            items: vec![origin],
            context: self.context,
        });
        self.m.add(ShapeDefinitionRepresentation {
            definition: pds,
            used_representation: shape,
        });
        ProductId {
            definition,
            shape,
            origin,
        }
    }

    /// Uses `child` in `parent` once, as occurrence `name`, placed by `transform` (from the
    /// child's coordinates to the parent's; rigid, determinant +1).
    pub fn place(&mut self, parent: ProductId, child: ProductId, name: &str, t: &Transform) {
        let column = |j: usize| [t.rotation[0][j], t.rotation[1][j], t.rotation[2][j]];
        let at = self.axis(t.translation, Some(column(2)), Some(column(0)));
        if let Some(r) = self.m.get_mut::<Representation>(parent.shape) {
            r.items.push(at);
        }
        let transformation = self.m.add(ItemDefinedTransformation {
            name: String::new(),
            description: String::new(),
            transform_item_1: child.origin,
            transform_item_2: at,
        });
        let relation = self.m.add(ShapeRepresentationTransformation {
            name: String::new(),
            description: String::new(),
            rep_1: child.shape,
            rep_2: parent.shape,
            transformation_operator: transformation,
        });
        self.occurrences += 1;
        let occurrence = self.m.add(NextAssemblyUsageOccurrence {
            id: format!("NAUO{}", self.occurrences),
            name: name.into(),
            description: String::new(),
            relating_product_definition: parent.definition,
            related_product_definition: child.definition,
            reference_designator: None,
        });
        let pds = self.m.add(ProductDefinitionShape {
            name: String::new(),
            description: String::new(),
            definition: occurrence,
        });
        self.m.add(ContextDependentShapeRepresentation {
            representation_relation: relation,
            represented_product_relation: pds,
        });
    }

    /// Adds `prism` to `product`'s shape as one solid, and returns its faces.
    pub fn prism(&mut self, product: ProductId, prism: &Prism) -> Result<PrismFaces, PrismError> {
        prism.check()?;
        let (z0, z1) = (prism.bottom, prism.top);
        let top_plane = self.plane([0.0, 0.0, z1], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
        let bottom_plane = self.plane([0.0, 0.0, z0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
        let mut faces = Vec::new();
        let mut top_bounds = Vec::new();
        let mut bottom_bounds = Vec::new();
        let mut walls = Vec::new();
        for (i, edges) in std::iter::once(&prism.outer)
            .chain(&prism.holes)
            .enumerate()
        {
            let built = self.walls(edges, z0, z1);
            let kind = if i == 0 {
                FaceBoundKind::Outer
            } else {
                FaceBoundKind::Inner
            };
            let edge_list = built.top.iter().map(|&e| self.oriented(e, true)).collect();
            let top_loop = self.m.add(EdgeLoop {
                name: String::new(),
                edge_list,
            });
            // Seen from below, the bottom face's loops run the other way round.
            let edge_list = built
                .bottom
                .iter()
                .rev()
                .map(|&e| self.oriented(e, false))
                .collect();
            let bottom_loop = self.m.add(EdgeLoop {
                name: String::new(),
                edge_list,
            });
            top_bounds.push(self.m.add(FaceBound {
                kind,
                name: String::new(),
                bound: top_loop,
                orientation: true,
            }));
            bottom_bounds.push(self.m.add(FaceBound {
                kind,
                name: String::new(),
                bound: bottom_loop,
                orientation: true,
            }));
            faces.extend(&built.faces);
            walls.push(built.faces);
        }
        let top = self.m.add(Face {
            kind: FaceKind::Advanced,
            name: String::new(),
            bounds: top_bounds,
            face_geometry: top_plane,
            same_sense: true,
        });
        let bottom = self.m.add(Face {
            kind: FaceKind::Advanced,
            name: String::new(),
            bounds: bottom_bounds,
            face_geometry: bottom_plane,
            same_sense: false,
        });
        faces.splice(0..0, [top, bottom]);
        let shell = self.m.add(Shell {
            kind: ShellKind::Closed,
            name: String::new(),
            cfs_faces: faces,
        });
        let solid = self.m.add(SolidBrep {
            kind: SolidKind::Manifold,
            name: String::new(),
            outer: shell,
        });
        if let Some(r) = self.m.get_mut::<Representation>(product.shape) {
            r.kind = RepresentationKind::AdvancedBrep;
            r.items.push(solid);
        }
        let mut walls = walls.into_iter();
        Ok(PrismFaces {
            solid,
            top,
            bottom,
            outer: walls.next().unwrap_or_default(),
            holes: walls.collect(),
        })
    }

    /// Styles `item` (a face or a solid of a prism) in `colour`; alpha under 255 is
    /// written as a transparency.
    pub fn colour(&mut self, item: RecordId, colour: Rgba) {
        let style = match self.styles.iter().find(|(c, _)| *c == colour) {
            Some(&(_, style)) => style,
            None => {
                let style = self.style(colour);
                self.styles.push((colour, style));
                style
            }
        };
        let styled = self.m.add(StyledItem {
            name: "color".into(),
            styles: vec![style],
            item,
        });
        self.styled.push(styled);
    }

    /// The model, with every product in one `part` category and the colours gathered.
    pub fn finish(mut self) -> StepModel {
        if !self.products.is_empty() {
            self.m.add(ProductRelatedProductCategory {
                name: "part".into(),
                description: None,
                products: std::mem::take(&mut self.products),
            });
        }
        if !self.styled.is_empty() {
            self.m.add(Representation {
                kind: RepresentationKind::MechanicalDesignGeometricPresentation,
                name: String::new(),
                items: std::mem::take(&mut self.styled),
                context: self.context,
            });
        }
        self.m
    }

    fn style(&mut self, colour: Rgba) -> RecordId {
        let [r, g, b, a] = colour.0;
        let rgb = self.m.add(ColourRgb {
            name: String::new(),
            red: f64::from(r) / 255.0,
            green: f64::from(g) / 255.0,
            blue: f64::from(b) / 255.0,
        });
        let fill_colour = self.m.add(FillAreaStyleColour {
            name: String::new(),
            fill_colour: rgb,
        });
        let fill = self.m.add(FillAreaStyle {
            name: String::new(),
            fill_styles: vec![fill_colour],
        });
        let fill_area = self.m.add(SurfaceStyleFillArea { fill_area: fill });
        let mut side_styles = vec![fill_area];
        if a < 255 {
            let transparent = self.m.add(SurfaceStyleTransparent {
                transparency: round(1.0 - f64::from(a) / 255.0, 1e12),
            });
            side_styles.push(self.m.add(SurfaceStyleRenderingWithProperties {
                rendering_method: EnumValue::new("NORMAL_SHADING"),
                surface_colour: rgb,
                properties: vec![transparent],
            }));
        }
        let side = self.m.add(SurfaceSideStyle {
            name: String::new(),
            styles: side_styles,
        });
        let usage = self.m.add(SurfaceStyleUsage {
            side: EnumValue::new("BOTH"),
            style: side,
        });
        self.m.add(PresentationStyleAssignment {
            styles: vec![usage],
        })
    }

    /// The walls of one loop: its bottom and top edges and a face per edge.
    fn walls(&mut self, edges: &[ProfileEdge], z0: f64, z1: f64) -> Walls {
        let n = edges.len();
        let at = |p: [f64; 2], z: f64| [p[0], p[1], z];
        let low: Vec<RecordId> = edges.iter().map(|e| self.vertex(at(e.from, z0))).collect();
        let high: Vec<RecordId> = edges.iter().map(|e| self.vertex(at(e.from, z1))).collect();
        let up: Vec<RecordId> = (0..n)
            .map(|i| {
                let line = self.line(at(edges[i].from, z0), [0.0, 0.0, 1.0]);
                self.edge(low[i], high[i], line, true)
            })
            .collect();
        let mut walls = Walls::default();
        for i in 0..n {
            let j = (i + 1) % n;
            let (a, b) = (edges[i].from, edges[j].from);
            let (bottom, top, surface, same_sense) = match edges[i].arc {
                None => {
                    let d = unit([b[0] - a[0], b[1] - a[1], 0.0]);
                    let bottom = self.line(at(a, z0), d);
                    let top = self.line(at(a, z1), d);
                    let outward = [d[1], -d[0], 0.0];
                    let plane = self.plane(at(a, z0), outward, d);
                    (bottom, top, plane, true)
                }
                Some(arc) => {
                    let to_start = || (a[0] - arc.centre[0]).hypot(a[1] - arc.centre[1]);
                    let r = arc.radius.unwrap_or_else(to_start);
                    let bottom = self.circle(at(arc.centre, z0), r);
                    let top = self.circle(at(arc.centre, z1), r);
                    let axis = self.axis(
                        at(arc.centre, z0),
                        Some([0.0, 0.0, 1.0]),
                        Some([1.0, 0.0, 0.0]),
                    );
                    let cylinder = self.m.add(CylindricalSurface {
                        name: String::new(),
                        position: axis,
                        radius: self.long(r),
                    });
                    (bottom, top, cylinder, arc.ccw)
                }
            };
            // A circle runs counter-clockwise, so a clockwise arc runs against it.
            let sense = edges[i].arc.is_none_or(|arc| arc.ccw);
            let bottom = self.edge(low[i], low[j], bottom, sense);
            let top = self.edge(high[i], high[j], top, sense);
            let edge_list = vec![
                self.oriented(bottom, true),
                self.oriented(up[j], true),
                self.oriented(top, false),
                self.oriented(up[i], false),
            ];
            let wall_loop = self.m.add(EdgeLoop {
                name: String::new(),
                edge_list,
            });
            let bound = self.m.add(FaceBound {
                kind: FaceBoundKind::Outer,
                name: String::new(),
                bound: wall_loop,
                orientation: true,
            });
            walls.faces.push(self.m.add(Face {
                kind: FaceKind::Advanced,
                name: String::new(),
                bounds: vec![bound],
                face_geometry: surface,
                same_sense,
            }));
            walls.bottom.push(bottom);
            walls.top.push(top);
        }
        walls
    }

    fn point(&mut self, p: [f64; 3]) -> RecordId {
        self.m.add(CartesianPoint {
            name: String::new(),
            coordinates: p.iter().map(|&x| self.long(x)).collect(),
        })
    }

    fn direction(&mut self, d: [f64; 3]) -> RecordId {
        if d == [0.0, 0.0, 1.0] {
            self.z
        } else if d == [1.0, 0.0, 0.0] {
            self.x
        } else if self.precise {
            self.m.add(Direction {
                name: String::new(),
                ratios: d.iter().map(|&x| x + 0.0).collect(),
            })
        } else {
            self.m.add(direction(d))
        }
    }

    fn axis(&mut self, at: [f64; 3], z: Option<[f64; 3]>, x: Option<[f64; 3]>) -> RecordId {
        let location = self.point(at);
        let axis = z.map(|z| self.direction(z));
        let ref_direction = x.map(|x| self.direction(x));
        self.m.add(Axis2Placement3d {
            name: String::new(),
            location,
            axis,
            ref_direction,
        })
    }

    fn plane(&mut self, at: [f64; 3], normal: [f64; 3], x: [f64; 3]) -> RecordId {
        let position = self.axis(at, Some(normal), Some(x));
        self.m.add(Plane {
            name: String::new(),
            position,
        })
    }

    fn line(&mut self, from: [f64; 3], d: [f64; 3]) -> RecordId {
        let pnt = self.point(from);
        let orientation = self.direction(d);
        let dir = self.m.add(Vector {
            name: String::new(),
            orientation,
            magnitude: 1.0,
        });
        self.m.add(Line {
            name: String::new(),
            pnt,
            dir,
        })
    }

    fn circle(&mut self, centre: [f64; 3], r: f64) -> RecordId {
        let position = self.axis(centre, Some([0.0, 0.0, 1.0]), Some([1.0, 0.0, 0.0]));
        self.m.add(Circle {
            name: String::new(),
            position,
            radius: self.long(r),
        })
    }

    fn vertex(&mut self, p: [f64; 3]) -> RecordId {
        let vertex_geometry = self.point(p);
        self.m.add(VertexPoint {
            name: String::new(),
            vertex_geometry,
        })
    }

    fn edge(
        &mut self,
        from: RecordId,
        to: RecordId,
        curve: RecordId,
        same_sense: bool,
    ) -> RecordId {
        self.m.add(EdgeCurve {
            name: String::new(),
            edge_start: from,
            edge_end: to,
            edge_geometry: curve,
            same_sense,
        })
    }

    fn oriented(&mut self, edge: RecordId, orientation: bool) -> RecordId {
        self.m.add(OrientedEdge {
            name: String::new(),
            edge_start: Derived,
            edge_end: Derived,
            edge_element: edge,
            orientation,
        })
    }
}

/// One loop's walls as [`AssemblyBuilder::walls`] builds them.
#[derive(Default)]
struct Walls {
    bottom: Vec<RecordId>,
    top: Vec<RecordId>,
    faces: Vec<RecordId>,
}

impl Prism {
    /// Whether [`AssemblyBuilder::prism`] can build this prism, and why not: the top
    /// must be above the bottom, each loop needs two edges, and no edge or arc may be
    /// shorter than a nanometre.
    pub fn check(&self) -> Result<(), PrismError> {
        check(self)
    }
}

/// `a > b`, false for NaN either side.
fn above(a: f64, b: f64) -> bool {
    a.partial_cmp(&b) == Some(std::cmp::Ordering::Greater)
}

fn check(prism: &Prism) -> Result<(), PrismError> {
    let fail = |m: &str| Err(PrismError(m.to_string()));
    if !above(prism.top, prism.bottom) {
        return fail("the top must be above the bottom");
    }
    for edges in std::iter::once(&prism.outer).chain(&prism.holes) {
        if edges.len() < 2 {
            return fail("a loop needs at least two edges");
        }
        for (i, e) in edges.iter().enumerate() {
            let next = edges[(i + 1) % edges.len()].from;
            let length = (next[0] - e.from[0]).hypot(next[1] - e.from[1]);
            if !above(length, 1e-9) {
                return fail("an edge has no length");
            }
            if let Some(arc) = e.arc {
                let r = (e.from[0] - arc.centre[0]).hypot(e.from[1] - arc.centre[1]);
                if !above(r, 1e-9) {
                    return fail("an arc has no radius");
                }
            }
        }
    }
    Ok(())
}

fn direction(d: [f64; 3]) -> Direction {
    Direction {
        name: String::new(),
        ratios: d.iter().map(|&x| round(x, 1e12) + 0.0).collect(),
    }
}

fn unit(v: [f64; 3]) -> [f64; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    v.map(|x| x / l)
}

/// `x` rounded to the nearest multiple of `1 / per`, with no negative zero.
fn round(x: f64, per: f64) -> f64 {
    (x * per).round() / per + 0.0
}
