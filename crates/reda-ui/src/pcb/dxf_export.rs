//! DXF export from the window: File ▸ Export ▸ DXF… calls
//! `pcb.export_dxf` with no file, so this dialog opens: a tick list of what to write, one
//! DXF layer per ticked entry (the Board Outline and the drilled holes ticked to start
//! with, then each Mechanical Layer, then Assembly and Courtyard on each side), and the
//! unit, mm or inch. Export… asks where to save, starting with `<project>.dxf`, and runs
//! one `pcb.export_dxf` with the ticked entries and the unit.

use std::any::Any;
use std::path::{Path, PathBuf};

use egui::Id;
use reda_engine::command::CommandError;
use reda_engine::model::{DxfEntry, DxfOptions, DxfUnit, LayerKind, PcbDocument, Side};
use serde_json::{Value, json};

use crate::command_dialog::{Dialogs, Outcome, ParamsDialog};
use crate::dialogs::{FileDialogs, Pick};
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets;

/// The Command the dialog collects params for.
pub const COMMAND: &str = "pcb.export_dxf";

/// Gives `pcb.export_dxf` its dialog.
pub fn register(dialogs: &mut Dialogs) {
    dialogs.register(COMMAND, |shell, params| {
        Box::new(DxfExportDialog::new(shell, &params))
    });
}

/// One row of the tick list.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub entry: DxfEntry,
    /// What the row says: the DXF layer the entry is written as.
    pub name: String,
    pub ticked: bool,
}

/// The DXF export dialog's state.
pub struct DxfExportDialog {
    files: FileDialogs,
    pub rows: Vec<Row>,
    pub unit: DxfUnit,
    /// The file name the save picker suggests.
    file_name: String,
    /// Where to save, once picked (or given, for tests): Export runs at once.
    save_to: Option<PathBuf>,
    /// Waiting for the save picker.
    picking: bool,
    error: Option<String>,
}

/// Every entry the board can export, in the tick list's order.
fn entries(pcb: &PcbDocument) -> Vec<DxfEntry> {
    let layers = pcb.layers();
    let mut out = vec![DxfEntry::BoardOutline, DxfEntry::Holes];
    out.extend(
        layers
            .layers
            .iter()
            .filter(|l| l.kind == LayerKind::Mechanical)
            .map(|l| DxfEntry::Layer(l.uuid)),
    );
    for side in [Side::Top, Side::Bottom] {
        if layers.find(LayerKind::Assembly, Some(side)).is_some() {
            out.push(DxfEntry::Assembly(side));
        }
    }
    for side in [Side::Top, Side::Bottom] {
        if layers.find(LayerKind::Courtyard, Some(side)).is_some() {
            out.push(DxfEntry::Courtyard(side));
        }
    }
    out
}

impl DxfExportDialog {
    /// The dialog for a call with `given` params: its `entries` and `unit` start ticked
    /// and picked, otherwise the defaults.
    pub fn new(shell: &Shell, given: &Value) -> DxfExportDialog {
        let ticked: Vec<DxfEntry> = serde_json::from_value(given["entries"].clone())
            .unwrap_or_else(|_| DxfOptions::DEFAULT_ENTRIES.to_vec());
        let rows = match shell.engine().project().and_then(|p| p.pcb()) {
            Some(pcb) => entries(pcb)
                .into_iter()
                .map(|entry| Row {
                    entry,
                    name: reda_engine::output::entry_name(pcb, entry),
                    ticked: ticked.contains(&entry),
                })
                .collect(),
            None => Vec::new(),
        };
        let project = shell
            .engine()
            .project()
            .map_or_else(|| "board".to_owned(), |p| p.props().name.clone());
        DxfExportDialog {
            files: FileDialogs::default(),
            rows,
            unit: serde_json::from_value(given["unit"].clone()).unwrap_or_default(),
            file_name: format!("{project}.dxf"),
            save_to: None,
            picking: false,
            error: None,
        }
    }

    /// The dialog with where to save already chosen, so Export runs at once: what the
    /// save picker leads to, and the seam tests use.
    pub fn saving_to(shell: &Shell, path: &Path) -> DxfExportDialog {
        let mut dialog = DxfExportDialog::new(shell, &json!({}));
        dialog.save_to = Some(path.to_path_buf());
        dialog
    }

    /// Ticks or unticks the row of `entry`.
    pub fn set(&mut self, entry: DxfEntry, ticked: bool) {
        if let Some(row) = self.rows.iter_mut().find(|r| r.entry == entry) {
            row.ticked = ticked;
        }
    }

    /// The ticked entries, in the list's order.
    pub fn entries(&self) -> Vec<DxfEntry> {
        self.rows
            .iter()
            .filter(|r| r.ticked)
            .map(|r| r.entry)
            .collect()
    }

    /// The params Export runs `pcb.export_dxf` with, writing to `path`.
    pub fn params(&self, path: &Path) -> Value {
        json!({"path": path, "entries": self.entries(), "unit": self.unit})
    }
}

impl ParamsDialog for DxfExportDialog {
    fn command(&self) -> &str {
        COMMAND
    }

    fn show(&mut self, ctx: &egui::Context, _shell: &mut Shell) -> Outcome {
        if self.picking {
            match self.files.poll() {
                Some((Pick::ExportDxf, path)) => {
                    self.picking = false;
                    return Outcome::Run(self.params(&path));
                }
                _ if self.files.busy() => return Outcome::Open,
                // The picker closed with no file: back to the dialog.
                _ => self.picking = false,
            }
        }
        let mut outcome = Outcome::Open;
        let modal = crate::modal::Dialog::new(Id::NULL.with("dxf-export"), tr!("dxf-export-title"))
            .show(ctx, |ui| {
                ui.label(tr!("dxf-export-entries"));
                for row in &mut self.rows {
                    ui.add(widgets::checkbox(&mut row.ticked, &row.name));
                }
                ui.add_space(ui.tokens().space.stack);
                ui.label(tr!("dxf-export-unit"));
                ui.horizontal(|ui| {
                    for (unit, key) in [
                        (DxfUnit::Mm, "dxf-unit-mm"),
                        (DxfUnit::Inch, "dxf-unit-inch"),
                    ] {
                        let name = crate::i18n::translate(key, &[]);
                        if ui.add(widgets::radio(self.unit == unit, name)).clicked() {
                            self.unit = unit;
                        }
                    }
                });
                if let Some(error) = &self.error {
                    crate::settings::layout::error(ui, error);
                }
                crate::modal::buttons(ui, |ui| {
                    let any = self.rows.iter().any(|r| r.ticked);
                    let export =
                        ui.add_enabled(any, widgets::button(tr!("dxf-export-run")).primary());
                    if export.clicked() {
                        match &self.save_to {
                            Some(path) => outcome = Outcome::Run(self.params(path)),
                            None => {
                                self.files
                                    .start_save(ctx, Pick::ExportDxf, self.file_name.clone());
                                self.picking = true;
                            }
                        }
                    }
                    if ui.add(widgets::button(tr!("dialog-cancel"))).clicked() {
                        outcome = Outcome::Cancel;
                    }
                });
            });
        if modal.should_close() && outcome == Outcome::Open && !self.picking {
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
