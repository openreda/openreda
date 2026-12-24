//! The Footprint's Bodies in the panel beside its canvas:
//!
//! - the Bodies list, in their order: a row selects its Body, and each row moves its Body
//!   up or down (`library.footprint.body.reorder`) or removes it (`.remove`); Add Body
//!   (`.add`, an Extruded Body over the body box up to `height`), Add Cylinder (the same
//!   round) and From Courtyard (`.from_courtyard`) under it, then Add Model Body…
//!   (`.add_model`, which picks the file); a STEP file dropped on the list attaches it ([`super::model_files`]);
//! - the hint with Set height from Bodies (`library.footprint.set_height_from_bodies`)
//!   while the top of the Bodies is not the Footprint's `height`;
//! - the selected Body's numbers (`.edit`): an Extruded Body's outline (a circle's centre
//!   and radius, or a list of corners as a Wire's) and its bottom and top Z, a Model
//!   Body's offset and rotation about X, Y and Z, and either's Material. The 3D view
//!   rebuilds from each edit as it commits. A Model Body adds Seat on board
//!   (`.seat_on_board`), Centre on pads (`.centre_on_pads`), Replace Model… and Save
//!   Model As….

use egui::{Id, Role, Ui, WidgetInfo};
use reda_engine::model::geom::{Nm, Point};
use reda_engine::model::{
    Body, BodyOutline, ExtrudedBody, Footprint, Material, ModelBody, ModelInfo, ModelUse,
    NamedMaterial, Rgb, Uuid,
};
use reda_engine::preferences::Units;
use serde_json::{Value, json};

use super::inspector::{angle, cmd, combo, format_mm, length, text_field};
use super::model_files;
use crate::element_editor::Invocation;
use crate::panels::properties::vertices;
use crate::settings::layout;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::view3d::pick::PickKind;
use crate::widgets::{self, Tooltip as _};

/// How high a new Body goes, and how wide it is, on a Footprint with no `height` or body
/// box: 1 mm.
const NEW_BODY: Nm = Nm(1_000_000);

/// The Bodies list, its buttons and the height hint, for `footprint`; `model` tells what
/// an embedded Model draws, for a Model Body's top. `selected` is the editor's selection.
pub(super) fn list(
    ui: &mut Ui,
    footprint: &Footprint,
    model: &dyn Fn(&ModelUse) -> Option<ModelInfo>,
    selected: &[Uuid],
    out: &mut Vec<Invocation>,
) {
    let fp = footprint.uuid;
    crate::settings::strong(ui, tr!("footprint-bodies"));
    if footprint.bodies.is_empty() {
        layout::muted(ui, tr!("footprint-body-none"));
    }
    let count = footprint.bodies.len();
    // Where the list starts: it and its buttons take a dropped STEP file.
    let top = ui.cursor().min.y;
    widgets::rows(ui, |ui| {
        for (i, body) in footprint.bodies.iter().enumerate() {
            let uuid = body.uuid();
            ui.horizontal(|ui| {
                let label = row_label(i, body);
                let t = ui.tokens();
                let buttons = 3.0 * (t.control_height() + t.space.gap);
                let room = ui.available_width() - buttons;
                let [r, g, b, _] = match body {
                    Body::Extruded(e) => reda_3d::material_colour(e.material).0,
                    Body::Model(m) => reda_3d::Model::colour(None, m.material).0,
                };
                let row = widgets::list_row(&label)
                    .selected(selected.contains(&uuid))
                    .swatch_rgb(r, g, b)
                    .width(room);
                if ui.add(row).clicked() {
                    out.push(cmd("selection.set", json!({"objects": [uuid]})));
                }
                let reorder = |before: Option<Uuid>| {
                    let mut p = json!({"footprint": fp, "body": uuid});
                    if let Some(before) = before {
                        p["before"] = json!(before);
                    }
                    cmd("library.footprint.body.reorder", p)
                };
                let up = glyph(
                    ui,
                    widgets::Glyph::ChevronUp,
                    i > 0,
                    tr!("footprint-body-up-of", body = label.as_str()),
                );
                if up {
                    out.push(reorder(Some(footprint.bodies[i - 1].uuid())));
                }
                let down = glyph(
                    ui,
                    widgets::Glyph::ChevronDown,
                    i + 1 < count,
                    tr!("footprint-body-down-of", body = label.as_str()),
                );
                if down {
                    // Before the one after next, or to the end.
                    out.push(reorder(footprint.bodies.get(i + 2).map(Body::uuid)));
                }
                let remove = glyph(
                    ui,
                    widgets::Glyph::Close,
                    true,
                    tr!("footprint-body-remove-of", body = label.as_str()),
                );
                if remove {
                    out.push(cmd(
                        "library.footprint.body.remove",
                        json!({"footprint": fp, "body": uuid}),
                    ));
                }
            });
        }
    });
    ui.horizontal(|ui| {
        if ui.add(widgets::button(tr!("footprint-body-add"))).clicked() {
            out.push(cmd(
                "library.footprint.body.add",
                json!({"footprint": fp, "body": new_body(footprint, false)}),
            ));
        }
        let cylinder = widgets::button(tr!("footprint-body-add-cylinder"));
        if ui.add(cylinder).clicked() {
            out.push(cmd(
                "library.footprint.body.add",
                json!({"footprint": fp, "body": new_body(footprint, true)}),
            ));
        }
    });
    ui.horizontal(|ui| {
        if ui
            .add(widgets::button(tr!("footprint-body-from-courtyard")))
            .clicked()
        {
            out.push(cmd(
                "library.footprint.body.from_courtyard",
                json!({ "footprint": fp }),
            ));
        }
    });
    // No path: its dialog picks the file.
    if ui
        .add(widgets::button(tr!("footprint-body-add-model")))
        .clicked()
    {
        out.push(cmd(model_files::ADD, json!({ "footprint": fp })));
    }
    let list = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=ui.cursor().min.y);
    out.extend(model_files::dropped(ui, fp, list, false));
    if let Some(hint) = height_hint(footprint, model) {
        layout::warning(ui, hint);
        let set = ui.add(widgets::button(tr!("footprint-body-set-height")));
        if set.clicked() {
            out.push(cmd(
                "library.footprint.set_height_from_bodies",
                json!({ "footprint": fp }),
            ));
        }
    }
}

/// A glyph button named `name`, live when `enabled`; whether it was clicked.
fn glyph(ui: &mut Ui, glyph: widgets::Glyph, enabled: bool, name: String) -> bool {
    let button = ui.add_enabled(enabled, widgets::glyph_button(glyph));
    let button = button.tooltip(name.clone());
    button.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name.clone()));
    button.clicked()
}

/// What the list calls the `i`th Body: its place, and its kind and Material or its file.
fn row_label(i: usize, body: &Body) -> String {
    let n = i + 1;
    match body {
        Body::Extruded(e) => tr!(
            "footprint-body-extruded",
            n = n,
            material = material_name(Choice::of(Some(e.material)))
        ),
        Body::Model(m) => tr!("footprint-body-model", n = n, file = m.file_name.as_str()),
    }
}

/// Add Body's Body: an Extruded Body over the Footprint's body box (a 1 mm square at the
/// origin without one), from the board up to `height` (1 mm without one), in the default
/// Material. Add Cylinder's is `round`: the largest circle in the middle of that box.
fn new_body(footprint: &Footprint, round: bool) -> Value {
    let half = Nm(NEW_BODY.0 / 2);
    let (lo, hi) = footprint
        .body_box()
        .map_or((Point::new(-half, -half), Point::new(half, half)), |b| {
            (b.min, b.max)
        });
    let p = |x: Nm, y: Nm| json!({"x": x.0, "y": y.0});
    let outline = match round {
        true => {
            let radius = (hi.x - lo.x).min(hi.y - lo.y).0 / 2;
            json!({"kind": "circle", "radius": radius.max(1),
                   "center": p(middle(lo.x, hi.x), middle(lo.y, hi.y))})
        }
        false => json!({"kind": "polygon", "points": [
            p(lo.x, lo.y), p(hi.x, lo.y), p(hi.x, hi.y), p(lo.x, hi.y)]}),
    };
    json!({"kind": "extruded", "outline": outline,
           "top": footprint.height.unwrap_or(NEW_BODY).0})
}

fn middle(a: Nm, b: Nm) -> Nm {
    Nm((a.0 + b.0) / 2)
}

/// The hint shown while the top of the Bodies is not `height` (bodies.md#height), or
/// `None`. Bodies that draw nothing have no top, and give no hint.
fn height_hint(
    footprint: &Footprint,
    model: &dyn Fn(&ModelUse) -> Option<ModelInfo>,
) -> Option<String> {
    let top = footprint.bodies_top(model)?;
    let mm = |nm: Nm| format!("{} mm", format_mm(nm));
    match footprint.height {
        Some(height) if height == top => None,
        Some(height) => Some(tr!(
            "footprint-body-height-hint",
            top = mm(top),
            height = mm(height)
        )),
        None => Some(tr!("footprint-body-height-hint-none", top = mm(top))),
    }
}

/// The selected Body `body`'s rows.
pub(super) fn selected(
    ui: &mut Ui,
    id: Id,
    footprint: &Footprint,
    body: &Body,
    out: &mut Vec<Invocation>,
) {
    crate::settings::strong(ui, tr!("footprint-selected-body"));
    let id = id.with(("body", body.uuid()));
    let edit = |field: &str, value: Value| {
        let mut p = json!({"footprint": footprint.uuid, "body": body.uuid()});
        p[field] = value;
        cmd("library.footprint.body.edit", p)
    };
    widgets::form(id).show(ui, |ui| {
        match body {
            Body::Extruded(e) => extruded_rows(ui, id, e, &mut |f, v| out.push(edit(f, v))),
            Body::Model(m) => model_rows(ui, id, m, &mut |f, v| out.push(edit(f, v))),
        }
        let current = match body {
            Body::Extruded(e) => Some(e.material),
            Body::Model(m) => m.material,
        };
        if let Some(material) = material_rows(ui, id, current, matches!(body, Body::Model(_))) {
            out.push(edit("material", json!(material)));
        }
    });
    match body {
        Body::Model(_) => model_actions(ui, footprint.uuid, body.uuid(), out),
        Body::Extruded(e) => {
            if let Some(outline) = corners(ui, e) {
                out.push(edit("outline", json!(outline)));
            }
        }
    }
}

/// A selected Model Body's buttons: the two aids that place it
/// (bodies.md#in-the-footprint-editor), beside them the two picks, which place it in the
/// 3D view (bodies.md#placing-a-model-by-picking), then Replace Model… and Save Model As…,
/// which pick their file first.
fn model_actions(ui: &mut Ui, footprint: Uuid, body: Uuid, out: &mut Vec<Invocation>) {
    let params = json!({"footprint": footprint, "body": body});
    let pick = |kind: PickKind| json!({"document": footprint, "body": body, "pick": kind.name()});
    let rows = [
        [
            (
                tr!("footprint-body-seat"),
                "library.footprint.body.seat_on_board",
                params.clone(),
            ),
            (
                tr!("footprint-body-centre"),
                "library.footprint.body.centre_on_pads",
                params.clone(),
            ),
        ],
        [
            (
                tr!("footprint-body-face-on-board"),
                "view.3d.pick",
                pick(PickKind::FaceOnBoard),
            ),
            (
                tr!("footprint-body-point-to-point"),
                "view.3d.pick",
                pick(PickKind::PointToPoint),
            ),
        ],
        [
            (
                tr!("footprint-body-replace-model"),
                model_files::REPLACE,
                params.clone(),
            ),
            (
                tr!("footprint-body-save-model"),
                model_files::SAVE,
                params.clone(),
            ),
        ],
    ];
    for row in rows {
        ui.horizontal(|ui| {
            for (label, id, params) in row {
                if ui.add(widgets::button(label)).clicked() {
                    out.push(cmd(id, params));
                }
            }
        });
    }
}

/// The corners of a polygon outline as a Wire's are listed, with Add, which puts one in the
/// middle of the side from the last to the first; and where an outline crosses itself.
/// Returns the outline as changed.
fn corners(ui: &mut Ui, e: &ExtrudedBody) -> Option<BodyOutline> {
    let BodyOutline::Polygon { points } = &e.outline else {
        return None;
    };
    if let Some(at) = e.outline.crossing() {
        let (x, y) = (format_mm(at.x), format_mm(at.y));
        layout::warning(ui, tr!("footprint-body-outline-crosses", x = x, y = y));
    }
    let change = vertices::table(ui, e.uuid, points, 3, Units::Mm);
    let mut points = points.clone();
    match change {
        Some(vertices::Change::Move(i, to)) => points[i] = to,
        Some(vertices::Change::Remove(i)) => {
            points.remove(i);
        }
        None => {
            let add = ui.add(widgets::button(tr!("properties-vertex-add")));
            let (first, last) = (points.first()?, points.last()?);
            let between = Point::new(middle(last.x, first.x), middle(last.y, first.y));
            if !add.clicked() {
                return None;
            }
            points.push(between);
        }
    }
    Some(BodyOutline::Polygon { points })
}

fn extruded_rows(ui: &mut Ui, id: Id, e: &ExtrudedBody, edit: &mut dyn FnMut(&str, Value)) {
    if let BodyOutline::Circle { center, radius } = e.outline {
        for (key, label, value) in [
            ("x", tr!("footprint-body-center-x"), center.x),
            ("y", tr!("footprint-body-center-y"), center.y),
            ("radius", tr!("footprint-body-radius"), radius),
        ] {
            if let Some(Some(v)) = length(ui, id.with(key), &label, Some(value), false) {
                let (mut center, mut radius) = (center, radius);
                match key {
                    "x" => center.x = v,
                    "y" => center.y = v,
                    _ => radius = v,
                }
                edit("outline", json!(BodyOutline::Circle { center, radius }));
            }
            ui.end_row();
        }
    }
    for (key, label, value) in [
        ("bottom", tr!("footprint-body-bottom"), e.bottom),
        ("top", tr!("footprint-body-top"), e.top),
    ] {
        if let Some(Some(v)) = length(ui, id.with(key), &label, Some(value), false) {
            edit(key, json!(v.0));
        }
        ui.end_row();
    }
}

fn model_rows(ui: &mut Ui, id: Id, m: &ModelBody, edit: &mut dyn FnMut(&str, Value)) {
    let offset = [
        ("x", tr!("footprint-body-offset-x"), m.offset.x),
        ("y", tr!("footprint-body-offset-y"), m.offset.y),
        ("z", tr!("footprint-body-offset-z"), m.offset.z),
    ];
    for (axis, label, value) in offset {
        if let Some(Some(v)) = length(ui, id.with(("offset", axis)), &label, Some(value), false) {
            edit("offset", json!({ (axis): v.0 }));
        }
        ui.end_row();
    }
    let rotation = [
        ("x", tr!("footprint-body-rotation-x"), m.rotation.x),
        ("y", tr!("footprint-body-rotation-y"), m.rotation.y),
        ("z", tr!("footprint-body-rotation-z"), m.rotation.z),
    ];
    for (axis, label, value) in rotation {
        if let Some(v) = angle(ui, id.with(("rotation", axis)), &label, value) {
            edit("rotation", json!({ (axis): v.0 }));
        }
        ui.end_row();
    }
}

/// A Material as the Material combo offers it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Choice {
    /// A Model Body's own colours: no Material.
    Own,
    Named(NamedMaterial),
    Custom,
}

impl Choice {
    fn of(material: Option<Material>) -> Choice {
        match material {
            None => Choice::Own,
            Some(Material::Named(n)) => Choice::Named(n),
            Some(Material::Custom(_)) => Choice::Custom,
        }
    }
}

fn material_name(choice: Choice) -> String {
    match choice {
        Choice::Own => tr!("material-model-colours"),
        Choice::Custom => tr!("material-custom"),
        Choice::Named(n) => match n {
            NamedMaterial::BlackPlastic => tr!("material-black-plastic"),
            NamedMaterial::GreyPlastic => tr!("material-grey-plastic"),
            NamedMaterial::Tin => tr!("material-tin"),
            NamedMaterial::Gold => tr!("material-gold"),
            NamedMaterial::Copper => tr!("material-copper"),
            NamedMaterial::Ceramic => tr!("material-ceramic"),
            NamedMaterial::Glass => tr!("material-glass"),
        },
    }
}

/// The Material row, and the colour row of a custom one. Returns the new Material when
/// it changed: `None` inside for a Model Body's own colours.
fn material_rows(
    ui: &mut Ui,
    id: Id,
    current: Option<Material>,
    model: bool,
) -> Option<Option<Material>> {
    let mut choices: Vec<Choice> = model.then_some(Choice::Own).into_iter().collect();
    choices.extend(NamedMaterial::ALL.map(Choice::Named));
    choices.push(Choice::Custom);
    let before = Choice::of(current);
    let mut choice = before;
    combo(
        ui,
        id.with("material"),
        &tr!("footprint-body-material"),
        &mut choice,
        &choices,
        material_name,
    );
    ui.end_row();
    // The colour it draws in now, which a custom colour starts from.
    let shown = |m: Option<Material>| {
        let [r, g, b, _] = reda_3d::material_colour(m.unwrap_or(reda_3d::MODEL_COLOUR)).0;
        Rgb([r, g, b])
    };
    let mut changed = (choice != before).then(|| match choice {
        Choice::Own => None,
        Choice::Named(n) => Some(Material::Named(n)),
        Choice::Custom => Some(Material::colour(shown(current))),
    });
    if let Some(Material::Custom(custom)) = current {
        let label = tr!("footprint-body-colour");
        ui.add(widgets::form_name(&label));
        let typed = text_field(ui, id.with("colour"), &label, &custom.colour.to_string());
        if let Some(rgb) = typed.and_then(|t| Rgb::parse(t.trim()).ok())
            && rgb != custom.colour
        {
            changed = Some(Some(Material::colour(rgb)));
        }
        ui.end_row();
    }
    changed
}
