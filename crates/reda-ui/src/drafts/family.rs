//! The Parts of a family as a grid: one row
//! for each Manufacturer and MPN, one column for each property. The rows come from
//! `authoring.family.get`, already sorted and filtered, and only those in view are drawn. A
//! change is one `authoring.family.edit` for all the chosen Parts.

use std::collections::BTreeSet;

use egui::{Role, ScrollArea, Ui, WidgetInfo};
use reda_engine::model::Uuid;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::values::{labelled, list_named, written};
use super::{Do, id_of, items, text};
use crate::settings::layout;
use crate::theme::TokensExt as _;
use crate::widgets::{self, COLUMN_GAP, Choice, Column, RowLook, Selection, Sorted, Tooltip as _};
use crate::{tr, widgets::Table};

pub(super) const COMMAND: &str = "authoring.family.edit";
pub(super) const GET: &str = "authoring.family.get";
pub(super) const LIST: &str = "authoring.family.list";

/// The width of a column and the height of the rows, in points.
const COLUMN: f32 = 130.0;
const ROWS_HEIGHT: f32 = 230.0;
/// More rows than any family has; the Command has its own limit.
const ALL: usize = 100_000;

/// What `authoring.family.get` returned.
#[derive(Deserialize)]
struct Grid {
    family: Uuid,
    columns: Vec<Head>,
    total: usize,
    found: usize,
    rows: Vec<Row>,
    documents: Vec<Value>,
}

#[derive(Deserialize)]
struct Head {
    name: String,
    /// `row`, `default` or `exception`.
    from: String,
    default: Option<Value>,
}

#[derive(Deserialize)]
struct Row {
    id: Uuid,
    /// `library`, `changed` or `new`.
    standing: String,
    values: Vec<Value>,
    #[serde(default)]
    exceptions: Map<String, Value>,
    #[serde(default)]
    corrections: Vec<Value>,
}

/// What the fields below the grid are for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Does {
    #[default]
    Set,
    Correct,
    Default,
    Add,
}

#[derive(Default)]
pub(super) struct Family {
    /// The families there are, once they were asked for.
    families: Option<Vec<Value>>,
    chosen: Option<Uuid>,
    filter: String,
    /// The column to sort by, and whether from the highest down.
    sort: Option<(String, bool)>,
    /// What the grid was asked for with, and the revision.
    asked: Option<(Value, String)>,
    grid: Option<Grid>,
    failed: Option<String>,
    parts: BTreeSet<Uuid>,
    /// The Part a range is chosen from.
    anchor: Option<Uuid>,
    column: Option<String>,
    does: Does,
    typed: String,
    reason: String,
    document: Option<Uuid>,
    page: String,
    place: String,
}

impl Family {
    /// Whether the families have yet to be listed.
    pub(super) fn needs_list(&self) -> bool {
        self.families.is_none()
    }

    pub(super) fn listed(&mut self, list: Result<Value, String>) {
        let list = list.map(|list| items(&list, "families").to_vec());
        let families = list.unwrap_or_else(|why| {
            self.failed = Some(why);
            Vec::new()
        });
        // The one the draft is about, or the only one there is.
        let mut own = families.iter().filter(|f| f["in_draft"] == true);
        let first = own.next().or(match &families[..] {
            [one] => Some(one),
            _ => None,
        });
        self.chosen = self.chosen.or(first.and_then(|f| id_of(&f["id"])));
        self.families = Some(families);
    }

    /// What to ask for, when the grid isn't what it should show now.
    pub(super) fn wanted(&mut self, draft: Option<Uuid>, revision: &str) -> Option<Value> {
        let mut params = json!({
            "draft": draft, "family": self.chosen?, "filter": self.filter, "limit": ALL,
        });
        if let Some((column, descending)) = &self.sort {
            params["sort"] = json!({"column": column, "descending": descending});
        }
        let asked = Some((params.clone(), revision.to_owned()));
        if self.asked == asked {
            return None;
        }
        self.asked = asked;
        Some(params)
    }

    /// The grid is asked for again.
    pub(super) fn stale(&mut self) {
        self.asked = None;
    }

    pub(super) fn take(&mut self, shown: Result<Value, String>) {
        let grid = shown.and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string()));
        match grid {
            Ok(grid) => {
                self.failed = None;
                let grid: Grid = grid;
                let known: BTreeSet<Uuid> = grid.rows.iter().map(|row| row.id).collect();
                self.parts.retain(|part| known.contains(part));
                self.grid = Some(grid);
            }
            // A sort by a column that is gone, for one.
            Err(why) => {
                self.failed = Some(why);
                self.sort = None;
            }
        }
    }

    fn choose_family(&mut self, id: Uuid) {
        *self = Family {
            families: self.families.take(),
            chosen: Some(id),
            ..Family::default()
        };
    }

    /// Takes a click on the row of `part` in `column`.
    fn click(&mut self, part: Uuid, column: Option<String>, modifiers: egui::Modifiers) {
        if modifiers.command {
            if !self.parts.remove(&part) {
                self.parts.insert(part);
            }
            self.anchor = Some(part);
        } else if modifiers.shift
            && let Some(range) = self.range(part)
        {
            self.parts = range;
        } else {
            self.parts = BTreeSet::from([part]);
            self.anchor = Some(part);
        }
        if let Some(column) = column {
            self.column = Some(column);
        }
        self.retype();
    }

    /// Starts typing from what is there now. A new Part starts from the number of the one
    /// it is like, which often only gets another ending.
    fn retype(&mut self) {
        let value = match self.does {
            Does::Set | Does::Correct => self.current(),
            Does::Default => self.head().and_then(|(_, head)| head.default.clone()),
            Does::Add => self.single().and_then(|row| {
                let mut heads = self.grid.as_ref()?.columns.iter();
                row.values
                    .get(heads.position(|head| head.name == "MPN")?)
                    .cloned()
            }),
        };
        self.typed = match value {
            None | Some(Value::Null) => String::new(),
            Some(value) => written(&value),
        };
    }

    /// The Parts from the anchor to `part`, as they are listed.
    fn range(&self, part: Uuid) -> Option<BTreeSet<Uuid>> {
        let rows = &self.grid.as_ref()?.rows;
        let anchor = self.anchor?;
        let from = rows.iter().position(|row| row.id == anchor)?;
        let to = rows.iter().position(|row| row.id == part)?;
        let range = from.min(to)..=from.max(to);
        Some(rows[range].iter().map(|row| row.id).collect())
    }

    fn head(&self) -> Option<(usize, &Head)> {
        let column = self.column.as_ref()?;
        let mut heads = self.grid.as_ref()?.columns.iter().enumerate();
        heads.find(|(_, head)| head.name == *column)
    }

    /// The only Part chosen.
    fn single(&self) -> Option<&Row> {
        let part = (self.parts.len() == 1).then(|| self.parts.first())??;
        self.grid.as_ref()?.rows.iter().find(|row| row.id == *part)
    }

    /// The value in the chosen cell, of the first Part chosen.
    fn current(&self) -> Option<Value> {
        let (at, _) = self.head()?;
        let rows = &self.grid.as_ref()?.rows;
        let row = rows.iter().find(|row| self.parts.contains(&row.id))?;
        row.values.get(at).cloned()
    }

    /// What is typed, as the property has it: text stays text.
    fn meant(&self) -> Value {
        let before = match self.does {
            Does::Default => self.head().and_then(|(_, head)| head.default.clone()),
            _ => self.current(),
        };
        let typed = self.typed.trim();
        match before {
            Some(Value::Bool(_) | Value::Number(_)) => {
                serde_json::from_str(typed).unwrap_or_else(|_| typed.into())
            }
            _ => typed.into(),
        }
    }
}

/// The tab. `busy` says that an edit is being made.
pub(super) fn show(ui: &mut Ui, family: &mut Family, revision: &str, busy: bool) -> Option<Do> {
    if busy {
        ui.disable();
    }
    head(ui, family);
    if let Some(why) = &family.failed {
        layout::error(ui, why);
    }
    if family.chosen.is_none() {
        let none = family.families.as_ref().is_some_and(Vec::is_empty);
        let line = match none {
            true => tr!("drafts-family-none"),
            false => tr!("drafts-family-choose"),
        };
        layout::muted(ui, line);
        return None;
    }
    if family.grid.is_none() {
        layout::muted(ui, tr!("drafts-family-reading"));
        return None;
    }
    grid(ui, family);
    layout::muted(ui, tr!("drafts-family-legend"));
    edit(ui, family, revision)
}

/// Which family, the filter, and how many Parts there are.
fn head(ui: &mut Ui, family: &mut Family) {
    let families = family.families.as_deref().unwrap_or_default();
    let names: Vec<(Option<Uuid>, String)> = (families.iter())
        .map(|f| (id_of(&f["id"]), text(f, "name")))
        .collect();
    let chosen = family.chosen;
    let selected = names
        .iter()
        .position(|(id, _)| id.is_some() && *id == chosen);
    let shown = selected.map_or_else(|| tr!("drafts-family-pick"), |at| names[at].1.clone());
    ui.horizontal(|ui| {
        let choices: Vec<Choice<'_>> = names.iter().map(|(_, name)| Choice::new(name)).collect();
        let picked = widgets::filter_dropdown("drafts-family", shown.as_str())
            .width(260.0)
            .hint(tr!("drafts-family-find"))
            .none_text(tr!("drafts-family-no-match"))
            .show(ui, &choices, selected);
        list_named(&picked.response, &tr!("drafts-tab-family"), &shown);
        if let Some(id) = picked.index.and_then(|at| names[at].0)
            && chosen != Some(id)
        {
            family.choose_family(id);
            ui.ctx().request_repaint();
        }
        let hint = tr!("drafts-family-filter");
        let field = widgets::text_field(&mut family.filter)
            .search()
            .hint(hint.as_str())
            .width(200.0);
        let field = ui.add(field);
        labelled(&field, &hint);
        if field.changed() {
            ui.ctx().request_repaint();
        }
        if let Some(grid) = &family.grid {
            let line = tr!(
                "drafts-family-count",
                found = grid.found,
                all = grid.total,
                chosen = family.parts.len()
            );
            layout::muted(ui, line);
        }
    });
}

fn table(salt: impl egui::AsIdSalt, columns: usize) -> Table {
    widgets::table(salt).columns(std::iter::repeat_n(Column::fixed(COLUMN), columns))
}

/// The header, which stays, and the rows below it.
fn grid(ui: &mut Ui, family: &mut Family) {
    let Some(grid) = &family.grid else {
        return;
    };
    let t = ui.tokens();
    let mut sorted = None;
    let mut clicked = None;
    let width = grid.columns.len() as f32 * (COLUMN + COLUMN_GAP) + 2.0 * t.space.row_x;
    ScrollArea::horizontal()
        .id_salt("drafts-family-columns")
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.set_min_width(width);
            widgets::rows(ui, |ui| {
                table("drafts-family-head", grid.columns.len()).show(ui, |table| {
                    table.header(|row| {
                        for head in &grid.columns {
                            let by = family.sort.as_ref().filter(|(by, _)| *by == head.name);
                            let by = by.map(|(_, descending)| Sorted {
                                ascending: !descending,
                                rank: None,
                            });
                            if row.sort(&head.name, by).clicked() {
                                sorted =
                                    Some((head.name.clone(), by.is_some_and(|by| by.ascending)));
                            }
                        }
                    });
                });
                ScrollArea::vertical()
                    .id_salt(("drafts-family-rows", grid.family))
                    .max_height(ROWS_HEIGHT)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        widgets::long_rows(ui, grid.rows.len(), |ui, at| {
                            let row = &grid.rows[at];
                            if let Some(column) = one(ui, family, grid, row) {
                                clicked = Some((row.id, column));
                            }
                        });
                    });
            });
        });
    if sorted.is_some() {
        family.sort = sorted;
        ui.ctx().request_repaint();
    }
    if let Some((part, column)) = clicked {
        let modifiers = ui.input(|i| i.modifiers);
        family.click(part, column, modifiers);
    }
}

/// One Part. Returns the column clicked, if it was.
fn one(ui: &mut Ui, family: &Family, grid: &Grid, row: &Row) -> Option<Option<String>> {
    let t = ui.tokens();
    let chosen = family.parts.contains(&row.id);
    let look = RowLook::selected(Selection::of(ui, chosen, true));
    let mut name = String::new();
    let left = ui.cursor().left() + t.space.row_x;
    let shown = table(("drafts-family-row", row.id), grid.columns.len()).show(ui, |table| {
        table.row_with(look, |cells| {
            for (head, value) in grid.columns.iter().zip(&row.values) {
                let mut value = match value {
                    Value::Null => String::new(),
                    value => written(value),
                };
                if head.name == "MPN" {
                    name.clone_from(&value);
                }
                let own = row.exceptions.get(&head.name);
                if own.is_some() {
                    value += " *";
                }
                let here = chosen && family.column.as_ref() == Some(&head.name);
                let cell = match (here, own.is_some() || head.from == "row") {
                    (true, _) => cells.colored(value, t.color.accent.text),
                    (false, true) => cells.text(value),
                    (false, false) => cells.muted(value),
                };
                if let Some(own) = own {
                    cell.tooltip(text(own, "reason"));
                }
            }
        })
    });
    let response = shown.inner;
    let label = match row.standing.as_str() {
        "new" => tr!("drafts-family-row-new", name = name),
        "changed" => tr!("drafts-family-row-changed", name = name),
        _ => name,
    };
    response.widget_info(|| WidgetInfo::selected(Role::Row, true, chosen, &label));
    response.clicked().then(|| {
        let at = response.interact_pointer_pos()?.x - left;
        let at = (at.max(0.0) / (COLUMN + COLUMN_GAP)) as usize;
        grid.columns.get(at).map(|head| head.name.clone())
    })
}

/// The fields below the grid, for what is chosen in it.
fn edit(ui: &mut Ui, family: &mut Family, revision: &str) -> Option<Do> {
    let choices = [
        (Does::Set, tr!("drafts-family-set")),
        (Does::Correct, tr!("drafts-family-correct")),
        (Does::Default, tr!("drafts-family-default")),
        (Does::Add, tr!("drafts-family-add")),
    ];
    let before = family.does;
    ui.add(widgets::segmented(&mut family.does, &choices));
    if family.does != before {
        family.retype();
    }
    let parts: Vec<Uuid> = family.parts.iter().copied().collect();
    let column = family.head().map(|(_, h)| (h.name.clone(), h.from.clone()));
    let single = family.single().map(|row| {
        let own = |name: &str| row.exceptions.contains_key(name);
        let has = column.as_ref();
        (
            row.id,
            row.standing != "new",
            has.is_some_and(|(name, from)| from == "row" || own(name)),
        )
    });
    let property = column.as_ref().map(|(name, _)| name.clone());
    let from = column.map(|(_, from)| from).unwrap_or_default();
    // What stops it, said in place of the fields.
    let missing = match (family.does, &property, single) {
        (Does::Set, Some(_), _) if !parts.is_empty() => None,
        (Does::Set, ..) => Some(tr!("drafts-family-choose-cell")),
        (Does::Correct, Some(_), Some((_, true, true))) => None,
        (Does::Correct, ..) => Some(tr!("drafts-family-choose-accepted")),
        (Does::Default, Some(_), _) if from != "row" => None,
        (Does::Default, ..) => Some(tr!("drafts-family-choose-default")),
        (Does::Add, _, Some(_)) => None,
        (Does::Add, ..) => Some(tr!("drafts-family-choose-like")),
    };
    let mut made = None;
    if let Some(missing) = missing {
        layout::muted(ui, missing);
    } else {
        // An exception from the family says why, and so does a correction.
        let excused = family.does == Does::Set && from != "row";
        let explained = excused || family.does == Does::Correct;
        ui.horizontal_wrapped(|ui| {
            let name = match family.does {
                Does::Add => "MPN".to_owned(),
                _ => property.clone().unwrap_or_default(),
            };
            layout::text(ui, &name);
            let field = ui.add(widgets::text_field(&mut family.typed).width(180.0));
            labelled(&field, &tr!("drafts-family-value"));
            if explained {
                explain(ui, family);
            }
            let ready = !family.typed.trim().is_empty()
                && (!explained || (!family.reason.trim().is_empty() && family.document.is_some()))
                && (family.does != Does::Correct
                    || (!family.page.trim().is_empty() && !family.place.trim().is_empty()));
            let button = widgets::button(match family.does {
                Does::Set => tr!("drafts-family-set-do", count = parts.len()),
                Does::Correct => tr!("drafts-family-correct-do"),
                Does::Default => tr!("drafts-family-default-do"),
                Does::Add => tr!("drafts-family-add-do"),
            });
            if ui.add_enabled(ready, button).clicked() {
                made = Some(step(family, &parts, &name, excused));
            }
        });
    }
    history(ui, family);
    ui.horizontal(|ui| {
        let rows = family.grid.iter().flat_map(|grid| &grid.rows);
        let chosen: Vec<&Row> = rows.filter(|r| family.parts.contains(&r.id)).collect();
        let property = property.as_deref().unwrap_or_default();
        let excepted = chosen.iter().any(|r| r.exceptions.contains_key(property));
        let clear = widgets::button(tr!("drafts-family-clear"));
        if ui.add_enabled(excepted, clear).clicked() {
            made = Some(json!({"kind": "clear", "parts": parts, "property": property}));
        }
        let touched = chosen.iter().any(|r| r.standing != "library");
        let back = widgets::button(tr!("drafts-family-back"));
        if ui.add_enabled(touched, back).clicked() {
            made = Some(json!({"kind": "take_back", "parts": parts}));
        }
    });
    made.map(|made| {
        let params = json!({
            "expected_revision": revision, "family": family.chosen, "edits": [made],
        });
        Do::Edit(COMMAND, params, tr!("drafts-family-changed"))
    })
}

/// The edit that the button makes.
fn step(family: &Family, parts: &[Uuid], property: &str, excused: bool) -> Value {
    let value = family.meant();
    match family.does {
        Does::Set => {
            let mut set = json!({
                "kind": "set", "parts": parts, "property": property, "value": value,
            });
            if excused {
                set["reason"] = json!(family.reason.trim());
                set["evidence"] = json!([family.document]);
            }
            set
        }
        Does::Correct => json!({
            "kind": "correct", "part": parts.first(), "property": property, "value": value,
            "reason": family.reason.trim(),
            "source": {
                "evidence": family.document, "page": family.page.trim(),
                "place": family.place.trim(),
            },
        }),
        Does::Default => json!({"kind": "default", "property": property, "value": value}),
        Does::Add => json!({
            "kind": "add", "like": parts.first(),
            "properties": {"MPN": family.typed.trim()},
        }),
    }
}

/// Why, and which document says so.
fn explain(ui: &mut Ui, family: &mut Family) {
    let mut field = |typed: &mut String, name: String, width: f32| {
        let field = widgets::text_field(typed).width(width).hint(name.as_str());
        labelled(&ui.add(field), &name);
    };
    field(&mut family.reason, tr!("drafts-family-reason"), 200.0);
    if family.does == Does::Correct {
        field(&mut family.page, tr!("drafts-family-page"), 60.0);
        field(&mut family.place, tr!("drafts-family-place"), 120.0);
    }
    let documents = family.grid.as_ref().map(|grid| &grid.documents[..]);
    let documents: Vec<(Option<Uuid>, String)> = (documents.unwrap_or_default().iter())
        .map(|d| (id_of(&d["id"]), text(d, "name")))
        .collect();
    if let [(only, _)] = documents[..] {
        family.document = only;
    }
    let chosen = documents.iter().find(|(id, _)| *id == family.document);
    let shown = chosen.filter(|_| family.document.is_some());
    let shown = shown.map_or_else(|| tr!("drafts-family-document"), |(_, name)| name.clone());
    let list = widgets::dropdown("drafts-family-document", shown.as_str()).show(ui, |ui| {
        for (id, name) in &documents {
            widgets::choice_value(ui, &mut family.document, *id, name);
        }
    });
    list_named(&list.response, &tr!("drafts-list-evidence"), &shown);
}

/// What was corrected on the only Part chosen.
fn history(ui: &mut Ui, family: &Family) {
    let Some(row) = family.single() else {
        return;
    };
    for one in &row.corrections {
        let line = tr!(
            "drafts-family-corrected",
            property = text(one, "property"),
            old = written(&one["old"]),
            new = written(&one["new"]),
            reason = text(one, "reason")
        );
        layout::muted(ui, line);
    }
}
