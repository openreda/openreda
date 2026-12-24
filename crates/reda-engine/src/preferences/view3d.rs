//! The 3D view's Preferences, `pcb.view3d.*`: the
//! projection a view enters 3D in, the material colours a Stackup doesn't name, what is
//! drawn behind the board, how fast a drag turns it, whether Not Fitted Components are
//! drawn, how good the picture is and how
//! much GPU memory it may take.

use std::num::NonZeroU32;

use reda_model::{Antialiasing, Rgb, Shadows};
use reda_render::{MIB, MemoryLimits, Quality, QualityFallback, Rgba, Support};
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
    /// Show manufacturers' logos: off leaves out the logos that Parts brought with them from
    /// a Library built with logos. The Libraries that ship with REDA have none.
    pub logos: bool,
    /// Antialiasing during movement: how the 3D view's edges are smoothed while it is turned,
    /// panned or zoomed: `off`, `fxaa`, `smaa_high`, `msaa_2`, `msaa_4`, `msaa_8`, `ssaa_2`,
    /// `ssaa_4`, `ssaa_8`, `ssaa_16`, `taa`, `taa_sharpen`, `progressive_8`, `progressive_32`
    /// or `progressive_128`. Where the GPU can't draw one, the view uses a smaller count of
    /// the same technique, or none, and says so. The progressive ones start anew with every
    /// change of the view, so movement without a stop can stay at one sample a pixel.
    pub antialiasing_moving: Antialiasing,
    /// Antialiasing at rest: the same for a view that stands still, and for Save image. The
    /// progressive ones and `taa` get better with each frame until all their samples are in.
    pub antialiasing_rest: Antialiasing,
    /// Shadows during movement: how the 3D view draws them while it is turned, panned or
    /// zoomed: `off`, `hard`, `pcf`, `pcss`, `studio_soft`, `area_64` or `area_64_ao`,
    /// cheapest first. Where the GPU can't draw one, the view draws the next below it and
    /// says so.
    pub shadows_moving: Shadows,
    /// Shadows at rest: the same for a view that stands still, and for Save image.
    pub shadows_rest: Shadows,
    /// 3D memory budget, in MiB: the most GPU memory the open 3D views and Board Images may
    /// take together. Unset, there is no fixed limit.
    pub memory_budget: Option<NonZeroU32>,
    /// Maximum buffer size, in MiB: the largest single GPU buffer a 3D view or Board Image
    /// makes, clamped to what the GPU allows. Unset, 256 MiB. A lower one can help when the
    /// GPU driver refuses memory.
    pub max_buffer: Option<NonZeroU32>,
    /// Mesh cache on disk, in MiB: how much the display meshes made from Models may take in the
    /// user's cache folder, so they needn't be made again the next time. 0 keeps none there.
    pub mesh_cache: u32,
}

impl Default for View3dPreferences {
    fn default() -> View3dPreferences {
        View3dPreferences {
            projection: ArrivalProjection::Orthographic,
            colour: MaterialColours::default(),
            background: View3dBackground::Theme,
            turn_speed: 1.0,
            show_not_fitted: false,
            logos: true,
            antialiasing_moving: Antialiasing::MOVING,
            antialiasing_rest: Antialiasing::default(),
            shadows_moving: Shadows::MOVING,
            shadows_rest: Shadows::default(),
            memory_budget: None,
            max_buffer: None,
            mesh_cache: 2048,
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
    /// Fitted Components and logos are left out. The rest is the view's own.
    pub fn scene_options(&self) -> reda_3d::Options {
        reda_3d::Options {
            colours: self.colours(),
            show_not_fitted: self.show_not_fitted,
            hide_logos: !self.logos,
            ..Default::default()
        }
    }

    /// The limits on 3D GPU memory, as every 3D upload and Board Image takes them.
    pub fn memory_limits(&self) -> MemoryLimits {
        MemoryLimits::from_mib(
            self.memory_budget.map(NonZeroU32::get),
            self.max_buffer.map(NonZeroU32::get),
        )
    }

    /// The most bytes of display meshes on disk.
    pub fn mesh_cache_bytes(&self) -> u64 {
        u64::from(self.mesh_cache) * MIB
    }

    /// The quality asked for of a view at rest and of the images saved of it.
    pub fn quality(&self) -> Quality {
        Quality {
            antialiasing: self.antialiasing_rest,
            shadows: self.shadows_rest,
        }
    }

    /// The quality asked for while the view moves.
    pub fn moving_quality(&self) -> Quality {
        Quality {
            antialiasing: self.antialiasing_moving,
            shadows: self.shadows_moving,
        }
    }

    /// The level quality Preference `key` comes to on the window's GPU, by name, and what
    /// was given up to draw it; `None` for any other key. Before there is a window nothing
    /// is known to be missing.
    pub fn effective_quality(&self, key: &str) -> Option<(&'static str, Option<QualityFallback>)> {
        let support = window_support();
        let antialiasing = |asked| {
            let (effective, fallback) = support.antialiasing(asked);
            Some((effective.name(), fallback))
        };
        let shadows = |asked| {
            let (effective, fallback) = support.shadows(asked);
            Some((effective.name(), fallback))
        };
        match key {
            "pcb.view3d.antialiasing_moving" => antialiasing(self.antialiasing_moving),
            "pcb.view3d.antialiasing_rest" => antialiasing(self.antialiasing_rest),
            "pcb.view3d.shadows_moving" => shadows(self.shadows_moving),
            "pcb.view3d.shadows_rest" => shadows(self.shadows_rest),
            _ => None,
        }
    }

    /// The largest 3D buffer in force, in MiB rounded up: Maximum buffer size, or Auto,
    /// clamped to the GPU's own limit once a window has opened one. With it, that limit.
    pub fn effective_buffer_mib(&self) -> (u64, Option<u64>) {
        #[cfg(not(target_arch = "wasm32"))]
        let device = reda_render::gpu::Memory::process().window_buffer_limit();
        #[cfg(target_arch = "wasm32")]
        let device = None::<u64>;
        let bytes = (self.memory_limits()).effective_buffer(device.unwrap_or(u64::MAX));
        (bytes.div_ceil(MIB), device.map(|d| d / MIB))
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

/// What the window's GPU can draw; everything before there is a window.
pub fn window_support() -> Support {
    #[cfg(not(target_arch = "wasm32"))]
    let support = reda_render::gpu::Memory::process().window_support();
    #[cfg(target_arch = "wasm32")]
    let support = None::<Support>;
    support.unwrap_or_default()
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
