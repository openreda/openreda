//! A solid whose topology is already known, written as it is: its surfaces trimmed by its
//! edges (ISO 10303-42). Nothing is fitted, joined or checked here beyond what the records
//! need; the caller has proved the solid.

use super::{AssemblyBuilder, PrismError, ProductId, unit};
use crate::records::*;

/// Where a circle or surface stands: right-handed, Y = `z` × `x`. Both are unit vectors
/// and square to each other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axes {
    pub at: [f64; 3],
    pub z: [f64; 3],
    pub x: [f64; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExactCurve {
    /// Through a point, along a direction.
    Line([f64; 3], [f64; 3]),
    /// Counter-clockwise about the axes' Z.
    Circle(Axes, f64),
    /// The same, with half its size along X and along Y.
    Ellipse(Axes, f64, f64),
    /// Opening along X, with its focal length; it runs towards Y.
    Parabola(Axes, f64),
    /// Opening along X, half its size along X and along Y; it runs towards Y.
    Hyperbola(Axes, f64, f64),
    Spline(ExactSpline),
    /// The part of a circle or an ellipse between two angles, in radians.
    Part(Box<ExactCurve>, [f64; 2]),
}

/// A point and its weight.
pub type Weighted = ([f64; 3], f64);

/// A spline from its first pole to its last: the end knots count its degree plus one.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactSpline {
    pub degree: usize,
    /// Rising, and how often each counts.
    pub knots: Vec<(f64, u32)>,
    pub poles: Vec<Weighted>,
}

/// An edge that runs its curve's way from one vertex to another, or the same one for a
/// whole circle.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactEdge {
    pub ends: [usize; 2],
    pub curve: ExactCurve,
}

/// A surface. The natural side of a plane is its Z's; of a cylinder, cone, sphere or ring,
/// away from the axis or the centre; of the others, where the first parameter's direction
/// turned to the second's leads by the right hand.
#[derive(Clone, Debug, PartialEq)]
pub enum ExactSurface {
    Plane(Axes),
    Cylinder(Axes, f64),
    /// The radius at the origin, and how far it opens along Z, in radians.
    Cone(Axes, f64, f64),
    Sphere(Axes, f64),
    /// The ring's radius and its section's.
    Torus(Axes, f64, f64),
    /// A curve moved along a direction.
    Extrusion(ExactCurve, [f64; 3]),
    /// A curve turned about the axis through a point, along a unit vector.
    Revolution(ExactCurve, [f64; 3], [f64; 3]),
    Spline(ExactPatch),
}

/// A spline surface, a row of poles for each step of its first parameter.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactPatch {
    pub degrees: [usize; 2],
    pub knots: [Vec<(f64, u32)>; 2],
    pub poles: Vec<Vec<Weighted>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExactFace {
    pub surface: ExactSurface,
    /// Whether the face's outside is the surface's natural side.
    pub natural: bool,
    /// The outside loop, then the holes: edges and whether each is used forwards. Seen
    /// from the face's outside, the first runs counter-clockwise and the others clockwise.
    pub loops: Vec<Vec<(usize, bool)>>,
}

/// A solid by its vertices, edges and shells. The first shell is the outside. The faces of
/// the others, each round a void, have their outside in the material, away from the void.
#[derive(Clone, Debug, PartialEq)]
pub struct ExactSolid {
    pub vertices: Vec<[f64; 3]>,
    pub edges: Vec<ExactEdge>,
    pub shells: Vec<Vec<ExactFace>>,
}

impl AssemblyBuilder {
    /// Adds `solid` to `product`'s shape. Returns the solid and its faces, shell by shell.
    pub fn exact(
        &mut self,
        product: ProductId,
        solid: &ExactSolid,
    ) -> Result<(RecordId, Vec<RecordId>), PrismError> {
        let missing = |what: &str| PrismError(format!("a {what} that isn't there is used"));
        let vertices: Vec<RecordId> = solid.vertices.iter().map(|p| self.vertex(*p)).collect();
        let mut edges = Vec::new();
        for e in &solid.edges {
            let [Some(&from), Some(&to)] = e.ends.map(|v| vertices.get(v)) else {
                return Err(missing("vertex"));
            };
            let curve = self.exact_curve(&e.curve);
            edges.push(self.edge(from, to, curve, true));
        }
        let mut shells = Vec::new();
        let mut all = Vec::new();
        for faces in &solid.shells {
            let mut built = Vec::new();
            for face in faces {
                built.push(
                    self.exact_face(face, &edges)
                        .ok_or_else(|| missing("edge"))?,
                );
            }
            all.extend(&built);
            shells.push(self.m.add(Shell {
                kind: ShellKind::Closed,
                name: String::new(),
                cfs_faces: built,
            }));
        }
        let mut shells = shells.into_iter();
        let outer = (shells.next()).ok_or_else(|| PrismError("the solid has no shell".into()))?;
        let voids: Vec<RecordId> = shells
            .map(|closed_shell_element| {
                self.m.add(OrientedClosedShell {
                    name: String::new(),
                    cfs_faces: Derived,
                    closed_shell_element,
                    orientation: false,
                })
            })
            .collect();
        let name = String::new();
        let item = match voids.is_empty() {
            true => self.m.add(SolidBrep {
                kind: SolidKind::Manifold,
                name,
                outer,
            }),
            false => self.m.add(BrepWithVoids { name, outer, voids }),
        };
        if let Some(r) = self.m.get_mut::<Representation>(product.shape) {
            r.kind = RepresentationKind::AdvancedBrep;
            r.items.push(item);
        }
        Ok((item, all))
    }

    fn exact_face(&mut self, face: &ExactFace, edges: &[RecordId]) -> Option<RecordId> {
        let mut bounds = Vec::new();
        for (i, run) in face.loops.iter().enumerate() {
            let mut edge_list = Vec::new();
            for (edge, forward) in run {
                edge_list.push(self.oriented(*edges.get(*edge)?, *forward));
            }
            let bound = self.m.add(EdgeLoop {
                name: String::new(),
                edge_list,
            });
            bounds.push(self.m.add(FaceBound {
                kind: match i {
                    0 => FaceBoundKind::Outer,
                    _ => FaceBoundKind::Inner,
                },
                name: String::new(),
                bound,
                orientation: true,
            }));
        }
        let name = String::new();
        let face_geometry = match &face.surface {
            ExactSurface::Plane(axes) => {
                let position = self.axes(axes);
                self.m.add(Plane { name, position })
            }
            ExactSurface::Cylinder(axes, radius) => {
                let (position, radius) = (self.axes(axes), self.long(*radius));
                self.m.add(CylindricalSurface {
                    name,
                    position,
                    radius,
                })
            }
            ExactSurface::Cone(axes, radius, semi_angle) => {
                let (position, radius) = (self.axes(axes), self.long(*radius));
                self.m.add(ConicalSurface {
                    name,
                    position,
                    radius,
                    semi_angle: *semi_angle,
                })
            }
            ExactSurface::Sphere(axes, radius) => {
                let (position, radius) = (self.axes(axes), self.long(*radius));
                self.m.add(SphericalSurface {
                    name,
                    position,
                    radius,
                })
            }
            ExactSurface::Torus(axes, major, minor) => {
                let position = self.axes(axes);
                let [major_radius, minor_radius] = [major, minor].map(|r| self.long(*r));
                self.m.add(ToroidalSurface {
                    name,
                    position,
                    major_radius,
                    minor_radius,
                })
            }
            ExactSurface::Extrusion(curve, along) => {
                let swept_curve = self.exact_curve(curve);
                let orientation = self.direction(unit_or_own(*along));
                let extrusion_axis = self.m.add(Vector {
                    name: String::new(),
                    orientation,
                    magnitude: 1.0,
                });
                self.m.add(SurfaceOfLinearExtrusion {
                    name,
                    swept_curve,
                    extrusion_axis,
                })
            }
            ExactSurface::Revolution(curve, at, along) => {
                let swept_curve = self.exact_curve(curve);
                let location = self.point(*at);
                let axis = Some(self.direction(unit_or_own(*along)));
                let axis_position = self.m.add(Axis1Placement {
                    name: String::new(),
                    location,
                    axis,
                });
                self.m.add(SurfaceOfRevolution {
                    name,
                    swept_curve,
                    axis_position,
                })
            }
            ExactSurface::Spline(patch) => self.patch(patch),
        };
        Some(self.m.add(Face {
            kind: FaceKind::Advanced,
            name: String::new(),
            bounds,
            face_geometry,
            same_sense: face.natural,
        }))
    }

    fn exact_curve(&mut self, curve: &ExactCurve) -> RecordId {
        let name = String::new();
        match curve {
            ExactCurve::Line(at, along) => self.line(*at, unit_or_own(*along)),
            ExactCurve::Circle(axes, radius) => {
                let position = self.axes(axes);
                let radius = self.long(*radius);
                self.m.add(Circle {
                    name,
                    position,
                    radius,
                })
            }
            ExactCurve::Ellipse(axes, along, across) => {
                let position = self.axes(axes);
                let [semi_axis_1, semi_axis_2] = [along, across].map(|r| self.long(*r));
                self.m.add(Ellipse {
                    name,
                    position,
                    semi_axis_1,
                    semi_axis_2,
                })
            }
            ExactCurve::Parabola(axes, focal) => {
                let position = self.axes(axes);
                let focal_dist = self.long(*focal);
                self.m.add(Parabola {
                    name,
                    position,
                    focal_dist,
                })
            }
            ExactCurve::Hyperbola(axes, along, across) => {
                let position = self.axes(axes);
                let [semi_axis, semi_imag_axis] = [along, across].map(|r| self.long(*r));
                self.m.add(Hyperbola {
                    name,
                    position,
                    semi_axis,
                    semi_imag_axis,
                })
            }
            ExactCurve::Part(whole, [from, to]) => {
                let basis_curve = self.exact_curve(whole);
                let at = |t: &f64| vec![Trim::Parameter(*t)];
                self.m.add(TrimmedCurve {
                    name,
                    basis_curve,
                    trim_1: at(from),
                    trim_2: at(to),
                    sense_agreement: true,
                    master_representation: EnumValue::new("PARAMETER"),
                })
            }
            ExactCurve::Spline(s) => {
                let closed = match &s.poles[..] {
                    [(first, _), .., (last, _)] => near(first, last),
                    _ => false,
                };
                let (knots, knot_multiplicities) = split(&s.knots);
                let record = BSplineCurve {
                    name,
                    degree: s.degree as i64,
                    control_points_list: s.poles.iter().map(|(p, _)| self.point(*p)).collect(),
                    curve_form: EnumValue("UNSPECIFIED".into()),
                    closed_curve: logical(closed),
                    self_intersect: Logical::False,
                    knot_multiplicities,
                    knots,
                    knot_spec: EnumValue("UNSPECIFIED".into()),
                    weights: (s.poles.iter().any(|(_, w)| *w != 1.0))
                        .then(|| s.poles.iter().map(|(_, w)| *w).collect()),
                };
                self.m.add(record)
            }
        }
    }

    fn patch(&mut self, s: &ExactPatch) -> RecordId {
        let [u, v] = &s.knots;
        let ((u_knots, u_multiplicities), (v_knots, v_multiplicities)) = (split(u), split(v));
        let (first, last) = (&s.poles[0], &s.poles[s.poles.len() - 1]);
        let u_closed = first.iter().zip(last).all(|(a, b)| near(&a.0, &b.0));
        let v_closed = (s.poles.iter()).all(|row| near(&row[0].0, &row[row.len() - 1].0));
        let record = BSplineSurface {
            name: String::new(),
            u_degree: s.degrees[0] as i64,
            v_degree: s.degrees[1] as i64,
            control_points_list: (s.poles.iter())
                .map(|row| row.iter().map(|(p, _)| self.point(*p)).collect())
                .collect(),
            surface_form: EnumValue("UNSPECIFIED".into()),
            u_closed: logical(u_closed),
            v_closed: logical(v_closed),
            self_intersect: Logical::False,
            u_multiplicities,
            v_multiplicities,
            u_knots,
            v_knots,
            knot_spec: EnumValue("UNSPECIFIED".into()),
            weights: (s.poles.iter().flatten().any(|(_, w)| *w != 1.0)).then(|| {
                (s.poles.iter())
                    .map(|row| row.iter().map(|(_, w)| *w).collect())
                    .collect()
            }),
        };
        self.m.add(record)
    }

    fn axes(&mut self, a: &Axes) -> RecordId {
        self.axis(a.at, Some(a.z), Some(a.x))
    }
}

/// `v` made one long; one that already is stays as it was given.
fn unit_or_own(v: [f64; 3]) -> [f64; 3] {
    let long = v.iter().map(|v| v * v).sum::<f64>();
    if (long - 1.0).abs() < 1e-15 {
        v
    } else {
        unit(v)
    }
}

/// Whether two poles are one, but for rounding.
fn near(a: &[f64; 3], b: &[f64; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 1e-9)
}

fn logical(is: bool) -> Logical {
    if is { Logical::True } else { Logical::False }
}

fn split(knots: &[(f64, u32)]) -> (Vec<f64>, Vec<i64>) {
    knots
        .iter()
        .map(|(t, count)| (*t, i64::from(*count)))
        .unzip()
}
