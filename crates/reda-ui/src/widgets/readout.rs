//! The readout on a Tool's bar: a figure is a
//! small label line over its value, and the label line carries the figure's marks as
//! words, not badges. A value is a flat text button where a key changes it, or text that
//! is only read. A value over its limit is in the warning colour with the limit after a
//! slash; a mode that fell back is a value in the warning colour too.
//!
//! ```ignore
//! widgets::readout_figure(ui, "Width", &[widgets::word("in BGA_U1", Ink::Plain)], None, |ui| {
//!     let value = ui.add(widgets::bar_value("0.25 mm"));
//!     let mode = ui.add(widgets::bar_value("preferred").small().ink(Ink::Muted));
//! });
//! ```

use egui::{Color32, Response, Role, Sense, Ui, Widget, pos2, vec2};

use super::glyph::Glyph;
use super::paint::{self, State};
use crate::theme::{Text, Tokens, TokensExt as _};

/// Inside a bar value, sideways.
pub const READOUT_PAD: f32 = 6.0;
/// Between the parts of a value (the value and its limit) and the words of a label line.
pub const READOUT_PART_GAP: f32 = 4.0;
/// Between a figure's label line and its value.
const LABEL_GAP: f32 = 1.0;
/// The side of the clear button in a label line.
const CLEAR_SIDE: f32 = 16.0;

/// The colour a run of readout text is drawn in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ink {
    #[default]
    Plain,
    /// Labels, units' limits and mode words.
    Muted,
    /// A mark naming where a value comes from (an Impedance Profile, "remembered").
    Accent,
    /// A value over its limit, a fallback, "not impedance-controlled".
    Warning,
}

impl Ink {
    pub fn color(self, t: &Tokens) -> Color32 {
        let c = &t.color;
        match self {
            Ink::Plain => c.text.primary,
            Ink::Muted => c.text.muted,
            Ink::Accent => c.accent.text,
            Ink::Warning => c.warning.text,
        }
    }
}

/// A word of a label line: a mark such as an Impedance Profile's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub ink: Ink,
}

pub fn word(text: impl Into<String>, ink: Ink) -> Word {
    Word {
        text: text.into(),
        ink,
    }
}

/// A figure: its label line (`label` small and muted, then the `marks`, then a clear
/// button when `clear` names one) over what `values` adds in a row. Returns the clear
/// button's response, if there is one, and what `values` returned.
pub fn readout_figure<R>(
    ui: &mut Ui,
    label: &str,
    marks: &[Word],
    clear: Option<&str>,
    values: impl FnOnce(&mut Ui) -> R,
) -> (Option<Response>, R) {
    let t = ui.tokens();
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, LABEL_GAP);
        // The label line is a line of text, not of controls: no taller than its words.
        let interact = std::mem::replace(&mut ui.spacing_mut().interact_size.y, t.ty.small.line);
        let cleared = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = READOUT_PART_GAP;
                ui.add_space(READOUT_PAD - READOUT_PART_GAP);
                let words: Vec<Word> = std::iter::once(word(label, Ink::Muted))
                    .chain(marks.iter().cloned())
                    .collect();
                label_line(ui, &t, &words);
                clear.map(|name| clear_button(ui, &t, name))
            })
            .inner;
        ui.spacing_mut().interact_size.y = interact;
        let inner = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                values(ui)
            })
            .inner;
        (cleared, inner)
    })
    .inner
}

/// The words of a label line in the small face, each in its ink.
fn label_line(ui: &mut Ui, t: &Tokens, words: &[Word]) -> Response {
    let galleys: Vec<_> = words
        .iter()
        .filter(|w| !w.text.is_empty())
        .map(|w| paint::galley(ui, &t.ty.small, &w.text, w.ink.color(t)))
        .collect();
    let width = galleys.iter().map(|g| g.size().x).sum::<f32>()
        + READOUT_PART_GAP * galleys.len().saturating_sub(1) as f32;
    let (rect, response) =
        ui.allocate_exact_size(vec2(width.ceil(), t.ty.small.line), Sense::hover());
    let text: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
    crate::a11y::name(&response, Role::Label, true, &text.join(" "), None, None);
    let mut x = rect.left();
    for g in galleys {
        let width = g.size().x;
        let y = (rect.center().y - g.size().y / 2.0).round();
        ui.painter()
            .galley(pos2(x.round(), y), g, Color32::PLACEHOLDER);
        x += width + READOUT_PART_GAP;
    }
    response
}

/// The small clear button after a label line's words ("remembered" has one).
fn clear_button(ui: &mut Ui, t: &Tokens, name: &str) -> Response {
    let side = CLEAR_SIDE.min(t.ty.small.line + 2.0);
    let response = ui.add(super::glyph_button(Glyph::Close).side(side));
    crate::a11y::name(&response, Role::Button, true, name, None, None);
    response
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Face {
    Numeric,
    Strong,
    Small,
}

/// A value on a bar: a flat text button the height of a control, in the numeric face.
/// `.readout()` makes it text that is only read: no hover and no press.
pub fn bar_value(text: impl Into<String>) -> BarValue {
    BarValue {
        text: text.into(),
        limit: None,
        ink: Ink::Plain,
        face: Face::Numeric,
        click: true,
        state: State::Live,
    }
}

#[must_use = "add it with ui.add"]
pub struct BarValue {
    text: String,
    limit: Option<String>,
    ink: Ink,
    face: Face,
    click: bool,
    state: State,
}

impl BarValue {
    /// The colour of the value (not of its limit, which stays muted).
    pub fn ink(mut self, ink: Ink) -> Self {
        self.ink = ink;
        self
    }

    /// What the value runs against, shown after it as "/ 5.00 mm". A value over it is
    /// in the warning colour.
    pub fn limit(mut self, limit: impl Into<String>, over: bool) -> Self {
        self.limit = Some(format!("/ {}", limit.into()));
        if over {
            self.ink = Ink::Warning;
        }
        self
    }

    /// In the medium face: what is being routed.
    pub fn strong(mut self) -> Self {
        self.face = Face::Strong;
        self
    }

    /// In the small face: a mode word after a value.
    pub fn small(mut self) -> Self {
        self.face = Face::Small;
        self
    }

    /// Text that is only read.
    pub fn readout(mut self) -> Self {
        self.click = false;
        self
    }

    /// Draws one state whatever the pointer does: for the gallery.
    pub fn forced(mut self, state: State) -> Self {
        self.state = state;
        self
    }

    fn style<'t>(&self, t: &'t Tokens) -> &'t Text {
        match self.face {
            Face::Numeric => &t.ty.numeric,
            Face::Strong => &t.ty.body_strong,
            Face::Small => &t.ty.small,
        }
    }

    /// Whether it shows in the warning colour.
    pub fn warns(&self) -> bool {
        self.ink == Ink::Warning
    }
}

impl Widget for BarValue {
    fn ui(self, ui: &mut Ui) -> Response {
        let t = ui.tokens();
        paint::stated(ui, self.state, |ui| {
            let style = self.style(&t);
            let ink = self.ink.color(&t);
            let value = paint::galley(ui, style, &self.text, ink);
            let limit = self
                .limit
                .as_ref()
                .map(|l| paint::galley(ui, &t.ty.numeric_small, l, t.color.text.muted));
            let text_width = value.size().x
                + limit
                    .as_ref()
                    .map_or(0.0, |l| READOUT_PART_GAP + l.size().x);
            let size = vec2((text_width + 2.0 * READOUT_PAD).ceil(), t.control_height());
            let sense = if self.click {
                Sense::click()
            } else {
                Sense::hover()
            };
            let (rect, response) = ui.allocate_exact_size(size, sense);
            let enabled = ui.is_enabled();
            let name = match &self.limit {
                Some(limit) => format!("{} {limit}", self.text),
                None => self.text.clone(),
            };
            let role = if self.click {
                Role::Button
            } else {
                Role::Label
            };
            crate::a11y::name(&response, role, enabled, &name, None, None);
            if !ui.is_rect_visible(rect) {
                return response;
            }
            if self.click {
                let s = paint::seen(&response, self.state);
                let fill = paint::state_fill(&t, Color32::TRANSPARENT, s);
                ui.painter().rect_filled(rect, t.radius.control, fill);
                if s.focus {
                    paint::focus_ring(ui, &t, rect, t.radius.control);
                }
            }
            // The value and its limit share a baseline: the smaller face sits lower.
            let tall = value.size().y;
            let top = (rect.center().y - tall / 2.0).round();
            let mut x = rect.left() + READOUT_PAD;
            let value_width = value.size().x;
            ui.painter().galley(pos2(x.round(), top), value, ink);
            x += value_width + READOUT_PART_GAP;
            if let Some(limit) = limit {
                let y = top + (tall - limit.size().y) * 0.62;
                ui.painter()
                    .galley(pos2(x.round(), y.round()), limit, t.color.text.muted);
            }
            response
        })
    }
}
