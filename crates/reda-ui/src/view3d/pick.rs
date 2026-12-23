//! Placing a Model Body by picking its geometry in the Footprint editor's 3D view,
//! the one edit the 3D view makes.
//! A selected Model Body's Properties start either pick with `view.3d.pick` (from 2D the
//! canvas switches to 3D first):
//!
//! - **Face on board:** the pointer snaps to a planar face of the Model, or a circular
//!   edge, and highlights it ([`reda_3d::Scene::face_pick`]); a click runs
//!   `library.footprint.body.face_on_board`.
//! - **Point to point:** the pointer snaps to a Hotspot of the Model
//!   ([`reda_3d::Scene::snap_on`]), then, once clicked, to a target on the Footprint (a Pad
//!   centre, the origin, a Hotspot of its graphics), all of which show; the second click
//!   runs `library.footprint.body.move_point_to`.
//!
//! Each pick ends in its one Command. Esc (`view.3d.measure {end}`, Measure's Esc) ends a
//! pick with none; so does leaving 3D. Nothing about a pick is stored.

use egui::epaint::Mesh as EguiMesh;
use egui::{Align2, Color32, Id, Order, Pos2, Rect, Shape, Stroke, Ui, pos2, vec2};
use reda_3d::{FacePick, FacePickKind, HotspotKind, Outline, Scene, Show, Source};
use reda_engine::model::geom::Point;
use reda_engine::model::{Body, Footprint, LibraryElement, Uuid};
use serde_json::{Value, json};

use super::Orbit;
use super::measure::project;
use crate::snap::{Hotspot, Shape as TargetShape, hotspot_label, hotspots};
use crate::theme::TokensExt as _;
use crate::{tr, widgets};

/// Which pick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickKind {
    FaceOnBoard,
    PointToPoint,
}

impl PickKind {
    /// Its name in `view.3d.pick`.
    pub fn name(self) -> &'static str {
        match self {
            PickKind::FaceOnBoard => "face_on_board",
            PickKind::PointToPoint => "point_to_point",
        }
    }

    fn title(self) -> String {
        match self {
            PickKind::FaceOnBoard => tr!("view3d-pick-face-on-board"),
            PickKind::PointToPoint => tr!("view3d-pick-point-to-point"),
        }
    }
}

/// A pick under way on the Footprint canvas in 3D.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    /// The Model Body it places.
    pub body: Uuid,
    pub kind: PickKind,
    /// Point to point's first pick, once made: the Model Hotspot, in the Model's own
    /// coordinates and on the board.
    pub from: Option<([f64; 3], [f64; 3])>,
}

impl Pick {
    pub fn new(body: Uuid, kind: PickKind) -> Pick {
        Pick {
            body,
            kind,
            from: None,
        }
    }
}

/// A Footprint target of Point to point: where it shows (board coordinates, mm) and what
/// it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub point: [f64; 3],
    pub kind: Hotspot,
}

/// The targets of Point to point on `footprint`, on the top of a board `thickness` mm
/// thick: its Pad centres (which are its holes' centres too), its origin and the Hotspots
/// of its graphics.
pub fn targets(footprint: &Footprint, thickness: f64) -> Vec<Target> {
    let mm = |p: Point| [p.x.0 as f64 / 1e6, p.y.0 as f64 / 1e6, thickness];
    let mut out: Vec<Target> = Vec::new();
    for t in hotspots::footprint(footprint) {
        if t.kind == Hotspot::TextAnchor {
            continue;
        }
        let at = match t.shape {
            TargetShape::Point(p) | TargetShape::Segment(p, _) => mm(p),
        };
        if !out.iter().any(|o| o.point == at && o.kind == t.kind) {
            out.push(Target {
                point: at,
                kind: t.kind,
            });
        }
    }
    out
}

/// What the pointer takes this frame.
#[derive(Clone, Debug)]
pub(crate) enum Hover {
    Face(FacePick),
    /// A Hotspot of the Model: in its own coordinates, on the board, and its kind.
    Model([f64; 3], [f64; 3], HotspotKind),
    Target(Target),
}

/// How near, in points on screen, a circular edge must come to the pointer to win over
/// its planar face, and a target to be taken.
const NEAR: f32 = 8.0;
const TARGET_NEAR: f32 = 24.0;

/// What the pointer at `pointer` takes for `pick` on `scene`, seen through `orbit` in
/// `rect`, with the Footprint's `targets`.
pub(crate) fn hover(
    scene: &Scene,
    show: &Show,
    orbit: &Orbit,
    rect: Rect,
    pointer: Pos2,
    pick: &Pick,
    targets: &[Target],
) -> Option<Hover> {
    let ray = orbit.ray(rect, pointer);
    let source = Source::Body(pick.body);
    match (pick.kind, pick.from) {
        (PickKind::FaceOnBoard, _) => {
            let near = f64::from(NEAR) * orbit.mm_per_point;
            scene.face_pick(&ray, show, source, near).map(Hover::Face)
        }
        (PickKind::PointToPoint, None) => scene
            .snap_on(&ray, show, source)
            .map(|s| Hover::Model(s.local, s.point, s.kind)),
        (PickKind::PointToPoint, Some(_)) => (targets.iter())
            .filter_map(|t| Some((t, project(orbit, rect, t.point)?.distance(pointer))))
            .filter(|(_, d)| *d <= TARGET_NEAR)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(t, _)| Hover::Target(*t)),
    }
}

/// A click on what the pointer takes, `hover`, during `pick` on Footprint `footprint`:
/// the Command the pick ends in, if this click ends it. Point to point's first click
/// only takes its Model Hotspot.
pub(crate) fn click(
    footprint: Uuid,
    pick: &mut Pick,
    hover: Option<&Hover>,
) -> Option<(String, Value)> {
    let nm = |mm: f64| (mm * 1e6).round() as i64;
    let point = |p: [f64; 3]| json!({"x": nm(p[0]), "y": nm(p[1]), "z": nm(p[2])});
    match (hover?, pick.from) {
        (Hover::Face(f), _) => Some((
            "library.footprint.body.face_on_board".to_owned(),
            json!({"footprint": footprint, "body": pick.body, "point": point(f.point),
                   "normal": {"x": f.normal[0], "y": f.normal[1], "z": f.normal[2]}}),
        )),
        (Hover::Model(local, board, _), None) => {
            pick.from = Some((*local, *board));
            None
        }
        (Hover::Target(t), Some((from, _))) => Some((
            "library.footprint.body.move_point_to".to_owned(),
            json!({"footprint": footprint, "body": pick.body, "from": point(from),
                   "to": {"x": nm(t.point[0]), "y": nm(t.point[1])}}),
        )),
        _ => None,
    }
}

/// Whether `body` is still a Model Body of the open Footprint `footprint` in `engine`.
pub(crate) fn still_placeable(engine: &reda_engine::Engine, footprint: Uuid, body: Uuid) -> bool {
    matches!(
        engine.element(footprint),
        Some(LibraryElement::Footprint(f)) if matches!(f.body(body), Some(Body::Model(_)))
    )
}

/// Draws `pick` over canvas `rect` (id `id`) seen through `orbit`: what to do, the
/// targets once Point to point needs one, what the pointer takes, highlighted, and its
/// name by the pointer, which is at `pointer` taking `hover`.
pub(crate) fn show(
    ui: &Ui,
    id: Id,
    rect: Rect,
    orbit: &Orbit,
    pick: &Pick,
    targets: &[Target],
    (pointer, hover): (Option<Pos2>, Option<&Hover>),
) {
    let t = ui.tokens();
    let painter = ui.painter().with_clip_rect(rect);
    let colour = t.color.accent.solid;
    let line = Stroke::new(t.stroke.accent_line, colour);
    let ring = Stroke::new(t.stroke.focus_ring, colour);
    let at = |p: [f64; 3]| project(orbit, rect, p);
    if let Some((_, board)) = pick.from
        && let Some(p) = at(board)
    {
        painter.circle_filled(p, 3.0, colour);
    }
    if pick.kind == PickKind::PointToPoint && pick.from.is_some() {
        for target in targets {
            if let Some(p) = at(target.point) {
                painter.circle_stroke(p, 3.0, Stroke::new(t.stroke.accent_line, colour));
            }
        }
    }
    let what = match hover {
        Some(Hover::Face(f)) => {
            match &f.outline {
                Outline::Triangles(triangles) => {
                    painter.add(face_mesh(triangles, &at, t.color.accent.subtle));
                }
                Outline::Loop(points) => {
                    let points: Vec<Pos2> = points.iter().filter_map(|&p| at(p)).collect();
                    painter.add(Shape::closed_line(points, line));
                }
            }
            Some(match f.kind {
                FacePickKind::Face => tr!("view3d-pick-face"),
                FacePickKind::CircularEdge => tr!("view3d-pick-circle"),
                FacePickKind::Facets => tr!("view3d-pick-facets"),
            })
        }
        Some(Hover::Model(_, board, kind)) => {
            if let Some(p) = at(*board) {
                painter.circle_stroke(p, 5.0, ring);
            }
            Some(match kind {
                HotspotKind::Vertex => tr!("view3d-hotspot-vertex"),
                HotspotKind::EdgeMidpoint => tr!("view3d-hotspot-edge-midpoint"),
                HotspotKind::Centre => tr!("view3d-hotspot-centre"),
                HotspotKind::FaceCentre => tr!("view3d-hotspot-face-centre"),
            })
        }
        Some(Hover::Target(target)) => {
            if let Some(p) = at(target.point) {
                painter.circle_stroke(p, 5.0, ring);
            }
            Some(hotspot_label(target.kind))
        }
        None => None,
    };
    let prompt = match (pick.kind, pick.from) {
        (PickKind::FaceOnBoard, _) => tr!("view3d-pick-face-prompt"),
        (PickKind::PointToPoint, None) => tr!("view3d-pick-from-prompt"),
        (PickKind::PointToPoint, Some(_)) => tr!("view3d-pick-to-prompt"),
    };
    floating(
        ui,
        id.with("view3d-pick-prompt"),
        rect.center_top() + vec2(0.0, 12.0),
        Align2::CENTER_TOP,
        format!("{} · {prompt}", pick.kind.title()),
    );
    if let (Some(what), Some(pointer)) = (what, pointer) {
        floating(
            ui,
            id.with("view3d-pick-hover"),
            pointer + vec2(16.0, 16.0),
            Align2::LEFT_TOP,
            tr!("view3d-pick-takes", pick = pick.kind.title(), what = what),
        );
    }
}

/// The triangles of a highlighted face, filled.
fn face_mesh(
    triangles: &[[[f64; 3]; 3]],
    at: &dyn Fn([f64; 3]) -> Option<Pos2>,
    fill: Color32,
) -> Shape {
    let mut mesh = EguiMesh::default();
    for triangle in triangles {
        let [Some(a), Some(b), Some(c)] = triangle.map(at) else {
            continue;
        };
        let base = mesh.vertices.len() as u32;
        for p in [a, b, c] {
            mesh.colored_vertex(p, fill);
        }
        mesh.add_triangle(base, base + 1, base + 2);
    }
    Shape::mesh(mesh)
}

/// A note floating at `at`, which the pointer passes through.
pub(crate) fn floating(ui: &Ui, id: Id, at: Pos2, pivot: Align2, text: String) {
    let t = ui.tokens();
    egui::Area::new(id)
        .order(Order::Foreground)
        .interactable(false)
        .fixed_pos(pos2(at.x.round(), at.y.round()))
        .pivot(pivot)
        .show(ui.ctx(), |ui| {
            widgets::floating_frame(&t).show(ui, |ui| {
                ui.label(t.ty.small.rich(text).color(t.color.text.primary));
            });
        });
}
