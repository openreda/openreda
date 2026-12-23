//! The Net block's routing memory rows, beside `loop_removal`:
//! the remembered
//! width and the remembered drilled Via size, each a typed field with a clear button. An
//! edit runs `pcb.net.set_routing`; a field left empty, or the clear button, clears it.

use egui::{Role, Ui};
use reda_engine::model::geom::Nm;
use reda_engine::model::{NetRouting, Uuid};
use reda_engine::preferences::Units;
use serde_json::{Value, json};

use super::{Out, draft_field, draft_text, parse_length, value_width};
use crate::pcb::view::format_length;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Glyph, Tooltip as _};

/// The two rows of the Net form, then a muted line saying what they are for.
pub(super) fn rows(ui: &mut Ui, net: Uuid, routing: NetRouting, units: Units, out: &mut Vec<Out>) {
    let set = |field: &str, value: Value| {
        let mut params = json!({ "nets": [net] });
        params[field] = value;
        Out::Run("pcb.net.set_routing", params)
    };
    let from_rule = tr!("properties-net-remembered-from-rule");
    let length = |n: Nm| format_length(n, units);

    let label = tr!("properties-net-remembered-width");
    let name = ui.add(widgets::form_name(&label));
    let width = value_width(ui);
    ui.horizontal(|ui| {
        let shown = routing.width.map(length);
        let (response, committed) =
            draft_field(ui, KEY_WIDTH, shown, Some(&from_rule), width, true);
        let _ = response.labelled_by(name.id);
        match committed.as_deref().map(str::trim) {
            Some("") => out.push(set("width", Value::Null)),
            Some(text) => {
                if let Some(w) = parse_length(text, units).filter(|w| *w > Nm(0)) {
                    out.push(set("width", json!(w.0)));
                }
            }
            None => {}
        }
        let tip = tr!("properties-net-clear-remembered-width");
        if clear_button(ui, routing.width.is_some(), &tip) {
            out.push(set("width", Value::Null));
        }
    });
    ui.end_row();

    let label = tr!("properties-net-remembered-via");
    ui.add(widgets::form_name(&label));
    // Two fields side by side fill the value's width; the clear button sits after them.
    let each = ((value_width(ui) - ui.tokens().space.gap) / 2.0).floor();
    ui.horizontal(|ui| {
        let via = routing.via;
        let mut committed = false;
        for (key, value, name) in [
            (
                KEY_DIAMETER,
                via.map(|v| v.diameter),
                tr!("properties-net-remembered-via-diameter"),
            ),
            (
                KEY_HOLE,
                via.map(|v| v.hole),
                tr!("properties-net-remembered-via-hole"),
            ),
        ] {
            let (response, typed) =
                draft_field(ui, key, value.map(length), Some(&from_rule), each, true);
            crate::a11y::name(&response, Role::TextInput, true, &name, None, None);
            committed |= typed.is_some();
        }
        if committed {
            let text = |key| draft_text(ui, key).unwrap_or_default();
            let (diameter, hole) = (text(KEY_DIAMETER), text(KEY_HOLE));
            let (diameter, hole) = (diameter.trim(), hole.trim());
            if diameter.is_empty() && hole.is_empty() {
                if via.is_some() {
                    out.push(set("via", Value::Null));
                }
            } else if let (Some(d), Some(h)) =
                (parse_length(diameter, units), parse_length(hole, units))
                && h > Nm(0)
                && d > h
            {
                out.push(set("via", json!({ "diameter": d.0, "hole": h.0 })));
            }
        }
        let tip = tr!("properties-net-clear-remembered-via");
        if clear_button(ui, via.is_some(), &tip) {
            out.push(set("via", Value::Null));
        }
    });
    ui.end_row();
}

/// The muted line under the memory rows.
pub(super) fn note(ui: &mut Ui) {
    let t = ui.tokens();
    ui.label(
        t.ty.small
            .rich(tr!("properties-net-remembered-note"))
            .color(t.color.text.muted),
    );
}

const KEY_WIDTH: &str = "net-remembered-width";
const KEY_DIAMETER: &str = "net-remembered-via-diameter";
const KEY_HOLE: &str = "net-remembered-via-hole";

/// A clear button the size of a form's mark, enabled while there is a value; whether it
/// was clicked.
fn clear_button(ui: &mut Ui, has: bool, tip: &str) -> bool {
    let response = ui
        .add(
            widgets::glyph_button(Glyph::Close)
                .side(widgets::MARK)
                .enabled(has)
                .muted(!has),
        )
        .tooltip(tip);
    crate::a11y::name(&response, Role::Button, has, tip, None, None);
    has && response.clicked()
}
