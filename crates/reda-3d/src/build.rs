//! Building a board's 3D Scene, reusing every mesh an edit left unchanged.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use reda_model::Side;
use reda_model::geom::Nm;
use reda_model::geom::{Point, Vertex};
use reda_model::{BodyOutline, KeepoutShape, Uuid};
use reda_render::{BoardColor, Child, ColorKey, Item, Primitive, SceneLayer, SurfaceMaterial};
use reda_step::Transform;

use crate::colour::{COPPER, HEIGHT_AREA, exposed_metal, material_surface, solder_mask};
use crate::flat::{self, Area, P};
use crate::input::{Board, HeightArea, Input};
use crate::mechanical::{TrueKind, TrueShape, rim_error};
use crate::native::NativePart;
use crate::placed::{BodyShape, Placed, PlacedBody};
use crate::scene::{Mesh, Scene, SceneMesh, Source};

/// How far above its outer copper's surface each film of a side lies, in mm, so the
/// films never fight for the same depth: finish, then mask, then silkscreen.
pub const FINISH_LIFT: f64 = 0.002;
pub const MASK_LIFT: f64 = 0.015;
pub const SILK_LIFT: f64 = 0.02;

/// Builds 3D Scenes, keeping the last build's meshes so the next build makes only the
/// meshes whose inputs changed. Keep one per Document view and feed it every edit's
/// [`Input`]; [`Worker`](crate::Worker) runs one on its own thread.
#[derive(Default)]
pub struct Builder {
    cache: HashMap<Key, Entry>,
    board_area: Option<(Print, Arc<Area>)>,
}

/// What a build made and what it took from the last one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rebuilt {
    /// The meshes made anew, by source and object, in Scene order.
    pub built: Vec<(Source, Option<Uuid>)>,
    /// How many meshes were the last build's.
    pub reused: usize,
}

type Key = (Source, Option<Uuid>);

struct Entry {
    print: Print,
    mesh: Arc<Mesh>,
}

/// Everything a mesh is made from: when it is equal, the mesh is too.
#[derive(Clone, Debug, PartialEq)]
enum Print {
    /// A film of one object: its 2D items and the holes drilled through them.
    Items { items: Vec<Item>, holes: Vec<Item> },
    Board {
        outline: Option<Vec<Vertex>>,
        cutouts: Vec<Vec<Vertex>>,
        holes: Vec<Item>,
        thickness: u64,
    },
    Mask {
        board: Box<Print>,
        openings: Vec<Item>,
    },
    /// Inner copper of one object: its 2D items, the holes through them, and how thick
    /// it is drawn.
    Inner {
        items: Vec<Item>,
        holes: Vec<Item>,
        thickness: u64,
    },
    /// An Extruded Body's shape; its Material is only its colour, and its bottom is in its
    /// transform.
    Extruded { outline: BodyOutline, depth: Nm },
    /// A Height Area's area and how far out it reaches; where the board surface is, is
    /// in its transform.
    HeightArea { shape: KeepoutShape, max_height: Nm },
}

/// The 2D Scene's items, sorted out by what they draw in 3D.
struct Sorted {
    /// Each drawn Layer's items, by object in first-drawn order.
    layers: BTreeMap<Uuid, Vec<(Uuid, Vec<Item>)>>,
    /// Every through hole and slot, with its bounds.
    holes: Vec<Item>,
    hole_bounds: Vec<Option<(Point, Point)>>,
    /// The blind and buried Vias' holes, as drill items, each with the copper Layers it
    /// goes through.
    part_holes: Vec<(Item, Vec<Uuid>)>,
}

impl Sorted {
    /// The through holes and slots that reach `items`: a drill removes the copper of every
    /// Layer it goes through, whosever it is (a Zone fill's spokes across a Pad's hole, a
    /// Track over a Via), so each film is cut by every hole over it, not only its own
    /// object's. Holes clear of the film are left out, so moving one rebuilds only the
    /// films it touches.
    fn holes_over(&self, items: &[Item]) -> Vec<Item> {
        let boxes: Vec<(Point, Point)> =
            items.iter().filter_map(|i| i.primitive.bounds()).collect();
        let overlaps = |a: &(Point, Point), b: &(Point, Point)| {
            a.0.x <= b.1.x && b.0.x <= a.1.x && a.0.y <= b.1.y && b.0.y <= a.1.y
        };
        (self.holes.iter().zip(&self.hole_bounds))
            .filter(|(_, hole)| hole.is_some_and(|hole| boxes.iter().any(|b| overlaps(b, &hole))))
            .map(|(item, _)| item.clone())
            .collect()
    }

    /// [`Self::holes_over`] on copper Layer `layer`: with the blind and buried Vias' holes
    /// that go through it.
    fn holes_over_on(&self, items: &[Item], layer: Uuid) -> Vec<Item> {
        let mut holes = self.holes_over(items);
        let boxes: Vec<(Point, Point)> =
            items.iter().filter_map(|i| i.primitive.bounds()).collect();
        let overlaps = |a: &(Point, Point), b: &(Point, Point)| {
            a.0.x <= b.1.x && b.0.x <= a.1.x && a.0.y <= b.1.y && b.0.y <= a.1.y
        };
        holes.extend(
            (self.part_holes.iter())
                .filter(|(hole, layers)| {
                    layers.contains(&layer)
                        && hole
                            .primitive
                            .bounds()
                            .is_some_and(|h| boxes.iter().any(|b| overlaps(b, &h)))
                })
                .map(|(hole, _)| hole.clone()),
        );
        holes
    }
}

impl Builder {
    pub fn new() -> Builder {
        Builder::default()
    }

    /// The 3D Scene of `input`, and which of its meshes were made anew.
    pub fn build(&mut self, input: &Input) -> (Scene, Rebuilt) {
        let board = &input.board;
        let sorted = sort(input);
        let mut run = Run {
            old: std::mem::take(&mut self.cache),
            new: HashMap::new(),
            scene: Scene {
                document: input.document,
                meshes: Vec::new(),
                missing: Vec::new(),
                shapes: Vec::new(),
                pending: input.pending_models(),
            },
            rebuilt: Rebuilt::default(),
        };
        let thickness = board.thickness;

        let board_print = Print::Board {
            outline: board.outline.clone(),
            cutouts: board.cutouts.clone(),
            holes: sorted.holes.clone(),
            thickness: thickness.to_bits(),
        };
        let area = match &self.board_area {
            Some((print, area)) if *print == board_print => area.clone(),
            _ => Arc::new(board_area(board, &sorted.holes)),
        };
        self.board_area = Some((board_print.clone(), area.clone()));
        if !area.is_empty() {
            let core = SurfaceMaterial::matte(input.options.colours.core);
            let at = Slot::new(Source::Board, None, Transform::IDENTITY, core);
            run.mesh(at, board_print.clone(), || prism(&area, 0.0, thickness));
            let outlines = board.outline.iter().chain(&board.cutouts);
            run.scene.shapes.push(TrueShape {
                source: Source::Board,
                object: None,
                transform: Transform::IDENTITY,
                kind: TrueKind::Board(rim_error(outlines.map(Vec::as_slice))),
            });
        }

        for side in [Side::Top, Side::Bottom] {
            let films = board.films(side);
            let surface = match side {
                Side::Top => thickness + films.copper_thickness,
                Side::Bottom => -films.copper_thickness,
            };
            let lift = |by: f64| match side {
                Side::Top => lift(surface + by),
                Side::Bottom => lift(surface - by),
            };
            if let Some(layer) = films.copper {
                for (object, items) in sorted.layers.get(&layer).into_iter().flatten() {
                    let (pads, rest): (Vec<Item>, Vec<Item>) =
                        items.iter().cloned().partition(|i| is_pad(board, i));
                    for (source, items, material, z) in [
                        (Source::Copper(side), rest, exposed_metal(COPPER), lift(0.0)),
                        (
                            Source::Finish(side),
                            pads,
                            exposed_metal(input.options.colours.finish),
                            lift(FINISH_LIFT),
                        ),
                    ] {
                        if items.is_empty() {
                            continue;
                        }
                        let holes = sorted.holes_over_on(&items, layer);
                        let at = Slot::new(source, Some(*object), z, material);
                        run.film(at, items, holes, side);
                    }
                }
            }
            if let Some(layer) = films.mask
                && !area.is_empty()
            {
                let openings: Vec<Item> = sorted
                    .layers
                    .get(&layer)
                    .into_iter()
                    .flatten()
                    .flat_map(|(_, items)| items.iter().cloned())
                    .collect();
                let print = Print::Mask {
                    board: Box::new(board_print.clone()),
                    openings: openings.clone(),
                };
                let mask = solder_mask(board.mask);
                let at = Slot::new(Source::SolderMask(side), None, lift(MASK_LIFT), mask);
                run.mesh(at, print, || {
                    let mut clip = Area::new();
                    for item in &openings {
                        let mut pieces = Vec::new();
                        flat::pieces(item, &mut pieces);
                        pieces.iter().for_each(|p| p.shapes(&mut clip));
                    }
                    let mut triangles = Vec::new();
                    flat::triangulate(&flat::difference(&area, &clip), &mut triangles);
                    film_mesh(&triangles, side)
                });
            }
            if let Some(layer) = films.silk {
                for (object, items) in sorted.layers.get(&layer).into_iter().flatten() {
                    let at = Slot::new(
                        Source::Silkscreen(side),
                        Some(*object),
                        lift(SILK_LIFT),
                        SurfaceMaterial::matte(board.silk),
                    );
                    run.film(at, items.clone(), Vec::new(), side);
                }
            }
        }

        for inner in &board.inner {
            for (object, items) in sorted.layers.get(&inner.layer).into_iter().flatten() {
                let holes = sorted.holes_over_on(items, inner.layer);
                let triangles = {
                    let (items, holes) = (items.clone(), holes.clone());
                    move || film_triangles(&items, &holes)
                };
                let print = Print::Inner {
                    items: items.clone(),
                    holes,
                    thickness: inner.thickness.to_bits(),
                };
                let at = Slot::new(
                    Source::InnerCopper(inner.layer),
                    Some(*object),
                    lift(inner.z),
                    exposed_metal(COPPER),
                );
                run.mesh(at, print, || slab(&triangles(), inner.thickness));
            }
        }

        for placed in &board.footprints {
            bodies(&mut run, placed, input);
            let mut missing = placed.missing(input);
            if let Some(why) = input.dressed.lost.get(&placed.instance) {
                missing.push(placed.lost_print(why));
            }
            run.scene.missing.extend(missing);
        }

        for area in &board.height_areas {
            height_area(&mut run, area, thickness);
        }

        self.cache = run.new;
        (run.scene, run.rebuilt)
    }
}

/// A Footprint's Bodies, in order, each placed as the Footprint is: a bottom-side
/// Footprint's turned over with it. A Model Body whose Model draws nothing or is missing
/// adds nothing.
fn bodies(run: &mut Run, placed: &Placed, input: &Input) {
    for body in &placed.bodies {
        let slot = |own| {
            Slot::new(
                Source::Body(body.body),
                Some(body.selects),
                body.transform,
                body.surface(own),
            )
        };
        match &body.shape {
            BodyShape::Model { model, .. } => {
                let used = model;
                let Some(model) = input.models.get(used) else {
                    continue;
                };
                let dressed = input.dressed.bodies.get(&(placed.instance, body.body));
                let native = dressed.map(|n| &**n).or(model.native.as_ref());
                for part in native.iter().flat_map(|n| &n.parts) {
                    run.shared_native(body, part);
                }
                for (colour, mesh) in &model.meshes {
                    run.shared(slot(*colour), mesh.clone());
                }
                if let Some(kind) = TrueKind::of_model(used, model.package.as_ref()) {
                    run.shape(body, kind);
                }
            }
            BodyShape::Extruded(b) => {
                let print = Print::Extruded {
                    outline: b.outline.clone(),
                    depth: b.top - b.bottom,
                };
                // One without a solid is listed by `Placed::missing`.
                run.mesh(slot(None), print, || {
                    crate::body::extruded(b).unwrap_or_default()
                });
                run.shape(body, TrueKind::Extruded(Box::new(b.clone())));
            }
        }
    }
}

/// A Height Area's prism, from the board surface on its side out to its `max_height`.
fn height_area(run: &mut Run, area: &HeightArea, thickness: f64) {
    let height = crate::input::mm(area.max_height);
    let print = Print::HeightArea {
        shape: area.shape.clone(),
        max_height: area.max_height,
    };
    let base = match area.side {
        Side::Top => thickness,
        Side::Bottom => -height,
    };
    let shape = area.shape.clone();
    let at = Slot::new(
        Source::HeightArea(area.side),
        Some(area.keepout),
        lift(base),
        SurfaceMaterial::matte(HEIGHT_AREA),
    );
    run.mesh(at, print, move || {
        let area = match &shape {
            KeepoutShape::Polygon { vertices, cutouts } => {
                // Through the overlay, so either winding fills.
                let cut: Area = cutouts.iter().map(|c| vec![flat::contour(c)]).collect();
                flat::difference(&vec![vec![flat::contour(vertices)]], &cut)
            }
            KeepoutShape::Line { vertices, width } => flat::line_area(vertices, *width),
        };
        prism(&area, 0.0, height)
    });
}

/// Where a mesh goes in the Scene and how it is drawn: everything of a [`SceneMesh`] but
/// the mesh.
struct Slot {
    source: Source,
    object: Option<Uuid>,
    transform: Transform,
    material: SurfaceMaterial,
}

impl Slot {
    fn new(
        source: Source,
        object: Option<Uuid>,
        transform: Transform,
        material: SurfaceMaterial,
    ) -> Slot {
        Slot {
            source,
            object,
            transform,
            material,
        }
    }

    fn holding(self, mesh: Arc<Mesh>) -> SceneMesh {
        SceneMesh {
            source: self.source,
            object: self.object,
            transform: self.transform,
            materials: Arc::new([self.material]),
            prints: Arc::default(),
            textures: Arc::default(),
            mesh,
        }
    }
}

struct Run {
    old: HashMap<Key, Entry>,
    new: HashMap<Key, Entry>,
    scene: Scene,
    rebuilt: Rebuilt,
}

impl Run {
    /// Adds the mesh of `at`'s source and object: the last build's when its print is the
    /// same, else a new one from `make`. An empty mesh is left out.
    fn mesh<M: Into<Arc<Mesh>>>(&mut self, at: Slot, print: Print, make: impl FnOnce() -> M) {
        let key = (at.source, at.object);
        let mesh = match self.old.remove(&key) {
            Some(entry) if entry.print == print => {
                self.rebuilt.reused += 1;
                entry.mesh
            }
            _ => {
                self.rebuilt.built.push(key);
                make().into()
            }
        };
        let empty = mesh.is_empty();
        self.new.insert(
            key,
            Entry {
                print,
                mesh: mesh.clone(),
            },
        );
        if !empty {
            self.scene.meshes.push(at.holding(mesh));
        }
    }

    /// Adds a mesh made elsewhere and shared as it is (a Model's), with no cache entry of
    /// its own: it counts as reused.
    fn shared(&mut self, at: Slot, mesh: Arc<Mesh>) {
        self.rebuilt.reused += 1;
        self.scene.meshes.push(at.holding(mesh));
    }

    /// Keeps the true shape of `body`.
    fn shape(&mut self, body: &PlacedBody, kind: TrueKind) {
        self.scene.shapes.push(TrueShape {
            source: Source::Body(body.body),
            object: Some(body.selects),
            transform: body.transform,
            kind,
        });
    }

    /// Adds one surface of a native Model that `body` places, with its print. The Body's
    /// Material, when it has one, is the finish of every surface; the print stays.
    fn shared_native(&mut self, body: &PlacedBody, part: &NativePart) {
        self.rebuilt.reused += 1;
        let mut mesh = part.scene_mesh(&body.transform);
        mesh.source = Source::Body(body.body);
        mesh.object = Some(body.selects);
        if let Some(material) = body.material {
            let inks = mesh.materials.iter().skip(1).copied();
            mesh.materials = std::iter::once(material_surface(material))
                .chain(inks)
                .collect();
        }
        self.scene.meshes.push(mesh);
    }

    /// A flat film of one object's `items`, `holes` cut out.
    fn film(&mut self, at: Slot, items: Vec<Item>, holes: Vec<Item>, side: Side) {
        let make = {
            let (items, holes) = (items.clone(), holes.clone());
            move || film_mesh(&film_triangles(&items, &holes), side)
        };
        self.mesh(at, Print::Items { items, holes }, make);
    }
}

/// The transform lifting a film to height `z`.
fn lift(z: f64) -> Transform {
    Transform {
        translation: [0.0, 0.0, z],
        ..Transform::IDENTITY
    }
}

/// Whether a copper item is a Pad's: a Footprint's Pad, or a Free Pad.
fn is_pad(board: &Board, item: &Item) -> bool {
    matches!(item.child, Some(Child::Pad { .. })) || board.free_pads.contains(&item.object)
}

fn sort(input: &Input) -> Sorted {
    let board = &input.board;
    let drawn: Vec<Uuid> = board
        .sides
        .iter()
        .flat_map(|f| [f.copper, f.mask, f.silk])
        .flatten()
        .chain(board.inner.iter().map(|i| i.layer))
        .collect();
    let mut layers: BTreeMap<Uuid, Vec<(Uuid, Vec<Item>)>> = BTreeMap::new();
    let mut index: HashMap<(Uuid, Uuid), usize> = HashMap::new();
    let mut holes = Vec::new();
    for item in &input.flat.items {
        match item.layer {
            SceneLayer::Drill if item.color == ColorKey::Board(BoardColor::Hole) => {
                holes.push(item.clone());
            }
            SceneLayer::Board(layer) if drawn.contains(&layer) => {
                // A view's Net colour overlay repeats copper already listed.
                if matches!(item.color, ColorKey::Net(_)) {
                    continue;
                }
                // A Zone draws its fill; its outline, and a Zone Cutout's or Keepout's,
                // is a 2D aid.
                if board.outlined.contains(&item.object)
                    || board.zones.contains(&item.object)
                        && !matches!(item.primitive, Primitive::Triangles(_))
                {
                    continue;
                }
                let list = layers.entry(layer).or_default();
                let at = *index.entry((layer, item.object)).or_insert_with(|| {
                    list.push((item.object, Vec::new()));
                    list.len() - 1
                });
                list[at].1.push(item.clone());
            }
            _ => {}
        }
    }
    let hole_bounds = holes.iter().map(|h| h.primitive.bounds()).collect();
    let part_holes = (board.part_holes.iter())
        .map(|h| {
            let item = Item {
                object: h.via,
                child: None,
                layer: SceneLayer::Drill,
                color: ColorKey::Board(BoardColor::Hole),
                primitive: Primitive::Ring {
                    center: h.at,
                    outer: h.radius,
                    inner: Nm(0),
                },
                look: Default::default(),
            };
            (item, h.layers.clone())
        })
        .collect();
    Sorted {
        layers,
        holes,
        hole_bounds,
        part_holes,
    }
}

/// The board's area: its outline less its Board Cutouts and through holes.
fn board_area(board: &Board, holes: &[Item]) -> Area {
    let Some(outline) = &board.outline else {
        return Area::new();
    };
    let subject = vec![vec![flat::contour(outline)]];
    let mut clip: Area = board
        .cutouts
        .iter()
        .map(|c| vec![flat::contour(c)])
        .collect();
    for item in holes {
        let mut pieces = Vec::new();
        flat::pieces(item, &mut pieces);
        pieces.iter().for_each(|p| p.shapes(&mut clip));
    }
    flat::difference(&subject, &clip)
}

/// The triangles of `items`, less `holes`.
fn film_triangles(items: &[Item], holes: &[Item]) -> Vec<[P; 3]> {
    let mut pieces = Vec::new();
    for item in items {
        flat::pieces(item, &mut pieces);
    }
    let mut triangles = Vec::new();
    if holes.is_empty() {
        pieces.iter().for_each(|p| p.triangles(&mut triangles));
        return triangles;
    }
    let mut subject = Area::new();
    pieces.iter().for_each(|p| p.shapes(&mut subject));
    let mut clip = Area::new();
    for hole in holes {
        let mut pieces = Vec::new();
        flat::pieces(hole, &mut pieces);
        pieces.iter().for_each(|p| p.shapes(&mut clip));
    }
    flat::triangulate(&flat::difference(&subject, &clip), &mut triangles);
    triangles
}

fn mm(p: P, z: f64) -> [f64; 3] {
    [p[0] as f64 / 1e6, p[1] as f64 / 1e6, z]
}

/// Flat counter-clockwise triangles as a mesh at z = 0 facing out of `side`.
fn film_mesh(triangles: &[[P; 3]], side: Side) -> Mesh {
    let mut mesh = Mesh::default();
    let normal = match side {
        Side::Top => [0.0, 0.0, 1.0],
        Side::Bottom => [0.0, 0.0, -1.0],
    };
    for t in triangles {
        let [a, b, c] = t.map(|p| mesh.vertex(mm(p, 0.0), normal));
        match side {
            Side::Top => mesh.triangle(a, b, c),
            Side::Bottom => mesh.triangle(a, c, b),
        }
    }
    mesh
}

/// Flat triangles as a slab `thickness` mm thick about z = 0: a face up on top and a
/// face down below, so it is seen from either side.
fn slab(triangles: &[[P; 3]], thickness: f64) -> Mesh {
    let at = |mut film: Mesh, z: f64| {
        film.positions.iter_mut().for_each(|p| p[2] = z as f32);
        film
    };
    let mut mesh = at(film_mesh(triangles, Side::Top), thickness / 2.0);
    mesh.append(&at(film_mesh(triangles, Side::Bottom), -thickness / 2.0));
    mesh
}

/// `area` as a solid from z = `bottom` to `top` (the board from 0 to its thickness, an
/// Extruded Body from its bottom to its top): its two faces, then a wall along every edge
/// of its outlines and holes, facing out of it.
pub(crate) fn prism(area: &Area, bottom: f64, top: f64) -> Mesh {
    let mut triangles = Vec::new();
    flat::triangulate(area, &mut triangles);
    let mut mesh = Mesh::default();
    let at = |mut film: Mesh, z: f64| {
        film.positions.iter_mut().for_each(|p| p[2] = z as f32);
        film
    };
    mesh.append(&at(film_mesh(&triangles, Side::Top), top));
    mesh.append(&at(film_mesh(&triangles, Side::Bottom), bottom));
    for shape in area {
        for (i, contour) in shape.iter().enumerate() {
            let mut points: Vec<P> = contour.iter().map(|p| [p.x, p.y]).collect();
            // The board lies left of every edge once outer contours run
            // counter-clockwise and holes clockwise.
            if (signed_area(&points) > 0.0) != (i == 0) {
                points.reverse();
            }
            for k in 0..points.len() {
                let (p0, p1) = (points[k], points[(k + 1) % points.len()]);
                let (dx, dy) = ((p1[0] - p0[0]) as f64, (p1[1] - p0[1]) as f64);
                let length = dx.hypot(dy);
                if length == 0.0 {
                    continue;
                }
                let normal = [dy / length, -dx / length, 0.0];
                let corners = [mm(p0, bottom), mm(p1, bottom), mm(p1, top), mm(p0, top)];
                let [a, b, c, d] = corners.map(|p| mesh.vertex(p, normal));
                mesh.triangle(a, b, c);
                mesh.triangle(a, c, d);
            }
        }
    }
    mesh
}

fn signed_area(points: &[P]) -> f64 {
    let n = points.len();
    (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            a[0] as f64 * b[1] as f64 - b[0] as f64 * a[1] as f64
        })
        .sum::<f64>()
        / 2.0
}
