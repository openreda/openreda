//! The routing Tool's keys, as view Commands. What a route has in
//! flight lives in the window, so the Commands that act on it (`tool.cycle_corner`,
//! `pcb.route.add_via`, `pcb.route.finish`, `pcb.route.width`, `pcb.route.mode`,
//! `pcb.route.end`, `pcb.route.chooser`, `pcb.route.via_size`, `pcb.route.via_end`,
//! `pcb.route.arc_radius`) only
//! check that the routing Tool is active and say what was asked; the window's Shell
//! applies it to the [`Router`](super::route::Router) after they run, as it does for
//! `tool.rotate`. A mode kept in a Preference (`pcb.route.obstacle_mode` and the like)
//! is then set with `app.preferences.set`, so it is journalled and remembered.
//! Backspace's `tool.undo_segment` is shared with the drawing Tools (`crate::tools`).

use reda_engine::command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Need, NoParams,
    Permission, Preset, Registry, Unavailable,
};
use reda_engine::model::geom::Nm;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::tools::{ActiveTool, Tool};

crate::tools::typed_commands! {
    /// The Track Tool's Commands, which the Shell applies to the route after they run.
    RouteCommand {
        AddVia => "pcb.route.add_via",
        PreviousLayer => "pcb.route.previous_layer",
        ViaStay => "pcb.route.via_stay",
        StartLayer => "pcb.route.start_layer",
        CycleVia => "pcb.route.cycle_via",
        PickVia => "pcb.route.pick_via",
        Finish => "pcb.route.finish",
        Width => "pcb.route.width",
        Gap => "pcb.route.gap",
        Spacing => "pcb.route.spacing",
        Mode => "pcb.route.mode",
        End => "pcb.route.end",
        ViaEnd => "pcb.route.via_end",
        Chooser => "pcb.route.chooser",
        ViaSize => "pcb.route.via_size",
        ArcRadius => "pcb.route.arc_radius",
    }
}

/// Adds the routing Commands to `registry`. The Shell does this for its engine.
pub fn register_all(registry: &mut Registry) {
    registry.add(AddVia);
    registry.add(PreviousLayer);
    registry.add(ViaStay);
    registry.add(StartLayer);
    registry.add(CycleVia);
    registry.add(PickVia);
    registry.add(Finish);
    registry.add(Width);
    registry.add(Gap);
    registry.add(Spacing);
    registry.add(Mode);
    registry.add(End);
    registry.add(ViaEnd);
    registry.add(ChooserOpen);
    registry.add(ViaSizeSet);
    registry.add(ArcRadiusStep);
    // The Shell carries them out as edits of the user's, so an agent needs to be allowed
    // those.
    let edit = Need::own(Permission::DraftEdit);
    registry.also_needs(|id| RouteCommand::from_id(id).is_some(), &edit);
}

fn needs_pcb(cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
    match cx.project {
        Some(p) if p.pcb().is_some() => Ok(()),
        Some(_) => Err(Unavailable {
            reason: "the Project has no PCB Document".into(),
        }),
        None => Err(Unavailable {
            reason: "no Project is open".into(),
        }),
    }
}

/// Refuses unless a routing Tool (the Track, the Differential Pair or the Multi-Track
/// Tool) is active.
fn routing(cx: &mut Context<'_>) -> Result<(), CommandError> {
    if !matches!(
        cx.view::<ActiveTool>()?.0,
        Tool::Route | Tool::DiffPair | Tool::MultiTrack
    ) {
        return Err(CommandError::rejected(
            "only while routing: activate the routing Tool (T) first",
        ));
    }
    Ok(())
}

/// What the routing keys return.
#[derive(Serialize, JsonSchema)]
pub struct Done {}

macro_rules! route_key {
    ($name:ident, $id:expr, $title:literal, $description:literal, $icon:literal) => {
        struct $name;

        impl Command for $name {
            const META: Meta = Meta {
                id: $id,
                title: $title,
                description: $description,
                category: "tool",
                icon: $icon,
                kind: Kind::View,
            };
            type Params = NoParams;
            type Output = Done;

            fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
                needs_pcb(cx)
            }

            fn run(&self, cx: &mut Context<'_>, _: NoParams) -> Result<Done, CommandError> {
                routing(cx)?;
                Ok(Done {})
            }
        }
    };
}

route_key!(
    AddVia,
    RouteCommand::AddVia.id(),
    "Add Via and Switch Layer",
    "Places the route to the cursor, drops a Via there and carries on on the other side \
     of the board.",
    "via"
);
route_key!(
    StartLayer,
    RouteCommand::StartLayer.id(),
    "Next Route Start Layer",
    "Starts on the next copper Layer of the same Pad or Via before placing a segment.",
    "layer_next"
);
route_key!(
    ViaStay,
    RouteCommand::ViaStay.id(),
    "Place Via on This Layer",
    "Places the proposed Via or stack and continues routing on the current Layer.",
    "via"
);
route_key!(
    PreviousLayer,
    RouteCommand::PreviousLayer.id(),
    "Route to Previous Layer",
    "Places the proposed Via or stack and continues on the Previous Layer.",
    "via"
);
route_key!(
    CycleVia,
    RouteCommand::CycleVia.id(),
    "Next Via Candidate",
    "Previews the next permitted Via or stack for this pair of Layers.",
    "via"
);
route_key!(
    Finish,
    RouteCommand::Finish.id(),
    "Finish Route",
    "Commits the route placed so far as Tracks (and its Vias), one undo step.",
    "track"
);

route_key!(
    End,
    RouteCommand::End.id(),
    "End Route",
    "Esc or right-click: ends the route and keeps what is placed. With only its start \
     point, drops it; with no route in flight, returns to Select.",
    "track"
);
route_key!(
    ViaEnd,
    RouteCommand::ViaEnd.id(),
    "Via and End Route",
    "Places the route to the cursor, drops a Via there and ends the route, for dropping \
     into a pour.",
    "via"
);

/// A mode of the Track Tool that a key or a Routing Bar button changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RouteMode {
    /// `1`: a click places only the first of the two segments.
    Lookahead,
    /// Space: which leg comes first.
    Posture,
    /// `3`: the next width mode, `pcb.route.width_mode`; in the pair Tool
    /// `pcb.route.pair_width_mode`.
    WidthMode,
    /// `Shift+6` in the pair Tool: the next gap mode, `pcb.route.pair_gap_mode`.
    GapMode,
    /// `4`: the next available Via size mode.
    ViaSize,
    /// Shift+R: the next obstacle mode, `pcb.route.obstacle_mode`.
    ObstacleMode,
    /// S: the next smoothing value, `pcb.route.smoothing`.
    Smoothing,
    /// The next smoothing value for pushed neighbours, `pcb.route.smoothing_neighbours`.
    SmoothingNeighbours,
    /// Shift+5: the next Via stagger value, `pcb.route.via_stagger`.
    ViaStagger,
    /// `5` in the pair Tool: the other Via pattern, `pcb.route.pair_via_pattern`.
    PairViaPattern,
    /// In the pair Tool: splitting round obstacles a push can't move,
    /// `pcb.route.pair_split`.
    PairSplit,
    /// `5` in the Multi-Track Tool: the next Via pattern, `pcb.route.bundle_via_pattern`.
    BundleViaPattern,
    /// Shift+A: `pcb.route.auto_terminate`.
    AutoTerminate,
    /// Shift+L: `pcb.route.loop_removal`.
    LoopRemoval,
    /// C: the next clearance display, `pcb.route.clearance_display`.
    ClearanceDisplay,
    /// Shift+M: the length gauge and its cursor tag, `pcb.route.show_gauge`.
    ShowGauge,
    /// `B` in the Multi-Track Tool: the Bundle's spacing a grid step closer, in `user`
    /// (`pcb.route.bundle_spacing`).
    SpacingDown,
    /// `Shift+B` in the Multi-Track Tool: the spacing a grid step wider, in `user`.
    SpacingUp,
    /// `Mod+B` in the Multi-Track Tool: the spacing from the rule.
    SpacingRule,
}

impl RouteMode {
    pub const ALL: [RouteMode; 19] = [
        RouteMode::Lookahead,
        RouteMode::Posture,
        RouteMode::WidthMode,
        RouteMode::GapMode,
        RouteMode::ViaSize,
        RouteMode::ObstacleMode,
        RouteMode::Smoothing,
        RouteMode::SmoothingNeighbours,
        RouteMode::ViaStagger,
        RouteMode::PairViaPattern,
        RouteMode::PairSplit,
        RouteMode::BundleViaPattern,
        RouteMode::AutoTerminate,
        RouteMode::LoopRemoval,
        RouteMode::ClearanceDisplay,
        RouteMode::ShowGauge,
        RouteMode::SpacingDown,
        RouteMode::SpacingUp,
        RouteMode::SpacingRule,
    ];

    /// Its name in params and Presets.
    pub fn name(self) -> &'static str {
        match self {
            RouteMode::Lookahead => "lookahead",
            RouteMode::Posture => "posture",
            RouteMode::WidthMode => "width_mode",
            RouteMode::GapMode => "gap_mode",
            RouteMode::ViaSize => "via_size",
            RouteMode::ObstacleMode => "obstacle_mode",
            RouteMode::Smoothing => "smoothing",
            RouteMode::SmoothingNeighbours => "smoothing_neighbours",
            RouteMode::ViaStagger => "via_stagger",
            RouteMode::PairViaPattern => "pair_via_pattern",
            RouteMode::PairSplit => "pair_split",
            RouteMode::BundleViaPattern => "bundle_via_pattern",
            RouteMode::AutoTerminate => "auto_terminate",
            RouteMode::LoopRemoval => "loop_removal",
            RouteMode::ClearanceDisplay => "clearance_display",
            RouteMode::ShowGauge => "show_gauge",
            RouteMode::SpacingDown => "spacing_down",
            RouteMode::SpacingUp => "spacing_up",
            RouteMode::SpacingRule => "spacing_rule",
        }
    }

    fn preset(self) -> (&'static str, &'static str) {
        match self {
            RouteMode::Lookahead => ("Toggle Look-Ahead", "route_lookahead"),
            RouteMode::Posture => ("Flip Posture", "route_corner_45"),
            RouteMode::WidthMode => ("Next Width Mode", "rule"),
            RouteMode::GapMode => ("Next Gap Mode", "rule"),
            RouteMode::ViaSize => ("Next Via Size Mode", "via"),
            RouteMode::ObstacleMode => ("Next Obstacle Mode", "route_obstacle_stop"),
            RouteMode::Smoothing => ("Next Smoothing", "route_smoothing_strong"),
            RouteMode::SmoothingNeighbours => {
                ("Next Neighbour Smoothing", "route_neighbour_smoothing_weak")
            }
            RouteMode::ViaStagger => ("Next Via Stagger", "route_via_stagger_auto"),
            RouteMode::PairViaPattern => ("Next Via Pattern", "route_pair_via_side_by_side"),
            RouteMode::PairSplit => (
                "Toggle Split Round Obstacles",
                "route_pair_via_side_by_side",
            ),
            RouteMode::BundleViaPattern => {
                ("Next Bundle Via Pattern", "route_bundle_via_side_by_side")
            }
            RouteMode::AutoTerminate => ("Toggle Auto-Terminate", "route_auto_terminate"),
            RouteMode::LoopRemoval => ("Toggle Loop Removal", "route_loop_removal"),
            RouteMode::ClearanceDisplay => ("Next Clearance Display", "route_clearance_near"),
            RouteMode::ShowGauge => ("Toggle Length Gauge", "measure"),
            RouteMode::SpacingDown => ("Bundle Spacing Down", "rule"),
            RouteMode::SpacingUp => ("Bundle Spacing Up", "rule"),
            RouteMode::SpacingRule => ("Bundle Spacing From Rule", "rule"),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModeParams {
    pub mode: RouteMode,
}

/// What was asked for.
#[derive(Serialize, JsonSchema)]
pub struct ModeAsked {
    pub mode: RouteMode,
}

struct Mode;

impl Command for Mode {
    const META: Meta = Meta {
        id: RouteCommand::Mode.id(),
        title: "Route Mode",
        description: "Toggles or steps one of the Track Tool's modes: look-ahead, posture, \
                      width mode, the pair Tool's gap mode, Via size mode, obstacle mode, smoothing, the neighbours' smoothing, Via stagger, auto-terminate, \
                      loop removal, the clearance display, the length gauge or the Multi-Track Tool's \
                      spacing (a grid step down or up, or from the rule). Modes kept in Preferences are \
                      set there.",
        category: "tool",
        icon: "track",
        kind: Kind::View,
    };
    type Params = ModeParams;
    type Output = ModeAsked;

    fn presets(&self) -> Vec<Preset> {
        RouteMode::ALL
            .iter()
            .map(|m| {
                let (title, icon) = m.preset();
                Preset::new(m.name(), title, icon, json!({ "mode": m.name() }))
            })
            .collect()
    }

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: ModeParams) -> Result<ModeAsked, CommandError> {
        routing(cx)?;
        Ok(ModeAsked { mode: p.mode })
    }
}

/// Which chooser to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChooserKind {
    /// Shift+W: the Track widths.
    Width,
    /// Shift+V: the Via sizes.
    Via,
    /// The pair Tool's gaps.
    Gap,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChooserParams {
    pub kind: ChooserKind,
}

#[derive(Serialize, JsonSchema)]
pub struct ChooserAsked {
    pub kind: ChooserKind,
}

struct ChooserOpen;

impl Command for ChooserOpen {
    const META: Meta = Meta {
        id: RouteCommand::Chooser.id(),
        title: "Route Chooser",
        description: "Opens the width chooser (the Net's widths, the favourites and the \
                      widths on the board), the Via size chooser (the Net's size and the \
                      sizes on the board) or, in the pair Tool, the gap chooser (the pair's \
                      gaps) for the route in flight.",
        category: "tool",
        icon: "rule",
        kind: Kind::View,
    };
    type Params = ChooserParams;
    type Output = ChooserAsked;

    fn presets(&self) -> Vec<Preset> {
        vec![
            Preset::new("width", "Choose Width", "rule", json!({"kind": "width"})),
            Preset::new("via", "Choose Via Size", "via", json!({"kind": "via"})),
            Preset::new("gap", "Choose Gap", "rule", json!({"kind": "gap"})),
        ]
    }

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: ChooserParams) -> Result<ChooserAsked, CommandError> {
        routing(cx)?;
        Ok(ChooserAsked { kind: p.kind })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViaSizeParams {
    /// The copper diameter of the route's next Vias.
    pub diameter: Length,
    /// Their hole.
    pub hole: Length,
}

#[derive(Serialize, JsonSchema)]
pub struct ViaSizeAsked {
    pub diameter: Nm,
    pub hole: Nm,
}

struct ViaSizeSet;

impl Command for ViaSizeSet {
    const META: Meta = Meta {
        id: RouteCommand::ViaSize.id(),
        title: "Route Via Size",
        description: "Sets the size of the Vias the route in flight places from here on, \
                      clipped to the Net's Via size range.",
        category: "tool",
        icon: "via",
        kind: Kind::View,
    };
    type Params = ViaSizeParams;
    type Output = ViaSizeAsked;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: ViaSizeParams) -> Result<ViaSizeAsked, CommandError> {
        routing(cx)?;
        if p.hole.nm() <= Nm(0) || p.diameter.nm() <= p.hole.nm() {
            return Err(CommandError::invalid_params(
                "/diameter",
                "the diameter must be larger than a positive hole",
            ));
        }
        Ok(ViaSizeAsked {
            diameter: p.diameter.nm(),
            hole: p.hole.nm(),
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArcRadiusParams {
    /// How many steps to lower (negative) or raise `pcb.route.arc_radius` by: a step is
    /// 0.025 mm with the display in mm, 1 mil with it in mil.
    pub steps: i32,
}

/// What was asked for.
#[derive(Serialize, JsonSchema)]
pub struct ArcRadiusAsked {
    pub steps: i32,
}

struct ArcRadiusStep;

impl Command for ArcRadiusStep {
    const META: Meta = Meta {
        id: RouteCommand::ArcRadius.id(),
        title: "Step Arc Radius",
        description: "Lowers or raises the largest radius of the Track Tool's corner arcs \
                      (`pcb.route.arc_radius`, used in the `45_arc` and `90_arc` Corner \
                      modes) by a number of steps: 0.025 mm each with the display in mm, \
                      1 mil with it in mil. It never goes below one step.",
        category: "tool",
        icon: "route_corner_45_arc",
        kind: Kind::View,
    };
    type Params = ArcRadiusParams;
    type Output = ArcRadiusAsked;

    fn presets(&self) -> Vec<Preset> {
        [
            ("down", "Lower Arc Radius", -1),
            ("up", "Raise Arc Radius", 1),
            ("down_ten", "Lower Arc Radius Ten Steps", -10),
            ("up_ten", "Raise Arc Radius Ten Steps", 10),
        ]
        .into_iter()
        .map(|(name, title, steps)| {
            Preset::new(
                name,
                title,
                "route_corner_45_arc",
                json!({ "steps": steps }),
            )
        })
        .collect()
    }

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ArcRadiusParams,
    ) -> Result<ArcRadiusAsked, CommandError> {
        routing(cx)?;
        Ok(ArcRadiusAsked { steps: p.steps })
    }
}

/// A step through the board's Track widths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WidthStep {
    Next,
    Previous,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WidthParams {
    /// The width to route at from here on.
    #[serde(default)]
    width: Option<Length>,
    /// Or a step to the board's next or previous Track width (its rule and Net Classes').
    #[serde(default)]
    step: Option<WidthStep>,
}

/// What was asked for.
#[derive(Serialize, JsonSchema)]
pub struct WidthAsked {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<Nm>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<WidthStep>,
}

struct Width;

impl Command for Width {
    const META: Meta = Meta {
        id: RouteCommand::Width.id(),
        title: "Route Width",
        description: "Changes the width the route in flight continues at: a given width, or \
                      the board's next or previous Track width.",
        category: "tool",
        icon: "rule",
        kind: Kind::View,
    };
    type Params = WidthParams;
    type Output = WidthAsked;

    fn presets(&self) -> Vec<Preset> {
        vec![
            Preset::new("next", "Next Track Width", "rule", json!({"step": "next"})),
            Preset::new(
                "previous",
                "Previous Track Width",
                "rule",
                json!({"step": "previous"}),
            ),
        ]
    }

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: WidthParams) -> Result<WidthAsked, CommandError> {
        routing(cx)?;
        let width = match p.width {
            Some(w) if w.nm() <= Nm(0) => {
                return Err(CommandError::invalid_params(
                    "/width",
                    "the width must be positive",
                ));
            }
            w => w.map(|w| w.nm()),
        };
        if width.is_some() == p.step.is_some() {
            return Err(CommandError::invalid_params(
                "",
                "give either a width or a step",
            ));
        }
        Ok(WidthAsked {
            width,
            step: p.step,
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GapParams {
    /// The edge-to-edge gap the pair in flight takes.
    gap: Length,
}

/// What was asked for.
#[derive(Serialize, JsonSchema)]
pub struct GapAsked {
    pub gap: Nm,
}

struct Gap;

impl Command for Gap {
    const META: Meta = Meta {
        id: RouteCommand::Gap.id(),
        title: "Route Gap",
        description: "Sets the gap of the pair in flight in the Differential Pair Tool, \
                      clipped to the pair's rule; its gap mode becomes `user`.",
        category: "tool",
        icon: "rule",
        kind: Kind::View,
    };
    type Params = GapParams;
    type Output = GapAsked;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: GapParams) -> Result<GapAsked, CommandError> {
        routing(cx)?;
        if p.gap.nm() < Nm(0) {
            return Err(CommandError::invalid_params(
                "/gap",
                "the gap can't be negative",
            ));
        }
        Ok(GapAsked { gap: p.gap.nm() })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SpacingParams {
    /// The edge-to-edge spacing between the Bundle's neighbouring Tracks.
    spacing: Length,
}

/// What was asked for.
#[derive(Serialize, JsonSchema)]
pub struct SpacingAsked {
    pub spacing: Nm,
}

struct Spacing;

impl Command for Spacing {
    const META: Meta = Meta {
        id: RouteCommand::Spacing.id(),
        title: "Route Spacing",
        description: "Sets the Multi-Track Tool's spacing between neighbouring Tracks, edge \
                      to edge, for every gap: `pcb.route.bundle_spacing` becomes `user` at \
                      this value. A gap whose two Nets need more clearance is raised to it.",
        category: "tool",
        icon: "rule",
        kind: Kind::View,
    };
    type Params = SpacingParams;
    type Output = SpacingAsked;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: SpacingParams) -> Result<SpacingAsked, CommandError> {
        routing(cx)?;
        if p.spacing.nm() <= Nm(0) {
            return Err(CommandError::invalid_params(
                "/spacing",
                "the spacing must be positive",
            ));
        }
        Ok(SpacingAsked {
            spacing: p.spacing.nm(),
        })
    }
}

/// With no parameters, open the candidate list for the Previous Layer. A list
/// row submits its zero-based rank for the displayed destination.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PickViaParams {
    pub target: Option<reda_engine::model::Uuid>,
    pub index: Option<usize>,
    pub page: Option<usize>,
}

struct PickVia;
impl Command for PickVia {
    const META: Meta = Meta {
        id: RouteCommand::PickVia.id(),
        title: "Choose Via or Stack",
        description: "Lists permitted Vias and stacks for a destination Layer or selects one by rank.",
        category: "tool",
        icon: "via",
        kind: Kind::View,
    };
    type Params = PickViaParams;
    type Output = PickViaParams;
    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }
    fn run(&self, cx: &mut Context<'_>, p: PickViaParams) -> Result<PickViaParams, CommandError> {
        routing(cx)?;
        if p.page.is_some() && p.index.is_some() {
            return Err(CommandError::invalid_params(
                "/page",
                "choose a page or a candidate",
            ));
        }
        if let Some(to) = p.target
            && cx
                .project()?
                .pcb()
                .and_then(|p| p.copper_number(to))
                .is_none()
        {
            return Err(CommandError::invalid_params(
                "/target",
                "choose a copper Layer",
            ));
        }
        Ok(p)
    }
}
