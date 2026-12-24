//! The Tuning Tool's keys and settings, as view Commands.
//! What the Tool has in
//! flight lives in the window, so these only check that the Tool is active and say what
//! was asked; the window's Shell applies it to the [`Tuner`](super::tuning::Tuner) after
//! they run, as it does for `pcb.route.mode`. A setting kept in the Tuning Pattern record
//! (`defaults.pcb.tuning_pattern`) is then written with `app.preferences.set`, or kept for
//! the Tool's run with `tool.option.set` when Remember last used is off.

use reda_engine::command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Need, NoParams, Permission,
    Preset, Registry, Unavailable,
};
use reda_engine::model::{Member, TuningAim};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::tools::{ActiveTool, Tool};

crate::tools::typed_commands! {
    /// The Tuning Tool's Commands, which the Shell applies to the Tool after they run.
    TuningCommand {
        Mode => "pcb.tuning.mode",
        Aim => "pcb.tuning.aim",
        End => "pcb.tuning.end",
    }
}

/// Adds the Tuning Tool's Commands to `registry`. The Shell does this for its engine.
pub fn register_all(registry: &mut Registry) {
    registry.add(ModeStep);
    registry.add(AimSet);
    registry.add(EndPattern);
    // The Shell carries them out as edits of the user's, so an agent needs to be allowed
    // those.
    let edit = Need::own(Permission::DraftEdit);
    registry.also_needs(|id| TuningCommand::from_id(id).is_some(), &edit);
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

/// Refuses unless the Tuning Tool is active.
fn tuning(cx: &mut Context<'_>) -> Result<(), CommandError> {
    if cx.view::<ActiveTool>()?.0 != Tool::Tuning {
        return Err(CommandError::rejected(
            "only while tuning: activate the Tuning Tool (W) first",
        ));
    }
    Ok(())
}

/// A Tuning Tool key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TuningMode {
    /// `/`: the next shape, before the first click.
    Shape,
    /// `,` and `.`: the accordion's amplitude or the sawtooth's height a step lower or
    /// higher; nothing on a trombone.
    AmplitudeDown,
    AmplitudeUp,
    /// `3` and `4`: `space` a step smaller or larger.
    SpaceDown,
    SpaceUp,
    /// `1` and `2`: `miter` ten percent less or more.
    MiterDown,
    MiterUp,
    /// Space and Shift+Space: the next or the previous corner style.
    CornerNext,
    CornerPrevious,
    /// S: `single_side`.
    SingleSide,
    /// Shift+M: the length gauge and its cursor tag, `pcb.route.show_gauge`.
    Gauge,
    /// 5: One Track, a click on a pair member tuning that Track alone against its
    /// partner; turned on before the first click, the shape becomes a sawtooth.
    OneTrack,
}

impl TuningMode {
    pub const ALL: [TuningMode; 12] = [
        TuningMode::Shape,
        TuningMode::AmplitudeDown,
        TuningMode::AmplitudeUp,
        TuningMode::SpaceDown,
        TuningMode::SpaceUp,
        TuningMode::MiterDown,
        TuningMode::MiterUp,
        TuningMode::CornerNext,
        TuningMode::CornerPrevious,
        TuningMode::SingleSide,
        TuningMode::Gauge,
        TuningMode::OneTrack,
    ];

    /// Its name in params and Presets.
    pub fn name(self) -> &'static str {
        match self {
            TuningMode::Shape => "shape",
            TuningMode::AmplitudeDown => "amplitude_down",
            TuningMode::AmplitudeUp => "amplitude_up",
            TuningMode::SpaceDown => "space_down",
            TuningMode::SpaceUp => "space_up",
            TuningMode::MiterDown => "miter_down",
            TuningMode::MiterUp => "miter_up",
            TuningMode::CornerNext => "corner_next",
            TuningMode::CornerPrevious => "corner_previous",
            TuningMode::SingleSide => "single_side",
            TuningMode::Gauge => "gauge",
            TuningMode::OneTrack => "one_track",
        }
    }

    fn preset(self) -> (&'static str, &'static str) {
        match self {
            TuningMode::Shape => ("Next Tuning Shape", "tuning_accordion"),
            TuningMode::AmplitudeDown => ("Lower Amplitude", "tuning_accordion"),
            TuningMode::AmplitudeUp => ("Raise Amplitude", "tuning_accordion"),
            TuningMode::SpaceDown => ("Less Space", "tuning_accordion"),
            TuningMode::SpaceUp => ("More Space", "tuning_accordion"),
            TuningMode::MiterDown => ("Less Miter", "tuning_accordion"),
            TuningMode::MiterUp => ("More Miter", "tuning_accordion"),
            TuningMode::CornerNext => ("Next Corner Style", "tuning_accordion"),
            TuningMode::CornerPrevious => ("Previous Corner Style", "tuning_accordion"),
            TuningMode::SingleSide => ("Single Side", "tuning_single_side"),
            TuningMode::Gauge => ("Show Length Gauge", "tuning_gauge"),
            TuningMode::OneTrack => ("One Track", "tuning_sawtooth"),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModeParams {
    pub mode: TuningMode,
}

#[derive(Serialize, JsonSchema)]
pub struct ModeAsked {
    pub mode: TuningMode,
}

/// `pcb.tuning.mode`: one of the Tuning Tool's keys.
struct ModeStep;

impl Command for ModeStep {
    const META: Meta = Meta {
        id: TuningCommand::Mode.id(),
        title: "Tuning Mode",
        description: "Steps one of the Tuning Tool's settings: the shape (before the first \
                      click), the amplitude or height, the space, the miter, the corner \
                      style, single side, the length gauge, or One Track (a click on a \
                      pair member tunes that Track alone against its partner). Settings \
                      are kept in the Tuning Pattern record, `defaults.pcb.tuning_pattern`.",
        category: "tool",
        icon: "tuning_accordion",
        kind: Kind::View,
    };
    type Params = ModeParams;
    type Output = ModeAsked;

    fn presets(&self) -> Vec<Preset> {
        TuningMode::ALL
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
        tuning(cx)?;
        Ok(ModeAsked { mode: p.mode })
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AimParams {
    /// What the next pattern aims at: `rules` (the window's middle), a typed `value`, or
    /// another `member`'s figure. The Tool keeps it until it is left.
    #[serde(default)]
    pub aim: TuningAim,
    /// Narrows the members the pattern tunes to this one; left out, every member through
    /// the clicked Track.
    #[serde(default)]
    pub member: Option<Member>,
}

/// `pcb.tuning.aim`: what the Tuning Tool aims at.
struct AimSet;

impl Command for AimSet {
    const META: Meta = Meta {
        id: TuningCommand::Aim.id(),
        title: "Set Tuning Aim",
        description: "Sets what the Tuning Tool's patterns aim at until the Tool is left: \
                      the rules' window, a typed length or time, or another member's \
                      figure; and narrows them to one member.",
        category: "tool",
        icon: "tuning_gauge",
        kind: Kind::View,
    };
    type Params = AimParams;
    type Output = AimParams;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: AimParams) -> Result<AimParams, CommandError> {
        tuning(cx)?;
        Ok(p)
    }
}

#[derive(Serialize, JsonSchema)]
pub struct Done {}

/// `pcb.tuning.end`: Esc or a right-click.
struct EndPattern;

impl Command for EndPattern {
    const META: Meta = Meta {
        id: TuningCommand::End.id(),
        title: "Drop Tuning Pattern",
        description: "Drops the pattern the Tuning Tool is placing; with none, goes back to \
                      Select.",
        category: "tool",
        icon: "select",
        kind: Kind::View,
    };
    type Params = NoParams;
    type Output = Done;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, _: NoParams) -> Result<Done, CommandError> {
        tuning(cx)?;
        Ok(Done {})
    }
}
