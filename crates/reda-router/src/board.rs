//! How the core sees the board: one trait, and the items it hands back.

use reda_geom::grown::Shape;
use reda_geom::{Bounds, Nm, Point};

use crate::budget::{Budget, OutOfSteps};
use crate::types::{End, ItemId, JointId, Layer, Line, NetId, Path};

/// The copper (or forbidden area) of one item on one Layer.
#[derive(Clone, Debug, PartialEq)]
pub enum ItemShape {
    /// A Track: a chain of Line and Arc segments of one width. A board Track segment is a
    /// path of one piece.
    Track { path: Path, width: Nm },
    /// A Via's land on this Layer.
    Via { at: Point, diameter: Nm },
    /// A Pad of any shape, as the copper primitives the clearance check uses.
    Pad(Shape),
    /// A Zone fill: the area inside `outline` and outside each of `holes`, every one a
    /// simple polygon of any convexity. Copper inside a hole (a cutout of the fill) is
    /// clear of the Zone.
    Zone {
        outline: Vec<Point>,
        holes: Vec<Vec<Point>>,
    },
    /// A Keepout that forbids this copper: the area inside `outline`, a simple polygon of
    /// any convexity. A line Keepout is given as a [`Track`](ItemShape::Track).
    Keepout { outline: Vec<Point> },
}

/// One item on one Layer, from the board or made by the router.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// The board item, `None` for copper the router is making.
    pub id: Option<ItemId>,
    pub net: Option<NetId>,
    pub layer: Layer,
    pub shape: ItemShape,
}

impl Item {
    /// What reading the item from the board costs, in steps: one for each segment of a
    /// Track, primitive of a Pad and corner of an area, one for a Via. The board reads a
    /// line of many segments piece by piece, so it costs as many steps.
    pub fn read_steps(&self) -> u64 {
        let n = match &self.shape {
            ItemShape::Track { path, .. } => path.pieces.len(),
            ItemShape::Via { .. } => 1,
            ItemShape::Pad(shape) => shape.prims.len(),
            ItemShape::Zone { outline, holes } => {
                outline.len() + holes.iter().map(Vec::len).sum::<usize>()
            }
            ItemShape::Keepout { outline } => outline.len(),
        };
        n.max(1) as u64
    }
}

/// The steps reading `items` from the board costs: [`Item::read_steps`] each, and one for
/// asking.
pub fn read_steps(items: &[Item]) -> u64 {
    1 + items.iter().map(Item::read_steps).sum::<u64>()
}

impl Line {
    /// The line as an item, for the board's clearance answer and the clearance test.
    pub fn item(&self) -> Item {
        Item {
            id: self.id,
            net: self.net,
            layer: self.layer,
            shape: ItemShape::Track {
                path: self.path.clone(),
                width: self.width,
            },
        }
    }
}

/// A place where line ends meet that a shove may move: a Via, or a T-junction of Tracks.
/// Moving it moves all its copper
/// rigidly and every line end on it, on whatever Layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Joint {
    /// Where it is now: a Via's centre, or the point where the Tracks meet.
    pub at: Point,
    /// The copper that moves with it, on each Layer: a Via's lands, the bores that keep a
    /// clearance of their own, the teardrops on it. None for a T-junction, which has no
    /// size.
    pub copper: Vec<Item>,
    /// Further items the board names that go where it goes and are not in `copper`, as
    /// their clearance always follows from it.
    pub with: Vec<ItemId>,
    /// Each whole line with an end on it, as the board has it, and which end.
    pub lines: Vec<(Line, End)>,
    /// The least it may move by: less would leave micro-segments in its lines.
    pub step: Nm,
}

/// The board as the router sees it: the Copper index plus the overlay, in `reda-pcb`.
///
/// The router has no index of its own and never scans the board; it asks for what is
/// near the copper it is placing.
pub trait Board {
    /// Every item on `layer` that copper inside `area` might come too close to: each item
    /// whose box, grown by the largest clearance the board's rules can ask for, meets
    /// `area`. Extra items are harmless; a missing one is a bug.
    ///
    /// The board takes what the read costs from `budget`: [`read_steps`] for the items it
    /// names, and a step for each further test it makes to name them, such as following a
    /// line of many segments from joint to joint. It fails when the budget runs out.
    fn near(
        &self,
        layer: Layer,
        area: Bounds,
        budget: &mut Budget,
    ) -> Result<Vec<Item>, OutOfSteps>;

    /// Whether the item never moves: Pads, Zones, Keepouts, locked copper.
    ///
    /// A shove pushes a Track that is not fixed as one line, keeping both its ends, so a
    /// movable Track should be named as a whole line, from joint to joint.
    fn is_fixed(&self, item: ItemId) -> bool;

    /// The corners line `line` is walked by when a shove moves it, where its copper has arcs:
    /// a line of straight segments, each arc a corner of it. By default its own path.
    fn corners_of(&self, _line: ItemId) -> Option<Vec<Point>> {
        None
    }

    /// The clearance the rules ask for between `a` and `b`, or `None` when neither is an
    /// obstacle to the other (the same Net, a Net Tie).
    fn clearance(&self, a: &Item, b: &Item) -> Option<Nm>;

    /// The joint that `item`, copper that is no line, belongs to, when a shove may move
    /// it. Working it out comes out of `budget`. By default nothing but lines moves.
    fn joint_of(&self, _item: ItemId, _: &mut Budget) -> Result<Option<JointId>, OutOfSteps> {
        Ok(None)
    }

    /// The joint that `end` of line `line` sits on, when a shove may move it.
    fn joint_at(
        &self,
        _line: ItemId,
        _end: End,
        _: &mut Budget,
    ) -> Result<Option<JointId>, OutOfSteps> {
        Ok(None)
    }

    /// The joint [`joint_of`](Board::joint_of) or [`joint_at`](Board::joint_at) named.
    fn joint(&self, _: JointId) -> Option<Joint> {
        None
    }
}
