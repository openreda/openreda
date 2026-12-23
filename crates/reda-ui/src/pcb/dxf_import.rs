//! DXF import from the window.
//!
//! File ▸ Import DXF… calls `pcb.import_dxf` with no file, so its dialog opens: first the
//! file picker, in the folder the last DXF came from (the board's view state keeps it, and
//! nothing else, between imports), then one modal dialog:
//!
//! - **left**, the preview: the drawing coloured by each row's target, the board's own
//!   outline faintly behind it, and the Board Outline row's gaps and crossings marked
//!   ([`preview`]);
//! - **right**, from the top: unit, scale, the resulting size, line width (pre-filled from
//!   the Object Default for Mechanical lines) and Close gaps up to; the mapping table, one
//!   row per DXF layer with its target, and beside the Board Outline row whether it
//!   replaces the board's outline (and that it is locked); Place with cursor; and one line
//!   counting the skipped entities that opens the full list ([`draw`]).
//!
//! The preview is [`reda_engine::import_dxf::preview_sketch`], what
//! `pcb.import_dxf.preview` reports plus where each shape lands, over the file read once.
//! Import runs one `pcb.import_dxf` with the dialog's params; with Place with cursor it
//! runs `tool.place_dxf` instead, whose next click on the board gives `at` ([`place`]).

mod draw;
mod place;
pub mod preview;

use std::any::Any;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use reda_engine::command::CommandError;
use reda_engine::import_dxf::import::{Report, Sketch};
use reda_engine::import_dxf::units::Unit;
use reda_engine::import_dxf::{Drawing, PreviewParams, preview_sketch, read_file};
use reda_engine::model::{PcbDocument, Uuid};
use reda_engine::preferences::TypedLength;
use serde_json::{Value, json};

use crate::command_dialog::{Dialogs, Outcome, ParamsDialog};
use crate::dialogs::{FileDialogs, Pick};
use crate::shell::Shell;
use crate::tr;

pub use place::{Pending, PendingDxf};
pub(crate) use place::{pending, placed, register_tool};

/// The Command the dialog collects params for.
pub const COMMAND: &str = "pcb.import_dxf";
/// The Command Import runs instead with Place with cursor on.
pub const PLACE: &str = "tool.place_dxf";

/// Close gaps up to, as the field starts: the loop builder's own 0.001 mm.
const CLOSE_GAPS: &str = "0.001 mm";

/// Gives `pcb.import_dxf` its dialog.
pub fn register(dialogs: &mut Dialogs) {
    dialogs.register(COMMAND, |shell, params| {
        Box::new(DxfImportDialog::new(shell, &params))
    });
}

/// The DXF import dialog's state.
pub struct DxfImportDialog {
    files: FileDialogs,
    /// Waiting for the file picker: `Some(started)` until a file is picked.
    picking: Option<bool>,
    /// The folder the picker opens in.
    folder: Option<PathBuf>,
    path: Option<PathBuf>,
    drawing: Option<Result<Drawing, String>>,
    /// The unit picked; `None` reads the file's.
    pub unit: Option<Unit>,
    pub scale: String,
    pub line_width: String,
    pub close_gaps: String,
    /// The targets picked by hand, by DXF layer, as `mapping` takes them; the other rows
    /// keep their pre-fill.
    pub mapping: BTreeMap<String, String>,
    pub place_with_cursor: bool,
    /// Replaces a locked Board Outline or Board Cutout too.
    pub include_locked: bool,
    error: Option<String>,
    /// The last preview, and the params it was made with.
    sketch: Option<(Value, Result<Sketch, String>)>,
}

impl DxfImportDialog {
    /// The dialog for a call with `given` params. Without a `path` it picks the file
    /// first.
    pub fn new(shell: &Shell, given: &Value) -> DxfImportDialog {
        let units = shell.board_view().units;
        let line_width = crate::object_defaults::current(shell)
            .pcb
            .line
            .mechanical
            .width;
        let text = |key: &str, default: String| given[key].as_str().map_or(default, str::to_owned);
        let mapping = given["mapping"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect();
        let path = given["path"].as_str().map(PathBuf::from);
        let mut dialog = DxfImportDialog {
            files: FileDialogs::default(),
            picking: path.is_none().then_some(false),
            folder: shell.board_view().dxf_folder.clone(),
            path: None,
            drawing: None,
            unit: serde_json::from_value(given["unit"].clone()).ok(),
            scale: given["scale"]
                .as_f64()
                .map_or_else(|| "1".to_owned(), |s| s.to_string()),
            line_width: text(
                "line_width",
                crate::object_defaults::shown_length(line_width, units),
            ),
            close_gaps: text("close_gaps", CLOSE_GAPS.to_owned()),
            mapping,
            place_with_cursor: false,
            include_locked: given["include_locked"] == true,
            error: None,
            sketch: None,
        };
        if let Some(path) = path {
            dialog.read(&path);
        }
        dialog
    }

    /// The dialog on the picked file `path`: what the file picker leads to.
    pub fn on_file(shell: &mut Shell, path: &Path) -> DxfImportDialog {
        let mut dialog = DxfImportDialog::new(shell, &json!({}));
        dialog.picked(shell, path);
        dialog
    }

    /// The file picker gave `path`: the dialog reads it, and the board remembers its
    /// folder for the next import.
    pub fn picked(&mut self, shell: &mut Shell, path: &Path) {
        self.picking = None;
        shell.board_view_mut().dxf_folder = path.parent().map(Path::to_path_buf);
        self.read(path);
    }

    fn read(&mut self, path: &Path) {
        self.path = Some(path.to_path_buf());
        self.drawing = Some(read_file(path).map_err(|e| e.message));
        self.sketch = None;
    }

    /// The DXF file, once picked.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Why the file could not be read, if it could not.
    pub fn read_error(&self) -> Option<&str> {
        self.drawing.as_ref()?.as_ref().err().map(String::as_str)
    }

    /// The params `pcb.import_dxf.preview` takes for the dialog as it is, or why a field
    /// holds no value.
    pub fn preview_params(&self, shell: &Shell) -> Result<Value, String> {
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| tr!("dxf-import-no-file"))?;
        let units = shell.board_view().units;
        let scale = self
            .scale
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|s| s.is_finite() && *s > 0.0)
            .ok_or_else(|| tr!("dxf-import-bad-scale"))?;
        let close_gaps = length(&self.close_gaps, units, true)
            .ok_or_else(|| tr!("dxf-import-bad-close-gaps"))?;
        let mut params = json!({
            "path": path,
            "scale": scale,
            "close_gaps": close_gaps,
        });
        if let Some(unit) = self.unit {
            params["unit"] = json!(unit);
        }
        if !self.mapping.is_empty() {
            params["mapping"] = json!(self.mapping);
        }
        Ok(params)
    }

    /// The params Import runs `pcb.import_dxf` with, or why it can't yet.
    pub fn params(&self, shell: &Shell) -> Result<Value, String> {
        let mut params = self.preview_params(shell)?;
        let units = shell.board_view().units;
        let width = length(&self.line_width, units, false)
            .ok_or_else(|| tr!("dxf-import-bad-line-width"))?;
        params["line_width"] = width;
        if self.include_locked {
            params["include_locked"] = json!(true);
        }
        Ok(params)
    }

    /// What Import runs: `pcb.import_dxf`, or with Place with cursor `tool.place_dxf`
    /// carrying those params and the drawing's size.
    pub fn run_params(&mut self, shell: &Shell) -> Result<Value, String> {
        let params = self.params(shell)?;
        if !self.place_with_cursor {
            return Ok(params);
        }
        let size = self.report(shell).map(|r| r.size).ok_or_else(|| {
            self.read_error()
                .map_or_else(|| tr!("dxf-import-no-file"), str::to_owned)
        })?;
        let nm = |mm: f64| (mm * 1e6).round() as i64;
        Ok(json!({
            "import": params,
            "width": nm(size.width),
            "height": nm(size.height),
        }))
    }

    /// The preview of the dialog as it is: the report and where each shape lands, or
    /// why there is none.
    pub fn sketch(&mut self, shell: &Shell) -> Result<&Sketch, String> {
        let params = self.preview_params(shell)?;
        let stale = self.sketch.as_ref().is_none_or(|(p, _)| *p != params);
        if stale {
            let made = self.make_sketch(shell, &params);
            self.sketch = Some((params, made));
        }
        match &self.sketch {
            Some((_, Ok(sketch))) => Ok(sketch),
            Some((_, Err(why))) => Err(why.clone()),
            None => unreachable!("made above"),
        }
    }

    fn make_sketch(&self, shell: &Shell, params: &Value) -> Result<Sketch, String> {
        let drawing = match &self.drawing {
            Some(Ok(drawing)) => drawing,
            Some(Err(why)) => return Err(why.clone()),
            None => return Err(tr!("dxf-import-no-file")),
        };
        let pcb = board(shell).ok_or_else(|| tr!("dxf-import-no-board"))?;
        let params: PreviewParams =
            serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
        preview_sketch(pcb, drawing, params).map_err(|e| e.message)
    }

    /// The preview's report, when there is one.
    pub fn report(&mut self, shell: &Shell) -> Option<Report> {
        self.sketch(shell).ok().map(|s| s.report.clone())
    }

    /// Sets the DXF layer `row`'s target, as `mapping` takes it. Only one row can be the
    /// Board Outline, so another row picked for it goes back to its pre-fill.
    pub fn set_target(&mut self, row: &str, target: &str) {
        if target == "board_outline" {
            self.mapping.retain(|_, t| t != "board_outline");
        }
        self.mapping.insert(row.to_owned(), target.to_owned());
    }
}

/// The board the dialog imports onto.
fn board(shell: &Shell) -> Option<&PcbDocument> {
    shell.engine().project()?.pcb()
}

/// A length field's text as the params take it, keeping its unit (a bare number is in
/// `units`), or `None` when it is no length (or negative, or zero unless `zero`).
fn length(text: &str, units: reda_engine::preferences::Units, zero: bool) -> Option<Value> {
    let value = crate::object_defaults::typed_value(text, units, false);
    let nm = TypedLength::parse(value.as_str()?).ok()?.nm();
    (nm.0 > 0 || (zero && nm.0 == 0)).then_some(value)
}

/// The targets a row can take, as `mapping` takes them, with their names: the Board
/// Outline, each board Layer that takes free graphics, a new Mechanical Layer, or Skip.
pub fn targets(pcb: &PcbDocument) -> Vec<(String, String)> {
    let mut out = vec![("board_outline".to_owned(), tr!("dxf-import-board-outline"))];
    out.extend(
        (pcb.layers().layers.iter())
            .filter(|l| reda_engine::import_dxf::mapping::takes_drawing(l))
            .map(|l| (l.uuid.to_string(), pcb.layer_title(l))),
    );
    out.push((
        "new_mechanical".to_owned(),
        tr!("dxf-import-new-mechanical"),
    ));
    out.push(("skip".to_owned(), tr!("dxf-import-skip")));
    out
}

/// The name a row's target shows: its Layer's (with "new" for one the import adds), or
/// Board Outline or Skip.
pub fn target_name(row: &reda_engine::import_dxf::import::LayerRow) -> String {
    match (row.target.as_str(), &row.layer_name) {
        ("skip", _) => tr!("dxf-import-skip"),
        ("board_outline", _) => tr!("dxf-import-board-outline"),
        (_, Some(name)) if row.new_layer => tr!("dxf-import-new-layer", layer = name.as_str()),
        (_, Some(name)) => name.clone(),
        (other, None) => other.to_owned(),
    }
}

/// The Layer a row lands on, when it is one the board has.
fn row_layer(row: &reda_engine::import_dxf::import::LayerRow) -> Option<Uuid> {
    row.target.parse().ok()
}

impl ParamsDialog for DxfImportDialog {
    fn command(&self) -> &str {
        if self.place_with_cursor {
            PLACE
        } else {
            COMMAND
        }
    }

    fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> Outcome {
        if let Some(started) = self.picking {
            if !started {
                self.files
                    .start_in(ctx, Pick::ImportDxf, self.folder.as_deref());
                self.picking = Some(true);
                return Outcome::Open;
            }
            return match self.files.poll() {
                Some((Pick::ImportDxf, path)) => {
                    self.picked(shell, &path);
                    Outcome::Open
                }
                _ if self.files.busy() => Outcome::Open,
                // The picker closed with no file.
                _ => Outcome::Cancel,
            };
        }
        draw::show(self, ctx, shell)
    }

    fn failed(&mut self, error: &CommandError) {
        self.error = Some(error.message.clone());
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
