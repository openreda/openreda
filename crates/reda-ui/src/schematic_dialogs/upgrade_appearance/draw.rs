//! Drawing Upgrade Appearance: the rows with their choices, and the comparison of the one
//! that is shown.

use egui::{Id, Role, Ui, WidgetInfo};
use reda_engine::model::Uuid;
use reda_engine::schematic::Aspect;
use serde_json::Value;

use super::{Choice, Key, Row, UpgradeAppearanceDialog, key};
use crate::messages::mm;
use crate::schematic_dialogs::update::{
    PicturesOf, Section, describe_change, edited_copy, edited_footprint, local_edits_compare,
    review, row_width,
};
use crate::schematic_dialogs::{error, muted, strong, warning};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Column, Tooltip as _};

/// The smallest the dialog can be made.
const MIN_SIZE: egui::Vec2 = egui::vec2(480.0, 240.0);
/// The room the dialog leaves above and below its scrolling page, in the window.
const OUTSIDE_PAGE: f32 = 220.0;
/// The least height of the scrolling page.
const PAGE_MIN_HEIGHT: f32 = 160.0;
/// The widest a choice is shown.
const CHOICE_WIDTH: f32 = 300.0;

/// What a click asks for, done once the frame is drawn.
enum Click {
    Show(Uuid),
    Choose(Uuid, Option<Key>),
    Reviewed(Uuid, bool),
    Others(Uuid),
}

impl UpgradeAppearanceDialog {
    /// Draws the dialog. Returns whether it is still open.
    pub fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> bool {
        let mut clicks = Vec::new();
        let mut result = (false, false);
        let height = (ctx.content_rect().height() - OUTSIDE_PAGE).max(PAGE_MIN_HEIGHT);
        let modal = crate::modal::Dialog::new(
            Id::NULL.with("upgrade-appearance"),
            tr!("upgrade-appearance-title"),
        )
        .width(720.0)
        .min_size(MIN_SIZE)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("upgrade-appearance-page")
                .max_height(height)
                .show(ui, |ui| self.page(ui, shell, &mut clicks));
            if let Some(why) = &self.error {
                error(ui, why);
            }
            crate::modal::buttons(ui, |ui| {
                let apply = widgets::button(tr!("upgrade-appearance-apply")).primary();
                result.0 = ui
                    .add_enabled(self.can_apply(), apply)
                    .disabled_tooltip(tr!("upgrade-appearance-apply-why"))
                    .clicked();
                result.1 = ui.add(widgets::button(tr!("dialog-cancel"))).clicked();
            });
        });
        for click in clicks {
            match click {
                Click::Show(of) => self.show_row(of),
                Click::Choose(of, wanted) => {
                    self.show_row(of);
                    self.choose(shell, &[of], wanted);
                }
                Click::Reviewed(of, on) => self.set_reviewed(shell, of, on),
                Click::Others(of) => self.choose_for_others(shell, of),
            }
        }
        let (run, cancel) = result;
        if run {
            match self.apply(shell) {
                Ok(()) => return false,
                Err(e) => self.error = Some(e.message),
            }
        }
        !(cancel || modal.should_close())
    }

    fn page(&mut self, ui: &mut Ui, shell: &mut Shell, clicks: &mut Vec<Click>) {
        if self.rows.is_empty() {
            if self.error.is_none() {
                muted(ui, tr!("upgrade-appearance-none"));
            }
            return;
        }
        muted(ui, tr!("upgrade-appearance-about"));
        let designators = row_width(ui, self.rows.iter().map(|r| r.designator.as_str()));
        widgets::table("upgrade-appearance-rows")
            .columns([Column::auto(); 4])
            .show(ui, |table| {
                table.header(|h| {
                    h.text(tr!("upgrade-appearance-col-component"));
                    h.text(tr!("upgrade-appearance-col-step"));
                    h.text(tr!("upgrade-appearance-col-native"));
                    h.text(tr!("upgrade-appearance-col-state"));
                });
                for row in &self.rows {
                    table.row(|cells| {
                        let shown = self.shown == Some(row.of);
                        let line = widgets::list_row(row.designator.as_str())
                            .selected(shown)
                            .width(designators);
                        let response = cells.ui(|ui| ui.add(line));
                        response.widget_info(|| {
                            WidgetInfo::selected(Role::ListItem, true, shown, &row.designator)
                        });
                        if response.clicked() {
                            clicks.push(Click::Show(row.of));
                        }
                        let files = row.placement["models"].as_array().into_iter().flatten();
                        let files: Vec<&str> =
                            files.filter_map(|m| m["file_name"].as_str()).collect();
                        cells.text(files.join(", "));
                        cells.ui(|ui| choices(ui, row, clicks));
                        cells.text(state(row));
                    });
                }
            });
        let Some(row) = self.shown.and_then(|of| self.row(of)) else {
            return;
        };
        let (Some(choice), Some(candidate)) = (row.choice.clone(), row.chosen()) else {
            return;
        };
        let t = ui.tokens();
        ui.add_space(t.space.section);
        let heading = t.ty.heading.rich(&row.designator);
        ui.label(heading.color(t.color.text.primary));
        compare(ui, row, candidate);
        let changes = compared_changes(candidate, &choice);
        for section in Section::ALL {
            let mut lines = (changes.iter()).filter(|(s, _)| *s == section).peekable();
            if lines.peek().is_some() {
                strong(ui, section.title());
            }
            for (_, line) in lines {
                ui.label(line);
            }
        }
        for problem in &choice.problems {
            warning(ui, problem);
        }
        if !choice.lost_local_edits.is_empty() {
            strong(ui, tr!("library-update-section-local-edits"));
            let copies = match row.linked {
                true => edited_footprint(shell, row.of),
                false => edited_copy(shell, row.of),
            };
            local_edits_compare(ui, row.of, &choice.lost_local_edits, copies.as_ref());
        }
        let of = pictures_of(row, candidate, &choice);
        let (of_row, designator, linked) = (row.of, row.designator.clone(), row.linked);
        self.pictures.show(ui, shell, of, true);
        let done = review::tick(ui, &designator, &choice.review, choice.reviewed);
        if let Some(on) = done {
            clicks.push(Click::Reviewed(of_row, on));
        }
        let others = self.others(of_row).len();
        if others > 0 {
            let button = widgets::button(tr!("upgrade-appearance-others", count = others));
            let response = ui.add(button);
            if response
                .tooltip(tr!("upgrade-appearance-others-tip"))
                .clicked()
            {
                clicks.push(Click::Others(of_row));
            }
        }
        if linked {
            muted(ui, tr!("upgrade-appearance-sync"));
        }
    }
}

/// The changes in words. Those of the Footprint are of the one placed against the one taken,
/// Pad by Pad, also when the Edit gives the Part's Footprints others.
fn compared_changes(candidate: &Value, choice: &Choice) -> Vec<(Section, String)> {
    let compared = |s: Section| matches!(s, Section::Footprints | Section::Appearance);
    let edit = choice.changes.iter().filter(|(s, _)| !compared(*s));
    let looks = candidate["looks"].as_array().into_iter().flatten();
    let own = candidate.get("layout").into_iter().chain(looks);
    edit.cloned().chain(own.map(describe_change)).collect()
}

/// What the pictures show: the update or the Replace that `candidate` names.
fn pictures_of(row: &Row, candidate: &Value, choice: &Choice) -> PicturesOf {
    let params = &candidate["params"];
    let replaces = params.get("part").is_some() || params.get("replace").is_some();
    PicturesOf {
        of: row.of,
        aspects: vec![Aspect::Footprints, Aspect::Appearance],
        part: replaces.then_some((choice.key.part, Some(choice.key.footprint))),
        preview_hash: choice.preview_hash.clone(),
        linked: row.linked,
    }
}

/// The dropdown with what `row` can take.
fn choices(ui: &mut Ui, row: &Row, clicks: &mut Vec<Click>) {
    let name = |candidate: &Value| {
        let s = |key: &str| candidate[key].as_str().unwrap_or_default().to_owned();
        tr!(
            "upgrade-appearance-candidate",
            part = s("part_name"),
            footprint = s("footprint_name"),
            library = s("library")
        )
    };
    if row.candidates().is_empty() {
        muted(ui, tr!("upgrade-appearance-no-candidates"));
        return;
    }
    let keep = tr!("upgrade-appearance-keep");
    let now = row.choice.as_ref().map(|c| c.key);
    let shown = row.chosen().map_or(keep.clone(), name);
    let dropdown = widgets::dropdown(("upgrade-appearance-choice", row.of), shown)
        .max_width(CHOICE_WIDTH)
        .show(ui, |ui| {
            if ui.add(widgets::choice(now.is_none(), keep)).clicked() {
                clicks.push(Click::Choose(row.of, None));
            }
            for candidate in row.candidates() {
                let own = key(candidate);
                let chosen = own.is_some() && own == now;
                if ui.add(widgets::choice(chosen, name(candidate))).clicked() {
                    clicks.push(Click::Choose(row.of, own));
                }
            }
        });
    let label = tr!(
        "upgrade-appearance-choice-of",
        designator = row.designator.clone()
    );
    (dropdown.response).widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &label));
}

fn state(row: &Row) -> String {
    match &row.choice {
        None if row.candidates().is_empty() => String::new(),
        None => tr!(
            "upgrade-appearance-state-open",
            count = row.candidates().len()
        ),
        Some(c) if !c.blocked => tr!("upgrade-appearance-state-ready"),
        Some(c) if !c.review.is_empty() && !c.reviewed => {
            tr!("upgrade-appearance-state-review")
        }
        Some(_) => tr!("upgrade-appearance-state-blocked"),
    }
}

/// What speaks for `candidate`, and its measures beside those of the STEP Model.
fn compare(ui: &mut Ui, row: &Row, candidate: &Value) {
    for evidence in candidate["evidence"].as_array().into_iter().flatten() {
        match evidence.as_str() {
            Some("same_part") => {
                ui.label(tr!("upgrade-appearance-evidence-same-part"));
            }
            Some("same_order_code") => {
                ui.label(tr!("upgrade-appearance-evidence-same-order-code"));
            }
            Some("mpn_alone") => {
                warning(ui, tr!("upgrade-appearance-evidence-mpn-alone"));
            }
            _ => {
                warning(ui, tr!("upgrade-appearance-evidence-other-manufacturer"));
            }
        }
    }
    let before = Measures::of(&row.placement["measured"]);
    let after = Measures::of(&candidate["measured"]);
    widgets::table(("upgrade-appearance-measures", row.of))
        .columns([Column::auto(); 3])
        .show(ui, |table| {
            table.header(|h| {
                h.text(tr!("upgrade-appearance-col-measure"));
                h.text(tr!("upgrade-appearance-col-before"));
                h.text(tr!("upgrade-appearance-col-after"));
            });
            for (name, value) in [
                (
                    tr!("upgrade-appearance-size"),
                    Measures::size as fn(&Measures) -> String,
                ),
                (tr!("upgrade-appearance-middle"), Measures::middle),
                (tr!("upgrade-appearance-bottom"), Measures::bottom),
                (tr!("upgrade-appearance-top"), Measures::top),
            ] {
                let text = |m: &Option<Measures>| {
                    (m.as_ref()).map_or_else(|| tr!("upgrade-appearance-not-measured"), value)
                };
                table.row(|cells| {
                    cells.text(name);
                    cells.text(text(&before));
                    cells.text(text(&after));
                });
            }
            table.row(|cells| {
                cells.text(tr!("upgrade-appearance-contacts"));
                cells.text(tr!("upgrade-appearance-contacts-unknown"));
                cells.text(contacts(&candidate["contacts"]));
            });
        });
    let names = |v: &Value| {
        let list = v.as_array().into_iter().flatten();
        let list: Vec<&str> = list.filter_map(Value::as_str).collect();
        list.join(", ")
    };
    let bare = names(&candidate["contacts"]["bare"]);
    if !bare.is_empty() {
        warning(ui, tr!("upgrade-appearance-contacts-bare", numbers = bare));
    }
    let configurations = names(&candidate["configurations"]);
    if !configurations.is_empty() {
        ui.label(tr!(
            "upgrade-appearance-configurations",
            names = configurations
        ));
    }
}

fn contacts(contacts: &Value) -> String {
    let count = contacts["count"].as_i64().unwrap_or_default();
    let unfit = contacts["faults"].as_array().into_iter().flatten();
    let unfit: Vec<&str> = unfit.filter_map(|c| c["number"].as_str()).collect();
    match unfit.is_empty() {
        true => tr!("upgrade-appearance-contacts-fit", count = count),
        false => tr!(
            "upgrade-appearance-contacts-unfit",
            count = count,
            numbers = unfit.join(", ")
        ),
    }
}

/// The box round a Model on its Footprint.
struct Measures {
    min: [i64; 3],
    max: [i64; 3],
}

impl Measures {
    fn of(measured: &Value) -> Option<Measures> {
        let corner = |key: &str| serde_json::from_value(measured[key].clone()).ok();
        Some(Measures {
            min: corner("min")?,
            max: corner("max")?,
        })
    }

    fn size(&self) -> String {
        let side = |axis: usize| rounded(self.max[axis] - self.min[axis]);
        format!("{} × {} × {}", side(0), side(1), side(2))
    }

    fn middle(&self) -> String {
        let at = |axis: usize| rounded(i64::midpoint(self.min[axis], self.max[axis]));
        format!("{}, {}", at(0), at(1))
    }

    fn bottom(&self) -> String {
        rounded(self.min[2])
    }

    fn top(&self) -> String {
        rounded(self.max[2])
    }
}

/// A length to the µm, which is finer than any package is drawn.
fn rounded(nm: i64) -> String {
    mm((nm + 500).div_euclid(1_000) * 1_000)
}
