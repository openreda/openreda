//! Grown shapes as a Scene of their own, for a shade over the canvas: the Track Tool's
//! clearance display ("Clearance display").
//!
//! Each primitive becomes exact SDF primitives: a segment grown by `r` is a capsule `2r`
//! wide, round at both ends; a rectangle grown by `r` is one rectangle with corners of
//! radius `r`; any other convex polygon grown by `r` is the polygon filled plus a capsule
//! `2r` wide along each edge, so its corners are round; an arc is capsules along its
//! chords. The pieces overlap, so the Scene is drawn opaque into a Layer texture and
//! blended once ([`gpu::Target::composite`](crate::gpu::Target::composite)): one even shade
//! over the union.

use reda_model::Uuid;
use reda_model::geom::grown::{Core, P, Shape};
use reda_model::geom::{Millideg, Nm, Point};
use reda_text::Mesh;

use crate::color::ColorKey;
use crate::scene::{Item, Primitive, Scene, SceneLayer, SceneSource};

/// How far an arc's chords may stray from it, in nm: well under a pixel at any zoom the
/// shade is read at.
const ARC_TOLERANCE: f64 = 1_000.0;

/// `shapes` drawn in `color`, each primitive as its outline grown by its radius.
pub fn shade_scene<'a>(shapes: impl IntoIterator<Item = &'a Shape>, color: ColorKey) -> Scene {
    let mut scene = Scene::new(SceneSource::None);
    let mut push = |primitive| {
        scene.items.push(Item {
            object: Uuid::from_u128(0),
            child: None,
            layer: SceneLayer::Annotation,
            color,
            primitive,
            look: Default::default(),
        })
    };
    let point = |p: P| Point::new(Nm(p[0]), Nm(p[1]));
    for prim in shapes.into_iter().flat_map(|s| &s.prims) {
        let width = Nm(2 * prim.radius);
        let capsule = |a: P, b: P| Primitive::Capsule {
            a: point(a),
            b: point(b),
            width,
        };
        match &prim.core {
            Core::Seg(a, b) => push(capsule(*a, *b)),
            Core::Poly(corners) if let Some(rect) = rect(corners, prim.radius) => push(rect),
            Core::Poly(corners) => {
                let points: Vec<Point> = corners.iter().map(|c| point(*c)).collect();
                // A convex polygon: a fan from its first corner.
                let indices = (1..points.len().saturating_sub(1) as u32)
                    .flat_map(|i| [0, i, i + 1])
                    .collect();
                push(Primitive::Triangles(Mesh { points, indices }));
                if prim.radius > 0 {
                    for (i, a) in corners.iter().enumerate() {
                        push(capsule(*a, corners[(i + 1) % corners.len()]));
                    }
                }
            }
            arc @ Core::Arc(_) => {
                for pair in arc.chords(ARC_TOLERANCE).windows(2) {
                    push(capsule(pair[0], pair[1]));
                }
            }
        }
    }
    scene
}

/// The rectangle through `corners` grown by `radius`, as one rounded [`Primitive::Rect`];
/// `None` unless the four corners make a rectangle (any turn).
fn rect(corners: &[P], radius: i64) -> Option<Primitive> {
    let [a, b, c, d] = corners else {
        return None;
    };
    let v = |p: &P, q: &P| [(q[0] - p[0]) as i128, (q[1] - p[1]) as i128];
    let (ab, bc, dc) = (v(a, b), v(b, c), v(d, c));
    let square = ab[0] * bc[0] + ab[1] * bc[1] == 0;
    if !square || ab != dc || ab == [0, 0] || bc == [0, 0] {
        return None;
    }
    let len = |e: [i128; 2]| ((e[0] * e[0] + e[1] * e[1]) as f64).sqrt();
    let turn = (ab[1] as f64).atan2(ab[0] as f64).to_degrees();
    Some(Primitive::Rect {
        center: Point::new(Nm((a[0] + c[0]) / 2), Nm((a[1] + c[1]) / 2)),
        size: (
            Nm(len(ab).round() as i64 + 2 * radius),
            Nm(len(bc).round() as i64 + 2 * radius),
        ),
        rotation: Millideg((turn * 1_000.0).round() as i64),
        corner_radius: Nm(radius),
        stroke: None,
    })
}
