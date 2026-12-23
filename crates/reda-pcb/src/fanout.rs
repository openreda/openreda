//! Fanout: a short Track and a Via on each surface-mount Pad,
//! so the Pad can be reached on other Layers. Nothing is stored: a fanout is ordinary
//! copper, recognised as the Track run from a Pad up to and including its first Via.
//!
//! - [`plan`] works out what `pcb.fanout.add` places and `pcb.fanout.preview` shows: per
//!   Pad, the Track and Via, or the reason it is skipped. It changes nothing.
//! - The Track's width and the Via Type and size are what the Track Tool starts with for
//!   the Net on the Pad's Layer, from the rules where the copper goes and never from the
//!   Net's routing memory ([`crate::route::width::start_width_in`],
//!   [`crate::route::first_via`], [`crate::route::memory::via_start_in`]).
//! - The style is settled per Footprint from its Pad layout ([`layout`]): `auto` picks
//!   `bga` for a grid, `rows` for Pads in rows and small parts, and a Via under any other
//!   Pad it fits in.
//! - Pads are tried in order, each against the board and the fanouts placed before it,
//!   with the Track Tool's own checks; a fanout that would break one is skipped as
//!   `no_room`. Fanout never pushes. The result is then run through DRC, so nothing that
//!   fails a check is placed ([`verify`]). Both run on a scratch board that holds only
//!   the copper round the fanouts ([`scratch`]), so a run costs what it touches.
//! - [`remove`] finds the fanouts `pcb.fanout.remove` deletes.

mod layout;
mod remove;
mod rows;
mod scratch;
mod verify;

pub use remove::{Kept, Removal, removals};
pub use scratch::Extent;

use std::collections::{BTreeMap, BTreeSet};

use reda_command::Fonts;
use reda_model::geom::{Bounds, Nm, Point};
use reda_model::{
    InDocument, Object, PadKind, PadRef, PcbDocument, Project, Track, TrackGeometry, Uuid, Via,
    ViaType,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::copper::{Copper, Item};
use crate::placed::{PlacedPad, placed_pads};
use crate::route::{self, RouteVia};
use crate::rules::place::Areas;
use layout::{Layout, Pick};

/// Which Nets a run fans out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetsFilter {
    #[default]
    All,
    /// Nets a Power Port names, and Nets with a Zone.
    Power,
    /// Every other Net.
    Signal,
}

/// How a Pad is fanned out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    /// Picked per Footprint from its Pad layout: `bga` for a grid, `rows` `out` for fewer
    /// than five Pads, `rows` `alternating` for Pads in rows along two or four sides, and
    /// a Via under any other Pad it fits inside.
    #[default]
    Auto,
    /// A Track out of the Pad to a Via beside it, relative to the Footprint's body.
    Rows,
    /// A quadrant dog-bone: a diagonal Track to a Via centred in the gap between four Pads
    /// of the grid.
    Bga,
    /// The Via at the Pad's centre, with no Track.
    UnderPad,
}

/// Which way `rows` goes from each Pad, relative to the Footprint's body.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Out,
    In,
    /// The first half of each row out, the rest in.
    OutThenIn,
    /// The first half of each row in, the rest out.
    InThenOut,
    /// Every other Pad of a row out, starting with the first.
    #[default]
    Alternating,
}

/// From the end of the Pad to the Via's centre.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Distance {
    /// The closest the rules allow: the Via's land keeps the Net's clearance from the Pad.
    #[default]
    Minimum,
    Typed(Nm),
}

/// The settings of the `rows` style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowsSettings {
    pub direction: Direction,
    pub distance: Distance,
    /// Alternate a short and a long distance along a row. It turns on by itself for the
    /// Vias on one side of a row that would not fit side by side.
    pub stagger: bool,
}

/// Which diagonal the `bga` style takes from each Pad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BgaDirection {
    /// Out of the grid: each quadrant towards its own corner.
    #[default]
    AwayFromCenter,
    /// Into the grid: each quadrant towards the centre.
    TowardCenter,
    /// Up and right for every Pad, as the board is drawn (north is up). On a Footprint
    /// turned off the right angles, the grid's diagonal nearest it, as for each diagonal.
    NorthEast,
    /// Down and right for every Pad, as the board is drawn.
    SouthEast,
    /// Down and left for every Pad, as the board is drawn.
    SouthWest,
    /// Up and left for every Pad, as the board is drawn.
    NorthWest,
}

/// The settings of the `bga` style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BgaSettings {
    pub direction: BgaDirection,
    /// Leave the outer two rows of the grid without a fanout: they can be routed on the
    /// surface.
    pub skip_outer_rows: bool,
}

impl Default for BgaSettings {
    fn default() -> Self {
        BgaSettings {
            direction: BgaDirection::default(),
            skip_outer_rows: true,
        }
    }
}

/// What a run is asked to do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub nets: NetsFilter,
    pub style: Style,
    pub rows: RowsSettings,
    pub bga: BgaSettings,
    /// The Via Type for every Pad; `None` is the one the Track Tool would start with for
    /// each Net.
    pub via_type: Option<Uuid>,
}

/// Why a Pad was not fanned out.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    NoNet,
    /// A Track or a Via is already attached to it.
    CopperAttached,
    /// Its Net is not one the Nets filter takes.
    FilteredOut,
    /// Its fanout would break a rule, or has no way to go.
    NoRoom,
    /// One of the grid's outer two rows, which `bga` leaves for routing on the surface.
    OuterRows,
}

/// A Pad skipped, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Skipped {
    pub pad: PadRef,
    pub reason: Reason,
}

/// One Pad's fanout as planned: the objects to place, under UUIDs of their own that
/// `pcb.fanout.add` replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fanned {
    pub pad: PadRef,
    pub track: Option<Track>,
    pub via: Via,
    /// The Via Type it is.
    pub via_type: Uuid,
}

/// What a run places and skips, in the order the Pads were given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub fanned: Vec<Fanned>,
    pub skipped: Vec<Skipped>,
}

/// Why a run is refused as a whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// No Via Type has this UUID.
    NoViaType(Uuid),
    /// The named Via Type does not start on the Layer of this Pad.
    ViaTypeOffLayer { via_type: Uuid, pad: PadRef },
}

/// A Footprint's Pad layout, as `auto` reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PadLayout {
    /// A grid of this many rows and columns: `bga`.
    Grid { rows: u32, columns: u32 },
    /// Fewer than five surface-mount Pads: `rows` `out`.
    Few { pads: u32 },
    /// Pads in rows along two or four sides: `rows` `alternating`.
    Rows { sides: u32 },
    /// None of these: a Via under each Pad it fits inside.
    Other { pads: u32 },
}

/// The Pads `auto` gives one style and direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PickGroup {
    /// `bga`, `rows` or `under_pad`.
    pub style: Style,
    /// The `rows` direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    /// The Pads, in the order the targets give them.
    pub pads: Vec<Uuid>,
}

/// What `auto` picks for one Footprint of the targets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AutoPick {
    pub footprint: Uuid,
    pub layout: PadLayout,
    /// Its surface-mount target Pads by what each gets, in the order the first Pad of each
    /// comes.
    pub picks: Vec<PickGroup>,
}

/// What `auto` picks for each Footprint `pads` has surface-mount Pads of, whatever the
/// Pads are later skipped for: the Footprints and the groups in the order the Pads come.
pub fn auto_picks(pcb: &PcbDocument, pads: &[PadRef]) -> Vec<AutoPick> {
    let mut out: Vec<AutoPick> = Vec::new();
    let mut layouts: BTreeMap<Uuid, (Layout, BTreeMap<Uuid, Point>)> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for &pad in pads {
        if !seen.insert(pad) {
            continue;
        }
        let Some(instance) = pcb.footprint(pad.footprint) else {
            continue;
        };
        let (layout, smd) = layouts.entry(pad.footprint).or_insert_with(|| {
            let placed = placed_pads(pcb, instance);
            let anchors: Vec<Point> = placed.iter().map(|p| p.at).collect();
            let smd: Vec<(Uuid, Point)> = (placed.iter())
                .filter(|p| p.kind == PadKind::Smd)
                .map(|p| (p.pad, p.at))
                .collect();
            let layout = Layout::of(instance.rotation, &anchors, &smd);
            (layout, smd.into_iter().collect())
        });
        let Some(&at) = smd.get(&pad.pad) else {
            continue;
        };
        let (style, direction) = match layout.pick(Style::Auto, Direction::default(), pad.pad, at) {
            Pick::Rows(direction) => (Style::Rows, Some(direction)),
            Pick::Bga => (Style::Bga, None),
            Pick::UnderPad | Pick::FitUnderPad | Pick::None => (Style::UnderPad, None),
        };
        let index = match out.iter().position(|a| a.footprint == pad.footprint) {
            Some(i) => i,
            None => {
                out.push(AutoPick {
                    footprint: pad.footprint,
                    layout: layout.kind(),
                    picks: Vec::new(),
                });
                out.len() - 1
            }
        };
        let picks = &mut out[index].picks;
        match picks
            .iter_mut()
            .find(|g| g.style == style && g.direction == direction)
        {
            Some(group) => group.pads.push(pad.pad),
            None => picks.push(PickGroup {
                style,
                direction,
                pads: vec![pad.pad],
            }),
        }
    }
    out
}

/// One surface-mount Pad of the targets, as placed.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    pub pad: PadRef,
    pub placed: PlacedPad,
    /// Its copper Layer.
    pub layer: Uuid,
}

/// The surface-mount Pads among `pads`, in order and without repeats. Through-hole Pads
/// and Pads that are gone are left out.
pub(crate) fn targets(pcb: &PcbDocument, copper: &Copper, pads: &[PadRef]) -> Vec<Target> {
    let mut seen = BTreeSet::new();
    let mut placed: BTreeMap<Uuid, BTreeMap<Uuid, PlacedPad>> = BTreeMap::new();
    let mut out = Vec::new();
    for &pad in pads {
        if !seen.insert(pad) {
            continue;
        }
        let smd = placed.entry(pad.footprint).or_insert_with(|| {
            let pads = pcb.footprint(pad.footprint).map(|i| placed_pads(pcb, i));
            (pads.into_iter().flatten())
                .filter(|p| p.kind == PadKind::Smd)
                .map(|p| (p.pad, p))
                .collect()
        });
        let Some(placed) = smd.get(&pad.pad) else {
            continue;
        };
        let item = Item::Pad {
            footprint: pad.footprint,
            pad: pad.pad,
        };
        let Some((layer, _)) = copper.item_pieces(item).into_iter().next() else {
            continue;
        };
        out.push(Target {
            pad,
            placed: placed.clone(),
            layer,
        });
    }
    out
}

/// Whether a Via Type starts on `layer`: one end of its span is there.
pub fn starts_on(kind: &ViaType, layer: Uuid) -> bool {
    kind.from == layer || kind.to == layer
}

/// What `pcb.fanout.add` would place for `pads` with `settings`, and the Pads it would
/// skip. `fonts` are the installed fonts, for copper text.
pub fn plan(
    project: &Project,
    fonts: &Fonts,
    pads: &[PadRef],
    settings: &Settings,
) -> Result<Plan, Refusal> {
    plan_on(project, fonts, pads, settings, Extent::Neighbourhood)
}

/// [`plan`], placed and checked on `extent` of the board: [`Extent::Neighbourhood`] is
/// what [`plan`] does, [`Extent::WholeBoard`] the slow reference it must agree with.
pub fn plan_on(
    project: &Project,
    fonts: &Fonts,
    pads: &[PadRef],
    settings: &Settings,
    extent: Extent,
) -> Result<Plan, Refusal> {
    let Some(pcb) = project.pcb() else {
        return Ok(Plan::default());
    };
    let Some(copper) = Copper::of_with_fonts(project, fonts) else {
        return Ok(Plan::default());
    };
    let targets = targets(pcb, &copper, pads);
    if let Some(id) = settings.via_type {
        let kind = (pcb.stackup().via_types.iter())
            .find(|t| t.uuid == id)
            .ok_or(Refusal::NoViaType(id))?;
        if let Some(t) = targets.iter().find(|t| !starts_on(kind, t.layer)) {
            return Err(Refusal::ViaTypeOffLayer {
                via_type: id,
                pad: t.pad,
            });
        }
    }
    let power = crate::signal_path::power_nets(project, pcb);
    let mut plan = Plan::default();
    let mut tried = Vec::new();
    for target in &targets {
        let reason = match target.placed.net {
            None => Some(Reason::NoNet),
            Some(_) if attached(&copper, target.pad) => Some(Reason::CopperAttached),
            Some(net) if !wanted(settings.nets, power.contains(&net)) => Some(Reason::FilteredOut),
            Some(_) => None,
        };
        match reason {
            Some(reason) => plan.skipped.push(Skipped {
                pad: target.pad,
                reason,
            }),
            None => tried.push(target),
        }
    }
    let layouts = layouts(pcb, &tried);
    let mut going = Vec::new();
    for target in tried {
        let layout = &layouts[&target.pad.footprint];
        let (pad, at) = (target.pad.pad, target.placed.at);
        let pick = layout.pick(settings.style, settings.rows.direction, pad, at);
        let ring = layout.grid().and_then(|g| g.ring(pad));
        if pick == Pick::Bga && settings.bga.skip_outer_rows && ring.is_some_and(|r| r < 2) {
            plan.skipped.push(Skipped {
                pad: target.pad,
                reason: Reason::OuterRows,
            });
        } else {
            going.push((target, pick));
        }
    }
    let areas = Areas::all(pcb);
    let in_rows: Vec<(&Target, Direction)> = (going.iter())
        .filter_map(|(t, pick)| match pick {
            Pick::Rows(direction) => Some((*t, *direction)),
            _ => None,
        })
        .collect();
    let row_ways = rows::ways(pcb, &copper, &areas, &in_rows, settings, &layouts);
    let row_way: BTreeMap<PadRef, Option<Point>> =
        (in_rows.iter().map(|(t, _)| t.pad)).zip(row_ways).collect();
    let mut ids = ScratchIds::default();
    let candidates: Vec<(&Target, Option<Fanned>)> = (going.iter())
        .map(|(target, pick)| {
            let at = match pick {
                Pick::Rows(_) => row_way.get(&target.pad).copied().flatten(),
                Pick::Bga => (layouts[&target.pad.footprint].grid()).and_then(|g| {
                    g.via(
                        &layouts[&target.pad.footprint].body,
                        target.pad.pad,
                        settings.bga.direction,
                    )
                }),
                Pick::UnderPad | Pick::FitUnderPad => Some(target.placed.copper_center()),
                Pick::None => None,
            };
            let under = matches!(pick, Pick::UnderPad | Pick::FitUnderPad);
            let fanned = at.and_then(|at| {
                let (via, kind) = fanout_via(pcb, &areas, target, at, settings.via_type)?;
                if *pick == Pick::FitUnderPad && !fits(target, &via) {
                    return None;
                }
                let track = if under {
                    None
                } else {
                    Some(fanout_track(pcb, &copper, &areas, target, at)?)
                };
                Some(Fanned {
                    pad: target.pad,
                    track: track.map(|t| Track {
                        uuid: ids.next(),
                        ..t
                    }),
                    via: Via {
                        uuid: ids.next(),
                        ..via
                    },
                    via_type: kind,
                })
            });
            (*target, fanned)
        })
        .collect();
    let around = (candidates.iter())
        .filter_map(|(_, f)| f.as_ref().map(bounds))
        .reduce(Bounds::union);
    let nets: BTreeSet<Uuid> = (candidates.iter())
        .filter_map(|(_, f)| f.as_ref()?.via.net)
        .collect();
    let mut scratch = scratch::scratch(project, &copper, fonts, around, &nets, extent);
    drop(copper);
    let Some(before) = scratch.pcb().cloned() else {
        return Ok(Plan::default());
    };
    {
        let mut tx = scratch.transaction();
        for (target, fanned) in candidates {
            match fanned.filter(|f| clear(tx.project(), fonts, f)) {
                Some(fanned) => {
                    insert(&mut tx, pcb.uuid, &fanned);
                    plan.fanned.push(fanned);
                }
                None => plan.skipped.push(Skipped {
                    pad: target.pad,
                    reason: Reason::NoRoom,
                }),
            }
        }
        let failed = verify::failing(&before, &mut tx, fonts, &plan.fanned);
        for i in failed.iter().rev() {
            let fanned = plan.fanned.remove(*i);
            plan.skipped.push(Skipped {
                pad: fanned.pad,
                reason: Reason::NoRoom,
            });
        }
    }
    let order: Vec<PadRef> = targets.iter().map(|t| t.pad).collect();
    let rank = |pad: &PadRef| order.iter().position(|p| p == pad);
    plan.fanned.sort_by_key(|f| rank(&f.pad));
    plan.skipped.sort_by_key(|s| rank(&s.pad));
    Ok(plan)
}

/// The Pad layout of each Footprint `tried` has Pads of.
fn layouts(pcb: &PcbDocument, tried: &[&Target]) -> BTreeMap<Uuid, Layout> {
    let mut out = BTreeMap::new();
    for target in tried {
        let footprint = target.pad.footprint;
        if out.contains_key(&footprint) {
            continue;
        }
        let Some(instance) = pcb.footprint(footprint) else {
            continue;
        };
        let pads = placed_pads(pcb, instance);
        let anchors: Vec<Point> = pads.iter().map(|p| p.at).collect();
        let smd: Vec<(Uuid, Point)> = (pads.iter())
            .filter(|p| p.kind == PadKind::Smd)
            .map(|p| (p.pad, p.at))
            .collect();
        out.insert(footprint, Layout::of(instance.rotation, &anchors, &smd));
    }
    out
}

/// Whether a Via's land fits inside the Pad it sits under.
fn fits(target: &Target, via: &Via) -> bool {
    let land = via.diameter.on(via.span, target.layer);
    let outline = &target.placed.outline;
    land <= outline.width.min(outline.height)
}

/// A box round a planned fanout's copper.
fn bounds(fanned: &Fanned) -> Bounds {
    let d = &fanned.via.diameter;
    let largest = [Some(d.start), d.middle, d.end].into_iter().flatten().max();
    let via = Bounds::around(fanned.via.at, Nm(largest.unwrap_or(d.start).0 / 2));
    match &fanned.track {
        Some(track) => {
            let (from, to) = track.geometry.ends();
            let half = Nm(track.width.0 / 2);
            via.union(Bounds::around(from, half))
                .union(Bounds::around(to, half))
        }
        None => via,
    }
}

/// Whether a Track or a Via touches the Pad.
fn attached(copper: &Copper, pad: PadRef) -> bool {
    copper
        .contacts(Item::Pad {
            footprint: pad.footprint,
            pad: pad.pad,
        })
        .any(|i| matches!(i, Item::Track { .. } | Item::Via { .. }))
}

fn wanted(filter: NetsFilter, power: bool) -> bool {
    match filter {
        NetsFilter::All => true,
        NetsFilter::Power => power,
        NetsFilter::Signal => !power,
    }
}

/// The Via Type a Pad's fanout uses: the named one, else the one the Track Tool would
/// start with for the Net from the Pad's Layer to the other outer Layer. Of a stack, the
/// member that starts on the Pad's Layer.
pub(crate) fn via_kind<'p>(
    pcb: &'p PcbDocument,
    target: &Target,
    named: Option<Uuid>,
) -> Option<&'p ViaType> {
    let net = target.placed.net;
    let id = match named {
        Some(id) => id,
        None => {
            let outer = pcb.stackup().through_type().span();
            let other = if target.layer == outer.to {
                outer.from
            } else {
                outer.to
            };
            route::first_via(pcb, net, target.layer, other)?
                .into_iter()
                .find(|id| {
                    (pcb.stackup().via_types.iter())
                        .any(|t| t.uuid == *id && starts_on(t, target.layer))
                })?
        }
    };
    if !crate::rules::via_type_allowed(pcb, net, id) {
        return None;
    }
    pcb.stackup().via_types.iter().find(|t| t.uuid == id)
}

/// The Via of a fanout at `at`: its type and the size the Track Tool starts a Via of that
/// type at for the Net there, with no routing memory.
fn fanout_via(
    pcb: &PcbDocument,
    areas: &Areas,
    target: &Target,
    at: Point,
    named: Option<Uuid>,
) -> Option<(Via, Uuid)> {
    let kind = via_kind(pcb, target, named)?;
    let net = target.placed.net;
    let (diameter, hole) = route::memory::via_start_in(pcb, net, kind, false, &areas.at(at));
    Some((
        Via {
            uuid: Uuid::NIL,
            locked: false,
            at,
            net,
            diameter,
            hole,
            span: kind.span(),
            mask: reda_command::mask(None),
            unused_layers: kind.unused_layers,
            zone_connection: None,
            teardrop: true,
        },
        kind.uuid,
    ))
}

/// The Track of a fanout from the Pad's anchor to `to`, at the width the Track Tool
/// starts a route from the Pad with: the Net's width on the Layer where the Pad is, with
/// no routing memory.
fn fanout_track(
    pcb: &PcbDocument,
    copper: &Copper,
    areas: &Areas,
    target: &Target,
    to: Point,
) -> Option<Track> {
    let from = target.placed.at;
    if from == to {
        return None;
    }
    let started = route::width::start_width_in(
        pcb,
        copper,
        target.placed.net,
        (target.layer, from),
        route::width::WidthStart {
            mode: route::WidthMode::default(),
            user: None,
            pickup: false,
            remember: false,
        },
        &areas.at(from),
    );
    Some(Track {
        uuid: Uuid::NIL,
        locked: false,
        teardrop: true,
        layer: target.layer,
        net: target.placed.net,
        width: started.width,
        geometry: TrackGeometry::Line { from, to },
    })
}

/// Whether a fanout keeps the rules the Track Tool checks, against the board and the
/// fanouts placed so far: other-Net copper and holes, Keepouts and the board's edges.
fn clear(project: &Project, fonts: &Fonts, fanned: &Fanned) -> bool {
    let (Some(pcb), Some(copper)) = (project.pcb(), Copper::of_with_fonts(project, fonts)) else {
        return false;
    };
    let via = &fanned.via;
    if let Some(track) = &fanned.track {
        let hits = route::obstacles(
            &copper,
            pcb,
            (track.layer, track.width, track.net),
            &[],
            &track.geometry,
        );
        if !hits.is_empty() {
            return false;
        }
    }
    let ends: Vec<(Uuid, Point)> = fanned.track.iter().map(|t| (t.layer, via.at)).collect();
    let proposal = copper.propose_via(
        pcb,
        via.at,
        via.net,
        RouteVia {
            span: via.span,
            diameter: via.diameter,
            hole: via.hole,
            unused_layers: via.unused_layers,
        },
        &ends,
    );
    route::via_obstacles(&copper, pcb, &proposal, &[], &[]).is_empty()
}

fn insert(tx: &mut reda_model::Transaction<'_>, document: Uuid, fanned: &Fanned) {
    if let Some(track) = &fanned.track {
        tx.insert(Object::Track(InDocument::new(document, track.clone())))
            .expect("a new scratch UUID");
    }
    tx.insert(Object::Via(InDocument::new(document, fanned.via.clone())))
        .expect("a new scratch UUID");
}

/// UUIDs for planned copper, kept apart from the Project's own.
#[derive(Default)]
struct ScratchIds(u128);

impl ScratchIds {
    fn next(&mut self) -> Uuid {
        self.0 += 1;
        Uuid::from_u128(0xfa40_0000_0000_4000_8000_0000_0000_0000 | self.0)
    }
}
