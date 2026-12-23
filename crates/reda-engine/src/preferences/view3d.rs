//! The 3D view's Preferences, `pcb.view3d.*`: the
//! projection a view enters 3D in, the material colours a Stackup doesn't name, what is
//! drawn behind the board, how fast a drag turns it and whether Not Fitted Components are
//! drawn.

use reda_model::Rgb;
use reda_render::Rgba;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The 3D view page under the PCB pages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct View3dPreferences {
    /// Projection on arrival: the projection a view takes as it enters 3D,
    /// `orthographic` or `perspective`. The 3D view menu switches it for one view.
    pub projection: ArrivalProjection,
    /// The material colours used where the Stackup doesn't name a known colour.
    pub colour: MaterialColours,
    /// What the 3D view draws behind the board: the `theme`'s canvas background, or a
    /// `gradient` made from it.
    pub background: View3dBackground,
    /// Turn speed: how far a drag turns the view, as a multiple of the standard speed,
    /// from 0.25 to 4.
    pub turn_speed: f64,
    /// Show Not Fitted Components: off leaves them out of the 3D view, Bodies and all, as
    /// Board Images and STEP export leave them out.
    pub show_not_fitted: bool,
}

impl Default for View3dPreferences {
    fn default() -> View3dPreferences {
        View3dPreferences {
            projection: ArrivalProjection::Orthographic,
            colour: MaterialColours::default(),
            background: View3dBackground::Theme,
            turn_speed: 1.0,
            show_not_fitted: false,
        }
    }
}

impl View3dPreferences {
    /// The range Turn speed takes.
    pub const TURN_SPEEDS: std::ops::RangeInclusive<f64> = 0.25..=4.0;

    /// The material colours as the 3D Scene takes them.
    pub fn colours(&self) -> reda_3d::Colours {
        let rgba = |c: Rgb| {
            let [r, g, b] = c.0;
            Rgba::rgb(r, g, b)
        };
        let c = &self.colour;
        reda_3d::Colours {
            mask: rgba(c.mask),
            silk: rgba(c.silk),
            finish: rgba(c.finish),
            core: rgba(c.core),
        }
    }

    /// What the 3D view builds its Scene with: the material colours, and whether Not
    /// Fitted Components are left out. The rest is the view's own.
    pub fn scene_options(&self) -> reda_3d::Options {
        reda_3d::Options {
            colours: self.colours(),
            show_not_fitted: self.show_not_fitted,
            ..Default::default()
        }
    }

    /// Why the values can't be kept, naming the key.
    pub(super) fn check(&self) -> Result<(), (&'static str, String)> {
        let speed = self.turn_speed;
        if !Self::TURN_SPEEDS.contains(&speed) {
            return Err((
                "pcb.view3d.turn_speed",
                format!("{speed} is not a turn speed from 0.25 to 4"),
            ));
        }
        Ok(())
    }
}

/// The projection a view enters 3D in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ArrivalProjection {
    #[default]
    Orthographic,
    Perspective,
}

/// What the 3D view draws behind the board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum View3dBackground {
    /// The theme's canvas background, as the 2D canvas has.
    #[default]
    Theme,
    /// A gradient made from the theme's canvas background.
    Gradient,
}

/// The default material colours, each `#rrggbb`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct MaterialColours {
    /// Solder mask.
    pub mask: Rgb,
    /// Silkscreen.
    pub silk: Rgb,
    /// Surface finish on Pads.
    pub finish: Rgb,
    /// Board core, at the board's edge and in holes.
    pub core: Rgb,
}

impl Default for MaterialColours {
    /// The 3D Scene's own defaults: green mask, white silkscreen, gold finish and an FR-4
    /// tan core.
    fn default() -> MaterialColours {
        let rgb = |c: Rgba| {
            let [r, g, b, _] = c.0;
            Rgb([r, g, b])
        };
        let c = reda_3d::Colours::default();
        MaterialColours {
            mask: rgb(c.mask),
            silk: rgb(c.silk),
            finish: rgb(c.finish),
            core: rgb(c.core),
        }
    }
}
