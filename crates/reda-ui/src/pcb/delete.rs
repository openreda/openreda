//! Deleting on the board from the window. `Del` runs
//! `pcb.copper.delete` on the selection; here the Shell splits a selection that holds
//! Dimensions, free graphics, text, Guides, Local Grids, Free Pads, Rule Areas or Tuning
//! Patterns into each kind's delete, in one `batch`. Deleting an object a Dimension follows
//! asks first whether to delete the Dimension too (`pcb.delete.confirm`); a Command run by
//! an agent or script keeps it, without its `ref`. Deleting a Rule Area that rule records name asks first too,
//! counting the records that go with it.

use egui::Id;
use reda_engine::command::{Command, CommandError, Context, Kind, Meta, Registry};
use reda_engine::model::{PcbDocument, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::shell::Shell;
use crate::tr;
use crate::widgets;

/// The delete waiting for the user's answer, in the engine's view state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeletePrompt {
    pub pending: Option<Pending>,
    /// The split deletes are running: the copper one goes through as it is.
    running: bool,
}

/// A delete held back while the window asks about Dimensions or rule records.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    /// The deletes as asked for.
    pub commands: Vec<(String, Value)>,
    /// The Dimensions that follow a deleted object and weren't picked themselves.
    pub dimensions: Vec<Uuid>,
    /// The rule records that name a deleted Rule Area: `pcb.rule_area.delete` deletes them
    /// with it.
    pub records: Vec<Uuid>,
}

pub fn register_all(registry: &mut Registry) {
    registry.add(Confirm);
}

/// What the window's answer does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// Deletes the Dimensions with their references.
    DeleteDimensions,
    /// Deletes the objects only; the Dimensions stay, without a `ref` there.
    KeepDimensions,
    /// Deletes what was asked for, with the rule records that name a deleted Rule Area,
    /// when no Dimension follows it.
    Delete,
    /// Deletes nothing.
    Cancel,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmParams {
    pub answer: Answer,
}

#[derive(Serialize, JsonSchema)]
pub struct Confirmed {
    pub answer: Answer,
}

struct Confirm;

impl Command for Confirm {
    const META: Meta = Meta {
        id: "pcb.delete.confirm",
        title: "Answer Delete Confirmation",
        description: "Answers the question the window asks when a delete takes an object a \
                      Dimension follows (delete the Dimensions too, keep them without that \
                      `ref`, or cancel the delete), or a Rule Area that rule records name \
                      (delete it with those records, or cancel).",
        category: "pcb",
        icon: "delete",
        kind: Kind::View,
    };
    type Params = ConfirmParams;
    type Output = Confirmed;

    fn run(&self, cx: &mut Context<'_>, p: ConfirmParams) -> Result<Confirmed, CommandError> {
        if cx.view::<DeletePrompt>()?.pending.is_none() {
            return Err(CommandError::rejected("no delete is waiting for an answer"));
        }
        Ok(Confirmed { answer: p.answer })
    }
}

/// The delete waiting for an answer.
pub fn pending(shell: &Shell) -> Option<Pending> {
    shell.engine().view().get::<DeletePrompt>()?.pending.clone()
}

/// `Del` (`pcb.copper.delete` with `params`) from the window: `None` when it is plain
/// copper that no Dimension follows, which runs as it is; otherwise the split deletes ran
/// (or wait for an answer), with what they returned.
pub(crate) fn intercept(shell: &mut Shell, params: &Value) -> Option<Result<Value, CommandError>> {
    let prompt = shell.engine().view().get::<DeletePrompt>()?;
    if prompt.running {
        return None;
    }
    let pcb = shell.engine().project()?.pcb()?;
    let objects: Vec<Uuid> = serde_json::from_value(params["objects"].clone()).ok()?;
    let (commands, deleted) = split(pcb, &objects, params);
    if followers(pcb, &deleted).is_empty()
        && commands.len() == 1
        && commands[0].0 == "pcb.copper.delete"
    {
        return None;
    }
    Some(ask_or_run(shell, commands, &deleted))
}

/// Deletes the Rule Areas `areas` with `pcb.rule_area.delete`, as Del on the board does
/// (Board Setup ▸ Rule Areas' **Delete…**): when rule records name one, the window asks
/// first, counting them, and this returns what was asked; otherwise it runs at once.
pub fn delete_rule_areas(shell: &mut Shell, areas: &[Uuid]) -> Result<Value, CommandError> {
    let commands = vec![(
        "pcb.rule_area.delete".to_owned(),
        json!({ "rule_areas": areas }),
    )];
    let out = ask_or_run(shell, commands, areas);
    if pending(shell).is_some() {
        // The question is the main window's.
        shell.raise_main();
    }
    out
}

/// Runs `commands`, which delete `deleted`, unless a Dimension follows one of them or
/// rule records name one: then they wait for the window's question, and what was asked
/// is returned.
fn ask_or_run(
    shell: &mut Shell,
    commands: Vec<(String, Value)>,
    deleted: &[Uuid],
) -> Result<Value, CommandError> {
    let (dimensions, records) = match shell.engine().project().and_then(|p| p.pcb()) {
        Some(pcb) => (followers(pcb, deleted), records_naming(pcb, deleted)),
        None => (Vec::new(), Vec::new()),
    };
    if !dimensions.is_empty() || !records.is_empty() {
        let asked = json!({"asked": dimensions, "records": records});
        if let Some(prompt) = shell.engine_mut().view_mut().get_mut::<DeletePrompt>() {
            prompt.pending = Some(Pending {
                commands,
                dimensions,
                records,
            });
        }
        return Ok(asked);
    }
    run_all(shell, commands)
}

/// After `pcb.delete.confirm` answered `out`: runs the held delete as answered.
pub(crate) fn after_confirm(shell: &mut Shell, out: &Value) {
    let Some(Pending {
        mut commands,
        dimensions,
        ..
    }) = shell
        .engine_mut()
        .view_mut()
        .get_mut::<DeletePrompt>()
        .and_then(|p| p.pending.take())
    else {
        return;
    };
    let answer: Answer = serde_json::from_value(out["answer"].clone()).unwrap_or(Answer::Cancel);
    match answer {
        Answer::Cancel => return,
        Answer::KeepDimensions | Answer::Delete => {}
        Answer::DeleteDimensions => commands.extend(
            dimensions
                .iter()
                .map(|d| ("pcb.dimension.delete".to_owned(), json!({ "uuid": d }))),
        ),
    }
    if let Err(e) = run_all(shell, commands) {
        shell.report(tr!("error-command", error = e.message));
    }
}

fn run_all(shell: &mut Shell, mut commands: Vec<(String, Value)>) -> Result<Value, CommandError> {
    let running = |shell: &mut Shell, on: bool| {
        if let Some(p) = shell.engine_mut().view_mut().get_mut::<DeletePrompt>() {
            p.running = on;
        }
    };
    running(shell, true);
    let out = if commands.len() == 1 {
        let (id, params) = commands.remove(0);
        shell.run(&id, params)
    } else {
        let steps: Vec<Value> = commands
            .into_iter()
            .map(|(id, params)| json!({"id": id, "params": params}))
            .collect();
        shell.run("batch", json!({ "commands": steps }))
    };
    running(shell, false);
    out
}

/// Each kind's delete for `objects`, and the objects they take. Anything that is not a
/// Dimension, graphic, text, Guide, Local Grid, Free Pad or Rule Area stays with the copper
/// delete, which says so.
fn split(pcb: &PcbDocument, objects: &[Uuid], params: &Value) -> (Vec<(String, Value)>, Vec<Uuid>) {
    let mut copper = Vec::new();
    let mut pads = Vec::new();
    let mut areas = Vec::new();
    let mut patterns = Vec::new();
    let mut commands = Vec::new();
    let locked = params.get("include_locked").cloned();
    let with_locked = |mut p: Value| {
        if let Some(l) = &locked {
            p["include_locked"] = l.clone();
        }
        p
    };
    for uuid in objects {
        let id = if pcb.dimension(*uuid).is_some() {
            "pcb.dimension.delete"
        } else if pcb.graphic(*uuid).is_some() {
            "pcb.graphic.delete"
        } else if pcb.text(*uuid).is_some() {
            "pcb.text.delete"
        } else if pcb.guide(*uuid).is_some() {
            "pcb.guide.delete"
        } else if pcb.local_grid(*uuid).is_some() {
            "pcb.local_grid.delete"
        } else if pcb.free_pad(*uuid).is_some() {
            pads.push(*uuid);
            continue;
        } else if pcb.rule_area(*uuid).is_some() {
            areas.push(*uuid);
            continue;
        } else if pcb.tuning_pattern(*uuid).is_some() {
            patterns.push(*uuid);
            continue;
        } else {
            copper.push(*uuid);
            continue;
        };
        commands.push((id.to_owned(), with_locked(json!({ "uuid": uuid }))));
    }
    if !areas.is_empty() {
        commands.insert(
            0,
            (
                "pcb.rule_area.delete".to_owned(),
                with_locked(json!({ "rule_areas": areas })),
            ),
        );
    }
    if !pads.is_empty() {
        commands.insert(
            0,
            (
                "pcb.free_pad.delete".to_owned(),
                with_locked(json!({ "pads": pads })),
            ),
        );
    }
    // After the copper: a pattern's straight path joins the neighbours that are left.
    if !patterns.is_empty() {
        commands.insert(
            0,
            (
                "pcb.tuning.delete".to_owned(),
                with_locked(json!({ "patterns": patterns })),
            ),
        );
    }
    if !copper.is_empty() {
        let mut p = params.clone();
        p["objects"] = json!(copper);
        commands.insert(0, ("pcb.copper.delete".to_owned(), p));
    }
    (commands, objects.to_vec())
}

/// The Dimensions that follow one of `deleted` and aren't among them.
fn followers(pcb: &PcbDocument, deleted: &[Uuid]) -> Vec<Uuid> {
    pcb.dimensions()
        .filter(|d| !deleted.contains(&d.uuid))
        .filter(|d| d.references().iter().any(|r| deleted.contains(r)))
        .map(|d| d.uuid)
        .collect()
}

/// The rule records that name one of the Rule Areas among `deleted`, each once.
fn records_naming(pcb: &PcbDocument, deleted: &[Uuid]) -> Vec<Uuid> {
    let mut records: Vec<Uuid> = deleted
        .iter()
        .filter(|&&uuid| pcb.rule_area(uuid).is_some())
        .flat_map(|&area| reda_engine::pcb::rule_area::naming_records(pcb, area))
        .map(|r| r.uuid)
        .collect();
    records.sort();
    records.dedup();
    records
}

/// The question, while a delete waits for it. Returns the answer's Command.
pub fn dialog(ctx: &egui::Context, shell: &Shell) -> Option<(String, Value)> {
    let pending = pending(shell)?;
    if pending.dimensions.is_empty() {
        return records_dialog(ctx, &pending);
    }
    let answer = |a: Answer| Some(("pcb.delete.confirm".to_owned(), json!({ "answer": a })));
    let mut out = None;
    let response = crate::modal::Dialog::new(
        Id::NULL.with("delete-dimensions"),
        tr!("delete-dimensions-title"),
    )
    .width(340.0)
    .show(ctx, |ui| {
        ui.label(tr!(
            "delete-dimensions-body",
            count = pending.dimensions.len()
        ));
        if !pending.records.is_empty() {
            ui.label(tr!("delete-rule-areas-body", count = pending.records.len()));
        }
        crate::modal::buttons(ui, |ui| {
            if ui
                .add(widgets::button(tr!("delete-dimensions-too")).danger())
                .clicked()
            {
                out = answer(Answer::DeleteDimensions);
            }
            let cancel = ui.add(widgets::button(tr!("delete-dimensions-cancel")));
            crate::modal::focus_on_open(&cancel);
            if cancel.clicked() {
                out = answer(Answer::Cancel);
            }
            if ui
                .add(widgets::button(tr!("delete-dimensions-keep")))
                .clicked()
            {
                out = answer(Answer::KeepDimensions);
            }
        });
    });
    if out.is_none() && response.should_close() {
        out = answer(Answer::Cancel);
    }
    out
}

/// The question when only rule records go with the delete: they name a deleted Rule Area.
fn records_dialog(ctx: &egui::Context, pending: &Pending) -> Option<(String, Value)> {
    let answer = |a: Answer| Some(("pcb.delete.confirm".to_owned(), json!({ "answer": a })));
    let mut out = None;
    let response = crate::modal::Dialog::new(
        Id::NULL.with("delete-rule-areas"),
        tr!("delete-rule-areas-title"),
    )
    .width(340.0)
    .show(ctx, |ui| {
        ui.label(tr!("delete-rule-areas-body", count = pending.records.len()));
        crate::modal::buttons(ui, |ui| {
            if ui
                .add(widgets::button(tr!("delete-rule-areas-delete")).danger())
                .clicked()
            {
                out = answer(Answer::Delete);
            }
            let cancel = ui.add(widgets::button(tr!("delete-dimensions-cancel")));
            crate::modal::focus_on_open(&cancel);
            if cancel.clicked() {
                out = answer(Answer::Cancel);
            }
        });
    });
    if out.is_none() && response.should_close() {
        out = answer(Answer::Cancel);
    }
    out
}
