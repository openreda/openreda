//! Zones in Properties: a selected Zone's outline and filled areas (read-only), how it
//! pours over its own Net's copper and its islands; a selected Keepout's restrictions and
//! Max Height (a Height Area); and, while the Zone, Zone Cutout or
//! Keepout Tool is active (or the Rule Area Tool), that Tool's options: its Object
//! Defaults (`defaults.pcb.zone`, `defaults.pcb.keepout`, `defaults.pcb.rule_area`), edited as [`crate::object_defaults::edit`] says.

use egui::{Role, Ui, WidgetInfo};
use reda_engine::model::{Object, PourOver, Restriction};
use reda_engine::preferences::{KeepoutToolShape, Units};
use serde_json::{Value, json};

use super::text_field;
use crate::properties::Shared;
use crate::shell::Shell;
use crate::tools::Tool;
use crate::tr;
use crate::widgets;

/// Draws the active board Tool's options, if it has any; returns the Commands its edits
/// ask for, or `None` when the Tool has no options here.
pub(super) fn tool_options(ui: &mut Ui, shell: &Shell) -> Option<Vec<(&'static str, Value)>> {
    let tool = shell.tool();
    if !matches!(
        tool,
        Tool::Zone | Tool::Keepout | Tool::ZoneCutout | Tool::RuleArea
    ) || !shell.board_is_active()
    {
        return None;
    }
    let mut out = Vec::new();
    ui.label(tr!("properties-tool-options", tool = tool_title(tool)));
    ui.separator();
    let set = |key: &str, value: Value| {
        crate::object_defaults::edit(shell, &format!("defaults.pcb.{key}"), value)
    };
    let defaults = crate::object_defaults::current(shell);
    match tool {
        Tool::Zone => {
            let values = defaults.pcb.zone.clone();
            let units = shell.board_view().units;
            widgets::form("properties-zone-tool").show(ui, |ui| {
                for (name, value) in [
                    ("clearance", values.clearance),
                    ("min_width", values.min_width),
                ] {
                    let shown = value
                        .map(|v| crate::object_defaults::shown_length(v, units))
                        .unwrap_or_default();
                    let label = match name {
                        "clearance" => tr!("properties-clearance"),
                        _ => tr!("properties-min-width"),
                    };
                    let key = format!("zone-tool-{name}");
                    if let Some(text) = text_field(ui, &key, &label, &Shared::Same(shown), true) {
                        let value = if text.trim().is_empty() {
                            Value::Null
                        } else {
                            json!(with_unit(&text, units, false))
                        };
                        out.push(set(&format!("zone.{name}"), value));
                    }
                    ui.end_row();
                }
                let pour = pour_over(ui, "zone-tool", &Shared::Same(values.pour_over));
                if let Some(p) = pour {
                    out.push(set("zone.pour_over", json!(p)));
                }
                ui.end_row();
                let area = crate::object_defaults::shown_area(values.min_island_area, units);
                let label = tr!("properties-min-island-area");
                if let Some(text) =
                    text_field(ui, "zone-tool-island", &label, &Shared::Same(area), true)
                {
                    let text = if text.trim().is_empty() {
                        "0"
                    } else {
                        text.trim()
                    };
                    out.push(set(
                        "zone.min_island_area",
                        json!(with_unit(text, units, true)),
                    ));
                }
                ui.end_row();
            });
            let mut on = values.remove_unconnected;
            if ui
                .add(widgets::checkbox(
                    &mut on,
                    tr!("properties-remove-unconnected"),
                ))
                .clicked()
            {
                out.push(set("zone.remove_unconnected", json!(on)));
            }
        }
        Tool::RuleArea => {
            let shape = defaults.pcb.rule_area.shape;
            if let Some(shape) = shape_choice(ui, "properties-rule-area-shape", shape) {
                out.push(set("rule_area.shape", json!(shape)));
            }
        }
        Tool::Keepout => {
            let values = defaults.pcb.keepout.clone();
            if let Some(shape) = shape_choice(ui, "properties-keepout-shape", values.shape) {
                out.push(set("keepout.shape", json!(shape)));
            }
            let mut all = values.all_layers;
            if ui
                .add(widgets::checkbox(
                    &mut all,
                    tr!("properties-keepout-all-layers"),
                ))
                .clicked()
            {
                out.push(set("keepout.all_layers", json!(all)));
            }
            ui.label(tr!("properties-keepout-restrict"));
            for r in Restriction::ALL {
                let mut on = values.restrict.contains(&r);
                if ui
                    .add(widgets::checkbox(&mut on, restriction_title(r)))
                    .clicked()
                {
                    let mut restrict = values.restrict.clone();
                    if on {
                        restrict.insert(r);
                    } else {
                        restrict.remove(&r);
                    }
                    // A Keepout must keep something out.
                    if !restrict.is_empty() {
                        out.push(set("keepout.restrict", json!(restrict)));
                    }
                }
            }
            let units = shell.board_view().units;
            let shown = values
                .max_height
                .map(|v| crate::object_defaults::shown_length(v, units))
                .unwrap_or_default();
            let footprints = values.restrict.contains(&Restriction::Footprints);
            widgets::form("properties-keepout-tool").show(ui, |ui| {
                let shown = Shared::Same(shown);
                if let Some(text) =
                    max_height_field(ui, "keepout-tool-max-height", &shown, footprints)
                {
                    out.push(set("keepout.max_height", length_or_null(&text, units)));
                }
                ui.end_row();
            });
        }
        _ => {
            ui.weak(tr!("properties-zone-cutout-tool"));
        }
    }
    Some(out)
}

/// The Keepout or Rule Area Tool's Shape dropdown; returns the shape picked, if another.
fn shape_choice(ui: &mut Ui, id: &str, current: KeepoutToolShape) -> Option<KeepoutToolShape> {
    let shapes = [
        (KeepoutToolShape::Polygon, tr!("properties-keepout-polygon")),
        (
            KeepoutToolShape::Rectangle,
            tr!("properties-keepout-rectangle"),
        ),
        (KeepoutToolShape::Circle, tr!("properties-keepout-circle")),
    ];
    let mut picked = None;
    ui.horizontal(|ui| {
        let label = tr!("properties-keepout-shape");
        ui.label(&label);
        let shown = shapes
            .iter()
            .find(|(s, _)| *s == current)
            .map(|(_, t)| t.clone())
            .unwrap_or_default();
        let response = widgets::dropdown(id, shown)
            .show(ui, |ui| {
                for (shape, title) in &shapes {
                    let on = *shape == current;
                    if ui.add(widgets::choice(on, title)).clicked() && !on {
                        picked = Some(*shape);
                    }
                }
            })
            .response;
        response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label.clone()));
    });
    picked
}

fn tool_title(tool: Tool) -> String {
    match tool {
        Tool::Zone => tr!("properties-tool-zone"),
        Tool::Keepout => tr!("properties-tool-keepout"),
        Tool::RuleArea => tr!("properties-tool-rule-area"),
        _ => tr!("properties-tool-zone-cutout"),
    }
}

fn restriction_title(r: Restriction) -> String {
    match r {
        Restriction::Tracks => tr!("properties-restrict-tracks"),
        Restriction::Vias => tr!("properties-restrict-vias"),
        Restriction::Zones => tr!("properties-restrict-zones"),
        Restriction::SmdPads => tr!("properties-restrict-smd-pads"),
        Restriction::ThtPads => tr!("properties-restrict-tht-pads"),
        Restriction::Footprints => tr!("properties-restrict-footprints"),
    }
}

/// The Max Height field of a Keepout (or the Keepout Tool), enabled only when it keeps
/// Footprints out; returns the text committed.
fn max_height_field(
    ui: &mut Ui,
    key: &str,
    shown: &Shared<String>,
    footprints: bool,
) -> Option<String> {
    let label = tr!("properties-keepout-max-height");
    text_field(ui, key, &label, shown, footprints)
}

/// Max Height text as a param: `null` when emptied, else a length in the board's unit.
fn length_or_null(text: &str, units: Units) -> Value {
    if text.trim().is_empty() {
        Value::Null
    } else {
        json!(with_unit(text, units, false))
    }
}

/// The selected Keepouts' own section, when every selected object is a Keepout: what
/// each keeps out and, while all keep Footprints out, the Max Height that makes them
/// Height Areas. Unticking Footprints
/// clears Max Height too, since only a footprints Keepout may have one.
pub(super) fn keepouts_section(ui: &mut Ui, shell: &Shell, out: &mut Vec<(&'static str, Value)>) {
    let Some(project) = shell.engine().project() else {
        return;
    };
    let keepouts: Vec<_> = shell
        .selection()
        .objects
        .iter()
        .map(|o| match project.object(*o) {
            Some(Object::Keepout(k)) => Some(k.object),
            _ => None,
        })
        .collect::<Option<_>>()
        .unwrap_or_default();
    if keepouts.is_empty() {
        return;
    }
    let units = shell.board_view().units;
    ui.separator();
    let mut commands: Vec<(&'static str, Value)> = Vec::new();
    ui.label(tr!("properties-keepout-restrict"));
    for r in Restriction::ALL {
        let on = Shared::of(keepouts.iter().map(|k| k.restricts(r))).unwrap_or(Shared::Mixed);
        let mut ticked = on.same().copied().unwrap_or(false);
        if ui
            .add(
                widgets::checkbox(&mut ticked, restriction_title(r))
                    .indeterminate(on == Shared::Mixed),
            )
            .clicked()
        {
            for k in &keepouts {
                let mut restrict = k.restrict.clone();
                if ticked {
                    restrict.insert(r);
                } else {
                    restrict.remove(&r);
                }
                // A Keepout must keep something out.
                if restrict.is_empty() || restrict == k.restrict {
                    continue;
                }
                let mut params = json!({"keepout": k.uuid, "restrict": restrict});
                if !restrict.contains(&Restriction::Footprints) && k.max_height.is_some() {
                    params["max_height"] = Value::Null;
                }
                commands.push(("pcb.keepout.set", params));
            }
        }
    }
    let footprints = keepouts
        .iter()
        .all(|k| k.restricts(Restriction::Footprints));
    let shown = Shared::of(keepouts.iter().map(|k| {
        k.max_height
            .map(|h| crate::pcb::view::format_length(h, units))
            .unwrap_or_default()
    }))
    .unwrap_or(Shared::Mixed);
    widgets::form("properties-keepout-height").show(ui, |ui| {
        if let Some(text) = max_height_field(ui, "keepout-max-height", &shown, footprints) {
            let value = length_or_null(&text, units);
            commands = keepouts
                .iter()
                .map(|k| {
                    (
                        "pcb.keepout.set",
                        json!({"keepout": k.uuid, "max_height": value.clone()}),
                    )
                })
                .collect();
        }
        ui.end_row();
    });
    match commands.len() {
        0 => {}
        1 => out.extend(commands),
        _ => {
            let steps: Vec<Value> = commands
                .into_iter()
                .map(|(id, params)| json!({"id": id, "params": params}))
                .collect();
            out.push(("batch", json!({ "commands": steps })));
        }
    }
}

/// `text` with the board's unit added when it is a bare number: a length, or with
/// `area` an area.
fn with_unit(text: &str, units: Units, area: bool) -> String {
    let t = text.trim();
    if t.parse::<f64>().is_err() {
        return t.replace("mm²", "mm2").replace("mil²", "mil2");
    }
    let unit = match (units, area) {
        (Units::Mm, false) => "mm",
        (Units::Mil, false) => "mil",
        (Units::Mm, true) => "mm2",
        (Units::Mil, true) => "mil2",
    };
    format!("{t}{unit}")
}

/// The Pour Over choice; returns a new choice.
fn pour_over(ui: &mut Ui, salt: &str, value: &Shared<PourOver>) -> Option<PourOver> {
    let choices = [
        (PourOver::ZonesOnly, tr!("properties-pour-over-zones-only")),
        (PourOver::All, tr!("properties-pour-over-all")),
        (PourOver::None, tr!("properties-pour-over-none")),
    ];
    let label = tr!("properties-pour-over");
    ui.add(widgets::form_name(&label));
    let shown = match value {
        Shared::Mixed => crate::properties::MIXED.to_owned(),
        Shared::Same(v) => choices
            .iter()
            .find(|(c, _)| c == v)
            .map(|(_, t)| t.clone())
            .unwrap_or_default(),
    };
    let mut picked = None;
    let response = widgets::dropdown(("properties-pour-over", salt), shown)
        .show(ui, |ui| {
            for (choice, title) in &choices {
                let current = value.same() == Some(choice);
                if ui.add(widgets::choice(current, title)).clicked() && !current {
                    picked = Some(*choice);
                }
            }
        })
        .response;
    response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label.clone()));
    picked
}

/// The selected Zones' own section, when every selected object is a Zone: each one's
/// outline and filled areas (read-only, for one Zone), Detach for one that follows the
/// Board Outline, Pour Over and Remove Unconnected.
pub(super) fn zones_section(ui: &mut Ui, shell: &Shell, out: &mut Vec<(&'static str, Value)>) {
    let Some(project) = shell.engine().project() else {
        return;
    };
    let Some(pcb) = project.pcb() else {
        return;
    };
    let zones: Vec<_> = shell
        .selection()
        .objects
        .iter()
        .map(|o| match project.object(*o) {
            Some(Object::Zone(z)) => Some(z.object),
            _ => None,
        })
        .collect::<Option<_>>()
        .unwrap_or_default();
    if zones.is_empty() {
        return;
    }
    let units = shell.board_view().units;
    ui.separator();
    if let [zone] = &zones[..] {
        let listing = reda_engine::pcb::ZoneListing::with_fonts(
            pcb,
            project.zone_fills(pcb.uuid),
            None,
            shell.engine().fonts(),
        );
        if let Some(row) = listing
            .layers
            .iter()
            .flat_map(|l| &l.zones)
            .find(|r| r.uuid == zone.uuid)
        {
            widgets::form("properties-zone-areas").show(ui, |ui| {
                let format = crate::panels::navigator::format_area;
                ui.add(widgets::form_name(tr!("properties-outline-area")));
                ui.label(format(row.outline_area, units));
                ui.end_row();
                ui.add(widgets::form_name(tr!("properties-filled-area")));
                ui.label(format(row.filled_area, units));
                ui.end_row();
            });
        }
    }
    if let [zone] = &zones[..]
        && zone.follows_outline
    {
        ui.weak(tr!("properties-zone-follows-outline"));
        if ui
            .add(widgets::button(tr!("properties-zone-detach")))
            .clicked()
        {
            out.push(("pcb.zone.detach_outline", json!({"zone": zone.uuid})));
        }
    }
    let each = |name: &str, value: Value| -> Vec<(&'static str, Value)> {
        zones
            .iter()
            .map(|z| ("pcb.zone.set", json!({"zone": z.uuid, name: value.clone()})))
            .collect()
    };
    let mut commands = Vec::new();
    widgets::form("properties-zone-pour").show(ui, |ui| {
        let pour = Shared::of(zones.iter().map(|z| z.pour_over)).unwrap_or(Shared::Mixed);
        if let Some(p) = pour_over(ui, "zones", &pour) {
            commands = each("pour_over", json!(p));
        }
        ui.end_row();
    });
    let remove = Shared::of(zones.iter().map(|z| z.remove_unconnected)).unwrap_or(Shared::Mixed);
    let mut on = remove.same().copied().unwrap_or(false);
    if ui
        .add(
            widgets::checkbox(&mut on, tr!("properties-remove-unconnected"))
                .indeterminate(remove == Shared::Mixed),
        )
        .clicked()
    {
        commands = each("remove_unconnected", json!(on));
    }
    match commands.len() {
        0 => {}
        1 => out.extend(commands),
        _ => {
            let steps: Vec<Value> = commands
                .into_iter()
                .map(|(id, params)| json!({"id": id, "params": params}))
                .collect();
            out.push(("batch", json!({ "commands": steps })));
        }
    }
}
