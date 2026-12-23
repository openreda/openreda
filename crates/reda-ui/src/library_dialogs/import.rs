//! Import part: the files a vendor download service provides, picked (or typed) and
//! imported into a chosen Library as a Symbol, a Footprint and a Part with
//! `library.import_part`. That is a KiCad symbol file with its footprint file, a vendor
//! zip or folder holding them (picked with **Folder…**), an EasyEDA/LCSC part, library or
//! project file alone, or a loose EasyEDA symbol and footprint.
//!
//! An EasyEDA library or project may hold several devices. `library.import_part.preview`
//! lists them, and the dialog shows each with a check box (its name, LCSC number and
//! footprint): the ticked ones are imported (`devices`), each as its own Part.
//!
//! An EasyEDA part names its 3D model but holds no STEP, so the dialog shows a **Model**
//! row per part to import: the model's title and the STEP file matched beside the input
//! or in its zip, or "not found", with **Choose file…** to give one (`models`). After the
//! import, each part's report goes to Messages ([`reported`]).
//!
//! A KiCad footprint names its own models, so the dialog shows a **Model** row per
//! `(model …)` entry ([`KicadRow`]): the STEP file found for it (path variables resolved to
//! the `import.kicad_3d_models_dir` Preference), or "not found", with a note when a VRML
//! reference is swapped for STEP, a scale is applied or cannot be, or the model is hidden.
//! A STEP file in a vendor zip or folder that no footprint names has a row too, noted as
//! placed at zero offset.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};

use egui::{Id, Role, Ui, WidgetInfo};
use reda_engine::command::CommandError;
use reda_engine::commands::import_part::{ImportPartPreviewParams, preview};
use reda_engine::model::{Severity, Uuid};
use serde_json::{Value, json};

use crate::command_dialog::{Outcome, ParamsDialog};
use crate::dialogs::{FileDialogs, Pick};
use crate::messages::Note;
use crate::settings::layout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Tooltip as _};

/// The Messages source of an import's report lines.
pub const IMPORT_REPORT: &str = "import_part";

/// One part's 3D model, as the preview found it.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRow {
    /// What `models` keys the part by.
    pub key: String,
    /// The part's name.
    pub part: String,
    /// The model's title in the EasyEDA files.
    pub title: String,
    /// The STEP file that places it, when one is matched or chosen.
    pub file: Option<String>,
}

/// One device of the file, as the preview lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceRow {
    /// What `devices` and `models` key it by.
    pub key: String,
    /// The Part's name.
    pub name: String,
    pub lcsc: Option<String>,
    /// The footprint's name.
    pub footprint: String,
    /// The model's title and the STEP file matched for it, when the device names one.
    pub model: Option<(String, Option<String>)>,
}

impl DeviceRow {
    /// Its check box's text: name, LCSC number and footprint, or its key (its name, told
    /// apart from a namesake) and footprint when it has no LCSC number.
    fn label(&self) -> String {
        match &self.lcsc {
            Some(lcsc) => tr!(
                "import-device",
                name = self.name.as_str(),
                lcsc = lcsc.as_str(),
                footprint = self.footprint.as_str()
            ),
            None => tr!(
                "import-device-no-lcsc",
                key = self.key.as_str(),
                footprint = self.footprint.as_str()
            ),
        }
    }
}

/// One model a KiCad footprint names, as the preview found it.
#[derive(Clone, Debug, PartialEq)]
pub struct KicadRow {
    /// The file name the footprint gives.
    pub title: String,
    /// The STEP file found for it.
    pub file: Option<String>,
    /// What does not carry over as written: a swap, a scale, a hidden model.
    pub note: Option<KicadNote>,
}

/// Why a KiCad model row has a note.
#[derive(Clone, Debug, PartialEq)]
pub enum KicadNote {
    /// Hidden in KiCad, so left out.
    Hidden,
    /// A STEP file of the same name stands in for the VRML reference.
    Swapped,
    /// Scaled once on import by this factor.
    Scaled(f64),
    /// A scale a Model Body cannot show: placed unscaled.
    NotScaled([f64; 3]),
    /// A STEP file in the vendor zip or folder that no footprint names: placed at zero
    /// offset.
    Unreferenced,
}

impl KicadNote {
    fn text(&self) -> String {
        let n = |v: f64| format!("{v}");
        match self {
            KicadNote::Hidden => tr!("import-model-hidden"),
            KicadNote::Swapped => tr!("import-model-swapped"),
            KicadNote::Scaled(f) => tr!("import-model-scaled", factor = n(*f)),
            KicadNote::NotScaled([x, y, z]) => tr!(
                "import-model-not-scaled",
                scale = format!("({}, {}, {})", n(*x), n(*y), n(*z))
            ),
            KicadNote::Unreferenced => tr!("import-model-unreferenced"),
        }
    }

    /// Whether the model does not come across as KiCad shows it.
    fn warns(&self) -> bool {
        matches!(self, KicadNote::Hidden | KicadNote::NotScaled(_))
    }
}

/// The Import part dialog's state.
pub struct ImportDialog {
    /// The symbol file, or an EasyEDA part file alone.
    pub symbol_file: String,
    /// The footprint file; empty for an EasyEDA part file.
    pub footprint_file: String,
    pub library: Option<Uuid>,
    /// The Part's name; empty takes the symbol's.
    pub name: String,
    /// Which symbol of a file holding several; empty takes the only one.
    pub symbol: String,
    /// The STEP file chosen for a part's model, by the part's key.
    pub models: BTreeMap<String, String>,
    /// The keys of the devices ticked in a file of several.
    pub devices: BTreeSet<String>,
    error: Option<String>,
    files: FileDialogs,
    /// The part whose model the open picker chooses.
    picking: Option<String>,
    /// The devices of the last preview, and the inputs it was made for.
    rows: Option<(Value, Vec<DeviceRow>)>,
    /// The KiCad model rows of the last preview, and the inputs and models folder it was
    /// made for.
    kicad_rows: Option<(Value, Option<String>, Vec<KicadRow>)>,
    /// The `import.kicad_3d_models_dir` Preference, read each frame.
    kicad_3d_models_dir: Option<String>,
    /// The Library the call gave, until the first frame picks the starting one.
    given_library: Option<Value>,
}

impl ImportDialog {
    /// The dialog, filled in with what the call gave.
    pub fn new(given: &Value) -> ImportDialog {
        let text = |key: &str| given[key].as_str().unwrap_or_default().to_owned();
        let symbol_file = match text("file") {
            file if file.is_empty() => text("symbol_file"),
            file => file,
        };
        let models = given["models"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect();
        let devices = given["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|key| Some(key.as_str()?.to_owned()))
            .collect();
        ImportDialog {
            symbol_file,
            footprint_file: text("footprint_file"),
            library: None,
            name: text("name"),
            symbol: text("symbol"),
            models,
            devices,
            error: None,
            files: FileDialogs::default(),
            picking: None,
            rows: None,
            kicad_rows: None,
            kicad_3d_models_dir: None,
            given_library: Some(given["library"].clone()),
        }
    }

    /// The files and chosen Models, as both Commands take them: `file` alone when no
    /// footprint file is given. `None` until the symbol or part file is given.
    fn inputs(&self) -> Option<Value> {
        let symbol_file = self.symbol_file.trim();
        let footprint_file = self.footprint_file.trim();
        if symbol_file.is_empty() {
            return None;
        }
        let mut inputs = if footprint_file.is_empty() {
            json!({ "file": symbol_file })
        } else {
            json!({ "symbol_file": symbol_file, "footprint_file": footprint_file })
        };
        if !self.models.is_empty() {
            inputs["models"] = json!(self.models);
        }
        if !self.symbol.trim().is_empty() {
            inputs["symbol"] = json!(self.symbol.trim());
        }
        Some(inputs)
    }

    /// The devices of the last preview.
    fn listed(&self) -> &[DeviceRow] {
        self.rows.as_ref().map_or(&[][..], |(_, rows)| rows)
    }

    /// Whether the file holds several devices, so the ones to import are ticked.
    fn choosing(&self) -> bool {
        self.listed().len() > 1
    }

    /// The devices to import: the ticked ones of a file of several, else every one listed.
    fn importing(&self) -> impl Iterator<Item = &DeviceRow> {
        let choosing = self.choosing();
        self.listed()
            .iter()
            .filter(move |d| !choosing || self.devices.contains(&d.key))
    }

    /// Whether a name can be given: when one Part at most is imported.
    fn naming(&self) -> bool {
        !self.choosing() || self.devices.len() <= 1
    }

    /// The params to import with, or `None` until the files and a Library are given and,
    /// in a file of several devices, one is ticked.
    pub fn params(&self) -> Option<Value> {
        let mut params = self.inputs()?;
        params["library"] = json!(self.library?);
        if self.choosing() {
            let ticked: Vec<&str> = self.importing().map(|d| d.key.as_str()).collect();
            if ticked.is_empty() {
                return None;
            }
            params["devices"] = json!(ticked);
            // Files chosen for devices left out are not sent.
            let models: BTreeMap<&String, &String> = self
                .models
                .iter()
                .filter(|(key, _)| ticked.contains(&key.as_str()))
                .collect();
            let object = params.as_object_mut()?;
            object.remove("models");
            if !models.is_empty() {
                object.insert("models".to_owned(), json!(models));
            }
        }
        if self.naming() && !self.name.trim().is_empty() {
            params["name"] = json!(self.name.trim());
        }
        Some(params)
    }

    /// Previews the files again when they changed since the last preview, keeping the
    /// ticks and chosen files of the devices they still hold. A preview that fails lists
    /// nothing, since the import reports why.
    fn refresh(&mut self) {
        let Some(mut files) = self.inputs() else {
            self.rows = None;
            return;
        };
        if let Some(files) = files.as_object_mut() {
            files.remove("models");
        }
        if self
            .rows
            .as_ref()
            .is_some_and(|(made_for, _)| made_for == &files)
        {
            return;
        }
        let rows = rows_for(&files);
        // A file chosen for, or a tick on, a part these files do not hold would refuse
        // the import.
        let held = |key: &String| rows.iter().any(|row| &row.key == key);
        self.models.retain(|key, _| held(key));
        self.devices.retain(|key| held(key));
        self.rows = Some((files, rows));
    }

    /// The devices the files hold, previewed again only when the files changed.
    pub fn device_rows(&mut self) -> Vec<DeviceRow> {
        self.refresh();
        self.listed().to_vec()
    }

    /// The Model rows of the parts to import, with the files chosen for them.
    pub fn model_rows(&mut self) -> Vec<ModelRow> {
        self.refresh();
        self.importing()
            .filter_map(|device| {
                let (title, matched) = device.model.clone()?;
                Some(ModelRow {
                    key: device.key.clone(),
                    part: device.name.clone(),
                    title,
                    file: self.models.get(&device.key).cloned().or(matched),
                })
            })
            .collect()
    }

    fn device_list(&mut self, ui: &mut Ui, devices: &[DeviceRow]) {
        ui.add(widgets::form_name(tr!("import-devices")));
        ui.vertical(|ui| {
            for device in devices {
                let mut ticked = self.devices.contains(&device.key);
                if ui
                    .add(widgets::checkbox(&mut ticked, device.label()))
                    .clicked()
                {
                    match ticked {
                        true => self.devices.insert(device.key.clone()),
                        false => self.devices.remove(&device.key),
                    };
                }
            }
        });
        ui.end_row();
    }

    /// The KiCad model rows for the files as they are, previewed again only when the
    /// files or the models folder changed.
    pub fn kicad_rows(&mut self) -> Vec<KicadRow> {
        let Some(mut files) = self.inputs() else {
            self.kicad_rows = None;
            return Vec::new();
        };
        if let Some(files) = files.as_object_mut() {
            files.remove("models");
        }
        let dir = self.kicad_3d_models_dir.clone();
        if self
            .kicad_rows
            .as_ref()
            .is_none_or(|(made_for, made_with, _)| made_for != &files || made_with != &dir)
        {
            let rows = kicad_rows_for(&files, dir.as_deref());
            self.kicad_rows = Some((files, dir, rows));
        }
        self.kicad_rows
            .as_ref()
            .map_or_else(Vec::new, |(_, _, rows)| rows.clone())
    }

    fn kicad_row(ui: &mut Ui, row: &KicadRow) {
        ui.add(widgets::form_name(tr!("import-model")));
        ui.vertical(|ui| {
            layout::text(ui, row.title.clone());
            match (&row.file, &row.note) {
                (_, Some(KicadNote::Hidden)) => {}
                (Some(file), _) => {
                    layout::muted(ui, file.clone());
                }
                (None, _) => {
                    layout::caption_warning(ui, 0.0, tr!("import-model-not-found"));
                }
            }
            if let Some(note) = &row.note {
                if note.warns() {
                    layout::caption_warning(ui, 0.0, note.text());
                } else {
                    layout::muted(ui, note.text());
                }
            }
        });
        ui.end_row();
    }

    fn file_row(&mut self, ui: &mut Ui, label: String, hint: String, pick: Pick) {
        ui.add(widgets::form_name(&label));
        ui.horizontal(|ui| {
            let text = match pick {
                Pick::ImportSymbol => &mut self.symbol_file,
                _ => &mut self.footprint_file,
            };
            let response = ui.add(
                widgets::text_field(text)
                    .hint(hint)
                    .width(super::PATH_WIDTH),
            );
            let name = label.clone();
            response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, name.clone()));
            let browse = ui.add_enabled(!self.files.busy(), widgets::button(tr!("import-browse")));
            let what = tr!("import-browse-for", what = label.as_str());
            browse.widget_info(|| WidgetInfo::labeled(Role::Button, true, what.clone()));
            if browse.clicked() {
                self.files.start(ui.ctx(), pick);
            }
            if pick == Pick::ImportSymbol {
                let folder =
                    ui.add_enabled(!self.files.busy(), widgets::button(tr!("import-folder")));
                let what = tr!("import-folder-for");
                folder.widget_info(|| WidgetInfo::labeled(Role::Button, true, what.clone()));
                if folder.clicked() {
                    self.files.start(ui.ctx(), Pick::ImportFolder);
                }
            }
        });
        ui.end_row();
    }

    fn model_row(&mut self, ui: &mut Ui, row: &ModelRow) {
        ui.add(widgets::form_name(tr!("import-model")));
        ui.vertical(|ui| {
            layout::text(ui, row.title.clone());
            ui.horizontal(|ui| {
                match &row.file {
                    Some(file) => layout::muted(ui, file.clone()),
                    None => layout::caption_warning(ui, 0.0, tr!("import-model-not-found")),
                };
                let choose = ui.add_enabled(
                    !self.files.busy(),
                    widgets::button(tr!("import-model-choose")),
                );
                let what = tr!("import-model-choose-for", part = row.part.as_str());
                choose.widget_info(|| WidgetInfo::labeled(Role::Button, true, what.clone()));
                if choose.clicked() {
                    self.picking = Some(row.key.clone());
                    self.files.start(ui.ctx(), Pick::ImportModel);
                }
            });
        });
        ui.end_row();
    }

    fn text_row(ui: &mut Ui, label: String, hint: String, text: &mut String) {
        ui.add(widgets::form_name(&label));
        let response = ui.add(
            widgets::text_field(text)
                .hint(hint)
                .width(super::FIELD_WIDTH),
        );
        response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, label.clone()));
        ui.end_row();
    }
}

/// The devices `library.import_part.preview` lists for `inputs`.
fn rows_for(inputs: &Value) -> Vec<DeviceRow> {
    let Ok(params) = serde_json::from_value::<ImportPartPreviewParams>(inputs.clone()) else {
        return Vec::new();
    };
    let Ok(out) = preview(&params, None) else {
        return Vec::new();
    };
    out.parts
        .into_iter()
        .map(|part| DeviceRow {
            key: part.key,
            name: part.name,
            lcsc: part.lcsc,
            footprint: part.footprint,
            model: part.model.map(|model| (model.title, model.file)),
        })
        .collect()
}

/// The KiCad model rows `library.import_part.preview` gives for `inputs`, KiCad's model
/// path variables resolved to `kicad_3d_models_dir`.
fn kicad_rows_for(inputs: &Value, kicad_3d_models_dir: Option<&str>) -> Vec<KicadRow> {
    use reda_engine::commands::import_part::kicad::{FoundBy, KicadModelStatus};
    let Ok(params) = serde_json::from_value::<ImportPartPreviewParams>(inputs.clone()) else {
        return Vec::new();
    };
    let dir = kicad_3d_models_dir.map(std::path::Path::new);
    let Ok(out) = preview(&params, dir) else {
        return Vec::new();
    };
    out.parts
        .into_iter()
        .flat_map(|part| part.kicad_models)
        .map(|model| {
            let note = match (&model.status, model.scale) {
                (KicadModelStatus::Hidden, _) => Some(KicadNote::Hidden),
                _ if model.found_by == Some(FoundBy::Unreferenced) => Some(KicadNote::Unreferenced),
                (_, Some(scale)) if scale.applied => Some(KicadNote::Scaled(scale.factors[0])),
                (_, Some(scale)) if !model.swapped => Some(KicadNote::NotScaled(scale.factors)),
                _ if model.swapped => Some(KicadNote::Swapped),
                _ => None,
            };
            KicadRow {
                title: model
                    .reference
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_owned(),
                file: model.file,
                note,
            }
        })
        .collect()
}

impl ParamsDialog for ImportDialog {
    fn command(&self) -> &str {
        "library.import_part"
    }

    fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> Outcome {
        if let Some(given) = self.given_library.take() {
            self.library = super::initial_library(shell, &given);
        }
        match self.files.poll() {
            Some((Pick::ImportSymbol | Pick::ImportFolder, path)) => {
                self.symbol_file = path.display().to_string();
            }
            Some((Pick::ImportFootprint, path)) => {
                self.footprint_file = path.display().to_string();
            }
            Some((Pick::ImportModel, path)) => {
                if let Some(key) = self.picking.take() {
                    self.models.insert(key, path.display().to_string());
                }
            }
            _ => {}
        }
        let devices = self.device_rows();
        let dir = &shell.preferences().import.kicad_3d_models_dir;
        self.kicad_3d_models_dir = (!dir.trim().is_empty()).then(|| dir.clone());
        let rows = self.model_rows();
        let kicad_rows = self.kicad_rows();
        let mut outcome = Outcome::Open;
        let modal = crate::modal::Dialog::new(Id::NULL.with("import-part"), tr!("import-title"))
            .width(520.0)
            .show(ctx, |ui| {
                layout::muted(ui, tr!("import-intro"));
                ui.add_space(ui.tokens().space.stack);
                widgets::form("import-part-fields").show(ui, |ui| {
                    self.file_row(
                        ui,
                        tr!("import-symbol-file"),
                        String::new(),
                        Pick::ImportSymbol,
                    );
                    self.file_row(
                        ui,
                        tr!("import-footprint-file"),
                        tr!("import-footprint-hint"),
                        Pick::ImportFootprint,
                    );
                    if devices.len() > 1 {
                        self.device_list(ui, &devices);
                    }
                    for row in &rows {
                        self.model_row(ui, row);
                    }
                    for row in &kicad_rows {
                        Self::kicad_row(ui, row);
                    }
                    super::library_picker(
                        ui,
                        shell,
                        Id::NULL.with("import-library"),
                        &mut self.library,
                    );
                    ui.end_row();
                    if self.naming() {
                        Self::text_row(
                            ui,
                            tr!("import-name"),
                            tr!("import-name-hint"),
                            &mut self.name,
                        );
                    }
                    Self::text_row(
                        ui,
                        tr!("import-symbol"),
                        tr!("import-symbol-hint"),
                        &mut self.symbol,
                    );
                });
                if super::writable_libraries(shell).is_empty() {
                    layout::warning(ui, tr!("library-target-missing"));
                }
                if let Some(error) = &self.error {
                    layout::error(ui, error);
                }
                crate::modal::buttons(ui, |ui| {
                    let params = self.params();
                    let run = ui.add_enabled(
                        params.is_some(),
                        widgets::button(tr!("import-run")).primary(),
                    );
                    if let Some(params) = params {
                        if run.clicked() {
                            outcome = Outcome::Run(params);
                        }
                    } else if self.choosing() && self.devices.is_empty() {
                        run.disabled_tooltip(tr!("import-needs-devices"));
                    } else {
                        run.disabled_tooltip(tr!("import-needs"));
                    }
                    if ui.add(widgets::button(tr!("dialog-cancel"))).clicked() {
                        outcome = Outcome::Cancel;
                    }
                });
            });
        if modal.should_close() && outcome == Outcome::Open {
            outcome = Outcome::Cancel;
        }
        outcome
    }

    fn failed(&mut self, error: &CommandError) {
        self.error = Some(error.message.clone());
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The name of an imported part (an entry of `library.import_part`'s `parts`): the stem
/// of the last of its files, the Part's.
pub(crate) fn part_name(part: &Value) -> String {
    part["files"]
        .as_array()
        .and_then(|files| files.last()?.as_str())
        .and_then(|file| std::path::Path::new(file).file_stem())
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// After `library.import_part` gave `out`: each part's warnings and, for an EasyEDA part,
/// its report (what was dropped, the Courtyard note, where `height` came from, the Model)
/// go to Messages, replacing the last import's. When there are several parts, each line
/// starts with its part's name.
pub(crate) fn reported(shell: &mut Shell, out: &Value) {
    let parts = out["parts"].as_array().map_or(&[][..], Vec::as_slice);
    let several = parts.len() > 1;
    let mut notes = Vec::new();
    for part in parts {
        let name = part_name(part);
        let uuid = part["part"].as_str().and_then(|s| s.parse::<Uuid>().ok());
        notes.extend(report_lines(part).into_iter().map(|text| Note {
            group: None,
            pad: None,
            source: IMPORT_REPORT.to_owned(),
            document: uuid,
            severity: Severity::Warning,
            text: match several {
                true => tr!("import-report-part", part = name.as_str(), text = text),
                false => text,
            },
        }));
    }
    shell.set_notes(IMPORT_REPORT, notes);
}

/// The report lines of one imported part.
fn report_lines(part: &Value) -> Vec<String> {
    let mut lines: Vec<String> = part["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w.as_str().map(str::to_owned))
        .collect();
    let report = &part["report"];
    if !report.is_object() {
        return lines;
    }
    let dropped: Vec<String> = report["dropped"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| {
            tr!(
                "import-report-dropped-item",
                what = d["what"].as_str().unwrap_or_default(),
                count = d["count"].as_u64().unwrap_or(0)
            )
        })
        .collect();
    if !dropped.is_empty() {
        lines.push(tr!("import-report-dropped", items = dropped.join(", ")));
    }
    if let Some(courtyard) = report["courtyard"].as_str() {
        lines.push(courtyard.to_owned());
    }
    let mm = report["height"]["value"]
        .as_i64()
        .map(|nm| format!("{:.3}", nm as f64 / 1e6));
    lines.push(match (report["height"]["source"].as_str(), mm) {
        (Some("model"), Some(mm)) => tr!("import-report-height-model", mm = mm),
        (Some("model_title"), Some(mm)) => tr!("import-report-height-title", mm = mm),
        _ => tr!("import-report-height-unset"),
    });
    let model = &report["model"];
    if let (Some("matched" | "picked"), Some(title), Some(file)) = (
        model["status"].as_str(),
        model["title"].as_str(),
        model["file"].as_str(),
    ) {
        lines.push(tr!("import-report-model", title = title, file = file));
    }
    lines
}
