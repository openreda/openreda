//! The rows of the Projects panel: one line per Project item, and the heading of a section
//! of them.
//!
//! A row reads from its leading end: the Icon of its type, a number, the name, marks right
//! after the name, and at the far end a muted fraction or an inline action. A name that
//! does not fit is cut in the middle ([`super::ellipsis`]); nothing else gives way, so the
//! columns of a list line up. The active item's row is accent across its width whichever
//! Panel holds the keyboard, neutral while the window is in the background, and keyboard
//! focus is a ring of its own.

use std::ops::Range;

use egui::text::LayoutJob;
use egui::{Align2, Color32, Id, Rect, Response, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};

use super::button::paint_icon;
use super::ellipsis::{self, Cut};
use super::glyph::{self, Glyph};
use super::paint;
use super::row::{CHEVRON_PULL, Selection, TREE_INDENT, ground};
use crate::theme::{Text, Tokens, TokensExt as _};

/// Between the parts of a row.
const PART_GAP: f32 = 5.0;
/// Between a name and the mark that belongs to it.
const MARK_GAP: f32 = 2.0;
/// The accent bar of the active row: its width, and how far it stays off the row's ends.
const BAR_WIDTH: f32 = 3.0;
const BAR_INSET: f32 = 5.0;
/// How far an inline action's fill stands off its text.
const ACTION_PAD: f32 = 4.0;
/// How much taller that fill is than the line its text is on.
const ACTION_PAD_Y: f32 = 2.0;
/// Above and below the hairline that starts a section.
const RULE_ABOVE: f32 = 4.0;
const RULE_BELOW: f32 = 3.0;

/// An action drawn in a row or a heading, in accent text: "+ Sheet", "Run", "Relink…".
#[derive(Clone)]
pub struct InlineAction {
    glyph: Option<Glyph>,
    text: String,
    name: String,
    enabled: bool,
}

/// The inline action that reads `text`; `name` is its accessible name.
pub fn inline_action(text: impl Into<String>, name: impl Into<String>) -> InlineAction {
    InlineAction {
        glyph: None,
        text: text.into(),
        name: name.into(),
        enabled: true,
    }
}

impl InlineAction {
    pub fn glyph(mut self, glyph: Glyph) -> Self {
        self.glyph = Some(glyph);
        self
    }

    /// A disabled action still senses the pointer, to say why in a tooltip.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    fn width(&self, ui: &Ui, t: &Tokens) -> f32 {
        let glyph = self.glyph.map_or(0.0, |_| glyph::BOX + MARK_GAP);
        glyph + paint::width(ui, &t.ty.caption_strong, &self.text)
    }

    /// Where the action goes in `row`, its text ending at `right`.
    fn rect(&self, ui: &Ui, t: &Tokens, row: Rect, right: f32) -> Rect {
        let height = t.ty.body.line + ACTION_PAD_Y;
        let width = self.width(ui, t) + 2.0 * ACTION_PAD;
        Rect::from_center_size(
            pos2(right + ACTION_PAD - width / 2.0, row.center().y),
            vec2(width, height),
        )
    }

    fn show(&self, ui: &Ui, t: &Tokens, id: Id, rect: Rect) -> Response {
        // It takes a drag too, so that one started on it never drags the row beneath.
        let sense = if self.enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let response = ui.interact(rect, id, sense);
        let enabled = self.enabled && ui.is_enabled();
        response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &self.name));
        if !ui.is_rect_visible(rect) {
            return response;
        }
        let mut s = paint::seen(&response, paint::State::Live);
        if !enabled {
            (s.hover, s.hover_fill) = (false, 0.0);
        }
        let ink = if enabled {
            t.color.accent.text
        } else {
            t.color.text.muted.gamma_multiply(t.opacity.disabled)
        };
        let fill = paint::state_fill(t, Color32::TRANSPARENT, s);
        ui.painter().rect_filled(rect, t.radius.mark, fill);
        let mut inner = rect.shrink2(vec2(ACTION_PAD, 0.0));
        if let Some(glyph) = self.glyph {
            let at = pos2(inner.left() + glyph::BOX / 2.0, rect.center().y);
            glyph.paint(ui.painter(), at, ink);
            inner.min.x += glyph::BOX + MARK_GAP;
        }
        let style = &t.ty.caption_strong;
        paint::text_in(ui, inner, Align2::LEFT_CENTER, style, &self.text, ink);
        if s.focus {
            paint::focus_ring(ui, t, rect.shrink(paint::RING_GAP), t.radius.mark);
        }
        response
    }
}

/// A Project item's row, named `name` with the Icon `icon`. Its id is the caller's, so
/// that focus can be given to a row before it is drawn.
pub fn item_row<'a>(id: Id, icon: &'a str, name: &'a str) -> ItemRow<'a> {
    ItemRow {
        id,
        name,
        icon,
        role: Role::TreeItem,
        found: &[],
        number: None,
        number_width: 0.0,
        dirty: false,
        mark: None,
        trailing: None,
        warning: false,
        action: None,
        on_demand: false,
        active: false,
        lit: false,
        muted: false,
        title: false,
        reserve: 0.0,
        sense: Sense::click(),
        description: String::new(),
    }
}

#[must_use = "call show"]
pub struct ItemRow<'a> {
    id: Id,
    name: &'a str,
    icon: &'a str,
    role: Role,
    found: &'a [Range<usize>],
    number: Option<(String, String)>,
    number_width: f32,
    dirty: bool,
    mark: Option<&'a str>,
    trailing: Option<(String, String)>,
    warning: bool,
    action: Option<InlineAction>,
    on_demand: bool,
    active: bool,
    lit: bool,
    muted: bool,
    title: bool,
    reserve: f32,
    sense: Sense,
    description: String,
}

/// What showing an [`ItemRow`] gave.
pub struct ItemRowResponse {
    pub response: Response,
    /// The inline action, while it shows.
    pub action: Option<Response>,
    /// The name was cut to fit. A row scrolled out of view does not say.
    pub shortened: bool,
}

/// The room of a row's parts.
struct Parts {
    icon: egui::Pos2,
    number: Rect,
    name: Rect,
    trailing: Rect,
    warning: egui::Pos2,
    action: Option<Rect>,
}

impl<'a> ItemRow<'a> {
    /// The parts of the name a search found, as byte ranges.
    pub fn found(mut self, found: &'a [Range<usize>]) -> Self {
        self.found = found;
        self
    }

    /// The muted number before the name, and what it means to a screen reader. `width`
    /// is the column's: the widest number of the list.
    pub fn number(mut self, text: String, spoken: String, width: f32) -> Self {
        self.number = Some((text, spoken));
        self.number_width = width;
        self
    }

    /// An asterisk right after the name: unsaved changes.
    pub fn dirty(mut self, dirty: bool) -> Self {
        self.dirty = dirty;
        self
    }

    /// The Icon with this key after the name.
    pub fn mark(mut self, key: Option<&'a str>) -> Self {
        self.mark = key;
        self
    }

    /// Small muted text at the far end, and what it means to a screen reader.
    pub fn trailing(mut self, text: String, spoken: String) -> Self {
        self.trailing = Some((text, spoken));
        self
    }

    /// The warning Glyph before the inline action.
    pub fn warning(mut self) -> Self {
        self.warning = true;
        self
    }

    /// An inline action at the far end.
    pub fn action(mut self, action: InlineAction) -> Self {
        self.action = Some(action);
        self
    }

    /// An inline action that shows while the row is hovered or has the keyboard.
    pub fn action_on_demand(mut self, action: InlineAction) -> Self {
        self.on_demand = true;
        self.action(action)
    }

    /// The item being worked on: accent across the row, whichever Panel has the focus.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Draws the focus ring though the row has no focus: its menu is open.
    pub fn lit(mut self, lit: bool) -> Self {
        self.lit = lit;
        self
    }

    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    /// The row that titles the panel, leaving `reserve` free at its far end for buttons.
    pub fn title(mut self, reserve: f32) -> Self {
        self.title = true;
        self.role = Role::Heading;
        self.reserve = reserve;
        self
    }

    pub fn sense(mut self, sense: Sense) -> Self {
        self.sense = sense;
        self
    }

    /// The item's status for a screen reader. The name stays the item's own.
    pub fn description(mut self, description: String) -> Self {
        self.description = description;
        self
    }

    /// The width a column of these numbers needs.
    pub fn number_column<'n>(ui: &Ui, numbers: impl IntoIterator<Item = &'n str>) -> f32 {
        let t = ui.tokens();
        (numbers.into_iter())
            .map(|n| paint::width(ui, &t.ty.numeric_small, n))
            .fold(0.0, f32::max)
            .ceil()
    }

    /// Whether the whole name fits the room `ui` has.
    pub fn fits(&self, ui: &Ui) -> bool {
        let t = ui.tokens();
        let row = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), self.height(&t)));
        let parts = self.parts(ui, &t, row, !self.on_demand);
        self.name_fits(ui, &t, parts.name.width(), None)
    }

    fn height(&self, t: &Tokens) -> f32 {
        if self.title {
            t.control_height()
        } else {
            t.row_height()
        }
    }

    fn name_style(&self, t: &Tokens) -> Text {
        if self.title {
            t.ty.panel_title.clone()
        } else if self.active {
            t.ty.title.clone()
        } else {
            t.ty.body.clone()
        }
    }

    /// What the marks after the name take.
    fn marks_width(&self, ui: &Ui, t: &Tokens) -> f32 {
        let star = match self.dirty {
            true => MARK_GAP + paint::width(ui, &t.ty.title, "*"),
            false => 0.0,
        };
        star + self.mark.map_or(0.0, |_| MARK_GAP + t.icon.small)
    }

    fn parts(&self, ui: &Ui, t: &Tokens, row: Rect, with_action: bool) -> Parts {
        let across = |left: f32, right: f32| {
            Rect::from_min_max(pos2(left, row.top()), pos2(right, row.bottom()))
        };
        let mut left = row.left() + t.space.row_x;
        let icon = pos2(left + t.icon.small / 2.0, row.center().y);
        left += t.icon.small + PART_GAP;
        let number = across(left, left + self.number_width);
        if self.number.is_some() {
            left = number.right() + PART_GAP;
        }
        let mut right = row.right() - t.space.row_x - self.reserve;
        let action = (self.action.as_ref().filter(|_| with_action))
            .map(|action| action.rect(ui, t, row, right));
        if let Some(action) = action {
            right = action.left();
        }
        let warning = pos2(right - glyph::BOX / 2.0, row.center().y);
        if self.warning {
            right -= glyph::BOX + MARK_GAP;
        }
        let mut trailing = across(right, right);
        if let Some((text, _)) = &self.trailing {
            trailing.min.x -= paint::width(ui, &t.ty.numeric_small, text);
            right = trailing.left() - PART_GAP;
        }
        Parts {
            icon,
            number,
            name: across(left, (right - self.marks_width(ui, t)).max(left)),
            trailing,
            warning,
            action,
        }
    }

    /// The name, or what `cut` leaves of it, with the found parts underlined.
    fn job(&self, t: &Tokens, cut: Option<Cut>, ink: Color32) -> LayoutJob {
        let style = self.name_style(t);
        let text = cut.map_or_else(|| self.name.to_owned(), |c| c.text(self.name));
        let found: Vec<Range<usize>> = match cut {
            None => self.found.to_vec(),
            Some(cut) => (self.found.iter())
                .flat_map(|range| cut.visible(self.name, range))
                .collect(),
        };
        let plain = style.format(ink);
        let mut marked = t.ty.title.format(t.color.accent.text);
        marked.underline = Stroke::new(t.stroke.hairline, t.color.accent.text);
        let mut job = LayoutJob::default();
        let mut at = 0;
        for range in found {
            if range.start > at {
                job.append(&text[at..range.start], 0.0, plain.clone());
            }
            job.append(&text[range.clone()], 0.0, marked.clone());
            at = range.end;
        }
        if at < text.len() {
            job.append(&text[at..], 0.0, plain);
        }
        job
    }

    fn name_fits(&self, ui: &Ui, t: &Tokens, room: f32, cut: Option<Cut>) -> bool {
        let job = self.job(t, cut, t.color.text.primary);
        ui.painter().layout_job(job).size().x <= room
    }

    /// The row while its name is edited: the Icon and the number, with `field` in the
    /// room of everything after them.
    pub fn show_edited<R>(self, ui: &mut Ui, field: impl FnOnce(&mut Ui) -> R) -> R {
        let t = ui.tokens();
        let size = vec2(ui.available_width(), self.height(&t));
        let (_, row) = ui.allocate_space(size);
        let parts = self.parts(ui, &t, row, false);
        self.paint_lead(ui, &t, &parts);
        // A field is a little taller than a row; it stands over the rows' padding.
        let room = Rect::from_min_max(
            pos2(parts.name.left(), row.center().y - t.control_height() / 2.0),
            pos2(row.right(), row.center().y + t.control_height() / 2.0),
        );
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(self.id).max_rect(room));
        field(&mut child)
    }

    fn paint_lead(&self, ui: &Ui, t: &Tokens, parts: &Parts) {
        paint_icon(ui, self.icon, parts.icon, t.icon.small, ui.is_enabled());
        if let Some((text, _)) = &self.number {
            let (style, ink) = (&t.ty.numeric_small, t.color.text.muted);
            paint::text_in(ui, parts.number, Align2::LEFT_CENTER, style, text, ink);
        }
    }

    pub fn show(self, ui: &mut Ui) -> ItemRowResponse {
        let t = ui.tokens();
        let size = vec2(ui.available_width(), self.height(&t));
        let (_, row) = ui.allocate_space(size);
        let enabled = ui.is_enabled();
        let parts = self.parts(ui, &t, row, !self.on_demand);
        // The numbers are Labels of their own to a screen reader. They lie under the row,
        // which takes the pointer.
        let spoken = [
            ("number", &self.number, parts.number),
            ("trailing", &self.trailing, parts.trailing),
        ];
        for (part, text, rect) in spoken {
            if let Some((_, spoken)) = text {
                ui.interact(rect, self.id.with(part), Sense::hover())
                    .widget_info(|| WidgetInfo::labeled(Role::Label, enabled, spoken));
            }
        }
        let mut titled = row;
        titled.max.x -= self.reserve;
        // Tab takes the keyboard off the row as the row is added, and gives it to what is
        // added next: its button, which has to be there for that.
        let had_focus = ui.memory(|m| m.has_focus(self.id));
        let response = ui.interact(titled, self.id, self.sense);
        response.widget_info(|| WidgetInfo::labeled(self.role, enabled, self.name));
        ui.ctx().accesskit_node_builder(response.id, |node| {
            if self.role == Role::TreeItem {
                node.set_selected(self.active);
                node.set_level(1);
            }
            if !self.description.is_empty() {
                node.set_description(self.description.as_str());
            }
        });

        let action_id = self.id.with("action");
        let over = response.contains_pointer();
        let held = had_focus || response.has_focus() || ui.memory(|m| m.has_focus(action_id));
        let parts = match self.on_demand && (over || held || self.lit) {
            true => self.parts(ui, &t, row, true),
            false => parts,
        };
        let mut shortened = false;
        // Fitting a name is the row's costly part, so a row scrolled away goes without.
        if ui.is_rect_visible(row) {
            let room = parts.name.width();
            let cut = ellipsis::middle(self.name, |cut| self.name_fits(ui, &t, room, cut));
            shortened = cut.is_some();
            let mut s = paint::live(&response, over, response.is_pointer_button_down_on());
            s.focus = response.has_focus() || self.lit;
            if response.has_focus() {
                paint::draws_focus(ui.ctx(), response.id);
            }
            // Whichever Panel has the focus, but not while the window is in the background.
            let selection = Selection::of(ui, self.active, true);
            ui.painter().add(ground(&t, titled, selection, false, s));
            if self.active {
                let bar = Rect::from_min_max(
                    pos2(row.left(), row.top() + BAR_INSET),
                    pos2(row.left() + BAR_WIDTH, row.bottom() - BAR_INSET),
                );
                let ink = match selection {
                    Selection::Live => t.color.accent.text,
                    _ => t.color.stroke.strong,
                };
                ui.painter().rect_filled(bar, BAR_WIDTH / 2.0, ink);
            }
            self.paint_lead(ui, &t, &parts);
            let ink = if self.muted {
                t.color.text.muted
            } else if selection == Selection::Live {
                t.color.accent.text
            } else {
                t.color.text.primary
            };
            let galley = ui.painter().layout_job(self.job(&t, cut, ink));
            let name = Align2::LEFT_CENTER.align_size_within_rect(galley.size(), parts.name);
            let at = pos2(name.left().round(), name.top().round());
            let mut after = at.x + galley.size().x + MARK_GAP;
            ui.painter().galley(at, galley, t.color.text.primary);
            if self.dirty {
                let (style, ink) = (&t.ty.title, t.color.text.primary);
                let room = row.with_min_x(after);
                let star = paint::text_in(ui, room, Align2::LEFT_CENTER, style, "*", ink);
                after = star.right() + MARK_GAP;
            }
            if let Some(key) = self.mark {
                let at = pos2(after + t.icon.small / 2.0, row.center().y);
                paint_icon(ui, key, at, t.icon.small, enabled);
            }
            if let Some((text, _)) = &self.trailing {
                let (style, ink) = (&t.ty.numeric_small, t.color.text.muted);
                paint::text_in(ui, parts.trailing, Align2::RIGHT_CENTER, style, text, ink);
            }
            if self.warning {
                Glyph::Warning.paint(ui.painter(), parts.warning, t.color.warning.text);
            }
        }
        let action = (self.action.as_ref().zip(parts.action))
            .map(|(action, rect)| action.show(ui, &t, action_id, rect));
        ItemRowResponse {
            response,
            action,
            shortened,
        }
    }
}

/// A line of muted text in a list of items: what an empty section says, or, `indented`
/// to its heading's title, what a closed one sums up.
pub fn item_note(ui: &mut Ui, text: impl Into<String>, indented: bool) {
    let t = ui.tokens();
    let indent = if indented { TREE_INDENT } else { 0.0 };
    ui.horizontal(|ui| {
        ui.set_min_height(t.row_height());
        ui.add_space(t.space.row_x + indent);
        let text = t.ty.caption.rich(text).color(t.color.text.muted);
        ui.add(egui::Label::new(text).selectable(false));
    });
}

/// The heading of a section of items: a hairline, then a row with a chevron, the title
/// small and muted, a count, and an inline action after it.
pub fn item_heading(id: Id, title: impl Into<String>, open: bool, count: usize) -> ItemHeading {
    ItemHeading {
        id,
        title: title.into(),
        open,
        count,
        description: String::new(),
        action: None,
        lit: false,
    }
}

#[must_use = "call show"]
pub struct ItemHeading {
    id: Id,
    title: String,
    open: bool,
    count: usize,
    description: String,
    action: Option<InlineAction>,
    lit: bool,
}

impl ItemHeading {
    /// What the count means to a screen reader.
    pub fn description(mut self, description: String) -> Self {
        self.description = description;
        self
    }

    pub fn action(mut self, action: InlineAction) -> Self {
        self.action = Some(action);
        self
    }

    /// Draws the focus ring though the heading has no focus: its menu is open.
    pub fn lit(mut self, lit: bool) -> Self {
        self.lit = lit;
        self
    }

    /// Shows the heading; gives its response and its action's.
    pub fn show(self, ui: &mut Ui) -> (Response, Option<Response>) {
        let t = ui.tokens();
        let width = ui.available_width();
        let above = RULE_ABOVE + t.stroke.hairline + RULE_BELOW;
        let (_, all) = ui.allocate_space(vec2(width, above + t.row_height()));
        let line = Stroke::new(t.stroke.hairline, t.color.stroke.hairline);
        let y = all.top() + RULE_ABOVE + t.stroke.hairline / 2.0;
        ui.painter().hline(all.x_range(), y, line);
        let row = all.with_min_y(all.top() + above);

        let response = ui.interact(row, self.id, Sense::click());
        let enabled = ui.is_enabled();
        response
            .widget_info(|| WidgetInfo::labeled(Role::DisclosureTriangle, enabled, &self.title));
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_expanded(self.open);
            node.set_description(self.description.as_str());
        });
        let mut right = row.right() - t.space.row_x;
        let at = (self.action.as_ref()).map(|action| action.rect(ui, &t, row, right));
        if let Some(at) = at {
            right = at.left() - PART_GAP;
        }
        if ui.is_rect_visible(row) {
            let over = response.contains_pointer();
            let mut s = paint::live(&response, over, response.is_pointer_button_down_on());
            s.focus = response.has_focus() || self.lit;
            if response.has_focus() {
                paint::draws_focus(ui.ctx(), response.id);
            }
            ui.painter().add(ground(&t, row, Selection::None, false, s));
            let ink = t.color.text.muted;
            let left = row.left() + t.space.row_x;
            let glyph = match self.open {
                true => Glyph::ChevronDown,
                false => Glyph::ChevronRight,
            };
            let at = pos2(left - CHEVRON_PULL + glyph::BOX / 2.0, row.center().y);
            glyph.paint(ui.painter(), at, ink);
            let label = Rect::from_min_max(
                pos2(left + TREE_INDENT, row.top()),
                pos2(right, row.bottom()),
            );
            let count = paint::text_in(
                ui,
                label,
                Align2::RIGHT_CENTER,
                &t.ty.numeric_small,
                &self.count.to_string(),
                ink,
            );
            let title = label.with_max_x(count.left() - PART_GAP);
            if title.width() > 0.0 {
                paint::text_clipped(ui, title, &t.ty.caption_strong, &self.title, ink);
            }
        }
        let action = (self.action.as_ref().zip(at))
            .map(|(action, rect)| action.show(ui, &t, self.id.with("action"), rect));
        (response, action)
    }
}
