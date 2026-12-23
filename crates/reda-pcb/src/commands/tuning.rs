//! Tuning Patterns: `pcb.tuning.add` places an
//! accordion on a stretch of one straight Track, or a trombone or a sawtooth on a stretch
//! of route round corners, aimed by the rules, a typed value or another member,
//! `pcb.tuning.delete` puts the path back, the Commands that change a placed pattern are
//! in [`edit`], and `pcb.tuning.list` lists them as the Board
//! navigator does. Keeping patterns
//! whole as other edits change the board is [`crate::tuning::settle`]'s, run after every
//! edit.

use std::collections::BTreeSet;

use reda_command::{
    Angle, AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Registry,
    Unavailable,
};
use reda_model::geom::{Nm, Point};
use reda_model::{
    AccordionSettings, Amplitude, CornerStyle, InDocument, Measurement, Member, MemberKind, Object,
    PatternPartner, PcbDocument, SawtoothSettings, Track, TrackGeometry, TromboneSettings,
    TuningAim, TuningPattern, TuningSettings, TuningShape, Uuid,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::outline::PointParam;
use super::{board_copper, needs_pcb, pcb};
use crate::copper::Item;
use crate::length::Meter;
use crate::length::rules::figure;
use crate::tuning::aim::{Aimed, aim, aim_body, show, skew};
use crate::tuning::pair::Body;
use crate::tuning::path::pt;
use crate::tuning::plan::Prepared;
use crate::tuning::reversed;
use crate::tuning::stretch::{Stretch, on_track, whole_stretch};

mod edit;
pub(super) use edit::{Carried, Explode, rewind};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(Add);
    registry.add(Delete);
    edit::register_all(registry);
    registry.add(List);
    registry.add_settle(crate::tuning::settle);
}

/// The Tuning Pattern with UUID `uuid`; `pointer` names the param.
fn find<'a>(
    pcb: &'a PcbDocument,
    uuid: Uuid,
    pointer: &str,
) -> Result<&'a TuningPattern, CommandError> {
    pcb.tuning_pattern(uuid).ok_or_else(|| {
        CommandError::invalid_params(pointer, format!("no Tuning Pattern has UUID {uuid}"))
    })
}

/// An accordion's amplitude or a sawtooth's height as given: either end left out takes
/// the shipped value.
#[derive(Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AmplitudeParam {
    /// The most a fold or tooth reaches from the path, centreline to centreline; shipped
    /// 2 mm (accordion) or 0.4 mm (sawtooth).
    #[serde(default)]
    pub max: Option<Length>,
    /// The least; a fold or tooth that can't reach this far to clear an obstacle is left
    /// out, and its stretch stays straight. Shipped 0.5 mm (accordion) or 0.2 mm
    /// (sawtooth).
    #[serde(default)]
    pub min: Option<Length>,
}

/// A shape's settings as given: each one left out takes the shipped value. A setting of
/// another shape is refused.
#[derive(Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsParam {
    /// Accordion and trombone: `mitered` (shipped), `mitered_arcs` or `rounded`.
    #[serde(default)]
    pub corner_style: Option<CornerStyle>,
    /// Accordion: how far the folds reach.
    #[serde(default)]
    pub amplitude: Option<AmplitudeParam>,
    /// Accordion and trombone: the copper gap between adjacent switchbacks or runs; never
    /// under the clearance the Net's own rule sets. Shipped 0.6 mm (accordion) or 0.8 mm
    /// (trombone), or that clearance where it is more.
    #[serde(default)]
    pub space: Option<Length>,
    /// Accordion and trombone: the corner cut as a percentage of half the pitch, 0 to
    /// 100; shipped 50.
    #[serde(default)]
    pub miter: Option<u32>,
    /// Folds, runs or teeth on the left only, looking from `from` to `to`; shipped
    /// `false`.
    #[serde(default)]
    pub single_side: Option<bool>,
    /// Sawtooth: the length of a tooth's top; shipped 0.5 mm.
    #[serde(default)]
    pub tooth_width: Option<Length>,
    /// Sawtooth: how high the teeth reach, `max` the tooth height and `min` the lowest a
    /// tooth goes to clear an obstacle.
    #[serde(default)]
    pub height: Option<AmplitudeParam>,
    /// Sawtooth: the slope of a tooth's edges from the path, above 0° to 90°; shipped 60°.
    #[serde(default)]
    pub angle: Option<Angle>,
    /// Sawtooth: the least straight run before the first tooth and between teeth;
    /// shipped 0.3 mm.
    #[serde(default)]
    pub min_joint: Option<Length>,
    /// Sawtooth: only teeth of exactly `height.max`; shipped `false`.
    #[serde(default)]
    pub fixed_size: Option<bool>,
}

struct Add;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddParams {
    /// The straight Track to tune.
    pub track: Uuid,
    /// Where the stretch starts on the Track: the pattern grows from here.
    pub from: PointParam,
    /// Where the stretch ends: on the Track for an accordion; for a trombone or a
    /// sawtooth, on a straight Track of the route on from it, round corners and bends, up
    /// to a Via, a Pad or a branch.
    pub to: PointParam,
    /// `accordion`, `trombone` or `sawtooth`.
    pub shape: TuningShape,
    /// The shape's settings; each one left out takes the shipped value, never the last
    /// one used.
    #[serde(default)]
    pub settings: Option<SettingsParam>,
    /// `{mode: rules}` (the default): the middle of the window, or its one set end;
    /// `{mode: value, value}`: a typed length or time, whose unit is the unit tuned in;
    /// `{mode: member, kind, id}`: another member's current figure. The window bounds
    /// each.
    #[serde(default)]
    pub aim: Option<TuningAim>,
    /// Tunes for this one member only (`{kind, id}`), which must run through the Track.
    #[serde(default)]
    pub member: Option<Member>,
    /// The new pattern's UUID; a new one when left out.
    #[serde(default)]
    pub uuid: Option<Uuid>,
    /// `true` (the default) stops at the aim: no fold is added once it is reached, and
    /// the last is made shallower to land on it. `false` fills the whole stretch, past
    /// the aim, to fill a space by hand (the Tuning Tool's `pcb.tuning.clip_to_aim` off).
    #[serde(default = "yes")]
    pub clip_to_aim: bool,
    /// `true` tunes a pair member's Track alone against its partner, to fix skew: the aim
    /// is the partner's Signal Length (its delay where `skew.max` is a time) and the window
    /// `skew.max` either side; the longer Track is refused. `false` (the default) folds
    /// both Tracks as one body where `from` is on a coupled stretch of a pair, and tunes
    /// the pair's average.
    #[serde(default)]
    pub one_track: bool,
}

fn yes() -> bool {
    true
}

/// What `pcb.tuning.add` returns. Figures are tagged `length` (nm) or `delay` (fs), the
/// unit the rules tune in.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Tuned {
    /// The new pattern.
    pub uuid: Uuid,
    /// Its segments in order along the path.
    pub segments: Vec<Uuid>,
    /// On a pair, the partner Net's segments in order along its path; left out on one
    /// Track.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partner_segments: Option<Vec<Uuid>>,
    /// The member the figures are for: the narrowed one, else the first through the Track
    /// that a rule or group covers.
    pub member: Member,
    pub name: String,
    /// The member's Signal Length or delay with the pattern.
    pub reached: Measurement,
    /// What it aimed at.
    pub aim: Measurement,
    /// How far short of the aim it ended; left out when it reached it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shortfall: Option<Measurement>,
    /// The lowest figure the rules and groups allow; left out where none sets one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<Measurement>,
    /// The highest; left out where none sets one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<Measurement>,
    /// The typed or member aim lay outside the window and was brought inside it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub clipped: bool,
}

/// The settings of `shape` as `given`, with the value `base` has for each one left out, or
/// the shipped one where `base` is another shape's. `clearance` is the Net's own: `space` is
/// never under it.
fn settings(
    shape: TuningShape,
    given: Option<SettingsParam>,
    clearance: Nm,
    base: Option<TuningSettings>,
) -> Result<TuningSettings, CommandError> {
    let given = given.unwrap_or_default();
    let named = [
        (
            "corner_style",
            given.corner_style.is_some(),
            [true, true, false],
        ),
        ("amplitude", given.amplitude.is_some(), [true, false, false]),
        ("space", given.space.is_some(), [true, true, false]),
        ("miter", given.miter.is_some(), [true, true, false]),
        (
            "single_side",
            given.single_side.is_some(),
            [true, true, true],
        ),
        (
            "tooth_width",
            given.tooth_width.is_some(),
            [false, false, true],
        ),
        ("height", given.height.is_some(), [false, false, true]),
        ("angle", given.angle.is_some(), [false, false, true]),
        ("min_joint", given.min_joint.is_some(), [false, false, true]),
        (
            "fixed_size",
            given.fixed_size.is_some(),
            [false, false, true],
        ),
    ];
    let column = TuningShape::ALL
        .iter()
        .position(|s| *s == shape)
        .unwrap_or(0);
    if let Some((name, ..)) = named.iter().find(|(_, set, of)| *set && !of[column]) {
        let why = match (shape, *name) {
            (TuningShape::Trombone, "amplitude") => {
                "a trombone has no amplitude: its extent is its outline".to_owned()
            }
            _ => format!("`{name}` is not a {} setting", shape.name()),
        };
        return Err(CommandError::invalid_params(
            &format!("/settings/{name}"),
            why,
        ));
    }
    let space = |shipped: Nm| match given.space {
        Some(space) if space.nm() < clearance => Err(CommandError::invalid_params(
            "/settings/space",
            format!(
                "the space is under the Net's own clearance of {}: two switchbacks would \
                 sit closer than a Track of another Net could",
                show(clearance.0, false)
            ),
        )),
        Some(space) => Ok(space.nm()),
        None => Ok(shipped.max(clearance)),
    };
    let reach = |given: Option<AmplitudeParam>, shipped: Amplitude| {
        let given = given.unwrap_or_default();
        Amplitude {
            max: given.max.map_or(shipped.max, Length::nm),
            min: given.min.map_or(shipped.min, Length::nm),
        }
    };
    let out = match shape {
        TuningShape::Accordion => {
            let shipped = match base {
                Some(TuningSettings::Accordion(base)) => base,
                _ => AccordionSettings::SHIPPED,
            };
            TuningSettings::Accordion(AccordionSettings {
                corner_style: given.corner_style.unwrap_or(shipped.corner_style),
                amplitude: reach(given.amplitude, shipped.amplitude),
                space: space(shipped.space)?,
                miter: given.miter.unwrap_or(shipped.miter),
                single_side: given.single_side.unwrap_or(shipped.single_side),
            })
        }
        TuningShape::Trombone => {
            let shipped = match base {
                Some(TuningSettings::Trombone(base)) => base,
                _ => TromboneSettings::SHIPPED,
            };
            TuningSettings::Trombone(TromboneSettings {
                corner_style: given.corner_style.unwrap_or(shipped.corner_style),
                space: space(shipped.space)?,
                miter: given.miter.unwrap_or(shipped.miter),
                single_side: given.single_side.unwrap_or(shipped.single_side),
            })
        }
        TuningShape::Sawtooth => {
            let shipped = match base {
                Some(TuningSettings::Sawtooth(base)) => base,
                _ => SawtoothSettings::SHIPPED,
            };
            TuningSettings::Sawtooth(SawtoothSettings {
                tooth_width: given.tooth_width.map_or(shipped.tooth_width, Length::nm),
                height: reach(given.height, shipped.height),
                angle: given.angle.map_or(shipped.angle, Angle::millideg),
                min_joint: given.min_joint.map_or(shipped.min_joint, Length::nm),
                single_side: given.single_side.unwrap_or(shipped.single_side),
                fixed_size: given.fixed_size.unwrap_or(shipped.fixed_size),
            })
        }
    };
    if let Some(why) = out.problem() {
        return Err(CommandError::invalid_params("/settings", why));
    }
    Ok(out)
}

impl Command for Add {
    const META: Meta = Meta {
        id: "pcb.tuning.add",
        title: "Add Tuning Pattern",
        description: "Places a Tuning Pattern on the stretch `from`–`to`: an `accordion` of \
                      switchbacks on one straight Track, a `trombone` of long folded runs or \
                      a `sawtooth` of small teeth along the route from the Track, round \
                      corners. It lengthens every measured member whose route runs through \
                      the Track toward its aim (the middle of the window its `length` \
                      records and Matched Groups leave, a typed value, or another member's \
                      figure). It never pushes: a fold or tooth lowers to clear what is in \
                      the way, down to its minimum, a trombone's runs shorten, and a stretch \
                      where even that won't fit stays straight. It stops at the aim, making \
                      the last fold shallower, unless `clip_to_aim` is false, when it fills \
                      the whole stretch; a pattern that ends short is still placed. \
                      Returns the figure reached, the aim and any shortfall.",
        category: "pcb",
        icon: "track",
        kind: Kind::Edit,
    };
    type Params = AddParams;
    type Output = Tuned;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: AddParams) -> Result<Tuned, CommandError> {
        if let Some(uuid) = p.uuid
            && cx.project()?.object(uuid).is_some()
        {
            return Err(CommandError::invalid_params(
                "/uuid",
                "that UUID is already in use",
            ));
        }
        let given = p.settings;
        place(
            cx,
            Placing {
                track: p.track,
                from: p.from.point(),
                to: p.to.point(),
                settings: Wanted::Given(p.shape, given),
                aim: p.aim.unwrap_or_default(),
                member: p.member,
                target: if p.clip_to_aim {
                    Target::Aim
                } else {
                    Target::Fill
                },
                one_track: p.one_track,
                uuid: p.uuid,
                reach: None,
            },
        )
    }
}

/// The settings a pattern is placed with.
#[derive(Clone, Copy)]
enum Wanted {
    /// As typed, the shipped value for each left out.
    Given(TuningShape, Option<SettingsParam>),
    /// A placed pattern's, its space no less than the Net's clearance is now.
    Kept(TuningSettings),
}

/// How much a pattern adds.
#[derive(Clone, Copy)]
enum Target {
    /// Up to its aim.
    Aim,
    /// The whole stretch, past the aim (`clip_to_aim` off).
    Fill,
    /// Up to its aim, or so much copper, nm, where that can't be worked out: a pattern slid
    /// or made again after its rule went keeps the length it added.
    Kept(f64),
}

/// A pattern to place.
struct Placing {
    /// The straight Track `from` is on.
    track: Uuid,
    from: Point,
    to: Point,
    settings: Wanted,
    aim: TuningAim,
    member: Option<Member>,
    target: Target,
    one_track: bool,
    /// Its UUID; a new one when left out.
    uuid: Option<Uuid>,
    /// The furthest a trombone's runs may go from the route, to the copper's edge, nm: its
    /// outline where that is given; as far as they need otherwise.
    reach: Option<f64>,
}

/// An aim of `added` nm more copper than the member `narrow` (or Net `net`) has now, for a
/// pattern whose own aim can't be worked out.
fn kept_aim(
    pcb: &PcbDocument,
    meter: &Meter<'_>,
    net: Uuid,
    narrow: Option<Member>,
    added: f64,
) -> Aimed {
    let own = Member {
        kind: MemberKind::Net,
        id: net,
    };
    let member = narrow.unwrap_or(own);
    let lengths = meter.member(member);
    let current = (lengths.as_ref())
        .and_then(|l| figure(l, false))
        .unwrap_or(0);
    let name = pcb.net(net).map(|n| n.name.clone()).unwrap_or_default();
    Aimed {
        member,
        estimated: lengths.as_ref().is_some_and(|l| l.incomplete),
        name: lengths.map_or(name, |l| l.name),
        time: false,
        current,
        aim: current + added.round() as i64,
        min: None,
        max: None,
        clipped: false,
        grow: added,
        share: 1.0,
    }
}

/// Places a pattern on the board as it is in this edit.
fn place(cx: &mut Context<'_>, p: Placing) -> Result<Tuned, CommandError> {
    let copper = board_copper(cx)?;
    let pcb = pcb(cx)?;
    let document = pcb.uuid;
    let track = pcb
        .track(p.track)
        .ok_or_else(|| {
            CommandError::invalid_params("/track", format!("no Track has UUID {}", p.track))
        })?
        .clone();
    if let Some(other) = pcb.pattern_of_track(track.uuid) {
        return Err(CommandError::rejected(format!(
            "the Track is a segment of Tuning Pattern {}: patterns can't overlap",
            other.uuid
        )));
    }
    if track.locked {
        return Err(CommandError::rejected(
            "the Track is locked: a locked Track can't be tuned",
        ));
    }
    let Some(net) = track.net else {
        return Err(CommandError::rejected(
            "the Track is on no Net, so nothing measures it",
        ));
    };
    let shape = match p.settings {
        Wanted::Given(shape, _) => shape,
        Wanted::Kept(settings) => settings.shape(),
    };
    let corners = shape.follows_corners();
    // A click on a coupled stretch of a pair folds both Tracks as one body, unless One
    // Track is on.
    let body = match track.geometry {
        TrackGeometry::Line { from, to } if !p.one_track => {
            let (at, _) = on_track(p.from, (from, to), track.width, "/from")?;
            Body::find(pcb, &copper, &track, at)?.map(|b| (b, at))
        }
        _ => None,
    };
    let clearance = crate::tuning::least_space(pcb, net, track.layer, p.from);
    let settings = match p.settings {
        Wanted::Given(shape, given) => settings(shape, given, clearance, None)?,
        Wanted::Kept(kept) => settings(shape, None, clearance, Some(kept))?,
    };
    // One Meter for the member check and the aim: each Net is read once.
    let meter = Meter::new(pcb, &copper);
    if let Some(member) = p.member
        && meter.member(member).is_none()
    {
        return Err(CommandError::invalid_params(
            "/member",
            format!("no {} has UUID {}", member.kind.title(), member.id),
        ));
    }
    let aim_mode = p.aim;
    // The aim, or what stands in for one that can't be worked out.
    let or_kept = |aimed: Result<Aimed, CommandError>| match (aimed, p.target) {
        (Err(_), Target::Kept(added)) => Ok(kept_aim(pcb, &meter, net, p.member, added)),
        (aimed, _) => aimed,
    };
    let (mut prepared, aimed) = match &body {
        Some((body, at)) => {
            let walk = body.walk(pcb, &copper, &track, (body.across(*at), p.to), corners)?;
            let prepared = Prepared::body(pcb, &copper, &track, body, walk, settings)?;
            let partner = prepared
                .body
                .as_ref()
                .map(|b| b.partner_track.clone())
                .expect("a body plan");
            let aimed = or_kept(aim_body(pcb, &meter, &track, &partner, &aim_mode, p.member))?;
            (prepared, aimed)
        }
        None => {
            let stretch = whole_stretch(pcb, &copper, &track, (p.from, p.to), corners)?;
            let prepared = Prepared::new(pcb, &copper, &track, stretch, settings)?;
            let aimed = or_kept(if p.one_track {
                skew(pcb, &meter, &track, &aim_mode, p.member)
            } else {
                aim(pcb, &meter, &track, &aim_mode, p.member)
            })?;
            (prepared, aimed)
        }
    };
    prepared.limit = p.reach;
    // What the Track's figure gains per nm of copper: 1 in length, its speed in time.
    let walk = &prepared.walk;
    let gain = if aimed.time {
        let mid = pt(walk.at(walk.length / 2.0));
        meter
            .track_speed(net, track.layer, mid)
            .filter(|s| *s > 0.0)
            .ok_or_else(|| {
                CommandError::rejected(
                    "the delay per length of this Track can't be worked out, so it \
                     can't be tuned in time",
                )
            })?
    } else {
        1.0
    };
    let target = match p.target {
        Target::Aim | Target::Kept(_) => aimed.grow / gain,
        Target::Fill => f64::INFINITY,
    };
    let laid = prepared.lay(pcb, &copper, &track, target)?;
    drop(meter);
    let own_rows = rows(cx, &prepared.stretch, &laid.segments);
    let partner_rows = match (&prepared.body, &laid.partner) {
        (Some(body), Some(segments)) => Some((body, rows(cx, &body.partner, segments))),
        _ => None,
    };
    let uuid = p.uuid.unwrap_or_else(|| cx.new_id());
    let pattern = TuningPattern {
        uuid,
        net,
        layer: track.layer,
        shape,
        // A body may lay its corners wider than asked (`pair::body_settings`).
        settings: prepared.settings,
        aim: aim_mode,
        member: p.member,
        one_track: p.one_track,
        outline: laid.outline,
        path: prepared.stretch.path.clone(),
        segments: own_rows.ids.clone(),
        partner: partner_rows.as_ref().map(|(body, rows)| PatternPartner {
            net: body.partner_track.net.unwrap_or(net),
            path: body.partner.path.clone(),
            segments: rows.ids.clone(),
        }),
        locked: false,
    };
    let tx = cx.tx()?;
    own_rows.write(tx, document, &prepared.stretch)?;
    if let Some((body, rows)) = &partner_rows {
        rows.write(tx, document, &body.partner)?;
    }
    tx.insert(Object::TuningPattern(InDocument::new(document, pattern)))?;
    // The figure reached, measured on the board as it now is. The Project's carried
    // copper index catches up with this edit alone; with this Command's handle on it
    // let go first, it does so in place rather than on a copy (on a large board,
    // copying the index was most of the commit), and whatever reads the copper after
    // the commit finds it up to date.
    drop(copper);
    let copper = board_copper(cx)?;
    let pcb = super::pcb(cx)?;
    let after_meter = Meter::new(pcb, &copper);
    let predicted = aimed.current + (laid.extra * gain * aimed.share).round() as i64;
    let reached = after_meter
        .member(aimed.member)
        .and_then(|l| figure(&l, aimed.time))
        .unwrap_or(predicted);
    // Short of the aim as measured is a shortfall, even where the fill thought it
    // landed (more than a micrometre short): the figure the gauge shows is the truth.
    let slack = (MEASURED_SLACK * gain * aimed.share).max(1.0);
    let short = aimed.aim - reached;
    let shortfall =
        (short > 0 && (!laid.reached || short as f64 > slack)).then(|| aimed.tagged(short));
    Ok(Tuned {
        uuid,
        segments: own_rows.ids,
        partner_segments: partner_rows.map(|(_, rows)| rows.ids),
        member: aimed.member,
        name: aimed.name.clone(),
        reached: aimed.tagged(reached),
        aim: aimed.tagged(aimed.aim),
        shortfall,
        min: aimed.min.map(|v| aimed.tagged(v)),
        max: aimed.max.map(|v| aimed.tagged(v)),
        clipped: aimed.clipped,
    })
}

/// The rows a stretch's Tracks become with a pattern's `segments` (from `from` to `to`).
/// Each Track keeps its UUID: the first on its piece before the pattern, or else on the
/// pattern's first segment; a whole Track inside on the segment at its place along the
/// path; the last on the segment at its place, its piece after the pattern taking a new
/// one. Deleting the pattern gives the Tracks back as they were.
struct Rows {
    ids: Vec<Uuid>,
    segments: Vec<TrackGeometry>,
    after_id: Option<Uuid>,
}

fn rows(cx: &mut Context<'_>, stretch: &Stretch, segments: &[TrackGeometry]) -> Rows {
    let segments: Vec<TrackGeometry> = if stretch.forward {
        segments.to_vec()
    } else {
        segments.iter().rev().map(reversed).collect()
    };
    let mut ids: Vec<Option<Uuid>> = vec![None; segments.len()];
    for (i, link) in stretch.links.iter().enumerate() {
        if i == 0 && stretch.before.is_some() {
            continue;
        }
        if let Some(slot) = ids.get_mut(i) {
            *slot = Some(link.track.uuid);
        }
    }
    let ids: Vec<Uuid> = ids
        .into_iter()
        .map(|id| id.unwrap_or_else(|| cx.new_id()))
        .collect();
    let after_id = stretch.after.map(|_| cx.new_id());
    Rows {
        ids,
        segments,
        after_id,
    }
}

impl Rows {
    /// Writes the rows over `stretch`'s Tracks.
    fn write(
        &self,
        tx: &mut reda_model::Transaction<'_>,
        document: Uuid,
        stretch: &Stretch,
    ) -> Result<(), CommandError> {
        let own = stretch.tracks();
        let first = &stretch.links[0].track;
        let piece = |uuid: Uuid, geometry: TrackGeometry| Track {
            uuid,
            geometry,
            ..first.clone()
        };
        let kept: BTreeSet<Uuid> = self
            .ids
            .iter()
            .copied()
            .chain(stretch.before.map(|_| first.uuid))
            .collect();
        for link in &stretch.links {
            if !kept.contains(&link.track.uuid) {
                tx.remove(link.track.uuid)?;
            }
        }
        if let Some(g) = stretch.before {
            tx.replace(Object::Track(InDocument::new(
                document,
                piece(first.uuid, g),
            )))?;
        }
        for (id, g) in self.ids.iter().zip(&self.segments) {
            let row = Object::Track(InDocument::new(document, piece(*id, *g)));
            if own.contains(id) {
                tx.replace(row)?;
            } else {
                tx.insert(row)?;
            }
        }
        if let (Some(id), Some(g)) = (self.after_id, stretch.after) {
            tx.insert(Object::Track(InDocument::new(document, piece(id, g))))?;
        }
        Ok(())
    }
}

/// How far short of the aim a figure measured on the board may be, nm of copper, before a
/// pattern whose fill landed reports a shortfall anyway: rounding to the nanometre only.
const MEASURED_SLACK: f64 = 1_000.0;

struct Delete;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteParams {
    /// The Tuning Patterns to delete.
    pub patterns: Vec<Uuid>,
    /// Deletes locked patterns too; without it they are refused.
    #[serde(default)]
    pub include_locked: bool,
}

/// What `pcb.tuning.delete` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Deleted {
    /// The patterns deleted, sorted.
    pub deleted: Vec<Uuid>,
    /// The Tracks that hold each one's straight path again, in that order.
    pub tracks: Vec<Uuid>,
}

/// The one plain Track of `net` on `layer`, besides `except`, that ends (`at_end`) or
/// starts at `p` and runs straight on from `along`, with nothing else joined there.
fn straight_on(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    template: &Track,
    p: Point,
    along: (Point, Point),
    at_end: bool,
    except: &BTreeSet<Uuid>,
) -> Option<Track> {
    let mut at_p = pcb.tracks().filter(|t| {
        !except.contains(&t.uuid) && t.layer == template.layer && {
            let (a, b) = t.geometry.ends();
            a == p || b == p
        }
    });
    let one = at_p.next()?.clone();
    if at_p.next().is_some() {
        return None;
    }
    let joined_by_more = copper.items_at(template.layer, p).into_iter().any(|i| {
        matches!(
            i,
            Item::Pad { .. } | Item::FreePad { .. } | Item::Via { .. }
        )
    });
    let TrackGeometry::Line { from, to } = one.geometry else {
        return None;
    };
    let ends_here = if at_end { to == p } else { from == p };
    let same = one.net == template.net
        && one.width == template.width
        && one.locked == template.locked
        && one.teardrop == template.teardrop;
    if joined_by_more || !ends_here || !same {
        return None;
    }
    // Straight on: `p` lies on the line from the other end of `along` to the far end,
    // between them. Measured across the whole, not along a short `along` whose rounded
    // end would tilt it.
    let (a, b) = along;
    let near = if a == p { b } else { a };
    let far = if at_end { from } else { to };
    let (ux, uy) = ((far.x.0 - near.x.0) as f64, (far.y.0 - near.y.0) as f64);
    let len = ux.hypot(uy);
    if len == 0.0 {
        return None;
    }
    let (wx, wy) = ((p.x.0 - near.x.0) as f64, (p.y.0 - near.y.0) as f64);
    let off = (ux * wy - uy * wx).abs() / len;
    let between = (0.0..len * len).contains(&(ux * wx + uy * wy)) && p != near;
    (off <= 2.0 && between).then_some(one)
}

/// The straight path of one Net a pattern replaced, put back: each piece takes the UUID
/// of the segment at its place along the path (`fresh` past them), merged with the
/// straight Track it joins on either side. Its rows, and the Tracks merged in that go.
struct Restored {
    rows: Vec<Track>,
    removed: Vec<Uuid>,
}

fn restore(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    path: &[TrackGeometry],
    segments: &[Uuid],
    fresh: &[Uuid],
    gone: &BTreeSet<Uuid>,
) -> Result<Restored, CommandError> {
    let first = segments[0];
    let template = pcb
        .track(first)
        .cloned()
        .ok_or_else(|| CommandError::rejected("the pattern's first segment is missing"))?;
    let mut removed: Vec<Uuid> = Vec::new();
    let n = path.len();
    let mut rows: Vec<Track> = path
        .iter()
        .enumerate()
        .map(|(k, g)| Track {
            uuid: segments
                .get(k)
                .copied()
                .unwrap_or_else(|| fresh[k - segments.len()]),
            geometry: *g,
            ..template.clone()
        })
        .collect();
    // The end of an end piece that is not joined to the next piece in.
    let outer = |k: usize, inner: Option<usize>, at_start: bool| {
        let (a, b) = path[k].ends();
        match inner {
            None => {
                if at_start {
                    a
                } else {
                    b
                }
            }
            Some(j) => {
                let (c, d) = path[j].ends();
                if a == c || a == d { b } else { a }
            }
        }
    };
    let inner = |k: usize| (n > 1).then(|| if k == 0 { 1 } else { n - 2 });
    // At the start the neighbour's Track takes the piece over; at the end the piece takes
    // the neighbour over.
    for (k, at_start) in [(0, true), (n - 1, false)] {
        let row = &rows[k];
        let TrackGeometry::Line { from, to } = row.geometry else {
            continue;
        };
        let p = outer(k, inner(k), at_start);
        let at_from = p == from;
        let Some(other) = straight_on(pcb, copper, &template, p, (from, to), at_from, gone) else {
            continue;
        };
        let (oa, ob) = other.geometry.ends();
        let geometry = if at_from {
            TrackGeometry::Line { from: oa, to }
        } else {
            TrackGeometry::Line { from, to: ob }
        };
        if at_start {
            rows[k] = Track { geometry, ..other };
        } else {
            rows[k].geometry = geometry;
            removed.push(other.uuid);
        }
    }
    Ok(Restored { rows, removed })
}

/// A pattern taken off the board, its straight path put back.
struct Lifted {
    pattern: TuningPattern,
    /// Every Track it changed or took away, as it was, its own segments among them.
    before: Vec<Track>,
    /// The Tracks of its straight path, its own first and then its partner's.
    rows: Vec<Track>,
}

/// Takes `uuid` off the board and puts back the straight path it replaced.
fn lift(cx: &mut Context<'_>, copper: &crate::Copper, uuid: Uuid) -> Result<Lifted, CommandError> {
    let pattern = find(pcb(cx)?, uuid, "/patterns")?.clone();
    // A UUID for each piece past the pattern's segments, which is rare.
    let mut fresh = |path: &[TrackGeometry], segments: &[Uuid]| -> Vec<Uuid> {
        (0..path.len().saturating_sub(segments.len()))
            .map(|_| cx.new_id())
            .collect()
    };
    let own_fresh = fresh(&pattern.path, &pattern.segments);
    let partner_fresh = (pattern.partner.as_ref()).map(|q| fresh(&q.path, &q.segments));
    let pcb = pcb(cx)?;
    let document = pcb.uuid;
    let gone: BTreeSet<Uuid> = pattern.all_segments().copied().collect();
    let mut put = restore(
        pcb,
        copper,
        &pattern.path,
        &pattern.segments,
        &own_fresh,
        &gone,
    )?;
    if let (Some(q), Some(fresh)) = (&pattern.partner, &partner_fresh) {
        let more = restore(pcb, copper, &q.path, &q.segments, fresh, &gone)?;
        put.rows.extend(more.rows);
        put.removed.extend(more.removed);
    }
    let touched: BTreeSet<Uuid> = (gone.iter().copied())
        .chain(put.removed.iter().copied())
        .chain(put.rows.iter().map(|t| t.uuid))
        .collect();
    let before = (touched.iter())
        .filter_map(|t| pcb.track(*t).cloned())
        .collect();
    let tx = cx.tx()?;
    tx.remove(pattern.uuid)?;
    for uuid in gone.iter().chain(&put.removed) {
        tx.remove(*uuid)?;
    }
    for row in &put.rows {
        put_track(tx, document, row.clone())?;
    }
    Ok(Lifted {
        pattern,
        before,
        rows: put.rows,
    })
}

/// Writes `track`, whether or not it is on the board.
fn put_track(
    tx: &mut reda_model::Transaction<'_>,
    document: Uuid,
    track: Track,
) -> Result<(), CommandError> {
    let there = tx.project().object(track.uuid).is_some();
    let row = Object::Track(InDocument::new(document, track));
    if there {
        tx.replace(row)?;
    } else {
        tx.insert(row)?;
    }
    Ok(())
}

impl Lifted {
    /// Puts the pattern back as it was, where its straight path is as [`lift`] left it.
    fn put_back(self, cx: &mut Context<'_>) -> Result<(), CommandError> {
        let document = pcb(cx)?.uuid;
        let tx = cx.tx()?;
        let was: BTreeSet<Uuid> = self.before.iter().map(|t| t.uuid).collect();
        for row in self.rows.iter().filter(|t| !was.contains(&t.uuid)) {
            tx.remove(row.uuid)?;
        }
        for track in self.before {
            put_track(tx, document, track)?;
        }
        tx.insert(Object::TuningPattern(InDocument::new(
            document,
            self.pattern,
        )))?;
        Ok(())
    }

    /// The copper the pattern added, nm; a pair's average.
    fn added(&self) -> f64 {
        let segments: f64 = (self.pattern.all_segments())
            .filter_map(|s| self.before.iter().find(|t| t.uuid == *s))
            .map(|t| t.geometry.length())
            .sum();
        let partner = self.pattern.partner.as_ref();
        let path: f64 = (self.pattern.path.iter())
            .chain(partner.iter().flat_map(|q| &q.path))
            .map(TrackGeometry::length)
            .sum();
        (segments - path) / if partner.is_some() { 2.0 } else { 1.0 }
    }
}

impl Command for Delete {
    const META: Meta = Meta {
        id: "pcb.tuning.delete",
        title: "Delete Tuning Pattern",
        description: "Deletes Tuning Patterns and puts back the straight path each replaced \
                      as one segment, merged with the straight Tracks it joins on either \
                      side, so the Track is left as it was before tuning.",
        category: "pcb",
        icon: "delete",
        kind: Kind::Edit,
    };
    type Params = DeleteParams;
    type Output = Deleted;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: DeleteParams) -> Result<Deleted, CommandError> {
        let copper = board_copper(cx)?;
        let mut deleted = p.patterns.clone();
        {
            let pcb = pcb(cx)?;
            for (i, &uuid) in p.patterns.iter().enumerate() {
                find(pcb, uuid, &format!("/patterns/{i}"))?;
            }
            crate::lock::refuse(pcb, p.patterns.iter().copied(), p.include_locked, "delete")?;
        }
        deleted.sort();
        deleted.dedup();
        let mut tracks = Vec::new();
        for uuid in &deleted {
            let lifted = lift(cx, &copper, *uuid)?;
            tracks.extend(lifted.rows.iter().map(|t| t.uuid));
        }
        Ok(Deleted { deleted, tracks })
    }
}

struct List;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListParams {
    /// Only the patterns of this Net (those on it), Differential Pair (those on either of
    /// its Nets) or Signal Path (those on its route); every pattern when left out.
    #[serde(default)]
    pub owner: Option<Uuid>,
}

/// What `pcb.tuning.list` returns.
#[derive(Serialize, JsonSchema)]
pub struct ListResult {
    /// The patterns, by the name of the Net each sits on.
    pub patterns: Vec<crate::tuning::list::PatternRow>,
}

impl Command for List {
    const META: Meta = Meta {
        id: "pcb.tuning.list",
        title: "List Tuning Patterns",
        description: "Every Tuning Pattern, or those of one `owner` (a Net, a Differential \
                      Pair or a Signal Path), as the Board navigator lists them under what \
                      they tune: its id, shape, settings, Layer, the Net it sits on and the \
                      pair that Net is in, what it adds (a length in nm, or a delay in whole \
                      fs where it tunes in time), its aim as set, the member it is narrowed \
                      to, whether it is locked and the Signal Paths whose route it is on.",
        category: "pcb",
        icon: "track",
        kind: Kind::Query,
    };
    type Params = ListParams;
    type Output = ListResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: ListParams) -> Result<ListResult, CommandError> {
        let pcb = pcb(cx)?;
        let copper = board_copper(cx)?;
        let meter = Meter::new(pcb, &copper);
        let all = crate::tuning::list::patterns(pcb, &meter);
        let patterns = match p.owner {
            None => all,
            Some(owner) => crate::tuning::list::of_owner(pcb, &all, owner).ok_or_else(|| {
                CommandError::invalid_params(
                    "/owner",
                    format!("no Net, Differential Pair or Signal Path has UUID {owner}"),
                )
            })?,
        };
        Ok(ListResult { patterns })
    }
}
