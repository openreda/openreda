//! Copper shapes on the board: the [grown shapes](reda_model::geom::grown) of Pads,
//! Tracks and Vias, placed by their Footprint instance and boxed for the R-tree index.

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{FootprintInstance, FreePad, GraphicShape, Pad, Side, TrackGeometry};
use rstar::AABB;

pub(crate) use reda_model::geom::grown::{Core, P, Prim, Shape, arc_points};

/// The board's ways to make and box a [`Shape`].
pub(crate) trait BoardShape {
    /// A Track's copper: its centreline grown by half the width; an arc as its true arc.
    fn track(geometry: &TrackGeometry, width: reda_model::geom::Nm) -> Shape;
    /// A Pad's copper as placed on the board by `instance`.
    fn pad(instance: &FootprintInstance, pad: &Pad) -> Shape;
    /// A Free Pad's copper: it is drawn in board coordinates.
    fn free_pad(pad: &FreePad) -> Shape;
    /// The box the R-tree indexes it by.
    fn envelope(&self) -> AABB<P>;
}

impl BoardShape for Shape {
    fn track(geometry: &TrackGeometry, width: reda_model::geom::Nm) -> Shape {
        match *geometry {
            TrackGeometry::Line { from, to } => Shape::chain(&[from, to], width.0 / 2),
            TrackGeometry::Arc { from, to, sweep } => Shape::arc(from, to, sweep, width.0 / 2),
        }
    }

    fn pad(instance: &FootprintInstance, pad: &Pad) -> Shape {
        let local = reda_model::footprint_copper::pad_shape(pad);
        Shape {
            prims: local
                .prims
                .into_iter()
                .map(|prim| Prim {
                    core: match prim.core {
                        Core::Seg(a, b) => {
                            Core::Seg(board_point(instance, a), board_point(instance, b))
                        }
                        Core::Poly(points) => Core::Poly(
                            points
                                .into_iter()
                                .map(|p| board_point(instance, p))
                                .collect(),
                        ),
                        Core::Arc(arc) => Core::Arc(arc.placed(|p| board_point(instance, p))),
                    },
                    radius: prim.radius,
                })
                .collect(),
        }
    }

    fn free_pad(pad: &FreePad) -> Shape {
        Shape::outline(&pad.outline(), |p| {
            let p = rotate(p, pad.rotation);
            [p[0] + pad.at.x.0, p[1] + pad.at.y.0]
        })
    }

    fn envelope(&self) -> AABB<P> {
        let (lo, hi) = self.bounds();
        AABB::from_corners(lo, hi)
    }
}

/// A point of a Footprint (relative to its origin) on the board: flipped for the bottom
/// side, then turned, then moved to the instance's position.
pub(crate) fn board_point(instance: &FootprintInstance, p: P) -> P {
    let p = match instance.side {
        Side::Top => p,
        Side::Bottom => [-p[0], p[1]],
    };
    let p = rotate(p, instance.rotation);
    [p[0] + instance.at.x.0, p[1] + instance.at.y.0]
}

/// `p` turned counter-clockwise about the origin; exact for quarter turns.
pub(crate) fn rotate(p: P, angle: Millideg) -> P {
    let (x, y) = reda_model::geom::rotate(p[0], p[1], angle);
    [x, y]
}

fn p(point: Point) -> [i64; 2] {
    [point.x.0, point.y.0]
}

/// A board graphic drawn with a round pen of `width`.
pub(crate) fn graphic_shape(shape: &GraphicShape, width: Nm) -> Shape {
    let (region, strokes) = shape.drawing(width);
    let mut prims = Vec::new();
    if let Some(corners) = region {
        prims.push(Prim {
            core: Core::Poly(corners.into_iter().map(p).collect()),
            radius: 0,
        });
    }
    for stroke in strokes {
        let points = arc_points(stroke.from, stroke.to, stroke.sweep);
        prims.extend(Shape::chain(&points, width.0 / 2).prims);
    }
    Shape { prims }
}

impl crate::PlacedText {
    /// The etched or drawn area, including glyph counters and any knockout.
    pub(crate) fn shape(&self) -> Shape {
        let mut prims: Vec<Prim> = self
            .strokes
            .iter()
            .map(|s| Prim {
                core: Core::Seg(p(s.a), p(s.b)),
                radius: self.stroke_width.0 / 2,
            })
            .collect();
        for triangle in self.fill.indices.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|i| p(self.fill.points[triangle[i] as usize]));
            // Rounding rotated corners to the board grid can collapse a triangle.
            // A filled triangle with zero area contributes no etched copper.
            let cross = i128::from(b[0] - a[0]) * i128::from(c[1] - a[1])
                - i128::from(b[1] - a[1]) * i128::from(c[0] - a[0]);
            if cross != 0 {
                prims.push(Prim {
                    core: Core::Poly(vec![a, b, c]),
                    radius: 0,
                });
            }
        }
        Shape { prims }
    }
}

/// A Plated Edge's copper: a line of no width along the edge, an arc as chords within
/// 1 µm of it.
pub(crate) fn plated_edge_shape(edge: &crate::plated::PlatedEdgeRef) -> Shape {
    Shape::chain(&arc_points(edge.from, edge.to, edge.sweep), 0)
}
