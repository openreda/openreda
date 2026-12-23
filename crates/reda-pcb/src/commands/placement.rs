//! Arranging what is placed on the board: Footprints, Free Pads, Dimensions, Guides, Local
//! Grids, the Output Origin, and the Board Outline and Board Cutouts (Move Board Shape,
//! which carries every Guide and Local Grid along with the outline); and, moved or turned
//! with them, Track segments, Vias, free text, board graphics, Zones, Zone Cutouts,
//! Keepouts and Rule Areas. A Rule Area is never attached to a Footprint: it moves with
//! one only when both are selected.
//!
//! Every Command here resolves its `objects` to [`Item`]s, works out one [`Op`] per item
//! and writes the results back in one transaction. Locked objects refuse every Op unless
//! the Command is given `include_locked`. Tracks that stay behind keep their ends on a
//! moved Via or Track ([`followers`]); a locked one stays put. Only what has a side
//! flips: copper, text and drawing are refused by `pcb.flip`, and a board rectangle only
//! takes quarter turns.

pub(crate) mod arrange;
mod board;
mod designator;
mod outside;
mod turn;

use reda_command::{CommandError, Context, Registry};
use reda_model::geom::{Millideg, Nm, Point};
use reda_model::geom::{Vertex, contour_bounds};
use reda_model::{
    BoardCutout, BoardOutline, Corners, Dimension, DimensionTextPosition, FootprintInstance,
    FreePad, GraphicShape, Guide, InDocument, Keepout, LocalGrid, LocalGridShape, Object,
    OutputOrigin, PcbDocument, PcbGraphic, PcbText, PolarGrid, RuleArea, Side, Track,
    TrackGeometry, Uuid, Via, Zone, ZoneCutout, line_angle,
};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;

use crate::place::{self, Fallback, Field, ObstacleMode, Pushed, tracks};
use crate::placed::{Bounds, footprint_bounds, free_pad_bounds, rotate};
use crate::route::SmoothingOptions;

pub(super) fn register_all(registry: &mut Registry) {
    turn::register_all(registry);
    arrange::register_all(registry);
    designator::register_all(registry);
    board::register_all(registry);
    outside::register_all(registry);
}

/// What a placement Command returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Placed {
    /// The objects it moved, in the order given, then those carried along: the Footprints
    /// pushed out of the way, the Guides and Local Grids Move Board Shape carries and the
    /// Tracks whose ends follow.
    pub objects: Vec<Uuid>,
    /// The Footprints `obstacle_mode` `push` slid out of the way, in the order first
    /// pushed; left out when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pushed: Vec<Uuid>,
    /// Set when `push` gave up (a locked Footprint, the Board Outline or the work budget)
    /// and the move acted as in `avoid`; left out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fell_back: Option<Fallback>,
    /// With `reconnect` or `move_with_routing`: the Tracks and Vias that moved with the Footprints, and the Tracks
    /// that changed, are new or are gone so that others stay joined to them; left out when
    /// none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub copper: Vec<Uuid>,
    /// With `reconnect` or `move_with_routing`: the Tracks whose end the move took off its
    /// Pad or Via and that is still off it (with `reconnect`, the router found no path);
    /// left out when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub detached: Vec<Uuid>,
}

impl Placed {
    /// `objects` moved, nothing pushed.
    pub fn of(objects: Vec<Uuid>) -> Placed {
        Placed {
            objects,
            pushed: Vec::new(),
            fell_back: None,
            copper: Vec::new(),
            detached: Vec::new(),
        }
    }
}

/// How a placement Command moves Footprints.
#[derive(Clone, Copy, Debug, Default)]
struct How {
    obstacle_mode: ObstacleMode,
    /// The router reconnects the Track ends the move detaches.
    reconnect: bool,
    /// The one Footprint moved takes its relevant routing along.
    move_with_routing: bool,
}

/// One object that placement Commands move.
#[derive(Clone, Debug)]
pub(super) enum Item {
    Footprint(Box<FootprintInstance>),
    FreePad(Box<FreePad>),
    Origin(OutputOrigin),
    Dimension(Box<Dimension>),
    /// The Board Outline, moved alone by Move Board Shape.
    Outline(BoardOutline),
    Cutout(BoardCutout),
    Guide(Guide),
    LocalGrid(Box<LocalGrid>),
    Track(Box<Track>),
    Via(Box<Via>),
    Text(Box<PcbText>),
    Graphic(Box<PcbGraphic>),
    /// A Zone with its own outline (not one that follows the Board Outline).
    Zone(Box<Zone>),
    ZoneCutout(Box<ZoneCutout>),
    Keepout(Box<Keepout>),
    /// A Rule Area: it has no Layer, so a flip mirrors it in place of turning it over.
    RuleArea(Box<RuleArea>),
}

/// A change of position applied to placed objects: what `pcb.move`, `pcb.rotate` and
/// `pcb.flip` each do once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Translate(Point),
    /// Counter-clockwise about a point.
    Rotate(Point, Millideg),
    /// Mirror left-right about the vertical line at this x, swapping sides.
    Flip(Nm),
}

impl Item {
    fn uuid(&self) -> Uuid {
        match self {
            Item::Footprint(f) => f.uuid,
            Item::FreePad(p) => p.uuid,
            Item::Origin(o) => o.uuid,
            Item::Dimension(d) => d.uuid,
            Item::Outline(o) => o.uuid,
            Item::Cutout(c) => c.uuid,
            Item::Guide(g) => g.uuid,
            Item::LocalGrid(g) => g.uuid,
            Item::Track(t) => t.uuid,
            Item::Via(v) => v.uuid,
            Item::Text(t) => t.uuid,
            Item::Graphic(g) => g.uuid,
            Item::Zone(z) => z.uuid,
            Item::ZoneCutout(c) => c.uuid,
            Item::Keepout(k) => k.uuid,
            Item::RuleArea(a) => a.uuid,
        }
    }

    /// Whether `pcb.flip` turns it over: what has a side to go to.
    fn flips(&self) -> bool {
        !matches!(
            self,
            Item::Track(_)
                | Item::Via(_)
                | Item::Text(_)
                | Item::Graphic(_)
                | Item::Zone(_)
                | Item::ZoneCutout(_)
                | Item::Keepout(_)
        )
    }

    /// The outline or centreline of a Zone, Zone Cutout or Keepout.
    fn polygon(&self) -> Option<&[Vertex]> {
        match self {
            Item::Zone(z) => Some(&z.vertices),
            Item::ZoneCutout(c) => Some(&c.vertices),
            Item::Keepout(k) => Some(k.vertices()),
            Item::RuleArea(a) => Some(&a.vertices),
            _ => None,
        }
    }

    fn at(&self) -> Point {
        match self {
            Item::Footprint(f) => f.at,
            Item::FreePad(p) => p.at,
            Item::Origin(o) => o.at,
            Item::Dimension(d) => d.a.point,
            Item::Guide(g) => g.at,
            Item::LocalGrid(g) => g.at(),
            Item::Outline(_) | Item::Cutout(_) => self.contour_bounds().center(),
            Item::Track(t) => t.geometry.ends().0,
            Item::Via(v) => v.at,
            Item::Text(t) => t.position,
            Item::Graphic(g) => graphic_ends(&g.shape).0,
            Item::Zone(_) | Item::ZoneCutout(_) | Item::Keepout(_) | Item::RuleArea(_) => {
                self.contour_bounds().center()
            }
        }
    }

    /// A contour's box: the Board Outline's or a Board Cutout's.
    fn contour_bounds(&self) -> Bounds {
        let vertices = match self {
            Item::Outline(o) => &o.vertices,
            Item::Cutout(c) => &c.vertices,
            _ => self.polygon().expect("only contours"),
        };
        contour_bounds(vertices).expect("a contour has vertices")
    }

    fn bounds(&self, pcb: &PcbDocument) -> Bounds {
        match self {
            Item::Footprint(f) => footprint_bounds(pcb, f),
            Item::FreePad(p) => free_pad_bounds(p),
            Item::Origin(o) => Bounds::of_point(o.at),
            Item::Guide(g) => Bounds::of_point(g.at),
            Item::LocalGrid(g) => (g.outlines().into_iter().flatten())
                .map(Bounds::of_point)
                .reduce(Bounds::union)
                .expect("an outline has corners"),
            Item::Dimension(d) => Bounds::of_point(d.a.point).union(Bounds::of_point(d.b.point)),
            Item::Outline(_) | Item::Cutout(_) => self.contour_bounds(),
            Item::Track(t) => {
                let (a, b) = t.geometry.ends();
                Bounds::of_point(a).union(Bounds::of_point(b))
            }
            Item::Graphic(g) => {
                let (a, b) = graphic_ends(&g.shape);
                Bounds::of_point(a).union(Bounds::of_point(b))
            }
            Item::Via(_) | Item::Text(_) => Bounds::of_point(self.at()),
            Item::Zone(_) | Item::ZoneCutout(_) | Item::Keepout(_) | Item::RuleArea(_) => {
                self.contour_bounds()
            }
        }
    }

    fn apply(&mut self, op: Op) {
        match self {
            Item::Dimension(d) => return move_dimension(d, op),
            Item::Guide(g) => return move_guide(g, op),
            Item::LocalGrid(g) => return move_local_grid(g, op),
            Item::Outline(BoardOutline { vertices, .. })
            | Item::Cutout(BoardCutout { vertices, .. }) => return move_contour(vertices, op),
            Item::Zone(z) => return move_contour(&mut z.vertices, op),
            Item::ZoneCutout(c) => return move_contour(&mut c.vertices, op),
            Item::RuleArea(a) => return move_contour(&mut a.vertices, op),
            Item::Keepout(k) => {
                for contour in k.contours_mut() {
                    move_contour(contour, op);
                }
                return;
            }
            Item::Track(t) => {
                let (TrackGeometry::Line { from, to } | TrackGeometry::Arc { from, to, .. }) =
                    &mut t.geometry;
                (*from, *to) = (point_by(*from, op), point_by(*to, op));
                return;
            }
            Item::Graphic(g) => {
                let (GraphicShape::Line { from, to }
                | GraphicShape::Arc { from, to, .. }
                | GraphicShape::Rect { from, to, .. }) = &mut g.shape;
                (*from, *to) = (point_by(*from, op), point_by(*to, op));
                return;
            }
            _ => {}
        }
        let (at, rotation, side) = match self {
            Item::Footprint(f) => (&mut f.at, Some(&mut f.rotation), Some(&mut f.side)),
            Item::FreePad(p) => {
                if let Op::Flip(_) = op {
                    mirror_free_pad(p);
                }
                (&mut p.at, Some(&mut p.rotation), None)
            }
            Item::Origin(o) => (&mut o.at, None, None),
            Item::Via(v) => (&mut v.at, None, None),
            Item::Text(t) => (&mut t.position, Some(&mut t.rotation), None),
            Item::Dimension(_)
            | Item::Outline(_)
            | Item::Cutout(_)
            | Item::Guide(_)
            | Item::LocalGrid(_)
            | Item::Track(_)
            | Item::Graphic(_)
            | Item::Zone(_)
            | Item::ZoneCutout(_)
            | Item::Keepout(_)
            | Item::RuleArea(_) => {
                unreachable!("moved above")
            }
        };
        match op {
            Op::Translate(by) => *at = *at + by,
            Op::Rotate(about, angle) => {
                *at = rotate(*at, about, angle);
                if let Some(r) = rotation {
                    *r = (*r + angle).normalized();
                }
            }
            Op::Flip(x) => {
                at.x = x * 2 - at.x;
                if let Some(r) = rotation {
                    *r = (-*r).normalized();
                }
                if let Some(side) = side {
                    *side = match side {
                        Side::Top => Side::Bottom,
                        Side::Bottom => Side::Top,
                    };
                }
            }
        }
    }

    fn into_object(self, document: Uuid) -> Object {
        match self {
            Item::Footprint(f) => Object::FootprintInstance(InDocument::new(document, *f)),
            Item::FreePad(p) => Object::FreePad(InDocument::new(document, *p)),
            Item::Origin(o) => Object::OutputOrigin(InDocument::new(document, o)),
            Item::Dimension(d) => Object::Dimension(InDocument::new(document, *d)),
            Item::Outline(o) => Object::BoardOutline(InDocument::new(document, o)),
            Item::Cutout(c) => Object::BoardCutout(InDocument::new(document, c)),
            Item::Guide(g) => Object::Guide(InDocument::new(document, g)),
            Item::LocalGrid(g) => Object::LocalGrid(InDocument::new(document, *g)),
            Item::Track(t) => Object::Track(InDocument::new(document, *t)),
            Item::Via(v) => Object::Via(InDocument::new(document, *v)),
            Item::Text(t) => Object::PcbText(InDocument::new(document, *t)),
            Item::Graphic(g) => Object::PcbGraphic(InDocument::new(document, *g)),
            Item::Zone(z) => Object::Zone(InDocument::new(document, *z)),
            Item::ZoneCutout(c) => Object::ZoneCutout(InDocument::new(document, *c)),
            Item::Keepout(k) => Object::Keepout(InDocument::new(document, *k)),
            Item::RuleArea(a) => Object::RuleArea(InDocument::new(document, *a)),
        }
    }
}

/// `p` after `op`.
fn point_by(p: Point, op: Op) -> Point {
    match op {
        Op::Translate(by) => p + by,
        Op::Rotate(about, angle) => rotate(p, about, angle),
        Op::Flip(x) => Point::new(x * 2 - p.x, p.y),
    }
}

/// A board graphic's two defining points.
fn graphic_ends(shape: &GraphicShape) -> (Point, Point) {
    match *shape {
        GraphicShape::Line { from, to }
        | GraphicShape::Arc { from, to, .. }
        | GraphicShape::Rect { from, to, .. } => (from, to),
    }
}

/// `rejected` when an op asks what `items` can't do: flip copper, text or drawing, which
/// have no side to turn to, or turn a board rectangle by other than a quarter turn.
fn refuse_unturnable(items: &[Item], ops: &[Op]) -> Result<(), CommandError> {
    for op in ops {
        match op {
            Op::Flip(_) if items.iter().any(|i| !i.flips()) => {
                return Err(CommandError::rejected(
                    "Tracks, Vias, text, board graphics, Zones, Zone Cutouts and Keepouts \
                     can't be flipped; flip Footprints and Free Pads without them",
                ));
            }
            Op::Rotate(_, angle) if angle.0.rem_euclid(90_000) != 0 => {
                let rect = items.iter().any(|i| {
                    matches!(i, Item::Graphic(g) if matches!(g.shape, GraphicShape::Rect { .. }))
                });
                if rect {
                    return Err(CommandError::rejected(
                        "a board rectangle stays square to the axes: turn it by a multiple \
                         of 90°",
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The Tracks left behind with an end on moved copper, that end moved with it: on a
/// moved Via's centre, or on a moved Track's end on the same Layer. `before` and `after`
/// are the moved items, in the same order. Locked Tracks stay put.
fn followers(pcb: &PcbDocument, before: &[Item], after: &[Item]) -> Vec<Item> {
    let mut moves: Vec<(Point, Option<Uuid>, Point)> = Vec::new();
    for (b, a) in before.iter().zip(after) {
        match (b, a) {
            (Item::Via(b), Item::Via(a)) => moves.push((b.at, None, a.at)),
            (Item::Track(b), Item::Track(a)) => {
                let (b0, b1) = b.geometry.ends();
                let (a0, a1) = a.geometry.ends();
                moves.push((b0, Some(b.layer), a0));
                moves.push((b1, Some(b.layer), a1));
            }
            _ => {}
        }
    }
    if moves.is_empty() {
        return Vec::new();
    }
    let follow = |p: Point, layer: Uuid| {
        (moves.iter())
            .find(|(old, on, _)| *old == p && on.is_none_or(|l| l == layer))
            .map(|(_, _, new)| *new)
    };
    pcb.tracks()
        .filter(|t| !t.locked && !before.iter().any(|i| i.uuid() == t.uuid))
        .filter_map(|t| {
            let (from, to) = t.geometry.ends();
            let (f, e) = (follow(from, t.layer), follow(to, t.layer));
            if f.is_none() && e.is_none() {
                return None;
            }
            let mut t = t.clone();
            let (TrackGeometry::Line { from, to } | TrackGeometry::Arc { from, to, .. }) =
                &mut t.geometry;
            *from = f.unwrap_or(*from);
            *to = e.unwrap_or(*to);
            Some(Item::Track(Box::new(t)))
        })
        .collect()
}

/// Moves, turns or mirrors a Guide: its point, and a line's direction with it.
fn move_guide(g: &mut Guide, op: Op) {
    match op {
        Op::Translate(by) => g.at = g.at + by,
        Op::Rotate(about, angle) => {
            g.at = rotate(g.at, about, angle);
            g.angle = g.angle.map(|a| line_angle(a + angle));
        }
        Op::Flip(x) => {
            g.at.x = x * 2 - g.at.x;
            g.angle = g.angle.map(|a| line_angle(-a));
        }
    }
}

/// Moves, turns or mirrors a Local Grid: its origin or centre, and its rotation or angles
/// with it. Mirrored, a rectangle covers the mirror image of where it was, from the corner
/// that becomes its first, and a sector runs from the mirror of its end to the mirror of
/// its start.
fn move_local_grid(g: &mut LocalGrid, op: Op) {
    let c = match &mut g.shape {
        LocalGridShape::Cartesian(c) => c,
        LocalGridShape::Polar(p) => return move_polar_grid(p, op),
    };
    match op {
        Op::Translate(by) => c.origin = c.origin + by,
        Op::Rotate(about, angle) => {
            c.origin = rotate(c.origin, about, angle);
            c.rotation = (c.rotation + angle).normalized();
        }
        Op::Flip(x) => {
            let corner = c.point((0.0, c.height.0 as f64));
            c.origin = Point::new(x * 2 - corner.x, corner.y);
            c.rotation = (Millideg::from_deg(180) - c.rotation).normalized();
        }
    }
}

fn move_polar_grid(p: &mut PolarGrid, op: Op) {
    match op {
        Op::Translate(by) => p.centre = p.centre + by,
        Op::Rotate(about, angle) => {
            p.centre = rotate(p.centre, about, angle);
            p.start_angle = (p.start_angle + angle).normalized();
            p.end_angle = (p.end_angle + angle).normalized();
        }
        Op::Flip(x) => {
            p.centre.x = x * 2 - p.centre.x;
            let half = Millideg::from_deg(180);
            let (start, end) = (p.start_angle, p.end_angle);
            p.start_angle = (half - end).normalized();
            p.end_angle = (half - start).normalized();
        }
    }
}

/// The editor aids a move of `items` carries besides them: every other Guide and Local
/// Grid on the board when the Board Outline moves (Move Board Shape), after the outline's
/// `ops`. Locks don't hold them back, as with `pcb.board.move`: they belong to the board.
fn carried_aids(pcb: &PcbDocument, items: &[Item], outline_ops: &[Op]) -> Vec<Item> {
    if !items.iter().any(|i| matches!(i, Item::Outline(_))) {
        return Vec::new();
    }
    let guides = pcb.guides().map(|g| Item::Guide(g.clone()));
    let grids = (pcb.local_grids()).map(|g| Item::LocalGrid(Box::new(g.clone())));
    guides
        .chain(grids)
        .filter(|aid| !items.iter().any(|i| i.uuid() == aid.uuid()))
        .map(|mut item| {
            for op in outline_ops {
                item.apply(*op);
            }
            item
        })
        .collect()
}

/// Moves, turns or mirrors a closed contour. Mirroring reverses each arc's direction.
fn move_contour(vertices: &mut [Vertex], op: Op) {
    for v in vertices {
        let p = match op {
            Op::Translate(by) => v.point() + by,
            Op::Rotate(about, angle) => rotate(v.point(), about, angle),
            Op::Flip(x) => {
                v.sweep = -v.sweep;
                Point::new(x * 2 - v.x, v.y)
            }
        };
        (v.x, v.y) = (p.x, p.y);
    }
}

/// Moves a Dimension's free ends and manual text by `op`, and turns or mirrors its
/// direction. Ends that follow a Hotspot are left to follow it.
fn move_dimension(d: &mut Dimension, op: Op) {
    let point = |p: Point| match op {
        Op::Translate(by) => p + by,
        Op::Rotate(about, angle) => rotate(p, about, angle),
        Op::Flip(x) => Point::new(x * 2 - p.x, p.y),
    };
    for end in [&mut d.a, &mut d.b] {
        if end.reference.is_none() {
            end.point = point(end.point);
        }
    }
    if let DimensionTextPosition::Manual(at) = &mut d.text_position {
        *at = point(*at);
    }
    match op {
        Op::Translate(_) => {}
        Op::Rotate(_, angle) => d.rotation = (d.rotation + angle).normalized(),
        Op::Flip(_) => {
            // The direction mirrors left-right, so the side the line sits on swaps.
            d.rotation = (Millideg::from_deg(180) - d.rotation).normalized();
            d.offset = -d.offset;
        }
    }
}

/// Mirrors a Free Pad's own frame left-right, as flipping it does: its corners, offset
/// and slot turn over, and an SMD Pad moves to the other side. The caller mirrors its
/// position and rotation.
fn mirror_free_pad(pad: &mut FreePad) {
    pad.corners = pad.corners.map(Corners::mirrored);
    pad.offset = pad.offset.map(|o| Point::new(-o.x, o.y));
    if let Some(hole) = &mut pad.hole {
        hole.rotation = Millideg((-hole.rotation.0).rem_euclid(180_000));
    }
    if let Some(side) = pad.form().copper_side() {
        pad.side = match side {
            Side::Top => Some(Side::Bottom),
            Side::Bottom => None,
        };
    }
}

/// The placeable objects named by `uuids` (each once, in order), or `invalid_params` at
/// `/objects/i` for one that is not a Footprint, Free Pad or the Output Origin.
pub(super) fn resolve(pcb: &PcbDocument, uuids: &[Uuid]) -> Result<Vec<Item>, CommandError> {
    if uuids.is_empty() {
        return Err(CommandError::invalid_params(
            "/objects",
            "nothing is selected",
        ));
    }
    let mut items: Vec<Item> = Vec::with_capacity(uuids.len());
    for (i, &uuid) in uuids.iter().enumerate() {
        if items.iter().any(|it| it.uuid() == uuid) {
            continue;
        }
        let item = if let Some(f) = pcb.footprint(uuid) {
            Item::Footprint(Box::new(f.clone()))
        } else if let Some(p) = pcb.free_pad(uuid) {
            Item::FreePad(Box::new(p.clone()))
        } else if let Some(o) = pcb.output_origin().filter(|o| o.uuid == uuid) {
            Item::Origin(o.clone())
        } else if let Some(d) = pcb.dimension(uuid) {
            Item::Dimension(Box::new(d.clone()))
        } else if let Some(o) = pcb.outline().filter(|o| o.uuid == uuid) {
            Item::Outline(o.clone())
        } else if let Some(c) = pcb.cutout(uuid) {
            Item::Cutout(c.clone())
        } else if let Some(g) = pcb.guide(uuid) {
            Item::Guide(g.clone())
        } else if let Some(g) = pcb.local_grid(uuid) {
            Item::LocalGrid(Box::new(g.clone()))
        } else if let Some(t) = pcb.track(uuid) {
            Item::Track(Box::new(t.clone()))
        } else if let Some(v) = pcb.via(uuid) {
            Item::Via(Box::new(v.clone()))
        } else if let Some(t) = pcb.text(uuid) {
            Item::Text(Box::new(t.clone()))
        } else if let Some(g) = pcb.graphic(uuid) {
            Item::Graphic(Box::new(g.clone()))
        } else if let Some(z) = pcb.zone(uuid) {
            if z.follows_outline {
                return Err(CommandError::invalid_params(
                    &format!("/objects/{i}"),
                    format!("Zone {uuid} follows the Board Outline: move the outline instead"),
                ));
            }
            Item::Zone(Box::new(z.clone()))
        } else if let Some(c) = pcb.zone_cutout(uuid) {
            Item::ZoneCutout(Box::new(c.clone()))
        } else if let Some(k) = pcb.keepout(uuid) {
            Item::Keepout(Box::new(k.clone()))
        } else if let Some(a) = pcb.rule_area(uuid) {
            Item::RuleArea(Box::new(a.clone()))
        } else {
            return Err(CommandError::invalid_params(
                &format!("/objects/{i}"),
                format!(
                    "{uuid} is not a Footprint, Free Pad, Dimension, Guide, Local Grid, \
                     Output Origin, Board Outline, Board Cutout, Track, Via, text, board \
                     graphic, Zone, Zone Cutout, Keepout or Rule Area on the board"
                ),
            ));
        };
        items.push(item);
    }
    refuse_lone_dimensions(&items)?;
    Ok(items)
}

/// `rejected` when a Dimension would move without an object it references: it can only
/// move together with them.
fn refuse_lone_dimensions(items: &[Item]) -> Result<(), CommandError> {
    for item in items {
        let Item::Dimension(d) = item else {
            continue;
        };
        let left: Vec<Uuid> = d
            .references()
            .into_iter()
            .filter(|r| !items.iter().any(|i| i.uuid() == *r))
            .collect();
        if !left.is_empty() {
            let mut err = CommandError::rejected(
                "a Dimension with a reference can't move alone; select it with the \
                 objects it references to move them together",
            );
            err.details = Some(json!({ "dimension": d.uuid, "references": left }));
            return Err(err);
        }
    }
    Ok(())
}

/// `rejected` when any of `items` is locked, unless `include_locked`.
fn refuse_locked(
    pcb: &PcbDocument,
    items: &[Item],
    include_locked: bool,
) -> Result<(), CommandError> {
    crate::lock::refuse(pcb, items.iter().map(Item::uuid), include_locked, "move")
}

/// The union of every item's box.
fn extent(pcb: &PcbDocument, items: &[Item]) -> Bounds {
    items
        .iter()
        .map(|i| i.bounds(pcb))
        .reduce(Bounds::union)
        .expect("a selection is never empty")
}

/// The point a rotate or flip turns about when the params leave it out: a lone item's
/// own position, else the middle of the selection's extent.
fn default_center(pcb: &PcbDocument, items: &[Item]) -> Point {
    match items {
        [one] => one.at(),
        _ => extent(pcb, items).center(),
    }
}

/// Where `objects` turn and flip about when no centre is given: a lone object's own
/// position, else the middle of their extent.
pub fn anchor(pcb: &PcbDocument, objects: &[Uuid]) -> Result<Point, CommandError> {
    Ok(default_center(pcb, &resolve(pcb, objects)?))
}

/// `objects` as they would be after `ops`, one after another, without changing the board:
/// for showing a move in flight. Refused as the Commands refuse (locked Footprints,
/// objects that cannot be placed).
pub fn preview(
    pcb: &PcbDocument,
    objects: &[Uuid],
    ops: &[Op],
) -> Result<Vec<Object>, CommandError> {
    refuse_locked(pcb, &resolve(pcb, objects)?, false)?;
    preview_including_locked(pcb, objects, ops)
}

/// [`preview`] with locked objects moved too, as the Commands move them given
/// `include_locked`: a move that will ask before it runs (Protect Locked Objects off).
pub fn preview_including_locked(
    pcb: &PcbDocument,
    objects: &[Uuid],
    ops: &[Op],
) -> Result<Vec<Object>, CommandError> {
    let mut items = resolve(pcb, objects)?;
    refuse_unturnable(&items, ops)?;
    let before = items.clone();
    let carried = carried_aids(pcb, &items, ops);
    for item in &mut items {
        for op in ops {
            item.apply(*op);
        }
    }
    let followers = followers(pcb, &before, &items);
    items.extend(carried);
    items.extend(followers);
    Ok(items.into_iter().map(|i| i.into_object(pcb.uuid)).collect())
}

/// Applies one Op per item (`ops` in the same order), refusing locked objects first unless
/// `include_locked`, and writes the items back.
fn place(
    cx: &mut Context<'_>,
    items: Vec<Item>,
    ops: impl IntoIterator<Item = Op>,
    include_locked: bool,
) -> Result<Placed, CommandError> {
    place_among(cx, items, ops, include_locked, How::default(), &[])
}

/// [`place`] in an obstacle mode: when every item is a Footprint, `avoid` shortens each
/// straight move to its last clear point (and refuses a turn that comes too close), and
/// `push` slides the Footprints in the way, or else acts as `avoid`. `selection` is the
/// whole moved selection (the items when empty), which is no obstacle to itself. With
/// `how.reconnect`, the copper between moved Footprints goes along and the router joins the
/// other Tracks to them again ([`tracks`]).
fn place_among(
    cx: &mut Context<'_>,
    mut items: Vec<Item>,
    ops: impl IntoIterator<Item = Op>,
    include_locked: bool,
    how: How,
    selection: &[Uuid],
) -> Result<Placed, CommandError> {
    let mode = how.obstacle_mode;
    let mut footprints = items.iter().filter(|i| matches!(i, Item::Footprint(_)));
    let routing = match (how.move_with_routing, footprints.next(), footprints.next()) {
        (false, ..) => None,
        (true, Some(one), None) => Some(one.uuid()),
        _ => {
            return Err(CommandError::invalid_params(
                "/move_with_routing",
                "only a move of one Footprint takes its relevant routing along",
            ));
        }
    };
    let pcb = super::pcb(cx)?;
    refuse_locked(pcb, &items, include_locked)?;
    let document = pcb.uuid;
    let mut ops: Vec<Op> = ops.into_iter().collect();
    refuse_unturnable(&items, &ops)?;
    let only_footprints = items.iter().all(|i| matches!(i, Item::Footprint(_)));
    let (mut pushed, mut fell_back) = (Vec::new(), None);
    if mode != ObstacleMode::Ignore && only_footprints && !items.is_empty() {
        let own: Vec<Uuid> = items.iter().map(Item::uuid).collect();
        let selection = if selection.is_empty() {
            &own[..]
        } else {
            selection
        };
        let out = obstacles(pcb, &items, ops, mode, selection)?;
        (ops, pushed, fell_back) = (out.ops, out.pushed, out.fell_back);
    }
    let pushed_uuids: Vec<Uuid> = pushed.iter().map(|p| p.footprint).collect();
    // A pushed Footprint goes as a moved one does, its Tracks treated alike.
    for p in &pushed {
        let f = pcb.footprint(p.footprint).expect("pushed from the board");
        items.push(Item::Footprint(Box::new(f.clone())));
        ops.push(Op::Translate(p.by));
    }
    let before = items.clone();
    let outline_op = items
        .iter()
        .zip(&ops)
        .find_map(|(i, op)| matches!(i, Item::Outline(_)).then_some(*op));
    let carried = carried_aids(pcb, &items, outline_op.as_slice());
    let moving: Vec<tracks::Moving> = items
        .iter()
        .zip(&ops)
        .filter(|(item, _)| {
            (how.reconnect || how.move_with_routing) && matches!(item, Item::Footprint(_))
        })
        .map(|(item, op)| tracks::Moving {
            footprint: item.uuid(),
            ops: vec![*op],
        })
        .collect();
    for (item, op) in items.iter_mut().zip(ops) {
        item.apply(op);
    }
    let followers = followers(pcb, &before, &items);
    items.extend(carried);
    items.extend(followers);
    let objects: Vec<Uuid> = items.iter().map(Item::uuid).collect();
    let moved: Vec<Object> = (items.into_iter().map(|i| i.into_object(document))).collect();
    let settled = if moving.is_empty() {
        None
    } else {
        let copper = super::board_copper(cx)?;
        let carried = match routing {
            Some(f) => tracks::with_routing(pcb, &copper, &moving, &objects, f),
            None => tracks::inside(pcb, &copper, &moving, &objects),
        };
        let footprints: Vec<Uuid> = moving.iter().map(|m| m.footprint).collect();
        let project = cx.project()?;
        tracks::settle(
            project,
            &copper,
            moved.clone(),
            &footprints,
            &carried,
            SmoothingOptions::default(),
            how.reconnect,
        )
    };
    let tx = cx.tx()?;
    for object in moved {
        tx.replace(object)?;
    }
    let (copper, detached) = match settled {
        Some(settled) => write_settled(cx, document, settled)?,
        None => Default::default(),
    };
    Ok(Placed {
        objects,
        pushed: pushed_uuids,
        fell_back,
        copper,
        detached,
    })
}

/// Writes what the router made of the Tracks round moved Footprints. Returns the Tracks
/// and Vias that changed, are new or are gone, and the Tracks with an end left detached.
fn write_settled(
    cx: &mut Context<'_>,
    document: Uuid,
    settled: tracks::Settled,
) -> Result<(Vec<Uuid>, Vec<Uuid>), CommandError> {
    let mut copper: Vec<Uuid> = (settled.vias.iter().map(|v| v.uuid))
        .chain(settled.tracks.iter().map(|t| t.uuid))
        .chain(settled.deleted.iter().copied())
        .collect();
    let new: Vec<(Uuid, Track)> = (settled.added.into_iter())
        .map(|t| (cx.new_id(), t))
        .collect();
    let tx = cx.tx()?;
    for uuid in &settled.deleted {
        tx.remove(*uuid)?;
    }
    for v in settled.vias {
        tx.replace(Object::Via(InDocument::new(document, v)))?;
    }
    for t in settled.tracks {
        tx.replace(Object::Track(InDocument::new(document, t)))?;
    }
    for (uuid, mut t) in new {
        t.uuid = uuid;
        copper.push(uuid);
        tx.insert(Object::Track(InDocument::new(document, t)))?;
    }
    let mut detached: Vec<Uuid> = settled.left.iter().map(|d| d.track).collect();
    detached.sort();
    detached.dedup();
    Ok((copper, detached))
}

/// The carried copper at its new place: its Tracks and Vias after its ops.
pub(crate) fn moved_copper(pcb: &PcbDocument, carried: &tracks::Carried) -> crate::drag::Plan {
    let mut plan = crate::drag::Plan::default();
    for track in carried.tracks.iter().filter_map(|t| pcb.track(*t)) {
        let mut track = track.clone();
        let (TrackGeometry::Line { from, to } | TrackGeometry::Arc { from, to, .. }) =
            &mut track.geometry;
        for op in &carried.ops {
            (*from, *to) = (point_by(*from, *op), point_by(*to, *op));
        }
        plan.modified.push(track);
    }
    for via in carried.vias.iter().filter_map(|v| pcb.via(*v)) {
        let mut via = via.clone();
        for op in &carried.ops {
            via.at = point_by(via.at, *op);
        }
        plan.vias.push(via);
    }
    plan
}

/// What [`obstacles`] makes of a Footprint move.
struct Obstacled {
    /// The ops as they come out: straight moves shortened in `avoid`.
    ops: Vec<Op>,
    pushed: Vec<Pushed>,
    fell_back: Option<Fallback>,
}

/// The Footprint `items` with their `ops` in obstacle `mode`.
fn obstacles(
    pcb: &PcbDocument,
    items: &[Item],
    ops: Vec<Op>,
    mode: ObstacleMode,
    selection: &[Uuid],
) -> Result<Obstacled, CommandError> {
    let straight: Option<Vec<(Uuid, Point)>> = items
        .iter()
        .zip(&ops)
        .map(|(item, op)| match op {
            Op::Translate(by) => Some((item.uuid(), *by)),
            _ => None,
        })
        .collect();
    if let Some(moves) = straight {
        let resolved = place::resolve(pcb, selection, &moves, mode);
        let ops = resolved.by.into_iter().map(Op::Translate).collect();
        return Ok(Obstacled {
            ops,
            pushed: resolved.pushed,
            fell_back: resolved.fell_back,
        });
    }
    // A turn has no straight path to stop along: it goes all the way or not at all.
    let moved: Vec<FootprintInstance> = items
        .iter()
        .zip(&ops)
        .filter_map(|(item, op)| {
            let mut item = item.clone();
            item.apply(*op);
            match item {
                Item::Footprint(f) => Some(*f),
                _ => None,
            }
        })
        .collect();
    let mut fell_back = None;
    if mode == ObstacleMode::Push {
        let push = Field::new(pcb, selection).push(pcb, &moved);
        if push.fell_back.is_none() {
            return Ok(Obstacled {
                ops,
                pushed: push.pushed,
                fell_back: None,
            });
        }
        fell_back = push.fell_back;
    }
    let blocked = place::new_overlaps(pcb, selection, &moved);
    if let Some(first) = blocked.first() {
        let name = |uuid: Uuid| {
            pcb.footprint(uuid)
                .map_or_else(|| uuid.to_string(), |f| f.designator.clone())
        };
        let mut err = CommandError::rejected(format!(
            "turned, {} would come within courtyard_clearance of {}: with obstacle_mode \
             {} a turn goes all the way or not at all",
            name(first.moved),
            name(first.other),
            if mode == ObstacleMode::Push {
                "push falling back to avoid"
            } else {
                "avoid"
            }
        ));
        err.details = Some(json!({ "overlaps": blocked, "fell_back": fell_back }));
        return Err(err);
    }
    Ok(Obstacled {
        ops,
        pushed: Vec::new(),
        fell_back,
    })
}
