//! Which Layers a PCB view draws, in what order and at what opacity.
//!
//! Each Layer is drawn opaque into a target of its own, then blended over what is below at
//! its opacity ([`Composite`]). Layers go bottom to top in physical order, with the active
//! Layer last. Viewing from the bottom mirrors the board, reverses the copper stack and
//! swaps the other sided Layers with their twins. Board Outline and the Mechanical Layers
//! follow, except that a sided Mechanical Layer goes under the stack while its side faces
//! away; then the drilled holes, then the Ratsnest while it is visible.

use reda_model::{Layer, LayerKind, Uuid};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::scene::SceneLayer;

/// How Layers other than the active one are drawn. A key cycles through the three.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InactiveLayers {
    /// At [`NORMAL_OPACITY`].
    #[default]
    Normal,
    /// At [`DIMMED_OPACITY`].
    Dimmed,
    /// Not drawn: single-Layer mode.
    Hidden,
}

/// The opacity of inactive Layers in [`InactiveLayers::Normal`] mode.
pub const NORMAL_OPACITY: f32 = 0.7;
/// The opacity of inactive Layers in [`InactiveLayers::Dimmed`] mode.
pub const DIMMED_OPACITY: f32 = 0.25;

/// What a PCB view shows of the board's Layers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayerView {
    /// The Layers shown, by UUID; `None` shows every Layer.
    pub visible: Option<Vec<Uuid>>,
    /// The Layer edited, drawn last at full opacity. With none, every Layer is inactive.
    pub active: Option<Uuid>,
    pub inactive: InactiveLayers,
    /// Seen from the bottom: the physical order is reversed (and the view mirrored).
    pub from_bottom: bool,
    /// Whether the Ratsnest is drawn.
    pub ratsnest: bool,
    /// Pinned Layers: still drawn, at [`NORMAL_OPACITY`], in single-Layer mode
    /// ([`InactiveLayers::Hidden`]), such as the Board Outline.
    pub pinned: Vec<Uuid>,
}

/// One Layer to draw, opaque into its own target, then blended at `opacity`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Composite {
    pub layer: SceneLayer,
    /// 0 (invisible) to 1 (opaque).
    pub opacity: f32,
}

impl Composite {
    pub const fn opaque(layer: SceneLayer) -> Composite {
        Composite {
            layer,
            opacity: 1.0,
        }
    }
}

/// The Layers of a board with `layers` (its Layer set, top to bottom) to draw for `view`,
/// bottom first.
pub fn board_composites(layers: &[Layer], view: &LayerView) -> Vec<Composite> {
    let shown = |l: &&Layer| view.visible.as_ref().is_none_or(|v| v.contains(&l.uuid));
    let mechanical = |l: &Layer| l.kind == LayerKind::Mechanical;
    let physical = |l: &&Layer| (l.side.is_some() && !mechanical(l)) || l.kind == LayerKind::Copper;
    // A sided Mechanical Layer has no twin: it goes under the stack while its side faces
    // away, and with the unsided Layers over it otherwise.
    let away = if view.from_bottom {
        reda_model::Side::Top
    } else {
        reda_model::Side::Bottom
    };
    let facing_away = |l: &&Layer| mechanical(l) && l.side == Some(away);
    // Top to bottom; drawing goes the other way.
    let mut physical: Vec<&Layer> = layers.iter().filter(physical).collect();
    physical.reverse();
    if view.from_bottom {
        // Outside the copper stack, sided Layers trade places with their twins.
        // An unpaired Layer keeps its position.
        let twin = |l: &Layer| {
            let other = match l.side? {
                reda_model::Side::Top => reda_model::Side::Bottom,
                reda_model::Side::Bottom => reda_model::Side::Top,
            };
            layers
                .iter()
                .find(|t| t.kind == l.kind && t.side == Some(other))
        };
        // The opposite face sees the entire copper stack in reverse, including
        // inner Layers with no opposite-side twin.
        let mut copper = layers.iter().filter(|l| l.kind == LayerKind::Copper);
        for l in &mut physical {
            *l = if l.kind == LayerKind::Copper {
                copper.next().expect("each copper position is visited once")
            } else {
                twin(l).unwrap_or(l)
            };
        }
    }
    let others = layers
        .iter()
        .filter(|l| !physical.contains(l) && !facing_away(l));
    let mut order: Vec<&Layer> = layers
        .iter()
        .filter(facing_away)
        .chain(physical.iter().copied())
        .chain(others)
        .filter(shown)
        .collect();
    if let Some(i) = order.iter().position(|l| Some(l.uuid) == view.active) {
        let active = order.remove(i);
        order.push(active);
    }
    let inactive = match view.inactive {
        InactiveLayers::Normal => Some(NORMAL_OPACITY),
        InactiveLayers::Dimmed => Some(DIMMED_OPACITY),
        InactiveLayers::Hidden => None,
    };
    let mut out: Vec<Composite> = order
        .into_iter()
        .filter_map(|l| {
            let opacity = if Some(l.uuid) == view.active {
                1.0
            } else if view.inactive == InactiveLayers::Hidden && view.pinned.contains(&l.uuid) {
                NORMAL_OPACITY
            } else {
                inactive?
            };
            Some(Composite {
                layer: SceneLayer::Board(l.uuid),
                opacity,
            })
        })
        .collect();
    out.push(Composite::opaque(SceneLayer::Drill));
    out.push(Composite::opaque(SceneLayer::Annotation));
    if view.ratsnest {
        out.push(Composite::opaque(SceneLayer::Ratsnest));
    }
    out
}
