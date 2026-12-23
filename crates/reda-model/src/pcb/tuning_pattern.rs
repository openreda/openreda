//! Tuning Patterns: stored board objects that own the Track segments they generated to
//! lengthen a member toward an aim.
//!
//! A pattern holds its shape and that shape's settings, its aim (how it was set, never a
//! worked-out number for a `rules` or `member` aim), the member it is narrowed to, its
//! outline, the centreline it replaced and the ordered UUIDs of its segments. The
//! segments are ordinary rows in `tracks`: a Track carries no mark that a pattern owns it.
//! Loading never makes copper again.

use std::collections::{BTreeMap, BTreeSet};

use reda_geom::{LengthOrTime, Millideg, Nm, Vertex};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Member, MemberKind, Track, TrackGeometry};
use crate::Uuid;

/// A Tuning Pattern's shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TuningShape {
    /// Switchbacks either side of one straight stretch.
    #[default]
    Accordion,
    /// Long folded runs beside the route, following it round corners; its extent is its
    /// outline.
    Trombone,
    /// Small teeth along the route, following it round corners.
    Sawtooth,
}

impl TuningShape {
    /// Every shape, in the order the Tuning Tool's `/` cycles them.
    pub const ALL: [TuningShape; 3] = [
        TuningShape::Accordion,
        TuningShape::Trombone,
        TuningShape::Sawtooth,
    ];

    /// The shape after this one, as `/` cycles them: accordion, trombone, sawtooth, and
    /// round again.
    pub fn next(self) -> TuningShape {
        match self {
            TuningShape::Accordion => TuningShape::Trombone,
            TuningShape::Trombone => TuningShape::Sawtooth,
            TuningShape::Sawtooth => TuningShape::Accordion,
        }
    }

    /// Whether the pattern follows the route round corners. An accordion sits on one
    /// straight segment.
    pub fn follows_corners(self) -> bool {
        !matches!(self, TuningShape::Accordion)
    }

    /// The name as written in files and params.
    pub fn name(self) -> &'static str {
        match self {
            TuningShape::Accordion => "accordion",
            TuningShape::Trombone => "trombone",
            TuningShape::Sawtooth => "sawtooth",
        }
    }
}

/// How a pattern's corners are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CornerStyle {
    /// Each corner cut by a 45° straight, `miter` percent of half the fold's pitch.
    #[default]
    Mitered,
    /// Each corner a quarter arc of that radius.
    MiteredArcs,
    /// Each fold's turn a half circle across the fold's pitch.
    Rounded,
}

/// How far a fold (an accordion's `amplitude`) or a tooth (a sawtooth's `height`) reaches
/// from the original path, centreline to centreline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Amplitude {
    /// The most a fold or tooth reaches, nm.
    pub max: Nm,
    /// The least: a fold or tooth that can't reach this far, to clear an obstacle, is left
    /// out and its stretch stays straight, nm.
    pub min: Nm,
}

impl Amplitude {
    fn problem(&self, name: &str) -> Option<String> {
        if self.min <= Nm::ZERO {
            return Some(format!("{name}.min must be positive"));
        }
        if self.max < self.min {
            return Some(format!("{name}.max is below {name}.min"));
        }
        None
    }
}

/// An accordion's settings, every one written out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AccordionSettings {
    pub corner_style: CornerStyle,
    pub amplitude: Amplitude,
    /// The copper gap between adjacent switchbacks, nm; never under the clearance the
    /// Net's own rule sets. With `rounded` corners each turn is a half circle across the
    /// legs it joins, so the gap stays this.
    pub space: Nm,
    /// The corner cut, as a percentage of half the fold's pitch: 0 is square, 100 meets in
    /// the middle. It also shapes the corners where the pattern joins the route.
    pub miter: u32,
    /// Folds on one side of the path only: the left, looking from `from` to `to`.
    pub single_side: bool,
}

impl AccordionSettings {
    /// The shipped settings: what a setting left out of `pcb.tuning.add` takes.
    pub const SHIPPED: AccordionSettings = AccordionSettings {
        corner_style: CornerStyle::Mitered,
        amplitude: Amplitude {
            max: Nm(2_000_000),
            min: Nm(500_000),
        },
        space: Nm(600_000),
        miter: 50,
        single_side: false,
    };

    /// What is wrong with the settings, if anything.
    pub fn problem(&self) -> Option<String> {
        self.amplitude
            .problem("amplitude")
            .or_else(|| folds_problem(self.space, self.miter))
    }
}

/// What is wrong with a switchback shape's `space` and `miter`, if anything.
fn folds_problem(space: Nm, miter: u32) -> Option<String> {
    if space <= Nm::ZERO {
        return Some("space must be positive".into());
    }
    if miter > 100 {
        return Some("miter is a percentage from 0 to 100".into());
    }
    None
}

/// A trombone's settings, every one written out. It has no amplitude: its extent is its
/// outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TromboneSettings {
    pub corner_style: CornerStyle,
    /// The copper gap between adjacent runs, nm; never under the clearance the Net's own
    /// rule sets. With `rounded` corners each turn is a half circle across the runs it
    /// joins, so the gap stays this.
    pub space: Nm,
    /// The corner cut, as a percentage of half the runs' pitch: 0 is square, 100 meets in
    /// the middle. It also shapes the corners where the pattern joins the route.
    pub miter: u32,
    /// Runs on one side of the path only: the left, looking from `from` to `to`.
    pub single_side: bool,
}

impl TromboneSettings {
    /// The shipped settings: what a setting left out of `pcb.tuning.add` takes.
    pub const SHIPPED: TromboneSettings = TromboneSettings {
        corner_style: CornerStyle::Mitered,
        space: Nm(800_000),
        miter: 50,
        single_side: false,
    };

    /// What is wrong with the settings, if anything.
    pub fn problem(&self) -> Option<String> {
        folds_problem(self.space, self.miter)
    }
}

/// A sawtooth's settings, every one written out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SawtoothSettings {
    /// The length of a tooth's top, centreline, nm.
    pub tooth_width: Nm,
    /// How high a tooth reaches from the path, centreline to centreline: `max` is the
    /// tooth's height, and a tooth lowers to clear an obstacle down to `min`.
    pub height: Amplitude,
    /// The slope of a tooth's leading and trailing edges from the path: 90° is square.
    pub angle: Millideg,
    /// The least straight run of the path before the first tooth and between teeth, nm.
    pub min_joint: Nm,
    /// Teeth on one side of the path only: the left, looking from `from` to `to`.
    pub single_side: bool,
    /// Only teeth of exactly `height.max`: none is lowered for an obstacle or to land on
    /// the aim.
    pub fixed_size: bool,
}

impl SawtoothSettings {
    /// The shipped settings: what a setting left out of `pcb.tuning.add` takes.
    pub const SHIPPED: SawtoothSettings = SawtoothSettings {
        tooth_width: Nm(500_000),
        height: Amplitude {
            max: Nm(400_000),
            min: Nm(200_000),
        },
        angle: Millideg(60_000),
        min_joint: Nm(300_000),
        single_side: false,
        fixed_size: false,
    };

    /// What is wrong with the settings, if anything.
    pub fn problem(&self) -> Option<String> {
        if self.tooth_width <= Nm::ZERO {
            return Some("tooth_width must be positive".into());
        }
        if let Some(why) = self.height.problem("height") {
            return Some(why);
        }
        if self.angle <= Millideg::ZERO || self.angle > Millideg::from_deg(90) {
            return Some("angle is from above 0° to 90°".into());
        }
        if self.min_joint < Nm::ZERO {
            return Some("min_joint can't be negative".into());
        }
        None
    }
}

/// A shape's settings. The shape is stored beside them as `shape`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum TuningSettings {
    Accordion(AccordionSettings),
    Trombone(TromboneSettings),
    Sawtooth(SawtoothSettings),
}

impl TuningSettings {
    /// The shipped settings of `shape`.
    pub fn shipped(shape: TuningShape) -> TuningSettings {
        match shape {
            TuningShape::Accordion => TuningSettings::Accordion(AccordionSettings::SHIPPED),
            TuningShape::Trombone => TuningSettings::Trombone(TromboneSettings::SHIPPED),
            TuningShape::Sawtooth => TuningSettings::Sawtooth(SawtoothSettings::SHIPPED),
        }
    }

    /// The shape these settings are for.
    pub fn shape(&self) -> TuningShape {
        match self {
            TuningSettings::Accordion(_) => TuningShape::Accordion,
            TuningSettings::Trombone(_) => TuningShape::Trombone,
            TuningSettings::Sawtooth(_) => TuningShape::Sawtooth,
        }
    }

    /// What is wrong with the settings, if anything.
    pub fn problem(&self) -> Option<String> {
        match self {
            TuningSettings::Accordion(s) => s.problem(),
            TuningSettings::Trombone(s) => s.problem(),
            TuningSettings::Sawtooth(s) => s.problem(),
        }
    }

    /// The setting the Tuning Tool's `,` and `.` lower and raise: an accordion's
    /// `amplitude.max` or a sawtooth's `height.max`. None on a trombone, which has no
    /// amplitude.
    pub fn reach(&self) -> Option<Amplitude> {
        match self {
            TuningSettings::Accordion(s) => Some(s.amplitude),
            TuningSettings::Trombone(_) => None,
            TuningSettings::Sawtooth(s) => Some(s.height),
        }
    }

    /// `,` (a negative `by`) and `.` (positive): moves the [`reach`](Self::reach)'s `max` by
    /// `by`, never below its `min`. Returns whether anything changed: nothing does on a
    /// trombone.
    pub fn step_reach(&mut self, by: Nm) -> bool {
        let reach = match self {
            TuningSettings::Accordion(s) => &mut s.amplitude,
            TuningSettings::Trombone(_) => return false,
            TuningSettings::Sawtooth(s) => &mut s.height,
        };
        let max = (reach.max + by).max(reach.min);
        let changed = max != reach.max;
        reach.max = max;
        changed
    }
}

/// What a pattern aims at. A `rules` or `member` aim is worked out when the pattern is
/// placed or refilled and is never stored as a number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum TuningAim {
    /// The middle of the window the rules and Matched Groups set; with only one end set,
    /// that end.
    #[default]
    Rules,
    /// A typed length or time: its unit is the unit tuned in.
    Value { value: LengthOrTime },
    /// The current figure of another Net, Differential Pair or Signal Path.
    Member { kind: MemberKind, id: Uuid },
}

/// A Tuning Pattern. Field order is the on-disk key order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TuningPattern {
    pub uuid: Uuid,
    /// The Net its segments are on.
    pub net: Uuid,
    /// The copper Layer its segments are on.
    pub layer: Uuid,
    pub shape: TuningShape,
    /// The settings of `shape`, every one written out.
    pub settings: TuningSettings,
    pub aim: TuningAim,
    /// The one member it tunes for, when narrowed; left out otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<Member>,
    /// Tunes its Track alone against its pair partner, to fix skew: the aim is the
    /// partner's figure and the window `skew.max` either side of it. Left out when false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub one_track: bool,
    /// The region the pattern may fill, as a closed polygon.
    pub outline: Vec<Vertex>,
    /// The centreline the pattern replaced, in order, so deleting it puts that Track back.
    pub path: Vec<TrackGeometry>,
    /// The ordered UUIDs of the pattern's rows in `tracks`, along `path`.
    pub segments: Vec<Uuid>,
    /// On a Differential Pair, the stretch of the pair's other Net that folds with this
    /// one as one body; left out on one Track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<PatternPartner>,
    /// Locked against being resized, slid, changed, removed or refilled; left out when
    /// false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// The other Net's stretch of a pair pattern: its Net, the centreline it replaced and its
/// segments, as the pattern's own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PatternPartner {
    /// The pair's other Net, which its segments are on.
    pub net: Uuid,
    /// The centreline it replaced, in order.
    pub path: Vec<TrackGeometry>,
    /// The ordered UUIDs of its rows in `tracks`, along `path`.
    pub segments: Vec<Uuid>,
}

impl TuningPattern {
    /// Every segment it owns: its own, then its partner's.
    pub fn all_segments(&self) -> impl Iterator<Item = &Uuid> {
        self.segments
            .iter()
            .chain(self.partner.iter().flat_map(|p| p.segments.iter()))
    }

    /// The Nets it sits on: its own, then its partner's.
    pub fn nets(&self) -> Vec<Uuid> {
        std::iter::once(self.net)
            .chain(self.partner.as_ref().map(|p| p.net))
            .collect()
    }
}

/// What is wrong with the board's Tuning Patterns, if anything, naming the pattern: a
/// segment that is not in `tracks`, is on another Net or Layer, or is listed twice (by one
/// pattern or two); settings of another shape or out of range; no segments or no path.
pub(crate) fn problem<'a>(
    patterns: impl IntoIterator<Item = &'a TuningPattern>,
    tracks: &BTreeMap<Uuid, Track>,
) -> Option<String> {
    let mut listed = BTreeSet::new();
    for p in patterns {
        let name = format!("Tuning Pattern {}", p.uuid);
        if p.settings.shape() != p.shape {
            return Some(format!("{name} has settings of another shape"));
        }
        if let Some(why) = p.settings.problem() {
            return Some(format!("{name}: {why}"));
        }
        if p.segments.is_empty() {
            return Some(format!("{name} lists no segments"));
        }
        if p.path.is_empty() {
            return Some(format!("{name} has no path"));
        }
        let own = p.segments.iter().map(|s| (s, p.net));
        let partner = p
            .partner
            .iter()
            .flat_map(|q| q.segments.iter().map(move |s| (s, q.net)));
        if let Some(q) = &p.partner {
            if q.segments.is_empty() {
                return Some(format!("{name} lists no segments for its partner"));
            }
            if q.path.is_empty() {
                return Some(format!("{name} has no path for its partner"));
            }
            if q.net == p.net {
                return Some(format!("{name} has its own Net as its partner"));
            }
        }
        for (segment, net) in own.chain(partner) {
            let Some(track) = tracks.get(segment) else {
                return Some(format!(
                    "{name} lists Track {segment}, which is not in `tracks`"
                ));
            };
            if track.net != Some(net) {
                return Some(format!(
                    "{name} lists Track {segment}, which is on another Net"
                ));
            }
            if track.layer != p.layer {
                return Some(format!(
                    "{name} lists Track {segment}, which is on another Layer"
                ));
            }
            if !listed.insert(*segment) {
                return Some(format!("{name} lists Track {segment} a second time"));
            }
        }
    }
    None
}
