//! Make Pairs from Names: the dialog
//! `pcb.diff_pair.create_from_names` opens, the window shape of the design notes
//! (a short form above a ticked list). The form holds the suffix list; the list shows
//! what `pcb.diff_pair.candidates` finds with it, every row ticked at first. Add runs the
//! ticked rows' `pcb.diff_pair.add` Commands as one `batch`, so it is one undo step.

use std::any::Any;
use std::collections::BTreeSet;

use egui::{Id, Role, WidgetInfo};
use reda_engine::command::{Command, CommandError, Context, Kind, Meta, Registry};
use reda_engine::model::Uuid;
use reda_engine::pcb::diff_pair::{Candidate, candidates, suffixes_or_project};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::command_dialog::{Dialogs, Outcome, ParamsDialog};
use crate::settings::layout;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets;

pub const COMMAND: &str = "pcb.diff_pair.create_from_names";

/// Adds `pcb.diff_pair.create_from_names` to `registry`. The Shell does this for its
/// engine.
pub fn register_all(registry: &mut Registry) {
    registry.add(CreateFromNames);
}

/// Opens the dialog on every GUI call of the Command.
pub fn register(dialogs: &mut Dialogs) {
    dialogs.register_always(COMMAND, |shell, params| {
        Box::new(PairNamesDialog::new(shell, &params))
    });
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateFromNamesParams {
    /// The suffix list the dialog starts with, as `[positive, negative]` pairs; the
    /// Project's list when left out.
    #[serde(default)]
    pub suffixes: Option<Vec<[String; 2]>>,
}

struct CreateFromNames;

impl Command for CreateFromNames {
    const META: Meta = Meta {
        id: COMMAND,
        title: "Make Pairs from Names…",
        description: "Opens the dialog that proposes Differential Pairs from Net names with \
                      the suffix list, to be ticked and added in one `batch`. Without the \
                      dialog it returns what `pcb.diff_pair.candidates` returns.",
        category: "pcb",
        icon: "net",
        kind: Kind::View,
    };
    type Params = CreateFromNamesParams;
    type Output = Value;

    fn run(&self, cx: &mut Context<'_>, p: CreateFromNamesParams) -> Result<Value, CommandError> {
        let project = cx.project()?;
        let pcb = project
            .pcb()
            .ok_or_else(|| CommandError::unavailable("the Project has no PCB Document"))?;
        let suffixes = suffixes_or_project(p.suffixes.as_deref(), project)?;
        Ok(json!({ "candidates": candidates(pcb, &suffixes) }))
    }
}

/// The suffix list as the form shows it: `_P/_N, +/-, P/N`.
pub fn suffix_text(list: &[(String, String)]) -> String {
    list.iter()
        .map(|(p, n)| format!("{p}/{n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The suffix list typed in the form: `positive/negative` pairs split by commas, each half
/// not empty and the two different.
pub fn parse_suffixes(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for item in text.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let Some((p, n)) = item.split_once('/') else {
            return Err(tr!("pair-names-bad-suffix", suffix = item));
        };
        let (p, n) = (p.trim(), n.trim());
        if p.is_empty() || n.is_empty() || p == n {
            return Err(tr!("pair-names-bad-suffix", suffix = item));
        }
        out.push((p.to_owned(), n.to_owned()));
    }
    if out.is_empty() {
        return Err(tr!("pair-names-no-suffixes"));
    }
    Ok(out)
}

/// The modal Make Pairs from Names dialog.
pub struct PairNamesDialog {
    /// The suffix list as typed.
    pub suffixes: String,
    /// The rows unticked, by their two Nets: a row keeps its tick while the list changes.
    unticked: BTreeSet<(Uuid, Uuid)>,
    error: Option<String>,
}

impl PairNamesDialog {
    /// The dialog with `params.suffixes`, else the Project's suffix list.
    pub fn new(shell: &Shell, params: &Value) -> PairNamesDialog {
        let given: Option<Vec<(String, String)>> = params["suffixes"].as_array().map(|list| {
            list.iter()
                .filter_map(|pair| {
                    let p = pair[0].as_str()?;
                    let n = pair[1].as_str()?;
                    Some((p.to_owned(), n.to_owned()))
                })
                .collect()
        });
        PairNamesDialog {
            suffixes: suffix_text(&given.unwrap_or_else(|| {
                (shell.engine().project())
                    .map(|p| p.props().schematic.differential_pairs.suffixes())
                    .unwrap_or_else(reda_engine::pcb::diff_pair::shipped_suffixes)
            })),
            unticked: BTreeSet::new(),
            error: None,
        }
    }

    /// The pairs the typed suffix list finds on `shell`'s board.
    pub fn rows(&self, shell: &Shell) -> Result<Vec<Candidate>, String> {
        let suffixes = parse_suffixes(&self.suffixes)?;
        let pcb = shell
            .engine()
            .project()
            .and_then(|p| p.pcb())
            .ok_or_else(|| tr!("pair-names-no-board"))?;
        Ok(candidates(pcb, &suffixes))
    }

    /// Whether the row over these Nets is ticked.
    pub fn ticked(&self, row: &Candidate) -> bool {
        !self.unticked.contains(&(row.positive, row.negative))
    }

    /// Ticks or unticks the row over these Nets.
    pub fn set_ticked(&mut self, row: &Candidate, on: bool) {
        let key = (row.positive, row.negative);
        if on {
            self.unticked.remove(&key);
        } else {
            self.unticked.insert(key);
        }
    }

    /// The `batch` Add runs: one `pcb.diff_pair.add` per ticked row.
    pub fn params(&self, shell: &Shell) -> Result<Value, String> {
        let steps: Vec<Value> = self
            .rows(shell)?
            .iter()
            .filter(|row| self.ticked(row))
            .map(|row| {
                json!({"id": "pcb.diff_pair.add", "params": {
                    "name": row.name, "positive": row.positive, "negative": row.negative}})
            })
            .collect();
        if steps.is_empty() {
            return Err(tr!("pair-names-none-ticked"));
        }
        Ok(json!({ "commands": steps }))
    }
}

impl ParamsDialog for PairNamesDialog {
    fn command(&self) -> &str {
        "batch"
    }

    fn show(&mut self, ctx: &egui::Context, shell: &mut Shell) -> Outcome {
        let mut outcome = Outcome::Open;
        let id = Id::NULL.with("pair-names");
        let modal = crate::modal::Dialog::new(id, tr!("pair-names-title"))
            .width(420.0)
            .show(ctx, |ui| {
                layout::text(ui, tr!("pair-names-intro"));
                ui.add_space(ui.tokens().space.stack);
                widgets::form(id.with("form")).show(ui, |ui| {
                    let label = tr!("pair-names-suffixes");
                    ui.add(widgets::form_name(&label));
                    ui.add(widgets::text_field(&mut self.suffixes).width(260.0))
                        .widget_info(|| WidgetInfo::labeled(Role::TextInput, true, label.clone()));
                    ui.end_row();
                });
                ui.add_space(ui.tokens().space.stack);
                let rows = self.rows(shell);
                match &rows {
                    Err(why) => {
                        layout::warning(ui, why);
                    }
                    Ok(rows) if rows.is_empty() => {
                        layout::muted(ui, tr!("pair-names-none-found"));
                    }
                    Ok(rows) => {
                        egui::ScrollArea::vertical()
                            .max_height(320.0)
                            .show(ui, |ui| {
                                for row in rows {
                                    let mut on = self.ticked(row);
                                    let text = tr!(
                                        "pair-names-row",
                                        name = row.name.clone(),
                                        positive = row.positive_name.clone(),
                                        negative = row.negative_name.clone()
                                    );
                                    if ui.add(widgets::checkbox(&mut on, text)).changed() {
                                        self.set_ticked(row, on);
                                    }
                                }
                            });
                    }
                }
                if let Some(error) = &self.error {
                    layout::error(ui, error);
                }
                let params = self.params(shell);
                crate::modal::buttons(ui, |ui| {
                    let add = ui.add_enabled(
                        params.is_ok(),
                        widgets::button(tr!("pair-names-add")).primary(),
                    );
                    if add.clicked()
                        && let Ok(params) = params
                    {
                        outcome = Outcome::Run(params);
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
