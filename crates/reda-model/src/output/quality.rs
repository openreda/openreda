//! How a 3D picture is drawn: how its edges are smoothed
//! and how it is shadowed, as the Preferences store them and `document.render` takes them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How the edges of a 3D view or Board Image are smoothed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Antialiasing {
    /// One sample in the middle of each pixel: stepped edges.
    Off,
    /// Blurs along the edges found in the finished picture.
    Fxaa,
    /// Finds the shape of each edge in the finished picture and blends along it.
    SmaaHigh,
    /// 2 coverage samples a pixel, each surface shaded once.
    #[serde(rename = "msaa_2")]
    Msaa2,
    /// 4 coverage samples a pixel, each surface shaded once.
    #[serde(rename = "msaa_4")]
    Msaa4,
    /// 8 coverage samples a pixel, each surface shaded once.
    #[serde(rename = "msaa_8")]
    Msaa8,
    /// The whole picture drawn 2 times over and averaged.
    #[serde(rename = "ssaa_2")]
    Ssaa2,
    /// The whole picture drawn 4 times over and averaged.
    #[serde(rename = "ssaa_4")]
    Ssaa4,
    /// The whole picture drawn 8 times over and averaged.
    #[serde(rename = "ssaa_8")]
    Ssaa8,
    /// The whole picture drawn 16 times over and averaged.
    #[serde(rename = "ssaa_16")]
    Ssaa16,
    /// While the view moves, each picture mixed into the last ones where they show the same
    /// surface; at rest, the mean of 16.
    Taa,
    /// The same, sharpened a little afterwards.
    TaaSharpen,
    /// The mean of 8 pictures, shown as they arrive.
    #[serde(rename = "progressive_8")]
    Progressive8,
    /// The mean of 32 pictures, shown as they arrive.
    #[default]
    #[serde(rename = "progressive_32")]
    Progressive32,
    /// The mean of 128 pictures, shown as they arrive.
    #[serde(rename = "progressive_128")]
    Progressive128,
}

impl Antialiasing {
    /// Every technique, in the order they are listed.
    pub const ALL: [Antialiasing; 15] = [
        Antialiasing::Off,
        Antialiasing::Fxaa,
        Antialiasing::SmaaHigh,
        Antialiasing::Msaa2,
        Antialiasing::Msaa4,
        Antialiasing::Msaa8,
        Antialiasing::Ssaa2,
        Antialiasing::Ssaa4,
        Antialiasing::Ssaa8,
        Antialiasing::Ssaa16,
        Antialiasing::Taa,
        Antialiasing::TaaSharpen,
        Antialiasing::Progressive8,
        Antialiasing::Progressive32,
        Antialiasing::Progressive128,
    ];

    /// The default while the 3D view moves. The [`Default`] is the one at rest and of images.
    pub const MOVING: Antialiasing = Antialiasing::Ssaa4;

    /// The name Preferences, Commands and files use.
    pub fn name(self) -> &'static str {
        match self {
            Antialiasing::Off => "off",
            Antialiasing::Fxaa => "fxaa",
            Antialiasing::SmaaHigh => "smaa_high",
            Antialiasing::Msaa2 => "msaa_2",
            Antialiasing::Msaa4 => "msaa_4",
            Antialiasing::Msaa8 => "msaa_8",
            Antialiasing::Ssaa2 => "ssaa_2",
            Antialiasing::Ssaa4 => "ssaa_4",
            Antialiasing::Ssaa8 => "ssaa_8",
            Antialiasing::Ssaa16 => "ssaa_16",
            Antialiasing::Taa => "taa",
            Antialiasing::TaaSharpen => "taa_sharpen",
            Antialiasing::Progressive8 => "progressive_8",
            Antialiasing::Progressive32 => "progressive_32",
            Antialiasing::Progressive128 => "progressive_128",
        }
    }

    /// What the editor uses where the GPU can't do this one: the next smaller count of the
    /// same technique, then Off; `None` for Off.
    pub fn fallback(self) -> Option<Antialiasing> {
        match self {
            Antialiasing::Off => None,
            Antialiasing::Msaa8 => Some(Antialiasing::Msaa4),
            Antialiasing::Msaa4 => Some(Antialiasing::Msaa2),
            Antialiasing::Ssaa16 => Some(Antialiasing::Ssaa8),
            Antialiasing::Ssaa8 => Some(Antialiasing::Ssaa4),
            Antialiasing::Ssaa4 => Some(Antialiasing::Ssaa2),
            Antialiasing::TaaSharpen => Some(Antialiasing::Taa),
            Antialiasing::Progressive128 => Some(Antialiasing::Progressive32),
            Antialiasing::Progressive32 => Some(Antialiasing::Progressive8),
            _ => Some(Antialiasing::Off),
        }
    }

    /// How many coverage samples a pixel has while the picture is drawn.
    pub fn coverage(self) -> u32 {
        match self {
            Antialiasing::Msaa2 => 2,
            Antialiasing::Msaa4 => 4,
            Antialiasing::Msaa8 => 8,
            _ => 1,
        }
    }

    /// How many times the whole picture is drawn, for a view that stands still.
    pub fn passes(self) -> u32 {
        match self {
            Antialiasing::Ssaa2 => 2,
            Antialiasing::Ssaa4 => 4,
            Antialiasing::Ssaa8 => 8,
            Antialiasing::Ssaa16 | Antialiasing::Taa | Antialiasing::TaaSharpen => 16,
            Antialiasing::Progressive8 => 8,
            Antialiasing::Progressive32 => 32,
            Antialiasing::Progressive128 => 128,
            _ => 1,
        }
    }

    /// Whether a view that stands still shows the mean of the pictures drawn so far, and
    /// gets better until all are in.
    pub fn refines(self) -> bool {
        self.temporal()
            || matches!(
                self,
                Antialiasing::Progressive8
                    | Antialiasing::Progressive32
                    | Antialiasing::Progressive128
            )
    }

    /// Whether a view that moves carries its last pictures along.
    pub fn temporal(self) -> bool {
        matches!(self, Antialiasing::Taa | Antialiasing::TaaSharpen)
    }
}

/// The shadows of a 3D view or Board Image, cheapest first.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Deserialize,
    Serialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Shadows {
    /// Neither cast shadows nor ambient occlusion.
    Off,
    /// Sharp edges: one test towards the middle of the key light.
    Hard,
    /// Edges softened by the same width everywhere, from a shadow map.
    Pcf,
    /// Edges that widen away from where a part touches the board, from a shadow map.
    Pcss,
    /// Traces 24 points of the key light: real soft edges, with some banding.
    StudioSoft,
    /// Traces 64 points of the key light: smoother edges.
    #[serde(rename = "area_64")]
    Area64,
    /// Area 64 with the light lost in gaps and corners: grounds the parts best, costs most.
    #[default]
    #[serde(rename = "area_64_ao")]
    Area64Ao,
}

impl Shadows {
    /// The default while the 3D view moves: the closest to the one at rest that a populated
    /// board turns smoothly with. The [`Default`] is the one at rest and of images.
    pub const MOVING: Shadows = Shadows::Pcss;

    /// Every treatment, cheapest first.
    pub const ALL: [Shadows; 7] = [
        Shadows::Off,
        Shadows::Hard,
        Shadows::Pcf,
        Shadows::Pcss,
        Shadows::StudioSoft,
        Shadows::Area64,
        Shadows::Area64Ao,
    ];

    /// The name Preferences, Commands and files use.
    pub fn name(self) -> &'static str {
        match self {
            Shadows::Off => "off",
            Shadows::Hard => "hard",
            Shadows::Pcf => "pcf",
            Shadows::Pcss => "pcss",
            Shadows::StudioSoft => "studio_soft",
            Shadows::Area64 => "area_64",
            Shadows::Area64Ao => "area_64_ao",
        }
    }

    /// What the editor uses where the GPU can't do this one; `None` for Off.
    pub fn fallback(self) -> Option<Shadows> {
        let at = Shadows::ALL.iter().position(|s| *s == self)?;
        at.checked_sub(1).map(|i| Shadows::ALL[i])
    }

    /// How many rays it traces for a point.
    pub fn rays(self) -> u32 {
        match self {
            Shadows::Off | Shadows::Pcf | Shadows::Pcss => 0,
            Shadows::Hard => 1,
            Shadows::StudioSoft => 24,
            Shadows::Area64 => 64,
            Shadows::Area64Ao => 64 + 24,
        }
    }

    /// Whether it reads a shadow map.
    pub fn mapped(self) -> bool {
        matches!(self, Shadows::Pcf | Shadows::Pcss)
    }
}
