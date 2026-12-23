//! Dragging routed copper: the pure planners
//! behind `pcb.track.drag`, `pcb.track.drag_end`, `pcb.track.break` and
//! `pcb.copper.drag`. The canvas draws its preview from the same plans, so what it shows
//! in flight is what the Command does.
//!
//! - **Slide** ([`segment`]): a straight segment moves along its normal. With
//!   [`Options::preserve_angle`] a lone neighbour keeps its line and angle and shortens or
//!   lengthens; a neighbour squeezed to nothing goes and the drag stops there, and so
//!   does the slid segment itself where its two ends meet. Where a
//!   neighbour can't follow (a Pad, Free Pad or Via, a parallel or locked neighbour) a
//!   connector is added: 45° with [`Options::miter`], else square. Without
//!   angle keeping the segment moves by the whole offset and its neighbours' ends follow.
//! - **Track end** ([`end`]): a free end, or one on a Footprint Pad, moves alone; a vertex
//!   shared by two segments moves both ([`Corner::Deform`]) or keeps the corner's shape
//!   ([`Corner::Scale`]) or becomes an arc ([`Corner::Smooth`]); an end on a Free Pad or Via drags that object.
//! - **Arc** ([`segment`] too): changes the arc's radius, its neighbours keeping their lines.
//!   A segment slid beside an arc keeps the arc's radius while there is room, and
//!   [`Options::hugging`] says how the corners a slide touches are made.
//! - **T-junction** ([`junction`]): its point drags as a joint, with every Track on it. A
//!   slid through Track takes it along and the branch keeps its line; a slid branch moves
//!   it along the through Track, with a connector from that Track's end past it.
//! - **Via and Free Pad** ([`object`]): every Track ending on it stays attached. With
//!   angle keeping the attached segments move with it and their far ends slide along
//!   their neighbours, as a slide's do; without it their ends follow.
//! - **Break** ([`split`]): adds a vertex inside a segment, and can drag it at once.
//! - **Stop** ([`last_clear`]): in the `stop` obstacle mode a drag ends at the last
//!   position where its copper breaks no clearance rule it did not already break.
//! - **Push** ([`in_mode`]): in `push` the dragged copper moves other-Net lines aside, as a
//!   route does.
//! - **Merge Collinear** ([`Options::merge_collinear`]): after any of these, a changed
//!   segment that lines up with its lone neighbour (same width, Net and Layer, nothing
//!   else at the joint) merges into one segment.

use reda_model::geom::Point;
use reda_model::{FreePad, PcbDocument, Track, TrackGeometry, Uuid, Via};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::copper::{Copper, Item};
use crate::route::Hugging;

pub(crate) mod arcs;
mod commit;
pub(crate) mod coupled;
mod junction;
mod merge;
pub mod obstacles;
pub mod several;
pub mod stop;
mod translate;

pub use commit::commit;
pub use obstacles::{Dragged, Held, Obstacles, in_mode};
pub use stop::last_clear;

/// How a drag treats what it leaves and meets. Commands take these as explicit values;
/// the Tool fills them from `pcb.drag.preserve_angle` and its in-flight keys.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    /// Moves the grabbed copper alone, leaving everything else where it is (`Mod`+drag).
    pub detach: bool,
    /// Neighbours keep their lines and angles (`pcb.drag.preserve_angle`, on).
    pub preserve_angle: bool,
    /// Connectors from fixed ends run at 45° (Include Miters, `C`, on); off, square.
    pub miter: bool,
    /// A changed segment that lines up with its neighbour merges into it (Merge
    /// Collinear, `R`, on).
    pub merge_collinear: bool,
    /// Keep Coupled (`pcb.drag.keep_coupled`, `Z`, on): a slid segment of a pair takes
    /// the partner it runs coupled with along, and a dragged Via of a pair its paired
    /// Via.
    pub keep_coupled: bool,
    /// How the corners of slid Tracks are made (`pcb.route.hugging_style`, `/`).
    pub hugging: Hugging,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            detach: false,
            preserve_angle: true,
            miter: true,
            merge_collinear: true,
            keep_coupled: true,
            hugging: Hugging::default(),
        }
    }
}

/// How dragging a vertex shared by two segments reshapes them (`Space`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    /// The vertex follows the cursor and both segments turn to meet it.
    #[default]
    Deform,
    /// The corner keeps its shape: both segments move with the vertex, and their far
    /// ends slide along their neighbours as a slide's do.
    Scale,
    /// The corner stays where it is and becomes an arc tangent to both segments, its
    /// middle following the cursor.
    Smooth,
}

impl Corner {
    /// The one `Space` goes to next: Deform, Scale, Smooth.
    pub fn next(self) -> Corner {
        match self {
            Corner::Deform => Corner::Scale,
            Corner::Scale => Corner::Smooth,
            Corner::Smooth => Corner::Deform,
        }
    }
}

/// One end of a Track segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackEnd {
    From,
    To,
}

/// What a drag does to the board.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// Tracks that change: the dragged ones and the neighbours whose ends follow them.
    pub modified: Vec<Track>,
    /// New segments: connectors back to fixed ends, and the second half of a break.
    pub created: Vec<Track>,
    /// Neighbours squeezed to nothing, and segments merged into a collinear neighbour.
    pub deleted: Vec<Uuid>,
    /// Vias moved, at their new place.
    pub vias: Vec<Via>,
    /// Free Pads moved, at their new place.
    pub free_pads: Vec<FreePad>,
    /// How far the grabbed copper really moved: less than asked where the drag stopped
    /// at a neighbour's end, and only across a slid segment.
    pub by: Point,
    /// The moved segments with nothing left, which are also in `deleted`, and the point
    /// each shrank to.
    pub collapsed: Vec<(Uuid, Point)>,
    /// Corners a slide moved or made, until [`arcs::round`] has shaped them.
    pub(crate) touched: Vec<arcs::Touched>,
}

impl Plan {
    /// The existing objects the plan changes or deletes, for lock checks.
    pub fn touched(&self) -> Vec<Uuid> {
        let mut out: Vec<Uuid> = self
            .modified
            .iter()
            .map(|t| t.uuid)
            .chain(self.deleted.iter().copied())
            .chain(self.vias.iter().map(|v| v.uuid))
            .chain(self.free_pads.iter().map(|p| p.uuid))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    pub(crate) fn modify(&mut self, track: Track) {
        match self.modified.iter_mut().find(|t| t.uuid == track.uuid) {
            Some(t) => *t = track,
            None => self.modified.push(track),
        }
    }

    /// Writes `track`, whether the plan adds it or it is on the board.
    fn put(&mut self, track: Track) {
        match self.created.iter_mut().find(|t| t.uuid == track.uuid) {
            Some(t) => *t = track,
            None => self.modify(track),
        }
    }

    /// Takes the Track `uuid` away, whether the plan adds it or it is on the board.
    fn remove(&mut self, uuid: Uuid) {
        if self.created.iter().any(|t| t.uuid == uuid) {
            self.created.retain(|t| t.uuid != uuid);
        } else {
            self.modified.retain(|t| t.uuid != uuid);
            self.deleted.push(uuid);
        }
    }
}

/// Slides the Track segment `track` by `by` (see the module docs). `new_id` names new
/// segments.
pub fn segment(
    pcb: &PcbDocument,
    copper: &Copper,
    track: Uuid,
    by: Point,
    options: Options,
    mut new_id: impl FnMut() -> Uuid,
) -> Result<Plan, String> {
    let dragged = find(pcb, track)?;
    if options.detach {
        let mut plan = Plan {
            by,
            ..Plan::default()
        };
        plan.modify(shifted(dragged, by));
        return Ok(plan);
    }
    if matches!(dragged.geometry, TrackGeometry::Arc { .. }) {
        let mut plan = arcs::resize(pcb, copper, dragged, by, &mut new_id)?;
        finish(pcb, copper, &mut plan, options, None, &mut new_id);
        return Ok(plan);
    }
    let preserve = options.preserve_angle;
    let m = if preserve {
        let (a, b) = dragged.geometry.ends();
        let n = translate::normal(a, b);
        let d = translate::dot(translate::vec(by), n);
        translate::point((n.0 * d, n.1 * d))
    } else {
        by
    };
    // Keep Coupled: the partner slides by the same offset.
    let partner = (options.keep_coupled)
        .then(|| coupled::segment(pcb, copper, dragged, false))
        .flatten();
    // A Track cut at a T-junction slides whole, with the junction on it.
    let mut tracks: Vec<Track> = Vec::new();
    for t in ([track].into_iter().chain(partner)).filter_map(|u| pcb.track(u)) {
        for uuid in junction::continuations(pcb, copper, t) {
            if !tracks.iter().any(|o| o.uuid == uuid) {
                tracks.extend(pcb.track(uuid).cloned());
            }
        }
    }
    let mut plan = translate::run(pcb, copper, &tracks, None, m, options, &mut new_id);
    finish(pcb, copper, &mut plan, options, None, &mut new_id);
    Ok(plan)
}

/// Ends a drag: merges what lines up, then shapes the corners it touched.
fn finish(
    pcb: &PcbDocument,
    copper: &Copper,
    plan: &mut Plan,
    options: Options,
    moved: Option<Item>,
    new_id: &mut dyn FnMut() -> Uuid,
) {
    merge::run(pcb, copper, plan, options, moved);
    arcs::round(pcb, copper, plan, options.hugging, moved, new_id);
}

/// Drags one end of `track` by `by` (see the module docs).
#[allow(clippy::too_many_arguments)]
pub fn end(
    pcb: &PcbDocument,
    copper: &Copper,
    track: Uuid,
    which: TrackEnd,
    by: Point,
    corner: Corner,
    options: Options,
    mut new_id: impl FnMut() -> Uuid,
) -> Result<Plan, String> {
    let dragged = find(pcb, track)?;
    let (from, to) = dragged.geometry.ends();
    let at = match which {
        TrackEnd::From => from,
        TrackEnd::To => to,
    };
    let items = copper.items_at(dragged.layer, at);
    let alone = |plan: &mut Plan| -> Result<(), String> {
        let moved = with_end(dragged, at, at + by);
        if zero(&moved) {
            return Err("the end would land on the Track's other end".into());
        }
        plan.modify(moved);
        Ok(())
    };
    let mut plan = Plan {
        by,
        ..Plan::default()
    };
    if options.detach {
        alone(&mut plan)?;
        return Ok(plan);
    }
    if let Some(object) = items
        .iter()
        .find(|i| matches!(i, Item::Via { .. } | Item::FreePad { .. }))
    {
        return self::object(pcb, copper, object.object(), by, options, new_id);
    }
    let here = junction::meeting(pcb, copper, dragged, at, &[]);
    if (here.ends.iter()).any(|t| pcb.pattern_of_track(t.uuid).is_some()) {
        return Err("a Tuning Pattern starts there, and its ends stay put".into());
    }
    match &here.ends[..] {
        // An end on a Footprint Pad comes off it alone, and a junction there stays.
        _ if here.solid => alone(&mut plan)?,
        _ if here.is_junction() => {
            if here.held {
                return Err("a Track at the T-junction is locked or an arc, so it stays".into());
            }
            let pieces = junction::pieces(dragged, &here, at, &mut new_id);
            plan = if options.preserve_angle {
                translate::run(pcb, copper, &pieces, None, by, options, &mut new_id)
            } else {
                joint(pcb, &pieces, at, by)
            };
        }
        [] => alone(&mut plan)?,
        [other, ..] => match corner {
            Corner::Deform => {
                for t in [dragged, *other] {
                    let moved = with_end(t, at, at + by);
                    if zero(&moved) {
                        plan.deleted.push(t.uuid);
                    } else {
                        plan.modify(moved);
                    }
                }
                if plan.modified.is_empty() {
                    return Err("the corner would fold both segments away".into());
                }
            }
            Corner::Smooth => {
                return arcs::smooth(pcb, copper, dragged, other, at, by, options, &mut new_id);
            }
            Corner::Scale => {
                plan = translate::run(
                    pcb,
                    copper,
                    &[dragged.clone(), (*other).clone()],
                    None,
                    by,
                    options,
                    &mut new_id,
                );
            }
        },
    }
    finish(pcb, copper, &mut plan, options, None, &mut new_id);
    Ok(plan)
}

/// The Tracks with an end part way along the straight Track `track`: each T-junction on
/// it, by its branch, which end of that is there, and where.
pub fn branches_on(
    pcb: &PcbDocument,
    copper: &Copper,
    track: Uuid,
) -> Vec<(Uuid, TrackEnd, Point)> {
    let Some(t) = pcb.track(track) else {
        return Vec::new();
    };
    (junction::branches(pcb, copper, std::slice::from_ref(t), None).into_iter())
        .map(|b| {
            let end = if b.track.geometry.ends().0 == b.at {
                TrackEnd::From
            } else {
                TrackEnd::To
            };
            (b.track.uuid, end, b.at)
        })
        .collect()
}

/// Moves the T-junction at `at` by `by`: each of `pieces` turns to meet it.
fn joint(pcb: &PcbDocument, pieces: &[Track], at: Point, by: Point) -> Plan {
    let mut plan = Plan {
        by,
        ..Plan::default()
    };
    for t in pieces {
        let moved = with_end(t, at, at + by);
        let new = pcb.track(t.uuid).is_none();
        match (zero(&moved), new) {
            (false, false) => plan.modify(moved),
            (false, true) => plan.created.push(moved),
            (true, false) => plan.deleted.push(t.uuid),
            (true, true) => {}
        }
    }
    plan
}

/// Drags the Via or Free Pad `object` by `by` with every Track ending on it (see the
/// module docs).
pub fn object(
    pcb: &PcbDocument,
    copper: &Copper,
    object: Uuid,
    by: Point,
    options: Options,
    mut new_id: impl FnMut() -> Uuid,
) -> Result<Plan, String> {
    // Keep Coupled: a pair's paired Via moves with it, both as far as either can go.
    let partner = (options.keep_coupled && !options.detach)
        .then(|| pcb.via(object).and_then(|v| coupled::via(pcb, copper, v)))
        .flatten();
    let Some(partner) = partner else {
        return one_object(pcb, copper, object, by, options, &mut new_id);
    };
    let mut first = one_object(pcb, copper, object, by, options, &mut new_id)?;
    let mut second = one_object(pcb, copper, partner, first.by, options, &mut new_id)?;
    if second.by != first.by {
        first = one_object(pcb, copper, object, second.by, options, &mut new_id)?;
    }
    second.by = first.by;
    first.modified.extend(second.modified);
    first.created.extend(second.created);
    first.deleted.extend(second.deleted);
    first.vias.extend(second.vias);
    first.free_pads.extend(second.free_pads);
    Ok(first)
}

/// [`object`] for `object` alone.
fn one_object(
    pcb: &PcbDocument,
    copper: &Copper,
    object: Uuid,
    by: Point,
    options: Options,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Result<Plan, String> {
    let item = if pcb.via(object).is_some() {
        Item::Via { uuid: object }
    } else if pcb.free_pad(object).is_some() {
        Item::FreePad { uuid: object }
    } else {
        return Err(format!("{object} is not a Via or Free Pad"));
    };
    if options.detach {
        let mut plan = Plan {
            by,
            ..Plan::default()
        };
        move_object(pcb, &mut plan, item, by);
        return Ok(plan);
    }
    // The Tracks with an end on it, from the copper it touches: no board scan.
    let mut attached: Vec<Uuid> = copper
        .contacts(item)
        .filter_map(|i| match i {
            Item::Track { uuid } => pcb.track(uuid),
            _ => None,
        })
        .filter(|t| {
            let (a, b) = t.geometry.ends();
            [a, b]
                .into_iter()
                .any(|e| copper.items_at(t.layer, e).contains(&item))
        })
        .map(|t| t.uuid)
        .collect();
    attached.sort();
    attached.dedup();
    let mut plan = if options.preserve_angle {
        let attached: Vec<Track> = (attached.iter())
            .filter_map(|u| pcb.track(*u).cloned())
            .collect();
        translate::run(
            pcb,
            copper,
            &attached,
            Some(item),
            by,
            options,
            &mut *new_id,
        )
    } else {
        let mut plan = Plan {
            by,
            ..Plan::default()
        };
        for uuid in &attached {
            let t = pcb.track(*uuid).expect("an attached Track");
            let mut moved = t.clone();
            moved.geometry = translate::map_ends(t.geometry, |e| {
                if copper.items_at(t.layer, e).contains(&item) {
                    e + by
                } else {
                    e
                }
            });
            if zero(&moved) {
                plan.deleted.push(t.uuid);
            } else {
                plan.modify(moved);
            }
        }
        move_object(pcb, &mut plan, item, by);
        plan
    };
    finish(pcb, copper, &mut plan, options, Some(item), new_id);
    Ok(plan)
}

/// Breaks `track` at the point on it nearest `at`, adding a vertex there, then drags the
/// new vertex by `by` (which may be zero). The first half keeps the Track's UUID; the
/// second is new.
pub fn split(
    pcb: &PcbDocument,
    copper: &Copper,
    track: Uuid,
    at: Point,
    by: Point,
    options: Options,
    mut new_id: impl FnMut() -> Uuid,
) -> Result<Plan, String> {
    let t = find(pcb, track)?;
    if let TrackGeometry::Arc { .. } = t.geometry {
        return split_arc(pcb, copper, t, at, by, options, new_id());
    }
    let TrackGeometry::Line { from, to } = t.geometry else {
        unreachable!("a line or an arc")
    };
    let (a, b) = (translate::vec(from), translate::vec(to));
    let u = translate::sub(b, a);
    let len2 = translate::dot(u, u);
    let s = translate::dot(translate::sub(translate::vec(at), a), u) / len2;
    let vertex = translate::point((a.0 + u.0 * s, a.1 + u.1 * s));
    if vertex == from || vertex == to || !(0.0..=1.0).contains(&s) {
        return Err("the break must be inside the segment".into());
    }
    let moved = vertex + by;
    let mut first = t.clone();
    first.geometry = TrackGeometry::Line { from, to: moved };
    let mut second = t.clone();
    second.uuid = new_id();
    second.locked = false;
    second.geometry = TrackGeometry::Line { from: moved, to };
    if zero(&first) || zero(&second) {
        return Err("the new vertex would land on the segment's end".into());
    }
    let mut plan = Plan {
        modified: vec![first],
        created: vec![second],
        by,
        ..Plan::default()
    };
    if by != Point::default() {
        merge::run(pcb, copper, &mut plan, options, None);
    }
    Ok(plan)
}

/// [`split`] on an Arc Track: two arcs of its circle meeting at its point nearest `at`,
/// the first keeping its UUID. With `by`, the new vertex moves and each part keeps its
/// sweep, so both stay arcs.
fn split_arc(
    pcb: &PcbDocument,
    copper: &Copper,
    t: &Track,
    at: Point,
    by: Point,
    options: Options,
    new_id: Uuid,
) -> Result<Plan, String> {
    let (a, b) = crate::arc_track::split(&t.geometry, at)?;
    let mut first = t.clone();
    first.geometry = translate::map_ends(a, |e| if e == a.ends().1 { e + by } else { e });
    let mut second = t.clone();
    second.uuid = new_id;
    second.locked = false;
    second.geometry = translate::map_ends(b, |e| if e == b.ends().0 { e + by } else { e });
    if zero(&first) || zero(&second) {
        return Err("the new vertex would land on the arc's end".into());
    }
    let mut plan = Plan {
        modified: vec![first],
        created: vec![second],
        by,
        ..Plan::default()
    };
    if by != Point::default() {
        merge::run(pcb, copper, &mut plan, options, None);
    }
    Ok(plan)
}

fn find(pcb: &PcbDocument, track: Uuid) -> Result<&Track, String> {
    pcb.track(track)
        .ok_or_else(|| format!("no Track has UUID {track}"))
}

/// The Tracks other than `except` on `layer` with an end at `at`, sorted by UUID: found
/// in the Copper index, not by a scan of the board.
fn joined<'a>(
    pcb: &'a PcbDocument,
    copper: &Copper,
    layer: Uuid,
    at: Point,
    except: &[Uuid],
) -> Vec<&'a Track> {
    let mut out: Vec<&Track> = ending_at(pcb, copper, layer, at)
        .filter(|t| !except.contains(&t.uuid))
        .collect();
    out.sort_by_key(|t| t.uuid);
    out
}

/// The board's Tracks on `layer` with an end at `at`, from the Copper index; unsorted.
fn ending_at<'a>(
    pcb: &'a PcbDocument,
    copper: &Copper,
    layer: Uuid,
    at: Point,
) -> impl Iterator<Item = &'a Track> {
    copper
        .items_at(layer, at)
        .into_iter()
        .filter_map(|i| match i {
            Item::Track { uuid } => pcb.track(uuid),
            _ => None,
        })
        .filter(move |t| {
            let (p, q) = t.geometry.ends();
            t.layer == layer && (p == at || q == at)
        })
}

fn shifted(t: &Track, by: Point) -> Track {
    let mut moved = t.clone();
    moved.geometry = translate::map_ends(t.geometry, |e| e + by);
    moved
}

fn with_end(t: &Track, at: Point, to: Point) -> Track {
    let mut moved = t.clone();
    moved.geometry = translate::map_ends(t.geometry, |e| if e == at { to } else { e });
    moved
}

fn zero(t: &Track) -> bool {
    let (a, b) = t.geometry.ends();
    a == b
}

fn move_object(pcb: &PcbDocument, plan: &mut Plan, item: Item, by: Point) {
    match item {
        Item::Via { uuid } => {
            let mut via = pcb.via(uuid).expect("a Via").clone();
            via.at = via.at + by;
            plan.vias.push(via);
        }
        Item::FreePad { uuid } => {
            let mut pad = pcb.free_pad(uuid).expect("a Free Pad").clone();
            pad.at = pad.at + by;
            plan.free_pads.push(pad);
        }
        _ => {}
    }
}
