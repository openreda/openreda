//! Fanout: `pcb.fanout.add`, `pcb.fanout.preview` and `pcb.fanout.remove`.
//!
//! They read only their params, never a Preference: a setting left out takes its shipped
//! default, so a run gives the same result on every machine. The work is in
//! [`crate::fanout`]; `add` places the plan as one undo step.

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Registry, Unavailable,
};
use reda_model::geom::{Nm, Point};
use reda_model::{InDocument, Object, PadRef, PcbDocument, Track, Uuid, Via, ViaDiameter};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{board_copper, needs_pcb, pcb};
use crate::fanout::{
    self, AutoPick, BgaDirection, BgaSettings, Direction, Distance, NetsFilter, Plan, Refusal,
    Removal, RowsSettings, Settings, Skipped, Style,
};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(FanoutAdd);
    registry.add(FanoutPreview);
    registry.add(FanoutRemove);
}

/// A target: a Footprint instance by UUID, standing for all its Pads, or one Pad.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum TargetParam {
    /// A Footprint instance by UUID.
    Footprint(Uuid),
    /// A Footprint Pad as `{footprint, pad}`.
    Pad(PadRef),
}

/// `minimum`: the closest the rules allow.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MinimumWord {
    Minimum,
}

/// From the end of the Pad to the Via's centre: `minimum` or a length.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum DistanceParam {
    /// `minimum`: the Via's land keeps the Net's clearance from the Pad.
    Minimum(MinimumWord),
    /// A typed length.
    Typed(Length),
}

impl Default for DistanceParam {
    fn default() -> Self {
        DistanceParam::Minimum(MinimumWord::Minimum)
    }
}

/// The settings of the `rows` style.
#[derive(Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RowsParam {
    /// Which way from each Pad, relative to the Footprint's body: `out`, `in`,
    /// `out_then_in` (the first half of each row out, the rest in), `in_then_out` or
    /// `alternating` (every other Pad out, starting with the first; the default).
    #[serde(default)]
    pub direction: Direction,
    /// From the end of the Pad to the Via's centre: `minimum` (the default; the Via's
    /// land keeps the Net's clearance from the Pad) or a length.
    #[serde(default)]
    pub distance: DistanceParam,
    /// Alternate a short and a long distance along each row. It turns on by itself for
    /// the Vias on one side of a row that would not fit side by side. Off by default.
    #[serde(default)]
    pub stagger: bool,
}

/// The settings of the `bga` style.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BgaParam {
    /// The diagonal from each Pad: `away_from_center` (the default: each quadrant towards
    /// its own corner), `toward_center`, or one of `north_east`, `south_east`,
    /// `south_west` and `north_west` for every Pad, as the board is drawn.
    #[serde(default)]
    pub direction: BgaDirection,
    /// Leave the grid's outer two rows without a fanout, listed as skipped with the
    /// reason `outer_rows`. On by default.
    #[serde(default = "yes")]
    pub skip_outer_rows: bool,
}

impl Default for BgaParam {
    fn default() -> Self {
        BgaParam {
            direction: BgaDirection::default(),
            skip_outer_rows: true,
        }
    }
}

fn yes() -> bool {
    true
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FanoutParams {
    /// Footprint instances by UUID (each stands for all its Pads) and Pads as
    /// `{footprint, pad}`. Only surface-mount Pads are fanned out.
    pub targets: Vec<TargetParam>,
    /// Which Nets: `all` (the default), `power` (Nets a Power Port names and Nets with a
    /// Zone) or `signal` (the rest).
    #[serde(default)]
    pub nets: NetsFilter,
    /// `auto` (the default: picked per Footprint from its Pad layout, `bga` for a grid of
    /// three rows and three columns or more, `rows` `out` for fewer than five Pads, `rows`
    /// `alternating` for Pads in rows along two or four sides, and a Via under any other
    /// Pad it fits inside), `rows` (a Track out of the Pad to a Via beside it), `bga` (a
    /// diagonal Track to a Via in the gap between four Pads of the grid) or `under_pad`
    /// (the Via at the Pad's centre, with no Track).
    #[serde(default)]
    pub style: Style,
    /// The `rows` settings; under `auto`, its direction is picked and the rest is used.
    #[serde(default)]
    pub rows: RowsParam,
    /// The `bga` settings, used by `bga` and by `auto` on a grid.
    #[serde(default)]
    pub bga: BgaParam,
    /// The Via Type for every Pad; it must start on the Pads' Layer. Left out, the one the
    /// Track Tool would start with for each Net.
    #[serde(default)]
    pub via_type: Option<Uuid>,
}

impl FanoutParams {
    fn settings(&self) -> Result<Settings, CommandError> {
        let distance = match self.rows.distance {
            DistanceParam::Minimum(_) => Distance::Minimum,
            DistanceParam::Typed(length) => {
                Distance::Typed(super::non_negative("/rows/distance", length)?)
            }
        };
        Ok(Settings {
            nets: self.nets,
            style: self.style,
            rows: RowsSettings {
                direction: self.rows.direction,
                distance,
                stagger: self.rows.stagger,
            },
            bga: BgaSettings {
                direction: self.bga.direction,
                skip_outer_rows: self.bga.skip_outer_rows,
            },
            via_type: self.via_type,
        })
    }
}

/// The Pads `targets` name, in order: each Footprint's in its copy's order.
fn target_pads(pcb: &PcbDocument, targets: &[TargetParam]) -> Result<Vec<PadRef>, CommandError> {
    if targets.is_empty() {
        return Err(CommandError::invalid_params(
            "/targets",
            "give at least one Footprint or Pad",
        ));
    }
    let mut out = Vec::new();
    for (i, target) in targets.iter().enumerate() {
        let at = format!("/targets/{i}");
        match *target {
            TargetParam::Footprint(uuid) => {
                let instance = pcb.footprint(uuid).ok_or_else(|| {
                    CommandError::invalid_params(&at, format!("no Footprint has UUID {uuid}"))
                })?;
                let copy = pcb.footprint_copy(instance.footprint);
                out.extend(
                    copy.into_iter()
                        .flat_map(|c| &c.footprint.pads)
                        .map(|p| PadRef {
                            footprint: uuid,
                            pad: p.uuid,
                        }),
                );
            }
            TargetParam::Pad(pad) => {
                if pcb.footprint_pad(pad).is_none() {
                    return Err(CommandError::invalid_params(
                        &at,
                        format!("Footprint {} has no Pad {}", pad.footprint, pad.pad),
                    ));
                }
                out.push(pad);
            }
        }
    }
    Ok(out)
}

/// The plan for `p` on the board as the edit has left it so far.
fn planned(cx: &Context<'_>, p: &FanoutParams) -> Result<Plan, CommandError> {
    let pcb = pcb(cx)?;
    let pads = target_pads(pcb, &p.targets)?;
    let settings = p.settings()?;
    fanout::plan(cx.project()?, cx.fonts(), &pads, &settings).map_err(|r| refusal(pcb, r))
}

fn refusal(pcb: &PcbDocument, refusal: Refusal) -> CommandError {
    match refusal {
        Refusal::NoViaType(id) => {
            CommandError::invalid_params("/via_type", format!("no Via Type has UUID {id}"))
        }
        Refusal::ViaTypeOffLayer { pad, .. } => {
            let designator = pcb.footprint(pad.footprint).map(|f| f.designator.clone());
            let number = pcb.footprint_pad(pad).map(|p| p.number.clone());
            CommandError::rejected(format!(
                "the Via Type does not start on the Layer of Pad {} of {}",
                number.unwrap_or_default(),
                designator.unwrap_or_default()
            ))
        }
    }
}

/// One Pad fanned out.
#[derive(Debug, Serialize, JsonSchema)]
pub struct FannedOut {
    pub pad: PadRef,
    /// The new Track; left out for a Via under the Pad.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<Uuid>,
    /// The new Via.
    pub via: Uuid,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FanoutAddResult {
    /// The Pads fanned out, in the order the targets give them.
    pub fanned_out: Vec<FannedOut>,
    /// The Pads skipped, each with its reason: `no_net`, `copper_attached`,
    /// `filtered_out`, `no_room` or `outer_rows`. Through-hole Pads are left out.
    pub skipped: Vec<Skipped>,
}

pub struct FanoutAdd;

impl Command for FanoutAdd {
    const META: Meta = Meta {
        id: "pcb.fanout.add",
        title: "Fan Out",
        description: "Places a short Track and a Via on each surface-mount Pad of the \
                      targets so it can be reached on other Layers, in the `auto` (the \
                      default), `rows`, `bga` or `under_pad` style. Width, Via Type and Via size are what the Track \
                      Tool starts with for the Net on that Layer, from the rules where the \
                      copper goes; it never pushes and places nothing that fails DRC. \
                      Returns the Pads fanned out and those skipped with reasons. One undo \
                      step.",
        category: "pcb",
        icon: "via",
        kind: Kind::Edit,
    };
    type Params = FanoutParams;
    type Output = FanoutAddResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: FanoutParams) -> Result<FanoutAddResult, CommandError> {
        let plan = planned(cx, &p)?;
        let document = pcb(cx)?.uuid;
        let mut fanned_out = Vec::new();
        for fanned in plan.fanned {
            let track = match fanned.track {
                Some(track) => {
                    let uuid = cx.new_id();
                    cx.tx()?.insert(Object::Track(InDocument::new(
                        document,
                        Track { uuid, ..track },
                    )))?;
                    Some(uuid)
                }
                None => None,
            };
            let via = cx.new_id();
            cx.tx()?.insert(Object::Via(InDocument::new(
                document,
                Via {
                    uuid: via,
                    ..fanned.via
                },
            )))?;
            fanned_out.push(FannedOut {
                pad: fanned.pad,
                track,
                via,
            });
        }
        Ok(FanoutAddResult {
            fanned_out,
            skipped: plan.skipped,
        })
    }
}

/// A proposed Track.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackPreview {
    /// The Pad it fans out.
    pub pad: PadRef,
    pub layer: Uuid,
    pub net: Option<Uuid>,
    pub width: Nm,
    pub from: Point,
    pub to: Point,
}

/// A proposed Via.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ViaPreview {
    /// The Pad it fans out.
    pub pad: PadRef,
    pub at: Point,
    pub net: Option<Uuid>,
    pub via_type: Uuid,
    /// The copper Layers it joins.
    pub from: Uuid,
    pub to: Uuid,
    pub diameter: ViaDiameter,
    pub hole: Nm,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FanoutPreviewResult {
    /// The Pads that would be fanned out, in the order the targets give them.
    pub fanned_out: Vec<PadRef>,
    /// The Tracks `pcb.fanout.add` would place.
    pub tracks: Vec<TrackPreview>,
    /// The Vias it would place.
    pub vias: Vec<ViaPreview>,
    /// The Pads it would skip, each with its reason.
    pub skipped: Vec<Skipped>,
    /// Under `auto`: what it picks for each Footprint with surface-mount targets, its Pad
    /// layout (`grid` with `rows` and `columns`, `few` with `pads`, `rows` with `sides`,
    /// or `other`) and its Pads by style (`bga`, `rows` with a `direction`, `under_pad`),
    /// skipped ones included. Left out for any other style.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub auto: Vec<AutoPick>,
}

pub struct FanoutPreview;

impl Command for FanoutPreview {
    const META: Meta = Meta {
        id: "pcb.fanout.preview",
        title: "Preview Fanout",
        description: "What `pcb.fanout.add` with the same params would do, as geometry: the \
                      Tracks and Vias it would place and the Pads it would skip, with \
                      reasons. Changes nothing.",
        category: "pcb",
        icon: "via",
        kind: Kind::Query,
    };
    type Params = FanoutParams;
    type Output = FanoutPreviewResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: FanoutParams,
    ) -> Result<FanoutPreviewResult, CommandError> {
        let plan = planned(cx, &p)?;
        let auto = match p.style {
            Style::Auto => {
                let pcb = pcb(cx)?;
                fanout::auto_picks(pcb, &target_pads(pcb, &p.targets)?)
            }
            _ => Vec::new(),
        };
        let mut out = FanoutPreviewResult {
            fanned_out: Vec::new(),
            tracks: Vec::new(),
            vias: Vec::new(),
            skipped: plan.skipped,
            auto,
        };
        for fanned in plan.fanned {
            out.fanned_out.push(fanned.pad);
            if let Some(track) = fanned.track {
                let (from, to) = track.geometry.ends();
                out.tracks.push(TrackPreview {
                    pad: fanned.pad,
                    layer: track.layer,
                    net: track.net,
                    width: track.width,
                    from,
                    to,
                });
            }
            let via = fanned.via;
            out.vias.push(ViaPreview {
                pad: fanned.pad,
                at: via.at,
                net: via.net,
                via_type: fanned.via_type,
                from: via.span.from,
                to: via.span.to,
                diameter: via.diameter,
                hole: via.hole,
            });
        }
        Ok(out)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FanoutRemoveParams {
    /// Footprint instances by UUID (each stands for all its Pads) and Pads as
    /// `{footprint, pad}`.
    pub targets: Vec<TargetParam>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FanoutRemoveResult {
    /// The fanouts deleted: each Pad's run of Tracks and its Via.
    pub removed: Vec<Removal>,
    /// The fanouts left, each with why: `routed` (another Track leaves its Via or its
    /// run) or `locked`.
    pub kept: Vec<Removal>,
}

pub struct FanoutRemove;

impl Command for FanoutRemove {
    const META: Meta = Meta {
        id: "pcb.fanout.remove",
        title: "Remove Fanout",
        description: "Deletes the fanouts of the targets' surface-mount Pads: the Track run \
                      from each Pad up to and including its first Via. A fanout whose Via \
                      has another Track attached is routed copper and stays; a Zone \
                      connection does not protect it; locked copper is skipped. One undo \
                      step.",
        category: "pcb",
        icon: "via",
        kind: Kind::Edit,
    };
    type Params = FanoutRemoveParams;
    type Output = FanoutRemoveResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: FanoutRemoveParams,
    ) -> Result<FanoutRemoveResult, CommandError> {
        let copper = board_copper(cx)?;
        let pcb = pcb(cx)?;
        let pads = target_pads(pcb, &p.targets)?;
        let (removed, kept): (Vec<Removal>, Vec<Removal>) = fanout::removals(pcb, &copper, &pads)
            .into_iter()
            .partition(|r| r.kept.is_none());
        drop(copper);
        for removal in &removed {
            for &track in &removal.tracks {
                cx.tx()?.remove(track)?;
            }
            cx.tx()?.remove(removal.via)?;
        }
        Ok(FanoutRemoveResult { removed, kept })
    }
}
