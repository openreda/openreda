//! The core's own types: Layers, ids, lines of Line and Arc segments, Vias and the head.
//!
//! The head is one or more lines, so a differential pair or a Bundle runs on the same
//! engine as one Track; a line is a chain of Line and Arc segments; and a Via is an item of
//! its own, joined to line ends on several Layers.

use reda_geom::grown::arc_points;
use reda_geom::{Millideg, Nm, Point};

/// A copper Layer, by its place in the board's stack (top is 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Layer(pub u16);

/// The copper Layers a Via joins, both ends included.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayerSpan {
    pub from: Layer,
    pub to: Layer,
}

impl LayerSpan {
    /// Whether the span reaches `layer`, in either order of its ends.
    pub fn contains(self, layer: Layer) -> bool {
        self.from.min(self.to) <= layer && layer <= self.from.max(self.to)
    }
}

/// An item on the board, as the [`Board`](crate::Board) implementation names it. The core
/// never looks inside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ItemId(pub u64);

/// A Net, as the [`Board`](crate::Board) implementation names it. The core never looks
/// inside: which items are obstacles to which is the board's answer, not the core's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetId(pub u64);

/// A joint a shove may move (a Via, a T-junction), as the [`Board`](crate::Board)
/// implementation names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JointId(pub u64);

/// One segment of a [`Path`], from the end of the one before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece {
    /// A straight segment to `to`.
    Line { to: Point },
    /// An arc to `to` sweeping `sweep`, counter-clockwise when positive.
    Arc { to: Point, sweep: Millideg },
}

impl Piece {
    pub fn to(self) -> Point {
        match self {
            Piece::Line { to } | Piece::Arc { to, .. } => to,
        }
    }
}

/// A chain of Line and Arc segments from `start`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path {
    pub start: Point,
    pub pieces: Vec<Piece>,
}

impl Path {
    /// A path of straight segments through `points` (at least one).
    pub fn through(points: &[Point]) -> Path {
        Path {
            start: points[0],
            pieces: points[1..].iter().map(|&to| Piece::Line { to }).collect(),
        }
    }

    pub fn end(&self) -> Point {
        self.pieces.last().map_or(self.start, |p| p.to())
    }

    /// The corners of the path with every arc flattened into chords, as the copper's
    /// clearance test sees it, and for each chord the index of the piece it comes from.
    pub fn flattened(&self) -> (Vec<Point>, Vec<usize>) {
        let mut points = vec![self.start];
        let mut owner = Vec::new();
        for (i, piece) in self.pieces.iter().enumerate() {
            let from = *points.last().expect("starts with one point");
            match *piece {
                Piece::Line { to } => points.push(to),
                Piece::Arc { to, sweep } => points.extend(&arc_points(from, to, sweep)[1..]),
            }
            owner.resize(points.len() - 1, i);
        }
        (points, owner)
    }

    /// Whether every piece is straight.
    pub fn is_straight(&self) -> bool {
        self.pieces.iter().all(|p| matches!(p, Piece::Line { .. }))
    }

    /// The length along the path, arcs as flattened.
    pub fn length(&self) -> f64 {
        let (points, _) = self.flattened();
        points
            .windows(2)
            .map(|w| ((w[1].x.0 - w[0].x.0) as f64).hypot((w[1].y.0 - w[0].y.0) as f64))
            .sum()
    }
}

/// One line of the head, or a line on the board: one Net, one Layer, one width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// The board item it replaces, `None` for copper the router is making.
    pub id: Option<ItemId>,
    pub net: Option<NetId>,
    pub layer: Layer,
    pub width: Nm,
    pub path: Path,
}

/// A Via: movable unless the board says it is fixed, and joined to lines on any Layer of
/// its span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Via {
    pub id: Option<ItemId>,
    pub net: Option<NetId>,
    pub at: Point,
    pub diameter: Nm,
    pub span: LayerSpan,
}

/// Which end of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Start,
    End,
}

/// A line end that sits on a Via, and moves with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Join {
    /// The line's index in [`Head::lines`].
    pub line: usize,
    pub end: End,
}

/// What a routing request moves: one or more lines, and the Vias joined to their ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub lines: Vec<Line>,
    /// Each Via with the line ends joined to it, which may be on several Layers.
    pub vias: Vec<(Via, Vec<Join>)>,
}

impl Head {
    /// A head of one line and no Via.
    pub fn single(line: Line) -> Head {
        Head {
            lines: vec![line],
            vias: Vec::new(),
        }
    }
}
