//! Local Grids: named areas of the board with their own grid, which replaces the everyday
//! grid inside them.
//!
//! A Local Grid is an editor aid: no output, export, 3D view or check reads it. A PCB
//! Document stores them in `grids.local`, in priority order: where two overlap, the one
//! higher in the list wins, and the everyday grid is always last.

use reda_geom::{Millideg, Nm, Point};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};

use crate::{TypedLength, Uuid};

/// Which objects a Local Grid snaps while they are placed or moved. One that does not
/// apply to the object in flight is skipped as if it weren't there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AppliesTo {
    /// Everything.
    #[default]
    All,
    /// Components only.
    Components,
    /// Everything but Components.
    NotComponents,
}

impl AppliesTo {
    /// Whether it applies to a Component (`component`) or to anything else.
    pub fn applies(self, component: bool) -> bool {
        match self {
            AppliesTo::All => true,
            AppliesTo::Components => component,
            AppliesTo::NotComponents => !component,
        }
    }
}

/// A Local Grid. Field order is the on-disk key order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LocalGrid {
    pub uuid: Uuid,
    /// Unique on the board; the status bar shows it while the cursor is inside.
    pub name: String,
    pub applies_to: AppliesTo,
    /// Rotate Components to grid: a Component placed or moved onto it is turned to it, to
    /// a Cartesian grid's rotation or by its angle round a polar grid's centre. Off by
    /// default, and written only when on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rotate_components: bool,
    /// Drawn on the canvas. A hidden Local Grid still snaps while it is enabled.
    pub shown: bool,
    /// The cursor snaps to it.
    pub enabled: bool,
    /// Locked against moves, reshapes and deletes, as any placed object.
    pub locked: bool,
    pub shape: LocalGridShape,
    /// Its place in the priority order, lowest first. The file keeps the order as the
    /// list's, so this is not written: a load numbers the rows from 0, and an edit only
    /// compares ranks.
    #[serde(skip)]
    #[schemars(skip)]
    pub rank: u32,
}

/// The area a Local Grid covers and the grid points inside it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LocalGridShape {
    /// A rectangle with a rectangular grid, both turned by the same rotation.
    Cartesian(CartesianGrid),
    /// An annulus sector with its grid points where the rings cross the spokes.
    Polar(PolarGrid),
}

/// A Cartesian Local Grid: a `width` × `height` rectangle from `origin` along its own X
/// and Y axes, turned `rotation` counter-clockwise, with grid points every `step_x` along
/// X and `step_y` along Y from `origin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CartesianGrid {
    /// A grid point and the rectangle's first corner, in nm from design zero.
    pub origin: Point,
    /// The grid's X axis, counter-clockwise from +x, in `[0°, 360°)`.
    pub rotation: Millideg,
    #[schemars(schema_with = "step_schema")]
    pub step_x: TypedLength,
    #[schemars(schema_with = "step_schema")]
    pub step_y: TypedLength,
    /// Along the grid's X axis, in nm.
    pub width: Nm,
    /// Along the grid's Y axis, in nm.
    pub height: Nm,
}

/// A polar Local Grid: the part of the ring from `min_radius` to `max_radius` around
/// `centre` that runs counter-clockwise from `start_angle` to `end_angle`, with rings
/// every `radial_step` out from `min_radius` and spokes every `angle_step` on from
/// `start_angle`. Its grid points are where the rings cross the spokes (the centre itself
/// when `min_radius` is zero).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolarGrid {
    /// In nm from design zero.
    pub centre: Point,
    /// Between spokes, in `(0°, 360°]`.
    pub angle_step: Millideg,
    /// Between rings.
    #[schemars(schema_with = "step_schema")]
    pub radial_step: TypedLength,
    /// The first spoke, counter-clockwise from +x, in `[0°, 360°)`.
    pub start_angle: Millideg,
    /// Where the area ends, counter-clockwise on from `start_angle`, in `[0°, 360°)`. The
    /// same as `start_angle` is the whole circle.
    pub end_angle: Millideg,
    /// The first ring, in nm; zero or more.
    pub min_radius: Nm,
    /// The area's outer edge, in nm; more than `min_radius`. The last ring is the last
    /// whole `radial_step` out from `min_radius` inside it.
    pub max_radius: Nm,
}

impl LocalGrid {
    /// A shown, enabled, unlocked Local Grid that applies to everything, ranked first.
    pub fn new(uuid: Uuid, name: impl Into<String>, shape: LocalGridShape) -> LocalGrid {
        LocalGrid {
            uuid,
            name: name.into(),
            applies_to: AppliesTo::All,
            rotate_components: false,
            shown: true,
            enabled: true,
            locked: false,
            shape,
            rank: 0,
        }
    }

    /// Whether the point `at` (nm) lies inside it, edges included.
    pub fn contains(&self, at: (f64, f64)) -> bool {
        match &self.shape {
            LocalGridShape::Cartesian(c) => c.contains(at),
            LocalGridShape::Polar(p) => p.contains(at),
        }
    }

    /// The grid point nearest `at` (nm).
    pub fn nearest(&self, at: (f64, f64)) -> Point {
        match &self.shape {
            LocalGridShape::Cartesian(c) => c.nearest(at),
            LocalGridShape::Polar(p) => p.nearest(at),
        }
    }

    /// Where it is placed: a Cartesian grid's origin, a polar grid's centre.
    pub fn at(&self) -> Point {
        self.shape.at()
    }

    /// The boundary, as closed loops of points in order: one for a rectangle or a sector,
    /// two for a whole ring with a hole (outer, then inner), arcs as chords of at most 1°.
    pub fn outlines(&self) -> Vec<Vec<Point>> {
        match &self.shape {
            LocalGridShape::Cartesian(c) => vec![c.corners().to_vec()],
            LocalGridShape::Polar(p) => p.outlines(),
        }
    }

    /// The rotation Rotate Components to grid gives a Component at `at`: a Cartesian
    /// grid's rotation, or on a polar grid the angle of `at` around the centre, so a ring
    /// of parts all face outward the same way. `None` when the switch is off.
    pub fn component_rotation(&self, at: Point) -> Option<Millideg> {
        if !self.rotate_components {
            return None;
        }
        Some(match &self.shape {
            LocalGridShape::Cartesian(c) => c.rotation.normalized(),
            LocalGridShape::Polar(p) => p.angle_at(at),
        })
    }

    /// Why the row is not a valid Local Grid, if it is not: a name that is not blank,
    /// steps positive and written with their unit, a positive size and a rotation in
    /// `[0°, 360°)`.
    pub fn problem(&self) -> Option<String> {
        if self.name.trim().is_empty() {
            return Some(format!("Local Grid {} has a blank name", self.uuid));
        }
        let problem = match &self.shape {
            LocalGridShape::Cartesian(c) => c.problem(),
            LocalGridShape::Polar(p) => p.problem(),
        };
        problem.map(|p| format!("Local Grid {} ({}) {p}", self.uuid, self.name))
    }
}

impl LocalGridShape {
    /// Where it is placed: a Cartesian grid's origin, a polar grid's centre.
    pub fn at(&self) -> Point {
        match self {
            LocalGridShape::Cartesian(c) => c.origin,
            LocalGridShape::Polar(p) => p.centre,
        }
    }

    /// Moves it by `by`.
    pub fn translate(&mut self, by: Point) {
        match self {
            LocalGridShape::Cartesian(c) => c.origin = c.origin + by,
            LocalGridShape::Polar(p) => p.centre = p.centre + by,
        }
    }
}

/// Why a step is not valid: written without a unit, or not positive.
fn step_problem(field: &str, step: TypedLength) -> Option<String> {
    if step.unit().is_none() {
        return Some(format!(
            "has a `{field}` with no unit; write it as \"0.5mm\" or \"25mil\""
        ));
    }
    if step.nm().0 <= 0 {
        return Some(format!("has a `{field}` of {step}; it must be positive"));
    }
    None
}

/// Why an angle field is not valid: outside `[0°, 360°)`.
fn angle_problem(field: &str, angle: Millideg) -> Option<String> {
    (!(0..360_000).contains(&angle.0)).then(|| {
        format!(
            "has a {field} of {} millidegrees; it must be in [0, 360000)",
            angle.0
        )
    })
}

impl CartesianGrid {
    /// The unit vectors of the grid's X and Y axes, exact on quarter turns.
    pub fn axes(&self) -> ((f64, f64), (f64, f64)) {
        let (s, c) = match self.rotation.normalized().0 {
            0 => (0.0, 1.0),
            90_000 => (1.0, 0.0),
            180_000 => (0.0, -1.0),
            270_000 => (-1.0, 0.0),
            a => (a as f64 / 1000.0).to_radians().sin_cos(),
        };
        ((c, s), (-s, c))
    }

    /// `at` in the grid's own frame: along its X and Y axes from `origin`, in nm.
    pub fn local(&self, at: (f64, f64)) -> (f64, f64) {
        let (u, v) = self.axes();
        let d = (at.0 - self.origin.x.0 as f64, at.1 - self.origin.y.0 as f64);
        (d.0 * u.0 + d.1 * u.1, d.0 * v.0 + d.1 * v.1)
    }

    /// The board point at `local` (nm along the grid's X and Y axes from `origin`).
    pub fn point(&self, local: (f64, f64)) -> Point {
        let (u, v) = self.axes();
        let x = self.origin.x.0 as f64 + local.0 * u.0 + local.1 * v.0;
        let y = self.origin.y.0 as f64 + local.0 * u.1 + local.1 * v.1;
        Point::new(Nm(x.round() as i64), Nm(y.round() as i64))
    }

    /// Whether `at` lies inside the rectangle, edges included.
    pub fn contains(&self, at: (f64, f64)) -> bool {
        let (s, t) = self.local(at);
        // Half a nanometre of slack, so a corner rounded to the nm is inside.
        let e = 0.5;
        (-e..=self.width.0 as f64 + e).contains(&s) && (-e..=self.height.0 as f64 + e).contains(&t)
    }

    /// The grid point nearest `at`: one of its own, inside the rectangle, even where a
    /// step doesn't divide the width or height.
    pub fn nearest(&self, at: (f64, f64)) -> Point {
        let (s, t) = self.local(at);
        let (sx, sy) = (self.step_x.nm().0.max(1), self.step_y.nm().0.max(1));
        let last = (
            (self.width.0.max(0) / sx) as f64,
            (self.height.0.max(0) / sy) as f64,
        );
        let (sx, sy) = (sx as f64, sy as f64);
        let i = (s / sx).round().clamp(0.0, last.0);
        let j = (t / sy).round().clamp(0.0, last.1);
        self.point((i * sx, j * sy))
    }

    /// The four corners, counter-clockwise from `origin` in the grid's own frame.
    pub fn corners(&self) -> [Point; 4] {
        let (w, h) = (self.width.0 as f64, self.height.0 as f64);
        [
            self.origin,
            self.point((w, 0.0)),
            self.point((w, h)),
            self.point((0.0, h)),
        ]
    }

    fn problem(&self) -> Option<String> {
        for (field, step) in [("step_x", self.step_x), ("step_y", self.step_y)] {
            if let Some(problem) = step_problem(field, step) {
                return Some(problem);
            }
        }
        for (field, size) in [("width", self.width), ("height", self.height)] {
            if size.0 <= 0 {
                return Some(format!(
                    "has a `{field}` of {} nm; it must be positive",
                    size.0
                ));
            }
        }
        angle_problem("rotation", self.rotation)
    }
}

/// Half a nanometre of slack, so a boundary point rounded to the nm is inside.
const SLACK: f64 = 0.5;

impl PolarGrid {
    /// How far the area runs on from `start_angle`, in millidegrees: `(0, 360000]`.
    pub fn sweep(&self) -> i64 {
        match (self.end_angle.0 - self.start_angle.0).rem_euclid(360_000) {
            0 => 360_000,
            s => s,
        }
    }

    /// Whether it is the whole circle.
    pub fn full(&self) -> bool {
        self.sweep() == 360_000
    }

    fn radial(&self) -> f64 {
        self.radial_step.nm().0.max(1) as f64
    }

    fn angular(&self) -> f64 {
        self.angle_step.0.max(1) as f64
    }

    /// The index of the last ring: the rings are `0..=rings()`.
    pub fn rings(&self) -> i64 {
        ((self.max_radius.0 - self.min_radius.0).max(0) as f64 / self.radial()).floor() as i64
    }

    /// How many spokes there are: every `angle_step` on from `start_angle` to the end of
    /// a sector (both edges are spokes when the step divides the sweep), or once round a
    /// whole circle.
    pub fn spokes(&self) -> i64 {
        let step = self.angle_step.0.max(1);
        match self.full() {
            true => (360_000 + step - 1) / step,
            false => self.sweep() / step + 1,
        }
    }

    /// The radius of ring `k`, in nm.
    pub fn ring(&self, k: i64) -> f64 {
        self.min_radius.0 as f64 + k as f64 * self.radial()
    }

    /// Spoke `j`'s angle on from `start_angle`, in millidegrees.
    pub fn spoke(&self, j: i64) -> f64 {
        j as f64 * self.angular()
    }

    /// `at` as its radius (nm) and its angle on from `start_angle` (millidegrees, in
    /// `[0, 360000)`).
    pub fn polar(&self, at: (f64, f64)) -> (f64, f64) {
        let d = (at.0 - self.centre.x.0 as f64, at.1 - self.centre.y.0 as f64);
        let a = d.1.atan2(d.0).to_degrees() * 1000.0 - self.start_angle.0 as f64;
        (d.0.hypot(d.1), a.rem_euclid(360_000.0))
    }

    /// The board point at radius `r` (nm) and `angle` on from `start_angle`
    /// (millidegrees), rounded to the nm. Quarter turns are exact.
    pub fn point(&self, r: f64, angle: f64) -> Point {
        let a = (self.start_angle.0 as f64 + angle).rem_euclid(360_000.0);
        let (s, c) = if a == 0.0 {
            (0.0, 1.0)
        } else if a == 90_000.0 {
            (1.0, 0.0)
        } else if a == 180_000.0 {
            (0.0, -1.0)
        } else if a == 270_000.0 {
            (-1.0, 0.0)
        } else {
            (a / 1000.0).to_radians().sin_cos()
        };
        Point::new(
            Nm(self.centre.x.0 + (r * c).round() as i64),
            Nm(self.centre.y.0 + (r * s).round() as i64),
        )
    }

    /// Whether `at` lies inside the area, edges included.
    pub fn contains(&self, at: (f64, f64)) -> bool {
        let (r, a) = self.polar(at);
        let (lo, hi) = (self.min_radius.0 as f64, self.max_radius.0 as f64);
        if r < lo - SLACK || r > hi + SLACK {
            return false;
        }
        if self.full() || r <= SLACK {
            return true;
        }
        // The slack as an angle at this radius, in millidegrees.
        let e = (SLACK / r).to_degrees() * 1000.0;
        a <= self.sweep() as f64 + e || a >= 360_000.0 - e
    }

    /// The spoke nearest `angle` (millidegrees on from `start_angle`, in `[0, 360000)`).
    /// Round a whole circle the first spoke is also the one after the last.
    pub fn nearest_spoke(&self, angle: f64) -> i64 {
        let last = self.spokes() - 1;
        let off = |j: i64| {
            let d = (angle - self.spoke(j)).rem_euclid(360_000.0);
            d.min(360_000.0 - d)
        };
        let j = (angle / self.angular()).floor() as i64;
        ([j, j + 1, 0, last].into_iter())
            .map(|j| j.clamp(0, last))
            .min_by(|a, b| off(*a).total_cmp(&off(*b)).then(a.cmp(b)))
            .expect("four candidates")
    }

    /// The grid point nearest `at`: on the spoke nearest it by angle (every ring point
    /// of the nearest spoke is nearer than any of another), the ring nearest the foot of
    /// `at` on that spoke.
    pub fn nearest(&self, at: (f64, f64)) -> Point {
        let (r, a) = self.polar(at);
        let j = self.nearest_spoke(a);
        let off = (a - self.spoke(j)) / 1000.0;
        let foot = r * off.to_radians().cos();
        let k = ((foot - self.min_radius.0 as f64) / self.radial()).round() as i64;
        let k = k.clamp(0, self.rings());
        self.point(self.ring(k), self.spoke(j))
    }

    /// The angle of `at` around the centre, in `[0°, 360°)`: exactly a spoke's when `at`
    /// is within a nanometre of it, else rounded to the millidegree.
    pub fn angle_at(&self, at: Point) -> Millideg {
        let (r, a) = self.polar((at.x.0 as f64, at.y.0 as f64));
        let spoke = self.spoke(self.nearest_spoke(a));
        let off = (a - spoke).rem_euclid(360_000.0);
        let off = off.min(360_000.0 - off);
        let a = match r * (off / 1000.0).to_radians() <= 1.0 {
            true => spoke,
            false => a,
        };
        Millideg(self.start_angle.0 + a.round() as i64).normalized()
    }

    /// Points along the arc of radius `r` from `start_angle` through the sweep, at most
    /// 1° apart, both ends included.
    fn arc(&self, r: f64) -> Vec<Point> {
        let sweep = self.sweep() as f64;
        let n = (sweep / 1000.0).ceil().max(1.0) as i64;
        (0..=n)
            .map(|i| self.point(r, sweep * i as f64 / n as f64))
            .collect()
    }

    /// The boundary loops: a sector's outer arc and its inner arc back (or the centre); a
    /// whole circle's outer ring and, when it has a hole, the inner ring.
    pub fn outlines(&self) -> Vec<Vec<Point>> {
        let (lo, hi) = (self.min_radius.0 as f64, self.max_radius.0 as f64);
        let mut outer = self.arc(hi);
        if self.full() {
            outer.pop();
            let mut loops = vec![outer];
            if lo > 0.0 {
                let mut inner = self.arc(lo);
                inner.pop();
                loops.push(inner);
            }
            return loops;
        }
        match lo > 0.0 {
            true => outer.extend(self.arc(lo).into_iter().rev()),
            false => outer.push(self.centre),
        }
        vec![outer]
    }

    fn problem(&self) -> Option<String> {
        if let Some(problem) = step_problem("radial_step", self.radial_step) {
            return Some(problem);
        }
        if !(1..=360_000).contains(&self.angle_step.0) {
            return Some(format!(
                "has an angle_step of {} millidegrees; it must be in (0, 360000]",
                self.angle_step.0
            ));
        }
        if let Some(problem) = (angle_problem("start_angle", self.start_angle))
            .or_else(|| angle_problem("end_angle", self.end_angle))
        {
            return Some(problem);
        }
        if self.min_radius.0 < 0 {
            return Some(format!(
                "has a `min_radius` of {} nm; it can't be negative",
                self.min_radius.0
            ));
        }
        if self.max_radius <= self.min_radius {
            return Some(format!(
                "has a `max_radius` of {} nm; it must be more than `min_radius` ({} nm)",
                self.max_radius.0, self.min_radius.0
            ));
        }
        None
    }
}

/// A Local Grid's step in the file: always text with its unit.
fn step_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({
        "description": "A length with the unit it was typed in, such as \"0.5mm\" or \"25mil\" (nm, um, mm, mil or in).",
        "type": "string",
        "format": "length"
    })
}
