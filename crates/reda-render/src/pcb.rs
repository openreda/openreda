//! Building the Scene of a PCB Document.
//!
//! What needs PCB behaviour (placed Footprint geometry, laid-out text, the Ratsnest, Zone
//! fill staleness) comes in as a [`BoardGeometry`], because this crate does not depend on
//! `reda-pcb`: the engine builds it. Everything else is read from the Document itself.

mod copper;
mod drawing;
mod labels;
mod rule_areas;
mod zones;

use std::collections::{BTreeMap, BTreeSet};

use reda_model::geom::{CornerRect, Millideg, Nm, Point};
use reda_model::{Hole, Layer, LayerKind, PadKind, PcbDocument, Project, Shape, Side, Uuid};
use reda_text::{Mesh, Segment};

use crate::color::{BoardColor, ColorKey};
use crate::scene::{Primitive, Scene, SceneLayer, SceneSource};

/// What a PCB Scene needs from `reda-pcb`, already worked out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoardGeometry {
    /// Every Pad on the board: Footprint Pads and Free Pads.
    pub pads: Vec<BoardPad>,
    /// Copper omitted on the board, as (owner, child Pad if placed, Layer).
    pub omitted_lands: BTreeSet<(Uuid, Option<Uuid>, Uuid)>,
    /// Every Footprint's drawing, on board Layers.
    pub graphics: Vec<BoardGraphic>,
    /// Every text on the board, laid out: free text, Designators and Footprint text.
    pub texts: Vec<BoardText>,
    /// The Ratsnest.
    pub ratsnest: Vec<RatsnestLine>,
    /// Each Zone's fill state, by Zone UUID; a Zone left out counts as never filled.
    pub zones: BTreeMap<Uuid, ZoneFillState>,
    /// The derived sheet-name labels over clusters of placed Footprints.
    pub sheet_labels: Vec<SheetLabel>,
    /// Resolved Solder Mask and Paste openings. `None` draws each Pad's copper shape on
    /// its mask and paste Layers; the Footprint editor gives the openings its preview
    /// resolves (library.md#footprint-editor).
    pub openings: Option<Vec<BoardOpening>>,
}

/// One Solder Mask or Paste opening of a Pad, already grown, shrunk or split.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardOpening {
    /// The Pad it opens over, as [`BoardPad::object`].
    pub object: Uuid,
    pub side: Side,
    /// Paste; otherwise Solder Mask.
    pub paste: bool,
    /// The Pad's anchor and turn, as [`BoardPad`]'s.
    pub at: Point,
    pub rotation: Millideg,
    /// The opening in the Pad's frame, about `at`.
    pub outline: CornerRect,
}

/// A view-only, derived label: a Schematic Sheet's name above that sheet's Footprints
/// lying entirely outside the Board Outline. Never saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetLabel {
    /// The sheet's Document UUID, which the label is tagged with.
    pub sheet: Uuid,
    pub name: String,
    /// The left end of the label's baseline: just above the group's top-left.
    pub at: Point,
}

/// How a board is drawn beyond its Document: the view's Net colour, label and Ratsnest
/// choices. The default is what `document.render` and outputs show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardStyle {
    /// Smart Track Ends (a Preference, on): a partly routed connection's Ratsnest line
    /// starts at the Track end rather than at the nearest Pad.
    pub smart_track_ends: bool,
    /// `F5`: Net colours on copper as well as on the Ratsnest; `None` leaves copper in
    /// its Layer's colour.
    pub net_colors: Option<NetColorStyle>,
    pub labels: NetLabels,
    /// Footprints whose Ratsnest lines are hidden (`pcb.ratsnest.show {footprints}`).
    pub hidden_ratsnest_footprints: std::collections::BTreeSet<Uuid>,
    /// Draw the fabricated Solder Mask and Paste openings (the resolved openings,
    /// v0.1 pcb.md#mask-and-paste) on the mask and paste Layers, rather than each Pad's
    /// copper shape. Off on the 2D canvas; the 3D Scene's 2D Scene turns it on, so the 3D
    /// mask is the one the fab makes.
    pub fab_openings: bool,
}

impl Default for BoardStyle {
    fn default() -> BoardStyle {
        BoardStyle {
            smart_track_ends: true,
            net_colors: None,
            labels: NetLabels::default(),
            hidden_ratsnest_footprints: Default::default(),
            fab_openings: false,
        }
    }
}

/// How Net colours show on copper (Preferences).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetColorStyle {
    pub pattern: NetColorPattern,
    pub zoom_out: NetColorZoomOut,
}

/// The pattern Net colour is laid over copper in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetColorPattern {
    /// The whole copper in the Net's colour.
    #[default]
    Solid,
    /// Alternate screen cells in the Net's colour, the Layer's colour between.
    Checker,
}

/// What copper shows when zoomed out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetColorZoomOut {
    /// The Net colour stays.
    #[default]
    NetColor,
    /// The Layer colour comes back once [`NET_COLOR_ZOOM_OUT`] is too small to read.
    LayerColor,
}

/// The length that, under the canvas's minimum label size on screen, hands copper back
/// to its Layer colour in [`NetColorZoomOut::LayerColor`]: 1 mm.
pub const NET_COLOR_ZOOM_OUT: Nm = Nm(1_000_000);

/// The view-only Net name labels, each hidden below the usual minimum on-screen size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetLabels {
    /// Net names on Pads.
    pub pad_nets: bool,
    /// Net names on Vias.
    pub via_nets: bool,
    pub via_spans: bool,
    /// Net names repeated along Tracks, rather than once in the middle.
    pub repeated_net_names: bool,
}

impl Default for NetLabels {
    fn default() -> NetLabels {
        NetLabels {
            pad_nets: true,
            via_nets: true,
            via_spans: false,
            repeated_net_names: false,
        }
    }
}

/// A Pad placed on the board.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardPad {
    pub child: Option<crate::Child>,
    /// What selecting the Pad selects: its Footprint instance, or the Free Pad.
    pub object: Uuid,
    pub number: String,
    pub kind: PadKind,
    /// The anchor, where the hole is.
    pub at: Point,
    pub rotation: Millideg,
    /// The copper outline in the Pad's frame on the board, about `at`.
    pub outline: CornerRect,
    /// Physical inner and bottom outlines when different from the top.
    pub middle: Option<CornerRect>,
    pub bottom: Option<CornerRect>,
    /// The hole, its slot turned in the Pad's frame.
    pub hole: Option<Hole>,
    /// The copper side of an SMD Pad; `None` for a Pad with a hole.
    pub side: Option<Side>,
    pub net: Option<Uuid>,
}

impl BoardPad {
    fn outline_on(&self, side: Option<Side>) -> &CornerRect {
        match side {
            Some(Side::Top) => None,
            Some(Side::Bottom) => self.bottom.as_ref(),
            None => self.middle.as_ref(),
        }
        .unwrap_or(&self.outline)
    }

    /// The centre of the copper on the board.
    pub fn copper_center(&self) -> Point {
        (self.outline.center + self.at).rotated_about(self.at, self.rotation)
    }
}

/// A Footprint's drawn shape, on a board Layer. Text shapes come as [`BoardText`]s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardGraphic {
    /// The Footprint instance, or the Dimension it draws.
    pub object: Uuid,
    pub layer: Uuid,
    pub shape: Shape,
    pub width: Nm,
    pub fill: bool,
}

/// Text laid out on the board.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardText {
    pub align: crate::Align,
    /// Optional independent field text identity beneath its owning Footprint.
    pub child: Option<crate::Child>,
    /// The text object, or the Footprint instance for its Designator and text.
    pub object: Uuid,
    pub layer: Uuid,
    pub text: String,
    /// Where the text is anchored.
    pub at: Point,
    /// Capital height.
    pub height: Nm,
    pub rotation: Millideg,
    /// Stroke-font pen strokes, drawn `stroke_width` wide.
    pub strokes: Vec<Segment>,
    pub stroke_width: Nm,
    /// Outline-font glyphs, filled.
    pub fill: Mesh,
}

/// One line of the Ratsnest: copper of `net` still to be joined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RatsnestLine {
    pub net: Uuid,
    pub from: Point,
    pub to: Point,
    /// The Footprint each end is on, if it ends on a Footprint's Pad.
    pub footprints: [Option<Uuid>; 2],
}

/// Whether a Zone's stored fill matches the board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ZoneFillState {
    /// Filled from the board as it is: drawn in the Layer's colour.
    Filled,
    /// Filled, but the board changed since: drawn dimmed.
    Stale,
    /// Never filled: only the outline is drawn.
    #[default]
    Unfilled,
}

/// The Scene of PCB Document `document`, or `None` when the Project has no such PCB.
///
/// Each Layer's items go in this order, so later kinds draw over earlier ones: Zone fills,
/// Zone outlines, Tracks, Pads, Vias, Footprint and free drawing, text, the Board Outline
/// and cutouts, then the view-only labels (Pad numbers, Net names on Pads and Tracks).
/// Rule Areas, which have no Layer, go on [`SceneLayer::Annotation`] with the sheet-name
/// labels.
/// Holes go on [`SceneLayer::Drill`] and the Ratsnest on [`SceneLayer::Ratsnest`].
pub fn pcb_scene(project: &Project, document: Uuid, geometry: &BoardGeometry) -> Option<Scene> {
    pcb_scene_styled(project, document, geometry, &BoardStyle::default())
}

/// [`pcb_scene`] drawn in `style`: the canvas's Net colours, labels and Ratsnest hiding.
pub fn pcb_scene_styled(
    project: &Project,
    document: Uuid,
    geometry: &BoardGeometry,
    style: &BoardStyle,
) -> Option<Scene> {
    build(project, document, geometry, style, None)
}

/// The part of a PCB Scene an edit of Tracks and Vias draws again: what
/// [`pcb_scene_part`] draws. Every item of these objects goes in the part, so it replaces
/// their items in the whole Scene ([`Scene::patch`](crate::Scene::patch)).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScenePart {
    /// Tracks: their copper, Net labels and Teardrops.
    pub tracks: BTreeSet<Uuid>,
    /// Vias: their copper, holes and labels.
    pub vias: BTreeSet<Uuid>,
    /// Zones: their fill (in their fill state) and outline.
    pub zones: BTreeSet<Uuid>,
    /// Nets whose Ratsnest lines are drawn.
    pub nets: BTreeSet<Uuid>,
    /// Free Pads (whose lands an edit can keep or omit): their copper, mask, paste, hole
    /// and labels.
    pub free_pads: BTreeSet<Uuid>,
}

impl ScenePart {
    /// Every object whose items the part holds: what a patch takes out of the Scene.
    pub fn objects(&self) -> BTreeSet<Uuid> {
        (self.tracks.iter())
            .chain(&self.vias)
            .chain(&self.zones)
            .chain(&self.nets)
            .chain(&self.free_pads)
            .copied()
            .collect()
    }
}

/// The items of `part` in PCB Document `document`'s Scene, as [`pcb_scene_styled`] draws
/// them and in its order, from `geometry` holding only what the part needs: its Free
/// Pads, the Ratsnest lines of its Nets, its Zones' fill states and the board's omitted
/// lands. `None` when the Project has no such PCB.
pub fn pcb_scene_part(
    project: &Project,
    document: Uuid,
    geometry: &BoardGeometry,
    style: &BoardStyle,
    part: &ScenePart,
) -> Option<Scene> {
    build(project, document, geometry, style, Some(part))
}

fn build(
    project: &Project,
    document: Uuid,
    geometry: &BoardGeometry,
    style: &BoardStyle,
    only: Option<&ScenePart>,
) -> Option<Scene> {
    let pcb = project.pcb_document(document)?;
    let mut b = Builder {
        scene: Scene::new(SceneSource::Pcb(document)),
        pcb,
        layers: pcb.layers().layers.iter().map(|l| (l.uuid, l)).collect(),
        style,
        only: Only(only),
    };
    zones::build(&mut b, project.zone_fills(document), &geometry.zones);
    copper::tracks(&mut b);
    copper::pads(&mut b, geometry);
    copper::vias(&mut b, geometry);
    drawing::graphics(&mut b, &geometry.graphics);
    drawing::texts(&mut b, &geometry.texts);
    if only.is_none() {
        drawing::outline(&mut b);
    }
    labels::pads(&mut b, &geometry.pads);
    labels::tracks(&mut b);
    copper::holes(&mut b, &geometry.pads);
    labels::drilled_pads(&mut b, &geometry.pads);
    labels::vias(&mut b);
    if only.is_none() {
        rule_areas::build(&mut b);
    }
    drawing::sheet_labels(&mut b, &geometry.sheet_labels);
    drawing::ratsnest(&mut b, &geometry.ratsnest);
    Some(b.scene)
}

pub(crate) struct Builder<'a> {
    scene: Scene,
    pcb: &'a PcbDocument,
    layers: BTreeMap<Uuid, &'a Layer>,
    style: &'a BoardStyle,
    /// Draws only this part, when set; the whole board otherwise.
    only: Only<'a>,
}

/// The part a build draws, if not the whole board: copied out of the [`Builder`] to
/// filter what it walks while it pushes.
#[derive(Clone, Copy)]
pub(crate) struct Only<'a>(Option<&'a ScenePart>);

impl<'a> Only<'a> {
    /// Whether the build is of a part only: the board's own drawing (free graphics, the
    /// outline, Rule Areas, Zone Cutouts and Keepouts) is left out.
    fn partial(self) -> bool {
        self.0.is_some()
    }

    /// The board's Tracks this build draws, in UUID order: a part's are looked up, so a
    /// part costs what it holds, not what the board does.
    fn tracks(self, pcb: &'a PcbDocument) -> Box<dyn Iterator<Item = &'a reda_model::Track> + 'a> {
        match self.0 {
            Some(part) => Box::new(part.tracks.iter().filter_map(|t| pcb.track(*t))),
            None => Box::new(pcb.tracks()),
        }
    }

    /// The board's Vias this build draws, as [`Only::tracks`].
    fn vias(self, pcb: &'a PcbDocument) -> Box<dyn Iterator<Item = &'a reda_model::Via> + 'a> {
        match self.0 {
            Some(part) => Box::new(part.vias.iter().filter_map(|v| pcb.via(*v))),
            None => Box::new(pcb.vias()),
        }
    }

    /// Whether Track `uuid` is drawn.
    fn draws_track(self, uuid: Uuid) -> bool {
        self.0.is_none_or(|p| p.tracks.contains(&uuid))
    }

    /// Whether Zone `uuid` is drawn.
    fn draws_zone(self, uuid: Uuid) -> bool {
        self.0.is_none_or(|p| p.zones.contains(&uuid))
    }
}

impl Builder<'_> {
    /// The colour of `net`, if it has one.
    fn net_color(&self, net: Option<Uuid>) -> Option<crate::Rgba> {
        let text = self.pcb.net(net?)?.color.as_deref()?;
        parse_hex(text)
    }

    /// Under `F5`, lays `net`'s colour over the copper items pushed since `first`.
    fn net_overlay(&mut self, net: Option<Uuid>, first: usize) {
        let Some(style) = self.style.net_colors else {
            return;
        };
        let Some(color) = self.net_color(net) else {
            return;
        };
        let look = crate::Look {
            checker: style.pattern == NetColorPattern::Checker,
            zoom_out: (style.zoom_out == NetColorZoomOut::LayerColor).then_some(NET_COLOR_ZOOM_OUT),
            ..crate::Look::default()
        };
        let overlay: Vec<_> = self.scene.items[first..]
            .iter()
            .filter(|i| matches!(i.layer, SceneLayer::Board(_)))
            .map(|i| crate::Item {
                color: ColorKey::Net(color),
                look,
                ..i.clone()
            })
            .collect();
        self.scene.items.extend(overlay);
    }

    /// Pushes onto a board Layer in that Layer's colour; nothing for an unknown Layer.
    fn on_layer(&mut self, object: Uuid, layer: Uuid, primitive: Primitive) {
        if let Some(l) = self.layers.get(&layer) {
            let color = BoardColor::for_layer(self.pcb, l);
            self.push(object, SceneLayer::Board(layer), color, primitive);
        }
    }

    fn push(&mut self, object: Uuid, layer: SceneLayer, color: BoardColor, primitive: Primitive) {
        self.scene
            .push(object, layer, ColorKey::Board(color), primitive);
    }

    /// The Layer of `kind` on `side`, if the board has one.
    fn find(&self, kind: LayerKind, side: Option<Side>) -> Option<Uuid> {
        self.pcb.layers().find(kind, side).map(|l| l.uuid)
    }

    fn layer(&self, uuid: Uuid) -> Option<&Layer> {
        self.layers.get(&uuid).copied()
    }

    /// A stroke along `points`, closing back to the first when `closed`.
    fn polyline(&mut self, object: Uuid, layer: Uuid, points: &[Point], width: Nm, closed: bool) {
        for w in points.windows(2) {
            self.on_layer(object, layer, capsule(w[0], w[1], width));
        }
        if closed && points.len() > 2 {
            let (first, last) = (points[0], points[points.len() - 1]);
            self.on_layer(object, layer, capsule(last, first, width));
        }
    }
}

/// `#rrggbb` as a colour.
pub fn parse_hex(text: &str) -> Option<crate::Rgba> {
    let hex = text.strip_prefix('#').filter(|h| h.len() == 6)?;
    let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    Some(crate::Rgba::rgb(byte(0)?, byte(2)?, byte(4)?))
}

fn capsule(a: Point, b: Point, width: Nm) -> Primitive {
    Primitive::Capsule { a, b, width }
}
