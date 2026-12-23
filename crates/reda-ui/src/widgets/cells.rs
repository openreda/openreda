//! Dense settings in a narrow panel (prototype
//! `props-*` variant C): two columns of cells, each with its name in small muted text over
//! its control, so a tab of settings fits without scrolling; a wide cell takes both
//! columns. Groups of cells sit under a flat heading with a hairline after it, not in
//! collapsible sections, which keeps the layout flat.
//!
//! The panel's tabs over them are [`panel_tabs`]: the names across the panel's width, the
//! chosen one in `body_strong` with the accent line under it.

use egui::{Align, Align2, Layout, Response, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};

use super::paint;
use crate::theme::TokensExt as _;

/// Between a cell's name and its control.
const NAME_GAP: f32 = 1.0;
/// How far the accent line under the chosen tab stands in from the tab's sides.
const TAB_LINE_INSET: f32 = 6.0;

/// Draws a cell's control in the width it is given.
type AddCell<'a> = Box<dyn FnOnce(&mut Ui, f32) + 'a>;

/// One named setting: `add` draws its control in the width it is given.
pub struct Cell<'a> {
    name: String,
    wide: bool,
    add: AddCell<'a>,
}

/// A cell in one of the two columns.
pub fn cell<'a>(name: impl Into<String>, add: impl FnOnce(&mut Ui, f32) + 'a) -> Cell<'a> {
    Cell {
        name: name.into(),
        wide: false,
        add: Box::new(add),
    }
}

/// A cell across both columns: a tile picker, a note.
pub fn wide_cell<'a>(name: impl Into<String>, add: impl FnOnce(&mut Ui, f32) + 'a) -> Cell<'a> {
    Cell {
        wide: true,
        ..cell(name, add)
    }
}

/// Lays `list` out in two columns, in order, a wide cell taking a row of its own.
pub fn cells(ui: &mut Ui, list: Vec<Cell<'_>>) {
    let t = ui.tokens();
    let gap = t.space.gap;
    let full = ui.available_width().max(0.0);
    let column = ((full - gap) / 2.0).floor().max(0.0);
    let mut rest = list.into_iter().peekable();
    while let Some(first) = rest.next() {
        if first.wide {
            one(ui, first, full);
            continue;
        }
        let second = rest.next_if(|next| !next.wide);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            one(ui, first, column);
            if let Some(second) = second {
                one(ui, second, column);
            }
        });
    }
}

fn one(ui: &mut Ui, c: Cell<'_>, w: f32) {
    let t = ui.tokens();
    ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(w);
        ui.spacing_mut().item_spacing.y = NAME_GAP;
        if !c.name.is_empty() {
            ui.label(t.ty.small.rich(c.name).color(t.color.text.muted));
        }
        ui.horizontal(|ui| (c.add)(ui, w));
        ui.add_space(t.space.stack - NAME_GAP);
    });
}

/// A flat heading for a group of cells: its title in `body_strong`, then a hairline to the
/// panel's edge.
pub fn cell_heading(ui: &mut Ui, title: impl Into<String>) {
    let t = ui.tokens();
    ui.add_space(t.space.stack);
    ui.horizontal(|ui| {
        let title = title.into();
        ui.label(t.ty.body_strong.rich(&title).color(t.color.text.primary));
        let line = ui.available_rect_before_wrap();
        ui.painter().hline(
            line.left() + t.space.gap / 2.0..=line.right(),
            line.center().y,
            Stroke::new(t.stroke.hairline, t.color.stroke.hairline),
        );
    });
}

/// Tabs inside a panel, across its width: returns the tab shown, which a click changes.
/// To assistive technology each is a tab named by its name, selected when shown.
pub fn panel_tabs<S: AsRef<str>>(ui: &mut Ui, shown: &mut usize, names: &[S]) -> Response {
    let t = ui.tokens();
    let c = &t.color;
    let count = names.len().max(1);
    let w = ui.available_width();
    let h = t.control_height();
    let (rect, mut response) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let segment = w / count as f32;
    let enabled = ui.is_enabled();
    for (i, name) in names.iter().enumerate() {
        let name = name.as_ref();
        let at = egui::Rect::from_min_size(
            pos2(rect.left() + segment * i as f32, rect.top()),
            vec2(segment, h),
        );
        let part = ui.interact(at, response.id.with(i), Sense::click());
        let on = i == *shown;
        part.widget_info(|| WidgetInfo::selected(Role::Tab, enabled, on, name));
        part.ctx.accesskit_node_builder(part.id, |node| {
            node.set_label(name);
            node.set_selected(on);
        });
        if part.clicked() && !on {
            *shown = i;
            response.mark_changed();
        }
        if !ui.is_rect_visible(at) {
            continue;
        }
        if part.hovered() && !on {
            ui.painter().rect_filled(at, t.radius.row, c.fill.hover);
        }
        let (style, ink) = if on {
            (&t.ty.body_strong, c.text.primary)
        } else {
            (&t.ty.body, c.text.muted)
        };
        paint::text_in(ui, at, Align2::CENTER_CENTER, style, name, ink);
        if on {
            let line = egui::Rect::from_min_max(
                pos2(
                    at.left() + TAB_LINE_INSET,
                    at.bottom() - t.stroke.accent_line,
                ),
                pos2(at.right() - TAB_LINE_INSET, at.bottom()),
            );
            ui.painter()
                .rect_filled(line, t.radius.mark, c.accent.solid);
        }
    }
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(t.stroke.hairline, c.stroke.hairline),
    );
    ui.add_space(t.space.stack);
    response
}
