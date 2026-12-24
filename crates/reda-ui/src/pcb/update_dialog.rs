//! The PCB's Update from Library: the Mechanical Parts placed straight onto the board whose
//! Footprint copy differs from the Library's (`pcb.footprint.update_preview`), each with
//! its Pad changes and, for a Locally Edited Footprint, the local edits the update removes
//! with the overlay compare. Apply runs `pcb.footprint.update_from_library` with the
//! preview's hash, leaving out the unticked rows. Instances with a Component update
//! through the schematic's dialog and Sync.

use std::collections::BTreeMap;

use egui::{Id, Role, Ui, WidgetInfo};
use reda_engine::command::CommandError;
use reda_engine::model::Uuid;
use reda_engine::model::local_edit::LocalEdit;
use reda_engine::schematic::{Aspect, LibraryStatus, Mechanical};
use serde_json::{Value, json};

use crate::schematic_dialogs::update::{
    Pictures, PicturesOf, Section, aspect_name, describe_change, describe_problem, edited_copy,
    local_edits_compare, review,
};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Column, Tooltip as _};

/// One Footprint instance of the preview.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardRow {
    pub instance: Uuid,
    pub designator: String,
    /// The Footprint's name.
    pub name: String,
    pub status: LibraryStatus,
    pub reason: Option<String>,
    /// The changes in words, by section.
    pub changes: Vec<(Section, String)>,
    pub lost_local_edits: Vec<LocalEdit>,
    /// The aspects that differ, and those taken.
    pub differs: Vec<Aspect>,
    pub aspects: Vec<Aspect>,
    pub problems: Vec<String>,
    /// The mechanical differences to look at, where a native Model comes in the place of a
    /// STEP one, and whether that is done.
    pub review: Vec<Mechanical>,
    pub reviewed: bool,
    /// A Problem or something not looked at stops it, or it is Source Missing.
    pub blocked: bool,
    pub included: bool,
}

/// What a Footprint on the board alone can take.
const ASPECTS: [Aspect; 2] = [Aspect::Footprints, Aspect::Appearance];

/// The PCB's Update from Library dialog.
#[derive(Debug)]
pub struct BoardUpdateDialog {
    /// The aspects every row takes.
    aspects: Vec<Aspect>,
    pictures: Pictures,
    /// What was looked at, by instance.
    reviewed: BTreeMap<Uuid, Vec<Mechanical>>,
    rows: Vec<BoardRow>,
    preview_hash: String,
    /// The row whose details show.
    shown: Option<Uuid>,
    error: Option<String>,
}

impl BoardUpdateDialog {
    /// The preview of every outdated Mechanical Part, each ticked unless blocked.
    pub fn new(shell: &mut Shell) -> BoardUpdateDialog {
        let mut dialog = BoardUpdateDialog {
            aspects: ASPECTS.to_vec(),
            pictures: Pictures::default(),
            reviewed: BTreeMap::new(),
            rows: Vec::new(),
            preview_hash: String::new(),
            shown: None,
            error: None,
        };
        dialog.preview(shell);
        dialog
    }

    /// Previews again with the aspects chosen, keeping what is unticked.
    fn preview(&mut self, shell: &mut Shell) {
        let excluded: Vec<Uuid> = (self.rows.iter())
            .filter(|r| !r.included && !r.blocked)
            .map(|r| r.instance)
            .collect();
        self.rows.clear();
        self.error = None;
        match shell.run(
            "pcb.footprint.update_preview",
            json!({"aspects": self.aspects, "reviewed": review::given(&self.reviewed)}),
        ) {
            Ok(out) => {
                self.preview_hash = out["preview_hash"].as_str().unwrap_or_default().to_owned();
                let rows = out["footprints"].as_array().into_iter().flatten();
                self.rows = rows.filter_map(board_row).collect();
                for row in &mut self.rows {
                    row.included &= !excluded.contains(&row.instance);
                }
            }
            Err(e) => self.error = Some(e.message),
        }
        let there = |shown: &Uuid| self.rows.iter().any(|r| r.instance == *shown);
        self.shown = (self.shown.filter(there)).or_else(|| Some(self.rows.first()?.instance));
    }

    /// Takes `aspect` for every row, or leaves it, and previews again.
    pub fn set_aspect(&mut self, shell: &mut Shell, aspect: Aspect, on: bool) {
        self.aspects.retain(|a| *a != aspect);
        if on {
            self.aspects.push(aspect);
        }
        self.aspects.sort();
        self.reviewed.clear();
        self.preview(shell);
    }

    /// Says that the mechanical differences of `instance` were looked at, or takes it back.
    pub fn set_reviewed(&mut self, shell: &mut Shell, instance: Uuid, on: bool) {
        let Some(row) = self.rows.iter().find(|r| r.instance == instance) else {
            return;
        };
        match on {
            true => self.reviewed.insert(instance, row.review.clone()),
            false => self.reviewed.remove(&instance),
        };
        self.preview(shell);
    }

    /// The outdated Mechanical Parts, by Designator.
    pub fn rows(&self) -> &[BoardRow] {
        &self.rows
    }

    /// Ticks or unticks a row; a blocked one can't be ticked.
    pub fn set_included(&mut self, instance: Uuid, on: bool) {
        for row in &mut self.rows {
            if row.instance == instance && (!row.blocked || !on) {
                row.included = on;
            }
        }
    }

    /// Shows the details of `instance`.
    pub fn show_row(&mut self, instance: Uuid) {
        self.shown = Some(instance);
    }

    /// Updates the ticked rows, as previewed.
    pub fn apply(&mut self, shell: &mut Shell) -> Result<(), CommandError> {
        let excluded: Vec<Uuid> = (self.rows.iter())
            .filter(|r| !r.included)
            .map(|r| r.instance)
            .collect();
        shell.run_reporting(
            "pcb.footprint.update_from_library",
            json!({
                "preview_hash": self.preview_hash, "aspects": self.aspects, "excluded": excluded,
                "reviewed": review::given(&self.reviewed),
            }),
        )?;
        Ok(())
    }

    /// Draws the dialog. Returns whether it is still open.
    pub fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> bool {
        let mut result = (false, false);
        let mut clicked = None;
        let mut ticked = None;
        let mut aspect_ticked = None;
        let mut review_ticked = None;
        let height = (ctx.content_rect().height() - 220.0).max(160.0);
        let modal = crate::modal::Dialog::new(
            Id::NULL.with("pcb-update-from-library"),
            tr!("library-update-board-title"),
        )
        .width(620.0)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("pcb-update-rows")
                .max_height(height)
                .show(ui, |ui| {
                    if self.rows.is_empty() && self.error.is_none() {
                        let t = ui.tokens();
                        ui.label(
                            t.ty.body
                                .rich(tr!("library-update-board-none"))
                                .color(t.color.text.muted),
                        );
                    }
                    let t = ui.tokens();
                    ui.horizontal(|ui| {
                        ui.label(t.ty.body.rich(tr!("library-update-aspects")));
                        for aspect in ASPECTS {
                            let mut on = self.aspects.contains(&aspect);
                            let tick = widgets::checkbox(&mut on, aspect_name(aspect));
                            if ui.add(tick).clicked() {
                                aspect_ticked = Some((aspect, on));
                            }
                        }
                    });
                    // The Designator rows are one width, the widest Designator's.
                    let row_width = self
                        .rows
                        .iter()
                        .map(|r| text_width(ui, &t.ty.body, &r.designator))
                        .fold(0.0, f32::max)
                        + 2.0 * t.space.row_x;
                    widgets::table("pcb-update-grid")
                        .columns([
                            Column::auto(),
                            Column::auto(),
                            Column::auto(),
                            Column::auto(),
                        ])
                        .show(ui, |table| {
                            for row in &self.rows {
                                table.row(|cells| {
                                    let mut on = row.included;
                                    let enabled = !row.blocked;
                                    let name = tr!(
                                        "library-update-include",
                                        designator = row.designator.clone()
                                    );
                                    let response = cells.ui_enabled(enabled, |ui| {
                                        ui.add(widgets::checkbox(&mut on, ""))
                                    });
                                    response.widget_info(|| {
                                        WidgetInfo::selected(Role::CheckBox, enabled, on, &name)
                                    });
                                    if response.clicked() {
                                        ticked = Some((row.instance, on));
                                    }
                                    let shown = self.shown == Some(row.instance);
                                    let label = cells.ui(|ui| {
                                        ui.add(
                                            widgets::list_row(row.designator.as_str())
                                                .selected(shown)
                                                .width(row_width),
                                        )
                                    });
                                    let designator = row.designator.clone();
                                    label.widget_info(|| {
                                        WidgetInfo::selected(
                                            Role::ListItem,
                                            true,
                                            shown,
                                            &designator,
                                        )
                                    });
                                    if label.clicked() {
                                        clicked = Some(row.instance);
                                    }
                                    cells.text(&row.name);
                                    let status = crate::schematic_dialogs::update::status_text(
                                        row.status,
                                        &row.differs,
                                    );
                                    cells.text(status);
                                });
                            }
                        });
                    if let Some(row) = self
                        .shown
                        .and_then(|s| self.rows.iter().find(|r| r.instance == s))
                    {
                        ui.add_space(t.space.section);
                        ui.label(
                            t.ty.title
                                .rich(tr!(
                                    "library-update-preview-of",
                                    designator = row.designator.clone()
                                ))
                                .color(t.color.text.primary),
                        );
                        for section in [Section::Footprints, Section::Appearance] {
                            let lines = || row.changes.iter().filter(|(s, _)| *s == section);
                            if lines().next().is_none() {
                                continue;
                            }
                            let title = t.ty.body_strong.rich(section.title());
                            ui.label(title.color(t.color.text.primary));
                            for (_, change) in lines() {
                                ui.label(t.ty.body.rich(change).color(t.color.text.primary));
                            }
                        }
                        for problem in &row.problems {
                            ui.label(t.ty.body.rich(problem).color(t.color.warning.text));
                        }
                        if let Some(reason) = &row.reason {
                            ui.label(
                                t.ty.body
                                    .rich(tr!(
                                        "library-update-source-missing",
                                        reason = reason.clone()
                                    ))
                                    .color(t.color.warning.text),
                            );
                        }
                        if !row.lost_local_edits.is_empty() {
                            ui.label(
                                t.ty.body_strong
                                    .rich(tr!("library-update-section-local-edits"))
                                    .color(t.color.text.primary),
                            );
                            let compare = edited_copy(shell, row.instance);
                            local_edits_compare(
                                ui,
                                row.instance,
                                &row.lost_local_edits,
                                compare.as_ref(),
                            );
                        }
                        if !row.changes.is_empty() {
                            let of = PicturesOf {
                                of: row.instance,
                                aspects: row.aspects.clone(),
                                part: None,
                                preview_hash: self.preview_hash.clone(),
                                linked: false,
                            };
                            self.pictures.show(ui, shell, of, !row.review.is_empty());
                        }
                        let tick = review::tick(ui, &row.designator, &row.review, row.reviewed);
                        if let Some(on) = tick {
                            review_ticked = Some((row.instance, on));
                        }
                    }
                });
            if let Some(error) = &self.error {
                let t = ui.tokens();
                ui.label(t.ty.body.rich(error).color(t.color.error.text));
            }
            crate::modal::buttons(ui, |ui| {
                let any = (self.rows.iter()).any(|r| r.included && !r.aspects.is_empty());
                result.0 = ui
                    .add_enabled(any, widgets::button(tr!("library-update-apply")).primary())
                    .disabled_tooltip(tr!("library-update-none-ticked"))
                    .clicked();
                result.1 = ui.add(widgets::button(tr!("dialog-cancel"))).clicked();
            });
        });
        if let Some(instance) = clicked {
            self.show_row(instance);
        }
        if let Some((instance, on)) = ticked {
            self.set_included(instance, on);
        }
        if let Some((aspect, on)) = aspect_ticked {
            self.set_aspect(shell, aspect, on);
        }
        if let Some((instance, on)) = review_ticked {
            self.set_reviewed(shell, instance, on);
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
}

/// One Footprint of `pcb.footprint.update_preview`.
fn board_row(f: &Value) -> Option<BoardRow> {
    let aspects = |v: &Value| serde_json::from_value(v.clone()).unwrap_or_default();
    let status = match f["status"] == "source_missing" {
        true => LibraryStatus::SourceMissing,
        false => LibraryStatus::LibraryDiffers,
    };
    let blocked = f["blocked"] == true || status == LibraryStatus::SourceMissing;
    let (review, reviewed) = review::of(f);
    Some(BoardRow {
        review,
        reviewed,
        instance: f["instance"].as_str()?.parse().ok()?,
        designator: f["designator"].as_str().unwrap_or_default().to_owned(),
        name: f["name"].as_str().unwrap_or_default().to_owned(),
        status,
        reason: f["reason"].as_str().map(str::to_owned),
        changes: (f["changes"].as_array().into_iter().flatten())
            .map(describe_change)
            .collect(),
        lost_local_edits: serde_json::from_value(f["lost_local_edits"].clone()).unwrap_or_default(),
        differs: aspects(&f["differs"]),
        aspects: aspects(&f["aspects"]),
        problems: (f["problems"].as_array().into_iter().flatten())
            .map(describe_problem)
            .collect(),
        blocked,
        included: !blocked,
    })
}

/// The width of `text` on one line in `style`.
fn text_width(ui: &Ui, style: &crate::theme::Text, text: &str) -> f32 {
    let galley = ui
        .painter()
        .layout_job(style.job(text, egui::Color32::TRANSPARENT));
    galley.size().x.ceil()
}
