//! A package's solid as `reda-step` writes one: the same surfaces, edges and shells, in
//! mm, with nothing fitted. The 3D view meshes it and the STEP export writes it, so both
//! show the same solid.

use std::collections::BTreeMap;

use reda_model::Uuid;
use reda_package::brep::{OpenCurve, OpenSurface};
use reda_package::geometry::{
    Arc, Basis, Brep, CadCurve, CadSurface, EdgeCurve, Point, Prism, Shape,
};
use reda_package::{Package, Real, solid};
use reda_step::RecordId;
use reda_step::build::{
    self, Arc2, AssemblyBuilder, Axes, ExactCurve, ExactEdge, ExactFace, ExactPatch, ExactSolid,
    ExactSpline, ExactSurface, ProductId, ProfileEdge,
};

/// A solid written into a STEP model.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub solid: RecordId,
    /// Its faces: a prism's bottom, top and then walls in the order of its profile, a
    /// cylinder's bottom, top and two halves, and a `brep`'s in the order of its rows.
    pub faces: Vec<RecordId>,
}

/// Writes `solid` into `product`'s shape. `Err` says why it can't be written exactly.
pub fn write(
    b: &mut AssemblyBuilder,
    product: ProductId,
    package: &Package,
    solid: Uuid,
) -> Result<Written, String> {
    let shape = package.solid(solid).ok_or("there is no such solid")?;
    if !package.is_proven(solid) {
        let kind = shape.name();
        return Err(format!("REDA hasn't proved this {kind} closed and sound"));
    }
    let failed = |e: build::PrismError| e.to_string();
    let prism = match shape {
        Shape::Prism(p) => prism(p),
        Shape::Cylinder(c) => {
            let radius = mm(c.radius);
            let half = |x: f64| ProfileEdge {
                from: [x, 0.0],
                arc: Some(Arc2 {
                    centre: [0.0; 2],
                    radius: None,
                    ccw: true,
                }),
            };
            build::Prism {
                outer: vec![half(radius), half(-radius)],
                holes: Vec::new(),
                bottom: 0.0,
                top: mm(c.depth),
            }
        }
        Shape::Brep(_) | Shape::RoundSweep(_) | Shape::TraceExtrusion(_) => {
            let row = package.topology(solid).ok_or("REDA can't work it out")?;
            let exact =
                brep(package, solid, row).ok_or("it has a surface STEP export can't write")?;
            let (solid, faces) = b.exact(product, &exact).map_err(failed)?;
            return Ok(Written { solid, faces });
        }
        _ => return Err(format!("STEP export can't write a {}", shape.name())),
    };
    let built = b.prism(product, &prism).map_err(failed)?;
    let mut faces = vec![built.bottom, built.top];
    faces.extend(&built.outer);
    Ok(Written {
        solid: built.solid,
        faces,
    })
}

/// How far writing `solid` in decimals may move a point of it, in nm: zero unless it has
/// places no finite decimal writes, or is a winding, whose helix STEP has no surface for.
pub fn movement(package: &Package, solid: Uuid) -> f64 {
    let Some(row) = package.topology(solid) else {
        return 0.0;
    };
    let mut moved = Moved::default();
    for v in &row.vertices {
        moved.point(&v.1);
    }
    for face in row.shells.iter().flat_map(|s| &s.1) {
        moved.surface(&face.surface);
    }
    for edge in &row.edges {
        if let Some(EdgeCurve::Exact(curve)) = &edge.curve {
            moved.curve(curve);
        }
    }
    let sweep = package.sweep(solid);
    let rounded = match sweep {
        // Worked out in binary64 a few operations deep.
        Some(sweep) if !sweep.exact => moved.furthest * 1e6 * f64::EPSILON * 16.0,
        _ => 0.0,
    };
    moved.most() + rounded + sweep.map_or(0.0, |sweep| sweep.error)
}

/// The largest rounding of each sort of number a solid has.
#[derive(Default)]
struct Moved {
    /// The furthest any point is from the origin.
    furthest: f64,
    /// Of where things are, of the turns that act over the whole solid, and of sizes.
    place: f64,
    turn: f64,
    size: f64,
    /// Of a spline's knots and weights, which nothing bounds here.
    shape: f64,
}

impl Moved {
    fn raise(to: &mut f64, list: &[Real]) {
        *to = list.iter().map(Real::decimal_error).fold(*to, f64::max);
    }

    fn point(&mut self, p: &Point<3>) {
        Moved::raise(&mut self.place, &p.0);
        self.furthest = p.f64().iter().fold(self.furthest, |m, v| m.max(v.abs()));
    }

    fn turn(&mut self, v: &Point<3>) {
        Moved::raise(&mut self.turn, &v.0);
    }

    fn basis(&mut self, b: &Basis<3>, sizes: &[&Real]) {
        self.point(&b.0);
        self.turn(&b.1);
        self.turn(&b.2);
        if let Some(z) = &b.3 {
            self.turn(z);
        }
        for r in sizes {
            self.size = self.size.max(r.decimal_error());
        }
    }

    fn poles(&mut self, list: &[(Point<3>, Real)]) {
        for (p, weight) in list {
            self.point(p);
            self.shape = self.shape.max(weight.decimal_error());
        }
    }

    fn knots(&mut self, list: &[(Real, u32)]) {
        for (t, _) in list {
            self.shape = self.shape.max(t.decimal_error());
        }
    }

    fn curve(&mut self, c: &CadCurve<3>) {
        match c {
            CadCurve::Line { origin, direction } => {
                self.point(origin);
                self.turn(direction);
            }
            CadCurve::Circle { basis, radius } => self.basis(basis, &[radius]),
            // A focal length acts by its square.
            CadCurve::Parabola { basis, focal } => {
                self.basis(basis, &[]);
                self.shape = self.shape.max(focal.decimal_error());
            }
            CadCurve::Ellipse {
                basis,
                major,
                minor,
            }
            | CadCurve::Hyperbola {
                basis,
                major,
                minor,
            } => self.basis(basis, &[major, minor]),
            CadCurve::Spline(s) => {
                self.knots(&s.knots);
                self.poles(&s.poles);
            }
        }
    }

    fn surface(&mut self, s: &CadSurface) {
        match s {
            CadSurface::Plane(b) => self.basis(b, &[]),
            CadSurface::Cylinder { basis, radius } | CadSurface::Sphere { basis, radius } => {
                self.basis(basis, &[radius]);
            }
            CadSurface::Cone {
                basis,
                angle,
                radius,
            } => {
                self.basis(basis, &[radius]);
                self.turn = self.turn.max(angle.decimal_error());
            }
            CadSurface::Torus {
                basis,
                major,
                minor,
            } => self.basis(basis, &[major, minor]),
            CadSurface::Extrusion { curve, direction } => {
                self.curve(curve);
                self.turn(direction);
            }
            CadSurface::Revolution {
                curve,
                origin,
                axis,
            } => {
                self.curve(curve);
                self.point(origin);
                self.turn(axis);
            }
            CadSurface::Spline { u, v, poles } => {
                self.knots(&u.knots);
                self.knots(&v.knots);
                poles.iter().for_each(|row| self.poles(row));
            }
        }
    }

    /// Each error may be along all three axes, and a turn acts over the solid's length
    /// both ways from any origin on it.
    fn most(&self) -> f64 {
        if self.shape > 0.0 {
            return f64::INFINITY;
        }
        let nm = self.place + 2.0 * self.size + 4.0 * self.turn * self.furthest;
        3f64.sqrt() * nm * 1e6
    }
}

fn mm(nm: i64) -> f64 {
    nm as f64 / 1e6
}

fn prism(p: &Prism) -> build::Prism {
    let radius = |a: &Arc, from: [i64; 2], to: [i64; 2]| {
        (solid::radius_mismatch(a, from, to) > 0.0).then(|| solid::arc_radius(a, from, to) / 1e6)
    };
    let outer = solid::edges(p).map(|(corner, next)| ProfileEdge {
        from: corner.at.map(mm),
        arc: corner.arc.map(|a| Arc2 {
            centre: a.centre.map(mm),
            radius: radius(&a, corner.at, next.at),
            ccw: a.counter_clockwise,
        }),
    });
    build::Prism {
        outer: outer.collect(),
        holes: Vec::new(),
        bottom: 0.0,
        top: mm(p.depth),
    }
}

/// The axes of a basis, right-handed whatever the basis is: X and Z stay.
fn axes(b: &Basis<3>) -> Axes {
    let (x, y) = (b.1.f64(), b.2.f64());
    let z = b.3.as_ref().map_or_else(|| cross(x, y), Point::f64);
    Axes {
        at: b.0.f64(),
        z,
        x,
    }
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The axes of a curve, which runs from X to Y whatever way the basis has its Z.
fn running(basis: &Basis<3>) -> Axes {
    let mut axes = axes(basis);
    let turned = cross(basis.1.f64(), basis.2.f64());
    if (0..3).map(|i| turned[i] * axes.z[i]).sum::<f64>() < 0.0 {
        axes.z = axes.z.map(|v| -v);
    }
    axes
}

/// A curve; of a spline only what lies between `ends`, or all of it.
fn curve(c: &CadCurve<3>, ends: Option<[f64; 2]>) -> Option<ExactCurve> {
    Some(match c {
        CadCurve::Line { origin, direction } => ExactCurve::Line(origin.f64(), direction.f64()),
        CadCurve::Circle { basis, radius } => ExactCurve::Circle(running(basis), radius.f64()),
        CadCurve::Ellipse {
            basis,
            major,
            minor,
        } => ExactCurve::Ellipse(running(basis), major.f64(), minor.f64()),
        CadCurve::Parabola { basis, focal } => ExactCurve::Parabola(running(basis), focal.f64()),
        CadCurve::Hyperbola {
            basis,
            major,
            minor,
        } => ExactCurve::Hyperbola(running(basis), major.f64(), minor.f64()),
        CadCurve::Spline(s) => {
            let open = OpenCurve::of(s, ends)?;
            ExactCurve::Spline(ExactSpline {
                degree: open.degree,
                knots: open.knots,
                poles: open.poles,
            })
        }
    })
}

/// A proven `brep`; `None` when it has an edge given as a trace.
fn brep(package: &Package, solid: Uuid, row: &Brep) -> Option<ExactSolid> {
    let proof = package.proof(solid)?;
    let vertices: BTreeMap<i64, usize> = (row.vertices.iter().enumerate())
        .map(|(i, v)| (v.0, i))
        .collect();
    // A side collapsed to a point has no edge in STEP: its loop goes on from the vertex.
    let mut numbers = BTreeMap::new();
    let mut edges = Vec::new();
    for edge in &row.edges {
        let curve = match &edge.curve {
            None => continue,
            Some(EdgeCurve::Exact(c)) => curve(c, Some([0, 1].map(|k| edge.interval.0[k].f64())))?,
            Some(EdgeCurve::Trace(_)) => return None,
        };
        // The positive one is where it starts.
        let [a, b] = edge.vertices;
        let (from, to) = if a > 0 { (a, b) } else { (b, a) };
        let ends = [*vertices.get(&from.abs())?, *vertices.get(&to.abs())?];
        numbers.insert(edge.id, edges.len());
        edges.push(ExactEdge { ends, curve });
    }
    let mut shells = Vec::new();
    let mut count = 0;
    for (s, shell) in row.shells.iter().enumerate() {
        let mut faces = Vec::new();
        for face in &shell.1 {
            let surface = surface(&face.surface, proof.face_height(count))?;
            // A void's shell is written facing the material, and used inside out.
            let natural = proof.faces_out(count) == (s == 0);
            count += 1;
            // Loops run counter-clockwise in the surface's parameters, which is the other
            // way round seen from behind.
            let as_drawn = (shell.0 * face.sign > 0) == (s == 0);
            let loops = face.loops.iter().map(|list| {
                let mut run: Vec<(usize, bool)> = (list.iter())
                    .filter_map(|u| Some((*numbers.get(&u.0.abs())?, (u.0 > 0) == as_drawn)))
                    .collect();
                if !as_drawn {
                    run.reverse();
                }
                run
            });
            faces.push(ExactFace {
                surface,
                natural,
                loops: loops.collect(),
            });
        }
        shells.push(faces);
    }
    Some(ExactSolid {
        vertices: row.vertices.iter().map(|v| v.1.f64()).collect(),
        edges,
        shells,
    })
}

/// `height` is where the face lies in the second parameter.
fn surface(s: &CadSurface, height: Option<[f64; 2]>) -> Option<ExactSurface> {
    Some(match s {
        CadSurface::Plane(basis) => ExactSurface::Plane(axes(basis)),
        CadSurface::Cylinder { basis, radius } => ExactSurface::Cylinder(axes(basis), radius.f64()),
        CadSurface::Sphere { basis, radius } => ExactSurface::Sphere(axes(basis), radius.f64()),
        CadSurface::Cone {
            basis,
            angle,
            radius,
        } => {
            let (mut axes, mut angle) = (axes(basis), angle.f64());
            // STEP's cones open along their axis.
            if angle < 0.0 {
                axes.z = axes.z.map(|v| -v);
                angle = -angle;
            }
            ExactSurface::Cone(axes, radius.f64(), angle)
        }
        CadSurface::Torus {
            basis,
            major,
            minor,
        } => ExactSurface::Torus(axes(basis), major.f64(), minor.f64()),
        CadSurface::Extrusion {
            curve: c,
            direction,
        } => ExactSurface::Extrusion(curve(c, None)?, direction.f64()),
        CadSurface::Revolution {
            curve: c,
            origin,
            axis,
        } => {
            // A whole ellipse crosses the axis and draws the surface twice, which readers
            // can't tell the sides of; only the face's part of it doesn't.
            let part = match (c, height) {
                (CadCurve::Circle { .. } | CadCurve::Ellipse { .. }, Some(height)) => {
                    ExactCurve::Part(Box::new(curve(c, None)?), height)
                }
                _ => curve(c, height)?,
            };
            ExactSurface::Revolution(part, origin.f64(), axis.f64())
        }
        CadSurface::Spline { u, v, poles } => {
            let open = OpenSurface::of(u, v, poles)?;
            ExactSurface::Spline(ExactPatch {
                degrees: open.degrees,
                knots: open.knots,
                poles: open.poles,
            })
        }
    })
}
