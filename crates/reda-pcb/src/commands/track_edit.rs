//! Editing routed copper: dragging Track segments, Track ends, Vias and Free Pads with
//! their Tracks attached (or detached), breaking a segment, and deleting Tracks and Vias
//! together.
//!
//! The planners are in [`crate::drag`]; the routing Tool draws its preview from the same
//! plans, so what it shows in flight is what the Command does. Every drag Command takes
//! its options as explicit values: the Tool reads `pcb.drag.preserve_angle` and passes it.

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Registry, Unavailable,
};
use reda_model::geom::{Nm, Point};
use reda_model::{InDocument, Object, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::outline::PointParam;
use super::{needs_pcb, pcb};
use crate::drag::{self, Corner, Held, Obstacles, Options, Plan, TrackEnd, several};
use crate::route::{FellBack, Hugging, HuggingStyle, ObstacleMode, Smoothing, SmoothingOptions};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(TrackDrag);
    registry.add(TrackDragEnd);
    registry.add(TrackBreak);
    registry.add(CopperDrag);
    registry.add(CopperDelete);
    registry.add(CopperUnwind);
}

fn yes() -> bool {
    true
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackDragResult {
    /// The Tracks moved, stretched, merged or added, sorted by UUID.
    pub tracks: Vec<Uuid>,
    /// Tracks squeezed to nothing or merged into a neighbour, sorted by UUID.
    pub deleted: Vec<Uuid>,
    /// The Vias and Free Pads moved, sorted by UUID.
    pub moved: Vec<Uuid>,
    /// How far the grabbed copper really moved: less than `by` where the drag stopped at
    /// a neighbour's end or at copper in its way, and only across a slid segment.
    pub by: Point,
    /// Every Track of each other-Net line a push moved, sorted by UUID (Tracks a pushed
    /// line no longer needs are deleted and listed too).
    pub pushed: Vec<Uuid>,
    /// Left out when the obstacle mode worked; set when `push` found no legal result and
    /// the drag stopped as in `stop` instead, with why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fell_back: Option<FellBack>,
    /// The segments of `also` that stayed put because they are not parallel to `track`,
    /// or not straight; left out when all slid.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stayed: Vec<Uuid>,
    /// How much the gaps between the slid segments changed: `gap`, or 0 where the changed
    /// gaps fit nowhere. Left out without `gap`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<Nm>,
}

/// Refuses a drag that gets nowhere, or locked copper the plan would change, then
/// applies the plan as one transaction.
fn apply(
    cx: &mut Context<'_>,
    mut plan: Plan,
    include_locked: bool,
    must_move: bool,
) -> Result<TrackDragResult, CommandError> {
    let pcb = pcb(cx)?;
    let document = pcb.uuid;
    crate::lock::refuse(pcb, plan.touched(), include_locked, "drag")?;
    if must_move && plan.by == Point::default() {
        return Err(CommandError::rejected(
            "the drag goes nowhere: a straight segment slides only across itself, and \
             stops where a neighbour has no length left",
        ));
    }
    for track in &mut plan.created {
        track.uuid = cx.new_id();
    }
    let tx = cx.tx()?;
    let mut tracks = Vec::new();
    for track in plan.modified {
        tracks.push(track.uuid);
        tx.replace(Object::Track(InDocument::new(document, track)))?;
    }
    for track in plan.created {
        tracks.push(track.uuid);
        tx.insert(Object::Track(InDocument::new(document, track)))?;
    }
    for uuid in &plan.deleted {
        tx.remove(*uuid)?;
    }
    let mut moved = Vec::new();
    for via in plan.vias {
        moved.push(via.uuid);
        tx.replace(Object::Via(InDocument::new(document, via)))?;
    }
    for pad in plan.free_pads {
        moved.push(pad.uuid);
        tx.replace(Object::FreePad(InDocument::new(document, pad)))?;
    }
    tracks.sort();
    moved.sort();
    let mut deleted = plan.deleted;
    deleted.sort();
    Ok(TrackDragResult {
        tracks,
        deleted,
        moved,
        by: plan.by,
        pushed: Vec::new(),
        fell_back: None,
        stayed: Vec::new(),
        gap: None,
    })
}

fn track_param(cx: &Context<'_>, track: Uuid, include_locked: bool) -> Result<(), CommandError> {
    let pcb = pcb(cx)?;
    if pcb.track(track).is_none() {
        return Err(CommandError::invalid_params(
            "/track",
            format!("no Track has UUID {track}"),
        ));
    }
    crate::lock::refuse(pcb, [track], include_locked, "drag")
}

fn moves(by: PointParam) -> Result<Point, CommandError> {
    let by = by.point();
    if by == Point::default() {
        return Err(CommandError::invalid_params("/by", "the drag must move"));
    }
    Ok(by)
}

pub struct TrackDrag;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackDragParams {
    /// The Track segment.
    pub track: Uuid,
    /// How far to drag it. With `preserve_angle` a straight segment moves only across
    /// itself: the part of `by` along it is dropped.
    pub by: PointParam,
    /// More segments to slide with it, by the same offset: those parallel to it. The
    /// others stay put and are listed in `stayed`.
    #[serde(default)]
    pub also: Vec<Uuid>,
    /// How much the gap between every two neighbouring segments of the slide changes:
    /// wider when positive, closer when negative, never closer than the clearance between
    /// their Nets. `track` goes by `by` and the others move toward or away from it. A
    /// coupled pair counts as one segment and keeps its gap. `by` may be zero.
    #[serde(default)]
    pub gap: Option<Length>,
    /// Moves the segment alone, leaving its neighbours where they are (`Mod`+drag).
    #[serde(default)]
    pub detach: bool,
    /// Angle keeping (on; the Tool passes `pcb.drag.preserve_angle`): a lone neighbour
    /// keeps its line and shortens or lengthens, and the drag stops where one runs out.
    /// Off, the segment moves by the whole of `by` and its neighbours' ends follow.
    #[serde(default = "yes")]
    pub preserve_angle: bool,
    /// Keep Coupled (on; the Tool passes `pcb.drag.keep_coupled`): a segment of a pair's
    /// Net slides with the unlocked straight segment of the other Net it runs coupled
    /// beside, by the same offset, so the two keep their gap.
    #[serde(default = "yes")]
    pub keep_coupled: bool,
    /// Include Miters (on): a connector from an end that can't follow runs at 45°; off,
    /// square.
    #[serde(default = "yes")]
    pub miter: bool,
    /// Merge Collinear (on): a segment left in line with its lone neighbour merges into
    /// it.
    #[serde(default = "yes")]
    pub merge_collinear: bool,
    /// What copper of other Nets in the way does (`pcb.route.obstacle_mode`; the Tool
    /// passes it): `push` moves unlocked other-Net Tracks aside, and so do `hug_push`,
    /// `auto` and `auto_multilayer`, which act as `push` in a drag; where a push finds no
    /// legal result the drag stops as in `stop`, and `fell_back` says why. `stop` ends the
    /// drag at the last clear position (where it breaks no clearance rule it did not
    /// already break), and so does `walkaround`, which acts as `stop`. `ignore` and
    /// `highlight` let it through for DRC to report.
    #[serde(default = "ignore")]
    pub obstacle_mode: ObstacleMode,
    /// How strongly the dragged copper is smoothed in a push (`pcb.route.smoothing`).
    #[serde(default)]
    pub smoothing: Smoothing,
    /// How strongly the neighbours a push moves are smoothed
    /// (`pcb.route.smoothing_neighbours`): `off`, `weak` (needless corners go from what
    /// the drag pushed) or `strong` (pushed neighbours are also pulled back toward their
    /// board places where room opens up).
    #[serde(default = "weak")]
    pub smoothing_neighbours: Smoothing,
    /// How firmly smoothing keeps a Track's centred entry into a Pad
    /// (`pcb.route.pad_entry_stability`): 0 (off) to 10.
    #[serde(default = "five")]
    pub pad_entry_stability: u8,
    /// Whether a push moves unlocked Vias and T-junctions, each with the Tracks on it
    /// (`pcb.route.push_vias`). Off, they stay where they are.
    #[serde(default = "yes")]
    pub push_vias: bool,
    /// How slid Tracks and pushed neighbours corner (`pcb.route.hugging_style`), where the
    /// drag or the push touches
    /// them: `45` (straight segments), `mixed` (straight against straight obstacles, arcs
    /// against curved ones) or `rounded` (an arc at every corner).
    #[serde(default)]
    pub hugging_style: HuggingStyle,
    /// In `mixed`, an arc of a radius under this many Track widths becomes straight
    /// segments (`pcb.route.min_arc_ratio`); 0 means always arcs.
    #[serde(default = "crate::route::min_arc_ratio")]
    pub min_arc_ratio: f64,
    /// In `rounded`, the largest radius of an arc at a corner with nothing curved beside
    /// it (`pcb.route.arc_radius`).
    #[serde(default = "crate::route::arc_radius")]
    pub arc_radius: Length,
    /// Drags a locked Track too; without it a locked one is refused.
    #[serde(default)]
    pub include_locked: bool,
}

fn ignore() -> ObstacleMode {
    ObstacleMode::Ignore
}

fn weak() -> Smoothing {
    SmoothingOptions::default().neighbours
}

fn five() -> u8 {
    SmoothingOptions::default().pad_entry_stability
}

/// Names for the Tracks a drag's plan adds, each its own until [`apply`] gives it a real
/// UUID: smoothing a push's copper tells the plan's Tracks apart by UUID, so two added
/// Tracks must never share one.
fn placeholder_ids() -> impl FnMut() -> Uuid {
    let mut n = 0u128;
    move || {
        n += 1;
        Uuid::v4_from_bits(u128::MAX - n)
    }
}

/// Refuses a `min_arc_ratio` that is no ratio.
pub(super) fn ratio(ratio: f64) -> Result<(), CommandError> {
    if ratio.is_finite() && ratio >= 0.0 {
        return Ok(());
    }
    Err(CommandError::invalid_params(
        "/min_arc_ratio",
        format!("{ratio} is not 0 or more"),
    ))
}

/// How what a drag Command pushes corners.
fn hugging(
    style: HuggingStyle,
    min_arc_ratio: f64,
    radius: Length,
) -> Result<Hugging, CommandError> {
    ratio(min_arc_ratio)?;
    if radius.0.0 <= 0 {
        return Err(CommandError::invalid_params(
            "/arc_radius",
            "a radius must be positive",
        ));
    }
    Ok(Hugging {
        style,
        min_arc_ratio,
        arc_radius: radius.0,
    })
}

/// The obstacle settings a drag Command was given.
fn obstacles(
    mode: ObstacleMode,
    smoothing: Smoothing,
    neighbours: Smoothing,
    stability: u8,
    push_vias: bool,
    hugging: Hugging,
) -> Result<Obstacles, CommandError> {
    if stability > crate::route::MAX_PAD_ENTRY_STABILITY {
        return Err(CommandError::invalid_params(
            "/pad_entry_stability",
            format!("{stability} is not between 0 and 10"),
        ));
    }
    Ok(Obstacles {
        obstacle_mode: mode,
        smoothing: SmoothingOptions {
            route: smoothing,
            neighbours,
            pad_entry_stability: stability,
            push_vias,
            hugging,
        },
    })
}

/// Runs the Commands that write what a push moved ([`crate::route::commit_pushed`]).
pub(super) fn run_pushed(
    cx: &mut Context<'_>,
    commands: Vec<serde_json::Value>,
) -> Result<(), CommandError> {
    for step in commands {
        let params = step["params"].clone();
        let parse = |e: serde_json::Error| CommandError::internal(e.to_string());
        match step["id"].as_str() {
            Some("pcb.track.set") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                super::track::TrackSet.run(cx, p)?;
            }
            Some("pcb.track.add") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                super::track::TrackAdd.run(cx, p)?;
            }
            Some("pcb.track.delete") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                super::track::TrackDelete.run(cx, p)?;
            }
            Some("pcb.via.set") => {
                let p = serde_json::from_value(params).map_err(parse)?;
                super::via::ViaSet.run(cx, p)?;
            }
            id => {
                return Err(CommandError::internal(format!(
                    "a push commits no {id:?} step"
                )));
            }
        }
    }
    Ok(())
}

/// The drag `plan_for` makes of `by` in `obstacles`' mode, applied with the neighbours it
/// pushed as one transaction.
#[allow(
    clippy::too_many_arguments,
    reason = "one drag Command's whole setting"
)]
fn drag_in_mode(
    cx: &mut Context<'_>,
    by: Point,
    obstacles: Obstacles,
    held: Held,
    include_locked: bool,
    must_move: bool,
    plan_for: impl Fn(&reda_model::PcbDocument, &crate::Copper, Point) -> Result<Plan, String>,
    refused: impl FnOnce(String) -> CommandError,
) -> Result<TrackDragResult, CommandError> {
    let copper = super::board_copper(cx)?;
    let board = pcb(cx)?;
    let dragged = drag::in_mode(board, &copper, by, obstacles, held, &[], |b| {
        plan_for(board, &copper, b)
    })
    .map_err(refused)?;
    apply_dragged(cx, dragged, include_locked, must_move)
}

/// Applies a drag as its obstacle mode left it: its plan, then what it pushed.
fn apply_dragged(
    cx: &mut Context<'_>,
    dragged: drag::Dragged,
    include_locked: bool,
    must_move: bool,
) -> Result<TrackDragResult, CommandError> {
    let commands = crate::route::commit_pushed(&dragged.pushed);
    let mut out = apply(cx, dragged.plan, include_locked, must_move)?;
    run_pushed(cx, commands)?;
    out.pushed = dragged
        .pushed
        .iter()
        .flat_map(|line| line.objects())
        .collect();
    out.pushed.sort();
    out.fell_back = dragged.fell_back;
    Ok(out)
}

impl Command for TrackDrag {
    const META: Meta = Meta {
        id: "pcb.track.drag",
        title: "Drag Track",
        description: "Slides a Track segment across itself. A lone neighbour keeps its \
                      angle and shortens or lengthens; one squeezed to nothing goes, a \
                      collinear segment beyond it merges, and the drag stops there. Where a \
                      neighbour can't follow (a Pad, a Via or a parallel neighbour) a \
                      connector is added, 45° with `miter`, else square. A T-junction on \
                      the segment rides with it, its branch keeping its own line, and one \
                      at a branch's end slides along the through Track. With `detach` \
                      only the segment moves; without `preserve_angle` it moves freely and \
                      its neighbours' ends follow. An arc beside it keeps its radius where \
                      there is room, and the corners it touches are made by \
                      `hugging_style`. An Arc Track dragged changes its radius, its \
                      neighbours keeping their lines. With `keep_coupled` a pair's coupled \
                      partner segment slides with it. In the `stop` obstacle mode it ends at \
                      the last clear position; in `push` it moves other-Net Tracks aside. `also` \
                      slides more parallel segments with it, and `gap` changes the gaps \
                      between them.",
        category: "pcb",
        icon: "drag",
        kind: Kind::Edit,
    };
    type Params = TrackDragParams;
    type Output = TrackDragResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: TrackDragParams,
    ) -> Result<TrackDragResult, CommandError> {
        track_param(cx, p.track, p.include_locked)?;
        for (i, track) in p.also.iter().enumerate() {
            if pcb(cx)?.track(*track).is_none() {
                return Err(CommandError::invalid_params(
                    &format!("/also/{i}"),
                    format!("no Track has UUID {track}"),
                ));
            }
        }
        let gap = p.gap.map_or(Nm::ZERO, Length::nm);
        let by = if gap == Nm::ZERO {
            moves(p.by)?
        } else {
            p.by.point()
        };
        let hugging = hugging(p.hugging_style, p.min_arc_ratio, p.arc_radius)?;
        let options = Options {
            hugging,
            detach: p.detach,
            preserve_angle: p.preserve_angle,
            miter: p.miter,
            merge_collinear: p.merge_collinear,
            keep_coupled: p.keep_coupled,
        };
        let obstacles = obstacles(
            p.obstacle_mode,
            p.smoothing,
            p.smoothing_neighbours,
            p.pad_entry_stability,
            p.push_vias,
            hugging,
        )?;
        if !p.also.is_empty() {
            let copper = super::board_copper(cx)?;
            let board = pcb(cx)?;
            let (_, mut stayed) = several::parallel(board, p.track, &p.also);
            stayed.sort();
            let (dragged, kept) = several::slide_in_mode(
                board,
                &copper,
                by,
                gap,
                obstacles,
                Held::Track(p.track),
                &[],
                |b, gap| {
                    let new_id = placeholder_ids();
                    several::segments(board, &copper, p.track, &p.also, b, gap, options, new_id)
                },
            )
            .map_err(|e| CommandError::invalid_params("/track", e))?;
            let mut out = apply_dragged(cx, dragged, p.include_locked, kept == Nm::ZERO)?;
            out.stayed = stayed;
            out.gap = p.gap.map(|_| kept);
            return Ok(out);
        }
        drag_in_mode(
            cx,
            by,
            obstacles,
            Held::Track(p.track),
            p.include_locked,
            true,
            |board, copper, b| drag::segment(board, copper, p.track, b, options, placeholder_ids()),
            |e| CommandError::invalid_params("/track", e),
        )
    }
}

pub struct TrackDragEnd;

/// One end of a Track segment.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackEndRef {
    /// The Track segment.
    pub track: Uuid,
    /// Which end.
    pub end: TrackEnd,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackDragEndParams {
    /// The Track segment.
    pub track: Uuid,
    /// Which end.
    pub end: TrackEnd,
    /// How far to drag it.
    pub by: PointParam,
    /// More Track ends and vertices to move by the same offset, each as it would move
    /// alone. Then an end on a Footprint Pad stays attached and does not move, the
    /// dragged one too, unless `detach` is set.
    #[serde(default)]
    pub also: Vec<TrackEndRef>,
    /// At a vertex shared by two segments: `deform` (the vertex follows and both
    /// segments turn), `scale` (the corner keeps its shape) or `smooth` (the corner becomes
    /// an arc whose middle is `by` from it, as large as the two segments allow).
    #[serde(default)]
    pub corner: Corner,
    /// Moves the end alone, leaving whatever it is on (`Mod`+drag).
    #[serde(default)]
    pub detach: bool,
    /// Angle keeping for `scale` corners and Via or Free Pad ends, as in
    /// `pcb.track.drag` (on).
    #[serde(default = "yes")]
    pub preserve_angle: bool,
    /// Include Miters (on), as in `pcb.track.drag`.
    #[serde(default = "yes")]
    pub miter: bool,
    /// Merge Collinear (on): a segment left in line with its lone neighbour merges into
    /// it.
    #[serde(default = "yes")]
    pub merge_collinear: bool,
    /// What copper of other Nets in the way does (`pcb.route.obstacle_mode`; the Tool
    /// passes it): `push` moves unlocked other-Net Tracks aside, and so do `hug_push`,
    /// `auto` and `auto_multilayer`, which act as `push` in a drag; where a push finds no
    /// legal result the drag stops as in `stop`, and `fell_back` says why. `stop` ends the
    /// drag at the last clear position (where it breaks no clearance rule it did not
    /// already break), and so does `walkaround`, which acts as `stop`. `ignore` and
    /// `highlight` let it through for DRC to report.
    #[serde(default = "ignore")]
    pub obstacle_mode: ObstacleMode,
    /// How strongly the dragged copper is smoothed in a push (`pcb.route.smoothing`).
    #[serde(default)]
    pub smoothing: Smoothing,
    /// How strongly the neighbours a push moves are smoothed
    /// (`pcb.route.smoothing_neighbours`): `off`, `weak` (needless corners go from what
    /// the drag pushed) or `strong` (pushed neighbours are also pulled back toward their
    /// board places where room opens up).
    #[serde(default = "weak")]
    pub smoothing_neighbours: Smoothing,
    /// How firmly smoothing keeps a Track's centred entry into a Pad
    /// (`pcb.route.pad_entry_stability`): 0 (off) to 10.
    #[serde(default = "five")]
    pub pad_entry_stability: u8,
    /// Whether a push moves unlocked Vias and T-junctions, each with the Tracks on it
    /// (`pcb.route.push_vias`). Off, they stay where they are.
    #[serde(default = "yes")]
    pub push_vias: bool,
    /// How slid Tracks and pushed neighbours corner (`pcb.route.hugging_style`), where the
    /// drag or the push touches
    /// them: `45` (straight segments), `mixed` (straight against straight obstacles, arcs
    /// against curved ones) or `rounded` (an arc at every corner).
    #[serde(default)]
    pub hugging_style: HuggingStyle,
    /// In `mixed`, an arc of a radius under this many Track widths becomes straight
    /// segments (`pcb.route.min_arc_ratio`); 0 means always arcs.
    #[serde(default = "crate::route::min_arc_ratio")]
    pub min_arc_ratio: f64,
    /// In `rounded`, the largest radius of an arc at a corner with nothing curved beside
    /// it (`pcb.route.arc_radius`).
    #[serde(default = "crate::route::arc_radius")]
    pub arc_radius: Length,
    /// Drags locked copper too; without it a drag that would change any is refused.
    #[serde(default)]
    pub include_locked: bool,
}

impl Command for TrackDragEnd {
    const META: Meta = Meta {
        id: "pcb.track.drag_end",
        title: "Drag Track End",
        description: "Drags one end of a Track segment. A free end, or one on a Footprint \
                      Pad, moves alone (the Ratsnest shows the gap). A vertex shared by two \
                      segments moves both: `deform` turns them to meet it, `scale` keeps \
                      the corner's shape. An end on a Free Pad or Via drags that object \
                      with all its Tracks, as `pcb.copper.drag` does, and a T-junction \
                      moves as a joint with every Track on it. `also` moves more ends and \
                      vertices by the same offset. `obstacle_mode` acts as in `pcb.track.drag`.",
        category: "pcb",
        icon: "drag",
        kind: Kind::Edit,
    };
    type Params = TrackDragEndParams;
    type Output = TrackDragResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: TrackDragEndParams,
    ) -> Result<TrackDragResult, CommandError> {
        track_param(cx, p.track, p.include_locked)?;
        let by = moves(p.by)?;
        let hugging = hugging(p.hugging_style, p.min_arc_ratio, p.arc_radius)?;
        let options = Options {
            hugging,
            detach: p.detach,
            preserve_angle: p.preserve_angle,
            miter: p.miter,
            merge_collinear: p.merge_collinear,
            // A vertex or end drag moves one Track only.
            keep_coupled: false,
        };
        let obstacles = obstacles(
            p.obstacle_mode,
            p.smoothing,
            p.smoothing_neighbours,
            p.pad_entry_stability,
            p.push_vias,
            hugging,
        )?;
        let (from, to) = pcb(cx)?.track(p.track).expect("checked").geometry.ends();
        let grabbed = if p.end == TrackEnd::From { from } else { to };
        for (i, also) in p.also.iter().enumerate() {
            if pcb(cx)?.track(also.track).is_none() {
                return Err(CommandError::invalid_params(
                    &format!("/also/{i}/track"),
                    format!("no Track has UUID {}", also.track),
                ));
            }
        }
        let grabs: Vec<(Uuid, TrackEnd)> = std::iter::once((p.track, p.end))
            .chain(p.also.iter().map(|e| (e.track, e.end)))
            .collect();
        drag_in_mode(
            cx,
            by,
            obstacles,
            Held::Point(grabbed),
            p.include_locked,
            true,
            |board, copper, b| {
                if grabs.len() > 1 {
                    let new_id = placeholder_ids();
                    return several::ends(board, copper, &grabs, b, p.corner, options, new_id);
                }
                drag::end(
                    board,
                    copper,
                    p.track,
                    p.end,
                    b,
                    p.corner,
                    options,
                    placeholder_ids(),
                )
            },
            CommandError::rejected,
        )
    }
}

pub struct TrackBreak;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackBreakParams {
    /// The Track segment, straight or an Arc Track.
    pub track: Uuid,
    /// Where to add the vertex: the nearest point on the segment, strictly inside it. An
    /// Arc Track breaks into two arcs of its circle there.
    pub at: PointParam,
    /// Drags the new vertex this far at once, as dragging the midpoint handle does.
    #[serde(default)]
    pub by: Option<PointParam>,
    /// Merge Collinear (on): after a drag, a segment left in line with its lone neighbour
    /// merges into it.
    #[serde(default = "yes")]
    pub merge_collinear: bool,
    /// What copper of other Nets in the way does (`pcb.route.obstacle_mode`; the Tool
    /// passes it): `push` moves unlocked other-Net Tracks aside, and so do `hug_push`,
    /// `auto` and `auto_multilayer`, which act as `push` in a drag; where a push finds no
    /// legal result the drag stops as in `stop`, and `fell_back` says why. `stop` ends the
    /// drag at the last clear position (where it breaks no clearance rule it did not
    /// already break), and so does `walkaround`, which acts as `stop`. `ignore` and
    /// `highlight` let it through for DRC to report.
    #[serde(default = "ignore")]
    pub obstacle_mode: ObstacleMode,
    /// How strongly the dragged copper is smoothed in a push (`pcb.route.smoothing`).
    #[serde(default)]
    pub smoothing: Smoothing,
    /// How strongly the neighbours a push moves are smoothed
    /// (`pcb.route.smoothing_neighbours`): `off`, `weak` (needless corners go from what
    /// the drag pushed) or `strong` (pushed neighbours are also pulled back toward their
    /// board places where room opens up).
    #[serde(default = "weak")]
    pub smoothing_neighbours: Smoothing,
    /// How firmly smoothing keeps a Track's centred entry into a Pad
    /// (`pcb.route.pad_entry_stability`): 0 (off) to 10.
    #[serde(default = "five")]
    pub pad_entry_stability: u8,
    /// Whether a push moves unlocked Vias and T-junctions, each with the Tracks on it
    /// (`pcb.route.push_vias`). Off, they stay where they are.
    #[serde(default = "yes")]
    pub push_vias: bool,
    /// How slid Tracks and pushed neighbours corner (`pcb.route.hugging_style`), where the
    /// drag or the push touches
    /// them: `45` (straight segments), `mixed` (straight against straight obstacles, arcs
    /// against curved ones) or `rounded` (an arc at every corner).
    #[serde(default)]
    pub hugging_style: HuggingStyle,
    /// In `mixed`, an arc of a radius under this many Track widths becomes straight
    /// segments (`pcb.route.min_arc_ratio`); 0 means always arcs.
    #[serde(default = "crate::route::min_arc_ratio")]
    pub min_arc_ratio: f64,
    /// In `rounded`, the largest radius of an arc at a corner with nothing curved beside
    /// it (`pcb.route.arc_radius`).
    #[serde(default = "crate::route::arc_radius")]
    pub arc_radius: Length,
    /// Breaks a locked Track too; without it a locked one is refused.
    #[serde(default)]
    pub include_locked: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackBreakResult {
    /// The changed and new Tracks, sorted by UUID: the first half keeps the segment's
    /// UUID and the second is new.
    pub tracks: Vec<Uuid>,
    /// Tracks merged into a neighbour by the drag, sorted by UUID.
    pub deleted: Vec<Uuid>,
    /// Every Track of each other-Net line a push moved, as in `pcb.track.drag`.
    pub pushed: Vec<Uuid>,
    /// Set when `push` found no legal result and the drag stopped as in `stop`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fell_back: Option<FellBack>,
}

impl Command for TrackBreak {
    const META: Meta = Meta {
        id: "pcb.track.break",
        title: "Break Track",
        description: "Adds a vertex inside a Track segment, splitting it in two (an Arc \
                      Track into two arcs of its circle), and with `by` drags the new vertex \
                      at once (one undo step), in `obstacle_mode` as `pcb.track.drag`.",
        category: "pcb",
        icon: "drag",
        kind: Kind::Edit,
    };
    type Params = TrackBreakParams;
    type Output = TrackBreakResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: TrackBreakParams,
    ) -> Result<TrackBreakResult, CommandError> {
        track_param(cx, p.track, p.include_locked)?;
        let by = p.by.map_or(Point::default(), PointParam::point);
        let hugging = hugging(p.hugging_style, p.min_arc_ratio, p.arc_radius)?;
        let options = Options {
            hugging,
            merge_collinear: p.merge_collinear,
            keep_coupled: false,
            ..Options::default()
        };
        let obstacles = obstacles(
            p.obstacle_mode,
            p.smoothing,
            p.smoothing_neighbours,
            p.pad_entry_stability,
            p.push_vias,
            hugging,
        )?;
        let at = p.at.point();
        let out = drag_in_mode(
            cx,
            by,
            obstacles,
            Held::Track(p.track),
            p.include_locked,
            false,
            |board, copper, b| {
                drag::split(board, copper, p.track, at, b, options, placeholder_ids())
            },
            |e| CommandError::invalid_params("/at", e),
        )?;
        Ok(TrackBreakResult {
            tracks: out.tracks,
            deleted: out.deleted,
            pushed: out.pushed,
            fell_back: out.fell_back,
        })
    }
}

pub struct CopperDrag;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopperDragParams {
    /// The Via or Free Pad.
    pub object: Uuid,
    /// How far to drag it.
    pub by: PointParam,
    /// Moves it alone, leaving its Tracks where they are (`Mod`+drag).
    #[serde(default)]
    pub detach: bool,
    /// Angle keeping (on): the Tracks ending on it move with it, and their far ends slide
    /// along their neighbours as a slide's do. Off, their ends on it follow and they
    /// turn.
    #[serde(default = "yes")]
    pub preserve_angle: bool,
    /// Keep Coupled (on; the Tool passes `pcb.drag.keep_coupled`): a Via of a pair's Net
    /// moves with the unlocked Via of the other Net over the same Layers beside it, as
    /// far as both can go.
    #[serde(default = "yes")]
    pub keep_coupled: bool,
    /// Include Miters (on), as in `pcb.track.drag`.
    #[serde(default = "yes")]
    pub miter: bool,
    /// Merge Collinear (on): a segment left in line with its lone neighbour merges into
    /// it.
    #[serde(default = "yes")]
    pub merge_collinear: bool,
    /// What copper of other Nets in the way does (`pcb.route.obstacle_mode`; the Tool
    /// passes it): `push` moves unlocked other-Net Tracks aside, and so do `hug_push`,
    /// `auto` and `auto_multilayer`, which act as `push` in a drag; where a push finds no
    /// legal result the drag stops as in `stop`, and `fell_back` says why. `stop` ends the
    /// drag at the last clear position (where it breaks no clearance rule it did not
    /// already break), and so does `walkaround`, which acts as `stop`. `ignore` and
    /// `highlight` let it through for DRC to report.
    #[serde(default = "ignore")]
    pub obstacle_mode: ObstacleMode,
    /// How strongly the dragged copper is smoothed in a push (`pcb.route.smoothing`).
    #[serde(default)]
    pub smoothing: Smoothing,
    /// How strongly the neighbours a push moves are smoothed
    /// (`pcb.route.smoothing_neighbours`): `off`, `weak` (needless corners go from what
    /// the drag pushed) or `strong` (pushed neighbours are also pulled back toward their
    /// board places where room opens up).
    #[serde(default = "weak")]
    pub smoothing_neighbours: Smoothing,
    /// How firmly smoothing keeps a Track's centred entry into a Pad
    /// (`pcb.route.pad_entry_stability`): 0 (off) to 10.
    #[serde(default = "five")]
    pub pad_entry_stability: u8,
    /// Whether a push moves unlocked Vias and T-junctions, each with the Tracks on it
    /// (`pcb.route.push_vias`). Off, they stay where they are.
    #[serde(default = "yes")]
    pub push_vias: bool,
    /// How slid Tracks and pushed neighbours corner (`pcb.route.hugging_style`), where the
    /// drag or the push touches
    /// them: `45` (straight segments), `mixed` (straight against straight obstacles, arcs
    /// against curved ones) or `rounded` (an arc at every corner).
    #[serde(default)]
    pub hugging_style: HuggingStyle,
    /// In `mixed`, an arc of a radius under this many Track widths becomes straight
    /// segments (`pcb.route.min_arc_ratio`); 0 means always arcs.
    #[serde(default = "crate::route::min_arc_ratio")]
    pub min_arc_ratio: f64,
    /// In `rounded`, the largest radius of an arc at a corner with nothing curved beside
    /// it (`pcb.route.arc_radius`).
    #[serde(default = "crate::route::arc_radius")]
    pub arc_radius: Length,
    /// Drags locked copper too; without it a drag that would change any is refused.
    #[serde(default)]
    pub include_locked: bool,
}

impl Command for CopperDrag {
    const META: Meta = Meta {
        id: "pcb.copper.drag",
        title: "Drag Via or Free Pad",
        description: "Drags a Via or Free Pad with every Track ending on it attached. With \
                      `preserve_angle` the Tracks keep their angles, as a slide's \
                      neighbours do; without it their ends follow. With `keep_coupled` a \
                      pair's paired Via moves with it. With `detach` it moves alone. \
                      `obstacle_mode` acts as in `pcb.track.drag`.",
        category: "pcb",
        icon: "drag",
        kind: Kind::Edit,
    };
    type Params = CopperDragParams;
    type Output = TrackDragResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: CopperDragParams,
    ) -> Result<TrackDragResult, CommandError> {
        let pcb = pcb(cx)?;
        if pcb.via(p.object).is_none() && pcb.free_pad(p.object).is_none() {
            return Err(CommandError::invalid_params(
                "/object",
                format!("{} is not a Via or Free Pad", p.object),
            ));
        }
        crate::lock::refuse(pcb, [p.object], p.include_locked, "drag")?;
        let by = moves(p.by)?;
        let hugging = hugging(p.hugging_style, p.min_arc_ratio, p.arc_radius)?;
        let options = Options {
            hugging,
            detach: p.detach,
            preserve_angle: p.preserve_angle,
            miter: p.miter,
            merge_collinear: p.merge_collinear,
            keep_coupled: p.keep_coupled,
        };
        let obstacles = obstacles(
            p.obstacle_mode,
            p.smoothing,
            p.smoothing_neighbours,
            p.pad_entry_stability,
            p.push_vias,
            hugging,
        )?;
        let grabbed = (super::pcb(cx)?.via(p.object).map(|v| v.at))
            .or_else(|| super::pcb(cx).ok()?.free_pad(p.object).map(|f| f.at))
            .expect("checked");
        drag_in_mode(
            cx,
            by,
            obstacles,
            Held::Point(grabbed),
            p.include_locked,
            true,
            |board, copper, b| drag::object(board, copper, p.object, b, options, placeholder_ids()),
            |e| CommandError::invalid_params("/object", e),
        )
    }
}

pub struct CopperDelete;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopperDeleteParams {
    /// Track segments and Vias, by UUID.
    pub objects: Vec<Uuid>,
    /// Deletes each Track's whole Track instead of the segment: every segment joined end
    /// to end with it on the same Layer, up to a Pad, a Via or a branch.
    #[serde(default)]
    pub whole: bool,
    /// Deletes locked objects too; without it a locked one refuses the whole Command.
    #[serde(default)]
    pub include_locked: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CopperDeleteResult {
    /// Every deleted Track and Via, sorted by UUID.
    pub deleted: Vec<Uuid>,
}

impl Command for CopperDelete {
    const META: Meta = Meta {
        id: "pcb.copper.delete",
        title: "Delete Copper",
        description: "Deletes Track segments and Vias together, or with `whole` every \
                      segment of the Tracks up to a Pad, Via or branch.",
        category: "pcb",
        icon: "delete",
        kind: Kind::Edit,
    };
    type Params = CopperDeleteParams;
    type Output = CopperDeleteResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: CopperDeleteParams,
    ) -> Result<CopperDeleteResult, CommandError> {
        let pcb = pcb(cx)?;
        for (i, uuid) in p.objects.iter().enumerate() {
            if pcb.track(*uuid).is_none() && pcb.via(*uuid).is_none() {
                return Err(CommandError::invalid_params(
                    &format!("/objects/{i}"),
                    format!("{uuid} is not a Track or Via"),
                ));
            }
        }
        let mut deleted: Vec<Uuid> = if p.whole {
            let copper = super::board_copper(cx)?;
            p.objects
                .iter()
                .flat_map(|o| {
                    let whole = crate::tuning::whole_track(pcb, &copper, *o);
                    if whole.is_empty() { vec![*o] } else { whole }
                })
                .collect()
        } else {
            p.objects.clone()
        };
        deleted.sort();
        deleted.dedup();
        crate::lock::refuse(pcb, deleted.iter().copied(), p.include_locked, "delete")?;
        let tx = cx.tx()?;
        for uuid in &deleted {
            tx.remove(*uuid)?;
        }
        Ok(CopperDeleteResult { deleted })
    }
}

pub struct CopperUnwind;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopperUnwindParams {
    /// The one Track segment or Via to unwind from (the selection, as a list).
    pub objects: Vec<Uuid>,
    /// Unwinds both ways along the chain, up to Pads and branches (`Mod`+Del); without
    /// it one step (Backspace).
    #[serde(default)]
    pub both: bool,
    /// Deletes locked copper too; without it locked copper refuses the Command.
    #[serde(default)]
    pub include_locked: bool,
}

impl Command for CopperUnwind {
    const META: Meta = Meta {
        id: "pcb.copper.unwind",
        title: "Unwind Copper",
        description: "Deletes the one selected Track segment or Via and returns its \
                      neighbour to select next, passing through Vias and stopping at a \
                      Pad; one that touches several objects returns nothing. With `both` \
                      it deletes along the chain both ways, up to Pads and branches.",
        category: "pcb",
        icon: "delete",
        kind: Kind::Edit,
    };
    type Params = CopperUnwindParams;
    type Output = crate::unwind::Unwound;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: CopperUnwindParams,
    ) -> Result<crate::unwind::Unwound, CommandError> {
        let [object] = p.objects[..] else {
            return Err(CommandError::invalid_params(
                "/objects",
                "unwinding starts from exactly one Track or Via",
            ));
        };
        let copper = super::board_copper(cx)?;
        let pcb = pcb(cx)?;
        let unwound = crate::unwind::unwind(pcb, &copper, object, p.both)
            .map_err(|e| CommandError::invalid_params("/objects/0", e))?;
        crate::lock::refuse(
            pcb,
            unwound.deleted.iter().copied(),
            p.include_locked,
            "delete",
        )?;
        let tx = cx.tx()?;
        for uuid in &unwound.deleted {
            tx.remove(*uuid)?;
        }
        Ok(unwound)
    }
}
