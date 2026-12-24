//! The rows of `geometry.json`: solids, the surfaces they are built on, and the
//! occurrences that place them.
//! Every number is kept as written.

use reda_model::Uuid;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::real::Real;

/// A point or vector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point<const N: usize>(pub [Real; N]);

impl<const N: usize> Point<N> {
    pub fn f64(&self) -> [f64; N] {
        std::array::from_fn(|i| self.0[i].f64())
    }
}

impl<'de, const N: usize> Deserialize<'de> for Point<N> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Point<N>, D::Error> {
        let list = Vec::<Real>::deserialize(d)?;
        (list.try_into().map(Point))
            .map_err(|l: Vec<Real>| D::Error::invalid_length(l.len(), &"a point"))
    }
}

/// An origin and right-handed orthogonal unit X and Y; Z is their cross product.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Frame {
    pub origin: Point<3>,
    pub x: Point<3>,
    pub y: Point<3>,
}

/// One row of `geometry.json`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Geometry {
    pub id: Uuid,
    #[serde(flatten)]
    pub shape: Shape,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Shape {
    // Solids.
    Prism(Prism),
    Cylinder(Cylinder),
    Brep(Box<Brep>),
    RoundSweep(Box<RoundSweep>),
    TraceExtrusion(Box<TraceExtrusion>),
    /// A surface that sweeps and traces refer to; never placed by itself.
    Support {
        surface: Box<Surface>,
    },
    // Occurrences.
    Instance(Instance),
    Placement(Placement),
    /// Several occurrences, placed together by whatever targets this row.
    Assembly {
        children: Vec<Uuid>,
    },
}

impl Shape {
    pub fn is_solid(&self) -> bool {
        matches!(
            self,
            Shape::Prism(_)
                | Shape::Cylinder(_)
                | Shape::Brep(_)
                | Shape::RoundSweep(_)
                | Shape::TraceExtrusion(_)
        )
    }

    /// What it places, when it is an occurrence.
    pub fn target(&self) -> Option<Uuid> {
        match self {
            Shape::Instance(i) => Some(i.target),
            Shape::Placement(p) => Some(p.target),
            _ => None,
        }
    }

    /// Its `type`, as written.
    pub fn name(&self) -> &'static str {
        match self {
            Shape::Prism(_) => "prism",
            Shape::Cylinder(_) => "cylinder",
            Shape::Brep(_) => "brep",
            Shape::RoundSweep(_) => "roundSweep",
            Shape::TraceExtrusion(_) => "traceExtrusion",
            Shape::Support { .. } => "support",
            Shape::Instance(_) => "instance",
            Shape::Placement(_) => "placement",
            Shape::Assembly { .. } => "assembly",
        }
    }
}

/// An XY profile extruded from z = 0 to `depth`, in nm.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Prism {
    pub depth: i64,
    pub profile: Vec<Corner>,
}

/// A corner of a profile, and how the edge to the next one runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Corner {
    pub at: [i64; 2],
    /// `None` for a straight edge.
    pub arc: Option<Arc>,
}

/// An arc's centre and direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arc {
    pub counter_clockwise: bool,
    pub centre: [i64; 2],
}

impl<'de> Deserialize<'de> for Corner {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Corner, D::Error> {
        match Vec::<i64>::deserialize(d)?[..] {
            [x, y] => Ok(Corner {
                at: [x, y],
                arc: None,
            }),
            [x, y, sign, cx, cy] => Ok(Corner {
                at: [x, y],
                arc: Some(Arc {
                    counter_clockwise: sign > 0,
                    centre: [cx, cy],
                }),
            }),
            ref other => Err(D::Error::invalid_length(
                other.len(),
                &"a corner of 2 or 5 numbers",
            )),
        }
    }
}

/// A round bar about Z from z = 0 to `depth`, in nm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Cylinder {
    pub radius: i64,
    pub depth: i64,
}

/// A short occurrence: stood up about X, turned by quarters about Z, then moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Instance {
    pub nm: [i64; 3],
    pub target: Uuid,
    pub turn: u8,
    #[serde(default)]
    pub upright: bool,
}

/// An occurrence in any rigid frame.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Placement {
    pub target: Uuid,
    pub frame: Frame,
}

/// Explicit topology in units of 1,000,000 nm.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Brep {
    pub vertices: Vec<Vertex>,
    pub edges: Vec<Edge>,
    /// The first encloses the outside, the others voids.
    pub shells: Vec<Shell>,
    #[serde(default)]
    pub allowance_nm: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Vertex(pub i64, pub Point<3>, pub Real);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Edge {
    pub id: i64,
    /// Signed: positive is the start, negative the end.
    pub vertices: [i64; 2],
    pub interval: Point<2>,
    /// `None` for a side collapsed to a vertex.
    pub curve: Option<EdgeCurve>,
    pub tolerance: Real,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum EdgeCurve {
    Trace(Trace),
    Exact(CadCurve<3>),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Shell(pub i8, pub Vec<Face>);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Face {
    pub id: Uuid,
    pub sign: i8,
    pub surface: CadSurface,
    pub loops: Vec<Vec<EdgeUse>>,
    pub tolerance: Real,
}

/// A signed edge, and its curve in the face's parameters.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct EdgeUse(pub i64, pub CadCurve<2>);

/// An origin, X, Y and Z; no Z in a face's parameters.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Basis<const N: usize>(
    pub Point<N>,
    pub Point<N>,
    pub Point<N>,
    pub Option<Point<N>>,
);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Spline<const N: usize> {
    pub degree: u32,
    pub periodic: bool,
    pub knots: Vec<(Real, u32)>,
    /// Cartesian poles and their weights.
    pub poles: Vec<(Point<N>, Real)>,
}

/// A curve of a `brep`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CadCurve<const N: usize> {
    Line {
        origin: Point<N>,
        direction: Point<N>,
    },
    Spline(Spline<N>),
    Circle {
        basis: Basis<N>,
        radius: Real,
    },
    Parabola {
        basis: Basis<N>,
        focal: Real,
    },
    Ellipse {
        basis: Basis<N>,
        major: Real,
        minor: Real,
    },
    Hyperbola {
        basis: Basis<N>,
        major: Real,
        minor: Real,
    },
}

/// A surface of a `brep`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CadSurface {
    Plane(Basis<3>),
    Cylinder {
        basis: Basis<3>,
        radius: Real,
    },
    Sphere {
        basis: Basis<3>,
        radius: Real,
    },
    Cone {
        basis: Basis<3>,
        /// Half the angle at its tip, in radians.
        angle: Real,
        /// The radius at the origin.
        radius: Real,
    },
    Torus {
        basis: Basis<3>,
        major: Real,
        minor: Real,
    },
    Extrusion {
        curve: CadCurve<3>,
        direction: Point<3>,
    },
    Revolution {
        curve: CadCurve<3>,
        origin: Point<3>,
        axis: Point<3>,
    },
    Spline {
        u: SplineAxis,
        v: SplineAxis,
        poles: Vec<Vec<(Point<3>, Real)>>,
    },
}

/// One direction of a spline surface.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct SplineAxis {
    pub degree: u32,
    pub periodic: bool,
    pub knots: Vec<(Real, u32)>,
}

/// The items after a tuple's tag, taken in order.
struct Items(String, std::vec::IntoIter<Value>);

impl Items {
    fn of<'de, D: Deserializer<'de>>(d: D) -> Result<Items, D::Error> {
        let mut items = Vec::<Value>::deserialize(d)?.into_iter();
        match items.next() {
            Some(Value::String(tag)) => Ok(Items(tag, items)),
            _ => Err(D::Error::custom("a tag was expected first")),
        }
    }

    fn next<T: serde::de::DeserializeOwned, E: serde::de::Error>(&mut self) -> Result<T, E> {
        let value = self.1.next().ok_or_else(|| E::custom("too few items"))?;
        serde_json::from_value(value).map_err(E::custom)
    }
}

impl<'de, const N: usize> Deserialize<'de> for CadCurve<N> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<CadCurve<N>, D::Error> {
        let mut i = Items::of(d)?;
        Ok(match i.0.as_str() {
            "line" => CadCurve::Line {
                origin: i.next()?,
                direction: i.next()?,
            },
            "spline" => CadCurve::Spline(Spline {
                degree: i.next()?,
                periodic: i.next()?,
                knots: i.next()?,
                poles: i.next()?,
            }),
            "Circle" => CadCurve::Circle {
                basis: i.next()?,
                radius: i.next()?,
            },
            "Parabola" => CadCurve::Parabola {
                basis: i.next()?,
                focal: i.next()?,
            },
            "Ellipse" => CadCurve::Ellipse {
                basis: i.next()?,
                major: i.next()?,
                minor: i.next()?,
            },
            "Hyperbola" => CadCurve::Hyperbola {
                basis: i.next()?,
                major: i.next()?,
                minor: i.next()?,
            },
            other => return Err(D::Error::custom(format!("no curve {other}"))),
        })
    }
}

impl<'de> Deserialize<'de> for CadSurface {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<CadSurface, D::Error> {
        let mut i = Items::of(d)?;
        Ok(match i.0.as_str() {
            "Plane" => CadSurface::Plane(i.next()?),
            "CylindricalSurface" => CadSurface::Cylinder {
                basis: i.next()?,
                radius: i.next()?,
            },
            "SphericalSurface" => CadSurface::Sphere {
                basis: i.next()?,
                radius: i.next()?,
            },
            "ConicalSurface" => CadSurface::Cone {
                basis: i.next()?,
                angle: i.next()?,
                radius: i.next()?,
            },
            "ToroidalSurface" => CadSurface::Torus {
                basis: i.next()?,
                major: i.next()?,
                minor: i.next()?,
            },
            "SurfaceOfLinearExtrusion" => CadSurface::Extrusion {
                curve: i.next()?,
                direction: i.next()?,
            },
            "SurfaceOfRevolution" => CadSurface::Revolution {
                curve: i.next()?,
                origin: i.next()?,
                axis: i.next()?,
            },
            "BSplineSurface" => CadSurface::Spline {
                u: i.next()?,
                v: i.next()?,
                poles: i.next()?,
            },
            other => return Err(D::Error::custom(format!("no surface {other}"))),
        })
    }
}

/// A curve on a named support: its parameters, and the interval of them it covers.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Trace {
    pub support: Uuid,
    pub uv: Curve<2>,
    pub interval: Point<2>,
}

/// A curve on a chart, over an interval.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Span {
    #[serde(alias = "curve")]
    pub uv: Curve<2>,
    pub interval: Point<2>,
}

/// A curve of a support, a trace or a trim, in nm or in the support's parameters.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Curve<const N: usize> {
    Line {
        origin: Point<N>,
        direction: Point<N>,
    },
    Conic {
        center: Point<N>,
        x: Point<N>,
        y: Point<N>,
        kind: Conic,
    },
    /// Each pole's Cartesian point and then its weight.
    Spline {
        axis: SplineAxis,
        poles: Vec<Vec<Real>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Conic {
    Ellipse,
    Hyperbola,
    Parabola,
}

/// The surface of a support, in nm.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Surface {
    Plane {
        frame: Frame,
    },
    Cylinder {
        frame: Frame,
        radius: Real,
    },
    Cone {
        frame: Frame,
        radius: Real,
        slope: Real,
    },
    Sphere {
        frame: Frame,
        radius: Real,
    },
    Torus {
        frame: Frame,
        major: Real,
        minor: Real,
    },
    Extrusion {
        curve: Curve<3>,
        direction: Point<3>,
    },
    Revolution {
        frame: Frame,
        curve: Curve<3>,
    },
    Spline {
        u: SplineAxis,
        v: SplineAxis,
        poles: Vec<Vec<Point<4>>>,
    },
}

impl Surface {
    pub fn frame(&self) -> Option<&Frame> {
        match self {
            Surface::Plane { frame }
            | Surface::Cylinder { frame, .. }
            | Surface::Cone { frame, .. }
            | Surface::Sphere { frame, .. }
            | Surface::Torus { frame, .. }
            | Surface::Revolution { frame, .. } => Some(frame),
            Surface::Extrusion { .. } | Surface::Spline { .. } => None,
        }
    }
}

/// A round or tubular section swept along a trace.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RoundSweep {
    pub trace: Trace,
    /// Inner and outer, in nm.
    pub radii: [i64; 2],
    /// Straight lengths added at the start and the end.
    pub tails: [i64; 2],
}

/// A trimmed support swept along a vector.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceExtrusion {
    pub support: Uuid,
    /// The outside, then the holes.
    pub loops: Vec<Vec<Span>>,
    pub vector: Point<3>,
    pub allowance_nm: Real,
}
