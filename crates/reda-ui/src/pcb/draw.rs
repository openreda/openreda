//! The PCB drawing Tools: Board Outline (polygon or rectangle) and Cutouts, Zones,
//! Keepouts and Rule Areas, text, lines, arcs and rectangles on the active Layer, Free Pads, the
//! Output Origin, Guides and the measure Tool. (Mechanical Parts are placed
//! from the Library panel by the placement Tool, `crate::placement`.)
//!
//! Each is a small state machine over the same pointer events as the select Tool
//! (press, drag, release, hover), fed by the Shell while a drawing [`Tool`] is active:
//!
//! - **Polygons** (outline, cutout, Zone, Keepout, Rule Area): each click puts down a corner; a click
//!   back on the first corner, on the last one again, or `tool.finish` (Enter) closes it.
//!   `tool.undo_segment` (Backspace) takes back the last corner.
//! - **Two points** (outline rectangle, line, rectangle, and a Keepout or Rule Area drawn
//!   as a rectangle or circle): two clicks, or one drag.
//! - **Arcs**: the two ends, then a point the arc passes through.
//! - **One point** (text, Free Pad, Output Origin, line and point Guides): a click; text
//!   then asks for its words ([`Draw::pending_text`]). A line Guide's angle is
//!   [`Draw::guide_angle`], which Space (`tool.rotate`) cycles.
//! - **Measure**: a click starts, the cursor follows, a second click finishes it
//!   ([`super::measure`] keeps it); the next click starts another.
//!
//! Nothing runs while a shape is drawn: [`Draw::preview`] gives what to draw over the
//! canvas. A finished shape runs exactly one Command, with the values of its kind's
//! Object Defaults ([`crate::object_defaults`]) in its params; the measure Tool changes
//! nothing. Points snap like the select Tool's (Pads, Track ends and
//! Vias, else the grid).

mod geometry;

use reda_engine::model::geom::{Millideg, Nm, Point};
use reda_engine::model::{LayerKind, Project, Restriction, Uuid};
use reda_engine::pcb::Copper;
use reda_engine::preferences::{ArcToolMode, DrawingKind, KeepoutToolShape, ObjectDefaults};
use serde_json::{Value, json};

use crate::shell::Shell;
use crate::snap::{self, Snapped};
use crate::tools::Tool;
use crate::tr;

pub use geometry::arc_through;

/// What a Tool in progress draws over the canvas, in board nm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// The path so far, the cursor included.
    pub points: Vec<Point>,
    /// Whether the path closes back to its first point.
    pub closed: bool,
}

/// A measurement between two points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measurement {
    pub from: Point,
    pub to: Point,
}

impl Measurement {
    /// The straight distance, to the nearest nm.
    pub fn distance(&self) -> Nm {
        let (dx, dy) = (
            (self.to.x.0 - self.from.x.0) as f64,
            (self.to.y.0 - self.from.y.0) as f64,
        );
        Nm(dx.hypot(dy).round() as i64)
    }
}

/// How a Tool takes its points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Polygon,
    TwoPoints,
    Arc,
    Point,
    Measure,
    /// Two ends, then where the dimension line sits.
    Dimension,
    None,
}

fn shape(tool: Tool, region: KeepoutToolShape) -> Shape {
    match tool {
        Tool::Keepout | Tool::RuleArea if region != KeepoutToolShape::Polygon => Shape::TwoPoints,
        Tool::BoardOutline
        | Tool::BoardCutout
        | Tool::Zone
        | Tool::ZoneCutout
        | Tool::Keepout
        | Tool::RuleArea => Shape::Polygon,
        Tool::BoardOutlineRect
        | Tool::Line
        | Tool::Rect
        | Tool::LocalGrid
        | Tool::PolarGrid
        | Tool::MoveBy
        | Tool::Swap => Shape::TwoPoints,
        Tool::Arc => Shape::Arc,
        Tool::Text
        | Tool::FreePad
        | Tool::OutputOrigin
        | Tool::Guide
        | Tool::PointGuide
        | Tool::RotateAbout
        | Tool::PlaceDxf => Shape::Point,
        Tool::Measure => Shape::Measure,
        Tool::Dimension => Shape::Dimension,
        // Not a board drawing Tool (see `Tool::draws_on_board`).
        _ => Shape::None,
    }
}

/// The drawing Tools' state between events.
#[derive(Debug)]
pub struct Draw {
    tool: Tool,
    /// The points put down so far.
    points: Vec<Point>,
    /// The Dimension Tool's ends so far, each with the Hotspot it attached to.
    ends: Vec<reda_engine::model::DimensionEnd>,
    /// Where the cursor snapped last.
    cursor: Option<Snapped>,
    /// Where the button went down, snapped, and whether it has moved since.
    pressed: Option<Point>,
    dragged: bool,
    /// Where text waits for its words.
    text_at: Option<Point>,
    /// The measurement in progress, following the cursor.
    measure: Option<Measurement>,
    /// The Keepout or Rule Area Tool's shape, from its Object Default when the cursor
    /// last moved.
    region: KeepoutToolShape,
    /// The arc Tool's mode, from its Preference when the cursor last moved.
    arc: ArcToolMode,
    /// The line Guide Tool's angle: 0°, 90°, 45° or 135° (−45°).
    guide_angle: Millideg,
    /// The size of the DXF drawing Place with cursor carries, when the cursor last moved.
    dxf_size: Option<(Nm, Nm)>,
}

/// The spokes of a polar Local Grid the Tool places: every 15°.
const POLAR_ANGLE_STEP: Millideg = Millideg(15_000);

/// The angles Space cycles a line Guide through: horizontal, vertical, +45°, −45°.
const GUIDE_ANGLES: [Millideg; 4] = [
    Millideg(0),
    Millideg(90_000),
    Millideg(45_000),
    Millideg(135_000),
];

/// How far either way of the cursor a line Guide's preview reaches: past any canvas.
const GUIDE_PREVIEW_REACH: f64 = 10e9;

/// The line a line Guide Tool at `angle` would place through `at`, as two far points: what
/// the board and the Footprint editor draw under the cursor.
pub(crate) fn guide_preview(at: Point, angle: Millideg) -> [Point; 2] {
    let t = (angle.0 as f64 / 1000.0).to_radians();
    let (dx, dy) = (t.cos() * GUIDE_PREVIEW_REACH, t.sin() * GUIDE_PREVIEW_REACH);
    let along = |s: f64| {
        Point::new(
            Nm((at.x.0 as f64 + s * dx).round() as i64),
            Nm((at.y.0 as f64 + s * dy).round() as i64),
        )
    };
    [along(-1.0), along(1.0)]
}

/// The add params of the Guide a click of `tool` (the line or point Guide Tool, else
/// `None`) at `at` places, a line at `angle`: `pcb.guide.add`'s, and the Footprint
/// editor's with its `footprint`.
pub(crate) fn guide_params(tool: Tool, at: Point, angle: Millideg) -> Option<Value> {
    let at = json!({"x": at.x.0, "y": at.y.0});
    match tool {
        Tool::Guide => Some(json!({"kind": "line", "at": at, "angle": angle.0})),
        Tool::PointGuide => Some(json!({"kind": "point", "at": at})),
        _ => None,
    }
}

impl Default for Draw {
    fn default() -> Draw {
        Draw {
            tool: Tool::Select,
            points: Vec::new(),
            ends: Vec::new(),
            cursor: None,
            pressed: None,
            dragged: false,
            text_at: None,
            measure: None,
            region: KeepoutToolShape::Polygon,
            arc: ArcToolMode::Edge,
            guide_angle: GUIDE_ANGLES[0],
            dxf_size: None,
        }
    }
}

impl Draw {
    /// Starts `tool` afresh, dropping anything in progress.
    pub fn start(&mut self, tool: Tool) {
        *self = Draw {
            tool,
            ..Draw::default()
        };
    }

    fn shape(&self) -> Shape {
        shape(self.tool, self.region)
    }

    pub(crate) fn in_progress(&self) -> bool {
        self.pressed.is_some()
            || !self.points.is_empty()
            || !self.ends.is_empty()
            || self.text_at.is_some()
            || self.measure.is_some()
    }

    /// The Tool being drawn with.
    pub fn tool(&self) -> Tool {
        self.tool
    }

    /// Where the cursor last snapped, for the snap marker.
    pub fn snap(&self) -> Option<Snapped> {
        self.cursor
    }

    /// The angle the line Guide Tool places at.
    pub fn guide_angle(&self) -> Millideg {
        self.guide_angle
    }

    /// Space with the line Guide Tool: the next of horizontal, vertical, +45° and −45°.
    pub fn cycle_guide_angle(&mut self) {
        let i = GUIDE_ANGLES.iter().position(|a| *a == self.guide_angle);
        self.guide_angle = GUIDE_ANGLES[i.map_or(0, |i| (i + 1) % GUIDE_ANGLES.len())];
    }

    /// What to draw over the canvas while a shape is in progress (the line Guide Tool:
    /// the Guide a click would place).
    pub fn preview(&self) -> Option<Preview> {
        let cursor = self.cursor.map(|s| s.at);
        if self.tool == Tool::Guide {
            return Some(Preview {
                points: guide_preview(cursor?, self.guide_angle).to_vec(),
                closed: false,
            });
        }
        if self.tool == Tool::PlaceDxf {
            // The drawing's bounds, its lower-left corner on the cursor.
            let (c, (w, h)) = (cursor?, self.dxf_size?);
            let far = Point::new(c.x + w, c.y + h);
            return Some(Preview {
                points: geometry::rect_corners(c, far).to_vec(),
                closed: true,
            });
        }
        match self.shape() {
            Shape::Polygon => {
                if self.points.is_empty() {
                    return None;
                }
                let mut points = self.points.clone();
                points.extend(cursor.filter(|c| points.last() != Some(c)));
                let closed = points.len() > 2;
                Some(Preview { points, closed })
            }
            Shape::TwoPoints => {
                // A drag shows its shape before the release puts both ends down.
                let first = self.points.first().copied();
                let a = first.or(self.pressed.filter(|_| self.dragged))?;
                let b = cursor?;
                Some(match self.tool {
                    Tool::Keepout | Tool::RuleArea if self.region == KeepoutToolShape::Circle => {
                        Preview {
                            points: geometry::circle_points(a, b),
                            closed: true,
                        }
                    }
                    Tool::PolarGrid => Preview {
                        points: geometry::circle_points(a, b),
                        closed: true,
                    },
                    Tool::Line | Tool::MoveBy | Tool::Swap => Preview {
                        points: vec![a, b],
                        closed: false,
                    },
                    _ => Preview {
                        points: geometry::rect_corners(a, b).to_vec(),
                        closed: true,
                    },
                })
            }
            Shape::Arc if self.arc != ArcToolMode::Edge => {
                let c = cursor?;
                Some(match (self.arc, &self.points[..]) {
                    (ArcToolMode::Circle, [centre]) => Preview {
                        points: geometry::circle_points(*centre, c),
                        closed: true,
                    },
                    (_, [centre, start]) => Preview {
                        points: geometry::arc_about(*centre, *start, c).map_or_else(
                            || vec![*centre, *start],
                            |(_, sweep)| geometry::arc_points_about(*centre, *start, sweep),
                        ),
                        closed: false,
                    },
                    (_, [centre]) => Preview {
                        points: vec![*centre, c],
                        closed: false,
                    },
                    _ => return None,
                })
            }
            Shape::Arc => {
                let c = cursor?;
                match self.points[..] {
                    [a] => Some(Preview {
                        points: vec![a, c],
                        closed: false,
                    }),
                    [a, b] => Some(Preview {
                        points: geometry::arc_points(a, b, c).unwrap_or_else(|| vec![a, c, b]),
                        closed: false,
                    }),
                    _ => None,
                }
            }
            Shape::Dimension => {
                let c = cursor?;
                match self.points[..] {
                    [a] => Some(Preview {
                        points: vec![a, c],
                        closed: false,
                    }),
                    [a, b] => Some(Preview {
                        points: super::dimension_edit::preview_points(
                            a,
                            b,
                            super::dimension_edit::offset_of(
                                a,
                                super::dimension_edit::rotation_of(a, b),
                                c,
                            ),
                        ),
                        closed: false,
                    }),
                    _ => None,
                }
            }
            Shape::Point | Shape::Measure | Shape::None => None,
        }
    }

    /// The measurement in progress, while the measure Tool has one.
    pub fn measurement(&self) -> Option<Measurement> {
        self.measure.filter(|_| self.tool == Tool::Measure)
    }

    /// Where text waits for its words, after a click with the text Tool.
    pub fn pending_text(&self) -> Option<Point> {
        self.text_at
    }

    /// The cursor is at `at` with no button down.
    pub fn hover(&mut self, shell: &Shell, at: Point) -> Snapped {
        let region = region_shape(self.tool, &crate::object_defaults::current(shell));
        if region != self.region && self.points.is_empty() {
            self.region = region;
        }
        let arc = shell.preferences().pcb.arc.mode;
        if arc != self.arc && self.points.is_empty() {
            self.arc = arc;
        }
        if self.tool == Tool::PlaceDxf {
            self.dxf_size = super::dxf_import::pending(shell).map(|p| p.size);
        }
        let snapped = self.snapped(shell, at);
        self.cursor = Some(snapped);
        if let Some(m) = &mut self.measure {
            m.to = snapped.at;
        }
        snapped
    }

    /// A button went down at `at`.
    pub fn press(&mut self, shell: &Shell, at: Point) {
        let p = self.hover(shell, at).at;
        self.pressed = Some(p);
        self.dragged = false;
    }

    /// The pointer moved to `at` with the button down.
    pub fn drag(&mut self, shell: &Shell, at: Point) {
        self.hover(shell, at);
        self.dragged = true;
    }

    /// The button came up: a click puts down the press point; a drag puts down where it
    /// ended, and for a two-point shape not yet started, both ends.
    pub fn release(&mut self, shell: &mut Shell) {
        let Some(pressed) = self.pressed.take() else {
            return;
        };
        let end = self.cursor.map_or(pressed, |s| s.at);
        if self.dragged && end != pressed {
            if self.shape() == Shape::TwoPoints && self.points.is_empty() {
                self.put(shell, pressed);
            }
            self.put(shell, end);
        } else {
            self.put(shell, pressed);
        }
        self.dragged = false;
    }

    /// `tool.finish` (Enter): closes a polygon with three corners or more, or places a
    /// Dimension on its two ends at its Object Default's offset.
    pub fn finish(&mut self, shell: &mut Shell) {
        let enough = match self.shape() {
            Shape::Polygon => self.points.len() > 2,
            Shape::Dimension => self.ends.len() == 2,
            _ => false,
        };
        if enough {
            let points = std::mem::take(&mut self.points);
            self.commit(shell, &points);
            self.ends.clear();
        }
    }

    /// `tool.undo_segment` (Backspace): takes back the last point.
    pub fn undo_segment(&mut self) {
        self.ends.truncate(self.points.len().saturating_sub(1));
        if self.points.pop().is_none() && self.tool == Tool::Measure {
            self.measure = None;
        }
    }

    /// Esc, or another Tool: drops what is in progress.
    pub fn cancel(&mut self) {
        let tool = self.tool;
        self.start(tool);
    }

    /// Text's words arrived: places it where the text Tool was clicked.
    pub fn place_text(&mut self, shell: &mut Shell, text: &str) {
        let Some(at) = self.text_at.take() else {
            return;
        };
        if text.trim().is_empty() {
            return;
        }
        let Some((kind, layer)) = graphics_layer(shell) else {
            return;
        };
        let defaults = crate::object_defaults::current(shell).pcb.text;
        let look = defaults.of(kind);
        let _ = shell.run_reporting(
            "pcb.text.add",
            json!({"layer": layer, "text": text, "x": at.x, "y": at.y,
                   "height": look.height.nm().0, "thickness": look.thickness.nm().0,
                   "font": look.font, "justify": defaults.justify}),
        );
    }

    /// Drops text waiting for its words.
    pub fn cancel_text(&mut self) {
        self.text_at = None;
    }

    fn snapped(&self, shell: &Shell, at: Point) -> Snapped {
        let mut targets = match self.tool {
            Tool::Dimension => super::dimension_edit::targets(shell),
            _ => super::tool::board_hotspots(shell).to_vec(),
        };
        // A polygon's own first corner catches the cursor, to close it.
        if self.shape() == Shape::Polygon
            && self.points.len() > 2
            && let Some(&first) = self.points.first()
        {
            targets.push(snap::Target::point(
                first,
                snap::Hotspot::OutlineVertex,
                Uuid::NIL,
                snap::OnLayers::Every,
            ));
        }
        super::tool::snap_board(shell, at, &targets)
    }

    fn radius(&self, shell: &Shell) -> Nm {
        shell.preferences().pcb.snap_distance.nm()
    }

    /// Puts down point `p`.
    fn put(&mut self, shell: &mut Shell, p: Point) {
        let first = self.points.is_empty();
        match self.shape() {
            Shape::Polygon => {
                let closes = self.points.len() > 2
                    && (self.points.last() == Some(&p)
                        || near(self.points[0], p, self.radius(shell)));
                if closes {
                    let points = std::mem::take(&mut self.points);
                    self.commit(shell, &points);
                } else if self.points.last() != Some(&p) && (!first || self.can_start(shell, p)) {
                    self.points.push(p);
                }
            }
            Shape::TwoPoints => {
                if first {
                    if self.can_start(shell, p) {
                        self.points.push(p);
                    }
                } else if self.points[0] != p {
                    let points = [self.points[0], p];
                    self.points.clear();
                    self.commit(shell, &points);
                }
            }
            Shape::Arc => {
                if (first && !self.can_start(shell, p)) || self.points.contains(&p) {
                    return;
                }
                self.points.push(p);
                let needed = match self.arc {
                    ArcToolMode::Circle => 2,
                    ArcToolMode::Edge | ArcToolMode::Center => 3,
                };
                if self.points.len() == needed {
                    let points = std::mem::take(&mut self.points);
                    self.commit(shell, &points);
                }
            }
            Shape::Point => {
                if self.tool == Tool::Text {
                    if self.can_start(shell, p) {
                        self.text_at = Some(p);
                    }
                } else {
                    self.commit(shell, &[p]);
                }
            }
            Shape::Dimension => {
                if (first && !self.can_start(shell, p)) || self.points.contains(&p) {
                    return;
                }
                if self.points.len() < 2 {
                    let snapped = self.cursor.filter(|s| s.at == p).unwrap_or(Snapped {
                        at: p,
                        hit: snap::Hit::Free,
                    });
                    let Some(pcb) = shell.engine().project().and_then(|pr| pr.pcb()) else {
                        return;
                    };
                    self.ends.push(super::dimension_edit::end_at(pcb, snapped));
                }
                self.points.push(p);
                if self.points.len() == 3 {
                    let points = std::mem::take(&mut self.points);
                    self.commit(shell, &points);
                    self.ends.clear();
                }
            }
            Shape::Measure => match self.measure.take() {
                // The second click finishes it: it stays for the session, logged to
                // Messages, and the next click starts another.
                Some(mut m) => {
                    m.to = p;
                    super::measure::record(shell, m);
                }
                None => self.measure = Some(Measurement { from: p, to: p }),
            },
            Shape::None => {}
        }
    }

    /// Whether the active Layer suits the Tool; reports why not.
    fn can_start(&self, shell: &mut Shell, p: Point) -> bool {
        let problem = match self.tool {
            Tool::Zone | Tool::ZoneCutout => {
                let copper = active_layer(shell).is_some_and(|(kind, _)| kind == LayerKind::Copper);
                (!copper).then(|| tr!("pcb-draw-needs-copper"))
            }
            Tool::Keepout
                if !crate::object_defaults::current(shell)
                    .pcb
                    .keepout
                    .all_layers =>
            {
                let copper = active_layer(shell).is_some_and(|(kind, _)| kind == LayerKind::Copper);
                (!copper).then(|| tr!("pcb-draw-needs-copper"))
            }
            Tool::Text | Tool::Line | Tool::Arc | Tool::Rect | Tool::Dimension => {
                graphics_layer(shell)
                    .is_none()
                    .then(|| tr!("pcb-draw-needs-graphics-layer"))
            }
            Tool::MoveBy | Tool::RotateAbout => shell
                .selection()
                .objects
                .is_empty()
                .then(|| tr!("pcb-draw-needs-selection")),
            Tool::Swap => footprint_at(shell, Some(p))
                .is_none()
                .then(|| tr!("pcb-swap-pick-footprint")),
            _ => None,
        };
        match problem {
            Some(message) => {
                shell.report(message);
                false
            }
            None => true,
        }
    }

    /// Runs the one Command the finished shape `points` makes.
    fn commit(&mut self, shell: &mut Shell, points: &[Point]) {
        let Some((id, params)) = self.command(shell, points) else {
            return;
        };
        let _ = shell.run_reporting(id, params);
        if self.tool == Tool::PlaceDxf {
            // Placed once: the Tool lets go of the drawing and Select is back.
            super::dxf_import::placed(shell);
        }
    }

    fn command(&self, shell: &mut Shell, points: &[Point]) -> Option<(&'static str, Value)> {
        let vertices = || -> Value { points.iter().map(|p| xy(*p)).collect() };
        let defaults: ObjectDefaults = crate::object_defaults::current(shell);
        let pcb = &defaults.pcb;
        let drawing = graphics_layer(shell);
        let layer = || drawing.map(|(_, uuid)| uuid);
        let kind = drawing.map_or(DrawingKind::Copper, |(kind, _)| kind);
        Some(match self.tool {
            Tool::BoardOutline => ("pcb.board_outline.add", json!({"vertices": vertices()})),
            Tool::BoardOutlineRect => {
                let corners = geometry::rect_corners(points[0], points[1]);
                let vertices: Vec<Value> = corners.iter().map(|p| xy(*p)).collect();
                ("pcb.board_outline.add", json!({ "vertices": vertices }))
            }
            Tool::BoardCutout => ("pcb.board_cutout.add", json!({"vertices": vertices()})),
            Tool::Zone => {
                let project = shell.engine().project()?;
                let (layer, net) = zone_layer_and_net(shell, project, points[0])?;
                let mut params = json!({"layer": layer, "vertices": vertices()});
                if let Some(net) = net {
                    params["net"] = json!(net);
                }
                zone_values(&pcb.zone, &mut params);
                ("pcb.zone.add", params)
            }
            Tool::ZoneCutout => {
                let (_, layer) = active_layer(shell)?;
                (
                    "pcb.zone_cutout.add",
                    json!({"layer": layer, "vertices": vertices()}),
                )
            }
            Tool::RuleArea => {
                let vertices = region_vertices(self.region, points)?;
                ("pcb.rule_area.add", json!({ "vertices": vertices }))
            }
            Tool::Keepout => {
                let options = defaults.pcb.keepout.clone();
                let vertices = region_vertices(self.region, points)?;
                let mut params = json!({"vertices": vertices, "restrict": options.restrict});
                // Max height only counts with Footprints ticked, as the Tool options show.
                if let Some(max) = options.max_height
                    && options.restrict.contains(&Restriction::Footprints)
                {
                    params["max_height"] = json!(max.nm().0);
                }
                if !options.all_layers {
                    let (_, layer) = active_layer(shell)?;
                    params["layer"] = json!(layer);
                }
                ("pcb.keepout.add", params)
            }
            Tool::Line => (
                "pcb.graphic.add_line",
                json!({"layer": layer()?, "from": xy(points[0]), "to": xy(points[1]),
                       "width": pcb.line.of(kind).width.nm().0}),
            ),
            Tool::Rect => {
                let rect = pcb.rectangle.of(kind);
                (
                    "pcb.graphic.add_rect",
                    json!({"layer": layer()?, "from": xy(points[0]), "to": xy(points[1]),
                           "width": rect.width.nm().0, "filled": rect.fill}),
                )
            }
            Tool::Arc if self.arc == ArcToolMode::Center => {
                let Some((end, sweep)) = geometry::arc_about(points[0], points[1], points[2])
                else {
                    shell.report(tr!("pcb-draw-arc-straight"));
                    return None;
                };
                (
                    "pcb.graphic.add_arc",
                    json!({"layer": layer()?, "from": xy(points[1]), "to": xy(end),
                           "sweep": sweep.0, "width": pcb.arc.of(kind).width.nm().0}),
                )
            }
            Tool::Arc if self.arc == ArcToolMode::Circle => {
                // A full circle: two half arcs, as one undo step.
                let (centre, edge) = (points[0], points[1]);
                let opposite = centre + (centre - edge);
                let layer = layer()?;
                let width = pcb.arc.of(kind).width.nm().0;
                let half = |from: Point, to: Point| {
                    json!({"id": "pcb.graphic.add_arc", "params":
                        {"layer": layer, "from": xy(from), "to": xy(to), "sweep": 180_000,
                         "width": width}})
                };
                (
                    "batch",
                    json!({"commands": [half(edge, opposite), half(opposite, edge)]}),
                )
            }
            Tool::Arc => {
                let Some(sweep) = arc_through(points[0], points[1], points[2]) else {
                    shell.report(tr!("pcb-draw-arc-straight"));
                    return None;
                };
                (
                    "pcb.graphic.add_arc",
                    json!({"layer": layer()?, "from": xy(points[0]), "to": xy(points[1]),
                           "sweep": sweep.0, "width": pcb.arc.of(kind).width.nm().0}),
                )
            }
            Tool::Dimension => {
                let [a, b] = &self.ends[..] else {
                    return None;
                };
                let rotation = super::dimension_edit::rotation_of(a.point, b.point);
                let d = &pcb.dimension;
                // The third click sets where the line sits; Enter on two ends uses the
                // record's offset.
                let offset = match points.get(2) {
                    Some(at) => super::dimension_edit::offset_of(a.point, rotation, *at).0,
                    None => d.offset.nm().0,
                };
                (
                    "pcb.dimension.add",
                    json!({"layer": layer()?, "a": super::dimension_edit::end_param(a),
                           "b": super::dimension_edit::end_param(b),
                           "rotation": rotation.0, "offset": offset,
                           "width": d.width.nm().0,
                           "extension_width": d.extension_width.nm().0,
                           "gap": d.gap.nm().0, "text_gap": d.text_gap.nm().0,
                           "arrow_size": d.arrow_size.nm().0,
                           "arrow_length": d.arrow_length.nm().0,
                           "arrow_position": d.arrow_position, "precision": d.precision,
                           "units": d.units, "format": d.format,
                           "style": {"height": d.text_height.nm().0}}),
                )
            }
            Tool::FreePad => {
                let pad = &pcb.free_pad;
                let mut params = json!({"kind": pad.kind, "shape": pad.shape,
                                        "at": xy(points[0]), "width": pad.width.nm().0,
                                        "height": pad.height.nm().0});
                if pad.kind != reda_engine::model::PadKind::Smd {
                    params["hole"] = json!({"width": pad.hole.nm().0});
                }
                ("pcb.free_pad.add", params)
            }
            Tool::OutputOrigin => ("pcb.output_origin.set", json!({"at": xy(points[0])})),
            Tool::Guide | Tool::PointGuide => (
                "pcb.guide.add",
                guide_params(self.tool, points[0], self.guide_angle)?,
            ),
            Tool::LocalGrid => {
                // The rectangle's lower-left corner is its origin, so its grid points
                // line up with that corner; it steps by the everyday grid.
                let (a, b) = (points[0], points[1]);
                let origin = Point::new(a.x.min(b.x), a.y.min(b.y));
                let (width, height) = ((a.x.0 - b.x.0).abs(), (a.y.0 - b.y.0).abs());
                if width == 0 || height == 0 {
                    return None;
                }
                let step = shell.grid(shell.engine().project()?.pcb()?.uuid);
                (
                    "pcb.local_grid.add",
                    json!({"shape": {"kind": "cartesian", "origin": xy(origin),
                                     "step_x": step.x.0, "step_y": step.y.0,
                                     "width": width, "height": height}}),
                )
            }
            Tool::PolarGrid => {
                // The press is the centre and the release the outer edge: rings from the
                // centre on the everyday step, spokes every 15°.
                let (centre, edge) = (points[0], points[1]);
                let radius = ((edge.x.0 - centre.x.0) as f64).hypot((edge.y.0 - centre.y.0) as f64);
                let radius = radius.round() as i64;
                if radius == 0 {
                    return None;
                }
                let step = shell.grid(shell.engine().project()?.pcb()?.uuid);
                (
                    "pcb.local_grid.add",
                    json!({"shape": {"kind": "polar", "centre": xy(centre),
                                     "angle_step": POLAR_ANGLE_STEP.0,
                                     "radial_step": step.x.0, "max_radius": radius}}),
                )
            }
            Tool::MoveBy => {
                let by = points[1] - points[0];
                (
                    "pcb.move",
                    json!({"objects": shell.selection().objects, "by": xy(by)}),
                )
            }
            Tool::RotateAbout => {
                let angle = shell
                    .engine()
                    .view()
                    .get::<crate::tools::RotateAboutAngle>()
                    .copied()
                    .unwrap_or_default();
                (
                    "pcb.rotate",
                    json!({"objects": shell.selection().objects, "center": xy(points[0]),
                           "angle": angle.0.0}),
                )
            }
            Tool::PlaceDxf => {
                let mut params = super::dxf_import::pending(shell)?.params;
                params["at"] = xy(points[0]);
                ("pcb.import_dxf", params)
            }
            Tool::Swap => {
                let a = footprint_at(shell, Some(points[0]))?;
                let Some(b) = footprint_at(shell, Some(points[1])).filter(|b| *b != a) else {
                    shell.report(tr!("pcb-swap-pick-footprint"));
                    return None;
                };
                ("pcb.swap", json!({"a": a, "b": b}))
            }
            // Text and Measure commit elsewhere; the rest are not board drawing Tools.
            _ => return None,
        })
    }
}

/// The Zone record's values for a new Zone, into `params`.
fn zone_values(values: &reda_engine::preferences::ZoneDefaults, params: &mut Value) {
    if let Some(c) = values.clearance {
        params["clearance"] = json!(c.nm().0);
    }
    if let Some(w) = values.min_width {
        params["min_width"] = json!(w.nm().0);
    }
    params["pour_over"] = json!(values.pour_over);
    params["remove_unconnected"] = json!(values.remove_unconnected);
    params["min_island_area"] = json!(values.min_island_area.nm2());
}

/// A circle about `centre` through `edge`, as two half-circle arcs.
/// The shape the Keepout or Rule Area Tool draws, from its Object Default.
fn region_shape(tool: Tool, defaults: &ObjectDefaults) -> KeepoutToolShape {
    match tool {
        Tool::RuleArea => defaults.pcb.rule_area.shape,
        _ => defaults.pcb.keepout.shape,
    }
}

/// The vertices of a Keepout or Rule Area drawn as `shape` through `points`: a polygon's
/// corners, a rectangle's two corners, or a circle's centre and a point on its edge.
fn region_vertices(shape: KeepoutToolShape, points: &[Point]) -> Option<Value> {
    Some(match (shape, points) {
        (KeepoutToolShape::Rectangle, [a, b]) => geometry::rect_corners(*a, *b)
            .iter()
            .map(|p| xy(*p))
            .collect(),
        (KeepoutToolShape::Circle, [c, edge]) => circle(*c, *edge)?,
        _ => points.iter().map(|p| xy(*p)).collect(),
    })
}

fn circle(centre: Point, edge: Point) -> Option<Value> {
    if centre == edge {
        return None;
    }
    let opposite = centre + (centre - edge);
    Some(json!([
        {"x": edge.x.0, "y": edge.y.0, "sweep": 180_000},
        {"x": opposite.x.0, "y": opposite.y.0, "sweep": 180_000},
    ]))
}

/// `p` as a point param, in nm.
fn xy(p: Point) -> Value {
    json!({"x": p.x.0, "y": p.y.0})
}

fn near(a: Point, b: Point, radius: Nm) -> bool {
    let (dx, dy) = ((a.x.0 - b.x.0) as f64, (a.y.0 - b.y.0) as f64);
    dx.hypot(dy) <= radius.0 as f64
}

/// The active Layer's kind and side.
fn active_layer(shell: &Shell) -> Option<(LayerKind, Uuid)> {
    let project = shell.engine().project()?;
    let uuid = shell.board_view().active_layer(project)?;
    let layer = project.pcb()?.layers().layer(uuid)?;
    Some((layer.kind, uuid))
}

/// The active Layer, with the Layer kind whose Object Defaults it takes, when free text
/// and graphics may go on it: copper, silkscreen, Courtyard, Assembly, Mechanical.
fn graphics_layer(shell: &Shell) -> Option<(DrawingKind, Uuid)> {
    let (kind, uuid) = active_layer(shell)?;
    Some((DrawingKind::of_layer(kind)?, uuid))
}

/// The active copper Layer, and the Net of the copper under `first` on it, which a new
/// Zone takes.
fn zone_layer_and_net(
    shell: &Shell,
    project: &Project,
    first: Point,
) -> Option<(Uuid, Option<Uuid>)> {
    let (kind, layer) = active_layer(shell)?;
    if kind != LayerKind::Copper {
        return None;
    }
    let net = Copper::of(project)?.net_at(layer, first);
    Some((layer, net))
}

/// The Footprint under `at`: the smallest whose placed box holds it.
fn footprint_at(shell: &Shell, at: Option<Point>) -> Option<Uuid> {
    let at = at?;
    let pcb = shell.engine().project()?.pcb()?;
    pcb.footprints()
        .map(|f| (f.uuid, reda_engine::pcb::placed::footprint_bounds(pcb, f)))
        .filter(|(_, b)| b.min.x <= at.x && at.x <= b.max.x && b.min.y <= at.y && at.y <= b.max.y)
        .min_by_key(|(_, b)| i128::from(b.width().0) * i128::from(b.height().0))
        .map(|(uuid, _)| uuid)
}
