//! Board Setup ▸ Rule Areas (prototype
//! `groups-areas`, variant A's list with variant B's map): the board's Rule Areas by rank,
//! highest first, under a header row. Each row holds its grip, rank, its name in a text
//! field, shape, a badge counting the rule records that name it, a lock mark and its own
//! Show on board. A row's grip drags it up or down; Apply runs one `pcb.rule_area.reorder`
//! per area out of place and one `pcb.rule_area.set` per renamed area. An empty name, or
//! one another area has, is refused at the field. Under the list a map of the board, the
//! page's full width, shows the Board Outline, the Footprints and every area as it is
//! drawn on the board (dashed, labelled with its name and rank), the selected row's
//! filled in the accent colour. The labels are placed so that none overlaps another,
//! however close or nested the areas are.
//!
//! The count of records naming each area, and under the list the note "<name>: no record
//! names it, so it changes nothing." for each area none names, follow the rules as drafted
//! on the dialog's rule pages, before Apply.
//!
//! Two page actions run at once rather than on Apply, as variant A has them: **Add from
//! Footprints…** by the heading runs `pcb.rule_area.add_from_footprints` on the Footprints
//! selected on the board, its form asking the margin as the Place menu's entry does; and
//! **Delete…** over the list deletes the selected row's area as Del on the board does,
//! asking first when rule records name it (they go with it).
//!
//! Areas are drawn and reshaped on the canvas.

use egui::{Align2, Pos2, Rect, Role, Sense, Stroke, Ui, WidgetInfo};
use reda_engine::model::geom::Nm;
use reda_engine::model::{PcbDocument, Project, RuleArea, Uuid};
use reda_engine::preferences::Units;
use serde_json::json;

use crate::settings::{Draft, Page, PageCx, Problem, Step, layout};
use crate::show_on_board::Shown;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, BadgeTone, Glyph, Status, Tooltip as _};

/// The map's height to width, and its tallest height: it spans the page under the list.
const MAP_ASPECT: f32 = 0.5;
const MAP_HEIGHT: f32 = 320.0;
/// The room between a map label and its area's outline, and between two labels.
const LABEL_GAP: f32 = 2.0;
/// The widths of a row's rank, name field and record badge.
const RANK_WIDTH: f32 = 20.0;
const NAME_WIDTH: f32 = 104.0;
const RECORDS_WIDTH: f32 = 84.0;
/// The shape column's width: it takes what the other columns leave, within these, so a
/// row never wraps (a longer label is cut short, whole on hover).
const SHAPE_WIDTH: f32 = 170.0;
const SHAPE_MIN_WIDTH: f32 = 64.0;
/// The lock mark's width.
const LOCK_WIDTH: f32 = 18.0;

/// One Rule Area as the page shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleAreaRow {
    pub uuid: Uuid,
    pub name: String,
    /// The rule records that name it.
    pub records: usize,
    /// How it was drawn, with its size.
    pub shape: AreaShape,
    pub locked: bool,
}

/// A Rule Area's outline as the Tool drew it, with its size; every area is stored as a
/// polygon, so this reads it back from the corners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AreaShape {
    /// Four corners on the axes: width and height, nm.
    Rectangle(i64, i64),
    /// Two half-circle arcs: the diameter, nm.
    Circle(i64),
    /// Any other outline: its corner count.
    Polygon(usize),
}

impl AreaShape {
    pub fn of(area: &RuleArea) -> AreaShape {
        let v = &area.vertices;
        let arcs = v.iter().filter(|v| v.sweep.0 != 0).count();
        if v.len() == 2 && arcs == 2 && v.iter().all(|v| v.sweep.0.abs() == 180_000) {
            let (dx, dy) = ((v[1].x.0 - v[0].x.0) as f64, (v[1].y.0 - v[0].y.0) as f64);
            return AreaShape::Circle(dx.hypot(dy).round() as i64);
        }
        let axis = |a: usize, b: usize| v[a].x == v[b].x || v[a].y == v[b].y;
        if v.len() == 4 && arcs == 0 && (0..4).all(|i| axis(i, (i + 1) % 4)) {
            let span = |values: Vec<i64>| {
                values.iter().max().unwrap_or(&0) - values.iter().min().unwrap_or(&0)
            };
            let w = span(v.iter().map(|p| p.x.0).collect());
            let h = span(v.iter().map(|p| p.y.0).collect());
            return AreaShape::Rectangle(w, h);
        }
        AreaShape::Polygon(v.len())
    }

    /// The kind: Rectangle, Circle or Polygon.
    pub fn name(self) -> String {
        match self {
            AreaShape::Rectangle(..) => tr!("properties-rule-area-rectangle"),
            AreaShape::Circle(_) => tr!("properties-rule-area-circle"),
            AreaShape::Polygon(_) => tr!("properties-rule-area-polygon"),
        }
    }

    /// The size: width × height, the diameter, or the corner count.
    pub fn size(self, units: Units) -> String {
        let length = |nm: i64| crate::pcb::view::format_length(Nm(nm), units);
        match self {
            AreaShape::Rectangle(w, h) => {
                // "14 × 18 mm": the unit once, after the height.
                let w = length(w);
                let w = w.rsplit_once(' ').map_or(w.as_str(), |(number, _)| number);
                tr!("properties-rule-area-size", width = w, height = length(h))
            }
            AreaShape::Circle(d) => tr!("properties-rule-area-diameter", diameter = length(d)),
            AreaShape::Polygon(n) => tr!("properties-rule-area-corners", count = n),
        }
    }

    /// "Rectangle · 19 × 19 mm", as the list and Properties show it.
    pub fn label(self, units: Units) -> String {
        format!("{} · {}", self.name(), self.size(units))
    }
}

/// A point on the map, mm, y up.
type MapPoint = (f64, f64);
/// A Footprint on the map: its designator and its box's corners.
type MapPart = (String, MapPoint, MapPoint);
/// A Rule Area on the map: its UUID, name and outline.
type MapArea = (Uuid, String, Vec<MapPoint>);

/// What the map draws, in mm: the Board Outline, each Footprint's box with its designator,
/// and each area's outline with its name.
#[derive(Clone, Debug, Default, PartialEq)]
struct Map {
    outline: Vec<(f64, f64)>,
    footprints: Vec<MapPart>,
    areas: Vec<MapArea>,
}

/// The Rule Areas page.
#[derive(Clone, Debug, Default)]
pub struct RuleAreasPage {
    /// The areas, highest rank first.
    rows: Draft<Vec<RuleAreaRow>>,
    /// The row the map highlights.
    selected: Option<Uuid>,
    map: Map,
    /// The dialog's rule drafts, whose records naming each area the page counts.
    board: Option<super::Shared>,
}

impl RuleAreasPage {
    /// The page in a Board Setup dialog whose rule pages draft into `board`.
    pub(super) fn with_board(board: super::Shared) -> RuleAreasPage {
        RuleAreasPage {
            board: Some(board),
            ..RuleAreasPage::default()
        }
    }

    /// The rules as drafted on the dialog's rule pages.
    fn drafted(&self, cx: &PageCx<'_>) -> Option<std::rc::Rc<super::Drafted>> {
        let project = cx.shell.engine().project()?;
        self.board.as_ref()?.borrow().drafted(project)
    }

    /// The areas as the page shows them, highest rank first.
    pub fn rows(&self) -> &[RuleAreaRow] {
        self.rows.value()
    }

    /// Puts row `from` at position `to`, as a drag of its grip does.
    pub fn move_area(&mut self, from: usize, to: usize) {
        let rows = self.rows.value_mut();
        if from < rows.len() && to < rows.len() {
            let row = rows.remove(from);
            rows.insert(to, row);
        }
    }

    /// Renames row `index`'s area to `name` on Apply, as typing in its name field does.
    pub fn rename(&mut self, index: usize, name: &str) {
        if let Some(row) = self.rows.value_mut().get_mut(index) {
            row.name = name.to_owned();
        }
    }

    /// The name `uuid`'s area has on the board.
    fn base_name(&self, uuid: Uuid) -> Option<&str> {
        let row = self.rows.base().iter().find(|r| r.uuid == uuid)?;
        Some(row.name.as_str())
    }

    /// What is wrong with row `index`'s name: empty, or, once edited, another row's.
    fn name_problem(&self, index: usize) -> Option<String> {
        let rows = self.rows.value();
        let row = rows.get(index)?;
        let name = row.name.trim();
        if name.is_empty() {
            return Some(tr!("board-setup-rule-areas-name-empty"));
        }
        // The row whose name was left alone keeps it; the one edited to it is refused.
        let edited = self.base_name(row.uuid) != Some(name);
        let taken = (rows.iter().enumerate()).any(|(i, r)| i != index && r.name.trim() == name);
        (edited && taken).then(|| tr!("board-setup-rule-areas-name-taken", name = name))
    }

    /// Selects row `index` for the map.
    pub fn select(&mut self, index: usize) {
        self.selected = self.rows.value().get(index).map(|r| r.uuid);
    }

    /// The area the map highlights.
    pub fn selected(&self) -> Option<Uuid> {
        self.selected
    }
}

fn rows_of(pcb: &PcbDocument) -> Vec<RuleAreaRow> {
    pcb.rule_areas()
        .map(|a| RuleAreaRow {
            uuid: a.uuid,
            name: a.name.clone(),
            records: reda_engine::pcb::rule_area::naming_records(pcb, a.uuid).len(),
            shape: AreaShape::of(a),
            locked: a.locked,
        })
        .collect()
}

fn map_of(pcb: &PcbDocument) -> Map {
    let points = crate::new_project::preview::contour_points;
    let mm = |nm: Nm| nm.0 as f64 / 1e6;
    Map {
        outline: pcb
            .outline()
            .map(|o| points(&o.vertices))
            .unwrap_or_default(),
        footprints: pcb
            .footprints()
            .filter_map(|f| {
                let (lo, hi) = reda_engine::pcb::rule_area::courtyard_box(pcb, f)?;
                Some((
                    f.designator.clone(),
                    (mm(lo.x), mm(lo.y)),
                    (mm(hi.x), mm(hi.y)),
                ))
            })
            .collect(),
        areas: pcb
            .rule_areas()
            .map(|a| (a.uuid, a.name.clone(), points(&a.vertices)))
            .collect(),
    }
}

impl Page for RuleAreasPage {
    fn title(&self) -> String {
        tr!("board-setup-page-rule-areas")
    }

    fn load(&mut self, project: &Project, reset: bool) {
        let Some(pcb) = project.pcb() else {
            self.rows.load(Vec::new(), reset);
            self.map = Map::default();
            return;
        };
        let fresh = rows_of(pcb);
        // An area added or deleted while the order or names are being edited: the edited
        // order keeps the areas that are still there, with their edited names, and the
        // new ones after them.
        if !reset && self.rows.changed() {
            let mut order: Vec<RuleAreaRow> = (self.rows.value().iter())
                .filter_map(|r| {
                    let mut row = fresh.iter().find(|f| f.uuid == r.uuid)?.clone();
                    if self.base_name(r.uuid) != Some(r.name.as_str()) {
                        row.name = r.name.clone();
                    }
                    Some(row)
                })
                .collect();
            let added: Vec<RuleAreaRow> = (fresh.iter())
                .filter(|f| !order.iter().any(|r| r.uuid == f.uuid))
                .cloned()
                .collect();
            order.extend(added);
            self.rows.set(order);
        }
        self.rows.load(fresh, reset);
        self.map = map_of(pcb);
        let rows = self.rows.value();
        if self
            .selected
            .is_none_or(|s| !rows.iter().any(|r| r.uuid == s))
        {
            self.selected = rows.first().map(|r| r.uuid);
        }
    }

    fn steps(&self) -> Vec<Step> {
        let now: Vec<Uuid> = self.rows.base().iter().map(|r| r.uuid).collect();
        let new: Vec<Uuid> = self.rows.value().iter().map(|r| r.uuid).collect();
        let renames = self.rows.value().iter().filter_map(|row| {
            let name = row.name.trim();
            let renamed = self.base_name(row.uuid).is_some_and(|base| base != name);
            renamed.then(|| {
                Step::new(
                    "pcb.rule_area.set",
                    json!({"rule_area": row.uuid, "name": name}),
                )
            })
        });
        let moves =
            crate::panels::properties::local_grids::reorder_steps_of("rule_area", &now, &new)
                .into_iter()
                .map(|params| Step::new("pcb.rule_area.reorder", params));
        renames.chain(moves).collect()
    }

    fn problems(&self) -> Vec<Problem> {
        (0..self.rows.value().len())
            .filter_map(|i| {
                let why = self.name_problem(i)?;
                Some(Problem::new(name_field(self.rows.value()[i].uuid), why))
            })
            .collect()
    }

    fn header_actions(&mut self, ui: &mut Ui, cx: &mut PageCx<'_>) {
        let footprints = selected_footprints(cx.shell);
        let on = !footprints.is_empty();
        let text = tr!("board-setup-rule-areas-add-from-footprints");
        let button = ui
            .add_enabled(on, widgets::button(text))
            .disabled_tooltip(tr!("board-setup-rule-areas-add-from-footprints-none"));
        if button.clicked() {
            // The margin is asked by the Command's form, in the main window, as the Place
            // menu's entry asks it.
            let params = json!({ "footprints": footprints });
            cx.shell
                .queue_call("pcb.rule_area.add_from_footprints", params);
            cx.shell.raise_main();
        }
    }

    fn show(&mut self, ui: &mut Ui, cx: &mut PageCx<'_>) {
        let t = ui.tokens();
        if self.rows.value().is_empty() {
            layout::muted(ui, tr!("board-setup-rule-areas-none"));
            ui.add_space(t.space.stack);
            layout::muted(ui, tr!("board-setup-rule-areas-note"));
            return;
        }
        self.delete_button(ui, cx);
        ui.add_space(t.space.stack);
        let drafted = self.drafted(cx);
        self.show_rows(ui, cx, drafted.as_deref());
        for i in 0..self.rows.value().len() {
            if let Some(why) = self.name_problem(i) {
                let name = self
                    .base_name(self.rows.value()[i].uuid)
                    .unwrap_or_default();
                let text = tr!(
                    "board-setup-rule-areas-name-problem",
                    name = name,
                    why = why
                );
                ui.add(widgets::invalid_message(text));
            }
        }
        // Each area no record names, as drafted (else as on the board).
        let unnamed: Vec<String> = match &drafted {
            Some(d) => d.unnamed_areas().map(|n| n.message.clone()).collect(),
            None => (self.rows.value().iter())
                .filter(|r| r.records == 0)
                .map(|r| tr!("board-setup-rule-areas-unnamed", name = r.name.as_str()))
                .collect(),
        };
        if !unnamed.is_empty() {
            ui.add_space(t.space.stack);
            for text in unnamed {
                super::draw::note_line(ui, &text);
            }
        }
        ui.add_space(t.space.stack);
        let ranks: Vec<Uuid> = self.rows.value().iter().map(|r| r.uuid).collect();
        let width = ui.available_width();
        map(ui, &self.map, self.selected, &ranks, width);
        ui.add_space(t.space.stack);
        ui.add(egui::Label::new(
            t.ty.body
                .rich(tr!("board-setup-rule-areas-note"))
                .color(t.color.text.muted),
        ));
    }
}

/// The Footprints selected on the board, in the order they were picked.
fn selected_footprints(shell: &crate::shell::Shell) -> Vec<Uuid> {
    let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
        return Vec::new();
    };
    (shell.selection().objects.iter())
        .filter(|&&uuid| pcb.footprint(uuid).is_some())
        .copied()
        .collect()
}

/// The field a row's name problem is on.
fn name_field(area: Uuid) -> String {
    format!("name/{area}")
}

impl RuleAreasPage {
    /// **Delete…**, for the selected row's area: it runs at once, as Del on the board
    /// does, asking first when rule records name the area. A locked area stays.
    fn delete_button(&mut self, ui: &mut Ui, cx: &mut PageCx<'_>) {
        let Some(row) = (self.rows.value().iter()).find(|r| Some(r.uuid) == self.selected) else {
            return;
        };
        let on = !row.locked;
        let name = self.base_name(row.uuid).unwrap_or(&row.name);
        let label = tr!("board-setup-rule-areas-delete-of", name = name);
        let button = ui
            .add_enabled(on, widgets::button(tr!("board-setup-rule-areas-delete")))
            .disabled_tooltip(tr!("board-setup-rule-areas-delete-locked"));
        button.widget_info(|| WidgetInfo::labeled(Role::Button, on, &label));
        if button.clicked()
            && let Err(e) = crate::pcb::delete::delete_rule_areas(cx.shell, &[row.uuid])
        {
            cx.shell.report(tr!("error-command", error = e.message));
        }
    }

    fn show_rows(&mut self, ui: &mut Ui, cx: &mut PageCx<'_>, drafted: Option<&super::Drafted>) {
        let shape_width = shape_width(ui);
        let counts: Vec<usize> = (self.rows.value().iter())
            .map(|r| drafted.map_or(r.records, |d| d.records_naming(r.uuid)))
            .collect();
        head(ui, shape_width);
        let count = self.rows.value().len();
        let names: Vec<String> = self.rows.value().iter().map(|r| r.name.clone()).collect();
        let grip = |i: usize| tr!("board-setup-rule-areas-drag", name = names[i].as_str());
        let mut picked = None;
        let invalid: Vec<bool> = (0..count).map(|i| self.name_problem(i).is_some()).collect();
        let bases: Vec<String> = (self.rows.value().iter())
            .map(|r| self.base_name(r.uuid).unwrap_or(&r.name).to_owned())
            .collect();
        let rows = self.rows.value_mut();
        let units = cx.shell.board_view().units;
        let order = widgets::reorder_rows(ui, "board-setup-rule-areas", count, grip, |ui, i| {
            let t = ui.tokens();
            let row = &mut rows[i];
            let height = t.control_height();
            let rank = tr!("board-setup-rule-areas-rank", rank = i + 1);
            let rank = cell(ui, RANK_WIDTH, height, |ui| {
                let text = t.ty.numeric.rich(rank).color(t.color.text.muted);
                ui.add(egui::Label::new(text).sense(Sense::click()))
            });
            // The name field, announced by the name the area has on the board.
            let label = tr!("board-setup-rule-areas-name-of", name = bases[i].as_str());
            let name = cell(ui, NAME_WIDTH, height, |ui| {
                let field = widgets::text_field(&mut row.name)
                    .width(NAME_WIDTH)
                    .invalid(invalid[i]);
                let response = ui.add(field);
                response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, &label));
                response
            });
            if rank.clicked() || name.clicked() || name.gained_focus() {
                picked = Some(i);
            }
            cell(ui, shape_width, height, |ui| {
                let shape = t.ty.body.rich(row.shape.label(units));
                ui.add(egui::Label::new(shape.color(t.color.text.primary)).truncate())
            });
            cell(ui, RECORDS_WIDTH, height, |ui| named_by(ui, counts[i]));
            let (lock, _) = ui.allocate_exact_size(egui::vec2(LOCK_WIDTH, height), Sense::hover());
            if row.locked {
                Glyph::Lock.paint(ui.painter(), lock.center(), t.color.text.muted);
            }
            let shown = vec![Shown::RuleArea(row.uuid)];
            super::draw::show_button(ui, cx, &bases[i], shown);
        });
        if let Some(i) = picked {
            self.select(i);
        }
        if let Some((moved, order)) = order {
            let rows = self.rows.value().clone();
            self.selected = rows.get(moved).map(|r| r.uuid);
            self.rows
                .set(order.into_iter().map(|i| rows[i].clone()).collect());
        }
    }
}

/// A row's width without its shape column: the grip, the other columns, Show on board
/// and the gaps between them.
fn row_width(ui: &Ui) -> f32 {
    // The theme's item spacing between cells.
    let gap = ui.tokens().space.gap;
    let show = widgets::button(tr!("board-setup-show")).width(ui);
    let others = widgets::GRIP_WIDTH + RANK_WIDTH + NAME_WIDTH + RECORDS_WIDTH + LOCK_WIDTH;
    // The cells' and the button's own spacing, and a pixel to spare for rounding.
    others + show + 6.0 * gap + 1.0
}

/// The shape column's width: what the row's other columns and its Show on board leave.
fn shape_width(ui: &Ui) -> f32 {
    (ui.available_width() - row_width(ui)).clamp(SHAPE_MIN_WIDTH, SHAPE_WIDTH)
}

/// The list's column heads, over the rank, name, shape and record columns.
fn head(ui: &mut Ui, shape_width: f32) {
    let t = ui.tokens();
    ui.horizontal(|ui| {
        let height = t.ty.small.line;
        let grip = widgets::GRIP_WIDTH + t.space.gap;
        ui.add_space(grip);
        for (text, width) in [
            (tr!("board-setup-rule-areas-head-rank"), RANK_WIDTH),
            (tr!("board-setup-rule-areas-head-name"), NAME_WIDTH),
            (tr!("board-setup-rule-areas-head-shape"), shape_width),
            (tr!("board-setup-rule-areas-head-records"), RECORDS_WIDTH),
        ] {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
            let font = t.ty.small.font_id();
            let at = rect.left_center();
            ui.painter()
                .text(at, Align2::LEFT_CENTER, text, font, t.color.text.muted);
        }
    });
    let rule = ui.available_rect_before_wrap();
    ui.painter().hline(
        rule.x_range(),
        rule.top(),
        Stroke::new(t.stroke.hairline, t.color.stroke.hairline),
    );
    ui.add_space(t.space.row_y);
}

/// One column of a row, `width` wide whatever `add` puts in it.
fn cell<R>(ui: &mut Ui, width: f32, height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    // A child of its own, so what it holds never moves the row's cursor.
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    add(&mut child)
}

/// The badge counting the records that name an area: a warning when none does.
fn named_by(ui: &mut Ui, records: usize) {
    if records == 0 {
        let text = tr!("board-setup-rule-areas-no-records");
        ui.add(widgets::badge(text).status(Status::Warning));
    } else {
        let text = tr!("board-setup-rule-areas-records", count = records);
        ui.add(widgets::badge(text).tone(BadgeTone::Neutral));
    }
}

/// The map, `width` wide: the Board Outline, the Footprints, every area labelled with its
/// name and rank, the `selected` one filled and in the accent colour. Each label is an
/// accessible label of its own, so its place can be read back.
fn map(ui: &mut Ui, map: &Map, selected: Option<Uuid>, ranks: &[Uuid], width: f32) {
    let t = ui.tokens();
    let size = egui::vec2(width, (width * MAP_ASPECT).min(MAP_HEIGHT).round());
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let label = tr!("board-setup-rule-areas-map");
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &label));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, t.radius.card, t.color.surface.well);
    let all = (map.outline.iter()).chain(map.areas.iter().flat_map(|(_, _, p)| p.iter()));
    // Room round the board for the labels over and under the areas.
    let room = t.space.gap + t.ty.small.line + LABEL_GAP;
    let inset = egui::vec2(t.space.gap * 2.0, room);
    let Some(fit) = Fit::of(all, rect.shrink2(inset)) else {
        return;
    };
    let closed = |points: &[(f64, f64)]| -> Vec<Pos2> {
        let mut out: Vec<Pos2> = points.iter().map(|p| fit.at(*p)).collect();
        out.extend(out.first().copied());
        out
    };
    if !map.outline.is_empty() {
        let stroke = Stroke::new(t.stroke.accent_line, t.color.icon.edge);
        painter.add(egui::Shape::line(closed(&map.outline), stroke));
    }
    let ink = t.color.text.muted;
    for (designator, lo, hi) in &map.footprints {
        let part = Rect::from_two_pos(fit.at(*lo), fit.at(*hi));
        painter.rect_filled(part, t.radius.mark, t.color.fill.press);
        if part.width() > 14.0 && part.height() > 8.0 {
            let font = t.ty.small.font_id();
            painter.text(part.center(), Align2::CENTER_CENTER, designator, font, ink);
        }
    }
    // The labels are placed by rank, the highest first, so it gets the first choice.
    let rank = |uuid: &Uuid| {
        ranks
            .iter()
            .position(|r| r == uuid)
            .map_or(usize::MAX, |i| i)
    };
    let mut by_rank: Vec<_> = map.areas.iter().collect();
    by_rank.sort_by_key(|(uuid, _, _)| rank(uuid));
    let mut placed: Vec<Rect> = Vec::new();
    let mut labels = std::collections::BTreeMap::new();
    for (uuid, name, points) in by_rank {
        let line = closed(points);
        let Some(outline) = bounds(&line) else {
            continue;
        };
        let text = tr!(
            "board-setup-rule-areas-map-label",
            name = name.as_str(),
            rank = rank(uuid).saturating_add(1)
        );
        let galley = painter.layout_no_wrap(text.clone(), t.ty.small.font_id(), ink);
        let at = place_label(outline, galley.size(), rect, &placed);
        placed.push(at);
        labels.insert(*uuid, (text, at));
    }
    // The others first, so the highlighted one is drawn over them.
    let mut areas: Vec<_> = map.areas.iter().collect();
    areas.sort_by_key(|(uuid, _, _)| Some(*uuid) == selected);
    for (uuid, _, points) in areas {
        let on = Some(*uuid) == selected;
        let line = closed(points);
        let color = if on { t.color.accent.solid } else { ink };
        let corners = &line[..line.len().saturating_sub(1)];
        if on && corners.len() > 2 && convex(corners) {
            let fill = t.color.accent.subtle;
            painter.add(egui::Shape::convex_polygon(
                corners.to_vec(),
                fill,
                Stroke::NONE,
            ));
        }
        painter.extend(egui::Shape::dashed_line(
            &line,
            Stroke::new(t.stroke.accent_line, color),
            4.0,
            3.0,
        ));
        if let Some((text, at)) = labels.get(uuid) {
            let font = t.ty.small.font_id();
            painter.text(at.min, Align2::LEFT_TOP, text, font, color);
            let id = egui::Id::NULL.with(("rule-area-map-label", uuid));
            let label = ui.interact(*at, id, Sense::hover());
            label.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
        }
    }
}

/// The bounds of `line`.
fn bounds(line: &[Pos2]) -> Option<Rect> {
    let first = *line.first()?;
    Some(line.iter().fold(Rect::from_min_max(first, first), |r, p| {
        r.union(Rect::from_min_max(*p, *p))
    }))
}

/// Where a label of `size` goes for an area with `outline` bounds, inside `map` and clear
/// of every label `placed`: over the area's top-left corner as on the board, else over its
/// top-right, under its bottom-left or bottom-right, or inside its top-left; else the
/// nearest free place down or up from the first; else under every label placed.
fn place_label(outline: Rect, size: egui::Vec2, map: Rect, placed: &[Rect]) -> Rect {
    let gap = LABEL_GAP;
    let at = |x: f32, y: f32| Rect::from_min_size(Pos2::new(x, y), size);
    // Kept inside the map where it fits.
    let inside = |r: Rect| {
        let dx = (map.left() - r.left()).max(0.0) + (map.right() - r.right()).min(0.0);
        let dy = (map.top() - r.top()).max(0.0) + (map.bottom() - r.bottom()).min(0.0);
        r.translate(egui::vec2(dx, dy))
    };
    let free = |r: &Rect| {
        placed
            .iter()
            .all(|p| !r.expand(gap / 2.0).intersects(p.expand(gap / 2.0)))
    };
    let above = outline.top() - gap - size.y;
    let below = outline.bottom() + gap;
    let candidates = [
        at(outline.left(), above),
        at(outline.right() - size.x, above),
        at(outline.left(), below),
        at(outline.right() - size.x, below),
        at(outline.left() + gap, outline.top() + gap),
    ]
    .map(inside);
    if let Some(found) = candidates.iter().find(|r| free(r)) {
        return *found;
    }
    let first = candidates[0];
    let step = size.y + gap;
    let rows = (map.height() / step).ceil() as i32;
    for n in 1..=rows {
        for dy in [n as f32 * step, -(n as f32) * step] {
            let r = first.translate(egui::vec2(0.0, dy));
            if r.top() >= map.top() && r.bottom() <= map.bottom() && free(&r) {
                return r;
            }
        }
    }
    let lowest = placed
        .iter()
        .map(|p| p.bottom())
        .fold(first.top(), f32::max);
    at(first.left(), lowest + gap * 2.0)
}

/// Whether the closed outline through `points` turns one way only, so egui can fill it.
fn convex(points: &[Pos2]) -> bool {
    let n = points.len();
    let turns: Vec<f32> = (0..n)
        .map(|i| {
            let (a, b, c) = (points[i], points[(i + 1) % n], points[(i + 2) % n]);
            (b - a).x * (c - b).y - (b - a).y * (c - b).x
        })
        .filter(|t| t.abs() > 1e-3)
        .collect();
    turns.iter().all(|t| *t > 0.0) || turns.iter().all(|t| *t < 0.0)
}

/// Board mm to the map's points: the whole drawing fitted in, y up.
struct Fit {
    lo: (f64, f64),
    hi_y: f64,
    scale: f64,
    origin: Pos2,
}

impl Fit {
    fn of<'a>(points: impl Iterator<Item = &'a (f64, f64)>, rect: Rect) -> Option<Fit> {
        let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
        for p in points {
            lo = (lo.0.min(p.0), lo.1.min(p.1));
            hi = (hi.0.max(p.0), hi.1.max(p.1));
        }
        let (w, h) = (hi.0 - lo.0, hi.1 - lo.1);
        if !(w > 0.0 || h > 0.0) {
            return None;
        }
        let scale = (rect.width() as f64 / w.max(1e-9)).min(rect.height() as f64 / h.max(1e-9));
        let used = egui::vec2((w * scale) as f32, (h * scale) as f32);
        let origin = rect.center() - used / 2.0;
        Some(Fit {
            lo,
            hi_y: hi.1,
            scale,
            origin,
        })
    }

    fn at(&self, (x, y): (f64, f64)) -> Pos2 {
        Pos2::new(
            self.origin.x + ((x - self.lo.0) * self.scale) as f32,
            self.origin.y + ((self.hi_y - y) * self.scale) as f32,
        )
    }
}
