//! Accessibility helpers: what screen readers hear for REDA's own widgets, and the
//! keyboard focus ring.
//!
//! Every icon-only button, tab and Dock icon is named by its Command or Panel title, with
//! the key that runs it as its description.

use egui::{Context, Id, Order, Response, Role, Stroke, StrokeKind, WidgetInfo};

use crate::theme::TokensExt as _;

/// Names `response` for AccessKit: `role`, `name`, whether it is enabled, and, for a
/// tab or a toggle, whether it is `selected`. Its description is `shortcut`, the key that
/// runs it, or none.
///
/// Call it after any tooltip, which would otherwise make the tooltip the description.
pub fn name(
    response: &Response,
    role: Role,
    enabled: bool,
    name: &str,
    selected: Option<bool>,
    shortcut: Option<&str>,
) {
    // Tabs and list items are selected; buttons are toggled on or off.
    let pickable = matches!(role, Role::Tab | Role::ListItem);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(role, enabled, name);
        info.selected = selected.filter(|_| !pickable);
        info
    });
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_label(name);
        if pickable && let Some(selected) = selected {
            node.set_selected(selected);
        }
        match shortcut {
            Some(key) => {
                node.set_description(key);
                node.set_keyboard_shortcut(key);
            }
            None => {
                node.clear_description();
                node.clear_keyboard_shortcut();
            }
        }
    });
}

/// Whether the keyboard moved focus last, rather than the pointer: the focus ring shows
/// only then, as the platforms do.
pub(crate) fn keyboard_mode(ctx: &Context) -> bool {
    last_input(ctx).0
}

/// Whether a key came last, with no move of the pointer since: what the keyboard's place
/// shows by itself, such as its tooltip, then gives way to what is pointed at.
pub(crate) fn keyboard_leads(ctx: &Context) -> bool {
    let (keyboard, still) = last_input(ctx);
    keyboard && still
}

/// [`keyboard_mode`], and whether the pointer has kept still since the last key.
fn last_input(ctx: &Context) -> (bool, bool) {
    let id = Id::NULL.with("reda-keyboard-focus-mode");
    let (mut mode, mut still) = ctx.data(|d| d.get_temp::<(bool, bool)>(id).unwrap_or_default());
    ctx.input(|i| {
        // The raw events: the Keymap takes the keys it runs out of `events`.
        for event in &i.raw.events {
            match event {
                egui::Event::Key { pressed: true, .. } => (mode, still) = (true, true),
                egui::Event::PointerButton { pressed: true, .. } => mode = false,
                egui::Event::PointerMoved(_) => still = false,
                _ => {}
            }
        }
    });
    ctx.data_mut(|d| d.insert_temp(id, (mode, still)));
    (mode, still)
}

/// How far outside a widget the ring sits.
const RING_GAP: f32 = 1.0;

/// Draws the focus ring around the widget with keyboard focus when that widget does not
/// draw its own, over everything else, so focus is always visible: a 2 px ring, 1 px
/// outside the widget, with a control's radius. The window calls this once per frame,
/// after drawing.
pub fn focus_ring(ctx: &Context) {
    if !keyboard_mode(ctx) {
        return;
    }
    let Some(id) = ctx.memory(|m| m.focused()) else {
        return;
    };
    let Some(response) = ctx.read_response(id) else {
        return;
    };
    // A REDA widget draws its own ring, following its radius.
    if crate::widgets::drew_focus(ctx, id) {
        return;
    }
    let t = ctx.tokens();
    // An Area of its own, so the ring's layer is ordered over the window's.
    egui::Area::new(Id::NULL.with("focus-ring"))
        .order(Order::Foreground)
        .interactable(false)
        .fixed_pos(response.rect.min)
        .show(ctx, |ui| {
            let painter = ui.painter().with_clip_rect(ctx.content_rect());
            painter.rect_stroke(
                response.rect.expand(RING_GAP),
                t.radius.control + RING_GAP,
                Stroke::new(t.stroke.focus_ring, t.color.stroke.focus_ring),
                StrokeKind::Outside,
            );
        });
}
