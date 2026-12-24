//! Library elements: Symbols, Footprints and Parts, and the Library that holds
//! them.
//!
//! These are the shapes REDA stores in a Library folder and copies into a Project when a
//! Component is placed. Elements reference each other by UUID, across Libraries too, so a
//! Part names its Symbol and Footprints by UUID rather than by Library.

use reda_geom::{Bounds, Millideg, Nm, Point};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Body, Guide, ModelHash, ModelInfo, ModelUse, Pad, Uuid};

/// A Library's own description, stored in `<name>.redalib` at the root of its folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibraryInfo {
    pub uuid: Uuid,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// The schematic representation of a part: its Units, each with its Pins and graphics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Symbol {
    pub uuid: Uuid,
    pub name: String,
    pub description: String,
    /// The Designator prefix of Components placed from it, such as `R` or `U`.
    pub designator_prefix: String,
    /// In order: A, B, C… A single-unit Symbol has exactly one.
    pub units: Vec<Unit>,
    /// Every Pin of every Unit, sorted by UUID; [`Pin::unit`] says which Unit it is on.
    pub pins: Vec<Pin>,
    /// The body drawing of every Unit, sorted by UUID; [`SymbolGraphic::unit`] says which
    /// Unit it belongs to.
    pub graphics: Vec<SymbolGraphic>,
    /// Where an imported Symbol came from. Elements made in REDA have none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Box<Provenance>>,
}

impl Symbol {
    /// The Pins of one Unit, sorted by UUID.
    pub fn unit_pins(&self, unit: Uuid) -> impl Iterator<Item = &Pin> {
        self.pins.iter().filter(move |p| p.unit == unit)
    }
}

/// One independently placeable section of a Symbol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Unit {
    pub uuid: Uuid,
    /// Such as `A`, or `Power` for a power section.
    pub name: String,
}

/// A connection point of a Symbol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub uuid: Uuid,
    /// The Unit it belongs to.
    pub unit: Uuid,
    pub name: String,
    /// Unique across the Symbol; Pins map to the Pads with the same number unless the
    /// Part overrides it.
    pub number: String,
    pub electrical_type: PinType,
    /// The connection end of the Pin, relative to the Symbol origin.
    pub at: Point,
    /// The direction from the connection end towards the body, counter-clockwise from +x.
    pub rotation: Millideg,
    pub length: Nm,
    /// Whether the Pin's name is drawn.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub name_visible: bool,
    /// Whether the Pin's number is drawn.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub number_visible: bool,
    /// What the Pin is for, shown on hover. Left out when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The glyph drawn just inside the body edge, such as a clock wedge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inside_edge: Option<InsideEdge>,
    /// The glyph drawn just outside the body edge, such as an inversion dot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside_edge: Option<OutsideEdge>,
}

/// A Pin decoration just inside the body edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsideEdge {
    /// A clock input's wedge.
    Clock,
}

/// A Pin decoration just outside the body edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutsideEdge {
    /// An inversion circle.
    Dot,
    /// The active-low input flag.
    ActiveLowInput,
    /// The active-low output flag.
    ActiveLowOutput,
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A Pin's electrical type, which ERC checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PinType {
    Input,
    Output,
    Bidirectional,
    TriState,
    Passive,
    PowerIn,
    PowerOut,
    OpenCollector,
    OpenEmitter,
    NotConnected,
}

impl PinType {
    /// Every Pin type, in the order the pin-type matrix lists them.
    pub const ALL: &[PinType] = &[
        PinType::Input,
        PinType::Output,
        PinType::Bidirectional,
        PinType::TriState,
        PinType::Passive,
        PinType::PowerIn,
        PinType::PowerOut,
        PinType::OpenCollector,
        PinType::OpenEmitter,
        PinType::NotConnected,
    ];
}

/// The physical land pattern of a part. Coordinates are relative to its origin, and its
/// zero orientation follows IPC-7351.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Footprint {
    pub uuid: Uuid,
    pub name: String,
    pub description: String,
    /// The part's greatest height above the board, when known. Generators fill it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<Nm>,
    /// Sorted by UUID. Numbers may repeat: Pads that share a number belong to one Pin.
    pub pads: Vec<Pad>,
    /// Silkscreen, Courtyard and Assembly drawing, sorted by UUID.
    pub graphics: Vec<FootprintGraphic>,
    /// The field texts it draws, such as its Designator and value, sorted by UUID.
    pub texts: Vec<FootprintText>,
    /// Drawing aids for the Footprint editor, sorted by UUID, with a board's shape.
    /// Like `generator`, they live only in the
    /// Library's `.redafp`: a placed Footprint never brings them onto a board, and the
    /// copies Documents hold, and their hashes, leave them out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guides: Vec<Guide>,
    /// Its 3D Bodies, in order; every one is drawn and
    /// exported. Unlike `guides`, placed copies keep them, so a board's 3D view draws
    /// them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bodies: Vec<Body>,
    /// The generator Command and resolved params that made it. It lives only in the
    /// Library's `.redafp`: the copies Documents hold, and their hashes, leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator: Option<Box<FootprintGenerator>>,
    /// Where an imported Footprint came from. Elements made in REDA have none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Box<Provenance>>,
}

impl Footprint {
    /// The text that shows the Designator on the board: the first `Designator` entry on a
    /// Silkscreen Layer, or else the first `Designator` entry.
    pub fn designator_text(&self) -> Option<&FootprintText> {
        let designators = || self.texts.iter().filter(|t| t.field == DESIGNATOR_FIELD);
        designators()
            .find(|t| t.layer.is_silkscreen())
            .or_else(|| designators().next())
    }

    /// The Footprint as a Document copies it: without its `generator` and its `guides`,
    /// which only the Library file holds.
    pub fn as_copied(&self) -> Footprint {
        Footprint {
            generator: None,
            guides: Vec::new(),
            ..self.clone()
        }
    }

    /// The Body with `uuid`, if the Footprint has it.
    pub fn body(&self, uuid: Uuid) -> Option<&Body> {
        self.bodies.iter().find(|b| b.uuid() == uuid)
    }

    /// The top of its Bodies: the highest point any reaches above the board surface on
    /// its side, a Model Body's from its Model's box (`model` gives what is known of each
    /// Model as the Body uses it). `None` when that is not known: there is no Body, or one is a Model
    /// Body whose Model is missing or draws nothing, which may be the tallest.
    pub fn bodies_top(&self, model: &dyn Fn(&ModelUse) -> Option<ModelInfo>) -> Option<Nm> {
        let tops: Option<Vec<Nm>> = self.bodies.iter().map(|b| b.top(model)).collect();
        tops?.into_iter().max()
    }

    /// The Models its Model Bodies place, each once, in Body order.
    pub fn models(&self) -> Vec<&ModelHash> {
        let mut seen = Vec::new();
        for model in self.bodies.iter().filter_map(Body::model) {
            if !seen.contains(&model) {
                seen.push(model);
            }
        }
        seen
    }

    /// The Guide with `uuid`, if the Footprint has it.
    pub fn guide(&self, uuid: Uuid) -> Option<&Guide> {
        self.guides.iter().find(|g| g.uuid == uuid)
    }

    /// Its body box (v0.1 has no separate body object): the courtyard's bounding box, or
    /// with no courtyard a box around its copper and drawing, its field texts left out.
    /// `None` when it has neither.
    pub fn body_box(&self) -> Option<Bounds> {
        let courtyard = self
            .graphics
            .iter()
            .filter(|g| g.layer.is_courtyard())
            .filter_map(|g| g.shape.bounds())
            .reduce(Bounds::union);
        courtyard.or_else(|| {
            let pads = self.pads.iter().map(Pad::bounds);
            let drawing = self.graphics.iter().filter_map(|g| g.shape.bounds());
            pads.chain(drawing).reduce(Bounds::union)
        })
    }
}

/// The `field` of a [`FootprintText`] that draws the Designator.
pub const DESIGNATOR_FIELD: &str = "Designator";
/// The `field` of a [`FootprintText`] that draws the value.
pub const VALUE_FIELD: &str = "Value";

/// The text of field `field` on a Component with `designator` and `fields`: `Designator`
/// is the Designator, a built-in field matches its name in any case (`Value`, `MPN`), and
/// any other name is a free-form field. Empty when the Component does not have it.
pub fn field_text<'a>(field: &str, designator: &'a str, fields: &'a Fields) -> &'a str {
    if field == DESIGNATOR_FIELD {
        return designator;
    }
    match Fields::BUILT_IN
        .iter()
        .find(|name| name.eq_ignore_ascii_case(field))
    {
        Some(name) => fields.get(name),
        None => fields.get(field),
    }
}

/// The command and params that generated a Footprint, every value resolved, so running
/// them again gives the same Footprint unless the generator itself changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FootprintGenerator {
    /// The generator Command, such as `library.footprint.generate.chip`.
    pub command: String,
    pub params: serde_json::Value,
}

/// The Layers a Footprint draws on besides copper.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FootprintLayer {
    SilkscreenTop,
    SilkscreenBottom,
    CourtyardTop,
    CourtyardBottom,
    AssemblyTop,
    AssemblyBottom,
}

impl FootprintLayer {
    pub fn is_silkscreen(self) -> bool {
        matches!(
            self,
            FootprintLayer::SilkscreenTop | FootprintLayer::SilkscreenBottom
        )
    }

    pub fn is_courtyard(self) -> bool {
        matches!(
            self,
            FootprintLayer::CourtyardTop | FootprintLayer::CourtyardBottom
        )
    }

    pub fn is_assembly(self) -> bool {
        matches!(
            self,
            FootprintLayer::AssemblyTop | FootprintLayer::AssemblyBottom
        )
    }

    pub fn is_bottom(self) -> bool {
        matches!(
            self,
            FootprintLayer::SilkscreenBottom
                | FootprintLayer::CourtyardBottom
                | FootprintLayer::AssemblyBottom
        )
    }
}

/// One field text of a Footprint, on a Silkscreen or Assembly Layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FootprintText {
    pub uuid: Uuid,
    /// The field it shows: `Designator`, `Value` or any field name. A field the Component
    /// does not have draws nothing.
    pub field: String,
    /// The text anchor, relative to the Footprint origin; `style.justify` says how the
    /// text sits on it.
    pub at: Point,
    pub rotation: Millideg,
    #[serde(deserialize_with = "footprint_text_style")]
    pub style: TextStyle,
    pub layer: FootprintLayer,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub visible: bool,
}

impl FootprintText {
    /// The Designator text of a new Footprint: 1 mm high on the top Silkscreen, at the
    /// origin.
    pub fn designator(uuid: Uuid) -> FootprintText {
        FootprintText {
            uuid,
            field: DESIGNATOR_FIELD.to_owned(),
            at: Point::new(Nm(0), Nm(0)),
            rotation: Millideg(0),
            style: TextStyle::of_height(Nm::from_mm(1)),
            layer: FootprintLayer::SilkscreenTop,
            visible: true,
        }
    }

    /// The value text of a new Footprint: 1 mm high on the top Assembly Layer, at the
    /// origin.
    pub fn value(uuid: Uuid) -> FootprintText {
        FootprintText {
            field: VALUE_FIELD.to_owned(),
            layer: FootprintLayer::AssemblyTop,
            ..FootprintText::designator(uuid)
        }
    }
}

/// Footprint entries default to centre; free PCB text defaults to left/bottom.
fn footprint_text_style<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<TextStyle, D::Error> {
    let mut value = serde_json::Value::deserialize(deserializer)?;
    if let Some(fields) = value.as_object_mut() {
        fields
            .entry("justify")
            .or_insert_with(|| serde_json::json!({"h":"center","v":"center"}));
    }
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}

/// The shared style of free PCB text and Footprint field text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextStyle {
    /// The named family. A missing family draws as bundled Noto Sans.
    pub font: String,
    /// Capital height.
    pub height: Nm,
    /// Stroke-font pen width; outline fonts ignore it.
    pub thickness: Nm,
    #[serde(default)]
    pub justify: TextJustify,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knockout: Option<TextKnockout>,
}

impl TextStyle {
    pub const PEN: (i64, i64) = (3, 20);

    /// Centred Hershey text, the default for Footprint entries.
    pub fn of_height(height: Nm) -> TextStyle {
        TextStyle {
            font: crate::HERSHEY_FONT.to_owned(),
            height,
            thickness: Nm(height.0 * TextStyle::PEN.0 / TextStyle::PEN.1),
            justify: TextJustify::CENTER,
            knockout: None,
        }
    }
}

/// How a text block sits on its anchor. Bottom is the last line's baseline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextJustify {
    pub h: TextHJustify,
    pub v: TextVJustify,
}

impl TextJustify {
    pub const CENTER: Self = Self {
        h: TextHJustify::Center,
        v: TextVJustify::Center,
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextHJustify {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextVJustify {
    Top,
    Center,
    #[default]
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextKnockout {
    pub margin: Nm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TextFrame {
    pub width: Nm,
    pub height: Nm,
}

/// A drawn shape. Lines, arcs and outlines are stroked with the graphic's width.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    Line {
        start: Point,
        end: Point,
    },
    /// An axis-aligned rectangle between two opposite corners.
    Rect {
        start: Point,
        end: Point,
    },
    /// The arc from `start` around `center`, sweeping `sweep` counter-clockwise (negative
    /// is clockwise).
    Arc {
        center: Point,
        start: Point,
        sweep: Millideg,
    },
    Circle {
        center: Point,
        radius: Nm,
    },
    /// A closed polygon through its corners.
    Polygon {
        points: Vec<Point>,
    },
    Text {
        /// The text's anchor.
        at: Point,
        text: String,
        /// The text height.
        size: Nm,
        rotation: Millideg,
    },
}

impl Shape {
    /// A box around its points: arcs by their full circle, text by its anchor.
    pub fn bounds(&self) -> Option<Bounds> {
        match self {
            Shape::Line { start, end } | Shape::Rect { start, end } => {
                Bounds::of_points([*start, *end])
            }
            Shape::Arc { center, start, .. } => {
                let (dx, dy) = ((start.x - center.x).0 as f64, (start.y - center.y).0 as f64);
                Some(Bounds::around(*center, Nm(dx.hypot(dy).ceil() as i64)))
            }
            Shape::Circle { center, radius } => Some(Bounds::around(*center, *radius)),
            Shape::Polygon { points } => Bounds::of_points(points.iter().copied()),
            Shape::Text { at, .. } => Some(Bounds::of_point(*at)),
        }
    }

    /// The shape moved by `by`.
    pub fn translated(&self, by: Point) -> Shape {
        let mut shape = self.clone();
        match &mut shape {
            Shape::Line { start, end } | Shape::Rect { start, end } => {
                *start = *start + by;
                *end = *end + by;
            }
            Shape::Arc { center, start, .. } => {
                *center = *center + by;
                *start = *start + by;
            }
            Shape::Circle { center, .. } => *center = *center + by,
            Shape::Polygon { points } => points.iter_mut().for_each(|p| *p = *p + by),
            Shape::Text { at, .. } => *at = *at + by,
        }
        shape
    }
}

/// One shape of a Symbol Unit's body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SymbolGraphic {
    pub uuid: Uuid,
    /// The Unit it is drawn on.
    pub unit: Uuid,
    pub shape: Shape,
    /// The stroke width.
    pub width: Nm,
    /// Whether a closed shape is filled.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fill: bool,
}

/// One shape a Footprint draws on a non-copper Layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FootprintGraphic {
    pub uuid: Uuid,
    pub layer: FootprintLayer,
    pub shape: Shape,
    /// The stroke width.
    pub width: Nm,
    /// Whether a closed shape is filled.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fill: bool,
}

/// A Library definition that binds a Symbol to its alternate Footprints, with default
/// fields, a Component Type and the In BOM and In CPL defaults.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub uuid: Uuid,
    pub name: String,
    pub component_type: ComponentType,
    /// Whether its Components go into the BOM, by default. Stored explicitly, never
    /// inferred from the type.
    pub in_bom: bool,
    /// Whether its Components go into the CPL, by default. Stored explicitly, never
    /// inferred from the type.
    pub in_cpl: bool,
    /// Mechanical Parts may have none; Standard and Net Tie Parts need one.
    pub symbol: Option<Uuid>,
    /// The alternate Footprints, in order; the first is the default.
    pub footprints: Vec<Uuid>,
    pub fields: Fields,
    pub pin_map: PinMap,
    /// Where an imported Part came from. Elements made in REDA have none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Box<Provenance>>,
    /// The record in `models/` that says what the Part prints and in which finishes, by
    /// digest. Only a Part that a family
    /// makes has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<ModelHash>,
}

/// Where an imported Library element came from, kept with the element so its terms travel
/// with it: vendor parts stay under the vendor's terms after import.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    /// The service the files came from, such as `SnapMagic`, or `Unknown`.
    pub service: String,
    /// The service's terms of use, when known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub terms_url: String,
    /// Copyright lines found in the imported files, kept verbatim.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copyright: Vec<String>,
}

/// What kind of part a Part is: it decides what the Part needs and where it may be
/// placed, and gives the defaults for In BOM and In CPL, which are separate flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComponentType {
    /// An ordinary part: it needs a Symbol and a Footprint, and reaches the board only
    /// through Sync.
    Standard,
    /// A part with a Symbol, a Footprint or both, such as a screw, a heat sink or a
    /// mounting hole. It may be placed straight onto the board.
    Mechanical,
    /// A deliberate short between Nets, made of touching Pads. It syncs like a Standard
    /// part and is never Not Fitted.
    NetTie,
}

impl ComponentType {
    /// Every type, in the order editors list them.
    pub const ALL: [ComponentType; 3] = [
        ComponentType::Standard,
        ComponentType::Mechanical,
        ComponentType::NetTie,
    ];

    /// The type as messages name it: `Standard`, `Mechanical` or `Net Tie`.
    pub fn name(self) -> &'static str {
        match self {
            ComponentType::Standard => "Standard",
            ComponentType::Mechanical => "Mechanical",
            ComponentType::NetTie => "Net Tie",
        }
    }

    /// In BOM for a Part of this type, until it is edited.
    pub fn default_in_bom(self) -> bool {
        match self {
            ComponentType::Standard | ComponentType::Mechanical => true,
            ComponentType::NetTie => false,
        }
    }

    /// In CPL for a Part of this type, until it is edited.
    pub fn default_in_cpl(self) -> bool {
        match self {
            ComponentType::Standard => true,
            ComponentType::Mechanical | ComponentType::NetTie => false,
        }
    }

    /// Whether a part of this type needs both a Symbol and a Footprint. A Mechanical part
    /// needs only one of them.
    pub fn needs_symbol_and_footprint(self) -> bool {
        self != ComponentType::Mechanical
    }

    /// Whether a Component of this type may be Not Fitted. A Net Tie's copper is on the
    /// board either way.
    pub fn allows_not_fitted(self) -> bool {
        self != ComponentType::NetTie
    }
}

/// A Part's default fields, copied onto each Component placed from it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Fields {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub value: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub datasheet: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub manufacturer: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mpn: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub keywords: String,
    /// Free-form fields, such as `LCSC` or `DigiKey`, in the user's order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub custom: Vec<Field>,
}

impl Fields {
    /// The names of the built-in fields, as stored.
    pub const BUILT_IN: [&'static str; 6] = [
        "value",
        "description",
        "datasheet",
        "manufacturer",
        "mpn",
        "keywords",
    ];

    fn built_in(&self, name: &str) -> Option<&String> {
        Some(match name {
            "value" => &self.value,
            "description" => &self.description,
            "datasheet" => &self.datasheet,
            "manufacturer" => &self.manufacturer,
            "mpn" => &self.mpn,
            "keywords" => &self.keywords,
            _ => return None,
        })
    }

    fn built_in_mut(&mut self, name: &str) -> Option<&mut String> {
        Some(match name {
            "value" => &mut self.value,
            "description" => &mut self.description,
            "datasheet" => &mut self.datasheet,
            "manufacturer" => &mut self.manufacturer,
            "mpn" => &mut self.mpn,
            "keywords" => &mut self.keywords,
            _ => return None,
        })
    }

    /// The field called `name`: a built-in one by its stored name (see
    /// [`Fields::BUILT_IN`]), otherwise a free-form one. Empty when it is not set.
    pub fn get(&self, name: &str) -> &str {
        match self.built_in(name) {
            Some(value) => value,
            None => self
                .custom
                .iter()
                .find(|f| f.name == name)
                .map_or("", |f| f.value.as_str()),
        }
    }

    /// Sets the field called `name`. An empty value clears a built-in field and removes a
    /// free-form one; a changed free-form field keeps its place, and a new one goes last.
    pub fn set(&mut self, name: &str, value: &str) {
        if let Some(field) = self.built_in_mut(name) {
            value.clone_into(field);
            return;
        }
        match self.custom.iter().position(|f| f.name == name) {
            Some(i) if value.is_empty() => {
                self.custom.remove(i);
            }
            Some(i) => value.clone_into(&mut self.custom[i].value),
            None if value.is_empty() => {}
            None => self.custom.push(Field {
                name: name.to_owned(),
                value: value.to_owned(),
            }),
        }
    }

    /// Every non-empty field value, built-in fields first.
    pub fn values(&self) -> impl Iterator<Item = &str> {
        [
            &self.value,
            &self.description,
            &self.datasheet,
            &self.manufacturer,
            &self.mpn,
            &self.keywords,
        ]
        .into_iter()
        .map(String::as_str)
        .chain(self.custom.iter().map(|f| f.value.as_str()))
        .filter(|v| !v.is_empty())
    }
}

/// One free-form field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    pub value: String,
}

/// The Part's exceptions to the implicit map, where a Pin connects to the Pads with its
/// own number, and the in-package length and delay of its Pins.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PinMap {
    /// Pins mapped to other Pads, or to several, or carrying an in-package value, sorted
    /// by Pin number.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<PinPads>,
    /// Pad numbers deliberately left unconnected, sorted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unconnected: Vec<String>,
}

impl PinMap {
    pub fn is_empty(&self) -> bool {
        self.pins.is_empty() && self.unconnected.is_empty()
    }

    /// The Pad numbers the Pin numbered `pin` reaches: its override's, or else its own.
    pub fn pads_of<'a>(&'a self, pin: &'a str) -> Vec<&'a str> {
        match self
            .pins
            .iter()
            .find(|o| o.pin == pin)
            .and_then(|o| o.pads.as_ref())
        {
            Some(pads) => pads.iter().map(String::as_str).collect(),
            None => vec![pin],
        }
    }

    /// The entry of the Pin numbered `pin`, if it has one.
    pub fn entry(&self, pin: &str) -> Option<&PinPads> {
        self.pins.iter().find(|o| o.pin == pin)
    }

    /// Whether the Pin numbered `pin` is mapped to Pads other than its own number.
    pub fn is_remapped(&self, pin: &str) -> bool {
        self.entry(pin).is_some_and(|o| o.pads.is_some())
    }

    /// The in-package length and delay of the Pin numbered `pin`.
    pub fn package_of(&self, pin: &str) -> Package {
        self.entry(pin)
            .map_or_else(Package::default, PinPads::package)
    }
}

/// One Pin's entry: an explicit set of Pads, its in-package length and delay, or both.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PinPads {
    pub pin: String,
    /// The Pads it connects to; left out when the Pin keeps the Pads with its own number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pads: Option<Vec<String>>,
    /// Its length inside the package, nm: what a rule in length adds at an end Pad.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_length: Option<Nm>,
    /// Its delay inside the package, fs: what a rule in time adds at an end Pad.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_delay: Option<i64>,
}

impl PinPads {
    /// An entry that maps Pin `pin` to `pads` and carries no in-package value.
    pub fn new(pin: impl Into<String>, pads: Vec<String>) -> PinPads {
        PinPads {
            pin: pin.into(),
            pads: Some(pads),
            package_length: None,
            package_delay: None,
        }
    }

    pub fn package(&self) -> Package {
        Package {
            length: self.package_length,
            delay: self.package_delay,
        }
    }

    /// Whether the entry says nothing: no Pads and no in-package value.
    pub fn is_empty(&self) -> bool {
        self.pads.is_none() && self.package().is_empty()
    }
}

/// A Pin's in-package length (nm) and delay (fs), either of which may be unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, JsonSchema)]
pub struct Package {
    /// nm; left out when unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<Nm>,
    /// fs; left out when unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay: Option<i64>,
}

impl Package {
    pub fn is_empty(&self) -> bool {
        self.length.is_none() && self.delay.is_none()
    }
}

/// One Library element of any kind. A Board Template has no editor: it is copied, deleted
/// and saved like the others, but never opened as an element.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryElement {
    Symbol(Symbol),
    Footprint(Footprint),
    Part(Part),
    BoardTemplate(Box<crate::BoardTemplate>),
}

impl LibraryElement {
    pub fn uuid(&self) -> Uuid {
        match self {
            LibraryElement::Symbol(s) => s.uuid,
            LibraryElement::Footprint(f) => f.uuid,
            LibraryElement::Part(p) => p.uuid,
            LibraryElement::BoardTemplate(t) => t.uuid,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            LibraryElement::Symbol(s) => &s.name,
            LibraryElement::Footprint(f) => &f.name,
            LibraryElement::Part(p) => &p.name,
            LibraryElement::BoardTemplate(t) => &t.name,
        }
    }
}

/// Where an open Library element came from: its Library, and whether that Library may be
/// changed (the starter Library may not).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElementSource {
    pub library: Uuid,
    pub read_only: bool,
}
