//! Pending text belongs to the PCB tab. Commit a field on Enter or focus loss, and
//! retain a rejected value so it can be corrected. Escape restores the stored value.
use std::collections::BTreeMap;

use egui::{Key, Role, Ui, WidgetInfo};
use reda_engine::model::{Uuid, geom::Nm};
use reda_engine::pcb::route::retrace::Moved;
use serde_json::{Value, json};

use crate::theme::TokensExt as _;
use crate::widgets::Tooltip as _;
use crate::{tr, widgets};

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum BoardField {
    Thickness,
    Finish,
    FinishThickness,
    MaskColor,
    SilkColor,
}

impl BoardField {
    pub fn key(self) -> &'static str {
        match self {
            Self::Thickness => "thickness",
            Self::Finish => "finish",
            Self::FinishThickness => "finish_thickness",
            Self::MaskColor => "mask_color",
            Self::SilkColor => "silk_color",
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum ViaField {
    Name,
    From,
    To,
    Hole,
    Micro,
    UnusedLayers,
}

impl ViaField {
    pub fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::From => "from",
            Self::To => "to",
            Self::Hole => "hole",
            Self::Micro => "micro",
            Self::UnusedLayers => "unused_layers",
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Land {
    Start,
    Middle,
    End,
}

impl Land {
    pub fn key(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Middle => "middle",
            Self::End => "end",
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum LayerField {
    Name,
    Role,
}

impl LayerField {
    pub fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Role => "role",
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum SheetField {
    Name,
    Kind,
    Thickness,
    Material,
    Dk,
    Df,
    TestFrequency,
}

impl SheetField {
    pub fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Kind => "kind",
            Self::Thickness => "thickness",
            Self::Material => "material",
            Self::Dk => "dk",
            Self::Df => "df",
            Self::TestFrequency => "test_frequency",
        }
    }
}

/// The outer side whose solder mask a [`MaskField`] edits.
#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Side {
    Top,
    Bottom,
}

impl Side {
    pub fn key(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum MaskField {
    Thickness,
    OverCopper,
    Dk,
    Df,
    TestFrequency,
}

impl MaskField {
    pub fn key(self) -> &'static str {
        match self {
            Self::Thickness => "thickness",
            Self::OverCopper => "thickness_over_copper",
            Self::Dk => "dk",
            Self::Df => "df",
            Self::TestFrequency => "test_frequency",
        }
    }
}

/// A value of an Impedance Profile itself, set through `pcb.stackup.profile.set`.
#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum ProfileField {
    Name,
    /// Ω.
    Target,
    /// Percent.
    Tolerance,
    /// Typed in GHz, sent in Hz.
    Frequency,
}

impl ProfileField {
    pub fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Target => "target",
            Self::Tolerance => "tolerance",
            Self::Frequency => "frequency",
        }
    }
}

/// A typed dimension of a profile row, set through `pcb.stackup.profile.set_row`.
#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Dim {
    Width,
    Gap,
    SideGap,
}

impl Dim {
    pub fn key(self) -> &'static str {
        match self {
            Self::Width => "width",
            Self::Gap => "gap",
            Self::SideGap => "side_gap",
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Field {
    Board(BoardField),
    Via(Uuid, ViaField),
    Land(Uuid, Land),
    Layer(Uuid, LayerField),
    Copper(Uuid),
    /// A copper Layer's etch factor, typed as a ratio such as 0.4.
    Etch(Uuid),
    /// Whether a copper Layer's etch trapezoid is turned over.
    EtchInverted(Uuid),
    Sheet(Uuid, SheetField),
    Mask(Side, MaskField),
    Profile(Uuid, ProfileField),
    /// A profile's row (profile, copper Layer) and the dimension typed into it.
    Row(Uuid, Uuid, Dim),
    /// Whether a profile's row (profile, copper Layer) is included.
    Included(Uuid, Uuid),
}

impl Field {
    /// A value of an Impedance Profile, shown in the cross-section pane.
    pub fn is_profile(&self) -> bool {
        matches!(self, Self::Profile(..) | Self::Row(..) | Self::Included(..))
    }

    pub fn command(self, value: Value) -> (&'static str, Value) {
        match self {
            Self::Land(uuid, _) => (
                "pcb.via_type.set",
                json!({"via_type":uuid,"diameter":value}),
            ),
            Self::Via(uuid, key) => (
                "pcb.via_type.set",
                json!({"via_type":uuid,(key.key()):value}),
            ),
            Self::Board(key) => ("pcb.stackup.set", json!({(key.key()): value})),
            Self::Layer(layer, key) => {
                ("pcb.layer.set", json!({"layer": layer, (key.key()): value}))
            }
            Self::Copper(layer) => (
                "pcb.stackup.set",
                json!({"copper": [{"layer": layer, "thickness": value}]}),
            ),
            Self::Etch(layer) => (
                "pcb.stackup.set",
                json!({"copper": [{"layer": layer, "etch": value}]}),
            ),
            Self::EtchInverted(layer) => (
                "pcb.stackup.set",
                json!({"copper": [{"layer": layer, "etch_inverted": value}]}),
            ),
            Self::Sheet(uuid, key) => (
                "pcb.stackup.set",
                json!({"dielectrics": [{"uuid": uuid, (key.key()): value}]}),
            ),
            Self::Mask(side, key) => (
                "pcb.stackup.set",
                json!({"mask": {(side.key()): {(key.key()): value}}}),
            ),
            Self::Profile(profile, key) => (
                super::profiles::SET,
                json!({"profile": profile, (key.key()): value}),
            ),
            Self::Row(profile, layer, dim) => (
                super::profiles::SET_ROW,
                json!({"profile": profile, "layer": layer, (dim.key()): value}),
            ),
            Self::Included(profile, layer) => (
                super::profiles::SET_ROW,
                json!({"profile": profile, "layer": layer, "included": value}),
            ),
        }
    }

    fn value(self, text: &str) -> Result<Value, String> {
        let text = text.trim();
        let blank = text.is_empty();
        match self {
            Self::Via(_, ViaField::Hole)
            | Self::Land(..)
            | Self::Copper(_)
            | Self::Board(BoardField::Thickness | BoardField::FinishThickness)
            | Self::Sheet(_, SheetField::Thickness)
            | Self::Mask(_, MaskField::Thickness | MaskField::OverCopper)
            | Self::Row(..) => {
                if blank
                    && matches!(
                        self,
                        Self::Sheet(..)
                            | Self::Land(_, Land::Middle | Land::End)
                            | Self::Board(BoardField::FinishThickness)
                            | Self::Row(..)
                    )
                {
                    return Ok(Value::Null);
                }
                let length = if text.ends_with(|c: char| c.is_ascii_digit() || c == '.') {
                    format!("{text}mm")
                } else {
                    text.to_owned()
                };
                let parsed = if matches!(self, Self::Copper(_)) {
                    Nm::parse_copper(&length)
                } else {
                    Nm::parse(&length)
                };
                parsed
                    .ok()
                    .filter(|n| n.0 > 0)
                    .map(|n| json!(n.0))
                    .ok_or_else(|| tr!("board-setup-positive"))
            }
            Self::Etch(_) if blank => Ok(json!(0)),
            Self::Etch(_) => scaled(text, 3)
                .map(|n| json!(n))
                .ok_or_else(|| tr!("stackup-electrical-number", places = 3)),
            Self::Profile(_, ProfileField::Name) => Ok(json!(text)),
            Self::Profile(_, key) => {
                let number = text
                    .trim_end_matches(['Ω', '%'])
                    .trim()
                    .trim_end_matches("GHz")
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite() && *n > 0.0)
                    .ok_or_else(|| tr!("stackup-profile-positive"))?;
                Ok(match key {
                    ProfileField::Frequency => json!((number * 1e9).round() as u64),
                    _ => json!(number),
                })
            }
            _ if blank => Ok(Value::Null),
            Self::Sheet(_, SheetField::Dk | SheetField::Df)
            | Self::Mask(_, MaskField::Dk | MaskField::Df) => {
                let dk = matches!(
                    self,
                    Self::Sheet(_, SheetField::Dk) | Self::Mask(_, MaskField::Dk)
                );
                let digits = if dk { 3 } else { 6 };
                scaled(text, digits)
                    .map(|n| json!(n))
                    .ok_or_else(|| tr!("stackup-electrical-number", places = digits))
            }
            Self::Sheet(_, SheetField::TestFrequency) | Self::Mask(_, MaskField::TestFrequency) => {
                text.parse::<u64>()
                    .map(|n| json!(n))
                    .map_err(|_| tr!("stackup-frequency-integer"))
            }
            _ => Ok(json!(text)),
        }
    }
}

fn scaled(text: &str, places: usize) -> Option<u32> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let fraction = fraction.trim_end_matches('0');
    if !text.bytes().any(|b| b.is_ascii_digit())
        || fraction.len() > places
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    format!("{whole}{fraction:0<places$}").parse().ok()
}

/// How [`View::styled`] draws a field.
#[derive(Clone, Copy, Default)]
pub(super) struct Look {
    /// Tabular digits.
    pub numeric: bool,
    /// The program's value, shown as the hint in the solved style.
    pub solved: bool,
    /// The unit at the trailing end.
    pub unit: Option<&'static str>,
    /// A fixed width; else the width there is.
    pub width: Option<f32>,
}

#[derive(Clone, Default)]
pub(super) struct View {
    pub selected: Option<Uuid>,
    pub scale: super::preview::Scale,
    pub section: Option<std::sync::Arc<super::preview::Cached>>,
    pub split_sheet: Option<Uuid>,
    pub apply_construction: Option<super::apply::Form>,
    pub save_construction: Option<super::construction::SaveForm>,
    pub pending: Option<super::types::Pending>,
    pub plane_offer: Option<Uuid>,
    pub plane_picker: Option<crate::pcb::plane::Picker>,
    pub layer_change: Option<super::layer_actions::Pending>,
    /// The solder mask row picked in the Layers table; the Stackup selection is then
    /// empty, as a mask is no Stackup entry.
    pub mask: Option<Side>,
    /// The Impedance Profile whose rows take over the cross-section pane.
    pub profile: Option<Uuid>,
    /// The picked row of that profile, by copper Layer.
    pub profile_row: Option<Uuid>,
    /// Whether the picked profile's expanded view, one wide table under the editor, is
    /// open. Closed by default.
    pub expanded: bool,
    /// The height the expanded view's content took when last drawn.
    pub table_height: Option<f32>,
    /// Per profile, the placed copper that is not at its figures, and the board state it
    /// was found at.
    pub moved: Option<(u64, BTreeMap<Uuid, Moved>)>,
    drafts: BTreeMap<Field, String>,
    errors: BTreeMap<Field, String>,
}

pub(super) struct Edits {
    document: Uuid,
    pub commands: Vec<(Option<Field>, &'static str, Value)>,
    /// The Board Setup page asked for, by its title, such as a "Used by" record's.
    pub page: Option<String>,
}
impl Edits {
    pub fn new(document: Uuid) -> Self {
        Self {
            document,
            commands: Vec::new(),
            page: None,
        }
    }
    pub fn select(&mut self, entry: Uuid) {
        self.commands.push((
            None,
            super::commands::SELECT,
            json!({"document": self.document, "entry":entry}),
        ));
    }

    /// Clears the Stackup selection, as picking a solder mask row does.
    pub fn deselect(&mut self) {
        self.commands.push((
            None,
            super::commands::SELECT,
            json!({"document": self.document, "entry": null}),
        ));
    }

    pub fn set(&mut self, field: Field, value: Value) {
        let (command, params) = field.command(value);
        self.commands.push((Some(field), command, params));
    }
}

impl View {
    /// Field borders identify the rejected cells. Their messages use the full pane width.
    pub fn problems(&self, ui: &mut Ui, board: bool) {
        self.problems_of(ui, |field| {
            matches!(field, Field::Board(_)) == board && !field.is_profile()
        });
    }

    /// The messages of the rejected fields `shown` picks.
    pub fn problems_of(&self, ui: &mut Ui, shown: impl Fn(&Field) -> bool) {
        let t = ui.tokens();
        for (field, error) in &self.errors {
            if shown(field) {
                ui.label(t.ty.body.rich(error).color(t.color.error.text));
            }
        }
    }

    pub fn settled(&mut self, field: Field, error: Option<String>) {
        if let Some(error) = error {
            self.errors.insert(field, error);
        } else {
            self.drafts.remove(&field);
            self.errors.remove(&field);
        }
    }

    pub fn text(
        &mut self,
        ui: &mut Ui,
        field: Field,
        stored: &str,
        hint: &str,
        label: &str,
        edits: &mut Edits,
    ) -> egui::Response {
        self.styled(ui, field, stored, hint, label, edits, Look::default())
    }

    /// [`View::text`] drawn as `look` says.
    #[expect(clippy::too_many_arguments)]
    pub fn styled(
        &mut self,
        ui: &mut Ui,
        field: Field,
        stored: &str,
        hint: &str,
        label: &str,
        edits: &mut Edits,
        look: Look,
    ) -> egui::Response {
        let id = ui.make_persistent_id(field);
        let mut text = self
            .drafts
            .get(&field)
            .map(String::as_str)
            .unwrap_or(stored)
            .to_owned();
        let had_focus = ui.memory(|m| m.has_focus(id));
        let escape = had_focus && ui.input(|i| i.key_pressed(Key::Escape));
        let mut widget = if look.numeric {
            widgets::number_field(&mut text)
        } else {
            widgets::text_field(&mut text)
        }
        .id(id)
        .width(look.width.unwrap_or_else(|| ui.available_width()))
        .hint(hint)
        .solved(look.solved)
        .invalid(self.errors.contains_key(&field));
        if let Some(unit) = look.unit {
            widget = widget.unit(unit);
        }
        let response = ui.add(widget);
        // A solved value is shown as the hint of an empty field: it is the value a
        // reader of the field sees.
        let value = (look.solved && text.is_empty()).then(|| hint.to_owned());
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::TextInput, true, label);
            info.current_text_value = value.clone();
            info
        });
        if escape {
            self.settled(field, None);
            response.surrender_focus();
        } else {
            if response.changed() {
                self.errors.remove(&field);
                if text == stored {
                    self.drafts.remove(&field);
                } else {
                    self.drafts.insert(field, text.clone());
                }
            }
            if response.lost_focus() && self.drafts.contains_key(&field) {
                match field.value(&text) {
                    Ok(value) => edits.set(field, value),
                    Err(error) => {
                        self.errors.insert(field, error);
                    }
                }
            }
        }
        if let Some(error) = self.errors.get(&field) {
            response.tooltip(error)
        } else {
            response
        }
    }
}
