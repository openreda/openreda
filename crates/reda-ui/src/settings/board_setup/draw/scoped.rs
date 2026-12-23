//! The child rows of Board Setup's rule pages: under each owner (the board-wide record, a Net
//! Class, a class pair or a Differential Pair) its area rows and Layer rows, indented, each
//! with its values in the owner's value columns, × to remove it and an area's rank, then
//! **Add Layer Rule** and **Add Area Rule**. Also the clearance pair grid, the Differential
//! Pair rows and the Layer-by-Layer resolved values.

use super::{BoardSetupDraft, RuleField, kind_name, profile};
use crate::theme::TokensExt as _;
use crate::widgets::{Column, Glyph, Status, TableBody, TableRow, Tooltip as _};
use crate::{tr, widgets};
use egui::{Pos2, Role, Sense, Stroke, Ui, WidgetInfo, vec2};
use reda_engine::model::{LayerGroup, PcbDocument, Project, RuleKind, RuleLayers, RuleScope, Uuid};
use reda_engine::pcb::rules::resolve_for_classes;

use crate::properties::rules::{layer_name, layer_scope_label};

/// The room a child row's name is indented by, under its owner's name.
const INDENT: f32 = 20.0;
/// The side of a child row's mark.
const MARK: f32 = 12.0;

/// Whose child rows these are: the owner's scope and its name in labels ("Board-wide",
/// "Power", "HV / Default", "USB").
pub(super) struct Owner {
    pub scope: RuleScope,
    pub name: String,
}

impl Owner {
    pub fn board() -> Owner {
        Owner {
            scope: RuleScope::BOARD,
            name: tr!("board-rule-owner-board"),
        }
    }
}

/// Whether `kind`'s owners have child rows: it takes a Layer scope or an area scope.
pub(super) fn has_children(kind: RuleKind) -> bool {
    kind.accepts_layers() || kind.accepts_area()
}

/// A child row's name: "In Core", "Inner", or "In Core · Inner".
fn child_name(pcb: &PcbDocument, scope: &RuleScope) -> String {
    let layers = scope.layers.as_ref().map(|l| layer_scope_label(pcb, l));
    let area = scope.area.map(|a| {
        pcb.rule_area(a)
            .map_or_else(|| a.to_string(), |r| r.name.clone())
    });
    match (area, layers) {
        (Some(area), Some(layers)) => {
            tr!("board-rule-child-area-layers", area = area, layers = layers)
        }
        (Some(area), None) => tr!("board-rule-child-area", area = area),
        (None, Some(layers)) => layers,
        (None, None) => String::new(),
    }
}

/// Whether a child row of `scope` sets `field`: an area record only the values that
/// change by place.
fn sets(scope: &RuleScope, field: RuleField) -> bool {
    let (kind, f) = field.rule();
    scope.area.is_none() || kind.area_field(f)
}

fn edit(
    ui: &mut Ui,
    pcb: &PcbDocument,
    board: &mut BoardSetupDraft,
    scope: &RuleScope,
    field: RuleField,
    name: &str,
) {
    let old = board.scoped_value(scope, field).to_owned();
    let mut value = old.clone();
    let cell = profile::Cell {
        key: &scope.into(),
        field,
        label: name,
        problem: None,
    };
    profile::value_cell(ui, Some(pcb), board, &cell, &mut value);
    if value != old {
        board.set_scoped(scope, field, &value);
    }
}

/// The cell of the Impedance Profile a record of `scope` names, where `kind` takes one.
fn profile_cell(
    row: &mut TableRow<'_>,
    pcb: &PcbDocument,
    board: &mut BoardSetupDraft,
    scope: &RuleScope,
    kind: RuleKind,
    label: &str,
) {
    if kind.accepts_profile() {
        row.ui(|ui| profile::picker(ui, pcb, board, &scope.into(), kind, label));
    }
}

/// A child row's mark: a dashed square for an area row, two bars for a Layer row.
fn mark(ui: &mut Ui, area: bool) {
    let t = ui.tokens();
    let (rect, _) = ui.allocate_exact_size(vec2(MARK, MARK), Sense::hover());
    let painter = ui.painter();
    let ink = t.color.text.muted;
    if area {
        let r = rect.shrink(1.5);
        let corners = [
            r.left_top(),
            r.right_top(),
            r.right_bottom(),
            r.left_bottom(),
        ];
        let stroke = Stroke::new(t.stroke.hairline.max(1.0), t.color.accent.text);
        for i in 0..4 {
            let (a, b) = (corners[i], corners[(i + 1) % 4]);
            // Three dashes a side.
            for d in 0..3 {
                let at = |k: f32| a + (b - a) * k;
                let from = d as f32 / 3.0;
                painter.line_segment([at(from), at(from + 1.0 / 6.0)], stroke);
            }
        }
    } else {
        let stroke = Stroke::new(t.stroke.accent_line, ink);
        for y in [rect.center().y - 2.5, rect.center().y + 2.5] {
            painter.line_segment(
                [
                    Pos2::new(rect.left() + 1.0, y),
                    Pos2::new(rect.right() - 1.0, y),
                ],
                stroke,
            );
        }
    }
}

/// A child row's first cell: indented, its mark and its name.
fn child_cell(ui: &mut Ui, pcb: &PcbDocument, scope: &RuleScope) {
    ui.add_space(INDENT);
    mark(ui, scope.area.is_some());
    ui.add_space(ui.tokens().space.gap);
    ui.label(child_name(pcb, scope));
}

/// The open-or-closed chevron before an owner's name that shows its child rows, announced
/// as "<owner>: Layer and area rules". Returns whether the rows show.
pub(super) fn expander(ui: &mut Ui, owner: &Owner, kind: RuleKind) -> bool {
    let t = ui.tokens();
    let id = ui.make_persistent_id(("child-rows", &owner.scope, kind));
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let side = t.control_height().min(20.0);
    let (rect, response) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    let label = tr!(
        "board-rule-children-of",
        owner = owner.name.as_str(),
        kind = kind_name(kind)
    );
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::DisclosureTriangle, true, &label);
        info.selected = Some(open);
        info
    });
    if response.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    let glyph = if open {
        Glyph::ChevronDown
    } else {
        Glyph::ChevronRight
    };
    let ink = if response.hovered() {
        t.color.text.primary
    } else {
        t.color.text.muted
    };
    glyph.paint(ui.painter(), rect.center(), ink);
    open
}

/// After an owner's name: a warning mark where a Rule Area's value for `kind` goes below
/// the owner's own, with the notes as its tooltip.
pub(super) fn area_below_mark(ui: &mut Ui, notes: &[String]) {
    if !notes.is_empty() {
        let text = notes.join("\n");
        let mark = ui.add(widgets::status_mark(Status::Warning));
        mark.widget_info(|| WidgetInfo::labeled(Role::Image, true, &text));
        mark.tooltip(text);
    }
}

/// `owner`'s child rows for `kind` as rows of an open table whose first `lead` columns
/// come before the value columns `fields`, and one after them: each row's name indented in
/// the first column, its values (an area row only those that change by place), then × and
/// an area's rank. Then the row with **Add Layer Rule** and **Add Area Rule**.
pub(super) fn child_rows(
    table: &mut TableBody<'_>,
    pcb: &PcbDocument,
    board: &mut BoardSetupDraft,
    owner: &Owner,
    kind: RuleKind,
    fields: &[RuleField],
    lead: usize,
) {
    for scope in board.child_scopes(pcb, &owner.scope, kind) {
        let child = child_name(pcb, &scope);
        let mut remove = false;
        table.row(|row| {
            row.ui(|ui| child_cell(ui, pcb, &scope));
            for _ in 1..lead {
                row.empty();
            }
            profile_cell(
                row,
                pcb,
                board,
                &scope,
                kind,
                &tr!(
                    "board-rule-child-field",
                    owner = owner.name.as_str(),
                    child = child.as_str(),
                    field = tr!("board-rule-profile")
                ),
            );
            for &field in fields {
                if !sets(&scope, field) {
                    row.empty();
                    continue;
                }
                let label = tr!(
                    "board-rule-child-field",
                    owner = owner.name.as_str(),
                    child = child.as_str(),
                    field = field.name()
                );
                row.ui(|ui| edit(ui, pcb, board, &scope, field, &label));
            }
            row.ui(|ui| {
                let label = tr!(
                    "board-rule-remove-child",
                    kind = kind_name(kind),
                    owner = owner.name.as_str(),
                    child = child.as_str()
                );
                let button = ui.add(widgets::glyph_button(Glyph::Close));
                button.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
                remove = button.tooltip(&label).clicked();
                if let Some(rank) = scope
                    .area
                    .and_then(|a| pcb.rule_areas().position(|r| r.uuid == a))
                {
                    let t = ui.tokens();
                    let text = tr!("board-rule-area-rank", rank = rank + 1);
                    ui.label(t.ty.body.rich(text).color(t.color.text.muted));
                }
            });
        });
        if remove {
            board.remove_child(pcb, &scope, kind);
        }
    }
    table.row(|row| {
        row.rest(|ui| {
            ui.add_space(INDENT);
            add_buttons(ui, pcb, board, owner, kind);
        });
    });
}

/// **Add Layer Rule** (a Layer group, or Layers picked by name) and **Add Area Rule** (a
/// Rule Area of the board's, by rank) for `owner`'s rows of `kind`, as `kind` takes them.
fn add_buttons(
    ui: &mut Ui,
    pcb: &PcbDocument,
    board: &mut BoardSetupDraft,
    owner: &Owner,
    kind: RuleKind,
) {
    let mut add: Option<RuleScope> = None;
    if kind.accepts_layers() {
        let text = tr!("board-rule-add-layer");
        let label = tr!(
            "board-rule-add-layer-of",
            owner = owner.name.as_str(),
            kind = kind_name(kind)
        );
        let button = ui.add(widgets::button(&text));
        button.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
        widgets::menu(&button).stay_open().named(&label).show(|ui| {
            for group in [LayerGroup::Outer, LayerGroup::Inner, LayerGroup::Plane] {
                let layers = RuleLayers::Group(group);
                if ui
                    .add(widgets::menu_item(layer_scope_label(pcb, &layers)))
                    .clicked()
                {
                    add = Some(RuleScope {
                        layers: Some(layers),
                        ..owner.scope.clone()
                    });
                    ui.close();
                }
            }
            widgets::menu_separator(ui);
            let id = ui.make_persistent_id(("named-layers", &owner.scope, kind));
            let mut selected = ui.data(|d| d.get_temp::<Vec<Uuid>>(id)).unwrap_or_default();
            ui.weak(tr!("board-rule-named"));
            for layer in pcb.copper_layers() {
                let mut on = selected.contains(&layer.uuid);
                if ui
                    .add(widgets::checkbox(&mut on, layer_name(pcb, layer.uuid)))
                    .changed()
                {
                    if on {
                        selected.push(layer.uuid);
                    } else {
                        selected.retain(|id| *id != layer.uuid);
                    }
                }
            }
            if ui
                .add_enabled(!selected.is_empty(), widgets::button(tr!("board-rule-add")))
                .clicked()
            {
                selected.sort();
                add = Some(RuleScope {
                    layers: Some(RuleLayers::Named(std::mem::take(&mut selected))),
                    ..owner.scope.clone()
                });
                ui.close();
            }
            ui.data_mut(|d| d.insert_temp(id, selected));
        });
    }
    if kind.accepts_area() {
        let text = tr!("board-rule-add-area");
        let label = tr!(
            "board-rule-add-area-of",
            owner = owner.name.as_str(),
            kind = kind_name(kind)
        );
        let taken = board.child_scopes(pcb, &owner.scope, kind);
        let has_row =
            |area: Uuid| (taken.iter()).any(|s| s.area == Some(area) && s.layers.is_none());
        let on = pcb.rule_areas().next().is_some();
        let button = ui
            .add_enabled(on, widgets::button(&text))
            .disabled_tooltip(tr!("board-rule-add-area-none"));
        button.widget_info(|| WidgetInfo::labeled(Role::Button, on, &label));
        widgets::menu(&button).named(&label).show(|ui| {
            for (i, area) in pcb.rule_areas().enumerate() {
                let item = widgets::menu_item(tr!(
                    "board-rule-add-area-item",
                    area = area.name.as_str(),
                    rank = i + 1
                ));
                let row = has_row(area.uuid);
                let item = if row {
                    item.note(tr!("board-rule-add-area-has-row"))
                } else {
                    item
                };
                if ui.add_enabled(!row, item).clicked() {
                    add = Some(RuleScope {
                        area: Some(area.uuid),
                        ..owner.scope.clone()
                    });
                }
            }
            widgets::menu_separator(ui);
            if ui
                .add(widgets::menu_item(tr!("board-rule-add-area-page")))
                .clicked()
            {
                board.show_rule_areas = true;
            }
        });
    }
    if let Some(scope) = add {
        board.add_child(pcb, &scope, kind);
    }
}

/// `owner`'s child rows for `kind` in a table of their own, under a header naming the
/// value columns: the board-wide record's, under its form, and a Net Class's on the Net
/// Classes page.
pub(super) fn child_table(
    ui: &mut Ui,
    pcb: &PcbDocument,
    board: &mut BoardSetupDraft,
    owner: &Owner,
    kind: RuleKind,
    fields: &[RuleField],
) {
    let profiled = usize::from(kind.accepts_profile());
    let columns = std::iter::repeat_n(Column::auto(), 2 + fields.len() + profiled);
    egui::ScrollArea::horizontal()
        .id_salt(("child-rows-scroll", &owner.scope, kind, fields[0]))
        .show(ui, |ui| {
            widgets::table(("child-rows", &owner.scope, kind, fields[0]))
                .columns(columns)
                .show(ui, |table| {
                    table.header(|h| {
                        h.text(tr!("board-rule-children"));
                        if kind.accepts_profile() {
                            h.text(tr!("board-rule-profile"));
                        }
                        for f in fields {
                            h.text(f.name());
                        }
                        h.empty();
                    });
                    child_rows(table, pcb, board, owner, kind, fields, 1);
                });
        });
}

/// A Net Class's child rows on the Net Classes page, kind by kind.
pub(super) fn class_section(
    ui: &mut Ui,
    pcb: &PcbDocument,
    board: &mut BoardSetupDraft,
    class: Uuid,
    name: &str,
) {
    let owner = Owner {
        scope: RuleScope::class(class),
        name: name.to_owned(),
    };
    for kind in [
        RuleKind::TrackWidth,
        RuleKind::Clearance,
        RuleKind::ViaSize,
        RuleKind::MicroviaSize,
        RuleKind::AnnularRing,
        RuleKind::ZoneConnection,
    ] {
        let fields: Vec<_> = RuleField::ALL
            .into_iter()
            .filter(|f| f.rule().0 == kind)
            .collect();
        widgets::section(kind_name(kind))
            .id_salt(kind)
            .show(ui, |ui| child_table(ui, pcb, board, &owner, kind, &fields));
    }
    let rule = super::Rule::Teardrops;
    widgets::section(rule.title())
        .id_salt(RuleKind::Teardrop)
        .show(ui, |ui| {
            for section in rule.sections() {
                let RuleField::Teardrop(target, _) = section.fields[0] else {
                    continue;
                };
                let name = super::super::model::tear_target_name(target);
                widgets::section(name)
                    .id_salt(section.fields[0])
                    .show(ui, |ui| {
                        child_table(ui, pcb, board, &owner, RuleKind::Teardrop, section.fields);
                    });
            }
        });
}

fn classes(pcb: &PcbDocument) -> Vec<(Uuid, String)> {
    let mut classes: Vec<_> = pcb.net_classes().collect();
    classes.sort_by_key(|c| c.rank);
    std::iter::once((Uuid::NIL, reda_engine::pcb::DEFAULT_NET_CLASS.to_owned()))
        .chain(classes.into_iter().map(|c| (c.uuid, c.name.clone())))
        .collect()
}

/// The clearance pair grid: a row per pair of classes, each expanding to its child rows.
fn pairs(ui: &mut Ui, pcb: &PcbDocument, board: &mut BoardSetupDraft, fields: &[RuleField]) {
    let classes = classes(pcb);
    widgets::table("pair-clearance")
        .columns(std::iter::repeat_n(Column::auto(), 3 + fields.len()))
        .show(ui, |table| {
            table.header(|header| {
                header.empty();
                header.empty();
                for &field in fields {
                    header.text(field.name());
                }
                header.empty();
            });
            for (i, (a, name)) in classes.iter().enumerate() {
                for (b, other) in &classes[i..] {
                    let mut ids = [*a, *b];
                    ids.sort();
                    let owner = Owner {
                        scope: RuleScope {
                            net_class_pair: Some(ids),
                            ..RuleScope::BOARD
                        },
                        name: format!("{name} / {other}"),
                    };
                    let scope = owner.scope.clone();
                    let mut open = false;
                    table.row(|row| {
                        row.ui(|ui| {
                            open = expander(ui, &owner, RuleKind::Clearance);
                            ui.label(name);
                            let below = board.area_values_below(&owner.scope, RuleKind::Clearance);
                            area_below_mark(ui, &below);
                        });
                        row.text(other);
                        for &field in fields {
                            row.ui(|ui| {
                                let mut label = owner.name.clone();
                                if field != RuleField::Clearance {
                                    label.push(' ');
                                    label.push_str(&field.name());
                                }
                                edit(ui, pcb, board, &scope, field, &label);
                                let value = field
                                    .parse(board.scoped_value(&scope, field))
                                    .ok()
                                    .flatten()
                                    .and_then(|v| v.as_i64());
                                if value.is_some_and(|n| {
                                    pcb.copper_layers().any(|l| {
                                        ids.iter().any(|id| {
                                            resolve_for_classes(
                                                pcb,
                                                &[*id],
                                                Some(l.uuid),
                                                RuleKind::Clearance,
                                                field.rule().1,
                                            )
                                            .and_then(|s| s.value.length())
                                            .is_some_and(|own| n < own.0)
                                        })
                                    })
                                }) {
                                    ui.weak(tr!("board-rule-pair-lower"));
                                }
                            });
                        }
                        row.empty();
                    });
                    if open {
                        child_rows(table, pcb, board, &owner, RuleKind::Clearance, fields, 2);
                    }
                }
            }
        });
}

/// One row per Differential Pair on the `diff_pair` and `return_path` pages: the pair's own
/// record of `kind`, expanding to its child rows.
fn diff_pair_rows(
    ui: &mut Ui,
    pcb: &PcbDocument,
    board: &mut BoardSetupDraft,
    kind: RuleKind,
    fields: &[RuleField],
) {
    let mut pairs: Vec<_> = pcb.diff_pairs().collect();
    pairs.sort_by(|a, b| reda_engine::schematic::natural_cmp(&a.name, &b.name));
    if pairs.is_empty() {
        ui.weak(tr!("board-rule-no-diff-pairs"));
        return;
    }
    egui::ScrollArea::horizontal()
        .id_salt(("diff-pair-rows-scroll", kind))
        .show(ui, |ui| {
            widgets::table(("diff-pair-rows", kind))
                .columns(std::iter::repeat_n(
                    Column::auto(),
                    2 + fields.len() + usize::from(kind.accepts_profile()),
                ))
                .show(ui, |table| {
                    table.header(|header| {
                        header.text(tr!("board-setup-diff-pair"));
                        if kind.accepts_profile() {
                            header.text(tr!("board-rule-profile"));
                        }
                        for &field in fields {
                            header.text(field.name());
                        }
                        header.empty();
                    });
                    for pair in pairs {
                        let owner = Owner {
                            scope: RuleScope::pair(pair.uuid),
                            name: pair.name.clone(),
                        };
                        let mut open = false;
                        table.row(|row| {
                            row.ui(|ui| {
                                open = expander(ui, &owner, kind);
                                ui.label(&pair.name);
                            });
                            let label = profile::label(&pair.name, kind);
                            profile_cell(row, pcb, board, &owner.scope, kind, &label);
                            for &field in fields {
                                row.ui(|ui| {
                                    let label = format!("{} {}", pair.name, field.name());
                                    edit(ui, pcb, board, &owner.scope, field, &label);
                                });
                            }
                            row.empty();
                        });
                        if open {
                            child_rows(table, pcb, board, &owner, kind, fields, 1);
                        }
                    }
                });
        });
}

/// Every copper Layer against the values resolved for the chosen class, from the
/// records as drafted: what applies once the dialog's edits are applied.
fn by_layer(
    ui: &mut Ui,
    project: &Project,
    pcb: &PcbDocument,
    board: &BoardSetupDraft,
    kind: RuleKind,
    fields: &[RuleField],
) {
    let drafted = board.drafted_pcb(project);
    let resolved = drafted.as_ref().unwrap_or(pcb);
    let classes = classes(pcb);
    let key = ui.scope_id().with("chosen-class");
    let mut chosen = ui.data(|d| d.get_temp(key)).unwrap_or(Uuid::NIL);
    let name = classes
        .iter()
        .find(|(id, _)| *id == chosen)
        .unwrap_or(&classes[0])
        .1
        .clone();
    let combo = widgets::dropdown("by-layer-class", name).show(ui, |ui| {
        for (id, name) in classes {
            widgets::choice_value(ui, &mut chosen, id, name);
        }
    });
    let label = tr!("board-rule-by-layer-class");
    combo
        .response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &label));
    ui.data_mut(|d| d.insert_temp(key, chosen));
    widgets::table("by-layer-values")
        .columns(std::iter::repeat_n(Column::auto(), fields.len() + 1))
        .show(ui, |table| {
            table.header(|h| {
                h.text(tr!("board-rule-layers"));
                for f in fields {
                    h.text(f.name());
                }
            });
            for layer in pcb.copper_layers() {
                table.row(|row| {
                    row.text(layer_name(pcb, layer.uuid));
                    for &field in fields {
                        let text = resolve_for_classes(
                            resolved,
                            &[chosen],
                            Some(layer.uuid),
                            kind,
                            field.rule().1,
                        )
                        .map(|s| {
                            // What a profile solves is no finer than its solver's figure.
                            let solved =
                                (resolved.rule(s.rule)).is_some_and(|r| r.values.profile.is_some());
                            match s.value.length().filter(|_| solved) {
                                Some(length) => super::super::model::profile::short(length),
                                None => super::super::model::value_text(s.value),
                            }
                        })
                        .unwrap_or_default();
                        row.ui(|ui| {
                            ui.label(text);
                            if let Some((_, limit, preset)) =
                                board.scoped_limit(field, layer.side.is_none())
                            {
                                ui.weak(format!("{preset} · {} mm", super::mm(limit)));
                            }
                        });
                    }
                });
            }
        });
}

/// What follows a rule section's Net Class overrides: the clearance pair grid, the
/// Differential Pair rows and the values resolved Layer by Layer.
pub(super) fn rule_section(
    ui: &mut Ui,
    project: &Project,
    board: &mut BoardSetupDraft,
    kind: RuleKind,
    fields: &[RuleField],
) {
    let Some(pcb) = project.pcb() else {
        return;
    };
    if kind == RuleKind::Clearance {
        widgets::section(tr!("board-rule-class-pairs"))
            .id_salt("pair-grid")
            .show(ui, |ui| pairs(ui, pcb, board, fields));
    }
    if kind.accepts_diff_pair() {
        widgets::section(tr!("board-rule-diff-pairs"))
            .id_salt("diff-pair-rows")
            .default_open(true)
            .show(ui, |ui| diff_pair_rows(ui, pcb, board, kind, fields));
    }
    // A `return_path` record supplies all its values, so there is no value-by-value
    // resolution to lay out Layer by Layer.
    if kind.accepts_layers() && kind != RuleKind::ReturnPath {
        widgets::section(tr!("board-rule-by-layer"))
            .id_salt("by-layer")
            .show(ui, |ui| by_layer(ui, project, pcb, board, kind, fields));
    }
}
