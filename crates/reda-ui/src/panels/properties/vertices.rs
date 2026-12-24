//! A list of corners to edit by numbers: a Wire's in the Properties panel, and a Body's
//! outline in the Footprint editor.

use egui::{Id, Key, Role, Ui, WidgetInfo};
use reda_engine::model::Uuid;
use reda_engine::model::geom::Point;
use reda_engine::preferences::Units;

use super::{Draft, parse_length};
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Column, Tooltip as _};

/// The width of a coordinate field.
const FIELD_WIDTH: f32 = 70.0;

/// What the list asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    /// Moves the vertex at this index to the point.
    Move(usize, Point),
    Remove(usize),
}

/// The vertices of `object`: Index, X and Y for each (X and Y typed as lengths, a bare
/// number in `units`), with a Remove button on each row while more than `least` are left.
pub(crate) fn table(
    ui: &mut Ui,
    object: Uuid,
    vertices: &[Point],
    least: usize,
    units: Units,
) -> Option<Change> {
    ui.label(tr!("properties-vertices"));
    let removable = vertices.len() > least;
    let mut change = None;
    let columns = [
        Column::auto().number(),
        Column::auto(),
        Column::auto(),
        Column::auto(),
    ];
    let table = widgets::table("properties-vertices").columns(columns);
    table.show(ui, |table| {
        table.header(|h| {
            h.text(tr!("properties-vertex-index"));
            h.text(tr!("properties-vertex-x"));
            h.text(tr!("properties-vertex-y"));
            h.empty();
        });
        for (i, at) in vertices.iter().enumerate() {
            table.row(|row| {
                row.text(i.to_string());
                let axes = [("x", at.x), ("y", at.y)];
                for (axis, value) in axes {
                    let key = format!("vertex-{object}-{i}-{axis}");
                    let shown = crate::pcb::view::format_length(value, units);
                    let label = tr!("properties-vertex-field", index = i as i64, axis = axis);
                    if let Some(text) = row.ui(|ui| field(ui, &key, &label, &shown))
                        && let Some(length) = parse_length(&text, units)
                    {
                        let to = match axis {
                            "x" => Point::new(length, at.y),
                            _ => Point::new(at.x, length),
                        };
                        change = Some(Change::Move(i, to));
                    }
                }
                // A small × named Remove: the row has no room for the word.
                let remove = row.ui_enabled(removable, |ui| {
                    let side = ui.tokens().row_height();
                    ui.add(widgets::glyph_button(widgets::Glyph::Close).side(side))
                });
                let name = tr!("properties-vertex-remove");
                remove.widget_info(|| WidgetInfo::labeled(Role::Button, removable, name.clone()));
                let tip = tr!("properties-vertex-remove-tip", index = i as i64);
                if remove.tooltip(tip).clicked() {
                    change = Some(Change::Remove(i));
                }
            });
        }
    });
    change
}

/// A coordinate field, labelled for accessibility but drawn without its own label (the
/// column headers name it).
fn field(ui: &mut Ui, key: &str, label: &str, shown: &str) -> Option<String> {
    let id = Id::NULL.with(("properties-field", key));
    let mut draft: Draft = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let focused = ui.memory(|m| m.has_focus(id));
    if draft.shown.as_deref() != Some(shown) && !focused {
        draft = Draft {
            text: shown.to_owned(),
            shown: Some(shown.to_owned()),
            committed: None,
        };
    }
    let field = widgets::text_field(&mut draft.text).id(id);
    let response = ui.add(field.width(FIELD_WIDTH));
    let name = label.to_owned();
    response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, name.as_str()));
    if response.changed() {
        draft.committed = None;
    }
    let mut committed = None;
    if response.lost_focus() && draft.text != shown && draft.committed.as_ref() != Some(&draft.text)
    {
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            draft.text = shown.to_owned();
        } else {
            draft.committed = Some(draft.text.clone());
            committed = Some(draft.text.clone());
        }
    }
    ui.data_mut(|d| d.insert_temp(id, draft));
    committed
}
