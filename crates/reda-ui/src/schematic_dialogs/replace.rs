//! Replace Part: the Library panel's picker of Parts, with the current Part on top and the
//! pin differences under it (`schematic.component.replace_preview`), then
//! `schematic.component.replace_part` for every Component it opened on. For a generic
//! Part (one with no MPN) the Component's value seeds the search.
//!
//! The same picker is Choose Component on page 2 of Update from Library, where it only
//! returns the Part chosen.

use std::collections::BTreeMap;

use egui::{Id, Role, WidgetInfo};
use reda_engine::command::CommandError;
use reda_engine::library::{Library, LibraryIndex, Matches, PartRow, SearchQuery};
use reda_engine::model::Uuid;
use reda_engine::schematic::Mechanical;
use serde_json::json;

use super::update::{Pictures, PicturesOf, Section, describe_change, review};
use crate::shell::Shell;
use crate::tr;
use crate::widgets;

/// The most of the Parts list shown before it scrolls.
const LIST_HEIGHT: f32 = 220.0;

/// One Part the picker offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickRow {
    pub part: Uuid,
    pub name: String,
    /// Its Value, when it says more than the name.
    pub value: String,
    pub library: String,
    /// The Part the Components use now.
    pub current: bool,
}

/// Which of the Component's values a Replace keeps (`keep_fields`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeepFields {
    #[default]
    Edited,
    All,
    None,
}

impl KeepFields {
    const ALL: [KeepFields; 3] = [KeepFields::Edited, KeepFields::All, KeepFields::None];

    fn id(self) -> &'static str {
        match self {
            KeepFields::Edited => "edited",
            KeepFields::All => "all",
            KeepFields::None => "none",
        }
    }

    fn label(self) -> String {
        match self {
            KeepFields::Edited => tr!("replace-keep-edited"),
            KeepFields::All => tr!("replace-keep-all"),
            KeepFields::None => tr!("replace-keep-none"),
        }
    }
}

/// What a frame of the dialog ended with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Open,
    Closed,
    /// The picker's Part (Choose Component).
    Chosen(Uuid),
}

/// The Replace Part dialog, or Choose Component's picker.
pub struct ReplaceDialog {
    components: Vec<Uuid>,
    /// The Part the Components use now, when they share one.
    current: Option<Uuid>,
    pub search: String,
    index: LibraryIndex,
    /// What the search finds, and where the current Part is in it.
    found: Matches,
    current_at: Option<usize>,
    chosen: Option<Uuid>,
    pub keep_fields: KeepFields,
    /// The chosen Part's pin and Unit differences, and its problems.
    differences: Vec<String>,
    blocked: bool,
    /// The mechanical differences to look at, by Component, and whether that is done.
    review: BTreeMap<Uuid, Vec<Mechanical>>,
    reviewed: bool,
    preview_hash: String,
    pictures: Pictures,
    /// Only picks a Part (Choose Component), without replacing.
    picker: bool,
    error: Option<String>,
}

impl std::fmt::Debug for ReplaceDialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReplaceDialog")
            .field("components", &self.components)
            .field("chosen", &self.chosen)
            .finish_non_exhaustive()
    }
}

impl ReplaceDialog {
    /// Replace… on `components` (the Properties panel's Part row).
    pub fn new(shell: &mut Shell, components: Vec<Uuid>) -> ReplaceDialog {
        let mut dialog = ReplaceDialog {
            components,
            current: None,
            search: String::new(),
            index: shell.engine().libraries(),
            found: Matches::default(),
            current_at: None,
            chosen: None,
            keep_fields: KeepFields::default(),
            differences: Vec::new(),
            blocked: false,
            review: BTreeMap::new(),
            reviewed: false,
            preview_hash: String::new(),
            pictures: Pictures::default(),
            picker: false,
            error: None,
        };
        dialog.seed(shell);
        dialog.refresh();
        dialog
    }

    /// Choose Component's picker for `components`.
    pub(crate) fn picker(shell: &mut Shell, components: Vec<Uuid>) -> ReplaceDialog {
        ReplaceDialog {
            picker: true,
            ..ReplaceDialog::new(shell, components)
        }
    }

    /// The current Part, and for a generic one the Component's value as the search.
    fn seed(&mut self, shell: &Shell) {
        let Some(project) = shell.engine().project() else {
            return;
        };
        let mut parts = Vec::new();
        let mut value = None;
        for sheet in project
            .documents()
            .filter_map(|d| project.schematic_sheet(d.uuid))
        {
            for unit in sheet
                .units()
                .filter(|u| self.components.contains(&u.component.uuid))
            {
                if let Some(entry) = sheet.part(unit.part) {
                    if !parts.contains(&entry.part.uuid) {
                        parts.push(entry.part.uuid);
                    }
                    if entry.part.fields.mpn.is_empty() && !unit.fields.value.is_empty() {
                        value.get_or_insert_with(|| unit.fields.value.clone());
                    }
                }
            }
        }
        if let [one] = parts.as_slice() {
            self.current = Some(*one);
        }
        if let Some(value) = value.filter(|v| !v.contains(char::is_whitespace)) {
            self.search = format!("value:{value}");
        }
    }

    /// Lists the Parts for the search again: the current Part first, then the hits.
    pub fn refresh(&mut self) {
        let query = SearchQuery {
            text: self.search.clone(),
            placeable: true,
            ..SearchQuery::default()
        };
        self.found = self.index.find(&query);
        self.current_at = (self.current).and_then(|part| self.found.place(&self.index, part));
    }

    /// The current Part, when a Library holds it.
    fn current_row(&self) -> Option<PickRow> {
        let (library, part) = self.index.row(self.current?)?;
        Some(self.pick_row(library, part))
    }

    fn pick_row(&self, library: &Library, part: PartRow<'_>) -> PickRow {
        PickRow {
            part: part.uuid(),
            name: part.name().to_owned(),
            value: match part.field("value") {
                value if value != part.name() => value.to_owned(),
                _ => String::new(),
            },
            library: library.info.name.clone(),
            current: Some(part.uuid()) == self.current,
        }
    }

    /// How many Parts are offered.
    pub fn len(&self) -> usize {
        let first = usize::from(self.current_row().is_some());
        self.found.len() - usize::from(self.current_at.is_some()) + first
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The Part offered at `i`, the current one first.
    pub fn row(&self, i: usize) -> Option<PickRow> {
        let first = self.current_row();
        let i = match first {
            Some(first) if i == 0 => return Some(first),
            Some(_) => i - 1,
            None => i,
        };
        // It isn't listed twice.
        let i = i + usize::from(self.current_at.is_some_and(|at| at <= i));
        let hit = self.found.get(&self.index, i)?;
        Some(self.pick_row(hit.library, hit.part))
    }

    pub fn chosen(&self) -> Option<Uuid> {
        self.chosen
    }

    /// Chooses `part` and previews the Replace: its pin and Unit differences show.
    pub fn choose(&mut self, shell: &mut Shell, part: Uuid) {
        self.review.clear();
        self.preview_hash.clear();
        self.chosen = Some(part);
        self.preview(shell, false);
    }

    /// Says that the mechanical differences of the Components were looked at, or takes it
    /// back.
    pub fn set_reviewed(&mut self, shell: &mut Shell, on: bool) {
        self.preview(shell, on);
    }

    /// The mechanical differences that have to be looked at first, by Component.
    pub fn review(&self) -> &BTreeMap<Uuid, Vec<Mechanical>> {
        &self.review
    }

    /// Previews the Replace with the chosen Part, whose differences were looked at with
    /// `reviewed`. One that is no longer the one looked at has to be looked at again.
    fn preview(&mut self, shell: &mut Shell, reviewed: bool) {
        let Some(part) = self.chosen else {
            return;
        };
        let given = match reviewed {
            true => review::given(&self.review),
            false => json!([]),
        };
        self.differences.clear();
        self.blocked = false;
        self.error = None;
        match shell.run(
            "schematic.component.replace_preview",
            json!({"components": self.components, "part": part,
                   "keep_fields": self.keep_fields.id(), "reviewed": given}),
        ) {
            Ok(out) => {
                let hash = out["preview_hash"].as_str().unwrap_or_default();
                if reviewed && hash != self.preview_hash {
                    self.choose(shell, part);
                    return;
                }
                hash.clone_into(&mut self.preview_hash);
                self.reviewed = reviewed;
                self.review.clear();
                for c in out["components"].as_array().into_iter().flatten() {
                    let designator = c["designator"].as_str().unwrap_or_default();
                    let (review, _) = review::of(c);
                    let mechanical = !review.is_empty();
                    if let Some(of) = c["component"].as_str().and_then(|c| c.parse().ok())
                        && mechanical
                    {
                        self.review.insert(of, review);
                    }
                    for change in c["changes"].as_array().into_iter().flatten() {
                        let (section, text) = describe_change(change);
                        let kept = matches!(section, Section::Pins | Section::Units)
                            || (mechanical && section == Section::Footprints);
                        if kept {
                            self.differences.push(format!("{designator}: {text}"));
                        }
                    }
                    for problem in c["problems"].as_array().into_iter().flatten() {
                        let text = super::update::describe_problem(problem);
                        self.differences.push(format!("{designator}: {text}"));
                    }
                    self.blocked |= c["blocked"].as_bool().unwrap_or(false);
                }
            }
            Err(e) => {
                self.blocked = true;
                self.error = Some(e.message);
            }
        }
        // A picker only picks: whoever asked shows the differences and takes the tick. What
        // stops it here are the Problems alone.
        if self.picker && !reviewed && !self.review.is_empty() {
            self.preview(shell, true);
        }
    }

    /// The chosen Part's pin and Unit differences, and its problems, in words.
    pub fn differences(&self) -> &[String] {
        &self.differences
    }

    /// Replaces the Components with the chosen Part.
    pub fn apply(&mut self, shell: &mut Shell) -> Result<(), CommandError> {
        let Some(part) = self.chosen else {
            return Ok(());
        };
        let mut params = json!({
            "components": self.components, "part": part, "keep_fields": self.keep_fields.id(),
        });
        if self.reviewed {
            params["reviewed"] = review::given(&self.review);
            params["preview_hash"] = json!(self.preview_hash);
        }
        shell.run_reporting("schematic.component.replace_part", params)?;
        Ok(())
    }

    fn can_apply(&self) -> bool {
        self.chosen.is_some_and(|c| Some(c) != self.current) && !self.blocked
    }

    /// Draws the dialog for one frame.
    pub fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> Outcome {
        let mut clicked = None;
        let mut searched = false;
        let mut review_ticked = None;
        let kept = self.keep_fields;
        let mut done = (false, false);
        let title = if self.picker {
            tr!("replace-choose-title")
        } else {
            tr!("replace-title")
        };
        let modal = crate::modal::Dialog::new(Id::NULL.with(("replace-part", self.picker)), title)
            .width(420.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let label = ui.label(tr!("replace-search"));
                    searched = ui
                        .add(widgets::text_field(&mut self.search))
                        .labelled_by(label.id)
                        .changed();
                });
                egui::ScrollArea::vertical()
                    .id_salt("replace-parts")
                    .max_height(LIST_HEIGHT)
                    .show(ui, |ui| {
                        widgets::long_rows(ui, self.len(), |ui, i| {
                            let Some(row) = self.row(i) else {
                                return;
                            };
                            let mut text = row.name.clone();
                            if !row.value.is_empty() {
                                text += &format!(" · {}", row.value);
                            }
                            text += &format!("  ({})", row.library);
                            if row.current {
                                text += &tr!("replace-current");
                            }
                            let chosen = self.chosen == Some(row.part);
                            let response = ui.add(widgets::list_row(text).selected(chosen));
                            let name = row.name.clone();
                            response.widget_info(|| {
                                WidgetInfo::selected(Role::ListItem, true, chosen, &name)
                            });
                            if response.clicked() {
                                clicked = Some(row.part);
                            }
                        });
                    });
                if !self.picker {
                    ui.horizontal(|ui| {
                        let name = tr!("replace-keep-fields");
                        ui.label(&name);
                        let keep = &mut self.keep_fields;
                        let shown =
                            widgets::dropdown("replace-keep-fields", keep.label()).show(ui, |ui| {
                                for choice in KeepFields::ALL {
                                    widgets::choice_value(ui, keep, choice, choice.label());
                                }
                            });
                        shown
                            .response
                            .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &name));
                    });
                }
                super::strong(ui, tr!("replace-differences"));
                if self.chosen.is_some() && self.differences.is_empty() {
                    super::muted(ui, tr!("replace-no-differences"));
                }
                for text in &self.differences {
                    ui.label(text);
                }
                if !self.picker
                    && let Some((of, _)) = self.review.first_key_value()
                {
                    let mut all: Vec<Mechanical> =
                        self.review.values().flatten().copied().collect();
                    all.sort_unstable();
                    all.dedup();
                    let of = PicturesOf {
                        of: *of,
                        aspects: Vec::new(),
                        part: self.chosen.map(|part| (part, None)),
                        preview_hash: self.preview_hash.clone(),
                        linked: true,
                    };
                    self.pictures.show(ui, shell, of, true);
                    review_ticked = review::tick(ui, "", &all, self.reviewed);
                }
                if let Some(error) = &self.error {
                    super::error(ui, error);
                }
                let action = if self.picker {
                    tr!("replace-choose")
                } else {
                    tr!("replace-apply")
                };
                done = super::buttons(ui, &action, self.can_apply(), &tr!("replace-pick-a-part"));
            });
        if searched {
            self.refresh();
        }
        if let Some(on) = review_ticked {
            self.set_reviewed(shell, on);
        }
        if kept != self.keep_fields
            && let Some(part) = self.chosen
        {
            self.choose(shell, part);
        }
        if let Some(part) = clicked {
            self.choose(shell, part);
        }
        let (run, cancel) = done;
        if run && let Some(part) = self.chosen {
            if self.picker {
                return Outcome::Chosen(part);
            }
            match self.apply(shell) {
                Ok(()) => return Outcome::Closed,
                Err(e) => self.error = Some(e.message),
            }
        }
        if cancel || modal.should_close() {
            Outcome::Closed
        } else {
            Outcome::Open
        }
    }
}
