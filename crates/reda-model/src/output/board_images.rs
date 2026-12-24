//! What a Board Image is drawn with: the face views, the
//! Show set and the background. `document.render` in 3D takes these as params, and an
//! Output Job keeps them as its `board_images` block ([`BoardImagesOptions`]), one PNG per
//! view. Every opacity is a whole percent ([`ShowRow`]), since the files hold integers
//! only, and the Commands take it so too: what a job is given is what it keeps.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::quality::{Antialiasing, Shadows};

/// The 3D view's face views, as the 3D view, Board Images and `view.3d.look` name them:
/// each looks along an axis from its end (+Z `top`, −Z `bottom`, −Y `front`, +Y `back`,
/// −X `left`, +X `right`), and the three-quarter view. `bottom` is the board turned over
/// left to right, so text on the bottom reads.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum FaceView {
    Top,
    Bottom,
    Front,
    Back,
    Left,
    Right,
    ThreeQuarter,
}

impl FaceView {
    /// Every face view, in the order the 3D view menu lists them.
    pub const ALL: [FaceView; 7] = [
        FaceView::Top,
        FaceView::Bottom,
        FaceView::Front,
        FaceView::Back,
        FaceView::Left,
        FaceView::Right,
        FaceView::ThreeQuarter,
    ];

    /// The name Commands and files use: `top`, `bottom`, `front`, `back`, `left`,
    /// `right`, `three_quarter`.
    pub fn name(self) -> &'static str {
        match self {
            FaceView::Top => "top",
            FaceView::Bottom => "bottom",
            FaceView::Front => "front",
            FaceView::Back => "back",
            FaceView::Left => "left",
            FaceView::Right => "right",
            FaceView::ThreeQuarter => "three_quarter",
        }
    }

    pub fn from_name(name: &str) -> Option<FaceView> {
        FaceView::ALL.into_iter().find(|f| f.name() == name)
    }
}

/// The kinds of object the Show set switches, as the 3D view, `view.3d.show` and
/// [`RenderShow`]'s keys name them.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ShowKind {
    Bodies,
    Silkscreen,
    Copper,
    Board,
    SolderMask,
    /// Height Areas: Keepouts with a `max_height` (component-height.md#in-3d).
    HeightAreas,
    /// A mark around each Component whose Model is missing. Only an editor draws it: no
    /// image or export has it.
    MissingModels,
}

impl ShowKind {
    /// Every kind, in the menu's order.
    pub const ALL: [ShowKind; 7] = [
        ShowKind::Bodies,
        ShowKind::Silkscreen,
        ShowKind::Copper,
        ShowKind::Board,
        ShowKind::SolderMask,
        ShowKind::HeightAreas,
        ShowKind::MissingModels,
    ];

    /// The name Commands and files use: `bodies`, `silkscreen`, `copper`, `board`,
    /// `solder_mask`, `height_areas`, `missing_models`.
    pub fn name(self) -> &'static str {
        match self {
            ShowKind::Bodies => "bodies",
            ShowKind::Silkscreen => "silkscreen",
            ShowKind::Copper => "copper",
            ShowKind::Board => "board",
            ShowKind::SolderMask => "solder_mask",
            ShowKind::HeightAreas => "height_areas",
            ShowKind::MissingModels => "missing_models",
        }
    }

    /// The kind named `name`.
    pub fn from_name(name: &str) -> Option<ShowKind> {
        ShowKind::ALL.into_iter().find(|k| k.name() == name)
    }

    /// Whether it has an opacity as well as a switch: the solder mask, Height Areas and
    /// Missing Models have a switch only.
    pub fn fades(self) -> bool {
        !matches!(
            self,
            ShowKind::SolderMask | ShowKind::HeightAreas | ShowKind::MissingModels
        )
    }
}

/// The Show set as `document.render`, `output.job.add`/`set` and an Output Job take it,
/// as in the 3D view menu: each kind left out stays as it is by default (on at full
/// opacity; Height Areas off). Each opacity is a whole percent, since the files hold
/// integers only, so a job keeps and gives back just what a Command gave it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenderShow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bodies: Option<ShowRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silkscreen: Option<ShowRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copper: Option<ShowRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board: Option<ShowRow>,
    /// The solder mask, on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solder_mask: Option<bool>,
    /// The Height Areas, on or off; off by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_areas: Option<bool>,
}

/// One kind of the Show set: drawn or not, and how opaque in whole percent, 0 (clear) to
/// 100.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    /// Whole percent, 0 (clear) to 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 100))]
    pub opacity: Option<u8>,
}

/// Full opacity, in percent.
pub const FULL_OPACITY: u8 = 100;

/// `percent` as the 0 to 1 the renderer draws with.
pub fn opacity_fraction(percent: u8) -> f32 {
    f32::from(percent) / f32::from(FULL_OPACITY)
}

/// The whole percent nearest `fraction`, an opacity from 0 to 1 as the renderer holds it.
pub fn opacity_percent(fraction: f32) -> u8 {
    (fraction.clamp(0.0, 1.0) * f32::from(FULL_OPACITY)).round() as u8
}

impl RenderShow {
    /// The kind whose opacity is past 100 percent, with its key, if one is.
    pub fn bad_opacity(&self) -> Option<(&'static str, u8)> {
        [
            (ShowKind::Bodies, self.bodies),
            (ShowKind::Silkscreen, self.silkscreen),
            (ShowKind::Copper, self.copper),
            (ShowKind::Board, self.board),
        ]
        .into_iter()
        .find_map(|(kind, row)| {
            let key = kind.name();
            let opacity = row?.opacity?;
            (opacity > FULL_OPACITY).then_some((key, opacity))
        })
    }

    /// Whether every kind is as it is by default, so a job leaves `show` out.
    pub fn is_default(&self) -> bool {
        self.normalized() == RenderShow::default()
    }

    /// `self` with `given`'s keys laid on top, key by key: what a job's Show set becomes
    /// when `output.job.set` gives some of it. The opacities are checked first
    /// ([`RenderShow::bad_opacity`]).
    pub fn merged(self, given: &RenderShow) -> RenderShow {
        let row = |kept: Option<ShowRow>, given: Option<ShowRow>| {
            let Some(given) = given else {
                return kept;
            };
            let kept = kept.unwrap_or_default();
            Some(ShowRow {
                on: given.on.or(kept.on),
                opacity: given.opacity.or(kept.opacity),
            })
        };
        RenderShow {
            bodies: row(self.bodies, given.bodies),
            silkscreen: row(self.silkscreen, given.silkscreen),
            copper: row(self.copper, given.copper),
            board: row(self.board, given.board),
            solder_mask: given.solder_mask.or(self.solder_mask),
            height_areas: given.height_areas.or(self.height_areas),
        }
    }

    /// The same Show set with every key that holds its default left out.
    pub fn normalized(self) -> RenderShow {
        let row = |r: Option<ShowRow>| {
            let r = r?;
            let r = ShowRow {
                on: r.on.filter(|on| !on),
                opacity: r.opacity.filter(|o| *o != FULL_OPACITY),
            };
            (r != ShowRow::default()).then_some(r)
        };
        RenderShow {
            bodies: row(self.bodies),
            silkscreen: row(self.silkscreen),
            copper: row(self.copper),
            board: row(self.board),
            solder_mask: self.solder_mask.filter(|on| !on),
            height_areas: self.height_areas.filter(|on| *on),
        }
    }
}

/// What a Board Image is drawn on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RenderBackground {
    /// The canvas background of the theme.
    #[default]
    Theme,
    /// Nothing: the PNG is clear where the board is not.
    Transparent,
}

/// An Output Job's Board images: one PNG per view, `<stem>-<view>.png` beside the zip.
/// Each key is left out of the file at its default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BoardImagesOptions {
    /// The views drawn, one image each: three-quarter, Top and Bottom by default.
    #[serde(default = "default_views", skip_serializing_if = "is_default_views")]
    pub views: Vec<FaceView>,
    /// The longer side in pixels, 1 to 8192; 2048 by default.
    #[serde(default = "default_size", skip_serializing_if = "is_default_size")]
    pub size: u32,
    /// `transparent` by default, or `theme` (the dark theme's canvas background).
    #[serde(default = "transparent", skip_serializing_if = "is_transparent")]
    pub background: RenderBackground,
    /// The Show set; everything on by default (Height Areas off).
    #[serde(default, skip_serializing_if = "RenderShow::is_default")]
    pub show: RenderShow,
    /// Not Fitted Components are drawn too; off by default.
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_not_fitted: bool,
    /// The manufacturers' logos that Parts brought with them are drawn; on by default.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub logos: bool,
    /// How the edges are smoothed, as `document.render` takes it; `progressive_32` by default.
    #[serde(default, skip_serializing_if = "is_default_level")]
    pub antialiasing: Antialiasing,
    /// How the shadows are drawn, as `document.render` takes it; `area_64_ao` by default.
    #[serde(default, skip_serializing_if = "is_default_level")]
    pub shadows: Shadows,
}

/// The views a new job draws.
pub const DEFAULT_VIEWS: [FaceView; 3] = [FaceView::ThreeQuarter, FaceView::Top, FaceView::Bottom];

/// The longer side a new job draws its images at.
pub const DEFAULT_BOARD_IMAGE_SIZE: u32 = 2048;

fn default_views() -> Vec<FaceView> {
    DEFAULT_VIEWS.to_vec()
}

fn is_default_views(views: &[FaceView]) -> bool {
    views == DEFAULT_VIEWS
}

fn default_size() -> u32 {
    DEFAULT_BOARD_IMAGE_SIZE
}

fn is_default_size(size: &u32) -> bool {
    *size == DEFAULT_BOARD_IMAGE_SIZE
}

fn transparent() -> RenderBackground {
    RenderBackground::Transparent
}

fn is_transparent(background: &RenderBackground) -> bool {
    *background == RenderBackground::Transparent
}

fn yes() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_default_level<T: Default + PartialEq>(level: &T) -> bool {
    *level == T::default()
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for BoardImagesOptions {
    fn default() -> BoardImagesOptions {
        BoardImagesOptions {
            views: default_views(),
            size: DEFAULT_BOARD_IMAGE_SIZE,
            background: RenderBackground::Transparent,
            show: RenderShow::default(),
            include_not_fitted: false,
            logos: true,
            antialiasing: Antialiasing::default(),
            shadows: Shadows::default(),
        }
    }
}

impl BoardImagesOptions {
    /// Whether these are the defaults, so a job leaves its `board_images` block out.
    pub fn is_default(&self) -> bool {
        is_default_views(&self.views)
            && is_default_size(&self.size)
            && is_transparent(&self.background)
            && self.show.is_default()
            && !self.include_not_fitted
            && self.logos
            && is_default_level(&self.antialiasing)
            && is_default_level(&self.shadows)
    }
}
